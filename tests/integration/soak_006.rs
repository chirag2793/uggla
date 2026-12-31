use std::sync::Arc;

use chrono::{Duration, TimeZone, Utc};
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use uggla_core::{OrgId, OrgResidency, SubjectId};
use uggla_forecast::{PriceTable, RoutineCostForecaster};
use uggla_memory::embed::LocalHashEmbedder;
use uggla_memory::extract::ExtractionSource;
use uggla_memory::recall::format_recalled_memories_note;
use uggla_memory::store::MemoryPipeline;
use uggla_receipts::chain::{ReceiptEntry, ReceiptRunMetadata};
use uggla_receipts::sign::{
    InMemoryReceiptKeyring, ReceiptBuilder, persist_receipt, verify_signed_receipt,
};
use uggla_scheduler::claim::{ClaimEngine, ConcurrencyPolicy, DispatchOutcome};
use uggla_scheduler::cron::CronSchedule;
use uggla_scheduler::triggers::cron::enqueue_cron_dues;
use uggla_skills::bundle::{SkillBundle, SkillManifest};
use uggla_skills::loader::SkillStoreService;
use uggla_store::{
    BotRecord, BotState, RoutineAutonomy, RoutineCatchup, RoutineRecord, RunState, SessionRecord,
    Store, UsageRecord, audit,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uggla_vault::{LocalKeySource, LocalKeychainBackend, VaultService};
use uuid::Uuid;
use zeroize::Zeroizing;

#[tokio::test]
async fn seven_day_daily_routine_soak_with_memory_skills_receipts_and_forecast() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("soak006.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x18u8; 32])),
        audit_kek: Some([0x28u8; 32]),
        max_connections: 4,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let org_id = OrgId::new();
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();
    let scope = store.scope(org_id).await.unwrap();
    let sub = SubjectId::new();
    let bot_id = Uuid::new_v4();
    let day0 = audit::normalize_timestamp(Utc.with_ymd_and_hms(2026, 12, 1, 8, 0, 0).unwrap());

    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "soak-bot".into(),
            owner_subject: sub,
            config: serde_json::json!({}),
            state: BotState::Active,
            created_at: day0,
            updated_at: day0,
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
            title: Some("soak".into()),
            created_at: day0,
        })
        .await
        .unwrap();

    // Skill pinned & allowlisted
    let bundle = SkillBundle::new(
        SkillManifest {
            name: "daily-brief".into(),
            version_label: "1.0.0".into(),
            description: "Daily brief".into(),
            declared_permissions: serde_json::json!({}),
            checks: Vec::new(),
        },
        "Summarize daily operational metrics cleanly.",
    );
    let skill_ver = SkillStoreService::publish_bundle(scope.as_ref(), &bundle, sub, day0)
        .await
        .unwrap();
    SkillStoreService::allow_bot_skill(scope.as_ref(), bot_id, skill_ver.skill_id, skill_ver.id)
        .await
        .unwrap();

    // Daily routine in Europe/Berlin
    let routine_id = Uuid::new_v4();
    let routine = RoutineRecord {
        id: routine_id,
        org_id,
        bot_id,
        name: "daily-morning-brief".into(),
        trigger: serde_json::json!({"kind": "cron", "expr": "0 9 * * *"}),
        tz: "Europe/Berlin".into(),
        prompt: "Produce morning brief".into(),
        skill_ids: vec![skill_ver.skill_id],
        autonomy: RoutineAutonomy::Supervised,
        catchup: RoutineCatchup::RunOnce,
        catchup_max: 1,
        max_concurrent: 1,
        retry: serde_json::json!({"max": 2, "backoff_s": [30]}),
        budget_id: None,
        enabled: true,
        version: 1,
        created_at: day0,
    };
    scope.routines().upsert(routine.clone()).await.unwrap();

    let backend = Arc::new(
        LocalKeychainBackend::new(LocalKeySource::RawKek(Zeroizing::new([0x77u8; 32]))).unwrap(),
    );
    let vault = VaultService::new(backend, "local-kek");
    let mut mem = MemoryPipeline::new(Arc::new(LocalHashEmbedder::new(64)));
    let keyring = InMemoryReceiptKeyring::generate("soak-key");
    let pubkey = keyring.verifying_key_bytes("soak-key").unwrap();
    let sched = CronSchedule::parse("0 9 * * *", &routine.tz).unwrap();

    let mut cursor = day0;
    for day in 0..7 {
        let now = sched.next_due(cursor).unwrap().unwrap();
        let inserted = enqueue_cron_dues(scope.as_ref(), &routine, "0 9 * * *", cursor, now)
            .await
            .unwrap();
        assert_eq!(inserted.len(), 1);
        cursor = now;

        let disp = ClaimEngine::claim_and_dispatch(
            scope.as_ref(),
            "soak-worker",
            sess_id,
            now,
            60,
            ConcurrencyPolicy::SkipWhenFull,
        )
        .await
        .unwrap()
        .unwrap();
        let run_id = match disp {
            DispatchOutcome::Started { run_id, .. } => run_id,
            other => panic!("expected Started, got {other:?}"),
        };

        let _loaded = SkillStoreService::load_for_bot(
            scope.as_ref(),
            bot_id,
            skill_ver.skill_id,
            skill_ver.id,
            &bundle,
        )
        .await
        .unwrap();
        let _mem_id = mem
            .extract_and_store(
                scope.as_ref(),
                &vault,
                bot_id,
                Some(sub),
                Some(run_id),
                &format!("Day {day} operational status nominal"),
                ExtractionSource::TrustedUser,
                false,
                now,
            )
            .await
            .unwrap();
        let recalled = mem
            .recall(scope.as_ref(), &vault, bot_id, "operational status", 3)
            .await
            .unwrap();
        let _note = format_recalled_memories_note(&recalled);

        let receipt = ReceiptBuilder::build_and_sign(
            &keyring,
            ReceiptRunMetadata {
                org_id,
                run_id,
                routine_id: Some(routine_id),
                bot_id,
                step_count: 1,
                created_at: now,
            },
            vec![ReceiptEntry {
                step_hash: Sha256::digest(format!("day-{day}").as_bytes()).into(),
                policy_decision_hash: Sha256::digest(b"supervised-ok").into(),
                approval_hash: None,
            }],
        )
        .unwrap();
        verify_signed_receipt(&receipt, &pubkey).unwrap();
        persist_receipt(scope.as_ref(), &receipt).await.unwrap();

        scope
            .runs()
            .update_state(
                run_id,
                RunState::Completed,
                false,
                Some(now + Duration::seconds(2)),
            )
            .await
            .unwrap();

        scope
            .usage()
            .record(UsageRecord {
                id: Uuid::new_v4(),
                org_id,
                run_id: Some(run_id),
                provider: "anthropic".into(),
                model: "claude-sonnet".into(),
                input_tokens: Some(2000),
                output_tokens: Some(400),
                figure_kind: "computed".into(),
                cost_micro_eur: Some(11_000 + (day as i64) * 100),
                cached_tokens: None,
                reported_cost_micro: None,
                reported_currency: None,
                price_table_version: Some("2026-12-01".into()),
                created_at: now + Duration::seconds(1),
            })
            .await
            .unwrap();
    }

    let forecast = RoutineCostForecaster::forecast_routine(
        scope.as_ref(),
        routine_id,
        "claude-sonnet",
        1,
        &PriceTable::default_v2026_12(),
    )
    .await
    .unwrap();
    assert_eq!(forecast.sample_count, 7);
    assert!((forecast.estimated_micro_eur - 11_300).abs() <= 1_000);
    assert_eq!(scope.receipts().list().await.unwrap().len(), 7);
}
