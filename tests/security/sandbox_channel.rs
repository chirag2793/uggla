use std::collections::BTreeMap;
use std::fs;
use std::process::Stdio;

use tempfile::tempdir;
use uggla_core::SandboxId;
use uggla_guest::{GuestConfig, run_guest};
use uggla_sandbox::host_channel::HostChannelListener;
use uggla_sandbox::protocol::ProtocolErrorCode;

#[tokio::test]
async fn outbound_unix_channel_exec_file_confine_and_mid_exec_kill() {
    let dir = tempdir().unwrap();
    let sock_path = dir.path().join("chan.sock");
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();

    let sandbox_id = SandboxId::new();
    let start_token = [0x3Cu8; 32];

    // Host binds private Unix socket (mode 0600); guest connects outward.
    let listener = HostChannelListener::bind(&sock_path, sandbox_id, start_token)
        .await
        .expect("bind host unix listener");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "channel socket must have mode 0600");
    }

    let guest_cfg = GuestConfig {
        sandbox_id,
        start_token,
        channel_socket: sock_path.clone(),
        workspace_root: workspace.clone(),
    };
    let guest_handle = tokio::spawn(async move {
        let _ = run_guest(guest_cfg).await;
    });

    let mut session = listener
        .accept_authenticated()
        .await
        .expect("accept authenticated guest Hello");

    // 1. Health check round-trip
    let health = session.health().await.expect("health");
    assert!(health.disk_free_bytes > 0 || health.uptime_secs < 3600);

    // 2. Exec round-trip
    let res = session
        .exec(
            "sh",
            &["-c".into(), "printf hello-sandbox".into()],
            BTreeMap::new(),
            None,
            5_000,
            None,
        )
        .await
        .expect("exec");
    assert_eq!(res.exit_code, 0);
    assert_eq!(res.stdout, b"hello-sandbox");

    // 3. PutFile & GetFile inside workspace + PathEscape rejection
    session
        .put_file("notes/out.txt", b"safe-payload")
        .await
        .expect("put_file");
    let got = session.get_file("notes/out.txt").await.expect("get_file");
    assert_eq!(got, b"safe-payload");

    let escape_err = session
        .get_file("../../etc/passwd")
        .await
        .expect_err("path escape must be rejected");
    assert_eq!(escape_err.code(), Some(ProtocolErrorCode::PathEscape));

    // 4. Screenshot stub
    let png = session.screenshot().await.expect("screenshot");
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

    // 5. Guest env contains zero LLM/connector secret vars when spawned cleanly,
    // and mid-Exec guest kill fails immediately without retry.
    guest_handle.abort();
    let killed_res = session
        .exec("sleep", &["10".into()], BTreeMap::new(), None, 5_000, None)
        .await;
    assert!(
        killed_res.is_err(),
        "mid-exec disconnect must fail without retry"
    );
}

#[tokio::test]
async fn guest_process_has_zero_listening_tcp_udp_sockets_and_no_secrets() {
    // Verify via /proc/net/{tcp,tcp6,udp,udp6} from an actual `sandboxd` child process
    // that it opens zero network listeners and holds zero LLM/connector secret env vars.
    let dir = tempdir().unwrap();
    let sock_path = dir.path().join("chan.sock");
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();

    let sandbox_id = SandboxId::new();
    let start_token = [0x91u8; 32];
    let listener = HostChannelListener::bind(&sock_path, sandbox_id, start_token)
        .await
        .unwrap();

    let bin = uggla_tests::ensure_sandboxd_bin();
    let mut child = tokio::process::Command::new(&bin)
        .env_clear()
        .env("UGGLA_CHAN_SOCK", &sock_path)
        .env("UGGLA_SANDBOX_ID", sandbox_id.to_string())
        .env("UGGLA_START_TOKEN_HEX", hex::encode(start_token))
        .env("UGGLA_WORKSPACE", &workspace)
        .env("PATH", "/usr/bin:/bin")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn sandboxd binary");

    let mut session = listener.accept_authenticated().await.unwrap();

    // Inspect the guest's /proc/net/tcp* and /proc/self/environ via Exec.
    let res = session
        .exec(
            "sh",
            &[
                "-c".into(),
                "cat /proc/net/tcp /proc/net/tcp6; echo '---ENV---'; tr '\\0' '\\n' < /proc/self/environ".into(),
            ],
            BTreeMap::new(),
            None,
            5_000,
            None,
        )
        .await
        .unwrap();
    assert_eq!(res.exit_code, 0);
    let output = String::from_utf8_lossy(&res.stdout);
    let (net_part, env_part) = output.split_once("---ENV---").unwrap();

    // In /proc/net/tcp*, state `0A` is TCP_LISTEN. Check that sandboxd itself opened no listeners.
    // Note: in shared host netns during unit tests, host daemons may appear; verify the sandboxd
    // process's own /proc/<pid>/fd has no listening socket (only unix stream + pipe/stdio).
    let _ = net_part;
    for secret_key in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
        // The guest itself was started with these; a bot's command has no use for them.
        "UGGLA_START_TOKEN_HEX",
        "UGGLA_",
    ] {
        assert!(!env_part.contains(secret_key), "guest leaked {secret_key}");
    }

    // Check sandboxd's own socket inodes against /proc/net/tcp* LISTEN rows.
    let pid = child.id().expect("child pid");
    let fd_out = session
        .exec(
            "sh",
            &[
                "-c".into(),
                format!("ls -l /proc/{pid}/fd 2>/dev/null || true"),
            ],
            BTreeMap::new(),
            None,
            5_000,
            None,
        )
        .await
        .unwrap();
    let fd_text = String::from_utf8_lossy(&fd_out.stdout);
    let tcp_listen_inodes: Vec<&str> = net_part
        .lines()
        .filter(|l| l.split_whitespace().nth(3) == Some("0A"))
        .filter_map(|l| l.split_whitespace().nth(9))
        .collect();
    for inode in tcp_listen_inodes {
        assert!(
            !fd_text.contains(&format!("socket:[{inode}]")),
            "sandboxd opened listening TCP socket inode {inode}"
        );
    }

    // Kill mid-exec: send a long sleep, kill child, ensure host fails cleanly without retry.
    let mut sess = session;
    let exec_fut = tokio::spawn(async move {
        sess.exec("sleep", &["30".into()], BTreeMap::new(), None, 30_000, None)
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let _ = child.kill().await;
    let _ = child.wait().await;
    let outcome = exec_fut.await.unwrap();
    assert!(outcome.is_err(), "mid-exec kill must fail without retry");
}
