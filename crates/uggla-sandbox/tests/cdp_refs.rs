// Drives the real guest over a Unix domain socket.
#![cfg(unix)]

use std::path::PathBuf;

use serde_json::json;
use uggla_core::{OrgId, SandboxId};
use uggla_guest::{GuestConfig, serve_channel};
use uggla_sandbox::cdp::{
    CdpActionKind, CdpBridge, CdpError, ElementRef, RefValidationError, validate_element_ref,
};
use uggla_sandbox::derived_creds::{
    CredError, DerivedCredentialAuthority, DerivedCredentialClaims,
};
use uggla_sandbox::protocol::{
    Frame, Message, PROTO_VERSION, read_frame, verify_hello_mac, write_frame,
};
use uuid::Uuid;

fn sample_cdp_ax_payload() -> Vec<u8> {
    json!({
        "nodes": [
            {
                "nodeId": "1",
                "backendDOMNodeId": 101,
                "frameId": "frame-main",
                "role": {"type": "role", "value": "button"},
                "name": {"type": "computedString", "value": "Submit"}
            },
            {
                "nodeId": "2",
                "backendDOMNodeId": 102,
                "frameId": "frame-main",
                "role": {"type": "role", "value": "heading"},
                "name": {"type": "computedString", "value": "Welcome"}
            },
            {
                "nodeId": "3",
                "backendDOMNodeId": 205,
                "frameId": "frame-child",
                "role": {"type": "role", "value": "textbox"},
                "name": {"type": "computedString", "value": "Search"}
            }
        ]
    })
    .to_string()
    .into_bytes()
}

#[test]
fn stale_and_foreign_element_ref_corpus_rejected_100_percent() {
    let mut bridge = CdpBridge::new();
    let snap1 = bridge
        .ingest_snapshot(
            "page-1",
            &["frame-main".into(), "frame-child".into()],
            &sample_cdp_ax_payload(),
        )
        .unwrap();
    assert_eq!(snap1.version, 1);
    let valid_ref = snap1
        .nodes
        .iter()
        .find(|n| n.element_ref.backend_node_id == 101)
        .expect("button ref present")
        .element_ref
        .clone();

    // Valid interactive ref works before navigation
    assert!(bridge.act(&valid_ref, &CdpActionKind::Click).is_ok());

    // Corpus of stale & foreign refs MUST ALL be rejected (SC-006: 100%)
    let corpus = vec![
        (
            "foreign page_id",
            ElementRef {
                page_id: "page-evil".into(),
                ..valid_ref.clone()
            },
        ),
        (
            "foreign/detached frame_id",
            ElementRef {
                frame_id: "frame-detached".into(),
                ..valid_ref.clone()
            },
        ),
        (
            "stale snapshot_version 0",
            ElementRef {
                snapshot_version: 0,
                ..valid_ref.clone()
            },
        ),
        (
            "future snapshot_version",
            ElementRef {
                snapshot_version: 99,
                ..valid_ref.clone()
            },
        ),
        (
            "unknown backend_node_id",
            ElementRef {
                backend_node_id: 99999,
                ..valid_ref.clone()
            },
        ),
        (
            "wrong frame for known node",
            ElementRef {
                frame_id: "frame-child".into(),
                backend_node_id: 101,
                ..valid_ref.clone()
            },
        ),
        (
            "non-interactive heading node",
            ElementRef {
                backend_node_id: 102,
                role: "heading".into(),
                name: "Welcome".into(),
                ..valid_ref.clone()
            },
        ),
    ];

    for (label, bad_ref) in corpus {
        let err = validate_element_ref(&snap1, &bad_ref).expect_err(label);
        assert!(
            matches!(
                err,
                RefValidationError::ForeignPage { .. }
                    | RefValidationError::ForeignFrame { .. }
                    | RefValidationError::StaleVersion { .. }
                    | RefValidationError::UnknownNode { .. }
                    | RefValidationError::NotInteractive { .. }
            ),
            "unexpected error for {label}: {err:?}"
        );
    }

    // Navigation / DOM mutation bumps version -> old valid_ref is now stale and rejected!
    let snap2 = bridge
        .ingest_snapshot("page-1", &["frame-main".into()], &sample_cdp_ax_payload())
        .unwrap();
    assert_eq!(snap2.version, 2);
    assert!(matches!(
        bridge.act(&valid_ref, &CdpActionKind::Click),
        Err(CdpError::RefInvalid(RefValidationError::StaleVersion {
            current: 2,
            got: 1
        }))
    ));
}

#[tokio::test]
async fn guest_cdp_bridge_handles_snapshot_and_rejects_stale_ref_over_channel() {
    let dir = tempfile::tempdir().unwrap();
    let sandbox_id = SandboxId::new();
    let start_token = [0x44u8; 32];
    let (mut host_io, guest_io) = tokio::io::duplex(64 * 1024);

    let guest_task = tokio::spawn(async move {
        serve_channel(
            guest_io,
            GuestConfig {
                sandbox_id,
                start_token,
                channel_socket: PathBuf::from("/unused"),
                workspace_root: dir.path().to_path_buf(),
            },
        )
        .await
    });

    let hello = read_frame(&mut host_io).await.unwrap();
    if let Message::Hello {
        sandbox_id: gid,
        nonce,
        mac,
        ..
    } = hello.message
    {
        assert!(verify_hello_mac(&start_token, gid, &nonce, &mac));
    } else {
        panic!("expected Hello");
    }
    write_frame(
        &mut host_io,
        &Frame {
            id: 0,
            message: Message::HelloAck {
                proto_version: PROTO_VERSION,
            },
        },
    )
    .await
    .unwrap();

    write_frame(
        &mut host_io,
        &Frame {
            id: 1,
            message: Message::CdpSnapshot {
                page_id: "tab-1".into(),
                raw_cdp_ax_json: sample_cdp_ax_payload(),
            },
        },
    )
    .await
    .unwrap();
    let snap = match read_frame(&mut host_io).await.unwrap().message {
        Message::CdpSnapshotResult(s) => s,
        other => panic!("expected CdpSnapshotResult, got {other:?}"),
    };
    let btn_ref = snap
        .nodes
        .iter()
        .find(|n| n.element_ref.backend_node_id == 101)
        .unwrap()
        .element_ref
        .clone();

    // Act on valid ref succeeds
    write_frame(
        &mut host_io,
        &Frame {
            id: 2,
            message: Message::CdpAct {
                element_ref: btn_ref.clone(),
                action: CdpActionKind::Click,
            },
        },
    )
    .await
    .unwrap();
    let res_ok = read_frame(&mut host_io).await.unwrap().message;
    assert!(matches!(res_ok, Message::CdpActResult { ok: true, .. }));

    // The version-3 act with a wait cap goes through the same validation.
    write_frame(
        &mut host_io,
        &Frame {
            id: 10,
            message: Message::CdpActWithin {
                element_ref: btn_ref.clone(),
                action: CdpActionKind::Click,
                wait_ms: Some(0),
            },
        },
    )
    .await
    .unwrap();
    let res_within = read_frame(&mut host_io).await.unwrap().message;
    assert!(matches!(res_within, Message::CdpActResult { ok: true, .. }));

    // The problem log answers even when no real browser has run, with nothing in it.
    write_frame(
        &mut host_io,
        &Frame {
            id: 11,
            message: Message::BrowserLogs {
                since: 0,
                max: 10,
                min_level: uggla_sandbox::browser_logs::BrowserLogLevel::Warning,
            },
        },
    )
    .await
    .unwrap();
    match read_frame(&mut host_io).await.unwrap().message {
        Message::BrowserLogsResult(out) => {
            assert!(out.entries.is_empty());
            assert_eq!(out.missed, 0);
        }
        other => panic!("unexpected reply {other:?}"),
    }

    // Stale/foreign ref over guest channel is rejected cleanly with ok: false
    let mut bad_ref = btn_ref.clone();
    bad_ref.snapshot_version = 999;
    write_frame(
        &mut host_io,
        &Frame {
            id: 3,
            message: Message::CdpAct {
                element_ref: bad_ref,
                action: CdpActionKind::Click,
            },
        },
    )
    .await
    .unwrap();
    let res_bad = read_frame(&mut host_io).await.unwrap().message;
    assert!(matches!(res_bad, Message::CdpActResult { ok: false, .. }));

    let mut bad_ref = btn_ref;
    bad_ref.snapshot_version = 999;
    write_frame(
        &mut host_io,
        &Frame {
            id: 12,
            message: Message::CdpActWithin {
                element_ref: bad_ref,
                action: CdpActionKind::Click,
                wait_ms: None,
            },
        },
    )
    .await
    .unwrap();
    let res_bad_within = read_frame(&mut host_io).await.unwrap().message;
    assert!(matches!(
        res_bad_within,
        Message::CdpActResult { ok: false, .. }
    ));

    drop(host_io);
    let _ = guest_task.await;
}

#[test]
fn derived_credentials_scope_bot_access_and_reject_llm_scopes_or_expiry() {
    let auth = DerivedCredentialAuthority::new([0x99u8; 32]);
    let auth_other = DerivedCredentialAuthority::new([0x11u8; 32]);
    let debug_str = format!("{auth:?}");
    assert!(!debug_str.contains("9999"));
    assert!(debug_str.contains("[REDACTED]"));

    let org_id = OrgId::new();
    let bot_a = Uuid::new_v4();
    let bot_b = Uuid::new_v4();
    let sbx_a = SandboxId::new();
    let sbx_b = SandboxId::new();

    // Forbidden LLM/provider/key/KMS scopes rejected individually at issuance
    for forbidden in [
        "llm:keys:read",
        "provider:openai",
        "platform:api_key",
        "kms:decrypt",
    ] {
        let bad_claims = DerivedCredentialClaims {
            token_id: Uuid::new_v4(),
            org_id,
            bot_id: bot_a,
            sandbox_id: sbx_a,
            scopes: vec![forbidden.into()],
            issued_at_unix: 1_000,
            expires_at_unix: 1_600,
        };
        assert!(
            matches!(auth.issue(&bad_claims), Err(CredError::ForbiddenScope(_))),
            "expected ForbiddenScope for {forbidden}"
        );
    }

    // Scoped platform artifact token issued and verified
    let good_claims = DerivedCredentialClaims {
        token_id: Uuid::new_v4(),
        org_id,
        bot_id: bot_a,
        sandbox_id: sbx_a,
        scopes: vec!["platform:artifacts:write".into()],
        issued_at_unix: 1_000,
        expires_at_unix: 1_300,
    };
    let tok = auth.issue(&good_claims).unwrap();
    // Different signing authority MUST reject token (catches constant-tag mutants!)
    assert!(
        auth_other
            .verify(&tok, "platform:artifacts:write", bot_a, sbx_a, 1_200)
            .is_err()
    );
    // Inclusive time bounds [issued_at_unix, expires_at_unix] succeed; outside fails
    assert!(
        auth.verify(&tok, "platform:artifacts:write", bot_a, sbx_a, 1_000)
            .is_ok()
    );
    assert!(
        auth.verify(&tok, "platform:artifacts:write", bot_a, sbx_a, 1_300)
            .is_ok()
    );
    assert!(
        auth.verify(&tok, "platform:artifacts:write", bot_a, sbx_a, 999)
            .is_err()
    );

    let verified = auth
        .verify(&tok, "platform:artifacts:write", bot_a, sbx_a, 1_200)
        .unwrap();
    assert_eq!(verified.bot_id, bot_a);

    // Cross-bot, cross-sandbox, wrong-scope, tampered, and expired checks fail closed
    assert!(
        auth.verify(&tok, "platform:artifacts:write", bot_b, sbx_a, 1_200)
            .is_err()
    );
    assert!(
        auth.verify(&tok, "platform:artifacts:write", bot_a, sbx_b, 1_200)
            .is_err()
    );
    assert!(
        auth.verify(&tok, "platform:admin:all", bot_a, sbx_a, 1_200)
            .is_err()
    );
    assert!(
        auth.verify(&tok, "platform:artifacts:write", bot_a, sbx_a, 1_301)
            .is_err()
    );
    let mut tampered = tok.clone();
    tampered.push('0');
    assert!(
        auth.verify(&tampered, "platform:artifacts:write", bot_a, sbx_a, 1_200)
            .is_err()
    );

    // Edge cases for T079 coverage & mutation resistance
    assert!(matches!(
        auth.issue(&DerivedCredentialClaims {
            token_id: Uuid::new_v4(),
            org_id,
            bot_id: bot_a,
            sandbox_id: sbx_a,
            scopes: vec!["platform:artifacts:write".into()],
            issued_at_unix: 2_000,
            expires_at_unix: 2_000,
        }),
        Err(CredError::InvalidExpiry)
    ));
    assert!(
        auth.verify("nodot", "platform:artifacts:write", bot_a, sbx_a, 1_200)
            .is_err()
    );
    assert!(
        auth.verify("zz.zz", "platform:artifacts:write", bot_a, sbx_a, 1_200)
            .is_err()
    );
    assert!(
        auth.verify("aa.00", "platform:artifacts:write", bot_a, sbx_a, 1_200)
            .is_err()
    );

    // CDP parsing edge cases, frame dedup, exact max-size bounds, and Type/Focus actions
    let deduped = uggla_sandbox::cdp::extract_frame_ids(&sample_cdp_ax_payload());
    assert_eq!(deduped, vec!["frame-main", "frame-child"]);

    let exact_ref = uggla_sandbox::cdp::parse_element_ref_json(
        br#"{"page_id":"p1","frame_id":"f1","backend_node_id":5,"snapshot_version":1,"role":"textbox","name":"q"}"#,
    )
    .unwrap();
    assert_eq!(exact_ref.backend_node_id, 5);
    assert!(uggla_sandbox::cdp::parse_element_ref_json(&vec![b' '; 16_384]).is_err());
    let mut pad_ref = br#"{"page_id":"p1","frame_id":"f1","backend_node_id":5,"snapshot_version":1,"role":"textbox","name":""}"#.to_vec();
    let pad_len = 16_384 - pad_ref.len();
    pad_ref.splice(
        pad_ref.len() - 2..pad_ref.len() - 2,
        std::iter::repeat_n(b'a', pad_len),
    );
    assert_eq!(pad_ref.len(), 16_384);
    assert!(uggla_sandbox::cdp::parse_element_ref_json(&pad_ref).is_ok());
    assert!(uggla_sandbox::cdp::parse_element_ref_json(&vec![b'x'; 16_385]).is_err());
    assert!(
        uggla_sandbox::cdp::parse_cdp_ax_tree("p", &[], 1, &vec![b'a'; 2 * 1024 * 1024 + 1])
            .is_err()
    );
    let mut cdp_act_bridge = CdpBridge::new();
    assert!(matches!(
        cdp_act_bridge.act(&exact_ref, &CdpActionKind::Focus),
        Err(CdpError::NoSnapshot)
    ));
    let s = cdp_act_bridge
        .ingest_snapshot("p1", &["frame-main".into()], &sample_cdp_ax_payload())
        .unwrap();
    let r = s.nodes[0].element_ref.clone();
    assert!(
        cdp_act_bridge
            .act(&r, &CdpActionKind::Type { text: "hi".into() })
            .is_ok()
    );
    assert!(cdp_act_bridge.act(&r, &CdpActionKind::Focus).is_ok());
}
