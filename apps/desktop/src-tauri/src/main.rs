// A release build of the window app has no console window.
#![cfg_attr(
    all(windows, not(debug_assertions), feature = "tauri-native"),
    windows_subsystem = "windows"
)]

#[cfg(all(unix, not(feature = "tauri-native")))]
use std::path::PathBuf;

#[cfg(not(feature = "tauri-native"))]
use rand::RngCore;
#[cfg(not(feature = "tauri-native"))]
use tracing::info;
#[cfg(not(feature = "tauri-native"))]
use uggla_desktop::ipc::{IpcTransportConfig, bind_ipc_listener};
#[cfg(not(feature = "tauri-native"))]
use uggla_desktop::tray::{TrayController, TrayStatus};

#[cfg(feature = "tauri-native")]
fn main() {
    uggla_desktop::shell::run();
}

#[cfg(not(feature = "tauri-native"))]
#[tokio::main]
async fn main() {
    tracing_subscriber::fmt::init();

    let mut token = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut token);

    let mut tray = TrayController::default();
    tray.set_status(TrayStatus::Running);

    #[cfg(unix)]
    {
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let sock_path = runtime_dir.join("uggla-desktop.sock");
        let cfg = IpcTransportConfig::UnixSocket {
            path: sock_path.clone(),
        };
        let handle = bind_ipc_listener(&cfg, token)
            .await
            .expect("bind desktop UDS IPC");
        info!(path = %sock_path.display(), tooltip = tray.tooltip(), "desktop shell listening");
        tokio::signal::ctrl_c()
            .await
            .expect("listen for shutdown signal");
        handle.abort();
    }

    #[cfg(not(unix))]
    {
        let handle = bind_ipc_listener(
            &IpcTransportConfig::LoopbackTokenized {
                addr: ([127, 0, 0, 1], 0).into(),
            },
            token,
        )
        .await
        .expect("bind desktop IPC");
        info!(tooltip = tray.tooltip(), "desktop shell ready");
        // Keep serving until asked to stop, as on Unix; dropping the handle would end at once.
        tokio::signal::ctrl_c()
            .await
            .expect("listen for shutdown signal");
        handle.abort();
    }
}
