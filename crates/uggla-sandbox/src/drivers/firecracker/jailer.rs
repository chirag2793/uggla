//! The per-VM jail: where its files live, the jailer command line, and the Firecracker
//! API requests that describe the machine.
//!
//! Every VM gets no network interface. Its only way out is the vsock channel, which the host
//! serves with the same authenticated control protocol and egress-checked tunnels as the
//! container driver.

use std::ffi::OsString;
use std::path::PathBuf;

use serde_json::{Value, json};
use uggla_core::SandboxId;

use super::config::FirecrackerConfig;
use crate::driver::SandboxQuota;
use crate::microvm_boot::CHANNEL_VSOCK_PORT;

/// File names inside the jail's root. Firecracker sees them as absolute paths there.
pub const KERNEL_FILE: &str = "vmlinux";
pub const ROOTFS_FILE: &str = "rootfs.ext4";
pub const WORKSPACE_FILE: &str = "workspace.ext4";
pub const SYSTEM_FILE: &str = "system.ext4";
pub const BOOT_CONFIG_FILE: &str = "boot-config.img";
pub const API_SOCKET_FILE: &str = "firecracker.socket";
pub const VSOCK_FILE: &str = "v.sock";
/// The guest's vsock context id. Each VM has its own vsock device, so this need not be unique.
pub const GUEST_CID: u32 = 3;
/// Memory the VMM itself may use on top of the guest's RAM, in MiB.
const VMM_OVERHEAD_MIB: u64 = 128;
const MIB: u64 = 1024 * 1024;

/// Where one VM's files are, and who it runs as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmLayout {
    pub sandbox_id: SandboxId,
    /// `<chroot_base>/<exec name>/<id>`: removed whole when the VM stops.
    pub jail_dir: PathBuf,
    /// `<jail_dir>/root`, the VM's chroot.
    pub root: PathBuf,
    /// The bot's persistent workspace volume, outside the jail.
    pub volume: PathBuf,
    /// What the bot changed outside its workspace, when it may be root. Outside the jail too.
    pub system_volume: PathBuf,
    pub uid: u32,
    pub gid: u32,
}

pub(super) fn workspace_volume(cfg: &FirecrackerConfig, bot_id: uuid::Uuid) -> PathBuf {
    cfg.volume_dir.join(format!("{bot_id}.ext4"))
}

pub(super) fn system_volume(cfg: &FirecrackerConfig, bot_id: uuid::Uuid) -> PathBuf {
    cfg.volume_dir.join(format!("{bot_id}.system.ext4"))
}

impl VmLayout {
    #[must_use]
    pub fn new(
        cfg: &FirecrackerConfig,
        sandbox_id: SandboxId,
        bot_id: uuid::Uuid,
        slot: u32,
    ) -> Self {
        let exec_name = cfg
            .firecracker_bin
            .file_name()
            .map_or_else(|| OsString::from("firecracker"), OsString::from);
        let jail_dir = cfg
            .chroot_base
            .join(exec_name)
            .join(sandbox_id.0.to_string());
        let id = cfg.uid_base + slot;
        Self {
            sandbox_id,
            root: jail_dir.join("root"),
            jail_dir,
            volume: workspace_volume(cfg, bot_id),
            system_volume: system_volume(cfg, bot_id),
            uid: id,
            gid: id,
        }
    }

    #[must_use]
    pub fn in_root(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// The host end of guest-initiated vsock connections: Firecracker forwards a guest
    /// connection to port P to the Unix socket `<uds_path>_P`.
    #[must_use]
    pub fn channel_socket(&self) -> PathBuf {
        self.root.join(format!("{VSOCK_FILE}_{CHANNEL_VSOCK_PORT}"))
    }

    #[must_use]
    pub fn api_socket(&self) -> PathBuf {
        self.root.join(API_SOCKET_FILE)
    }

    /// With `--new-pid-ns` the jailer writes the Firecracker pid here.
    #[must_use]
    pub fn pid_file(&self, cfg: &FirecrackerConfig) -> PathBuf {
        let exec_name = cfg.firecracker_bin.file_name().map_or_else(
            || "firecracker".into(),
            |n| n.to_string_lossy().into_owned(),
        );
        self.root.join(format!("{exec_name}.pid"))
    }
}

/// What a quota becomes for the VM and its cgroup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmSizing {
    pub vcpus: u8,
    pub mem_mib: u64,
    /// cgroup v2 `cpu.max` quota per 100 ms period, in microseconds.
    pub cpu_quota_us: u64,
    pub cgroup_memory_bytes: u64,
    pub cgroup_pids: u64,
    pub disk_bytes: u64,
}

impl VmSizing {
    #[must_use]
    pub fn from_quota(q: &SandboxQuota) -> Self {
        let cores = if q.cpu_cores.is_finite() && q.cpu_cores > 0.0 {
            q.cpu_cores.min(32.0)
        } else {
            1.0
        };
        let vcpus = cores.ceil().clamp(1.0, 32.0) as u8;
        let mem_mib = (q.memory_bytes / MIB).max(128);
        Self {
            vcpus,
            mem_mib,
            cpu_quota_us: (cores * 100_000.0).round().max(1_000.0) as u64,
            cgroup_memory_bytes: (mem_mib + VMM_OVERHEAD_MIB) * MIB,
            // The guest's own processes live inside the VM; this only bounds the VMM's threads.
            cgroup_pids: u64::from(vcpus) + 32,
            disk_bytes: q.disk_bytes.max(64 * MIB),
        }
    }
}

/// The jailer command line. The jailer chroots, drops to the VM's uid/gid, joins a fresh
/// cgroup with these limits and a new pid namespace, then runs Firecracker with its default
/// seccomp filters (never `--no-seccomp`).
#[must_use]
pub fn jailer_args(cfg: &FirecrackerConfig, layout: &VmLayout, sizing: &VmSizing) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    let mut push = |a: &str, b: OsString| {
        args.push(a.into());
        args.push(b);
    };
    push("--id", layout.sandbox_id.0.to_string().into());
    push("--exec-file", cfg.firecracker_bin.clone().into_os_string());
    push("--uid", layout.uid.to_string().into());
    push("--gid", layout.gid.to_string().into());
    push(
        "--chroot-base-dir",
        cfg.chroot_base.clone().into_os_string(),
    );
    push("--cgroup-version", "2".into());
    push(
        "--cgroup",
        format!("cpu.max={} 100000", sizing.cpu_quota_us).into(),
    );
    push(
        "--cgroup",
        format!("memory.max={}", sizing.cgroup_memory_bytes).into(),
    );
    push(
        "--cgroup",
        format!("pids.max={}", sizing.cgroup_pids).into(),
    );
    push("--resource-limit", "no-file=2048".into());
    push(
        "--resource-limit",
        format!("fsize={}", sizing.disk_bytes).into(),
    );
    args.push("--new-pid-ns".into());
    args.push("--".into());
    args.push("--api-sock".into());
    args.push(format!("/{API_SOCKET_FILE}").into());
    args
}

/// The machine, in the order it is configured, before `InstanceStart`. There is deliberately
/// no `/network-interfaces` and no `/mmds` request.
#[must_use]
pub fn machine_requests(cfg: &FirecrackerConfig, sizing: &VmSizing) -> Vec<(String, Value)> {
    let mut boot_args = format!("{} uggla.boot_config=/dev/vdc", cfg.boot_args.trim());
    // Drives are named in the order they are added, so the system disk is always the fourth.
    let system = cfg.bot_root.then(|| {
        boot_args.push_str(" uggla.system=/dev/vdd");
        drive("system", SYSTEM_FILE, false, false)
    });
    let mut requests = vec![
        (
            "/machine-config".into(),
            json!({
                "vcpu_count": sizing.vcpus,
                "mem_size_mib": sizing.mem_mib,
                "smt": false,
                "track_dirty_pages": false,
            }),
        ),
        (
            "/boot-source".into(),
            json!({
                "kernel_image_path": format!("/{KERNEL_FILE}"),
                "boot_args": boot_args,
            }),
        ),
        drive("rootfs", ROOTFS_FILE, true, true),
        drive("workspace", WORKSPACE_FILE, false, false),
        drive("bootcfg", BOOT_CONFIG_FILE, false, true),
    ];
    requests.extend(system);
    requests.push((
        "/vsock".into(),
        json!({ "guest_cid": GUEST_CID, "uds_path": format!("/{VSOCK_FILE}") }),
    ));
    requests
}

fn drive(id: &str, file: &str, root: bool, read_only: bool) -> (String, Value) {
    (
        format!("/drives/{id}"),
        json!({
            "drive_id": id,
            "path_on_host": format!("/{file}"),
            "is_root_device": root,
            "is_read_only": read_only,
        }),
    )
}

#[must_use]
pub fn instance_start() -> (String, Value) {
    ("/actions".into(), json!({ "action_type": "InstanceStart" }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::firecracker::config::test_config;

    fn layout(cfg: &FirecrackerConfig) -> VmLayout {
        VmLayout::new(cfg, SandboxId::new(), uuid::Uuid::new_v4(), 2)
    }

    #[test]
    fn each_vm_has_its_own_jail_uid_and_channel_socket() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let l = layout(&cfg);
        assert_eq!(l.uid, 900_002);
        assert_eq!(l.gid, 900_002);
        assert!(l.root.starts_with(cfg.chroot_base.join("firecracker")));
        assert!(l.root.ends_with("root"));
        assert_eq!(l.channel_socket(), l.root.join("v.sock_10240"));
        assert!(l.volume.starts_with(&cfg.volume_dir));
        assert!(!l.volume.starts_with(&l.jail_dir));
        // Unix socket paths are limited to about 108 bytes.
        assert!(l.channel_socket().as_os_str().len() < 108);
    }

    #[test]
    fn the_jailer_drops_privileges_limits_and_keeps_seccomp() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let l = layout(&cfg);
        let sizing = VmSizing::from_quota(&SandboxQuota {
            cpu_cores: 1.5,
            memory_bytes: 1024 * MIB,
            pids_limit: 10,
            disk_bytes: 2048 * MIB,
        });
        let args: Vec<String> = jailer_args(&cfg, &l, &sizing)
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let after = |flag: &str| -> Vec<&str> {
            args.windows(2)
                .filter(|w| w[0] == flag)
                .map(|w| w[1].as_str())
                .collect()
        };
        assert_eq!(after("--uid"), ["900002"]);
        assert_eq!(after("--gid"), ["900002"]);
        assert_eq!(after("--cgroup-version"), ["2"]);
        assert_eq!(
            after("--cgroup"),
            [
                "cpu.max=150000 100000",
                &format!("memory.max={}", (1024 + 128) * MIB),
                "pids.max=34"
            ]
        );
        assert!(args.contains(&"--new-pid-ns".to_string()));
        assert!(!args.iter().any(|a| a.contains("no-seccomp")));
        assert!(
            !args
                .iter()
                .any(|a| a == "--netns" || a.contains("daemonize"))
        );
        assert_eq!(args.last().unwrap(), "/firecracker.socket");
    }

    #[test]
    fn the_machine_has_a_read_only_root_no_nic_and_a_vsock() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_config(dir.path());
        let sizing = VmSizing::from_quota(&SandboxQuota::default());
        let reqs = machine_requests(&cfg, &sizing);
        let paths: Vec<&str> = reqs.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/machine-config",
                "/boot-source",
                "/drives/rootfs",
                "/drives/workspace",
                "/drives/bootcfg",
                "/vsock"
            ]
        );
        assert!(
            !paths
                .iter()
                .any(|p| p.contains("network") || p.contains("mmds"))
        );
        let get = |p: &str| reqs.iter().find(|(q, _)| q == p).unwrap().1.clone();
        assert_eq!(get("/drives/rootfs")["is_read_only"], true);
        assert_eq!(get("/drives/rootfs")["is_root_device"], true);
        assert_eq!(get("/drives/workspace")["is_read_only"], false);
        assert_eq!(get("/drives/bootcfg")["is_read_only"], true);
        assert_eq!(get("/machine-config")["smt"], false);
        assert_eq!(get("/vsock")["guest_cid"], GUEST_CID);
        let args = get("/boot-source")["boot_args"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(args.ends_with("uggla.boot_config=/dev/vdc"), "{args}");
    }

    #[test]
    fn a_bot_that_may_be_root_gets_a_system_disk_and_still_a_read_only_image() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = test_config(dir.path());
        cfg.bot_root = true;
        let reqs = machine_requests(&cfg, &VmSizing::from_quota(&SandboxQuota::default()));
        let drives: Vec<&str> = reqs
            .iter()
            .filter_map(|(p, _)| p.strip_prefix("/drives/"))
            .collect();
        assert_eq!(drives, ["rootfs", "workspace", "bootcfg", "system"]);
        let get = |p: &str| &reqs.iter().find(|(q, _)| q == p).unwrap().1;
        assert_eq!(get("/drives/rootfs")["is_read_only"], true);
        assert_eq!(get("/drives/system")["is_read_only"], false);
        let args = get("/boot-source")["boot_args"].as_str().unwrap();
        assert!(
            args.ends_with("uggla.boot_config=/dev/vdc uggla.system=/dev/vdd"),
            "{args}"
        );
        assert!(!reqs.iter().any(|(p, _)| p.contains("network")));
    }

    #[test]
    fn odd_quotas_still_give_a_bootable_bounded_machine() {
        let s = VmSizing::from_quota(&SandboxQuota {
            cpu_cores: f64::NAN,
            memory_bytes: 1,
            pids_limit: 0,
            disk_bytes: 0,
        });
        assert_eq!((s.vcpus, s.mem_mib), (1, 128));
        assert_eq!(s.cpu_quota_us, 100_000);
        let s = VmSizing::from_quota(&SandboxQuota {
            cpu_cores: 500.0,
            ..SandboxQuota::default()
        });
        assert_eq!(s.vcpus, 32);
    }
}
