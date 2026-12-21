//! Uggla Desktop shell library: authenticated IPC, signed policy-lock client,
//! signed anti-rollback updater, global hotkey routing, and tray lifecycle.

pub mod codesign;
pub mod ext_pairing;
pub mod hotkeys;
pub mod ipc;
pub mod policy_lock;
pub mod self_update;
pub mod server_proc;
#[cfg(feature = "tauri-native")]
pub mod shell;
pub mod tray;
pub mod updater;

pub const CRATE_NAME: &str = "uggla-desktop";
