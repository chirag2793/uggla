//! Keeping secret-bearing files to their owner on every platform.
//!
//! On Unix this is a permission mode (`0o600` for files, `0o700` for directories). On Windows
//! it is an access-control list that names only the current user, with inherited entries
//! removed: files under a folder like `C:\Development` would otherwise be readable by every
//! local account. Windows uses the built-in `icacls.exe`, so no unsafe code or extra crate is
//! needed.

use std::io;
use std::path::Path;

/// Limits `path`, which must exist, to the current user. A directory passes the restriction on
/// to everything created inside it.
pub fn restrict_to_owner(path: &Path) -> io::Result<()> {
    let is_dir = std::fs::metadata(path)?.is_dir();
    imp::restrict(path, is_dir)
}

#[cfg(unix)]
mod imp {
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    pub fn restrict(path: &Path, is_dir: bool) -> io::Result<()> {
        let mode = if is_dir { 0o700 } else { 0o600 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};

    /// Keeps a console window from flashing up when the desktop app calls this.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// `DOMAIN\user` of the account this process runs as.
    fn current_account() -> io::Result<String> {
        let user = std::env::var("USERNAME")
            .ok()
            .filter(|u| !u.is_empty() && !u.contains(['\\', ':', '"', '*', '?']))
            .ok_or_else(|| io::Error::other("USERNAME is not set"))?;
        Ok(match std::env::var("USERDOMAIN") {
            Ok(domain) if !domain.is_empty() && !domain.contains(['\\', ':', '"']) => {
                format!("{domain}\\{user}")
            }
            _ => user,
        })
    }

    pub fn restrict(path: &Path, is_dir: bool) -> io::Result<()> {
        let account = current_account()?;
        // Full control for the owner only; on a directory, inherited by files (OI) and
        // folders (CI) created later.
        let grant = if is_dir {
            format!("{account}:(OI)(CI)F")
        } else {
            format!("{account}:F")
        };
        let status = Command::new("icacls")
            .arg(path)
            .args(["/inheritance:r", "/grant:r"])
            .arg(grant)
            .arg("/q")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "could not limit {} to the current user (icacls exited with {status})",
                path.display()
            )))
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::io;
    use std::path::Path;

    pub fn restrict(_path: &Path, _is_dir: bool) -> io::Result<()> {
        Ok(())
    }
}

/// Writes a file only its owner can read, replacing the old one in a single step.
///
/// # Errors
/// When the file cannot be written.
pub fn write(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?
    };
    // Limited to the owner before anything is written, so the secret is never readable by
    // other accounts, not even for a moment.
    #[cfg(not(unix))]
    let mut file = {
        let file = std::fs::File::create(&tmp)?;
        restrict_to_owner(&tmp)?;
        file
    };
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_path_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        assert!(restrict_to_owner(&dir.join("nope")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unix_files_and_dirs_get_owner_only_modes() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let file = dir.join("secret");
        std::fs::write(&file, b"x").unwrap();
        restrict_to_owner(&dir).unwrap();
        restrict_to_owner(&file).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&file), 0o600);
    }

    #[cfg(windows)]
    #[test]
    fn windows_acl_names_only_the_current_user() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let file = dir.join("secret");
        std::fs::write(&file, b"x").unwrap();
        restrict_to_owner(&file).unwrap();
        let out = std::process::Command::new("icacls")
            .arg(&file)
            .output()
            .unwrap();
        let acl = String::from_utf8_lossy(&out.stdout).to_lowercase();
        let user = std::env::var("USERNAME").unwrap().to_lowercase();
        assert!(acl.contains(&user), "{acl}");
        for broad in ["everyone", "authenticated users", "builtin\\users"] {
            assert!(!acl.contains(broad), "{broad} still listed: {acl}");
        }
        // The owner can still read it.
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
    }
}
