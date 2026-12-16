//! Tests written to kill mutants that the nightly mutation run (cargo-mutants on `uggla-vault`)
//! reported as missed. Each test names the behaviour it pins down.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use tempfile::tempdir;
use tokio::sync::Mutex;
use uggla_core::{ActorId, OrgId, SubjectId};
use uggla_store::{DekEnvelopeRecord, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_vault::erasure::ErasureService;
use uggla_vault::tombstone::{FileTombstoneStore, InMemoryTombstoneStore, TombstoneStore};
use uggla_vault::{
    AwsKmsBackend, AwsKmsConfig, DekScope, DekState, LocalKeySource, LocalKeychainBackend,
    PlaintextDek, SecretsBackend, VaultError, VaultService, generate_dek,
};
use uuid::Uuid;
use zeroize::Zeroizing;

fn local_backend(byte: u8) -> LocalKeychainBackend {
    LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([byte; 32]))).unwrap()
}

fn aws_config() -> AwsKmsConfig {
    AwsKmsConfig {
        region: "eu-central-1".into(),
        endpoint_url: Some("http://127.0.0.1:9".into()),
        access_key_id: Some("AKIA-CANARY-ACCESS".into()),
        secret_access_key: Some("CANARY-SECRET-KEY".into()),
        session_token: Some("CANARY-SESSION-TOKEN".into()),
    }
}

async fn sqlite_scope(tag: u8) -> (tempfile::TempDir, Box<dyn uggla_store::OrgScope>) {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("mutants.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([tag; 32])),
        audit_kek: Some([tag.wrapping_add(1); 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    // The scope keeps the pool alive, so the store handle can go.
    (dir, scope)
}

// ---- backend ids -------------------------------------------------------------------------

#[test]
fn backend_ids_name_the_backend() {
    assert_eq!(local_backend(1).backend_id(), "local-keychain");
    assert_eq!(
        AwsKmsBackend::new(aws_config()).unwrap().backend_id(),
        "aws-kms"
    );
}

// ---- Debug output: named, and never the secrets -------------------------------------------

#[test]
fn local_backend_debug_names_the_type_and_hides_the_kek() {
    let dbg = format!("{:?}", local_backend(0xEE));
    assert!(dbg.contains("LocalKeychainBackend"), "{dbg}");
    assert!(dbg.contains("[REDACTED]"), "{dbg}");
    assert!(!dbg.contains("238, 238"), "{dbg}");
    assert!(!dbg.to_lowercase().contains("eeee"), "{dbg}");
}

#[test]
fn aws_config_debug_shows_region_and_endpoint_but_redacts_credentials() {
    let dbg = format!("{:?}", aws_config());
    assert!(dbg.contains("AwsKmsConfig"), "{dbg}");
    assert!(dbg.contains("eu-central-1"), "{dbg}");
    assert!(dbg.contains("http://127.0.0.1:9"), "{dbg}");
    assert!(dbg.contains("[REDACTED]"), "{dbg}");
    for secret in [
        "AKIA-CANARY-ACCESS",
        "CANARY-SECRET-KEY",
        "CANARY-SESSION-TOKEN",
    ] {
        assert!(!dbg.contains(secret), "{dbg}");
    }
}

#[test]
fn aws_backend_debug_names_the_type() {
    let dbg = format!("{:?}", AwsKmsBackend::new(aws_config()).unwrap());
    assert!(dbg.contains("AwsKmsBackend"), "{dbg}");
    assert!(!dbg.contains("CANARY"), "{dbg}");
}

// ---- local unwrap: too-short input is an error, not a panic -------------------------------

#[tokio::test]
async fn unwrap_rejects_input_shorter_than_nonce_plus_tag() {
    let backend = local_backend(3);
    let ctx = BTreeMap::new();
    // Under 24 bytes would panic in split_at if the length guard let it through.
    for len in [0usize, 1, 10, 23, 24, 30, 39] {
        let err = backend
            .unwrap_dek("local://kek", &vec![7u8; len], &ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, VaultError::WrongKey), "len {len}: {err:?}");
    }
    // The real thing still round-trips.
    let dek = generate_dek();
    let wrapped = backend.wrap_dek("local://kek", &dek, &ctx).await.unwrap();
    assert_eq!(wrapped.len(), 24 + 32 + 16);
    let back = backend
        .unwrap_dek("local://kek", &wrapped, &ctx)
        .await
        .unwrap();
    assert_eq!(back.as_bytes(), dek.as_bytes());
}

// ---- DekState database strings ------------------------------------------------------------

#[test]
fn dek_state_db_strings_round_trip_and_unknown_is_none() {
    assert_eq!(DekState::from_db_str("active"), Some(DekState::Active));
    assert_eq!(DekState::from_db_str("shredded"), Some(DekState::Shredded));
    assert_eq!(DekState::from_db_str("ACTIVE"), None);
    assert_eq!(DekState::from_db_str(""), None);
    assert_eq!(DekState::from_db_str("destroyed"), None);
    for s in [DekState::Active, DekState::Shredded] {
        assert_eq!(DekState::from_db_str(s.as_db_str()), Some(s));
    }
}

// ---- tombstone stores ---------------------------------------------------------------------

#[tokio::test]
async fn in_memory_tombstones_return_the_manifest_key_and_list_what_was_written() {
    let store = InMemoryTombstoneStore::new(OrgId::new());
    assert!(store.list_tombstoned_key_ids().await.unwrap().is_empty());

    let subject = SubjectId::new();
    let keys = [Uuid::new_v4(), Uuid::new_v4()];
    let manifest = store
        .put_tombstone(subject, &keys, Utc::now())
        .await
        .unwrap();
    assert_eq!(
        manifest,
        format!("subject/{}/manifest.json", subject.as_uuid())
    );

    let listed = store.list_tombstoned_key_ids().await.unwrap();
    // One entry for the manifest and one for each key.
    assert_eq!(listed.len(), 1 + keys.len());
    for entry in &listed {
        assert_eq!(entry, &(subject, keys.to_vec()));
    }
}

#[tokio::test]
async fn file_tombstones_treat_a_missing_file_as_empty_but_any_other_read_error_as_failure() {
    let dir = tempdir().unwrap();
    let org = OrgId::new();

    let missing = FileTombstoneStore::new(org, dir.path().join("none.json"));
    assert!(missing.list_tombstoned_key_ids().await.unwrap().is_empty());

    // A directory where the file should be is unreadable, not "nothing erased": silently
    // treating it as empty would forget erasures.
    let unreadable = FileTombstoneStore::new(org, dir.path());
    let err = unreadable.list_tombstoned_key_ids().await.unwrap_err();
    assert!(matches!(err, VaultError::BackendUnavailable(_)), "{err:?}");
    let err = unreadable
        .put_tombstone(SubjectId::new(), &[Uuid::new_v4()], Utc::now())
        .await
        .unwrap_err();
    assert!(matches!(err, VaultError::BackendUnavailable(_)), "{err:?}");
}

// ---- VaultService::unwrap_envelope --------------------------------------------------------

#[tokio::test]
async fn unwrap_envelope_opens_active_keys_and_refuses_shredded_ones() {
    let (_dir, scope) = sqlite_scope(0x21).await;
    let vault = VaultService::new(Arc::new(local_backend(9)), "local://kek");
    let (rec, plain) = vault
        .ensure_dek(&*scope, DekScope::Org, Utc::now())
        .await
        .unwrap();

    let opened: PlaintextDek = vault.unwrap_envelope(&rec).await.unwrap();
    assert_eq!(opened.as_bytes(), plain.as_bytes());

    let mut shredded = rec.clone();
    shredded.state = DekState::Shredded.as_db_str().into();
    let err = vault.unwrap_envelope(&shredded).await.unwrap_err();
    assert!(
        matches!(err, VaultError::KeyShredded(id) if id == rec.key_id),
        "{err:?}"
    );
}

// ---- erasure only asks the backend to destroy keys that have a KEK reference --------------

struct RecordingBackend {
    inner: LocalKeychainBackend,
    destroyed: Mutex<Vec<(String, Uuid)>>,
}

#[async_trait]
impl SecretsBackend for RecordingBackend {
    fn backend_id(&self) -> &'static str {
        "recording"
    }
    async fn wrap_dek(
        &self,
        kek_ref: &str,
        dek: &PlaintextDek,
        ctx: &BTreeMap<String, String>,
    ) -> Result<Vec<u8>, VaultError> {
        self.inner.wrap_dek(kek_ref, dek, ctx).await
    }
    async fn unwrap_dek(
        &self,
        kek_ref: &str,
        wrapped: &[u8],
        ctx: &BTreeMap<String, String>,
    ) -> Result<PlaintextDek, VaultError> {
        self.inner.unwrap_dek(kek_ref, wrapped, ctx).await
    }
    async fn destroy_key(&self, kek_ref: &str, key_id: Uuid) -> Result<(), VaultError> {
        self.destroyed
            .lock()
            .await
            .push((kek_ref.to_string(), key_id));
        Ok(())
    }
}

#[tokio::test]
async fn erasure_destroys_keys_with_a_kek_ref_and_skips_those_without() {
    let (_dir, scope) = sqlite_scope(0x31).await;
    let subject = SubjectId::new();
    let now = Utc::now();
    let (with_kek, without_kek) = (Uuid::new_v4(), Uuid::new_v4());
    for (key_id, kek_ref) in [(with_kek, "local://kek-a"), (without_kek, "")] {
        scope
            .dek_envelopes()
            .upsert(DekEnvelopeRecord {
                key_id,
                org_id: scope.org_id(),
                scope: "subject".into(),
                subject_id: Some(subject),
                kek_ref: kek_ref.into(),
                wrapped_dek: vec![0x55; 40],
                state: "active".into(),
                created_at: now,
                shredded_at: None,
            })
            .await
            .unwrap();
    }

    let backend = RecordingBackend {
        inner: local_backend(5),
        destroyed: Mutex::new(Vec::new()),
    };
    let tombstones = InMemoryTombstoneStore::new(scope.org_id());
    let receipt = ErasureService::erase_subject(
        &*scope,
        &tombstones,
        &backend,
        subject,
        ActorId::from_uuid(subject.as_uuid()),
        now,
    )
    .await
    .unwrap();

    let mut shredded = receipt.shredded_key_ids.clone();
    shredded.sort();
    let mut expected = vec![with_kek, without_kek];
    expected.sort();
    assert_eq!(shredded, expected);
    assert_eq!(
        *backend.destroyed.lock().await,
        vec![("local://kek-a".to_string(), with_kek)]
    );
}
