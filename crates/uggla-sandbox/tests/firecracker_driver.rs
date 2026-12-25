//! The Firecracker driver end to end with Firecracker and the privileged host steps mocked:
//! real jail layout on disk, real image digest checks, the real vsock-side Unix socket and a
//! real guest daemon ('serve_channel') dialing it and running commands.
//!
//! What is mocked: the jailer process, the Firecracker API (it records requests and, on
//! 'InstanceStart', starts the guest the way a booted VM would), 'mkfs', 'chown' and 'kill'.
//! Booting a real VM is 'firecracker_kvm.rs', which needs /dev/kvm.
#![cfg(all(feature = "firecracker", target_os = "linux"))]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use sha2::Digest as _;
use uggla_core::SandboxId;
use uggla_guest::{GuestConfig, serve_channel};
use uggla_sandbox::computer::ComputerDriver as _;
use uggla_sandbox::driver::{
    DriverError, IsolationKind, SandboxDriver, SandboxQuota, SandboxSpec, TenantTrustTier,
    admit_driver,
};
use uggla_sandbox::drivers::firecracker::api::FirecrackerApi;
use uggla_sandbox::drivers::firecracker::jailer::VmLayout;
use uggla_sandbox::drivers::firecracker::{
    FirecrackerConfig, FirecrackerDriver, PinnedImage, VmHost,
};
use uggla_sandbox::egress::EgressPolicyConfig;
use uggla_sandbox::microvm_boot::MicroVmBootConfig;

type Log = Arc<Mutex<Vec<String>>>;

struct MockApi {
    log: Log,
    puts: Arc<Mutex<Vec<(String, Value)>>>,
    socket: PathBuf,
    guest_token: [u8; 32],
    guest_workspace: PathBuf,
}

#[async_trait]
impl FirecrackerApi for MockApi {
    async fn put(&self, path: &str, body: &Value) -> Result<(), DriverError> {
        self.puts
            .lock()
            .unwrap()
            .push((path.to_string(), body.clone()));
        if path == "/actions" && body["action_type"] == "InstanceStart" {
            self.log.lock().unwrap().push("instance-start".into());
            // A booted guest reads its boot config drive, then dials the host over vsock;
            // Firecracker turns that into a connection to '<root>/v.sock_10240'.
            let root = self.socket.parent().unwrap().to_path_buf();
            let raw = std::fs::read(root.join("boot-config.img")).unwrap();
            let boot = MicroVmBootConfig::decode(&raw).unwrap();
            let chan = root.join(format!("v.sock_{}", boot.channel_port));
            let token = self.guest_token;
            let workspace = self.guest_workspace.clone();
            tokio::spawn(async move {
                let stream = tokio::net::UnixStream::connect(&chan).await.unwrap();
                let _ = serve_channel(
                    stream,
                    GuestConfig {
                        sandbox_id: boot.sandbox_id,
                        start_token: token,
                        channel_socket: PathBuf::from("/unused"),
                        workspace_root: workspace,
                    },
                )
                .await;
            });
        }
        Ok(())
    }
}

struct MockHost {
    log: Log,
    puts: Arc<Mutex<Vec<(String, Value)>>>,
    jailer_args: Mutex<Vec<Vec<String>>>,
    guest_token: [u8; 32],
    guest_workspace: PathBuf,
}

impl MockHost {
    fn new(guest_token: [u8; 32], guest_workspace: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            log: Arc::default(),
            puts: Arc::default(),
            jailer_args: Mutex::default(),
            guest_token,
            guest_workspace,
        })
    }
    fn events(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
    fn count(&self, what: &str) -> usize {
        self.events().iter().filter(|e| e.starts_with(what)).count()
    }
}

#[async_trait]
impl VmHost for MockHost {
    async fn format_volume(&self, volume: &Path) -> Result<(), DriverError> {
        assert!(volume.is_file());
        self.log.lock().unwrap().push("format".into());
        Ok(())
    }
    async fn grant(&self, layout: &VmLayout, paths: &[PathBuf]) -> Result<(), DriverError> {
        let names: Vec<String> = paths
            .iter()
            .map(|p| {
                if *p == layout.root {
                    "root".to_string()
                } else {
                    p.file_name().unwrap().to_string_lossy().into_owned()
                }
            })
            .collect();
        self.log
            .lock()
            .unwrap()
            .push(format!("grant:{}:{}", layout.uid, names.join(",")));
        Ok(())
    }
    async fn spawn_jailer(
        &self,
        layout: &VmLayout,
        _jailer: &Path,
        args: &[OsString],
    ) -> Result<(), DriverError> {
        self.log.lock().unwrap().push("spawn".into());
        self.jailer_args.lock().unwrap().push(
            args.iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
        );
        // Firecracker would now listen on its API socket.
        std::fs::write(layout.api_socket(), b"").unwrap();
        Ok(())
    }
    fn api(&self, socket: &Path) -> Arc<dyn FirecrackerApi> {
        Arc::new(MockApi {
            log: Arc::clone(&self.log),
            puts: Arc::clone(&self.puts),
            socket: socket.to_path_buf(),
            guest_token: self.guest_token,
            guest_workspace: self.guest_workspace.clone(),
        })
    }
    async fn kill(&self, _layout: &VmLayout, _pid_file: &Path) -> Result<(), DriverError> {
        self.log.lock().unwrap().push("kill".into());
        Ok(())
    }
    async fn cleanup(&self, layout: &VmLayout) -> Result<(), DriverError> {
        self.log.lock().unwrap().push("cleanup".into());
        let _ = std::fs::remove_dir_all(&layout.jail_dir);
        Ok(())
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    cfg: FirecrackerConfig,
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(sha2::Sha256::digest(bytes))
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let images = dir.path().join("images");
    std::fs::create_dir_all(&images).unwrap();
    std::fs::write(images.join("vmlinux"), b"pretend kernel").unwrap();
    std::fs::write(images.join("rootfs.ext4"), b"pretend rootfs").unwrap();
    // The driver refuses group-writable images, which a umask of 0002 would create.
    for image in ["vmlinux", "rootfs.ext4"] {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(images.join(image), mode).unwrap();
    }
    let jail = dir.path().join("jail");
    std::fs::create_dir_all(&jail).unwrap();
    let cfg = FirecrackerConfig {
        firecracker_bin: PathBuf::from("/usr/local/bin/firecracker"),
        jailer_bin: PathBuf::from("/usr/local/bin/jailer"),
        kernel: PinnedImage {
            path: images.join("vmlinux"),
            sha256: sha(b"pretend kernel"),
        },
        rootfs: PinnedImage {
            path: images.join("rootfs.ext4"),
            sha256: sha(b"pretend rootfs"),
        },
        volume_dir: jail.join("volumes"),
        chroot_base: jail,
        kvm_device: dir.path().join("no-kvm"),
        uid_base: 910_000,
        max_vms: 2,
        boot_args: "reboot=k panic=1 pci=off".into(),
        boot_timeout: Duration::from_secs(5),
        bot_root: false,
    };
    Fixture { dir, cfg }
}

fn spec(token: [u8; 32]) -> SandboxSpec {
    SandboxSpec {
        sandbox_id: SandboxId::new(),
        bot_id: uuid::Uuid::new_v4(),
        image: "unused-by-microvms".into(),
        workspace_dir: "/unused".into(),
        channel_dir: "/unused".into(),
        egress_proxy_addr: ([127, 0, 0, 1], 0).into(),
        egress_policy: EgressPolicyConfig::default(),
        start_token: token,
        quotas: SandboxQuota {
            cpu_cores: 2.0,
            memory_bytes: 1024 * 1024 * 1024,
            pids_limit: 256,
            disk_bytes: 64 * 1024 * 1024,
        },
    }
}

#[tokio::test]
async fn boots_a_jailed_vm_without_a_nic_and_runs_commands_through_the_guest() {
    let fx = fixture();
    let token = [0x42u8; 32];
    let guest_ws = fx.dir.path().join("guest-ws");
    std::fs::create_dir_all(&guest_ws).unwrap();
    let host = MockHost::new(token, guest_ws);
    let driver = FirecrackerDriver::with_host(fx.cfg.clone(), host.clone()).unwrap();
    assert_eq!(driver.isolation(), IsolationKind::MicroVm);
    assert!(admit_driver(TenantTrustTier::UntrustedPublic, &driver).is_ok());

    let spec = spec(token);
    let id = spec.sandbox_id;
    driver.create(spec).await.unwrap();
    driver.start(id).await.unwrap();

    // Order: volume, ownership, jailer, machine, start.
    let ev = host.events();
    let pos = |what: &str| ev.iter().position(|e| e.starts_with(what)).unwrap();
    assert!(pos("format") < pos("grant") && pos("grant") < pos("spawn"));
    assert!(pos("spawn") < pos("instance-start"));
    assert_eq!(
        ev[pos("grant")],
        "grant:910000:root,workspace.ext4,boot-config.img,v.sock_10240"
    );

    let puts = host.puts.lock().unwrap().clone();
    let paths: Vec<&str> = puts.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/machine-config",
            "/boot-source",
            "/drives/rootfs",
            "/drives/workspace",
            "/drives/bootcfg",
            "/vsock",
            "/actions"
        ]
    );
    assert!(!paths.iter().any(|p| p.contains("network")));
    assert_eq!(puts[0].1["vcpu_count"], 2);
    assert_eq!(puts[0].1["mem_size_mib"], 1024);

    let args = host.jailer_args.lock().unwrap()[0].clone();
    assert!(args.windows(2).any(|w| w[0] == "--uid" && w[1] == "910000"));
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--id" && w[1] == id.0.to_string())
    );

    // The jail holds the verified images, the linked workspace and a private boot config.
    let layout = driver.layout(id).await.unwrap();
    for f in [
        "vmlinux",
        "rootfs.ext4",
        "workspace.ext4",
        "boot-config.img",
    ] {
        assert!(layout.root.join(f).exists(), "{f}");
    }
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let boot = std::fs::metadata(layout.root.join("boot-config.img")).unwrap();
        assert_eq!(boot.permissions().mode() & 0o777, 0o600);
        let vol = std::fs::metadata(&layout.volume).unwrap();
        let linked = std::fs::metadata(layout.root.join("workspace.ext4")).unwrap();
        assert_eq!(
            vol.ino(),
            linked.ino(),
            "the workspace is linked, not copied"
        );
        assert_eq!(vol.len(), 64 * 1024 * 1024);
    }

    let out = driver
        .exec(
            id,
            "echo",
            &["from the vm".into()],
            BTreeMap::new(),
            None,
            5_000,
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.exit_code, 0);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "from the vm");
    driver.put_file(id, "notes.txt", b"hello").await.unwrap();
    assert_eq!(driver.get_file(id, "notes.txt").await.unwrap(), b"hello");
    driver.health(id).await.unwrap();

    let mut env = BTreeMap::new();
    env.insert("OPENAI_API_KEY".to_string(), "x".to_string());
    assert!(matches!(
        driver.exec(id, "env", &[], env, None, 1_000, None).await,
        Err(DriverError::SecretEnvRejected(_))
    ));

    driver.destroy(id).await.unwrap();
    assert!(!layout.jail_dir.exists());
    assert_eq!(host.count("kill"), 1);
}

#[tokio::test]
async fn a_tampered_image_is_refused_before_the_jailer_runs() {
    let fx = fixture();
    let token = [1u8; 32];
    let host = MockHost::new(token, fx.dir.path().join("ws"));
    let driver = FirecrackerDriver::with_host(fx.cfg.clone(), host.clone()).unwrap();
    std::fs::write(&fx.cfg.rootfs.path, b"swapped rootfs").unwrap();
    let spec = spec(token);
    let id = spec.sandbox_id;
    driver.create(spec).await.unwrap();
    let err = driver.start(id).await.unwrap_err();
    assert!(
        matches!(&err, DriverError::IsolationUnavailable(m) if m.contains("pinned SHA-256")),
        "{err:?}"
    );
    assert_eq!(host.count("spawn"), 0);
    let layout = driver.layout(id).await.unwrap();
    assert!(!layout.jail_dir.exists(), "a refused boot leaves no jail");
}

#[tokio::test]
async fn a_guest_that_cannot_authenticate_is_killed_and_its_jail_removed() {
    let fx = fixture();
    // The guest presents a different token than the host expects.
    let host = MockHost::new([9u8; 32], fx.dir.path().join("ws"));
    let driver = FirecrackerDriver::with_host(fx.cfg.clone(), host.clone()).unwrap();
    let spec = spec([8u8; 32]);
    let id = spec.sandbox_id;
    driver.create(spec).await.unwrap();
    let err = driver.start(id).await.unwrap_err();
    assert!(err.to_string().contains("MAC"), "{err}");
    assert_eq!(host.count("kill"), 1);
    assert!(!driver.layout(id).await.unwrap().jail_dir.exists());
    assert!(matches!(
        driver
            .exec(id, "true", &[], BTreeMap::new(), None, 1_000, None)
            .await,
        Err(DriverError::Disconnected)
    ));
}

#[tokio::test]
async fn stop_removes_the_jail_but_the_workspace_volume_survives_a_restart() {
    let fx = fixture();
    let token = [3u8; 32];
    let host = MockHost::new(token, fx.dir.path().join("ws"));
    let driver = FirecrackerDriver::with_host(fx.cfg.clone(), host.clone()).unwrap();
    let spec = spec(token);
    let id = spec.sandbox_id;
    driver.create(spec).await.unwrap();
    driver.start(id).await.unwrap();
    let layout = driver.layout(id).await.unwrap();
    driver.stop(id).await.unwrap();
    assert!(!layout.jail_dir.exists());
    assert!(layout.volume.exists());
    // Stopping twice is harmless and kills nothing more.
    driver.stop(id).await.unwrap();
    assert_eq!(host.count("kill"), 1);

    driver.start(id).await.unwrap();
    assert_eq!(
        host.count("format"),
        1,
        "the volume is formatted once, then reused"
    );
    assert_eq!(host.count("spawn"), 2);
    assert!(matches!(
        driver.start(id).await,
        Err(DriverError::Runtime(m)) if m.contains("already running")
    ));
    driver.destroy(id).await.unwrap();
    assert!(matches!(
        driver.stop(id).await,
        Err(DriverError::NotFound(_))
    ));
}

#[tokio::test]
async fn each_vm_gets_its_own_uid_and_the_host_limit_holds() {
    let fx = fixture();
    let host = MockHost::new([0u8; 32], fx.dir.path().join("ws"));
    let driver = FirecrackerDriver::with_host(fx.cfg.clone(), host).unwrap();
    let (a, b, c) = (spec([0u8; 32]), spec([0u8; 32]), spec([0u8; 32]));
    let (ida, idb) = (a.sandbox_id, b.sandbox_id);
    driver.create(a).await.unwrap();
    driver.create(b).await.unwrap();
    let err = driver.create(c.clone()).await.unwrap_err();
    assert!(err.to_string().contains("maximum of 2"), "{err}");
    let (la, lb) = (
        driver.layout(ida).await.unwrap(),
        driver.layout(idb).await.unwrap(),
    );
    assert_ne!(la.uid, lb.uid);
    assert_ne!(la.root, lb.root);
    // A freed slot is reused.
    driver.destroy(ida).await.unwrap();
    driver.create(c).await.unwrap();
}

#[tokio::test]
async fn a_bot_that_may_be_root_keeps_its_system_disk_until_it_is_deleted() {
    let mut fx = fixture();
    fx.cfg.bot_root = true;
    let token = [4u8; 32];
    let host = MockHost::new(token, fx.dir.path().join("ws"));
    let driver = FirecrackerDriver::with_host(fx.cfg.clone(), host.clone()).unwrap();
    assert!(driver.bot_can_be_root());
    assert!(!driver.workspace_on_host());
    let spec = spec(token);
    let (id, bot) = (spec.sandbox_id, spec.bot_id);
    driver.create(spec).await.unwrap();
    driver.start(id).await.unwrap();
    let layout = driver.layout(id).await.unwrap();
    assert!(layout.root.join("system.ext4").exists());
    assert!(
        host.events()
            .iter()
            .any(|e| e
                == "grant:910000:root,workspace.ext4,system.ext4,boot-config.img,v.sock_10240")
    );
    assert_eq!(host.count("format"), 2);

    driver.remove_stale(id).await;
    driver.remove_stale(id).await;
    assert!(!layout.jail_dir.exists());
    assert!(layout.volume.exists() && layout.system_volume.exists());

    driver.forget_bot(bot).await.unwrap();
    driver.forget_bot(bot).await.unwrap();
    assert!(!layout.volume.exists() && !layout.system_volume.exists());
}

#[tokio::test]
async fn vms_a_crashed_server_left_behind_go_before_the_first_start() {
    let fx = fixture();
    let token = [5u8; 32];
    let jails = fx.cfg.chroot_base.join("firecracker");
    let old = jails.join(uuid::Uuid::new_v4().to_string());
    let not_a_vm = jails.join("notes");
    std::fs::create_dir_all(old.join("root")).unwrap();
    std::fs::create_dir_all(&not_a_vm).unwrap();
    let host = MockHost::new(token, fx.dir.path().join("ws"));
    let driver = FirecrackerDriver::with_host(fx.cfg.clone(), host.clone()).unwrap();
    let spec = spec(token);
    let id = spec.sandbox_id;
    driver.create(spec).await.unwrap();
    driver.start(id).await.unwrap();
    assert!(!old.exists());
    assert!(
        not_a_vm.exists(),
        "only folders named like a VM are touched"
    );
    let ev = host.events();
    assert_eq!(ev[0], "kill");
    assert_eq!(ev[1], "cleanup");

    // Once is enough: later starts never touch running VMs.
    driver.stop(id).await.unwrap();
    driver.start(id).await.unwrap();
    assert_eq!(host.count("kill"), 2);
}
