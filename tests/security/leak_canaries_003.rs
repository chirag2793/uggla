use std::fmt;
use std::sync::{Arc, Mutex};

use chrono::{Duration, Utc};
use tempfile::tempdir;
use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{Context, SubscriberExt};
use uggla_agent::AgentEvent;
use uggla_approvals::policy::{PolicyDecision, PolicyEffect, RiskClass};
use uggla_core::{OrgId, SubjectId};
use uggla_sandbox::cdp::ElementRef;
use uggla_sandbox::protocol::{Message, RedactedFillBytes};
use uggla_store::{BotRecord, BotState, RunRecord, RunState, SessionRecord, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_tools::rehydrate::rehydrate_text;
use uggla_tools::tokenize::Tokenizer;
use uggla_vault::{
    DekScope, LocalKeySource, LocalKeychainBackend, PlaintextDek, SecretBytes, VaultService,
    generate_dek, seal_with_dek,
};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone, Default)]
struct LogCapture(Arc<Mutex<String>>);

impl<S: Subscriber> Layer<S> for LogCapture {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        struct V<'a>(&'a mut String);
        impl tracing::field::Visit for V<'_> {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
                use std::fmt::Write;
                let _ = write!(self.0, "{}={:?} ", field.name(), value);
            }
        }
        let mut buf = self.0.lock().unwrap();
        event.record(&mut V(&mut buf));
        buf.push('\n');
    }
}

#[tokio::test]
async fn leak_canaries_003_dek_secrets_and_pii_absent_from_debug_errors_logs_and_events() {
    let secret_canary = "CANARY_SECRET_003_SUPER_TOKEN_XYZ";
    let pii_email_canary = "canary.pii.subject@uggla-audit.eu";
    let pii_iban_canary = "DE89370400440532013000";
    let dek_bytes = [0xA7u8; 32];
    let dek_hex = hex::encode(dek_bytes);

    let captured = Arc::new(Mutex::new(String::new()));
    let subscriber = tracing_subscriber::registry().with(LogCapture(Arc::clone(&captured)));
    let _guard = tracing::subscriber::set_default(subscriber);

    let mut observed_surfaces = Vec::new();

    // 1. PlaintextDek, SecretBytes, Envelope, RedactedFillBytes Debug formatting
    let pdek = PlaintextDek::from_bytes(dek_bytes);
    let gen_dek = generate_dek();
    let sbytes = SecretBytes::from_vec(secret_canary.as_bytes().to_vec());
    let env = seal_with_dek(&pdek, Uuid::new_v4(), b"aad", sbytes.expose_bytes()).unwrap();
    let fill_msg = Message::FillSecret {
        element_ref: ElementRef {
            page_id: "p1".into(),
            frame_id: "f1".into(),
            backend_node_id: 7,
            snapshot_version: 1,
            role: "textbox".into(),
            name: "password".into(),
        },
        bound_origin: "https://login.example.com".into(),
        secret_utf8: RedactedFillBytes::from_vec(secret_canary.as_bytes().to_vec()),
        any_field: false,
        nonce: [0x11u8; 16],
    };
    observed_surfaces.push(format!("{pdek:?}"));
    observed_surfaces.push(format!("{gen_dek:?}"));
    observed_surfaces.push(format!("{sbytes:?}"));
    observed_surfaces.push(format!("{env:?}"));
    observed_surfaces.push(format!("{fill_msg:?}"));

    // 2. Vault errors + grant denial + origin mismatch errors never reveal secret value
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("canary003.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x38u8; 32])),
        audit_kek: Some([0x77u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id: OrgId = scope.org_id();
    let sub = SubjectId::new();
    let now = Utc::now();

    let backend = Arc::new(
        LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([0x44u8; 32]))).unwrap(),
    );
    let vault = VaultService::new(backend, "local://canary-kek");
    let meta = vault
        .put_secret(
            &*scope,
            "canary-handle",
            "password",
            &sbytes,
            "https://bank.example.com",
            DekScope::Subject(sub),
            sub,
            now,
        )
        .await
        .unwrap();
    observed_surfaces.push(format!("{meta:?}"));

    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "canary-bot".into(),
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

    // Grant denied error surface
    let deny_err = vault
        .release_for_fill(
            &*scope,
            "canary-handle",
            bot_id,
            "https://bank.example.com",
            [0x22u8; 16],
            sub,
            now,
        )
        .await
        .unwrap_err();
    observed_surfaces.push(format!("{deny_err} {deny_err:?}"));

    // 3. Tokenization + policy-denied rehydration + tool event surfaces
    let raw_pii = format!("User {pii_email_canary} with IBAN {pii_iban_canary}");
    let tokenized = Tokenizer::tokenize_and_persist(
        &*scope,
        &vault,
        run_id,
        sub,
        &raw_pii,
        now + Duration::hours(24),
        now,
    )
    .await
    .unwrap();
    observed_surfaces.push(tokenized.clone());

    let deny_dec = PolicyDecision {
        effect: PolicyEffect::Deny,
        risk_class: RiskClass::Send,
        matched_rule_ids: vec![],
        reason: "policy denied".into(),
    };
    let rehy_denied = rehydrate_text(&*scope, &vault, run_id, &tokenized, &deny_dec)
        .await
        .unwrap_err();
    observed_surfaces.push(format!("{rehy_denied} {rehy_denied:?}"));

    let ev = AgentEvent::ToolResult {
        run_id,
        call_id: "c1".into(),
        tool: "browser.fill_secret".into(),
        summary_redacted: "filled".into(),
        tainted: false,
    };
    observed_surfaces.push(serde_json::to_string(&ev).unwrap());
    observed_surfaces.push(captured.lock().unwrap().clone());

    for surface in &observed_surfaces {
        assert!(
            !surface.contains(secret_canary),
            "secret canary leaked in: {surface}"
        );
        assert!(
            !surface.contains(pii_email_canary),
            "PII email canary leaked in: {surface}"
        );
        assert!(
            !surface.contains(pii_iban_canary),
            "PII IBAN canary leaked in: {surface}"
        );
        assert!(
            !surface.contains(&dek_hex),
            "DEK bytes leaked in: {surface}"
        );
    }
}
