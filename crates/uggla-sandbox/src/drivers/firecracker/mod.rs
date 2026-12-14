//! Firecracker microVM driver (spec 008 Phase B, T005), behind the same [`SandboxDriver`]
//! trait as the container driver.
//!
//! **Status: built and unit-tested against a mocked Firecracker and host; never booted on KVM.**
//! It is not wired into bot computers and must not admit untrusted tenants before the
//! external review that constitution principle III requires.
//!
//! One VM per sandbox, each in its own jail:
//!
//! - The jailer chroots Firecracker into `<chroot_base>/firecracker/<id>/root`, runs it as a
//!   uid/gid of its own, in a new pid namespace and a cgroup v2 group sized from the quota,
//!   with Firecracker's default seccomp filters.
//! - The root filesystem is read-only and, like the kernel, re-hashed against its pinned
//!   SHA-256 right before every boot. The bot's workspace is a persistent ext4 volume
//!   hard-linked into the jail; the sandbox id and start token arrive on a read-only boot
//!   config drive ([`crate::microvm_boot`]).
//! - **No network interface.** The guest dials the host over vsock; Firecracker hands that
//!   connection to a Unix socket in the jail, where the host serves the same authenticated
//!   control protocol and the same egress-checked tunnels ([`HostChannelListener`]) as the
//!   container driver. The guest has no other way out.
//! - Fail closed: [`FirecrackerDriver::new`] refuses to build without KVM, the binaries, the
//!   images or root, and a VM that does not authenticate in time is killed.

pub mod api;
pub mod config;
pub mod host;
pub mod jailer;

use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use sha2::Digest as _;
use tokio::sync::Mutex;
use uggla_core::SandboxId;

pub use self::config::{FirecrackerConfig, PinnedImage};
pub use self::host::{LocalVmHost, VmHost};
use self::jailer::{
    BOOT_CONFIG_FILE, KERNEL_FILE, ROOTFS_FILE, VmLayout, VmSizing, WORKSPACE_FILE, instance_start,
    jailer_args, machine_requests,
};
use crate::driver::{
    DriverError, IsolationKind, SandboxDriver, SandboxSpec, validate_no_secret_env,
};
use crate::egress::{EgressPolicyConfig, HickoryDnsResolver};
use crate::host_channel::{HostChannelListener, HostChannelSession};
use crate::microvm_boot::MicroVmBootConfig;
use crate::protocol::{ExecResult, HealthResult};

/// How long Firecracker has to open its API socket after the jailer starts.
const API_SOCKET_WAIT: Duration = Duration::from_secs(5);
/// `EXDEV`: a hard link across filesystems.
const CROSS_DEVICE: i32 = 18;

struct ManagedVm {
    spec: SandboxSpec,
    slot: u32,
    session: Option<Arc<Mutex<HostChannelSession>>>,
    tunnels: Option<tokio::task::JoinHandle<()>>,
    live_policy: Arc<std::sync::RwLock<EgressPolicyConfig>>,
}

pub struct FirecrackerDriver {
    cfg: FirecrackerConfig,
    host: Arc<dyn VmHost>,
    vms: Mutex<HashMap<SandboxId, ManagedVm>>,
}

fn unavailable(msg: impl Into<String>) -> DriverError {
    DriverError::IsolationUnavailable(msg.into())
}

fn io_err(context: &str, path: &Path, e: &std::io::Error) -> DriverError {
    DriverError::Runtime(format!("{context} {}: {e}", path.display()))
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// An image the VM boots must not be writable by anyone but root or this process's user,
/// or it could be swapped between the digest check and the boot.
fn check_image_owner(path: &Path) -> Result<(), DriverError> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::metadata(path).map_err(|e| io_err("reading", path, &e))?;
    let me = nix::unistd::geteuid().as_raw();
    if (meta.uid() != 0 && meta.uid() != me) || meta.mode() & 0o022 != 0 {
        return Err(unavailable(format!(
            "{} must be owned by root and not group- or world-writable",
            path.display()
        )));
    }
    Ok(())
}

impl FirecrackerDriver {
    /// The real driver. Fails closed (with every reason) when this host cannot run jailed
    /// microVMs; callers must surface that error, never fall back to containers.
    pub fn new(cfg: FirecrackerConfig) -> Result<Self, DriverError> {
        cfg.validate()?;
        cfg.preflight()?;
        Self::with_host(cfg, Arc::new(LocalVmHost::new()))
    }

    /// A driver over another [`VmHost`] (tests, or a future host agent). Skips the host
    /// preflight, so it is not a way around a failed [`Self::new`].
    pub fn with_host(cfg: FirecrackerConfig, host: Arc<dyn VmHost>) -> Result<Self, DriverError> {
        cfg.validate()?;
        Ok(Self {
            cfg,
            host,
            vms: Mutex::new(HashMap::new()),
        })
    }

    /// Replaces a running VM's egress rules; the next tunnel uses them.
    pub async fn set_egress_policy(
        &self,
        sandbox_id: SandboxId,
        policy: EgressPolicyConfig,
    ) -> bool {
        let map = self.vms.lock().await;
        let Some(vm) = map.get(&sandbox_id) else {
            return false;
        };
        vm.live_policy.write().map(|mut p| *p = policy).is_ok()
    }

    /// Where a sandbox's files are (for operators and tests).
    pub async fn layout(&self, sandbox_id: SandboxId) -> Option<VmLayout> {
        let map = self.vms.lock().await;
        map.get(&sandbox_id)
            .map(|vm| VmLayout::new(&self.cfg, sandbox_id, vm.spec.bot_id, vm.slot))
    }

    async fn verify_image(&self, copy: PathBuf, want: String) -> Result<(), DriverError> {
        let shown = copy.display().to_string();
        let got = tokio::task::spawn_blocking(move || sha256_file(&copy))
            .await
            .map_err(|e| DriverError::Runtime(e.to_string()))?
            .map_err(|e| DriverError::Runtime(format!("hashing {shown}: {e}")))?;
        if got == want {
            Ok(())
        } else {
            Err(unavailable(format!(
                "{shown} does not match its pinned SHA-256; refusing to boot"
            )))
        }
    }

    /// Builds the jail for one boot. Returns the paths the VM's uid must own.
    async fn prepare_jail(
        &self,
        layout: &VmLayout,
        spec: &SandboxSpec,
        sizing: &VmSizing,
    ) -> Result<Vec<PathBuf>, DriverError> {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        if layout.jail_dir.exists() {
            // Left by a crash. Nothing in it is reused.
            self.host.cleanup(layout).await?;
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&layout.root)
            .map_err(|e| io_err("creating", &layout.root, &e))?;

        for (img, name) in [
            (&self.cfg.kernel, KERNEL_FILE),
            (&self.cfg.rootfs, ROOTFS_FILE),
        ] {
            check_image_owner(&img.path)?;
            let dest = layout.in_root(name);
            if std::fs::hard_link(&img.path, &dest).is_err() {
                std::fs::copy(&img.path, &dest).map_err(|e| io_err("copying", &img.path, &e))?;
                std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o444))
                    .map_err(|e| io_err("chmod", &dest, &e))?;
            }
            self.verify_image(dest, img.sha256.clone()).await?;
        }

        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.cfg.volume_dir)
            .map_err(|e| io_err("creating", &self.cfg.volume_dir, &e))?;
        if !layout.volume.exists() {
            let file = {
                use std::os::unix::fs::OpenOptionsExt as _;
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&layout.volume)
            }
            .map_err(|e| io_err("creating", &layout.volume, &e))?;
            file.set_len(sizing.disk_bytes)
                .map_err(|e| io_err("sizing", &layout.volume, &e))?;
            drop(file);
            if let Err(e) = self.host.format_volume(&layout.volume).await {
                let _ = std::fs::remove_file(&layout.volume);
                return Err(e);
            }
        }
        let ws = layout.in_root(WORKSPACE_FILE);
        if let Err(e) = std::fs::hard_link(&layout.volume, &ws) {
            // A copy would boot, then silently throw the bot's work away at stop.
            return Err(if e.raw_os_error() == Some(CROSS_DEVICE) {
                unavailable(
                    "the volume dir must be on the same filesystem as the chroot base \
                     (volumes are hard-linked into the jail, never copied)",
                )
            } else {
                io_err("linking", &layout.volume, &e)
            });
        }

        let boot = MicroVmBootConfig::new(spec.sandbox_id, &spec.start_token)
            .encode()
            .map_err(|e| DriverError::Runtime(e.to_string()))?;
        let boot_path = layout.in_root(BOOT_CONFIG_FILE);
        write_private(&boot_path, &boot).map_err(|e| io_err("writing", &boot_path, &e))?;

        Ok(vec![layout.root.clone(), ws, boot_path])
    }

    async fn boot(
        &self,
        layout: &VmLayout,
        sizing: &VmSizing,
        listener: &HostChannelListener,
    ) -> Result<HostChannelSession, DriverError> {
        self.host
            .spawn_jailer(
                layout,
                &self.cfg.jailer_bin,
                &jailer_args(&self.cfg, layout, sizing),
            )
            .await?;
        let api_socket = layout.api_socket();
        let deadline = tokio::time::Instant::now() + API_SOCKET_WAIT;
        while !api_socket.exists() {
            if tokio::time::Instant::now() >= deadline {
                return Err(DriverError::Runtime(
                    "firecracker did not open its API socket".into(),
                ));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let api = self.host.api(&api_socket);
        for (path, body) in machine_requests(&self.cfg, sizing) {
            api.put(&path, &body).await?;
        }
        let (path, body) = instance_start();
        api.put(&path, &body).await?;
        tokio::time::timeout(self.cfg.boot_timeout, listener.accept_authenticated())
            .await
            .map_err(|_| {
                DriverError::Runtime("the microVM guest did not authenticate in time".into())
            })?
    }

    async fn teardown(&self, layout: &VmLayout) -> Result<(), DriverError> {
        let killed = self.host.kill(layout, &layout.pid_file(&self.cfg)).await;
        let cleaned = self.host.cleanup(layout).await;
        killed.and(cleaned)
    }

    async fn session_for(
        &self,
        sandbox_id: SandboxId,
    ) -> Result<Arc<Mutex<HostChannelSession>>, DriverError> {
        let map = self.vms.lock().await;
        let vm = map
            .get(&sandbox_id)
            .ok_or(DriverError::NotFound(sandbox_id))?;
        vm.session.clone().ok_or(DriverError::Disconnected)
    }
}

#[async_trait]
impl SandboxDriver for FirecrackerDriver {
    fn isolation(&self) -> IsolationKind {
        IsolationKind::MicroVm
    }

    async fn create(&self, spec: SandboxSpec) -> Result<(), DriverError> {
        let mut map = self.vms.lock().await;
        if map.contains_key(&spec.sandbox_id) {
            return Err(DriverError::Runtime(format!(
                "sandbox {} already exists",
                spec.sandbox_id
            )));
        }
        let slot = (0..self.cfg.max_vms)
            .find(|s| !map.values().any(|vm| vm.slot == *s))
            .ok_or_else(|| {
                DriverError::Runtime(format!(
                    "this host already runs its maximum of {} microVMs",
                    self.cfg.max_vms
                ))
            })?;
        map.insert(
            spec.sandbox_id,
            ManagedVm {
                live_policy: Arc::new(std::sync::RwLock::new(spec.egress_policy.clone())),
                spec,
                slot,
                session: None,
                tunnels: None,
            },
        );
        Ok(())
    }

    async fn start(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        let (spec, slot, policy) = {
            let map = self.vms.lock().await;
            let vm = map
                .get(&sandbox_id)
                .ok_or(DriverError::NotFound(sandbox_id))?;
            if vm.session.is_some() {
                return Err(DriverError::Runtime(format!(
                    "sandbox {sandbox_id} is already running"
                )));
            }
            (vm.spec.clone(), vm.slot, Arc::clone(&vm.live_policy))
        };
        let layout = VmLayout::new(&self.cfg, sandbox_id, spec.bot_id, slot);
        let sizing = VmSizing::from_quota(&spec.quotas);

        let prepared = async {
            let mut owned = self.prepare_jail(&layout, &spec, &sizing).await?;
            let listener =
                HostChannelListener::bind(&layout.channel_socket(), sandbox_id, spec.start_token)
                    .await?;
            owned.push(layout.channel_socket());
            self.host.grant(&layout, &owned).await?;
            Ok::<_, DriverError>(listener)
        }
        .await;
        let listener = match prepared {
            Ok(l) => l,
            Err(e) => {
                let _ = self.host.cleanup(&layout).await;
                return Err(e);
            }
        };
        let session = match self.boot(&layout, &sizing, &listener).await {
            Ok(s) => s,
            Err(e) => {
                let _ = self.teardown(&layout).await;
                return Err(e);
            }
        };
        // After the guest authenticated, the same vsock socket carries its egress tunnels,
        // each checked against the live policy by `connect_validated`.
        let resolver: Arc<dyn crate::egress::DnsResolver> =
            Arc::new(HickoryDnsResolver::system_or_default());
        let tunnels = tokio::spawn(listener.serve_proxy_tunnels(policy, resolver));

        let mut map = self.vms.lock().await;
        if let Some(vm) = map.get_mut(&sandbox_id) {
            vm.session = Some(Arc::new(Mutex::new(session)));
            vm.tunnels = Some(tunnels);
            Ok(())
        } else {
            // Destroyed while booting.
            tunnels.abort();
            drop(map);
            let _ = self.teardown(&layout).await;
            Err(DriverError::NotFound(sandbox_id))
        }
    }

    async fn stop(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        let layout = {
            let mut map = self.vms.lock().await;
            let vm = map
                .get_mut(&sandbox_id)
                .ok_or(DriverError::NotFound(sandbox_id))?;
            let was_running = vm.session.take().is_some();
            if let Some(t) = vm.tunnels.take() {
                t.abort();
            }
            if !was_running {
                return Ok(());
            }
            VmLayout::new(&self.cfg, sandbox_id, vm.spec.bot_id, vm.slot)
        };
        self.teardown(&layout).await
    }

    async fn destroy(&self, sandbox_id: SandboxId) -> Result<(), DriverError> {
        let stopped = self.stop(sandbox_id).await;
        self.vms
            .lock()
            .await
            .remove(&sandbox_id)
            .ok_or(DriverError::NotFound(sandbox_id))?;
        stopped
    }

    async fn exec(
        &self,
        sandbox_id: SandboxId,
        cmd: &str,
        args: &[String],
        env: BTreeMap<String, String>,
        cwd: Option<String>,
        timeout_ms: u64,
        stdin: Option<Vec<u8>>,
    ) -> Result<ExecResult, DriverError> {
        validate_no_secret_env(&env)?;
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.exec(cmd, args, env, cwd, timeout_ms, stdin).await
    }

    async fn put_file(
        &self,
        sandbox_id: SandboxId,
        rel_path: &str,
        data: &[u8],
    ) -> Result<(), DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.put_file(rel_path, data).await
    }

    async fn get_file(
        &self,
        sandbox_id: SandboxId,
        rel_path: &str,
    ) -> Result<Vec<u8>, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.get_file(rel_path).await
    }

    async fn screenshot(&self, sandbox_id: SandboxId) -> Result<Vec<u8>, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.screenshot().await
    }

    async fn health(&self, sandbox_id: SandboxId) -> Result<HealthResult, DriverError> {
        let session = self.session_for(sandbox_id).await?;
        let mut guard = session.lock().await;
        guard.health().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::firecracker::config::test_config;

    #[test]
    fn new_refuses_a_host_without_kvm() {
        let dir = tempfile::tempdir().unwrap();
        let err = FirecrackerDriver::new(test_config(dir.path()))
            .err()
            .expect("must fail closed");
        assert!(
            matches!(&err, DriverError::IsolationUnavailable(m) if m.contains("KVM")),
            "{err:?}"
        );
    }

    #[test]
    fn the_driver_reports_microvm_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let d = FirecrackerDriver::with_host(test_config(dir.path()), Arc::new(LocalVmHost::new()))
            .unwrap();
        assert_eq!(d.isolation(), IsolationKind::MicroVm);
    }
}
