use chrono::{Duration, Utc};
use std::sync::Arc;
use tempfile::tempdir;
use uggla_approvals::policy::{PolicyDecision, PolicyEffect, RiskClass};
use uggla_core::{OrgResidency, SubjectId};
use uggla_store::{BotRecord, BotState, RunRecord, RunState, SessionRecord, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_tools::redact::redact_pii;
use uggla_tools::rehydrate::rehydrate_text;
use uggla_tools::tokenize::{
    PiiKind, SessionTokenMap, Tokenizer, detect_pii_spans, passes_iban_mod97, passes_luhn,
};
use uggla_vault::{LocalKeySource, LocalKeychainBackend, VaultService};
use uuid::Uuid;
use zeroize::Zeroizing;

#[test]
fn golden_pii_detectors_cover_email_iban_luhn_phone_and_api_keys() {
    let sample = "Contact alice.smith@example.eu or +49 30 12345678, IBAN DE89370400440532013000, card 4111-1111-1111-1111, key sk-live_AbCdEfGhIjKlMnOp123456.";
    let spans = detect_pii_spans(sample);
    let kinds: Vec<PiiKind> = spans.iter().map(|s| s.kind).collect();
    assert!(kinds.contains(&PiiKind::Email), "missed email: {spans:?}");
    assert!(kinds.contains(&PiiKind::Phone), "missed phone: {spans:?}");
    assert!(kinds.contains(&PiiKind::Iban), "missed IBAN: {spans:?}");
    assert!(
        kinds.contains(&PiiKind::CreditCard),
        "missed card: {spans:?}"
    );
    assert!(
        kinds.contains(&PiiKind::ApiKey),
        "missed API key: {spans:?}"
    );

    // Non-Luhn 16 digits and invalid IBAN checksum MUST NOT match
    let false_positives = "ref 4111-1111-1111-1112 and code DE00123456789012345678";
    let fp_spans = detect_pii_spans(false_positives);
    assert!(!fp_spans.iter().any(|s| s.kind == PiiKind::CreditCard));
    assert!(!fp_spans.iter().any(|s| s.kind == PiiKind::Iban));
}

#[tokio::test]
async fn encrypted_token_map_roundtrip_ephemeral_ttl_and_policy_gated_rehydration() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("tok.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x71u8; 32])),
        audit_kek: Some([0x77u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    let _ = store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();

    let now = Utc::now();
    let sub = SubjectId::new();
    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "tok-bot".into(),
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
    let run_id = Uuid::new_v4();
    scope
        .runs()
        .create(RunRecord {
            id: run_id,
            org_id,
            session_id: sess_id,
            bot_id,
            state: RunState::Running,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: now,
            finished_at: None,
        })
        .await
        .unwrap();

    let backend = Arc::new(
        LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([0x33u8; 32]))).unwrap(),
    );
    let vault = VaultService::new(backend, "local://kek");

    let raw = "Send invoice to jane.doe@example.org for DE89370400440532013000";
    let tokenized = Tokenizer::tokenize_and_persist(
        scope.as_ref(),
        &vault,
        run_id,
        sub,
        raw,
        now + Duration::hours(24),
        now,
    )
    .await
    .unwrap();
    assert!(!tokenized.contains("jane.doe@example.org"));
    assert!(!tokenized.contains("DE89370400440532013000"));
    assert!(tokenized.contains("[EMAIL_1]"));
    assert!(tokenized.contains("[IBAN_1]"));

    // Encrypted map in DB must not contain raw PII
    let rec = scope.token_maps().get(run_id).await.unwrap().unwrap();
    assert!(!rec.map_enc.windows(8).any(|w| w == b"jane.doe"));

    // Many texts cost one write, and texts with nothing new cost none. Every write is sealed
    // afresh, so an unchanged ciphertext was not written.
    let stored = async || {
        scope
            .token_maps()
            .get(run_id)
            .await
            .unwrap()
            .unwrap()
            .map_enc
    };
    let day = Duration::hours(24);
    let before = stored().await;
    let mut session = Tokenizer::open(scope.as_ref(), &vault, run_id)
        .await
        .unwrap();
    assert_eq!(session.tokenize(raw), tokenized);
    assert_eq!(session.tokenize("nothing private"), "nothing private");
    session
        .save(scope.as_ref(), &vault, sub, now + day, now)
        .await
        .unwrap();
    assert_eq!(stored().await, before);
    session.tokenize("write to new.person@example.org");
    session
        .save(scope.as_ref(), &vault, sub, now + day, now)
        .await
        .unwrap();
    let after = stored().await;
    assert_ne!(after, before);
    // Late in the day it is written again, so that it outlives the run.
    let later = now + Duration::hours(13);
    session
        .save(scope.as_ref(), &vault, sub, later + day, later)
        .await
        .unwrap();
    assert_ne!(stored().await, after);
    // Back to a map that ends with the first day, for what follows.
    session.tokenize("and to another.person@example.org");
    session
        .save(scope.as_ref(), &vault, sub, now + day, now)
        .await
        .unwrap();

    // Denied / Ask policy decision blocks rehydration (fail closed)
    let ask_dec = PolicyDecision {
        effect: PolicyEffect::Ask,
        risk_class: RiskClass::Send,
        matched_rule_ids: vec![],
        reason: "needs approval".into(),
    };
    assert!(
        rehydrate_text(scope.as_ref(), &vault, run_id, &tokenized, &ask_dec)
            .await
            .is_err()
    );

    // Approved / Allow policy decision rehydrates cleanly
    let allow_dec = PolicyDecision {
        effect: PolicyEffect::Allow,
        risk_class: RiskClass::Send,
        matched_rule_ids: vec![],
        reason: "approved".into(),
    };
    let restored = rehydrate_text(scope.as_ref(), &vault, run_id, &tokenized, &allow_dec)
        .await
        .unwrap();
    assert_eq!(restored, raw);

    // Expired token_map purged after run end + 24h
    let purged = scope
        .token_maps()
        .purge_expired(now + Duration::hours(25))
        .await
        .unwrap();
    assert_eq!(purged, 1);

    let redacted = redact_pii("Contact jane.doe@example.org or IBAN DE89370400440532013000");
    assert_eq!(redacted, "Contact [REDACTED:EMAIL] or IBAN [REDACTED:IBAN]");
    assert_eq!(redact_pii("clean status text"), "clean status text");

    // Luhn, IBAN MOD-97, Debug redaction, adjacent spans, and token_map AAD cross-run tampering
    assert!(passes_luhn("5555555555554444"));
    assert!(!passes_luhn("5555555555554443"));
    assert!(!passes_luhn("1234"));
    assert!(passes_iban_mod97("DE89370400440532013000"));
    assert!(!passes_iban_mod97("1E89370400440532013000"));
    assert!(!passes_iban_mod97("D189370400440532013000"));
    assert!(!passes_iban_mod97("DEA9370400440532013000"));
    assert!(!passes_iban_mod97("DE8A370400440532013000"));
    assert!(!passes_iban_mod97("DE89370400440532013001"));

    let adj =
        detect_pii_spans("a@b.co DE89370400440532013000 sk-proj-abcdefghijklmnopqrstuvwxyz123456");
    assert_eq!(adj.len(), 3);
    assert!(adj[0].start < adj[1].start && adj[1].start < adj[2].start);
    let overlap = detect_pii_spans("sk-test-a@example.com-secretkey12345678");
    assert!(!overlap.is_empty());

    let mut m_dbg = SessionTokenMap::new();
    m_dbg.tokenize("jane@example.org");
    assert!(format!("{m_dbg:?}").contains("[REDACTED]"));

    // Cross-run token_map ciphertext swap must fail AAD authentication
    let tok2 = Tokenizer::tokenize_and_persist(
        scope.as_ref(),
        &vault,
        run_id,
        sub,
        "secret@example.org",
        now + Duration::hours(24),
        now,
    )
    .await
    .unwrap();
    assert!(tok2.contains("[EMAIL_"));
    let mut stolen = scope.token_maps().get(run_id).await.unwrap().unwrap();
    let other_run = Uuid::new_v4();
    scope
        .runs()
        .create(RunRecord {
            id: other_run,
            org_id,
            session_id: sess_id,
            bot_id,
            state: RunState::Running,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: now,
            finished_at: None,
        })
        .await
        .unwrap();
    stolen.run_id = other_run;
    scope.token_maps().upsert(stolen).await.unwrap();
    assert!(
        Tokenizer::load_map(scope.as_ref(), &vault, other_run)
            .await
            .is_err()
    );
}
