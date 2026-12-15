use std::fs;
use std::io;
use std::process::{Command, ExitStatus, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use chrono::Utc;
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use uggla_core::{OrgId, OrgResidency, SubjectId};
use uggla_receipts::chain::{ReceiptEntry, ReceiptRunMetadata};
use uggla_receipts::export_cosign::{export_cosign_bundle, verify_cosign_bundle};
use uggla_receipts::sign::{
    InMemoryReceiptKeyring, ReceiptBuilder, ReceiptSignerBackend, canonical_signing_message,
    persist_receipt, verify_signed_receipt,
};
use uggla_store::{BotRecord, BotState, Store, audit};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

/// Runs a child process, but never for longer than [CLI_DEADLINE]. A CLI that stops advancing
/// through its arguments would otherwise hang this test for good. Under mutation testing that
/// shows up as a timeout, which fails the nightly job, instead of as a failed test.
const CLI_DEADLINE: Duration = Duration::from_secs(10);

trait BoundedRun {
    fn bounded_output(&mut self) -> io::Result<Output>;
    fn bounded_status(&mut self) -> io::Result<ExitStatus>;
}

impl BoundedRun for Command {
    fn bounded_output(&mut self) -> io::Result<Output> {
        let mut child = self
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let start = Instant::now();
        while child.try_wait()?.is_none() {
            if start.elapsed() > CLI_DEADLINE {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{self:?} did not exit within {CLI_DEADLINE:?}");
            }
            sleep(Duration::from_millis(20));
        }
        child.wait_with_output()
    }

    fn bounded_status(&mut self) -> io::Result<ExitStatus> {
        self.bounded_output().map(|out| out.status)
    }
}

fn h(tag: &[u8]) -> [u8; 32] {
    Sha256::digest(tag).into()
}

#[tokio::test]
async fn receipt_chain_tamper_wrong_key_rotation_cosign_and_store_immutability() {
    let mut keyring = InMemoryReceiptKeyring::generate("key-v1");
    let pk1 = keyring.verifying_key_bytes("key-v1").unwrap();

    let org_id = OrgId::new();
    let run_id = Uuid::new_v4();
    let bot_id = Uuid::new_v4();
    let now = audit::normalize_timestamp(Utc::now());

    let meta = ReceiptRunMetadata {
        org_id,
        run_id,
        routine_id: None,
        bot_id,
        step_count: 3,
        created_at: now,
    };
    let entries = vec![
        ReceiptEntry {
            step_hash: h(b"step-1"),
            policy_decision_hash: h(b"pol-1"),
            approval_hash: None,
        },
        ReceiptEntry {
            step_hash: h(b"step-2"),
            policy_decision_hash: h(b"pol-2"),
            approval_hash: Some(h(b"appr-2")),
        },
        ReceiptEntry {
            step_hash: h(b"step-3"),
            policy_decision_hash: h(b"pol-3"),
            approval_hash: None,
        },
    ];

    let receipt = ReceiptBuilder::build_and_sign(&keyring, meta, entries).unwrap();
    verify_signed_receipt(&receipt, &pk1).unwrap();

    // Tamper 1: modify an entry hash
    let mut mod_entry = receipt.clone();
    mod_entry.entries[1].step_hash[0] ^= 0xFF;
    assert!(verify_signed_receipt(&mod_entry, &pk1).is_err());

    // Tamper 2: reorder entries
    let mut reordered = receipt.clone();
    reordered.entries.swap(0, 1);
    assert!(verify_signed_receipt(&reordered, &pk1).is_err());

    // Tamper 3: delete an entry
    let mut deleted = receipt.clone();
    deleted.entries.pop();
    assert!(verify_signed_receipt(&deleted, &pk1).is_err());

    // Tamper 4: modify metadata
    let mut mod_meta = receipt.clone();
    mod_meta.metadata.bot_id = Uuid::new_v4();
    assert!(verify_signed_receipt(&mod_meta, &pk1).is_err());

    // Key rotation: key-v2 signs new receipt; wrong key fails on both
    keyring.rotate_generate("key-v2");
    let pk2 = keyring.verifying_key_bytes("key-v2").unwrap();
    assert!(verify_signed_receipt(&receipt, &pk2).is_err());

    let meta2 = ReceiptRunMetadata {
        org_id,
        run_id: Uuid::new_v4(),
        routine_id: Some(Uuid::new_v4()),
        bot_id,
        step_count: 1,
        created_at: now,
    };
    let receipt2 = ReceiptBuilder::build_and_sign(
        &keyring,
        meta2,
        vec![ReceiptEntry {
            step_hash: h(b"s"),
            policy_decision_hash: h(b"p"),
            approval_hash: None,
        }],
    )
    .unwrap();
    assert_eq!(receipt2.key_id, "key-v2");
    verify_signed_receipt(&receipt2, &pk2).unwrap();
    assert!(verify_signed_receipt(&receipt2, &pk1).is_err());

    // Cosign-compatible bundle export + offline verification + tamper rejection
    let bundle = export_cosign_bundle(&receipt, &pk1).unwrap();
    verify_cosign_bundle(&bundle, &pk1).unwrap();
    assert!(verify_cosign_bundle(&bundle, &pk2).is_err());

    // Persist into immutable receipts table on SQLite
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("receipts.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x41u8; 32])),
        audit_kek: Some([0x51u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();
    let scope = store.scope(org_id).await.unwrap();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "r-bot".into(),
            owner_subject: SubjectId::new(),
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    persist_receipt(scope.as_ref(), &receipt).await.unwrap();
    assert!(scope.receipts().get_by_run(run_id).await.unwrap().is_some());

    // Offline CLI binary verification
    let r_path = dir.path().join("receipt.json");
    let bad_path = dir.path().join("tampered.json");
    let pk_path = dir.path().join("pubkey.hex");
    fs::write(&r_path, serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
    fs::write(&bad_path, serde_json::to_vec_pretty(&mod_entry).unwrap()).unwrap();
    fs::write(&pk_path, hex::encode(pk1)).unwrap();

    let bin = env!("CARGO_BIN_EXE_receipt-verify");
    let out_ok = Command::new(bin)
        .arg(&r_path)
        .arg("--pubkey")
        .arg(&pk_path)
        .bounded_output()
        .expect("run receipt-verify");
    assert!(
        out_ok.status.success(),
        "valid receipt-verify failed: {:?}",
        out_ok
    );

    let out_bad = Command::new(bin)
        .arg(&bad_path)
        .arg("--pubkey")
        .arg(&pk_path)
        .bounded_output()
        .expect("run receipt-verify on tampered");
    assert!(!out_bad.status.success());

    // Offline CLI also supports CosignBundle, raw 32-byte pubkey, base64 pubkey, and rejects bad CLI flags
    let bundle_path = dir.path().join("bundle.json");
    let pk_raw_path = dir.path().join("pk.bin");
    let pk_b64_path = dir.path().join("pk.b64");
    fs::write(&bundle_path, serde_json::to_vec(&bundle).unwrap()).unwrap();
    fs::write(&pk_raw_path, pk1).unwrap();
    fs::write(
        &pk_b64_path,
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, pk1),
    )
    .unwrap();
    assert!(
        Command::new(bin)
            .arg(&bundle_path)
            .arg("--pubkey")
            .arg(&pk_raw_path)
            .bounded_status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new(bin)
            .arg(&r_path)
            .arg("--pubkey")
            .arg(&pk_b64_path)
            .bounded_status()
            .unwrap()
            .success()
    );
    assert!(
        !Command::new(bin)
            .arg("--bogus")
            .bounded_status()
            .unwrap()
            .success()
    );

    // Exercise canonical_signing_message sensitivity, trait verifying_key_bytes, PEM pubkey CLI, and bundle mismatch
    let msg_a = canonical_signing_message(receipt.id, &receipt.final_hash, "key-v1", now).unwrap();
    let msg_b = canonical_signing_message(receipt.id, &[0x99u8; 32], "key-v1", now).unwrap();
    assert!(!msg_a.is_empty());
    assert_ne!(msg_a, msg_b);
    // A receipt cannot be re-labelled with another id.
    let mut relabelled = receipt.clone();
    relabelled.id = uuid::Uuid::new_v4();
    assert!(uggla_receipts::verify_signed_receipt(&relabelled, &pk1).is_err());
    let backend_dyn: &dyn ReceiptSignerBackend = &keyring;
    assert_eq!(backend_dyn.verifying_key_bytes("key-v1").unwrap(), pk1);
    assert!(!format!("{keyring:?}").contains("0000"));

    // RFC 8410 Ed25519 SPKI PEM pubkey test (12-byte ASN.1 header + 32-byte key)
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(&pk1);
    let pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &spki)
    );
    let pk_pem_path = dir.path().join("pk.pem");
    fs::write(&pk_pem_path, pem).unwrap();
    assert!(
        Command::new(bin)
            .arg(&r_path)
            .arg("--pubkey")
            .arg(&pk_pem_path)
            .bounded_status()
            .unwrap()
            .success()
    );
    let mut bad_sig_bundle = bundle.clone();
    bad_sig_bundle.dsse_envelope.signatures[0].keyid = "wrong-kid".into();
    assert!(verify_cosign_bundle(&bad_sig_bundle, &pk1).is_err());

    // Negative unit checks for version/algo/step_count/cosign media_type mismatches
    let mut bad_ver = receipt.clone();
    bad_ver.version = 99;
    assert!(verify_signed_receipt(&bad_ver, &pk1).is_err());
    let mut bad_algo = receipt.clone();
    bad_algo.algo = "rsa".into();
    assert!(verify_signed_receipt(&bad_algo, &pk1).is_err());
    let mut bad_count = receipt.clone();
    bad_count.metadata.step_count = 999;
    assert!(verify_signed_receipt(&bad_count, &pk1).is_err());
    let mut bad_bundle = bundle.clone();
    bad_bundle.media_type = "wrong".into();
    assert!(verify_cosign_bundle(&bad_bundle, &pk1).is_err());

    // Verify no network crates in [dependencies] of uggla-receipts Cargo.toml
    let manifest = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    let deps_section = manifest
        .split("[dev-dependencies]")
        .next()
        .unwrap_or(&manifest);
    for banned in ["reqwest", "tokio", "hyper", "sqlx", "rustls"] {
        assert!(
            !deps_section.contains(banned),
            "offline verifier must not depend on network crate {banned}"
        );
    }
}
