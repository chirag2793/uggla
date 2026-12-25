//! The Firecracker driver with a real guest and no KVM: QEMU emulates the CPU and
//! `vhost-device-vsock` plays Firecracker's vsock device (it names its Unix sockets the same
//! way). The driver, the disks it makes, the kernel, the guest image, its init, `sandboxd` and
//! the authenticated channel are the real ones. What this does not show is Firecracker itself
//! or the jail around it; that is `firecracker_kvm.rs`.
//!
//! Skips (passes with a note) unless these are set:
//!
//! ```text
//! UGGLA_FC_EMULATED=1 UGGLA_FC_KERNEL=vmlinux UGGLA_FC_ROOTFS=rootfs.ext4 \
//!   UGGLA_VHOST_VSOCK_BIN=vhost-device-vsock \
//!   cargo test -p uggla-sandbox --features firecracker --test firecracker_emulated -- --nocapture
//! ```
#![cfg(all(feature = "firecracker", target_os = "linux"))]

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use sha2::Digest as _;
use uggla_core::SandboxId;
use uggla_sandbox::computer::ComputerDriver as _;
use uggla_sandbox::driver::{DriverError, SandboxDriver as _, SandboxQuota, SandboxSpec};
use uggla_sandbox::drivers::firecracker::api::FirecrackerApi;
use uggla_sandbox::drivers::firecracker::jailer::VmLayout;
use uggla_sandbox::drivers::firecracker::{
    FirecrackerConfig, FirecrackerDriver, LocalVmHost, PinnedImage, VmHost,
};
use uggla_sandbox::egress::EgressPolicyConfig;

type Children = Arc<Mutex<HashMap<PathBuf, Vec<tokio::process::Child>>>>;

/// Turns the machine the driver describes into a QEMU command line.
struct QemuApi {
    root: PathBuf,
    vsock_bin: PathBuf,
    asked: Mutex<Vec<(String, Value)>>,
    children: Children,
}

fn runtime(what: &str, e: impl std::fmt::Display) -> DriverError {
    DriverError::Runtime(format!("{what}: {e}"))
}

impl QemuApi {
    fn in_root(&self, path: &Value) -> PathBuf {
        self.root
            .join(path.as_str().unwrap().trim_start_matches('/'))
    }

    async fn power_on(&self) -> Result<(), DriverError> {
        let asked = self.asked.lock().unwrap().clone();
        let get = |p: &str| asked.iter().find(|(q, _)| q == p).map(|(_, v)| v.clone());
        let machine = get("/machine-config").unwrap();
        let boot = get("/boot-source").unwrap();
        let vsock = get("/vsock").unwrap();

        let device_socket = self.root.join("vhost.sock");
        let device = tokio::process::Command::new(&self.vsock_bin)
            .arg("--guest-cid")
            .arg(vsock["guest_cid"].to_string())
            .arg("--socket")
            .arg(&device_socket)
            .arg("--uds-path")
            .arg(self.in_root(&vsock["uds_path"]))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| runtime("vhost-device-vsock", e))?;
        for _ in 0..100 {
            if device_socket.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let mem = format!("{}M", machine["mem_size_mib"]);
        let mut qemu = tokio::process::Command::new("qemu-system-x86_64");
        qemu.args(["-M", "microvm,acpi=on,memory-backend=mem"])
            .args(["-accel", "tcg,thread=multi", "-cpu", "max"])
            .args(["-smp", &machine["vcpu_count"].to_string(), "-m", &mem])
            .arg("-object")
            .arg(format!("memory-backend-memfd,id=mem,size={mem},share=on"))
            .args(["-nodefaults", "-no-user-config", "-nographic", "-no-reboot"])
            .arg("-serial")
            .arg(format!("file:{}", self.root.join("console.log").display()))
            .arg("-kernel")
            .arg(self.in_root(&boot["kernel_image_path"]))
            .arg("-append")
            .arg(format!(
                "console=ttyS0 root=/dev/vda ro {}",
                boot["boot_args"].as_str().unwrap()
            ));
        for (_, drive) in asked.iter().filter(|(p, _)| p.starts_with("/drives/")) {
            let id = drive["drive_id"].as_str().unwrap();
            let read_only = if drive["is_read_only"] == true {
                "on"
            } else {
                "off"
            };
            qemu.arg("-drive").arg(format!(
                "id={id},file={},format=raw,if=none,readonly={read_only}",
                self.in_root(&drive["path_on_host"]).display()
            ));
            qemu.arg("-device")
                .arg(format!("virtio-blk-device,drive={id}"));
        }
        let vm = qemu
            .arg("-chardev")
            .arg(format!("socket,id=vsock,path={}", device_socket.display()))
            .args(["-device", "vhost-user-vsock-device,chardev=vsock"])
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| runtime("qemu-system-x86_64", e))?;
        self.children
            .lock()
            .unwrap()
            .insert(self.root.clone(), vec![vm, device]);
        Ok(())
    }
}

#[async_trait]
impl FirecrackerApi for QemuApi {
    async fn put(&self, path: &str, body: &Value) -> Result<(), DriverError> {
        if path == "/actions" {
            return self.power_on().await;
        }
        self.asked
            .lock()
            .unwrap()
            .push((path.to_string(), body.clone()));
        Ok(())
    }
}

struct QemuHost {
    vsock_bin: PathBuf,
    children: Children,
}

#[async_trait]
impl VmHost for QemuHost {
    async fn format_volume(&self, volume: &Path) -> Result<(), DriverError> {
        LocalVmHost::new().format_volume(volume).await
    }
    async fn grant(&self, _layout: &VmLayout, _paths: &[PathBuf]) -> Result<(), DriverError> {
        Ok(())
    }
    async fn spawn_jailer(
        &self,
        layout: &VmLayout,
        _jailer: &Path,
        _args: &[OsString],
    ) -> Result<(), DriverError> {
        std::fs::write(layout.api_socket(), b"").map_err(|e| runtime("api socket", e))
    }
    fn api(&self, socket: &Path) -> Arc<dyn FirecrackerApi> {
        Arc::new(QemuApi {
            root: socket.parent().unwrap().to_path_buf(),
            vsock_bin: self.vsock_bin.clone(),
            asked: Mutex::default(),
            children: Arc::clone(&self.children),
        })
    }
    async fn kill(&self, layout: &VmLayout, _pid_file: &Path) -> Result<(), DriverError> {
        let children = self.children.lock().unwrap().remove(&layout.root);
        for mut child in children.into_iter().flatten() {
            let _ = child.kill().await;
        }
        Ok(())
    }
    async fn cleanup(&self, layout: &VmLayout) -> Result<(), DriverError> {
        if std::env::var_os("UGGLA_FC_SHOW_CONSOLE").is_some()
            && let Ok(log) = std::fs::read_to_string(layout.root.join("console.log"))
        {
            eprintln!("guest console:\n{log}");
        }
        let _ = std::fs::remove_dir_all(&layout.jail_dir);
        Ok(())
    }
}

struct Emulated {
    driver: FirecrackerDriver,
    rootfs: PinnedImage,
    _dir: tempfile::TempDir,
}

fn pinned(path: &Path) -> PinnedImage {
    PinnedImage {
        path: path.to_path_buf(),
        sha256: hex::encode(sha2::Sha256::digest(std::fs::read(path).unwrap())),
    }
}

fn emulated(bot_root: bool) -> Option<Emulated> {
    let path = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let (Some(_), Some(kernel), Some(rootfs), Some(vsock_bin)) = (
        path("UGGLA_FC_EMULATED"),
        path("UGGLA_FC_KERNEL"),
        path("UGGLA_FC_ROOTFS"),
        path("UGGLA_VHOST_VSOCK_BIN"),
    ) else {
        eprintln!("skipping the emulated boot: UGGLA_FC_EMULATED and its settings are not set");
        return None;
    };
    let dir = tempfile::tempdir().unwrap();
    let chroot_base = dir.path().join("jail");
    std::fs::create_dir_all(&chroot_base).unwrap();
    let rootfs = pinned(&rootfs);
    let cfg = FirecrackerConfig {
        firecracker_bin: "/usr/local/bin/fc".into(),
        jailer_bin: "/usr/local/bin/jailer".into(),
        kernel: pinned(&kernel),
        rootfs: rootfs.clone(),
        volume_dir: chroot_base.join("volumes"),
        chroot_base,
        kvm_device: "/dev/null".into(),
        uid_base: 910_000,
        max_vms: 2,
        boot_args: "reboot=k panic=1 init=/sbin/uggla-init".into(),
        boot_timeout: Duration::from_secs(120),
        bot_root,
    };
    let host = Arc::new(QemuHost {
        vsock_bin,
        children: Children::default(),
    });
    Some(Emulated {
        driver: FirecrackerDriver::with_host(cfg, host).unwrap(),
        rootfs,
        _dir: dir,
    })
}

fn spec() -> SandboxSpec {
    let mut token = [0u8; 32];
    token[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    token[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    SandboxSpec {
        sandbox_id: SandboxId::new(),
        bot_id: uuid::Uuid::new_v4(),
        image: String::new(),
        workspace_dir: "/unused".into(),
        channel_dir: "/unused".into(),
        egress_proxy_addr: ([127, 0, 0, 1], 0).into(),
        egress_policy: EgressPolicyConfig::default(),
        start_token: token,
        quotas: SandboxQuota {
            cpu_cores: 1.0,
            memory_bytes: 1536 * 1024 * 1024,
            pids_limit: 128,
            disk_bytes: 256 * 1024 * 1024,
        },
    }
}

async fn sh(driver: &FirecrackerDriver, id: SandboxId, script: &str) -> String {
    let out = driver
        .exec(
            id,
            "sh",
            &["-c".into(), format!("{{ {script}; }} 2>&1")],
            BTreeMap::new(),
            None,
            60_000,
            None,
        )
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    eprintln!("$ {script}\n{text}");
    text
}

#[tokio::test]
async fn an_ordinary_guest_has_a_terminal_and_only_the_filtered_way_out() {
    let Some(vm) = emulated(false) else { return };
    let spec = spec();
    let id = spec.sandbox_id;
    vm.driver.create(spec).await.unwrap();
    vm.driver.start(id).await.expect("boot and guest Hello");

    assert_eq!(
        sh(&vm.driver, id, "id -un; ls /sys/class/net").await,
        "uggla\nlo"
    );
    let refused = sh(
        &vm.driver,
        id,
        "touch /etc/x || echo no; doas id -u || echo no",
    )
    .await;
    assert_eq!(refused.lines().filter(|l| *l == "no").count(), 2);

    // The proxy inside the guest leads to the host's egress check, which refuses the cloud
    // metadata address.
    let answer = sh(
        &vm.driver,
        id,
        "wget -q -T 20 -O - http://169.254.169.254/latest/meta-data/ || echo refused",
    )
    .await;
    assert!(answer.contains("403"), "{answer}");
    assert!(answer.ends_with("refused"), "{answer}");

    let terminal = uuid::Uuid::new_v4();
    vm.driver.pty_open(id, terminal).await.unwrap();
    let mut seen = vm
        .driver
        .pty_input(id, terminal, b"tty; echo sum=$((40+2))\n".to_vec())
        .await
        .unwrap();
    for _ in 0..50 {
        if String::from_utf8_lossy(&seen).contains("sum=42") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        seen.extend(vm.driver.pty_read(id, terminal).await.unwrap());
    }
    let seen = String::from_utf8_lossy(&seen).into_owned();
    assert!(
        seen.contains("/dev/pts/") && seen.contains("sum=42"),
        "{seen}"
    );
    vm.driver.pty_close(id, terminal).await.unwrap();

    // With the full bot image: the same browser and desktop as in a container.
    if sh(
        &vm.driver,
        id,
        "test -x /usr/lib/chromium/chromium && echo browser",
    )
    .await
        == "browser"
    {
        let opened = vm
            .driver
            .browser_open(id, "http://169.254.169.254/", 2)
            .await;
        eprintln!("browser: {opened:?}");
        let opened = opened.expect("Chromium starts with its sandbox on and shows the refusal");
        let page = vm.driver.browser_read(id, 0, 2_000).await.unwrap();
        eprintln!("page {}: {page:?}", opened.page_id);
        let screen = vm.driver.desktop_screenshot(id, true).await;
        assert!(screen.is_ok(), "{:?}", screen.err());
        let flags = sh(
            &vm.driver,
            id,
            "tr '\\0' ' ' </proc/$(pgrep -o chromium)/cmdline",
        )
        .await;
        assert!(!flags.contains("--no-sandbox"), "{flags}");
    }
    vm.driver.destroy(id).await.unwrap();
}

#[tokio::test]
async fn a_bot_that_is_root_changes_its_own_system_and_never_the_image() {
    let Some(vm) = emulated(true) else { return };
    let spec = spec();
    let id = spec.sandbox_id;
    vm.driver.create(spec).await.unwrap();
    vm.driver.start(id).await.expect("boot and guest Hello");

    assert_eq!(sh(&vm.driver, id, "id -un; sudo id -u").await, "uggla\n0");
    // The bot's own commands run as root only when it asks, and root still has no other way out.
    assert_eq!(sh(&vm.driver, id, "doas ls /sys/class/net").await, "lo");
    sh(
        &vm.driver,
        id,
        "echo mine | doas tee /etc/uggla-was-here; echo kept > note; doas apk --version",
    )
    .await;
    if let Some(package) = std::env::var_os("UGGLA_FC_TEST_APK") {
        let bytes = std::fs::read(package).unwrap();
        vm.driver.put_file(id, "test.apk", &bytes).await.unwrap();
        let said = sh(
            &vm.driver,
            id,
            "doas apk add --no-network --repositories-file /dev/null --allow-untrusted ./test.apk",
        )
        .await;
        assert!(said.contains("OK:"), "{said}");
    }

    // Stopping writes the guest's disks first: nothing here asks for it.
    vm.driver.stop(id).await.unwrap();
    vm.driver.start(id).await.expect("second boot");
    assert_eq!(
        sh(&vm.driver, id, "cat /etc/uggla-was-here note").await,
        "mine\nkept"
    );
    vm.driver.destroy(id).await.unwrap();
    assert_eq!(pinned(&vm.rootfs.path), vm.rootfs, "the image is unchanged");
}
