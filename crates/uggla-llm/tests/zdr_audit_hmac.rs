//! Pins down the payload hash of every ZDR audit row (kills the missed mutants on
//! `zdr_audit_hmac`, which returned a constant such as `[0; 32]` without any test noticing).

use chrono::Utc;
use serde::Serialize;
use tempfile::tempdir;
use uggla_core::{ActorId, OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::residency::{
    decide_and_audit_provider_from_store, grant_zdr_waiver, revoke_zdr_waiver,
};
use uggla_store::{ProviderZdrPolicyRecord, Store, audit};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use zeroize::Zeroizing;

/// Same fields, in the same order, as the payload the crate hashes.
#[derive(Serialize)]
struct Payload<'a> {
    provider_id: &'a str,
    action: &'a str,
    allowed: bool,
}

#[tokio::test]
async fn every_zdr_audit_row_carries_the_keyed_hash_of_its_decision() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("zdr_hmac.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x61u8; 32])),
        audit_kek: Some([0x62u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();

    let now = Utc::now();
    let admin = SubjectId::new();
    let actor = ActorId::from_uuid(admin.as_uuid());
    let meta = ProviderZdrMetadata {
        region: Region::parse("us-east-1"),
        zdr_status: ZdrStatus::ByoKeyUnverified,
    };
    scope
        .provider_policies()
        .upsert(ProviderZdrPolicyRecord {
            org_id,
            provider_id: "openai".into(),
            region: "us-east-1".into(),
            zdr_status: ZdrStatus::ByoKeyUnverified,
            waiver: None,
        })
        .await
        .unwrap();

    // block -> grant -> allow with waiver -> revoke: one audit row for each.
    let decide = || {
        decide_and_audit_provider_from_store(
            scope.as_ref(),
            OrgResidency::Eu,
            "openai",
            Some(&meta),
            actor,
            now,
        )
    };
    decide().await.unwrap_err();
    grant_zdr_waiver(
        scope.as_ref(),
        "openai",
        "us-east-1",
        ZdrStatus::ByoKeyUnverified,
        admin,
        now,
    )
    .await
    .unwrap();
    decide().await.unwrap();
    revoke_zdr_waiver(scope.as_ref(), "openai", admin, now)
        .await
        .unwrap();

    let salt = scope.audit().payload_salt().await.unwrap();
    let expect = |action: &str, allowed: bool| {
        audit::compute_payload_hmac(
            &salt,
            &Payload {
                provider_id: "openai",
                action,
                allowed,
            },
        )
        .unwrap()
    };
    let rows: Vec<_> = scope
        .audit()
        .list_from(1)
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.action_class.starts_with("zdr."))
        .map(|r| (r.action_class, r.payload_hmac))
        .collect();
    let expected = vec![
        ("zdr.block".to_string(), expect("block", false)),
        (
            "zdr.waiver_granted".to_string(),
            expect("waiver_granted", true),
        ),
        ("zdr.allow_waiver".to_string(), expect("allow_waiver", true)),
        (
            "zdr.waiver_revoked".to_string(),
            expect("waiver_revoked", false),
        ),
    ];
    assert_eq!(rows, expected);

    // The four hashes differ from each other and are not a constant.
    for (i, (_, a)) in rows.iter().enumerate() {
        assert_ne!(*a, [0u8; 32]);
        assert_ne!(*a, [1u8; 32]);
        for (_, b) in &rows[i + 1..] {
            assert_ne!(a, b);
        }
    }
}
