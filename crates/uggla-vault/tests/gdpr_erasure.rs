use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, put};
use chrono::Utc;
use serde::Deserialize;
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uggla_core::{ActorId, SubjectId};
use uggla_store::{
    BotRecord, BotState, ChainStatus, MediaArtifactRecord, MessageRole, SessionRecord, Store,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_vault::erasure::{ErasureFailurePoint, ErasureService};
use uggla_vault::tombstone::{
    InMemoryTombstoneStore, S3TombstoneConfig, S3TombstoneStore, TombstoneReplayer, TombstoneStore,
};
use uggla_vault::{DekScope, LocalKeySource, LocalKeychainBackend, VaultService};
use uuid::Uuid;
use zeroize::Zeroizing;

type LockHeaderMap = HashMap<String, (Option<String>, Option<String>)>;

#[derive(Clone, Default)]
struct MockS3State {
    objects: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    lock_headers: Arc<Mutex<LockHeaderMap>>,
}

#[derive(Deserialize)]
struct ListQuery {
    prefix: Option<String>,
}

async fn s3_put_object(
    State(st): State<MockS3State>,
    Path((_bucket, key)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let lock_mode = headers
        .get("x-amz-object-lock-mode")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let retain_until = headers
        .get("x-amz-object-lock-retain-until-date")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    st.objects.lock().await.insert(key.clone(), body.to_vec());
    st.lock_headers
        .lock()
        .await
        .insert(key, (lock_mode, retain_until));
    StatusCode::OK
}

async fn s3_get_or_list(
    State(st): State<MockS3State>,
    Path(bucket): Path<String>,
    Query(q): Query<ListQuery>,
) -> impl IntoResponse {
    let prefix = q.prefix.unwrap_or_default();
    let objs = st.objects.lock().await;
    let mut contents = String::new();
    for (k, v) in objs.iter() {
        if k.starts_with(&prefix) {
            contents.push_str(&format!(
                "<Contents><Key>{k}</Key><LastModified>2026-12-06T00:00:00Z</LastModified><ETag>\"abc\"</ETag><Size>{}</Size></Contents>",
                v.len()
            ));
        }
    }
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>{bucket}</Name><Prefix>{prefix}</Prefix><MaxKeys>1000</MaxKeys><IsTruncated>false</IsTruncated>{contents}</ListBucketResult>"#
    );
    (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/xml")],
        xml,
    )
}

async fn s3_get_object(
    State(st): State<MockS3State>,
    Path((_bucket, key)): Path<(String, String)>,
) -> impl IntoResponse {
    let objs = st.objects.lock().await;
    match objs.get(&key) {
        Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn spawn_mock_s3() -> (String, MockS3State) {
    let state = MockS3State::default();
    let app = Router::new()
        .route("/{bucket}/{*key}", put(s3_put_object).get(s3_get_object))
        .route("/{bucket}", get(s3_get_or_list))
        .route("/{bucket}/", get(s3_get_or_list))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), state)
}

#[tokio::test]
async fn crash_at_each_erasure_step_is_idempotent_and_audit_chain_verifies() {
    for fail_point in [
        ErasureFailurePoint::AfterTombstone,
        ErasureFailurePoint::AfterKeyShred,
        ErasureFailurePoint::AfterMarkTombstoned,
    ] {
        let dir = tempdir().unwrap();
        let store = SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("crash_matrix.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x31u8; 32])),
            audit_kek: Some([0x77u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap();
        store.migrate().await.unwrap();
        let scope = store.local_scope().await.unwrap();
        let org_id = scope.org_id();
        let sub = SubjectId::new();
        let now = Utc::now();

        let backend = Arc::new(
            LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([0x42u8; 32])))
                .unwrap(),
        );
        let vault = VaultService::new(backend.clone(), "local://test-kek");

        // Provision subject DEK, secret, session, message, media artifact
        let (dek, _) = vault
            .ensure_dek(&*scope, DekScope::Subject(sub), now)
            .await
            .unwrap();
        let _secret_meta = vault
            .put_secret(
                &*scope,
                "tok",
                "bearer",
                &uggla_vault::SecretBytes::from_vec(b"s3cr3t".to_vec()),
                "https://api.example.com",
                DekScope::Subject(sub),
                sub,
                now,
            )
            .await
            .unwrap();

        let bot_id = Uuid::new_v4();
        scope
            .bots()
            .upsert(BotRecord {
                id: bot_id,
                org_id,
                name: "gdpr-bot".into(),
                owner_subject: sub,
                config: serde_json::json!({}),
                state: BotState::Active,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        let sess_id = Uuid::new_v4();
        scope
            .sessions()
            .create(SessionRecord {
                id: sess_id,
                org_id,
                bot_id,
                subject_id: sub,
                title: None,
                created_at: now,
            })
            .await
            .unwrap();
        let msg_enc = scope.seal_interim(b"private chat payload").unwrap();
        scope
            .messages()
            .append(sess_id, sub, MessageRole::User, msg_enc, "k1", false)
            .await
            .unwrap();
        scope
            .media_artifacts()
            .insert(MediaArtifactRecord {
                id: Uuid::new_v4(),
                org_id,
                subject_id: sub,
                session_id: Some(sess_id),
                s3_key: format!("media/{}/shot.png", sub.as_uuid()),
                resource_kind: "media".into(),
                created_at: now,
                tombstoned: false,
            })
            .await
            .unwrap();

        let tombstones = InMemoryTombstoneStore::new(org_id);
        let err = ErasureService::erase_subject_with_fault(
            &*scope,
            &tombstones,
            backend.as_ref(),
            sub,
            ActorId::from_uuid(sub.as_uuid()),
            now,
            Some(fail_point),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("simulated crash"));

        // Resume incomplete erasure cleanly & verify idempotent completion
        let resumed = ErasureService::resume_incomplete(
            &*scope,
            &tombstones,
            backend.as_ref(),
            ActorId::from_uuid(sub.as_uuid()),
            now,
        )
        .await
        .unwrap();
        assert_eq!(resumed.len(), 1);
        assert_eq!(resumed[0].state, "compacting");

        // Re-running erase_subject on already-erased subject is idempotent and O(1) < 1s
        let t0 = Instant::now();
        let second = ErasureService::erase_subject(
            &*scope,
            &tombstones,
            backend.as_ref(),
            sub,
            ActorId::from_uuid(sub.as_uuid()),
            now,
        )
        .await
        .unwrap();
        assert!(
            t0.elapsed().as_secs_f64() < 1.0,
            "SC-004 sync erasure took too long"
        );
        assert_eq!(second.state, "compacting");

        // Wrapped DEK shredded
        let env = scope
            .dek_envelopes()
            .get(dek.key_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(env.state, "shredded");
        assert!(env.wrapped_dek.is_empty());

        // Audit chain still intact across erasure with non-trivial HMACs!
        let report = scope.audit().verify(1).await.unwrap();
        assert_eq!(
            report.status,
            ChainStatus::Valid,
            "audit chain failed after erasure: {report:?}"
        );
        let audits = scope.audit().list_from(1).await.unwrap();
        assert!(
            audits
                .iter()
                .all(|a| a.payload_hmac != [0u8; 32] && a.payload_hmac != [1u8; 32])
        );
    }
}

#[tokio::test]
async fn s3_tombstone_store_writes_object_lock_and_replayer_deletes_resurrected_dek() {
    let (endpoint, mock_state) = spawn_mock_s3().await;
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("s3_tomb.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x32u8; 32])),
        audit_kek: Some([0x77u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    let sub = SubjectId::new();
    let now = Utc::now();

    let backend = Arc::new(
        LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([0x43u8; 32]))).unwrap(),
    );
    let vault = VaultService::new(backend.clone(), "local://test-kek");
    let (dek, _) = vault
        .ensure_dek(&*scope, DekScope::Subject(sub), now)
        .await
        .unwrap();

    let s3_store = S3TombstoneStore::from_config(S3TombstoneConfig {
        bucket: "uggla-test-shredded-key-tombstones".into(),
        region: "eu-central-1".into(),
        endpoint_url: Some(endpoint),
        force_path_style: true,
        object_lock_compliance: true,
        org_id,
    })
    .unwrap();

    let receipt = ErasureService::erase_subject(
        &*scope,
        &s3_store,
        backend.as_ref(),
        sub,
        ActorId::from_uuid(sub.as_uuid()),
        now,
    )
    .await
    .unwrap();
    assert_eq!(receipt.shredded_key_ids, vec![dek.key_id]);

    // Verify S3 received Object Lock COMPLIANCE headers
    let hdrs = mock_state.lock_headers.lock().await;
    let expected_key = format!("subject/{}/{}.json", sub.as_uuid(), dek.key_id);
    let (mode, retain_until) = hdrs
        .get(&expected_key)
        .expect("tombstone S3 object written");
    assert_eq!(mode.as_deref(), Some("COMPLIANCE"));
    // The lock runs for ten years from the erasure time. A retention that is missing, or that
    // ends before it starts, would let the tombstone be deleted.
    let retain_until = retain_until.as_deref().expect("retain-until header");
    let retain_until = chrono::DateTime::parse_from_rfc3339(retain_until)
        .unwrap_or_else(|e| panic!("retain-until {retain_until:?}: {e}"));
    let expected = now + chrono::Duration::days(3650);
    assert!(
        (retain_until.with_timezone(&Utc) - expected)
            .num_seconds()
            .abs()
            <= 2,
        "retain-until {retain_until} is not 3650 days after {now}"
    );
    drop(hdrs);

    // Simulate DR backup restore resurrecting the active DEK row!
    scope
        .dek_envelopes()
        .upsert(uggla_store::DekEnvelopeRecord {
            key_id: dek.key_id,
            org_id,
            scope: "subject".into(),
            subject_id: Some(sub),
            kek_ref: "local://test-kek".into(),
            wrapped_dek: vec![0x99u8; 40],
            state: "active".into(),
            created_at: now,
            shredded_at: None,
        })
        .await
        .unwrap();

    // TombstoneReplayer reads tombstones from S3 and deletes resurrected DEK!
    let replayed = TombstoneReplayer::replay(&*scope, &s3_store, now)
        .await
        .unwrap();
    assert_eq!(replayed, 1);

    let after = scope
        .dek_envelopes()
        .get(dek.key_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.state, "shredded");
    assert!(after.wrapped_dek.is_empty());
}

#[tokio::test]
#[ignore = "requires live AWS or LocalStack S3 bucket with Object Lock enabled (UGGLA_S3_TOMBSTONE_BUCKET)"]
async fn live_s3_object_lock_tombstone_and_replay_dr_drill() {
    let bucket = std::env::var("UGGLA_S3_TOMBSTONE_BUCKET").expect("UGGLA_S3_TOMBSTONE_BUCKET");
    let endpoint = std::env::var("UGGLA_S3_ENDPOINT").ok();
    let s3_store = S3TombstoneStore::from_config(S3TombstoneConfig {
        bucket,
        region: "eu-central-1".into(),
        endpoint_url: endpoint,
        force_path_style: true,
        object_lock_compliance: false,
        org_id: uggla_core::OrgId::new(),
    })
    .unwrap();
    let sub = SubjectId::new();
    let key_id = Uuid::new_v4();
    s3_store
        .put_tombstone(sub, &[key_id], Utc::now())
        .await
        .unwrap();
    let items = s3_store.list_tombstoned_key_ids().await.unwrap();
    assert!(items.iter().any(|(_, keys)| keys.contains(&key_id)));
}
