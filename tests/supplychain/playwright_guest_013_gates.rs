//! Playwright in the bot computer image (013-bot-computer): the image pins playwright-core,
//! never downloads a browser, and points Playwright at a wrapper that keeps Chromium's own
//! sandbox on. The wrapper itself is run here against a stand-in Chromium.

use std::fs;
use std::path::PathBuf;

fn guest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("infra/docker/guest")
}

fn read(rel: &str) -> String {
    fs::read_to_string(guest_dir().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn the_image_pins_playwright_core_and_points_it_at_the_sandboxed_wrapper() {
    let dockerfile = read("Dockerfile");
    for needed in [
        "PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1",
        "PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH=/usr/local/bin/uggla-chromium",
        "npm ci --ignore-scripts",
        "COPY uggla-chromium /usr/local/bin/uggla-chromium",
        "/usr/local/share/uggla/playwright-smoke.mjs",
    ] {
        assert!(dockerfile.contains(needed), "Dockerfile lacks `{needed}`");
    }
    // The image still ends as the unprivileged user.
    let last_user = dockerfile
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with("USER "))
        .expect("a USER line");
    assert_eq!(last_user.trim(), "USER 65534:65534");

    let manifest: serde_json::Value =
        serde_json::from_str(&read("playwright/package.json")).expect("package.json");
    let lock: serde_json::Value =
        serde_json::from_str(&read("playwright/package-lock.json")).expect("package-lock.json");
    let deps = manifest["dependencies"].as_object().expect("dependencies");
    assert_eq!(
        deps.keys().collect::<Vec<_>>(),
        ["playwright-core"],
        "only playwright-core is preinstalled"
    );
    let wanted = deps["playwright-core"].as_str().unwrap();
    assert!(
        wanted.chars().all(|c| c.is_ascii_digit() || c == '.'),
        "playwright-core is pinned to an exact version, not `{wanted}`"
    );
    let locked = &lock["packages"]["node_modules/playwright-core"];
    assert_eq!(locked["version"], wanted);
    assert!(
        locked["integrity"]
            .as_str()
            .is_some_and(|i| i.starts_with("sha512-")),
        "the lockfile carries the package's hash"
    );
    assert!(
        locked["resolved"]
            .as_str()
            .is_some_and(|r| r.starts_with("https://registry.npmjs.org/")),
        "playwright-core comes from the npm registry"
    );
    let packages = lock["packages"].as_object().unwrap();
    assert_eq!(packages.len(), 2, "playwright-core has no dependencies");

    // The build script puts every file the Dockerfile copies into the build context.
    let build = fs::read_to_string(guest_dir().join("../../../scripts/build-guest-image.sh"))
        .expect("build script");
    for copied in ["uggla-chromium", "playwright/"] {
        assert!(
            build.contains(copied),
            "build-guest-image.sh does not copy {copied}"
        );
    }
}

#[test]
fn the_wrapper_runs_the_image_chromium() {
    let wrapper = read("uggla-chromium");
    assert!(wrapper.contains("real=/usr/lib/chromium/chromium"));
    assert!(read("Dockerfile").contains("UGGLA_BROWSER_BIN=/usr/lib/chromium/chromium"));
}

#[cfg(unix)]
mod wrapper {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use super::read;

    /// Runs the wrapper with a stand-in Chromium that prints its arguments, one per line.
    fn run(args: &[&str], proxy: Option<&str>) -> (Vec<String>, String) {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("chromium");
        std::fs::write(&fake, "#!/bin/sh\nfor a do printf '%s\\n' \"$a\"; done\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let script = read("uggla-chromium").replace(
            "real=/usr/lib/chromium/chromium",
            &format!("real={}", fake.display()),
        );
        let wrapper = dir.path().join("uggla-chromium");
        std::fs::write(&wrapper, script).unwrap();
        let mut cmd = Command::new("/bin/sh");
        cmd.arg(&wrapper)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin");
        if let Some(p) = proxy {
            cmd.env("HTTPS_PROXY", p);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        (
            String::from_utf8(out.stdout)
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    #[test]
    fn playwrights_sandbox_off_flags_never_reach_chromium() {
        // What playwright-core passes by default, plus the other ways to switch the sandbox off.
        let (args, said) = run(
            &[
                "--disable-field-trial-config",
                "--no-sandbox",
                "--headless",
                "--disable-setuid-sandbox",
                "--no-zygote",
                "--single-process",
                "--disable-seccomp-filter-sandbox",
                "--disable-namespace-sandbox",
                "--user-data-dir=/workspace/.tmp/pw-1",
                "--remote-debugging-pipe",
                "about:blank",
            ],
            None,
        );
        assert_eq!(
            args,
            [
                "--disable-field-trial-config",
                "--headless",
                "--user-data-dir=/workspace/.tmp/pw-1",
                "--remote-debugging-pipe",
                "about:blank",
            ]
        );
        assert!(said.contains("ignored --no-sandbox"), "{said}");
        assert_eq!(said.lines().count(), 6, "{said}");
    }

    #[test]
    fn the_egress_proxy_is_used_unless_the_caller_names_one() {
        let (args, _) = run(&["--headless"], Some("http://127.0.0.1:8888"));
        assert_eq!(args, ["--proxy-server=http://127.0.0.1:8888", "--headless"]);
        let (args, _) = run(
            &["--proxy-server=http://127.0.0.1:9999", "--headless"],
            Some("http://127.0.0.1:8888"),
        );
        assert_eq!(args, ["--proxy-server=http://127.0.0.1:9999", "--headless"]);
        let (args, _) = run(&["--headless"], None);
        assert_eq!(args, ["--headless"]);
    }

    #[test]
    fn arguments_with_spaces_and_quotes_pass_through_whole() {
        let odd = "--user-agent=Owl \"test\" bot; $(echo no)";
        let (args, said) = run(&[odd, "https://a.example/?q=a b"], None);
        assert_eq!(args, [odd, "https://a.example/?q=a b"]);
        assert!(said.is_empty(), "{said}");
    }
}
