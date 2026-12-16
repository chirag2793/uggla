//! Black-box tests of the `receipt-verify` binary's argument handling, and of the keyring's `Debug`
//! output.
//!
//! Every run of the binary is bounded by a deadline. A parser that stops advancing (for example
//! `i += 1` turned into `i -= 1`) would otherwise spin forever and show up in nightly mutation runs
//! as a timeout rather than as a failed test, which fails the whole job.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use chrono::Utc;
use sha2::{Digest, Sha256};
use tempfile::{TempDir, tempdir};
use uggla_core::OrgId;
use uggla_receipts::chain::{ReceiptEntry, ReceiptRunMetadata};
use uggla_receipts::sign::{InMemoryReceiptKeyring, ReceiptBuilder};
use uggla_store::audit;
use uuid::Uuid;

const DEADLINE: Duration = Duration::from_secs(10);

struct Outcome {
    success: bool,
    stdout: String,
    stderr: String,
}

/// Runs the binary with `args` and fails the test if it has not exited before the deadline.
fn run(args: &[&Path]) -> Outcome {
    let mut child = Command::new(env!("CARGO_BIN_EXE_receipt-verify"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn receipt-verify");
    let start = Instant::now();
    loop {
        if child.try_wait().expect("poll receipt-verify").is_some() {
            break;
        }
        if start.elapsed() > DEADLINE {
            let _ = child.kill();
            let _ = child.wait();
            panic!("receipt-verify did not exit within {DEADLINE:?} for args {args:?}");
        }
        sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().expect("collect output");
    Outcome {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

struct Fixture {
    _dir: TempDir,
    receipt: PathBuf,
    pubkey: PathBuf,
    run_id: Uuid,
}

fn fixture() -> Fixture {
    let keyring = InMemoryReceiptKeyring::generate("key-v1");
    let pk = keyring.verifying_key_bytes("key-v1").unwrap();
    let run_id = Uuid::new_v4();
    let meta = ReceiptRunMetadata {
        org_id: OrgId::new(),
        run_id,
        routine_id: None,
        bot_id: Uuid::new_v4(),
        step_count: 2,
        created_at: audit::normalize_timestamp(Utc::now()),
    };
    let h = |tag: &[u8]| -> [u8; 32] { Sha256::digest(tag).into() };
    let entries = vec![
        ReceiptEntry {
            step_hash: h(b"s1"),
            policy_decision_hash: h(b"p1"),
            approval_hash: None,
        },
        ReceiptEntry {
            step_hash: h(b"s2"),
            policy_decision_hash: h(b"p2"),
            approval_hash: None,
        },
    ];
    let receipt = ReceiptBuilder::build_and_sign(&keyring, meta, entries).unwrap();
    let dir = tempdir().unwrap();
    let receipt_path = dir.path().join("receipt.json");
    let pubkey_path = dir.path().join("pubkey.hex");
    fs::write(&receipt_path, serde_json::to_vec(&receipt).unwrap()).unwrap();
    fs::write(&pubkey_path, hex::encode(pk)).unwrap();
    Fixture {
        _dir: dir,
        receipt: receipt_path,
        pubkey: pubkey_path,
        run_id,
    }
}

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

#[test]
fn verifies_with_the_receipt_before_or_after_the_pubkey_flag() {
    let f = fixture();
    let expected = format!("OK run_id={} key_id=key-v1 entries=2", f.run_id);

    let after = run(&[&f.receipt, &p("--pubkey"), &f.pubkey]);
    assert!(after.success, "stderr: {}", after.stderr);
    assert_eq!(after.stdout.trim(), expected);

    let before = run(&[&p("--pubkey"), &f.pubkey, &f.receipt]);
    assert!(before.success, "stderr: {}", before.stderr);
    assert_eq!(before.stdout.trim(), expected);
}

#[test]
fn a_second_positional_argument_is_rejected_not_used_in_place_of_the_first() {
    let f = fixture();
    let out = run(&[&f.receipt, &p("other.json"), &p("--pubkey"), &f.pubkey]);
    assert!(!out.success);
    assert!(out.stdout.is_empty(), "stdout: {}", out.stdout);
    assert_eq!(out.stderr.trim(), "ERR unknown argument: other.json");
}

#[test]
fn a_flag_is_never_taken_for_the_receipt_path() {
    let f = fixture();

    // No receipt yet: a dash-prefixed word must still be an unknown argument.
    let first = run(&[&p("--bogus")]);
    assert!(!first.success);
    assert_eq!(first.stderr.trim(), "ERR unknown argument: --bogus");

    let short = run(&[&p("-x"), &f.receipt, &p("--pubkey"), &f.pubkey]);
    assert!(!short.success);
    assert_eq!(short.stderr.trim(), "ERR unknown argument: -x");

    // After the receipt too.
    let later = run(&[&f.receipt, &p("--pubkey"), &f.pubkey, &p("--bogus")]);
    assert!(!later.success);
    assert_eq!(later.stderr.trim(), "ERR unknown argument: --bogus");
}

#[test]
fn missing_receipt_or_pubkey_is_reported() {
    let f = fixture();

    let none = run(&[]);
    assert!(!none.success);
    assert!(
        none.stderr.contains("usage: receipt-verify"),
        "{}",
        none.stderr
    );

    let only_pubkey = run(&[&p("--pubkey"), &f.pubkey]);
    assert!(!only_pubkey.success);
    assert!(
        only_pubkey.stderr.contains("usage: receipt-verify"),
        "{}",
        only_pubkey.stderr
    );

    let no_pubkey = run(&[&f.receipt]);
    assert!(!no_pubkey.success);
    assert_eq!(no_pubkey.stderr.trim(), "ERR missing --pubkey <file>");

    // A trailing `--pubkey` without a value is the same as no pubkey.
    let dangling = run(&[&f.receipt, &p("--pubkey")]);
    assert!(!dangling.success);
    assert_eq!(dangling.stderr.trim(), "ERR missing --pubkey <file>");
}

#[test]
fn keyring_debug_names_the_keys_but_never_prints_the_seed() {
    let mut keyring = InMemoryReceiptKeyring::from_secret_seed("key-v1", [0xAB; 32]);
    let dbg = format!("{keyring:?}");
    assert!(dbg.starts_with("InMemoryReceiptKeyring"), "{dbg}");
    assert!(dbg.contains("active_key_id: \"key-v1\""), "{dbg}");
    assert!(dbg.contains("key_count: 1"), "{dbg}");
    // The seed is 0xAB = 171 in every byte, and 0xAB in hex.
    assert!(!dbg.contains("171"), "{dbg}");
    assert!(!dbg.to_lowercase().contains("abab"), "{dbg}");

    keyring.rotate_seed("key-v2", [0xCD; 32]);
    let dbg = format!("{keyring:?}");
    assert!(dbg.contains("active_key_id: \"key-v2\""), "{dbg}");
    assert!(dbg.contains("key_count: 2"), "{dbg}");
    assert!(!dbg.contains("205"), "{dbg}");
}
