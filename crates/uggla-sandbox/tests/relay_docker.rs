//! A bot computer reached through the relay channel, on real Docker with the real guest image.
//!
//! Opt in with `UGGLA_TEST_DOCKER=1`. It needs Docker running and the image `uggla/guest:013`
//! (see `docs/windows.md`). It is what a Windows host uses; it also runs on Linux with
//! `UGGLA_SANDBOX_CHANNEL=relay`, so it is not tied to one platform.

use std::collections::BTreeMap;

use uggla_core::SandboxId;
use uggla_sandbox::container::{ChannelTransport, ContainerDriver};
use uggla_sandbox::driver::{SandboxDriver, SandboxSpec};
use uggla_sandbox::egress::EgressPolicyConfig;

fn enabled() -> bool {
    std::env::var("UGGLA_TEST_DOCKER").as_deref() == Ok("1")
}

async fn sh(driver: &ContainerDriver, id: SandboxId, script: &str) -> (i32, String, String) {
    let r = driver
        .exec(
            id,
            "sh",
            &["-c".to_string(), script.to_string()],
            BTreeMap::new(),
            None,
            60_000,
            None,
        )
        .await
        .expect("exec");
    (
        r.exit_code,
        String::from_utf8_lossy(&r.stdout).trim().to_string(),
        String::from_utf8_lossy(&r.stderr).trim().to_string(),
    )
}

#[tokio::test]
async fn a_computer_behind_the_relay_runs_commands_keeps_files_and_blocks_private_addresses() {
    if !enabled() {
        eprintln!("skipped: set UGGLA_TEST_DOCKER=1 to run against Docker");
        return;
    }
    let workspace = tempfile::tempdir().unwrap();
    // The guest is another user, as with the folders the server makes for it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(workspace.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    }
    let channel = tempfile::tempdir().unwrap();
    let image = std::env::var("UGGLA_SANDBOX_IMAGE").unwrap_or_else(|_| "uggla/guest:013".into());
    let driver = ContainerDriver::connect_local_defaults()
        .expect("Docker is reachable")
        .with_browser(true)
        .with_channel(ChannelTransport::Relay);

    let id = SandboxId::new();
    let spec = SandboxSpec {
        sandbox_id: id,
        bot_id: uuid::Uuid::new_v4(),
        image,
        workspace_dir: workspace.path().to_path_buf(),
        channel_dir: channel.path().to_path_buf(),
        egress_proxy_addr: ([127, 0, 0, 1], 0).into(),
        egress_policy: EgressPolicyConfig::default(),
        start_token: [9u8; 32],
        quotas: Default::default(),
    };
    driver.create(spec).await.expect("create");
    let started = driver.start(id).await;
    let outcome = async {
        started.map_err(|e| format!("start: {e}"))?;

        // The guest answers over the relay.
        let health = driver
            .health(id)
            .await
            .map_err(|e| format!("health: {e}"))?;
        eprintln!("health: up {}s", health.uptime_secs);

        // A shell command.
        let (code, out, _) = sh(&driver, id, "echo hello-from-the-computer; uname -s").await;
        assert_eq!(code, 0);
        assert!(
            out.contains("hello-from-the-computer") && out.contains("Linux"),
            "{out}"
        );

        // A file written by the host is read by the guest, and the other way round.
        driver
            .put_file(id, "note.txt", b"written by the host")
            .await
            .map_err(|e| format!("put_file: {e}"))?;
        let (_, seen, _) = sh(&driver, id, "cat /workspace/note.txt").await;
        assert_eq!(seen, "written by the host");
        sh(
            &driver,
            id,
            "echo written-by-the-guest > /workspace/back.txt",
        )
        .await;
        let back = driver
            .get_file(id, "back.txt")
            .await
            .map_err(|e| format!("get_file: {e}"))?;
        assert_eq!(
            String::from_utf8_lossy(&back).trim(),
            "written-by-the-guest"
        );

        // The computer has no network of its own.
        let (code, _, _) = sh(
            &driver,
            id,
            "curl --noproxy '*' -s -m 5 -o /dev/null http://1.1.1.1/",
        )
        .await;
        assert_ne!(code, 0, "a direct connection must fail");

        // Through the filtered tunnel: public addresses work, private and internal ones do not.
        let via = "curl -s -m 20 -o /dev/null -w '%{http_code}' -x http://127.0.0.1:8888";
        let (code, status, _) = sh(&driver, id, &format!("{via} http://example.com/")).await;
        eprintln!("public through the tunnel: exit {code}, status {status}");
        let public_ok = code == 0 && status.starts_with('2');
        for target in [
            "http://127.0.0.1:8081/",
            "http://10.0.0.1/",
            "http://192.168.1.1/",
            "http://172.16.0.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://host.docker.internal/",
            "http://[::1]/",
        ] {
            let (code, status, _) = sh(&driver, id, &format!("{via} {target}")).await;
            eprintln!("{target}: exit {code}, status {status}");
            let reached = code == 0 && status.starts_with(['2', '3']);
            assert!(
                !reached,
                "{target} must be refused (exit {code}, status {status})"
            );
        }
        assert!(public_ok, "a public site should load through the tunnel");
        Ok::<(), String>(())
    }
    .await;

    let _ = driver.destroy(id).await;
    if let Err(e) = outcome {
        panic!("{e}");
    }
}

/// A server that was killed leaves its computers running. The next start removes those, and only
/// those: another server on the same Docker keeps its own.
#[tokio::test]
async fn the_next_start_removes_what_a_killed_server_left_and_nothing_else() {
    use uggla_sandbox::computer::ComputerDriver as _;
    if !enabled() {
        eprintln!("skipped: set UGGLA_TEST_DOCKER=1 to run against Docker");
        return;
    }
    let image = std::env::var("UGGLA_SANDBOX_IMAGE").unwrap_or_else(|_| "uggla/guest:013".into());
    let (mine, other) = (
        format!("test-{}", uuid::Uuid::new_v4()),
        format!("test-{}", uuid::Uuid::new_v4()),
    );
    let server = |owner: &str| {
        ContainerDriver::connect_local_defaults()
            .expect("Docker is reachable")
            .with_owner(owner.to_string())
    };
    let dirs = tempfile::tempdir().unwrap();
    let computer = |name: &str| {
        let at = |kind: &str| {
            let dir = dirs.path().join(format!("{name}-{kind}"));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        };
        SandboxSpec {
            sandbox_id: SandboxId::new(),
            bot_id: uuid::Uuid::new_v4(),
            image: image.clone(),
            workspace_dir: at("w"),
            channel_dir: at("c"),
            egress_proxy_addr: ([127, 0, 0, 1], 0).into(),
            egress_policy: EgressPolicyConfig::default(),
            start_token: [7; 32],
            quotas: Default::default(),
        }
    };
    let (killed, neighbour, next) = (server(&mine), server(&other), server(&mine));
    let theirs = computer("theirs");
    let ours = computer("ours");
    killed.create(computer("left")).await.unwrap();
    neighbour.create(theirs.clone()).await.unwrap();
    next.create(ours.clone()).await.unwrap();

    let removed = next.remove_leftovers().await;
    let again = next.remove_leftovers().await;
    // Both are still there to be destroyed.
    let ours = next.destroy(ours.sandbox_id).await;
    let theirs = neighbour.destroy(theirs.sandbox_id).await;
    assert_eq!(removed.unwrap(), 1);
    assert_eq!(again.unwrap(), 0);
    ours.unwrap();
    theirs.unwrap();
}
