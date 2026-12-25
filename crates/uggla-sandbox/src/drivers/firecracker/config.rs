//! Host settings for the Firecracker driver, and the checks that refuse to run without KVM.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::driver::DriverError;

/// A kernel or root filesystem image, pinned by its SHA-256. The driver re-hashes the copy it
/// is about to boot, so an image swapped on disk after configuration is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedImage {
    pub path: PathBuf,
    /// Lowercase hex, 64 characters.
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirecrackerConfig {
    pub firecracker_bin: PathBuf,
    pub jailer_bin: PathBuf,
    /// Uncompressed guest kernel (`vmlinux`).
    pub kernel: PinnedImage,
    /// Read-only root filesystem (ext4) carrying `sandboxd` and its init.
    pub rootfs: PinnedImage,
    /// Where the jailer builds one chroot per VM (`<base>/firecracker/<id>/root`).
    pub chroot_base: PathBuf,
    /// Persistent per-bot workspace volumes. Must be on the same filesystem as
    /// `chroot_base`: volumes are hard-linked into the jail, never copied.
    pub volume_dir: PathBuf,
    /// Normally `/dev/kvm`; a setting so tests can point it somewhere missing.
    pub kvm_device: PathBuf,
    /// First uid (and gid) handed to a VM. Each running VM gets its own: `uid_base + slot`.
    pub uid_base: u32,
    /// Most VMs this host runs at once (also the size of the uid range).
    pub max_vms: u32,
    /// Kernel command line. Firecracker appends the root device itself.
    pub boot_args: String,
    /// How long a booted guest has to dial back and authenticate.
    pub boot_timeout: Duration,
    /// Lets the bot become root in its own VM and install system packages. What it changes is
    /// kept on a second disk per bot; the root image itself stays read-only and pinned.
    pub bot_root: bool,
}

/// Longest path a Unix socket can have on Linux.
const MAX_SOCKET_PATH: usize = 107;

pub const DEFAULT_BOOT_ARGS: &str = "reboot=k panic=1 pci=off quiet init=/sbin/uggla-init";

fn env_path(name: &str, default: &str) -> PathBuf {
    std::env::var_os(name).map_or_else(|| PathBuf::from(default), PathBuf::from)
}

fn env_required(name: &str) -> Result<String, DriverError> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| DriverError::IsolationUnavailable(format!("{name} is not set")))
}

fn env_number(name: &str, default: u32) -> Result<u32, DriverError> {
    match std::env::var(name) {
        Ok(raw) => raw
            .trim()
            .parse()
            .map_err(|_| DriverError::IsolationUnavailable(format!("{name} must be a number"))),
        Err(_) => Ok(default),
    }
}

/// A setting that is off unless it is clearly on. A typo is an error, not a silent "off".
fn env_switch(name: &str) -> Result<bool, DriverError> {
    match std::env::var(name) {
        Err(_) => Ok(false),
        Ok(raw) => parse_switch(&raw).ok_or_else(|| {
            DriverError::IsolationUnavailable(format!("{name} must be 1 or 0, not `{raw}`"))
        }),
    }
}

fn parse_switch(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" => Some(true),
        "" | "0" | "false" | "off" => Some(false),
        _ => None,
    }
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl FirecrackerConfig {
    /// Reads `UGGLA_FC_*`. The kernel and rootfs and their digests have no defaults.
    pub fn from_env() -> Result<Self, DriverError> {
        let chroot_base = env_path("UGGLA_FC_CHROOT_BASE", "/srv/uggla-jailer");
        let volume_dir = std::env::var_os("UGGLA_FC_VOLUME_DIR")
            .map_or_else(|| chroot_base.join("volumes"), PathBuf::from);
        let cfg = Self {
            firecracker_bin: env_path("UGGLA_FC_BIN", "/usr/local/bin/firecracker"),
            jailer_bin: env_path("UGGLA_FC_JAILER", "/usr/local/bin/jailer"),
            kernel: PinnedImage {
                path: PathBuf::from(env_required("UGGLA_FC_KERNEL")?),
                sha256: env_required("UGGLA_FC_KERNEL_SHA256")?
                    .trim()
                    .to_ascii_lowercase(),
            },
            rootfs: PinnedImage {
                path: PathBuf::from(env_required("UGGLA_FC_ROOTFS")?),
                sha256: env_required("UGGLA_FC_ROOTFS_SHA256")?
                    .trim()
                    .to_ascii_lowercase(),
            },
            chroot_base,
            volume_dir,
            kvm_device: env_path("UGGLA_FC_KVM_DEVICE", "/dev/kvm"),
            uid_base: env_number("UGGLA_FC_UID_BASE", 900_000)?,
            max_vms: env_number("UGGLA_FC_MAX_VMS", 64)?,
            boot_args: std::env::var("UGGLA_FC_BOOT_ARGS")
                .unwrap_or_else(|_| DEFAULT_BOOT_ARGS.to_string()),
            boot_timeout: Duration::from_secs(u64::from(env_number(
                "UGGLA_FC_BOOT_TIMEOUT_SECS",
                30,
            )?)),
            bot_root: env_switch("UGGLA_FC_BOT_ROOT")?,
        };
        cfg.validate()?;
        Ok(cfg)
    }

    /// Checks the settings themselves, without touching the host.
    pub fn validate(&self) -> Result<(), DriverError> {
        let bad = |m: String| Err(DriverError::IsolationUnavailable(m));
        for (name, path) in [
            ("firecracker binary", &self.firecracker_bin),
            ("jailer binary", &self.jailer_bin),
            ("kernel", &self.kernel.path),
            ("rootfs", &self.rootfs.path),
            ("chroot base", &self.chroot_base),
            ("volume dir", &self.volume_dir),
        ] {
            if !path.is_absolute() {
                return bad(format!("{name} path must be absolute: {}", path.display()));
            }
        }
        if self.firecracker_bin.file_name().is_none() {
            return bad("firecracker binary path has no file name".into());
        }
        for (name, img) in [("kernel", &self.kernel), ("rootfs", &self.rootfs)] {
            if !is_sha256_hex(&img.sha256) {
                return bad(format!(
                    "{name} SHA-256 must be 64 lowercase hex characters"
                ));
            }
        }
        if self.uid_base == 0 {
            return bad("VMs must not run as uid 0 (UGGLA_FC_UID_BASE)".into());
        }
        if self.max_vms == 0 || self.uid_base.checked_add(self.max_vms).is_none() {
            return bad("UGGLA_FC_MAX_VMS must be at least 1 and fit after the uid base".into());
        }
        let socket = super::jailer::VmLayout::new(
            self,
            uggla_core::SandboxId::from_uuid(uuid::Uuid::nil()),
            uuid::Uuid::nil(),
            0,
        )
        .channel_socket();
        if socket.as_os_str().len() > MAX_SOCKET_PATH {
            return bad(format!(
                "UGGLA_FC_CHROOT_BASE is too long: a VM's socket would be {} bytes, and Unix \
                 allows {MAX_SOCKET_PATH}",
                socket.as_os_str().len()
            ));
        }
        if self.boot_args.chars().any(|c| c.is_control()) {
            return bad("boot args must be a single line".into());
        }
        if self.boot_timeout.is_zero() {
            return bad("boot timeout must be positive".into());
        }
        Ok(())
    }

    /// Checks this host can actually run jailed microVMs. Every problem is listed, and any
    /// problem is an error: the caller must not fall back to a weaker driver.
    pub fn preflight(&self) -> Result<(), DriverError> {
        let mut problems = Vec::new();
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.kvm_device)
        {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => problems.push(format!(
                "no KVM device at {} (this host has no hardware virtualisation exposed)",
                self.kvm_device.display()
            )),
            Err(e) => problems.push(format!("cannot open {}: {e}", self.kvm_device.display())),
        }
        for (name, path) in [
            ("firecracker", &self.firecracker_bin),
            ("jailer", &self.jailer_bin),
        ] {
            if !is_executable(path) {
                problems.push(format!(
                    "{name} not found or not executable at {}",
                    path.display()
                ));
            }
        }
        for (name, path) in [("kernel", &self.kernel.path), ("rootfs", &self.rootfs.path)] {
            if !path.is_file() {
                problems.push(format!("{name} image missing at {}", path.display()));
            }
        }
        if !self.chroot_base.is_dir() {
            problems.push(format!(
                "chroot base {} does not exist",
                self.chroot_base.display()
            ));
        }
        if !nix::unistd::geteuid().is_root() {
            problems.push("the jailer needs root; this process is not running as root".into());
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(DriverError::IsolationUnavailable(problems.join("; ")))
        }
    }
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
pub(crate) fn test_config(dir: &Path) -> FirecrackerConfig {
    FirecrackerConfig {
        firecracker_bin: dir.join("bin/firecracker"),
        jailer_bin: dir.join("bin/jailer"),
        kernel: PinnedImage {
            path: dir.join("images/vmlinux"),
            sha256: "0".repeat(64),
        },
        rootfs: PinnedImage {
            path: dir.join("images/rootfs.ext4"),
            sha256: "0".repeat(64),
        },
        chroot_base: dir.join("jail"),
        volume_dir: dir.join("jail/volumes"),
        kvm_device: dir.join("no-such-kvm"),
        uid_base: 900_000,
        max_vms: 4,
        boot_args: DEFAULT_BOOT_ARGS.into(),
        boot_timeout: Duration::from_secs(5),
        bot_root: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sound_config_validates() {
        let dir = tempfile::tempdir().unwrap();
        test_config(dir.path()).validate().unwrap();
    }

    #[test]
    fn unsafe_or_malformed_settings_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = test_config(dir.path());
        type Mutation = Box<dyn Fn(&mut FirecrackerConfig)>;
        let cases: Vec<(&str, Mutation)> = vec![
            ("uid 0", Box::new(|c| c.uid_base = 0)),
            ("no vms", Box::new(|c| c.max_vms = 0)),
            ("uid overflow", Box::new(|c| c.uid_base = u32::MAX)),
            ("short digest", Box::new(|c| c.kernel.sha256 = "abc".into())),
            (
                "upper digest",
                Box::new(|c| c.rootfs.sha256 = "A".repeat(64)),
            ),
            (
                "relative path",
                Box::new(|c| c.jailer_bin = "jailer".into()),
            ),
            (
                "multi-line args",
                Box::new(|c| c.boot_args = "a\ninit=/bin/sh".into()),
            ),
            (
                "chroot base too deep",
                Box::new(|c| c.chroot_base = Path::new("/").join("x".repeat(60))),
            ),
            (
                "zero timeout",
                Box::new(|c| c.boot_timeout = Duration::ZERO),
            ),
        ];
        for (name, mutate) in cases {
            let mut cfg = base.clone();
            mutate(&mut cfg);
            assert!(
                matches!(cfg.validate(), Err(DriverError::IsolationUnavailable(_))),
                "{name} should be refused"
            );
        }
    }

    #[test]
    fn preflight_fails_closed_without_kvm_and_names_every_gap() {
        let dir = tempfile::tempdir().unwrap();
        let err = test_config(dir.path()).preflight().unwrap_err();
        let DriverError::IsolationUnavailable(msg) = err else {
            panic!("wrong error: {err:?}");
        };
        assert!(msg.contains("no KVM device"), "{msg}");
        assert!(msg.contains("firecracker not found"), "{msg}");
        assert!(msg.contains("jailer not found"), "{msg}");
        assert!(msg.contains("kernel image missing"), "{msg}");
        assert!(msg.contains("chroot base"), "{msg}");
    }

    #[test]
    fn a_switch_is_on_off_or_an_error() {
        assert_eq!(parse_switch(" On "), Some(true));
        assert_eq!(parse_switch("0"), Some(false));
        assert_eq!(parse_switch("yep"), None);
    }

    #[test]
    fn from_env_needs_pinned_images() {
        // Only the digests' absence is checked here; the variables are not set in tests.
        if std::env::var_os("UGGLA_FC_KERNEL").is_none() {
            assert!(matches!(
                FirecrackerConfig::from_env(),
                Err(DriverError::IsolationUnavailable(_))
            ));
        }
    }
}
