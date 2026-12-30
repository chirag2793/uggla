use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum PtyError {
    #[error("pty not found: {0}")]
    NotFound(Uuid),
    #[error("pty i/o error: {0}")]
    Io(String),
}

struct PtySession {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    output_rx: mpsc::Receiver<Vec<u8>>,
    child: Box<dyn Child + Send + Sync>,
}

/// Manages guest PTY sessions using `portable-pty` (T023).
#[derive(Default)]
pub struct PtyManager {
    sessions: HashMap<Uuid, PtySession>,
}

impl PtyManager {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&mut self, session_id: Uuid, cols: u16, rows: u16) -> Result<(), PtyError> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| PtyError::Io(format!("openpty failed: {e}")))?;

        #[cfg(windows)]
        let mut cmd = CommandBuilder::new("cmd.exe");
        #[cfg(not(windows))]
        let mut cmd = CommandBuilder::new("/bin/sh");
        for name in crate::child_env::private_names() {
            cmd.env_remove(name);
        }
        cmd.env("TERM", "xterm-256color");

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| PtyError::Io(format!("spawn shell failed: {e}")))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| PtyError::Io(format!("clone pty reader failed: {e}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| PtyError::Io(format!("take pty writer failed: {e}")))?;

        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name(format!("uggla-pty-{session_id}"))
            .spawn(move || {
                let mut buf = [0u8; 4096];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(|e| PtyError::Io(format!("spawn pty reader thread: {e}")))?;

        self.sessions.insert(
            session_id,
            PtySession {
                master: pair.master,
                writer,
                output_rx: rx,
                child,
            },
        );
        Ok(())
    }

    pub fn write_input(&mut self, session_id: Uuid, data: &[u8]) -> Result<(), PtyError> {
        let session = self
            .sessions
            .get_mut(&session_id)
            .ok_or(PtyError::NotFound(session_id))?;
        session
            .writer
            .write_all(data)
            .and_then(|()| session.writer.flush())
            .map_err(|e| PtyError::Io(format!("write pty input: {e}")))
    }

    pub fn resize(&mut self, session_id: Uuid, cols: u16, rows: u16) -> Result<(), PtyError> {
        let session = self
            .sessions
            .get_mut(&session_id)
            .ok_or(PtyError::NotFound(session_id))?;
        session
            .master
            .resize(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| PtyError::Io(format!("resize pty: {e}")))
    }

    pub fn read_output(&mut self, session_id: Uuid, wait: Duration) -> Result<Vec<u8>, PtyError> {
        let session = self
            .sessions
            .get_mut(&session_id)
            .ok_or(PtyError::NotFound(session_id))?;
        let mut out = Vec::new();
        let deadline = Instant::now() + wait;
        if let Ok(first) = session.output_rx.recv_timeout(wait) {
            out.extend_from_slice(&first);
            while Instant::now() < deadline {
                match session.output_rx.try_recv() {
                    Ok(chunk) => out.extend_from_slice(&chunk),
                    Err(_) => break,
                }
            }
        }
        Ok(out)
    }

    pub fn close(&mut self, session_id: Uuid) -> Result<(), PtyError> {
        let mut session = self
            .sessions
            .remove(&session_id)
            .ok_or(PtyError::NotFound(session_id))?;
        let _ = session.child.kill();
        Ok(())
    }
}

impl Drop for PtyManager {
    fn drop(&mut self) {
        for (_, mut session) in self.sessions.drain() {
            let _ = session.child.kill();
        }
    }
}
