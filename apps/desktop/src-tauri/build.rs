fn main() {
    // The Tauri build step (icons, capabilities, config) runs only for the native shell, so a
    // plain `cargo build` of the workspace needs none of Tauri's system libraries.
    #[cfg(feature = "tauri-native")]
    tauri_build::build();
}
