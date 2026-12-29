use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use tempfile::tempdir;
use tokio::net::UnixStream;
use uggla_core::SandboxId;
use uggla_guest::{GuestConfig, confine_path, run_guest};
use uggla_sandbox::driver::DriverError;
use uggla_sandbox::host_channel::HostChannelListener;
use uggla_sandbox::protocol::{Frame, Message, PROTO_VERSION, ProtocolErrorCode, write_frame};

#[tokio::test]
async fn channel_rejects_bad_mac_bad_version_symlink_escape_and_timeout() {
    let dir = tempdir().unwrap();
    let sock = dir.path().join("chan.sock");
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();

    let sandbox_id = SandboxId::new();
    let token = [0x11u8; 32];
    let listener = HostChannelListener::bind(&sock, sandbox_id, token)
        .await
        .unwrap();

    // 1. Bad Hello MAC -> Unauthorized
    let sock_bad = sock.clone();
    tokio::spawn(async move {
        let mut s = UnixStream::connect(&sock_bad).await.unwrap();
        write_frame(
            &mut s,
            &Frame {
                id: 0,
                message: Message::Hello {
                    proto_version: PROTO_VERSION,
                    sandbox_id,
                    nonce: [0x22; 16],
                    mac: [0xFF; 32],
                },
            },
        )
        .await
        .unwrap();
    });
    let err = listener
        .accept_authenticated()
        .await
        .err()
        .expect("bad MAC must fail");
    assert_eq!(err.code(), Some(ProtocolErrorCode::Unauthorized));

    // 2. Wrong protocol version -> ProtocolMismatch
    let sock_ver = sock.clone();
    tokio::spawn(async move {
        let mut s = UnixStream::connect(&sock_ver).await.unwrap();
        write_frame(
            &mut s,
            &Frame {
                id: 0,
                message: Message::Hello {
                    proto_version: 999,
                    sandbox_id,
                    nonce: [0x22; 16],
                    mac: [0x00; 32],
                },
            },
        )
        .await
        .unwrap();
    });
    let ver_err = listener
        .accept_authenticated()
        .await
        .err()
        .expect("bad version must fail");
    assert_eq!(ver_err.code(), Some(ProtocolErrorCode::ProtocolMismatch));

    // 3. Valid guest: test Exec timeout & symlink PathEscape
    let cfg = GuestConfig {
        sandbox_id,
        start_token: token,
        channel_socket: sock,
        workspace_root: workspace.clone(),
    };
    let guest = tokio::spawn(async move {
        let _ = run_guest(cfg).await;
    });
    let sess = listener.accept_authenticated().await.unwrap();

    let timeout_err = sess
        .exec("sleep", &["5".into()], BTreeMap::new(), None, 50, None)
        .await
        .expect_err("slow exec must time out");
    assert!(matches!(
        timeout_err,
        DriverError::Protocol {
            code: ProtocolErrorCode::Timeout,
            ..
        }
    ));

    // Path confinement rejects traversal and absolute paths directly
    assert_eq!(
        confine_path(Path::new("/workspace"), "../etc/shadow")
            .unwrap_err()
            .0,
        ProtocolErrorCode::PathEscape
    );
    assert_eq!(
        confine_path(Path::new("/workspace"), "/etc/passwd")
            .unwrap_err()
            .0,
        ProtocolErrorCode::PathEscape
    );

    #[cfg(unix)]
    {
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, b"top-secret").unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("escape_link")).unwrap();
        let sym_err = sess
            .get_file("escape_link")
            .await
            .expect_err("symlink escape must fail");
        assert_eq!(sym_err.code(), Some(ProtocolErrorCode::PathEscape));
    }

    guest.abort();
}
