use std::collections::BTreeMap;
use std::fs;
use std::process::Stdio;

use tempfile::tempdir;
use uggla_core::SandboxId;
use uggla_sandbox::host_channel::HostChannelListener;

#[tokio::test]
async fn host_channel_uses_private_unix_socket_and_sandboxd_exposes_zero_listeners() {
    let dir = tempdir().unwrap();
    let sock_path = dir.path().join("chan.sock");
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();

    let sandbox_id = SandboxId::new();
    let start_token = [0x44u8; 32];
    let listener = HostChannelListener::bind(&sock_path, sandbox_id, start_token)
        .await
        .unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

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
        .unwrap();

    let sess = listener.accept_authenticated().await.unwrap();
    let pid = child.id().unwrap();
    let res = sess
        .exec(
            "sh",
            &[
                "-c".into(),
                format!(
                    "ls -l /proc/{pid}/fd 2>/dev/null || true; echo '---SOCKS---'; cat /proc/net/tcp /proc/net/tcp6 /proc/net/udp /proc/net/udp6 2>/dev/null || true"
                ),
            ],
            BTreeMap::new(),
            None,
            5_000,
            None,
        )
        .await
        .unwrap();
    let out = String::from_utf8_lossy(&res.stdout);
    let (fd_part, sock_part) = out.split_once("---SOCKS---").unwrap();
    for line in sock_part.lines() {
        if line.split_whitespace().nth(3) == Some("0A")
            && let Some(inode) = line.split_whitespace().nth(9)
        {
            assert!(
                !fd_part.contains(&format!("socket:[{inode}]")),
                "sandboxd opened listening socket inode {inode}"
            );
        }
    }

    let _ = child.kill().await;
    let _ = child.wait().await;
}
