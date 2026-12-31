use chrono::Utc;
use tempfile::tempdir;
use uggla_core::{OrgId, OrgResidency, SubjectId};
use uggla_forecast::{
    BudgetCheckOutcome, ForecastUncertainty, PriceTable, RoutineCostForecaster,
    check_budget_for_forecast,
};
use uggla_store::{
    BotRecord, BotState, BudgetRecord, RoutineAutonomy, RoutineCatchup, RoutineFireRecord,
    RoutineFireState, RoutineRecord, RunRecord, RunState, SessionRecord, Store, UsageRecord, audit,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

#[tokio::test]
async fn cost_forecast_accuracy_uncertainty_labels_and_budget_enforcement() {
    let dir = tempdir().unwrap();
    let store = SqliteStore::open(SqliteStoreConfig {
        db_path: dir.path().join("forecast.db"),
        key_source: SqliteKeySource::RawKey(Zeroizing::new([0x19u8; 32])),
        audit_kek: Some([0x29u8; 32]),
        max_connections: 2,
    })
    .await
    .unwrap();
    store.migrate().await.unwrap();
    let org_id = OrgId::new();
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();
    let scope = store.scope(org_id).await.unwrap();
    let now = audit::normalize_timestamp(Utc::now());
    let sub = SubjectId::new();
    let bot_id = Uuid::new_v4();

    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "f-bot".into(),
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
            title: Some("f".into()),
            created_at: now,
        })
        .await
        .unwrap();

    let budget_id = Uuid::new_v4();
    scope
        .budgets()
        .upsert(BudgetRecord {
            id: budget_id,
            org_id,
            scope: "routine".into(),
            scope_id: Some(bot_id),
            period: "daily".into(),
            cap_micro_eur: 100_000,
            spent_micro_eur: 0,
            reserved_micro_eur: 0,
            on_cap: "stop".into(),
        })
        .await
        .unwrap();

    let routine_id = Uuid::new_v4();
    scope
        .routines()
        .upsert(RoutineRecord {
            id: routine_id,
            org_id,
            bot_id,
            name: "stable-daily".into(),
            trigger: serde_json::json!({"kind": "cron", "expr": "0 8 * * *"}),
            tz: "UTC".into(),
            prompt: "Digest".into(),
            skill_ids: vec![],
            autonomy: RoutineAutonomy::Supervised,
            catchup: RoutineCatchup::RunOnce,
            catchup_max: 1,
            max_concurrent: 1,
            retry: serde_json::json!({"max": 2, "backoff_s": [30]}),
            budget_id: Some(budget_id),
            enabled: true,
            version: 1,
            created_at: now,
        })
        .await
        .unwrap();

    let table = PriceTable::default_v2026_12();
    // Brand new routine falls back to model+step estimate with High uncertainty
    let cold = RoutineCostForecaster::forecast_routine(
        scope.as_ref(),
        routine_id,
        "claude-sonnet",
        3,
        &table,
    )
    .await
    .unwrap();
    assert_eq!(cold.uncertainty, ForecastUncertainty::High);
    assert_eq!(cold.sample_count, 0);
    assert_eq!(cold.price_table_version, table.version);

    // Seed 5 stable historical runs (~20,000 micro-EUR each)
    let recorded_costs = [19_000i64, 20_500, 19_800, 21_200, 20_000];
    for (i, cost) in recorded_costs.iter().enumerate() {
        let run_id = Uuid::new_v4();
        let due = now - chrono::Duration::days((5 - i) as i64);
        scope
            .runs()
            .create(RunRecord {
                id: run_id,
                org_id,
                session_id: sess_id,
                bot_id,
                state: RunState::Completed,
                claimed_by: None,
                claim_expires_at: None,
                tainted: false,
                created_at: due,
                finished_at: Some(due),
            })
            .await
            .unwrap();
        scope
            .routines()
            .record_fire(RoutineFireRecord {
                routine_id,
                org_id,
                due_at: due,
                run_id: Some(run_id),
                state: RoutineFireState::Started,
                attempt: 0,
                claimed_by: None,
                claim_expires_at: None,
                next_attempt_at: None,
            })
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
                input_tokens: Some(4_000),
                output_tokens: Some(800),
                cached_tokens: None,
                figure_kind: "computed".into(),
                cost_micro_eur: Some(*cost),
                reported_cost_micro: None,
                reported_currency: None,
                price_table_version: Some(table.version.clone()),
                created_at: due,
            })
            .await
            .unwrap();
    }

    let warm = RoutineCostForecaster::forecast_routine(
        scope.as_ref(),
        routine_id,
        "claude-sonnet",
        3,
        &table,
    )
    .await
    .unwrap();
    assert_eq!(warm.uncertainty, ForecastUncertainty::Low);
    assert_eq!(warm.sample_count, 5);
    assert!(warm.p90_micro_eur >= warm.estimated_micro_eur);

    // SC-005: Within +-30% of next actual run (~20,100)
    let actual_next = 20_100i64;
    let rel_err = ((warm.estimated_micro_eur - actual_next).abs() as f64) / (actual_next as f64);
    assert!(rel_err <= 0.30, "relative error {rel_err} > 30%");

    // 003 budget enforcement still applies when forecasted spend exceeds remaining cap
    assert_eq!(
        check_budget_for_forecast(scope.as_ref(), budget_id, warm.p90_micro_eur)
            .await
            .unwrap(),
        BudgetCheckOutcome::WithinBudget
    );
    assert!(matches!(
        check_budget_for_forecast(scope.as_ref(), budget_id, 150_000)
            .await
            .unwrap(),
        BudgetCheckOutcome::ExceedsCap { .. }
    ));
}
