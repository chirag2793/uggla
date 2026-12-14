//! The privileged steps of running a VM on a fleet host: formatting a volume, handing files
//! to the VM's uid, starting the jailer, killing the VMM and removing its jail.
//!
//! They sit behind [`VmHost`] so the driver's ordering and fail-closed behaviour can be tested
//! without root or KVM. [`LocalVmHost`] is the real one and needs root.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Mutex;
use uggla_core::SandboxId;

use super::api::{FirecrackerApi, UdsApi};
use super::jailer::VmLayout;
use crate::driver::DriverError;

fn runtime(context: &str, e: impl std::fmt::Display) -> DriverError {
    DriverError::Runtime(format!("{context}: {e}"))
}

#[async_trait]
pub trait VmHost: Send + Sync {
    /// Puts an empty ext4 filesystem on a freshly created (sparse) volume file.
    async fn format_volume(&self, volume: &Path) -> Result<(), DriverError>;
    /// Makes `paths` owned by the VM's uid and gid (the jail root, its writable files and the
    /// channel socket), so the jailed VMM can use them and nobody else but root can.
    async fn grant(&self, layout: &VmLayout, paths: &[PathBuf]) -> Result<(), DriverError>;
    /// Starts the jailer. It must not inherit the host's environment.
    async fn spawn_jailer(
        &self,
        layout: &VmLayout,
        jailer: &Path,
        args: &[OsString],
    ) -> Result<(), DriverError>;
    /// The API of the VMM listening on `socket`.
    fn api(&self, socket: &Path) -> Arc<dyn FirecrackerApi>;
    /// Kills the VMM (and with it the guest) and waits for it to go.
    async fn kill(&self, layout: &VmLayout, pid_file: &Path) -> Result<(), DriverError>;
    /// Removes the jail directory and the VM's cgroup. The workspace volume is kept.
    async fn cleanup(&self, layout: &VmLayout) -> Result<(), DriverError>;
}

/// The real host. Needs root (the jailer does) and `mkfs.ext4`.
#[derive(Default)]
pub struct LocalVmHost {
    children: Mutex<HashMap<SandboxId, tokio::process::Child>>,
    /// The cgroup v2 hierarchy root, normally `/sys/fs/cgroup`.
    cgroup_root: PathBuf,
}

impl LocalVmHost {
    #[must_use]
    pub fn new() -> Self {
        Self {
            children: Mutex::new(HashMap::new()),
            cgroup_root: PathBuf::from("/sys/fs/cgroup"),
        }
    }
}

#[async_trait]
impl VmHost for LocalVmHost {
    async fn format_volume(&self, volume: &Path) -> Result<(), DriverError> {
        let out = tokio::process::Command::new("mkfs.ext4")
            .args(["-q", "-F", "-m", "0", "-E", "root_owner=65534:65534"])
            .arg(volume)
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|e| runtime("mkfs.ext4", e))?;
        if !out.status.success() {
            return Err(runtime(
                "mkfs.ext4",
                String::from_utf8_lossy(&out.stderr).trim(),
            ));
        }
        Ok(())
    }

    async fn grant(&self, layout: &VmLayout, paths: &[PathBuf]) -> Result<(), DriverError> {
        for path in paths {
            std::os::unix::fs::chown(path, Some(layout.uid), Some(layout.gid))
                .map_err(|e| runtime(&format!("chown {}", path.display()), e))?;
        }
        Ok(())
    }

    async fn spawn_jailer(
        &self,
        layout: &VmLayout,
        jailer: &Path,
        args: &[OsString],
    ) -> Result<(), DriverError> {
        let child = tokio::process::Command::new(jailer)
            .args(args)
            .env_clear()
            .stdin(Stdio::null())
            // Guest console output is untrusted and unbounded; it is not collected.
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| runtime("starting the jailer", e))?;
        self.children.lock().await.insert(layout.sandbox_id, child);
        Ok(())
    }

    fn api(&self, socket: &Path) -> Arc<dyn FirecrackerApi> {
        Arc::new(UdsApi::new(socket.to_path_buf()))
    }

    async fn kill(&self, layout: &VmLayout, pid_file: &Path) -> Result<(), DriverError> {
        use nix::sys::signal::{Signal, kill};
        use nix::unistd::Pid;
        // With --new-pid-ns the jailer forks; the VMM's host pid is in the pid file.
        let pid = std::fs::read_to_string(pid_file)
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .filter(|p| *p > 1);
        if let Some(pid) = pid {
            let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
            let proc_dir = PathBuf::from(format!("/proc/{pid}"));
            for _ in 0..50 {
                if !proc_dir.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        }
        if let Some(mut child) = self.children.lock().await.remove(&layout.sandbox_id) {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        }
        Ok(())
    }

    async fn cleanup(&self, layout: &VmLayout) -> Result<(), DriverError> {
        match std::fs::remove_dir_all(&layout.jail_dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(runtime(
                    &format!("removing {}", layout.jail_dir.display()),
                    e,
                ));
            }
        }
        // The jailer's cgroup is `<root>/<exec name>/<id>`; it can go once the VMM is dead.
        if let Some(exec) = layout.jail_dir.parent().and_then(Path::file_name) {
            let cg = self
                .cgroup_root
                .join(exec)
                .join(layout.sandbox_id.0.to_string());
            let _ = std::fs::remove_dir(cg);
        }
        Ok(())
    }
}
