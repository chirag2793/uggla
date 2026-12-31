use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use reqwest::StatusCode;
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uggla_agent::{
    ApiState, AuthPrincipal, GovernanceHandles, StaticTokenVerifier, ToolExecutor, ToolOutput,
    WsHub, build_governed_api_router,
};
use uggla_core::{Edition, OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::budget::{BudgetService, OnCapAction, ReserveOutcome};
use uggla_llm::fallback::{FallbackEntry, FallbackPlan, stream_with_approved_fallback};
use uggla_llm::residency::ProviderCallContext;
use uggla_llm::{
    ChatMessage, CompletionRequest, Delta, FakeProvider, FakeResponse, FinishReason, LlmError,
    LlmProvider, PriceTable, ProviderKind, Role, TokenUsage, ToolCall, ToolDefinition,
};
use uggla_store::Store;
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

#[tokio::test]
async fn budget_on_cap_stop_ask_degrade_and_user_approved_fallback_chain() {
    let dir = tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("budget_fb.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x29u8; 32])),
            audit_kek: Some([0x77u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    let sub = SubjectId::new();
    let now = Utc::now();

    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(uggla_store::BotRecord {
            id: bot_id,
            org_id,
            name: "bud-bot".into(),
            owner_subject: sub,
            config: serde_json::json!({}),
            state: uggla_store::BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let sess_id = Uuid::new_v4();
    scope
        .sessions()
        .create(uggla_store::SessionRecord {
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
        .create(uggla_store::RunRecord {
            id: run_id,
            org_id,
            session_id: sess_id,
            bot_id,
            state: uggla_store::RunState::Running,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: now,
            finished_at: None,
        })
        .await
        .unwrap();

    // Test cap enforcement + on_cap = degrade
    let budget_id = Uuid::new_v4();
    scope
        .budgets()
        .upsert(uggla_store::BudgetRecord {
            id: budget_id,
            org_id,
            scope: "org".into(),
            scope_id: None,
            period: "monthly".into(),
            cap_micro_eur: 100,
            spent_micro_eur: 90,
            reserved_micro_eur: 0,
            on_cap: "degrade".into(),
        })
        .await
        .unwrap();

    let outcome = BudgetService::reserve(scope.as_ref(), budget_id, run_id, 50, sub, now)
        .await
        .unwrap();
    match outcome {
        ReserveOutcome::CapReached { action, .. } => assert_eq!(action, OnCapAction::Degrade),
        other => panic!("expected CapReached(Degrade), got {other:?}"),
    }

    // Approved fallback chain switches on RateLimited pre-call
    let meta = ProviderZdrMetadata {
        region: Region::parse("eu-central-1"),
        zdr_status: ZdrStatus::PlatformManagedZdr,
    };
    let primary: Arc<dyn LlmProvider> = {
        let p = FakeProvider::new(Some(meta.clone())).with_kind(ProviderKind::OpenAi);
        p.push_response(FakeResponse::FailBeforeStream(LlmError::RateLimited {
            retry_after_secs: Some(1),
        }))
        .await;
        Arc::new(p)
    };
    let secondary: Arc<dyn LlmProvider> = {
        let p = FakeProvider::new(Some(meta)).with_kind(ProviderKind::Anthropic);
        p.push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("fallback ok".into()),
                Delta::Usage(TokenUsage {
                    input_tokens: 5,
                    output_tokens: 2,
                    cached_tokens: None,
                }),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::ZERO,
        })
        .await;
        Arc::new(p)
    };

    let plan = FallbackPlan {
        user_approved: true,
        entries: vec![
            FallbackEntry {
                provider: ProviderKind::OpenAi,
                model: "gpt-4o".into(),
                provider_impl: primary,
            },
            FallbackEntry {
                provider: ProviderKind::Anthropic,
                model: "claude-haiku".into(),
                provider_impl: secondary,
            },
        ],
    };
    let req = CompletionRequest {
        model: "gpt-4o".into(),
        system: None,
        messages: vec![ChatMessage {
            role: Role::User,
            content: "hello".into(),
            tool_call_id: None,
            tool_calls: vec![],
            images: Vec::new(),
        }],
        tools: vec![],
        max_tokens: Some(64),
        temperature: Some(0.0),
        enable_vision: false,
    };
    let res = stream_with_approved_fallback(
        &plan,
        &ProviderCallContext {
            org_residency: OrgResidency::Eu,
            waiver: None,
            now,
        },
        req.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(res.selected_provider, ProviderKind::Anthropic);
    assert_eq!(res.selected_model, "claude-haiku");
    assert_eq!(res.failover_count, 1);

    // Unapproved fallback chain fails closed
    let unapproved = FallbackPlan {
        user_approved: false,
        entries: plan.entries,
    };
    assert!(
        stream_with_approved_fallback(
            &unapproved,
            &ProviderCallContext {
                org_residency: OrgResidency::Eu,
                waiver: None,
                now,
            },
            req,
            CancellationToken::new(),
        )
        .await
        .is_err()
    );
}

struct NoopTools;
#[async_trait::async_trait]
impl ToolExecutor for NoopTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }
    fn is_idempotent(&self, _name: &str) -> bool {
        false
    }
    async fn execute(
        &self,
        _c: &ToolCall,
        _k: &str,
    ) -> Result<ToolOutput, uggla_agent::AgentError> {
        unreachable!()
    }
}

#[tokio::test]
async fn rest_budgets_and_usage_limits_api_exposes_labelled_figures() {
    let dir = tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("usage_limits.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x39u8; 32])),
            audit_kek: Some([0x77u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    let sub = SubjectId::new();

    let mut verifier = StaticTokenVerifier::new();
    verifier.insert(
        "tok-bud",
        AuthPrincipal {
            org_id,
            subject_id: sub,
            residency: OrgResidency::Eu,
        },
    );
    let app = build_governed_api_router(
        ApiState {
            store: store.clone(),
            edition: Edition::Local,
            provider: Arc::new(FakeProvider::new(None)),
            tools: Arc::new(NoopTools),
            default_provider_kind: ProviderKind::Fake,
            price_table: PriceTable::embedded_v1(),
            auth: Arc::new(verifier),
            allowed_origins: vec!["http://127.0.0.1".into()],
            ws_hub: Arc::new(WsHub::default()),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        },
        Arc::new(GovernanceHandles::new(true)),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = uggla_llm::adapters::tls13_http_client().unwrap();
    let base = format!("http://{addr}");

    let create_resp = client
        .post(format!("{base}/v1/budgets"))
        .bearer_auth("tok-bud")
        .json(&serde_json::json!({
            "scope": "org",
            "period": "monthly",
            "cap_micro_eur": 500000,
            "on_cap": "ask"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::CREATED);

    let fb_resp = client
        .put(format!("{base}/v1/usage/limits/fallback"))
        .bearer_auth("tok-bud")
        .json(&serde_json::json!({
            "user_approved": true,
            "chain": [
                {"provider": "anthropic", "model": "claude-sonnet-4"},
                {"provider": "openai", "model": "gpt-4o-mini"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(fb_resp.status(), StatusCode::OK);

    let limits: serde_json::Value = client
        .get(format!("{base}/v1/usage/limits"))
        .bearer_auth("tok-bud")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(limits["budgets"][0]["cap_micro_eur"], 500000);
    assert_eq!(limits["budgets"][0]["cap_figure_kind"], "computed");
    assert_eq!(limits["fallback_chain"]["user_approved"], true);
    assert_eq!(
        limits["fallback_chain"]["chain"].as_array().unwrap().len(),
        2
    );
}

/// The usage summary counts every record. It used to add up whatever a capped list returned, so an
/// org with more records than the cap saw a total that was silently short.
#[tokio::test]
async fn usage_limits_totals_cover_every_record_past_the_list_cap() {
    const RECORDS: i64 = 1_250;
    const COST_EACH: i64 = 7;

    let dir = tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("usage_totals.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x3au8; 32])),
            audit_kek: Some([0x77u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    let now = Utc::now();
    for n in 0..RECORDS {
        scope
            .usage()
            .record(uggla_store::UsageRecord {
                id: Uuid::new_v4(),
                org_id,
                run_id: None,
                provider: "openai".into(),
                model: "gpt-4o".into(),
                input_tokens: Some(10),
                output_tokens: Some(5),
                figure_kind: "computed".into(),
                cost_micro_eur: Some(COST_EACH),
                cached_tokens: None,
                reported_cost_micro: None,
                reported_currency: None,
                price_table_version: Some("2026-12-06.v1".into()),
                created_at: now + chrono::Duration::milliseconds(n),
            })
            .await
            .unwrap();
    }

    let mut verifier = StaticTokenVerifier::new();
    verifier.insert(
        "tok-totals",
        AuthPrincipal {
            org_id,
            subject_id: SubjectId::new(),
            residency: OrgResidency::Eu,
        },
    );
    let app = build_governed_api_router(
        ApiState {
            store: store.clone(),
            edition: Edition::Local,
            provider: Arc::new(FakeProvider::new(None)),
            tools: Arc::new(NoopTools),
            default_provider_kind: ProviderKind::Fake,
            price_table: PriceTable::embedded_v1(),
            auth: Arc::new(verifier),
            allowed_origins: vec!["http://127.0.0.1".into()],
            ws_hub: Arc::new(WsHub::default()),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        },
        Arc::new(GovernanceHandles::new(true)),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = uggla_llm::adapters::tls13_http_client().unwrap();
    let limits: serde_json::Value = client
        .get(format!("http://{addr}/v1/usage/limits"))
        .bearer_auth("tok-totals")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(limits["usage_summary"]["total_records"], RECORDS);
    assert_eq!(
        limits["usage_summary"]["total_cost_micro_eur"],
        RECORDS * COST_EACH
    );
}
