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

/// The uid this VM runs as: the owner its jail was given. The VMM can write to its jail but
/// cannot change who owns it, so unlike the pid file this can be trusted.
fn vm_uid(layout: &VmLayout) -> Option<u32> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(&layout.root)
        .ok()
        .map(|m| m.uid())
        .filter(|uid| *uid != 0)
}

/// The real uid of a live process, or `None` when it is gone (or only waits to be reaped).
fn process_uid(pid: i32) -> Option<u32> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let field = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .and_then(|rest| rest.split_whitespace().next())
    };
    if field("State:") == Some("Z") {
        return None;
    }
    field("Uid:")?.parse().ok()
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
        let killed = match (pid, vm_uid(layout)) {
            (Some(pid), Some(uid)) => {
                let mut gone = false;
                // The jailer drops to the VM's uid a moment after it writes the pid file.
                for _ in 0..50 {
                    match process_uid(pid) {
                        None => {
                            gone = true;
                            break;
                        }
                        Some(owner) if owner == uid => {
                            let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
                        }
                        Some(_) => {}
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                if gone {
                    Ok(())
                } else {
                    Err(DriverError::Runtime(format!(
                        "process {pid} is not this microVM or did not stop"
                    )))
                }
            }
            _ => Ok(()),
        };
        if let Some(mut child) = self.children.lock().await.remove(&layout.sandbox_id) {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        }
        killed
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::firecracker::config::test_config;

    #[tokio::test]
    async fn a_pid_file_that_names_somebody_elses_process_kills_nothing() {
        // The VMM owns its jail, so it could write any pid there, and a pid can be reused after
        // a crash. The server runs as root: it must check whose process that is.
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let layout = VmLayout::new(&cfg, SandboxId::new(), uuid::Uuid::new_v4(), 0);
        std::fs::create_dir_all(&layout.root).unwrap();
        if std::os::unix::fs::chown(&layout.root, Some(layout.uid), None).is_err() {
            eprintln!("skipping: giving a folder to another user needs root");
            return;
        }
        let mut bystander = tokio::process::Command::new("sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = bystander.id().unwrap();
        let pid_file = layout.pid_file(&cfg);
        std::fs::write(&pid_file, pid.to_string()).unwrap();
        let err = LocalVmHost::new().kill(&layout, &pid_file).await;
        assert!(err.is_err());
        assert!(bystander.try_wait().unwrap().is_none(), "still running");
    }
}
