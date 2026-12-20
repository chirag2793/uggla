//! `sandboxd relay`: the container's first process when the host reaches the guest through
//! Docker's attach stream (a Windows host). See `docs/windows-host-channel.md`.
//!
//! It listens on the guest's channel socket, which is a private tmpfs inside the container,
//! starts the ordinary guest as its child, and carries every connection the guest opens over its
//! own stdin and stdout. Nothing else ever writes to stdout: that stream is the channel.

use std::os::fd::AsFd as _;
use std::path::Path;
use std::process::Stdio;

use tokio::net::UnixListener;
use tokio::process::Command;
use uggla_sandbox::mux::Mux;

/// Runs until the guest exits or the host closes the stream. Returns the guest's exit code.
pub async fn run_relay(socket: &Path) -> std::io::Result<i32> {
    let _ = std::fs::remove_file(socket);
    // Listen before the guest starts, so its first dial finds the socket.
    let listener = UnixListener::bind(socket)?;
    let (mux, mut incoming) = Mux::start(tokio::io::stdin(), tokio::io::stdout());

    // The guest logs to stdout by default; here that is the channel, so its output goes to our
    // stderr instead.
    let log = std::io::stderr().as_fd().try_clone_to_owned()?;
    // nosemgrep: rust.lang.security.current-exe.current-exe -- re-runs this same guest binary as the child; nothing is trusted from the path.
    let mut guest = Command::new(std::env::current_exe()?)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .kill_on_drop(true)
        .spawn()?;

    let accept = async {
        loop {
            let Ok((mut local, _)) = listener.accept().await else {
                break;
            };
            let mux = mux.clone();
            tokio::spawn(async move {
                if let Ok(mut far) = mux.open().await {
                    let _ = tokio::io::copy_bidirectional(&mut local, &mut far).await;
                }
            });
        }
    };

    tokio::select! {
        status = guest.wait() => Ok(status?.code().unwrap_or(1)),
        // The host never opens connections; this ends when it closes the stream.
        _ = async { while incoming.recv().await.is_some() {} } => {
            let _ = guest.kill().await;
            Ok(0)
        }
        () = accept => Ok(1),
    }
}
