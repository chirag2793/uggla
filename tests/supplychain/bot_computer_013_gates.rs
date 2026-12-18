use std::fs;
use std::path::{Path, PathBuf};

use uggla_guest::browser::launch::{ChromiumLaunchConfig, build_chromium_args};
use uggla_sandbox::container::ContainerDriver;
use uggla_sandbox::driver::{SandboxQuota, SandboxSpec};
use uggla_sandbox::egress::EgressPolicyConfig;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if !dir.exists() {
        return;
    }
    for entry in fs::read_dir(dir).expect("read_dir") {
        let entry = entry.expect("dir entry");
        let p = entry.path();
        if p.is_dir() {
            collect_rs_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

#[test]
fn bot_computer_013_supplychain_guest_sandbox_fuzz_and_no_unsafe_gates() {
    let root = repo_root();

    // 1. Guest Dockerfile & third-party licenses present, unprivileged USER, zero --no-sandbox.
    let df =
        fs::read_to_string(root.join("infra/docker/guest/Dockerfile")).expect("guest Dockerfile");
    assert!(
        df.contains("chromium"),
        "guest Dockerfile must install chromium"
    );
    assert!(
        df.contains("USER 65534:65534"),
        "guest container must run as unprivileged user"
    );
    assert!(
        !df.lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .any(|l| l.contains("--no-sandbox")),
        "guest Dockerfile must never pass --no-sandbox"
    );
    let licenses = fs::read_to_string(root.join("infra/docker/guest/LICENSES.txt"))
        .expect("infra/docker/guest/LICENSES.txt");
    assert!(licenses.contains("Chromium"));

    // 2. Chromium launch args never pass --no-sandbox and bind loopback proxy + profile dir.
    // The same holds when the browser is shown on the desktop.
    for on_desktop in [false, true] {
        let args = build_chromium_args(&ChromiumLaunchConfig {
            proxy_url: "http://127.0.0.1:8888".into(),
            profile_dir: "/workspace/.chrome-profile".into(),
            on_desktop,
        });
        assert!(!args.iter().any(|a| a.contains("no-sandbox")));
        assert!(
            args.iter()
                .any(|a| a == "--proxy-server=http://127.0.0.1:8888")
        );
        // DevTools over a private pipe only: no port the bot's shell could connect to.
        assert!(args.iter().any(|a| a == "--remote-debugging-pipe"));
        assert!(
            !args
                .iter()
                .any(|a| a.starts_with("--remote-debugging-port"))
        );
    }

    // 3. Browser container config preserves cap_drop ALL, no-new-privileges, network_mode none, seccomp profile.
    let spec = SandboxSpec {
        sandbox_id: uggla_core::SandboxId::new(),
        bot_id: uuid::Uuid::new_v4(),
        image: "uggla/guest:s1".into(),
        workspace_dir: PathBuf::from("/tmp/ws"),
        channel_dir: PathBuf::from("/tmp/ch"),
        egress_proxy_addr: ([127, 0, 0, 1], 8888).into(),
        egress_policy: EgressPolicyConfig::default(),
        start_token: [0x11u8; 32],
        quotas: SandboxQuota::default(),
    };
    let body = ContainerDriver::build_browser_container_config(&spec);
    let hc = body.host_config.expect("host_config");
    assert_eq!(hc.cap_drop.as_deref(), Some(&["ALL".to_string()][..]));
    assert_eq!(hc.network_mode.as_deref(), Some("none"));
    let sec_opts = hc.security_opt.unwrap_or_default();
    assert!(sec_opts.iter().any(|s| s == "no-new-privileges:true"));
    assert!(sec_opts.iter().any(|s| s.starts_with("seccomp=")));

    // 4. Zero unsafe blocks in 013 computer modules.
    let mut files = Vec::new();
    collect_rs_files(&root.join("crates/uggla-guest/src/browser"), &mut files);
    files.push(root.join("crates/uggla-guest/src/proxy_bridge.rs"));
    files.push(root.join("crates/uggla-sandbox/src/seccomp_chromium.rs"));
    files.push(root.join("crates/uggla-agent/src/computer_api.rs"));
    for f in files {
        let src = fs::read_to_string(&f).expect("read rs");
        assert!(
            !src.contains("unsafe {") && !src.contains("unsafe fn "),
            "forbidden unsafe block in 013 module: {}",
            f.display()
        );
    }

    // 5. All 4 fuzz targets checked in and declared in crates/uggla-sandbox/fuzz/Cargo.toml.
    let fuzz_toml = fs::read_to_string(root.join("crates/uggla-sandbox/fuzz/Cargo.toml"))
        .expect("fuzz Cargo.toml");
    for name in [
        "cdp_ax_tree",
        "proxy_request_line",
        "download_filename",
        "host_guest_frame",
    ] {
        assert!(
            fuzz_toml.contains(&format!("name = \"{name}\"")),
            "missing fuzz target `{name}` in fuzz Cargo.toml"
        );
        assert!(
            root.join(format!("crates/uggla-sandbox/fuzz/fuzz_targets/{name}.rs"))
                .exists(),
            "missing fuzz target file {name}.rs"
        );
    }
}
