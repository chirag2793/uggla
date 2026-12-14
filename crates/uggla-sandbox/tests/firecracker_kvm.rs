//! Boots a real Firecracker microVM through the driver. Skips (passes with a note) unless the
//! host has '/dev/kvm' and the 'UGGLA_FC_*' settings point at a jailer, Firecracker, a kernel
//! and a guest rootfs with 'sandboxd' started from its init with
//! 'UGGLA_BOOT_CONFIG_DEVICE=/dev/vdc'. Needs root (the jailer does).
//!
//! ```text
//! sudo -E UGGLA_FC_KERNEL=/srv/images/vmlinux UGGLA_FC_KERNEL_SHA256=... \
//!   UGGLA_FC_ROOTFS=/srv/images/rootfs.ext4 UGGLA_FC_ROOTFS_SHA256=... \
//!   cargo test -p uggla-sandbox --features firecracker --test firecracker_kvm -- --nocapture
//! ```
#![cfg(all(feature = "firecracker", target_os = "linux"))]

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use uggla_core::SandboxId;
use uggla_sandbox::driver::{SandboxDriver, SandboxQuota, SandboxSpec};
use uggla_sandbox::drivers::firecracker::api::{FirecrackerApi as _, UdsApi};
use uggla_sandbox::drivers::firecracker::jailer::{
    API_SOCKET_FILE, BOOT_CONFIG_FILE, KERNEL_FILE, ROOTFS_FILE, VSOCK_FILE, VmSizing,
    WORKSPACE_FILE, instance_start, machine_requests,
};
use uggla_sandbox::drivers::firecracker::{FirecrackerConfig, FirecrackerDriver};
use uggla_sandbox::egress::EgressPolicyConfig;
use uggla_sandbox::host_channel::HostChannelListener;
use uggla_sandbox::microvm_boot::{CHANNEL_VSOCK_PORT, MicroVmBootConfig};

fn skip_reason() -> Option<String> {
    if !Path::new("/dev/kvm").exists() {
        return Some("no /dev/kvm on this host".into());
    }
    if std::env::var_os("UGGLA_FC_KERNEL").is_none() {
        return Some("UGGLA_FC_KERNEL and the other UGGLA_FC_* settings are not set".into());
    }
    None
}

#[tokio::test]
async fn boots_a_real_microvm_and_runs_a_command_kvm() {
    if let Some(why) = skip_reason() {
        eprintln!("skipping the KVM boot test: {why}");
        return;
    }
    // From here on every failure is real: KVM is present and the images are configured.
    let cfg = FirecrackerConfig::from_env().expect("UGGLA_FC_* settings");
    let driver = FirecrackerDriver::new(cfg).expect("host preflight");
    let spec = SandboxSpec {
        sandbox_id: SandboxId::new(),
        bot_id: uuid::Uuid::new_v4(),
        image: String::new(),
        workspace_dir: "/unused".into(),
        channel_dir: "/unused".into(),
        egress_proxy_addr: ([127, 0, 0, 1], 0).into(),
        egress_policy: EgressPolicyConfig::default(),
        start_token: rand_token(),
        quotas: SandboxQuota::default(),
    };
    let id = spec.sandbox_id;
    driver.create(spec).await.unwrap();
    driver.start(id).await.expect("boot and guest Hello");
    let out = driver
        .exec(
            id,
            "uname",
            &["-r".into()],
            BTreeMap::new(),
            None,
            10_000,
            None,
        )
        .await
        .unwrap();
    eprintln!(
        "guest kernel: {}",
        String::from_utf8_lossy(&out.stdout).trim()
    );
    assert_eq!(out.exit_code, 0);
    // No network interface: only loopback exists inside.
    let out = driver
        .exec(
            id,
            "ls",
            &["/sys/class/net".into()],
            BTreeMap::new(),
            None,
            10_000,
            None,
        )
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "lo");
    driver.destroy(id).await.unwrap();
}

fn rand_token() -> [u8; 32] {
    let mut t = [0u8; 32];
    let a = uuid::Uuid::new_v4();
    let b = uuid::Uuid::new_v4();
    t[..16].copy_from_slice(a.as_bytes());
    t[16..].copy_from_slice(b.as_bytes());
    t
}

/// Boots the same kernel, rootfs and VM settings without the jailer, so it needs `/dev/kvm` but
/// not root. It checks the guest image and the vsock channel, not the jail around the VM.
#[tokio::test]
async fn boots_the_guest_image_without_the_jailer_kvm() {
    if let Some(why) = skip_reason() {
        eprintln!("skipping the unjailed KVM boot test: {why}");
        return;
    }
    let cfg = FirecrackerConfig::from_env().expect("UGGLA_FC_* settings");
    let dir = tempfile::tempdir().unwrap();
    let at = |file: &str| dir.path().join(file);
    std::fs::copy(&cfg.kernel.path, at(KERNEL_FILE)).unwrap();
    std::fs::copy(&cfg.rootfs.path, at(ROOTFS_FILE)).unwrap();
    std::fs::File::create(at(WORKSPACE_FILE))
        .unwrap()
        .set_len(64 << 20)
        .unwrap();
    let mkfs = std::process::Command::new("mkfs.ext4")
        .arg("-q")
        .arg(at(WORKSPACE_FILE))
        .status()
        .unwrap();
    assert!(mkfs.success());

    let sandbox_id = SandboxId::new();
    let token = rand_token();
    let boot = MicroVmBootConfig::new(sandbox_id, &token);
    std::fs::write(at(BOOT_CONFIG_FILE), boot.encode().unwrap()).unwrap();
    // A guest-initiated vsock connection to port P arrives on `<uds_path>_P`.
    let listener = HostChannelListener::bind(
        &at(&format!("{VSOCK_FILE}_{CHANNEL_VSOCK_PORT}")),
        sandbox_id,
        token,
    )
    .await
    .unwrap();

    let console = std::fs::File::create(at("console.log")).unwrap();
    let api_socket = at(API_SOCKET_FILE);
    let mut vm = tokio::process::Command::new(&cfg.firecracker_bin)
        .arg("--api-sock")
        .arg(&api_socket)
        .stdin(std::process::Stdio::null())
        .stdout(console.try_clone().unwrap())
        .stderr(console)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !api_socket.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Firecracker API socket");

    // The driver's API client and requests, with paths in this folder instead of in a jail.
    let api = UdsApi::new(api_socket);
    let sizing = VmSizing::from_quota(&SandboxQuota::default());
    for (route, mut body) in machine_requests(&cfg, &sizing) {
        for key in ["kernel_image_path", "path_on_host", "uds_path"] {
            if let Some(value) = body.get_mut(key) {
                let file = value.as_str().unwrap().trim_start_matches('/').to_string();
                *value = at(&file).to_string_lossy().into_owned().into();
            }
        }
        api.put(&route, &body).await.unwrap();
    }
    let (route, body) = instance_start();
    api.put(&route, &body).await.unwrap();

    let started = std::time::Instant::now();
    let session =
        tokio::time::timeout(Duration::from_secs(30), listener.accept_authenticated()).await;
    let Ok(Ok(mut guest)) = session else {
        panic!(
            "the guest did not connect; console:\n{}",
            std::fs::read_to_string(at("console.log")).unwrap_or_default()
        );
    };
    eprintln!("guest connected after {:?}", started.elapsed());

    let script = "uname -r; id -u; ls /sys/class/net; \
                  echo kept > /workspace/note && cat /workspace/note; \
                  touch /etc/x 2>/dev/null && echo root-writable || echo root-read-only";
    let out = guest
        .exec(
            "sh",
            &["-c".into(), script.into()],
            BTreeMap::new(),
            None,
            10_000,
            None,
        )
        .await
        .unwrap();
    let printed = String::from_utf8_lossy(&out.stdout);
    eprintln!("guest says:\n{printed}");
    let lines: Vec<&str> = printed.lines().collect();
    // Kernel, an ordinary user, loopback only, a writable workspace, a read-only root.
    assert_eq!(lines[1..], ["1000", "lo", "kept", "root-read-only"]);
    vm.kill().await.unwrap();
}
