//! Packing a browser profile directory for sealed, encrypted storage on the host.
//!
//! A real Chromium profile is a directory tree (cookies and local storage live under
//! `Default/`), so the archive records relative paths. Paths are validated on the way in as
//! well as the way out: an archive that came back from storage is not trusted to stay inside
//! the profile directory.
//!
//! # Format
//!
//! `MAGIC` then, per file: `u16` path length, path (UTF-8, `/`-separated), `u32` data length,
//! data. All integers big-endian. Compact on purpose: the archive travels in a single channel
//! frame (4 MiB maximum), so a text encoding of the bytes would cost most of the budget.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

const MAGIC: &[u8; 5] = b"ORCP1";

/// The most file data a profile may hold. It is sized to fit one channel frame with room for
/// the framing, so an oversized profile fails with a clear error here instead of killing the
/// connection when the frame is written. Caches are skipped, so a profile of cookies, local
/// storage and preferences is far below this.
pub const MAX_PROFILE_BYTES: usize = 3 * 1024 * 1024;

/// Per-process files and caches that are not user state and must not be carried between runs.
const SKIPPED_NAMES: &[&str] = &[
    "SingletonLock",
    "SingletonSocket",
    "SingletonCookie",
    "Cache",
    "Code Cache",
    "GPUCache",
    "ShaderCache",
    "GrShaderCache",
    "GraphiteDawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "Crashpad",
    "component_crx_cache",
    // Chromium's usage statistics, a 4 MiB file once the browser has run on the desktop.
    "BrowserMetrics",
    "BrowserMetrics-spare.pma",
];

/// Packs the profile directory into a portable blob.
pub fn pack(root: &Path) -> Result<Vec<u8>, String> {
    let mut files = BTreeMap::<String, Vec<u8>>::new();
    if root.exists() {
        let mut total = 0usize;
        walk(root, root, &mut files, &mut total)?;
    }
    let mut out = Vec::with_capacity(MAGIC.len() + files.values().map(Vec::len).sum::<usize>());
    out.extend_from_slice(MAGIC);
    for (name, data) in &files {
        let name_len =
            u16::try_from(name.len()).map_err(|_| "profile path too long".to_string())?;
        let data_len =
            u32::try_from(data.len()).map_err(|_| "profile file too large".to_string())?;
        out.extend_from_slice(&name_len.to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&data_len.to_be_bytes());
        out.extend_from_slice(data);
    }
    Ok(out)
}

fn parse(blob: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let bad = || "invalid profile archive".to_string();
    let mut rest = blob.strip_prefix(MAGIC.as_slice()).ok_or_else(bad)?;
    let mut files = BTreeMap::new();
    let mut total = 0usize;
    while !rest.is_empty() {
        let (len_bytes, tail) = rest.split_first_chunk::<2>().ok_or_else(bad)?;
        let name_len = usize::from(u16::from_be_bytes(*len_bytes));
        if tail.len() < name_len {
            return Err(bad());
        }
        let (name, tail) = tail.split_at(name_len);
        let name = String::from_utf8(name.to_vec()).map_err(|_| bad())?;
        let (len_bytes, tail) = tail.split_first_chunk::<4>().ok_or_else(bad)?;
        let data_len = u32::from_be_bytes(*len_bytes) as usize;
        if tail.len() < data_len {
            return Err(bad());
        }
        let (data, tail) = tail.split_at(data_len);
        total = total.saturating_add(data_len);
        if total > MAX_PROFILE_BYTES {
            return Err(format!("profile exceeds {MAX_PROFILE_BYTES} bytes"));
        }
        if files.insert(name, data.to_vec()).is_some() {
            return Err(bad());
        }
        rest = tail;
    }
    Ok(files)
}

fn walk(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
    total: &mut usize,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read profile dir: {e}"))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if SKIPPED_NAMES.contains(&name.as_str()) {
            continue;
        }
        let path = entry.path();
        // Symlinks are never followed: a link inside the profile must not pull in other files.
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            walk(root, &path, out, total)?;
        } else if meta.is_file() {
            let bytes = std::fs::read(&path).map_err(|e| format!("read profile file: {e}"))?;
            *total = total.saturating_add(bytes.len());
            if *total > MAX_PROFILE_BYTES {
                return Err(format!("profile exceeds {MAX_PROFILE_BYTES} bytes"));
            }
            let rel = path
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, bytes);
        }
    }
    Ok(())
}

/// Restores a blob produced by [`pack`] into `root`, refusing any path that would escape it.
pub fn unpack(root: &Path, blob: &[u8]) -> Result<(), String> {
    let files = parse(blob)?;
    // Validate everything before writing anything, so a bad archive changes nothing.
    let mut targets = Vec::with_capacity(files.len());
    for name in files.keys() {
        targets.push(confined(root, name)?);
    }
    std::fs::create_dir_all(root).map_err(|e| format!("create profile dir: {e}"))?;
    for (target, bytes) in targets.into_iter().zip(files.values()) {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create profile dir: {e}"))?;
        }
        std::fs::write(&target, bytes).map_err(|e| format!("write profile file: {e}"))?;
    }
    Ok(())
}

/// The relative file paths an archive contains (for checks and diagnostics; no contents).
pub fn list(blob: &[u8]) -> Result<Vec<String>, String> {
    Ok(parse(blob)?.into_keys().collect())
}

fn confined(root: &Path, rel: &str) -> Result<PathBuf, String> {
    if rel.is_empty() || rel.contains('\0') || rel.contains('\\') {
        return Err(format!("unsafe profile path `{rel}`"));
    }
    let p = Path::new(rel);
    if p.is_absolute() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(format!("unsafe profile path `{rel}`"));
    }
    Ok(root.join(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        for (name, data) in entries {
            out.extend_from_slice(&u16::try_from(name.len()).unwrap().to_be_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
            out.extend_from_slice(data);
        }
        out
    }

    #[test]
    fn truncated_or_foreign_archives_are_rejected() {
        let good = build(&[("a", b"hello")]);
        assert!(parse(&good).is_ok());
        for cut in 1..good.len() {
            assert!(
                parse(&good[..cut]).is_err() || cut == MAGIC.len(),
                "cut at {cut}"
            );
        }
        assert!(
            parse(b"{\"a\":[1]}").is_err(),
            "a JSON blob is not an archive"
        );
        assert!(
            parse(&build(&[("a", b"1"), ("a", b"2")])).is_err(),
            "duplicate path"
        );
    }

    #[test]
    fn nested_profile_round_trips_and_skips_caches_and_locks() {
        let src = tempfile::tempdir().unwrap();
        let root = src.path();
        std::fs::create_dir_all(root.join("Default/Local Storage")).unwrap();
        std::fs::create_dir_all(root.join("Default/Cache")).unwrap();
        std::fs::write(root.join("Default/Cookies"), b"cookie-bytes").unwrap();
        std::fs::write(root.join("Default/Local Storage/leveldb"), b"ls").unwrap();
        std::fs::write(root.join("Default/Cache/blob"), b"cache").unwrap();
        std::fs::write(root.join("SingletonLock"), b"pid").unwrap();

        let blob = pack(root).unwrap();
        assert!(
            blob.len() < 200,
            "binary archive stays compact: {} bytes",
            blob.len()
        );
        assert_eq!(
            list(&blob).unwrap(),
            ["Default/Cookies", "Default/Local Storage/leveldb"]
        );
        let dst = tempfile::tempdir().unwrap();
        unpack(dst.path(), &blob).unwrap();

        assert_eq!(
            std::fs::read(dst.path().join("Default/Cookies")).unwrap(),
            b"cookie-bytes"
        );
        assert_eq!(
            std::fs::read(dst.path().join("Default/Local Storage/leveldb")).unwrap(),
            b"ls"
        );
        assert!(!dst.path().join("Default/Cache/blob").exists());
        assert!(!dst.path().join("SingletonLock").exists());
    }

    #[test]
    fn archive_with_escaping_paths_is_refused_and_writes_nothing() {
        let dst = tempfile::tempdir().unwrap();
        let profile = dst.path().join("profile");
        for bad in ["../evil", "/etc/passwd", "a/../../b", "a\\b", ""] {
            let blob = build(&[("ok", b"x"), (bad, b"y")]);
            assert!(unpack(&profile, &blob).is_err(), "accepted {bad:?}");
            assert!(!profile.join("ok").exists(), "partial write for {bad:?}");
        }
        assert!(!dst.path().join("evil").exists());
    }

    /// A browser shown on the desktop leaves a 4 MiB metrics file and GPU caches. None of it is
    /// the bot's state, and saving it would push the profile over the limit.
    #[test]
    fn browser_metrics_and_gpu_caches_are_skipped() {
        let src = tempfile::tempdir().unwrap();
        let root = src.path();
        std::fs::create_dir_all(root.join("BrowserMetrics")).unwrap();
        std::fs::write(
            root.join("BrowserMetrics/BrowserMetrics-6B23FBC9-E6.pma"),
            vec![0u8; 4 * 1024 * 1024],
        )
        .unwrap();
        std::fs::write(
            root.join("BrowserMetrics-spare.pma"),
            vec![0u8; 4 * 1024 * 1024],
        )
        .unwrap();
        for cache in [
            "GraphiteDawnCache",
            "Default/DawnGraphiteCache",
            "Default/DawnWebGPUCache",
        ] {
            std::fs::create_dir_all(root.join(cache)).unwrap();
            std::fs::write(root.join(cache).join("index"), vec![0u8; 266_240]).unwrap();
        }
        std::fs::create_dir_all(root.join("Default")).unwrap();
        std::fs::write(root.join("Default/Cookies"), b"cookie-bytes").unwrap();

        let blob = pack(root).unwrap();
        assert_eq!(list(&blob).unwrap(), ["Default/Cookies"]);
    }

    #[test]
    fn oversized_profile_is_refused_not_truncated() {
        let src = tempfile::tempdir().unwrap();
        std::fs::write(src.path().join("big"), vec![0u8; MAX_PROFILE_BYTES + 1]).unwrap();
        assert!(pack(src.path()).unwrap_err().contains("exceeds"));
    }
}
