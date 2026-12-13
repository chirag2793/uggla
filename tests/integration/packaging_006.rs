//! The headless tarball, built by `dist/package.sh` and installed by its own `install.sh`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::tempdir;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn run(cmd: &mut Command) -> bool {
    cmd.output().unwrap().status.success()
}

/// A signing key pair made for this test.
fn keys(dir: &Path, name: &str) -> (PathBuf, PathBuf) {
    let private = dir.join(format!("{name}.key"));
    let public = dir.join(format!("{name}.pub"));
    assert!(run(Command::new("openssl")
        .args([
            "ecparam",
            "-name",
            "prime256v1",
            "-genkey",
            "-noout",
            "-out"
        ])
        .arg(&private)));
    assert!(run(Command::new("openssl")
        .args(["ec", "-pubout", "-in"])
        .arg(&private)
        .arg("-out")
        .arg(&public)));
    (private, public)
}

/// Packages stand-in binaries that print `version`, and unpacks the tarball.
fn bundle(tmp: &Path, version: &str, key: &Path) -> PathBuf {
    let bins = tmp.join(format!("bins-{version}"));
    let web = tmp.join(format!("web-{version}"));
    let out = tmp.join(format!("out-{version}"));
    let unpacked = tmp.join(format!("unpacked-{version}"));
    for dir in [&bins, &web, &unpacked] {
        fs::create_dir_all(dir).unwrap();
    }
    for name in ["server-local", "receipt-verify"] {
        let path = bins.join(name);
        fs::write(&path, format!("#!/bin/sh\necho {version}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(web.join("index.html"), version).unwrap();
    assert!(run(Command::new(repo_root().join("dist/package.sh"))
        .arg(&out)
        .env("UGGLA_VERSION", version)
        .env("UGGLA_BIN_SOURCE", &bins)
        .env("UGGLA_WEB_DIST", &web)
        .env("UGGLA_SIGN_KEY", key)));
    let tarball = fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().ends_with(".tar.gz"))
        .unwrap();
    assert!(run(Command::new("tar")
        .arg("-xzf")
        .arg(&tarball)
        .arg("-C")
        .arg(&unpacked)));
    unpacked.join(format!("uggla-{version}"))
}

struct Target {
    root: PathBuf,
}

impl Target {
    fn install(&self, bundle: &Path, action: &str, extra: &[&str]) -> bool {
        run(Command::new(bundle.join("install.sh"))
            .arg(action)
            .arg("--prefix")
            .arg(self.root.join("usr"))
            .arg("--data-dir")
            .arg(self.root.join("data"))
            .arg("--conf-dir")
            .arg(self.root.join("etc"))
            .arg("--systemd-dir")
            .arg(self.root.join("systemd"))
            .arg("--dry-run")
            .args(extra))
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap_or_default()
    }
}

#[test]
fn only_a_signed_complete_bundle_installs_and_upgrade_rollback_keep_data() {
    let tmp = tempdir().unwrap();
    let (key, public) = keys(tmp.path(), "release");
    let (_, other_public) = keys(tmp.path(), "other");
    let v1 = bundle(tmp.path(), "v1", &key);
    let v2 = bundle(tmp.path(), "v2", &key);
    let target = Target {
        root: tmp.path().join("target"),
    };
    let public = public.to_str().unwrap();
    let signed = ["--pubkey", public];

    // Refused: no key given, or the wrong key.
    assert!(!target.install(&v1, "install", &[]));
    assert!(!target.install(
        &v1,
        "install",
        &["--pubkey", other_public.to_str().unwrap()]
    ));
    assert_eq!(target.read("usr/bin/uggla-server"), "");

    assert!(target.install(&v1, "install", &signed));
    assert!(target.read("usr/bin/uggla-server").contains("v1"));
    assert_eq!(target.read("usr/share/uggla/web/index.html"), "v1");

    // Secrets are generated, root-only, and not in the settings file.
    let token = target.read("etc/credentials/api-token");
    assert_eq!(token.trim().len(), 64);
    for file in ["db-passphrase", "api-token", "llm-api-key"] {
        let mode = fs::metadata(target.root.join("etc/credentials").join(file))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "{file} is readable by others");
    }
    assert!(!target.read("etc/uggla.env").contains(token.trim()));
    let unit = target.read("systemd/uggla.service");
    for directive in [
        "User=uggla",
        "NoNewPrivileges=yes",
        "ProtectSystem=strict",
        "ProtectHome=yes",
        "PrivateTmp=yes",
        "LoadCredential=db-passphrase:",
    ] {
        assert!(unit.contains(directive), "unit lacks {directive}");
    }
    assert!(unit.contains(target.root.join("usr/bin/uggla-server").to_str().unwrap()));

    let state = target.root.join("data/state.db");
    fs::write(&state, b"operator data").unwrap();

    // A file slipped into the bundle, or a changed one, stops the upgrade.
    let extra = v2.join("web/extra.js");
    fs::write(&extra, "alert(1)").unwrap();
    assert!(!target.install(&v2, "upgrade", &signed));
    fs::remove_file(&extra).unwrap();
    let server = v2.join("uggla-server");
    let original = fs::read(&server).unwrap();
    fs::write(&server, "#!/bin/sh\necho evil\n").unwrap();
    assert!(!target.install(&v2, "upgrade", &signed));
    fs::write(&server, original).unwrap();
    assert!(target.read("usr/bin/uggla-server").contains("v1"));

    assert!(target.install(&v2, "upgrade", &signed));
    assert!(target.read("usr/bin/uggla-server").contains("v2"));
    assert_eq!(target.read("etc/credentials/api-token"), token);
    assert_eq!(fs::read(&state).unwrap(), b"operator data");

    assert!(target.install(&v2, "rollback", &[]));
    assert!(target.read("usr/bin/uggla-server").contains("v1"));
    assert_eq!(target.read("usr/share/uggla/web/index.html"), "v1");
    assert_eq!(fs::read(&state).unwrap(), b"operator data");

    // Uninstalling keeps the data and the key that opens it; purge removes both.
    assert!(target.install(&v2, "uninstall", &[]));
    assert!(!target.root.join("usr/bin/uggla-server").exists());
    assert!(!target.root.join("usr/share/uggla").exists());
    assert!(!target.root.join("systemd/uggla.service").exists());
    assert_eq!(fs::read(&state).unwrap(), b"operator data");
    assert_eq!(target.read("etc/credentials/api-token"), token);
    assert!(target.install(&v2, "uninstall", &["--purge"]));
    assert!(!state.exists());
    assert!(!target.root.join("etc").exists());
}

#[test]
fn the_deb_installs_the_server_web_app_and_a_hardened_unit() {
    if !run(Command::new("dpkg-deb").arg("--version")) {
        eprintln!("skipped: dpkg-deb is not installed");
        return;
    }
    let tmp = tempdir().unwrap();
    let bins = tmp.path().join("bins");
    let web = tmp.path().join("web");
    let out = tmp.path().join("out");
    fs::create_dir_all(&bins).unwrap();
    fs::create_dir_all(web.join("assets")).unwrap();
    for name in ["server-local", "receipt-verify"] {
        let path = bins.join(name);
        fs::write(&path, "#!/bin/sh\necho stand-in\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(web.join("index.html"), "app").unwrap();
    fs::write(web.join("assets/app.js.map"), "{}").unwrap();
    assert!(run(Command::new(
        repo_root().join("scripts/package-linux-deb.sh")
    )
    .arg(&out)
    .arg("--unsigned")
    .env("UGGLA_VERSION", "0.1.0-beta.1")
    .env("UGGLA_DEB_ARCH", "amd64")
    .env("UGGLA_BIN_SOURCE", &bins)
    .env("UGGLA_WEB_DIST", &web)));
    let deb = out.join("uggla_0.1.0-beta.1_amd64.deb");
    assert!(deb.exists(), "no {}", deb.display());
    assert!(out.join("uggla_0.1.0-beta.1_amd64.deb.sha256").exists());

    let field = |name: &str| {
        let o = Command::new("dpkg-deb")
            .arg("--field")
            .arg(&deb)
            .arg(name)
            .output()
            .unwrap();
        String::from_utf8(o.stdout).unwrap().trim().to_string()
    };
    assert_eq!(field("Package"), "uggla");
    assert_eq!(field("Version"), "0.1.0~beta.1");
    assert!(field("Depends").contains("systemd"));

    let root = tmp.path().join("root");
    assert!(run(Command::new("dpkg-deb").arg("-x").arg(&deb).arg(&root)));
    let control = tmp.path().join("control");
    assert!(run(Command::new("dpkg-deb")
        .arg("-e")
        .arg(&deb)
        .arg(&control)));

    assert!(root.join("usr/bin/uggla-server").exists());
    assert!(root.join("usr/bin/receipt-verify").exists());
    assert_eq!(
        fs::read_to_string(root.join("usr/share/uggla/web/index.html")).unwrap(),
        "app"
    );
    assert!(!root.join("usr/share/uggla/web/assets/app.js.map").exists());
    let unit = fs::read_to_string(root.join("lib/systemd/system/uggla.service")).unwrap();
    for directive in [
        "ExecStart=/usr/bin/uggla-server",
        "Environment=UGGLA_WEB_DIR=/usr/share/uggla/web",
        "Environment=XDG_RUNTIME_DIR=/run/uggla",
        "User=uggla",
        "ProtectSystem=strict",
        "LoadCredential=db-passphrase:/etc/uggla/credentials/db-passphrase",
    ] {
        assert!(unit.contains(directive), "unit lacks {directive}");
    }
    assert_eq!(
        fs::read_to_string(control.join("conffiles"))
            .unwrap()
            .trim(),
        "/etc/uggla/uggla.env"
    );
    let postinst = fs::read_to_string(control.join("postinst")).unwrap();
    assert!(postinst.contains("credential db-passphrase 32"));
    let postrm = fs::read_to_string(control.join("postrm")).unwrap();
    assert!(postrm.contains("\"purge\""));
    for script in ["postinst", "prerm", "postrm"] {
        assert!(
            run(Command::new("sh").arg("-n").arg(control.join(script))),
            "{script} has a syntax error"
        );
    }
}

#[test]
fn packaging_refuses_to_build_an_unsigned_release_or_an_empty_one() {
    let tmp = tempdir().unwrap();
    let script = repo_root().join("dist/package.sh");
    assert!(!run(Command::new(&script)
        .arg(tmp.path().join("out"))
        .env_remove("UGGLA_SIGN_KEY")));
    assert!(!run(Command::new(&script)
        .arg(tmp.path().join("out"))
        .arg("--unsigned")
        .env("UGGLA_BIN_SOURCE", tmp.path())));
}
