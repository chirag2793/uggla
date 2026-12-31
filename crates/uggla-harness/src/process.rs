//! A harness program and everything it started, stopped as one.

use std::time::Duration;

use tokio::process::{Child, Command};
use tokio::sync::{Notify, watch};

/// How long to wait for a killed program to be gone.
const GONE: Duration = Duration::from_secs(2);

/// Give the program a process group of its own, so what it starts can be stopped with it. Inside
/// `bwrap` the process list ends with the program anyway; without it, this is all there is.
pub(crate) fn own_group(cmd: &mut Command) {
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(not(unix))]
    let _ = cmd;
}

/// The process group of a program started with [`own_group`]. Killed when dropped.
struct Group(#[cfg_attr(not(unix), allow(dead_code))] Option<u32>);

impl Drop for Group {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(id) = self.0.and_then(|id| i32::try_from(id).ok()) {
            // Fails only when none of them is left.
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(id),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }
}

/// A running program. Dropping this stops it.
pub(crate) struct Process {
    exited: watch::Receiver<bool>,
    kill: std::sync::Arc<Notify>,
}

impl Process {
    pub(crate) fn watch(mut child: Child) -> Self {
        let (tx, exited) = watch::channel(false);
        let kill = std::sync::Arc::new(Notify::new());
        let asked = std::sync::Arc::clone(&kill);
        let group = Group(child.id());
        tokio::spawn(async move {
            tokio::select! {
                _ = child.wait() => {}
                () = asked.notified() => {
                    let _ = child.start_kill();
                    // Before it is waited for, while its number is still its own.
                    drop(group);
                    let _ = child.wait().await;
                    let _ = tx.send(true);
                    return;
                }
            }
            // It ended by itself. What it left behind still holds the group's number.
            drop(group);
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
