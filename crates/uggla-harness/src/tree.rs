//! Every process a harness program started, so that ending the program ends all of them.
//!
//! A harness is a tree: the sandbox, the adapter, the coding agent, the commands it runs. Killing
//! only the first of them leaves the rest behind when nothing shuts them in, and a command can
//! leave its process group or outlive its parent. So each program is started with a mark in its
//! environment that whatever it starts inherits. Only processes that carry this mark, descend from
//! the program or share its process group are ever touched: never another Uggla's, nor a coding
//! agent the person runs themselves.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

/// The environment variable that marks a program and all it starts.
pub(crate) const MARK_ENV: &str = "UGGLA_HARNESS_MARK";

/// One process. A process number is used again after a while, so its start time is part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Proc {
    pid: u32,
    started: u64,
}

/// A line of the computer's process list.
#[cfg_attr(not(unix), allow(dead_code))]
struct Entry {
    proc: Proc,
    parent: u32,
    ours: bool,
}

#[derive(Debug)]
pub(crate) struct Tree {
    /// The program Uggla started. It leads a process group of its own.
    root: u32,
    mark: String,
    /// The program has been waited for, so its number no longer says anything.
    ended: AtomicBool,
}

impl Tree {
    pub(crate) fn new(root: u32, mark: String) -> Self {
        Self {
            root,
            mark,
            ended: AtomicBool::new(false),
        }
    }

    pub(crate) fn root_ended(&self) {
        self.ended.store(true, Ordering::Release);
    }

    /// Every process of this program that is running now.
    pub(crate) fn members(&self) -> HashSet<Proc> {
        let all = list(self.root, &self.mark);
        let mut found: HashSet<Proc> = all.iter().filter(|e| e.ours).map(|e| e.proc).collect();
        let mut parents: Vec<u32> = found.iter().map(|p| p.pid).collect();
        if !self.ended.load(Ordering::Acquire) {
            parents.push(self.root);
            found.extend(all.iter().map(|e| e.proc).filter(|p| p.pid == self.root));
        }
        while let Some(parent) = parents.pop() {
            for e in all.iter().filter(|e| e.parent == parent) {
                if found.insert(e.proc) {
                    parents.push(e.proc.pid);
                }
            }
        }
        found
    }

    /// Ends every process of this program.
    #[cfg(unix)]
    pub(crate) fn kill(&self) {
        use nix::sys::signal::{Signal, kill, killpg};
        use nix::unistd::Pid;
        let pid = |n: u32| i32::try_from(n).ok().filter(|n| *n > 1).map(Pid::from_raw);
        // A process may start another while the list is read, so look again until none is left.
        for _ in 0..5 {
            let members = self.members();
            // Once waited for, its number may name another program's group.
            if !self.ended.load(Ordering::Acquire)
                && let Some(group) = pid(self.root)
            {
                let _ = killpg(group, Signal::SIGKILL);
            }
            for p in members.iter().filter_map(|p| pid(p.pid)) {
                let _ = kill(p, Signal::SIGKILL);
            }
            if members.is_empty() {
                break;
            }
        }
    }

    #[cfg(not(unix))]
    #[allow(clippy::unused_self)]
    pub(crate) fn kill(&self) {}
}

/// Kills the tree when dropped: also when the server's runtime stops under a running turn.
pub(crate) struct KillOnDrop(pub(crate) std::sync::Arc<Tree>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        self.0.kill();
    }
}

#[cfg(target_os = "linux")]
fn list(_root: u32, mark: &str) -> Vec<Entry> {
    let wanted = format!("{MARK_ENV}={mark}");
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let (parent, started) = stat(&std::fs::read_to_string(e.path().join("stat")).ok()?)?;
            // Another person's process cannot be read, and is not ours.
            let env = std::fs::read(e.path().join("environ")).unwrap_or_default();
            Some(Entry {
                proc: Proc { pid, started },
                parent,
                ours: env.split(|b| *b == 0).any(|v| v == wanted.as_bytes()),
            })
        })
        .collect()
}

/// The parent and the start time in a line of `/proc/<pid>/stat`. `None` for one that has ended.
#[cfg(any(target_os = "linux", test))]
fn stat(line: &str) -> Option<(u32, u64)> {
    // The name comes in brackets and may hold spaces and brackets itself.
    let mut rest = line.rsplit_once(')')?.1.split_whitespace();
    if matches!(rest.next()?, "Z" | "X") {
        return None;
    }
    Some((rest.next()?.parse().ok()?, rest.nth(17)?.parse().ok()?))
}

/// Elsewhere another process's environment cannot be read, so the group and the parents have to do.
#[cfg(all(unix, not(target_os = "linux")))]
fn list(root: u32, _mark: &str) -> Vec<Entry> {
    let Ok(out) = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,pgid=,state="])
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (pid, parent, group): (u32, u32, u32) = (
                f.next()?.parse().ok()?,
                f.next()?.parse().ok()?,
                f.next()?.parse().ok()?,
            );
            (!f.next()?.starts_with('Z')).then_some(Entry {
                proc: Proc { pid, started: 0 },
                parent,
                ours: group == root,
            })
        })
        .collect()
}

#[cfg(not(unix))]
fn list(_root: u32, _mark: &str) -> Vec<Entry> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_line_is_read_whatever_the_name_is() {
        let line = "42 (a) b (c) S 7 42 42 0 -1 4194560 1 2 3 4 5 6 7 8 20 0 1 0 987654 1 2";
        assert_eq!(stat(line), Some((7, 987_654)));
        assert_eq!(stat(&line.replace(" S ", " Z ")), None, "it has ended");
        assert_eq!(stat("nonsense"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_marked_processes_are_found_and_killed() {
        use std::os::unix::process::CommandExt as _;
        use std::process::{Command, Stdio};
        let sleeper = |mark: &str| {
            let mut cmd = Command::new("sh");
            // The second `sleep` leaves the group and loses its parent.
            cmd.args(["-c", "setsid sleep 300 & sleep 300"])
                .env(MARK_ENV, mark)
                .process_group(0)
                .stdout(Stdio::null());
            cmd.spawn().unwrap()
        };
        let (mut mine, mut other) = (sleeper("mine"), sleeper("other"));
        let tree = Tree::new(mine.id(), "mine".into());
        let others = Tree::new(other.id(), "other".into());
        let full = |t: &Tree| {
            for _ in 0..200 {
                if t.members().len() == 3 {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("not all started: {:?}", t.members());
        };
        full(&tree);
        full(&others);
        tree.kill();
        mine.wait().unwrap();
        tree.root_ended();
        assert!(tree.members().is_empty(), "{:?}", tree.members());
        assert_eq!(others.members().len(), 3, "another Uggla's were touched");
        others.kill();
        other.wait().unwrap();
    }
}
