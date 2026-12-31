//! A harness program and everything it started, stopped as one.

use std::time::Duration;

use tokio::process::{Child, Command};
use tokio::sync::{Notify, watch};

/// How long to wait for a killed program to be gone.
const GONE: Duration = Duration::from_secs(2);

/// The variable that names the start a process belongs to. Programs started by the harness inherit
/// it, also in a process group of their own and after the harness itself has died.
const MARK: &str = "UGGLA_HARNESS_START";

/// Everything one start of a harness brought to life. Killed when dropped.
pub(crate) struct Family {
    group: Option<u32>,
    mark: String,
}

/// Mark the program, and give it a process group of its own, so what it starts can be stopped with
/// it. Inside `bwrap` the process list ends with the program anyway; without it, this is all there
/// is.
pub(crate) fn own_family(cmd: &mut Command) -> Family {
    let mark = uuid::Uuid::new_v4().to_string();
    cmd.env(MARK, &mark);
    #[cfg(unix)]
    cmd.process_group(0);
    Family { group: None, mark }
}

/// The running processes that carry `mark`.
#[cfg(target_os = "linux")]
fn marked(mark: &str) -> Vec<nix::unistd::Pid> {
    let entry = format!("{MARK}={mark}");
    let Ok(all) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    all.flatten()
        .filter_map(|p| {
            let id: i32 = p.file_name().to_str()?.parse().ok()?;
            // Only the person's own processes can be read. One that has ended reads as empty.
            let env = std::fs::read(p.path().join("environ")).ok()?;
            env.split(|b| *b == 0)
                .any(|e| e == entry.as_bytes())
                .then(|| nix::unistd::Pid::from_raw(id))
        })
        .collect()
}

impl Drop for Family {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(id) = self.group.and_then(|id| i32::try_from(id).ok()) {
            // Fails only when none of them is left.
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(id),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        // A harness gives each shell command a group of its own, which the above does not reach.
        // Looked for more than once: one may start another while the list is read.
        #[cfg(target_os = "linux")]
        for _ in 0..5 {
            let left = marked(&self.mark);
            if left.is_empty() {
                break;
            }
            for id in left {
                let _ = nix::sys::signal::kill(id, nix::sys::signal::Signal::SIGKILL);
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = &self.mark;
    }
}

/// A running program. Dropping this stops it.
pub(crate) struct Process {
    exited: watch::Receiver<bool>,
    kill: std::sync::Arc<Notify>,
}

impl Process {
    pub(crate) fn watch(mut child: Child, mut family: Family) -> Self {
        let (tx, exited) = watch::channel(false);
        let kill = std::sync::Arc::new(Notify::new());
        let asked = std::sync::Arc::clone(&kill);
        family.group = child.id();
        tokio::spawn(async move {
            tokio::select! {
                _ = child.wait() => {}
                () = asked.notified() => {
                    let _ = child.start_kill();
                    // Before it is waited for, while its number is still its own.
                    drop(family);
                    let _ = child.wait().await;
                    let _ = tx.send(true);
                    return;
                }
            }
            // It ended by itself. What it left behind still holds the group's number.
            drop(family);
            let _ = tx.send(true);
        });
        Self { exited, kill }
    }

    /// Turns true when the program has ended.
    pub(crate) fn exited(&self) -> watch::Receiver<bool> {
        self.exited.clone()
    }

    /// Kill the program and what it started, and wait until it is gone.
    pub(crate) async fn kill(&self) {
        self.kill.notify_one();
        let mut exited = self.exited();
        let _ = tokio::time::timeout(GONE, exited.wait_for(|e| *e)).await;
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.kill.notify_one();
    }
}
