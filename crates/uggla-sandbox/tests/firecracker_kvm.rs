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

use uggla_core::SandboxId;
use uggla_sandbox::driver::{SandboxDriver, SandboxQuota, SandboxSpec};
use uggla_sandbox::drivers::firecracker::{FirecrackerConfig, FirecrackerDriver};
use uggla_sandbox::egress::EgressPolicyConfig;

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
