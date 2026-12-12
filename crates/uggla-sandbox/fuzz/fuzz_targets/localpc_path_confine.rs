#![no_main]

use std::fs;
use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use uggla_localpc::resolve_confined_path;

fn fuzz_root() -> &'static std::path::PathBuf {
    static ROOT: OnceLock<std::path::PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        // A scratch root for the fuzzer; nothing secret is stored there.
        // nosemgrep: rust.lang.security.temp-dir.temp-dir
        let dir = std::env::temp_dir().join("uggla-localpc-fuzz-root");
        let _ = fs::create_dir_all(&dir);
        fs::canonicalize(&dir).unwrap_or(dir)
    })
}

fuzz_target!(|data: &[u8]| {
    if let Ok(rel) = std::str::from_utf8(data) {
        let root = fuzz_root();
        if let Ok(resolved) = resolve_confined_path(root, rel, false) {
            assert!(resolved.starts_with(root));
        }
    }
});
