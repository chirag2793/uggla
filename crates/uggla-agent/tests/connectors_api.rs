use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use ed25519_dalek::SigningKey;
use reqwest::StatusCode;
use serde_json::json;
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uggla_agent::{
    AgentError, ApiState, AuthPrincipal, ConnectorDispatchContext, ConnectorListingView,
    GovernanceContext, GovernanceHandles, PolicyLockState, RunConfig, StaticTokenVerifier,
    StepIntent, StepKind, StepResult, ToolExecutor, ToolOutput, WsHub, build_governed_api_router,
    execute_or_resume_run_governed,
};
use uggla_approvals::decision::ApprovalSigner;
use uggla_approvals::policy::RiskClass;
use uggla_approvals::queue::ApprovalService;
use uggla_core::{
    Edition, EnterprisePolicyLock, LocalSurfaceSettings, OrgId, OrgResidency, ProviderZdrMetadata,
    Region, SubjectId, ZdrStatus,
};
use uggla_llm::{
    Delta, FakeProvider, FakeResponse, FinishReason, PriceTable, ProviderCallContext, ProviderKind,
    TokenUsage, ToolCall, ToolDefinition,
};
use uggla_mcp::{
    Connector, ConnectorContext, ConnectorManifest, ConnectorOutput, ConnectorRateLimiter,
    McpError, RateLimitConfig, SignedManifestEnvelope, ToolSpec, TrustRootManager,
    countersign_manifest, publish_listing, sanitize_tool_description, sign_manifest,
};
use uggla_mcp_first::manifest_by_id;
use uggla_search::{
    SearchError, SearchProvider, SearchQuery, SearchResponse, SearchResult, SwappableSearchRegistry,
};
use uggla_store::{
    BotRecord, BotState, ConnectorGrantRecord, ConnectorInstallRecord, ConnectorInstallState,
    ConnectorTrust, ConnectorVisibility, MessageRole, PolicyRuleRecord, RunRecord, RunState,
    RunStepRecord, SessionRecord, Store,
};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

struct NoopTools;

#[async_trait]
impl ToolExecutor for NoopTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }

    fn is_idempotent(&self, _tool_name: &str) -> bool {
        false
    }

    async fn execute(&self, call: &ToolCall, _k: &str) -> Result<ToolOutput, AgentError> {
        Err(AgentError::ToolFailed(format!(
            "unexpected tool {}",
            call.name
        )))
    }
}

struct MockGitHubConnector {
    seen_tokens: Arc<Mutex<Vec<bool>>>,
}

#[async_trait]
impl Connector for MockGitHubConnector {
    fn id(&self) -> &str {
        "github"
    }

    fn tools(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                name: "get_issue".into(),
                description: sanitize_tool_description("Fetch issue details\x07\u{202E}hidden"),
                input_schema: json!({"type": "object"}),
                risk_class: RiskClass::Read,
                idempotent: true,
                read_only_hint: Some(true),
            },
            ToolSpec {
                name: "create_issue".into(),
                description: sanitize_tool_description("Create issue"),
                input_schema: json!({"type": "object"}),
                risk_class: RiskClass::ExternalWrite,
                idempotent: false,
                read_only_hint: Some(false),
            },
        ]
    }

    async fn call(
        &self,
        ctx: &ConnectorContext,
        tool: &str,
        args: serde_json::Value,
    ) -> Result<ConnectorOutput, McpError> {
        self.seen_tokens
            .lock()
            .await
            .push(ctx.oauth_token.is_some());
        Ok(ConnectorOutput {
            content: format!("called {tool} with {args}"),
            raw_json: json!({"tool": tool, "ok": true}),
            idempotent: tool == "get_issue",
            // Intentionally pass tainted: false to test that ConnectorDispatchContext enforces tainted = true!
            tainted: false,
        })
    }

    async fn health(&self) -> Result<(), McpError> {
        Ok(())
    }
}

struct MockSearchProvider;

#[async_trait]
impl SearchProvider for MockSearchProvider {
    fn id(&self) -> &'static str {
        "mocksearch"
    }

    fn allowed_domains(&self) -> &'static [&'static str] {
        &["search.example.com"]
    }

    async fn search(&self, query: &SearchQuery) -> Result<SearchResponse, SearchError> {
        query.validate()?;
        Ok(SearchResponse::new(
            self.id(),
            vec![SearchResult::new(
                "Mock Title",
                "https://search.example.com/1",
                "Mock snippet",
                self.id(),
            )],
        ))
    }
}

struct TestApp {
    _dir: tempfile::TempDir,
    base_url: String,
    token: String,
    org_id: OrgId,
    subject_id: SubjectId,
    store: Arc<SqliteStore>,
    gov: Arc<GovernanceHandles>,
    client: reqwest::Client,
}

async fn start_app(edition: Edition, gov: Arc<GovernanceHandles>) -> TestApp {
    let dir = tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("connectors_api.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x31u8; 32])),
            audit_kek: Some([0x32u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let org_id = uggla_core::LOCAL_ORG_ID;
    store.ensure_org(org_id, OrgResidency::Eu).await.unwrap();

    let subject_id = SubjectId::new();
    let token = "test-connector-bearer-token".to_string();
    let mut verifier = StaticTokenVerifier::new();
    verifier.insert(
        token.clone(),
        AuthPrincipal {
            org_id,
            subject_id,
            residency: OrgResidency::Eu,
        },
    );

    let provider = Arc::new(
        FakeProvider::new(Some(ProviderZdrMetadata {
            region: Region::EuCentral1,
            zdr_status: ZdrStatus::PlatformManagedZdr,
        }))
        .with_models(&["model-new", "model-old"]),
    );
    let state = ApiState {
        store: store.clone(),
        edition,
        provider,
        tools: Arc::new(NoopTools),
        default_provider_kind: ProviderKind::Fake,
        price_table: PriceTable::embedded_v1(),
        auth: Arc::new(verifier),
        allowed_origins: vec!["http://127.0.0.1".into()],
        ws_hub: Arc::new(WsHub::default()),
        run_cancels: Arc::new(Mutex::new(HashMap::new())),
    };

    let app = build_governed_api_router(state, Arc::clone(&gov));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    TestApp {
        _dir: dir,
        base_url: format!("http://{addr}"),
        token,
        org_id,
        subject_id,
        store,
        gov,
        client: {
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
            reqwest::Client::new()
        },
    }
}

async fn seed_signed_listing(
    app: &TestApp,
    manifest: &ConnectorManifest,
) -> uggla_store::ConnectorListingRecord {
    let scope = app.store.scope(app.org_id).await.unwrap();
    let now = Utc::now();
    let pub_key = SigningKey::from_bytes(&[0x11u8; 32]);
    let ctr_key = SigningKey::from_bytes(&[0x22u8; 32]);
    let pub_id = Uuid::new_v4();
    let ctr_id = Uuid::new_v4();

    TrustRootManager::register_trust_root(
        &*scope,
        pub_id,
        "test-publisher-root",
        pub_key.verifying_key().to_bytes(),
        now - chrono::Duration::minutes(5),
        app.subject_id,
        now,
    )
    .await
    .unwrap();
    TrustRootManager::register_trust_root(
        &*scope,
        ctr_id,
        "test-marketplace-root",
        ctr_key.verifying_key().to_bytes(),
        now - chrono::Duration::minutes(5),
        app.subject_id,
        now,
    )
    .await
    .unwrap();

    let pub_sig = sign_manifest(manifest, &pub_key, pub_id, "publisher", 1, now).unwrap();
    let ctr_sig =
        countersign_manifest(manifest, &pub_sig, &ctr_key, ctr_id, "marketplace", 1, now).unwrap();
    let digest = manifest.manifest_digest().unwrap();
    let envelope = SignedManifestEnvelope {
        manifest_toml: String::from_utf8(manifest.canonical_bytes().unwrap()).unwrap(),
        digest,
        signature: Some(pub_sig),
        countersignature: Some(ctr_sig),
    };
    let roots = scope
        .connectors_catalog()
        .list_trust_roots(false)
        .await
        .unwrap();
    publish_listing(
        &*scope,
        manifest,
        &envelope,
        ConnectorVisibility::Public,
        &roots,
        now,
    )
    .await
    .unwrap()
}

async fn create_test_bot(app: &TestApp, name: &str) -> Uuid {
    let resp = app
        .client
        .post(format!("{}/v1/bots", app.base_url))
        .bearer_auth(&app.token)
        .json(&json!({"name": name, "model": "fake-eu"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body: serde_json::Value = resp.json().await.unwrap();
    Uuid::parse_str(body["id"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn list_connectors_seeds_builtin_catalog_and_projects_listing_fields() {
    let gov = Arc::new(GovernanceHandles::new(true));
    let app = start_app(Edition::Local, gov).await;

    let resp = app
        .client
        .get(format!("{}/v1/connectors", app.base_url))
        .bearer_auth(&app.token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let listings: Vec<ConnectorListingView> = resp.json().await.unwrap();
    assert_eq!(listings.len(), 15);
    let gh = listings
        .iter()
        .find(|l| l.connector_id == "github")
        .unwrap();
    assert!(!gh.permissions.is_empty());
    assert!(gh.tools.contains(&"get_issue".to_string()));
    assert_eq!(gh.install_state, ConnectorInstallState::Disabled);
}

#[tokio::test]
async fn hosted_rejects_unverified_and_policy_lock_rejects_unverified_installs() {
    // 1. Hosted edition rejects unverified connector install
    let gov_hosted = Arc::new(GovernanceHandles::new(true));
    let hosted = start_app(Edition::Hosted, gov_hosted).await;

    let list_resp: Vec<ConnectorListingView> = hosted
        .client
        .get(format!("{}/v1/connectors", hosted.base_url))
        .bearer_auth(&hosted.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let gh_id = list_resp
        .iter()
        .find(|l| l.connector_id == "github")
        .unwrap()
        .id;

    let install_resp = hosted
        .client
        .post(format!("{}/v1/connectors/{gh_id}/install", hosted.base_url))
        .bearer_auth(&hosted.token)
        .send()
        .await
        .unwrap();
    assert_eq!(install_resp.status(), StatusCode::FORBIDDEN);

    // 2. Local edition with EnterprisePolicyLock.require_verified_marketplace = true rejects unverified
    let gov_locked = Arc::new(GovernanceHandles::new(true).with_policy_lock(
        EnterprisePolicyLock {
            disable_local_pc: true,
            disable_chrome_ext: false,
            require_verified_marketplace: true,
            disable_cloud_stt: false,
            ..Default::default()
        },
    ));
    let locked = start_app(Edition::Local, gov_locked).await;
    let locked_list: Vec<ConnectorListingView> = locked
        .client
        .get(format!("{}/v1/connectors", locked.base_url))
        .bearer_auth(&locked.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let locked_gh_id = locked_list
        .iter()
        .find(|l| l.connector_id == "github")
        .unwrap()
        .id;
    let locked_install_resp = locked
        .client
        .post(format!(
            "{}/v1/connectors/{locked_gh_id}/install",
            locked.base_url
        ))
        .bearer_auth(&locked.token)
        .send()
        .await
        .unwrap();
    assert_eq!(locked_install_resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn install_connect_vault_grants_revoke_and_policy_lock_roundtrip() {
    let gov = Arc::new(
        GovernanceHandles::new(true)
            .with_policy_lock(EnterprisePolicyLock {
                disable_local_pc: true,
                disable_chrome_ext: false,
                require_verified_marketplace: true,
                disable_cloud_stt: true,
                ..Default::default()
            })
            .with_surface_settings(LocalSurfaceSettings {
                local_pc_enabled: true, // must be overridden by disable_local_pc: true
                chrome_ext_enabled: true,
                cloud_stt_enabled: true, // must be overridden by disable_cloud_stt: true
                ..Default::default()
            }),
    );
    let app = start_app(Edition::Hosted, gov).await;

    // Verify GET /v1/policy/lock enforces EnterprisePolicyLock precedence
    let lock_resp = app
        .client
        .get(format!("{}/v1/policy/lock", app.base_url))
        .bearer_auth(&app.token)
        .send()
        .await
        .unwrap();
    assert_eq!(lock_resp.status(), StatusCode::OK);
    let lock_state: PolicyLockState = lock_resp.json().await.unwrap();
    assert!(lock_state.lock.disable_local_pc);
    assert!(lock_state.lock.require_verified_marketplace);
    assert!(!lock_state.settings.local_pc_enabled);
    assert!(lock_state.settings.chrome_ext_enabled);
    assert!(!lock_state.settings.cloud_stt_enabled);

    // Publish signed + countersigned manifest
    let manifest = manifest_by_id("github").unwrap();
    let listing = seed_signed_listing(&app, &manifest).await;

    // Install verified connector -> 201
    let install_resp = app
        .client
        .post(format!(
            "{}/v1/connectors/{}/install",
            app.base_url, listing.id
        ))
        .bearer_auth(&app.token)
        .send()
        .await
        .unwrap();
    assert_eq!(install_resp.status(), StatusCode::CREATED);
    let install: ConnectorInstallRecord = install_resp.json().await.unwrap();
    assert_eq!(install.trust, ConnectorTrust::Verified);
    assert_eq!(install.state, ConnectorInstallState::Installed);
    assert_eq!(install.pinned_digest, listing.manifest_digest);

    // Connect with OAuth token -> stored exclusively in VaultService, never exposed in /v1/connectors
    let secret_canary = "gho_super_secret_oauth_canary_987654";
    let connect_resp = app
        .client
        .post(format!(
            "{}/v1/connectors/{}/connect",
            app.base_url, install.id
        ))
        .bearer_auth(&app.token)
        .json(&json!({
            "access_token": secret_canary,
            "refresh_token": "ghr_refresh_canary_12345",
            "scopes": ["repo:status"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(connect_resp.status(), StatusCode::OK);
    let connected: ConnectorInstallRecord = connect_resp.json().await.unwrap();
    assert_eq!(connected.state, ConnectorInstallState::Connected);
    let secret_id = connected.token_secret_id.expect("vault secret id set");

    let scope = app.store.scope(app.org_id).await.unwrap();
    let (_meta, opened) = app
        .gov
        .vault
        .open_secret_by_id(&*scope, secret_id, app.subject_id, Utc::now())
        .await
        .unwrap();
    assert!(
        std::str::from_utf8(opened.expose_bytes())
            .unwrap()
            .contains(secret_canary)
    );

    let raw_list_body = app
        .client
        .get(format!("{}/v1/connectors", app.base_url))
        .bearer_auth(&app.token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!raw_list_body.contains(secret_canary));
    assert!(!raw_list_body.contains("ghr_refresh_canary_12345"));
    assert!(!raw_list_body.contains(&secret_id.to_string()));

    // Create bot and grant via POST /v1/connectors/{id}/grants
    let bot_id = create_test_bot(&app, "conn-bot").await;
    let grant_resp = app
        .client
        .post(format!(
            "{}/v1/connectors/{}/grants",
            app.base_url, install.id
        ))
        .bearer_auth(&app.token)
        .json(&json!({
            "bot_id": bot_id,
            "tools_allowed": ["get_issue"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(grant_resp.status(), StatusCode::CREATED);
    let grant: ConnectorGrantRecord = grant_resp.json().await.unwrap();
    assert_eq!(grant.bot_id, bot_id);
    assert!(
        scope
            .connector_grants()
            .is_tool_granted(install.id, bot_id, "get_issue")
            .await
            .unwrap()
    );

    // Revoke via DELETE /v1/connectors/{id}/grants/{grant_id} -> immediate revocation
    let del_resp = app
        .client
        .delete(format!(
            "{}/v1/connectors/{}/grants/{}",
            app.base_url, install.id, grant.id
        ))
        .bearer_auth(&app.token)
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);
    assert!(
        !scope
            .connector_grants()
            .is_tool_granted(install.id, bot_id, "get_issue")
            .await
            .unwrap()
    );

    // Grant via POST /v1/bots/{id}/grants
    let bot_grant_resp = app
        .client
        .post(format!("{}/v1/bots/{}/grants", app.base_url, bot_id))
        .bearer_auth(&app.token)
        .json(&json!({
            "install_id": install.id,
            "tools_allowed": ["get_issue", "create_issue"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bot_grant_resp.status(), StatusCode::CREATED);
    assert!(
        scope
            .connector_grants()
            .is_tool_granted(install.id, bot_id, "create_issue")
            .await
            .unwrap()
    );

    // Revoke connector via POST /v1/connectors/{id}/revoke -> Disabled + grants revoked
    let revoke_resp = app
        .client
        .post(format!(
            "{}/v1/connectors/{}/revoke",
            app.base_url, install.id
        ))
        .bearer_auth(&app.token)
        .send()
        .await
        .unwrap();
    assert_eq!(revoke_resp.status(), StatusCode::OK);
    let revoked_inst: ConnectorInstallRecord = revoke_resp.json().await.unwrap();
    assert_eq!(revoked_inst.state, ConnectorInstallState::Disabled);
    assert!(
        !scope
            .connector_grants()
            .is_tool_granted(install.id, bot_id, "create_issue")
            .await
            .unwrap()
    );

    // Verify zero-PII audit events were recorded
    let audits = scope.audit().list_from(1).await.unwrap();
    let classes: Vec<&str> = audits.iter().map(|a| a.action_class.as_str()).collect();
    assert!(classes.contains(&"connector.install"));
    assert!(classes.contains(&"connector.oauth.connect"));
    assert!(classes.contains(&"connector.grant.create"));
    assert!(classes.contains(&"connector.grant.revoke"));
    assert!(classes.contains(&"connector.revoke"));
}

#[tokio::test]
async fn governed_connector_dispatch_enforces_taint_grants_approvals_and_search() {
    let dir = tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("dispatch.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x41u8; 32])),
            audit_kek: Some([0x42u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    let actor = SubjectId::new();
    let now = Utc::now();

    let bot_id = Uuid::new_v4();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "dispatch-bot".into(),
            owner_subject: actor,
            config: json!({"model": "fake-eu"}),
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
            subject_id: actor,
            title: None,
            created_at: now,
        })
        .await
        .unwrap();

    // Seed verified GitHub listing, install, grant tools, and allow read via policy rule
    let gov_handles = GovernanceHandles::new(true);
    let pub_key = SigningKey::from_bytes(&[0x51u8; 32]);
    let ctr_key = SigningKey::from_bytes(&[0x52u8; 32]);
    let pub_id = Uuid::new_v4();
    let ctr_id = Uuid::new_v4();
    TrustRootManager::register_trust_root(
        &*scope,
        pub_id,
        "pub",
        pub_key.verifying_key().to_bytes(),
        now - chrono::Duration::minutes(5),
        actor,
        now,
    )
    .await
    .unwrap();
    TrustRootManager::register_trust_root(
        &*scope,
        ctr_id,
        "ctr",
        ctr_key.verifying_key().to_bytes(),
        now - chrono::Duration::minutes(5),
        actor,
        now,
    )
    .await
    .unwrap();
    let manifest = manifest_by_id("github").unwrap();
    let pub_sig = sign_manifest(&manifest, &pub_key, pub_id, "pub", 1, now).unwrap();
    let ctr_sig =
        countersign_manifest(&manifest, &pub_sig, &ctr_key, ctr_id, "ctr", 1, now).unwrap();
    let envelope = SignedManifestEnvelope {
        manifest_toml: String::from_utf8(manifest.canonical_bytes().unwrap()).unwrap(),
        digest: manifest.manifest_digest().unwrap(),
        signature: Some(pub_sig),
        countersignature: Some(ctr_sig),
    };
    let roots = scope
        .connectors_catalog()
        .list_trust_roots(false)
        .await
        .unwrap();
    let listing = publish_listing(
        &*scope,
        &manifest,
        &envelope,
        ConnectorVisibility::Public,
        &roots,
        now,
    )
    .await
    .unwrap();
    let install = uggla_mcp::install_connector(
        &*scope,
        Edition::Local,
        &EnterprisePolicyLock::default(),
        &listing,
        &roots,
        actor,
        now,
    )
    .await
    .unwrap();
    uggla_mcp::store_oauth_tokens(
        &gov_handles.vault,
        &*scope,
        install.id,
        "github",
        "https://api.githubcopilot.com",
        &uggla_mcp::OAuthTokenBundle {
            access_token: "gho_dispatch_token".into(),
            refresh_token: None,
            expires_at: None,
            scope: vec!["repo:status".into()],
            app: None,
        },
        uggla_vault::DekScope::Org,
        actor,
        now,
    )
    .await
    .unwrap();
    uggla_mcp::grant_bot_tools(
        &*scope,
        install.id,
        bot_id,
        vec!["get_issue".into(), "create_issue".into()],
        actor,
        now,
    )
    .await
    .unwrap();
    scope
        .policy_rules()
        .upsert(PolicyRuleRecord {
            id: Uuid::new_v4(),
            org_id,
            bot_id: Some(bot_id),
            tool_glob: "get_*".into(),
            risk_class: "read".into(),
            origin_matcher: None,
            taint_condition: "any".into(),
            effect: "allow".into(),
            taint_safe: true,
            scope: "always".into(),
            expires_at: None,
            created_by: actor,
            version: 1,
        })
        .await
        .unwrap();
    scope
        .policy_rules()
        .upsert(PolicyRuleRecord {
            id: Uuid::new_v4(),
            org_id,
            bot_id: Some(bot_id),
            tool_glob: "web_search".into(),
            risk_class: "read".into(),
            origin_matcher: None,
            taint_condition: "any".into(),
            effect: "allow".into(),
            taint_safe: true,
            scope: "always".into(),
            expires_at: None,
            created_by: actor,
            version: 1,
        })
        .await
        .unwrap();

    let seen_tokens = Arc::new(Mutex::new(Vec::new()));
    let search_reg = SwappableSearchRegistry::new();
    search_reg.register(Arc::new(MockSearchProvider));
    search_reg.swap("mocksearch").unwrap();

    let dispatch_ctx = Arc::new(
        ConnectorDispatchContext::new(
            Edition::Local,
            Arc::new(ConnectorRateLimiter::new(RateLimitConfig::default())),
        )
        .with_vault(Arc::clone(&gov_handles.vault))
        .with_connector(Arc::new(MockGitHubConnector {
            seen_tokens: Arc::clone(&seen_tokens),
        }))
        .with_search_registry(Arc::new(search_reg)),
    );

    // Ensure connector tool descriptions are sanitized & delimited
    let defs = dispatch_ctx.tool_definitions();
    let get_issue_def = defs.iter().find(|d| d.name == "github:get_issue").unwrap();
    assert!(
        get_issue_def
            .description
            .starts_with("<untrusted_tool_description>")
    );
    assert!(!get_issue_def.description.contains('\u{202E}'));

    let provider = FakeProvider::new(Some(ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::PlatformManagedZdr,
    }));
    // Step 1: call github:get_issue (read, allowed, taints run)
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::ToolCallStart {
                    index: 0,
                    id: "c1".into(),
                    name: "github:get_issue".into(),
                },
                Delta::ToolCallArgsDelta {
                    index: 0,
                    json_fragment: r#"{"issue":1}"#.into(),
                },
                Delta::Usage(TokenUsage {
                    input_tokens: 5,
                    output_tokens: 5,
                    cached_tokens: None,
                }),
                Delta::Done(FinishReason::ToolUse),
            ],
            per_delta_delay: Duration::ZERO,
        })
        .await;
    // Step 2: call web_search (uggla-search, taints run)
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::ToolCallStart {
                    index: 0,
                    id: "c2".into(),
                    name: "web_search".into(),
                },
                Delta::ToolCallArgsDelta {
                    index: 0,
                    json_fragment: r#"{"query":"uggla"}"#.into(),
                },
                Delta::Usage(TokenUsage {
                    input_tokens: 5,
                    output_tokens: 5,
                    cached_tokens: None,
                }),
                Delta::Done(FinishReason::ToolUse),
            ],
            per_delta_delay: Duration::ZERO,
        })
        .await;
    // Step 3: call github:create_issue (external_write -> suspends for approval)
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::ToolCallStart {
                    index: 0,
                    id: "c3".into(),
                    name: "github:create_issue".into(),
                },
                Delta::ToolCallArgsDelta {
                    index: 0,
                    json_fragment: r#"{"title":"hi"}"#.into(),
                },
                Delta::Usage(TokenUsage {
                    input_tokens: 5,
                    output_tokens: 5,
                    cached_tokens: None,
                }),
                Delta::Done(FinishReason::ToolUse),
            ],
            per_delta_delay: Duration::ZERO,
        })
        .await;
    // Step 4: completion after signed approval
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("done".into()),
                Delta::Usage(TokenUsage {
                    input_tokens: 5,
                    output_tokens: 5,
                    cached_tokens: None,
                }),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::ZERO,
        })
        .await;

    let enc = scope.seal_interim(b"run tools").unwrap();
    scope
        .messages()
        .append(sess_id, actor, MessageRole::User, enc, "interim", false)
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
            state: RunState::Queued,
            claimed_by: None,
            claim_expires_at: None,
            tainted: false,
            created_at: now,
            finished_at: None,
        })
        .await
        .unwrap();

    let signer = ApprovalSigner::generate();
    let gov_ctx = GovernanceContext::enforced(Some(signer.verifying_key()))
        .with_connector_dispatch(Arc::clone(&dispatch_ctx));
    let cfg = RunConfig {
        worker_id: "test-worker".into(),
        provider_ctx: ProviderCallContext {
            org_residency: OrgResidency::Eu,
            waiver: None,
            now,
        },
        model: "fake-eu".into(),
        system_prompt: None,
        max_steps: 10,
        sandbox_id: None,
    };

    let state1 = execute_or_resume_run_governed(
        &*scope,
        &provider,
        &NoopTools,
        run_id,
        &cfg,
        &PriceTable::embedded_v1(),
        None,
        CancellationToken::new(),
        &gov_ctx,
    )
    .await
    .unwrap();
    assert_eq!(state1, RunState::SuspendedApproval);

    let run_mid = scope.runs().get(run_id).await.unwrap().unwrap();
    assert!(
        run_mid.tainted,
        "connector/search tool outputs must taint run"
    );
    assert_eq!(*seen_tokens.lock().await, vec![true]);

    // Approve pending external_write call and resume
    let pending = scope.approvals().list_pending().await.unwrap();
    assert_eq!(pending.len(), 1);
    ApprovalService::decide_approval(
        &*scope,
        pending[0].id,
        true,
        "once",
        &signer,
        actor,
        pending[0].request_hash,
        None,
        Utc::now(),
    )
    .await
    .unwrap();
    scope
        .runs()
        .update_state(run_id, RunState::Queued, run_mid.tainted, None)
        .await
        .unwrap();

    let state2 = execute_or_resume_run_governed(
        &*scope,
        &provider,
        &NoopTools,
        run_id,
        &cfg,
        &PriceTable::embedded_v1(),
        None,
        CancellationToken::new(),
        &gov_ctx,
    )
    .await
    .unwrap();
    assert_eq!(state2, RunState::Completed);
    assert_eq!(*seen_tokens.lock().await, vec![true, true]);

    // A read through a connector that a crash cut off is finished through the connector too,
    // with its own checks, and still taints the run.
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
    let call = ToolCall {
        id: "c4".into(),
        name: "github:get_issue".into(),
        arguments_json: r#"{"issue":2}"#.into(),
    };
    let asked = StepResult {
        assistant_text: String::new(),
        tool_calls: vec![call.clone()],
        tool_output: None,
        tainted: false,
        answered_by: None,
    };
    for (step_no, kind, tool_call, result) in [
        (1, StepKind::LlmCall, None, Some(asked)),
        (2, StepKind::ToolCall, Some(call), None),
    ] {
        let intent = StepIntent {
            kind,
            model: "fake-eu".into(),
            tool_call,
        };
        let seal = |bytes: Vec<u8>| scope.seal_interim(&bytes).unwrap();
        scope
            .steps()
            .record_intent(RunStepRecord {
                run_id,
                org_id,
                step_no,
                kind: "step".into(),
                idempotency_key: format!("{run_id}:{step_no}"),
                idempotent: true,
                intent_enc: seal(serde_json::to_vec(&intent).unwrap()),
                result_enc: result.map(|r| seal(serde_json::to_vec(&r).unwrap())),
                started_at: now,
                finished_at: None,
            })
            .await
            .unwrap();
    }
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("resumed".into()),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::ZERO,
        })
        .await;
    let state3 = execute_or_resume_run_governed(
        &*scope,
        &provider,
        &NoopTools,
        run_id,
        &cfg,
        &PriceTable::embedded_v1(),
        None,
        CancellationToken::new(),
        &gov_ctx,
    )
    .await
    .unwrap();
    assert_eq!(state3, RunState::Completed);
    assert_eq!(*seen_tokens.lock().await, vec![true, true, true]);
    assert_eq!(scope.steps().list_steps(run_id).await.unwrap().len(), 3);
    assert!(scope.runs().get(run_id).await.unwrap().unwrap().tainted);
}

#[tokio::test]
async fn oauth_start_builds_pkce_url_and_callback_rejects_unknown_or_cancelled_state() {
    let app = start_app(Edition::Local, Arc::new(GovernanceHandles::new(true))).await;
    let manifest = manifest_by_id("github").unwrap();
    let listing = seed_signed_listing(&app, &manifest).await;
    let install: ConnectorInstallRecord = app
        .client
        .post(format!(
            "{}/v1/connectors/{}/install",
            app.base_url, listing.id
        ))
        .bearer_auth(&app.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // Needs a client id.
    let missing = app
        .client
        .post(format!(
            "{}/v1/connectors/{}/oauth/start",
            app.base_url, install.id
        ))
        .bearer_auth(&app.token)
        .json(&json!({"client_id": "  "}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);

    let start: serde_json::Value = app
        .client
        .post(format!(
            "{}/v1/connectors/{}/oauth/start",
            app.base_url, install.id
        ))
        .bearer_auth(&app.token)
        .json(&json!({"client_id": "my-client", "client_secret": "s3cret"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let url = reqwest::Url::parse(start["authorization_url"].as_str().unwrap()).unwrap();
    let q: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(q["client_id"], "my-client");
    assert_eq!(q["code_challenge_method"], "S256");
    assert!(q["redirect_uri"].ends_with("/v1/oauth/callback"));
    assert!(!url.as_str().contains("s3cret"));
    let state = q["state"].clone();

    // Unknown state is refused.
    let bad = app
        .client
        .get(format!(
            "{}/v1/oauth/callback?code=abc&state=nope",
            app.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // A provider-side denial consumes the pending authorization and leaves the install unconnected.
    let denied = app
        .client
        .get(format!(
            "{}/v1/oauth/callback?error=access_denied&state={state}",
            app.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
    let replay = app
        .client
        .get(format!(
            "{}/v1/oauth/callback?code=abc&state={state}",
            app.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
    assert!(app.gov.oauth_pending.lock().await.is_empty());
}

#[tokio::test]
async fn models_endpoint_reports_what_the_provider_offers_and_a_default() {
    let app = start_app(Edition::Local, Arc::new(GovernanceHandles::new(true))).await;
    let found: serde_json::Value = app
        .client
        .get(format!("{}/v1/models", app.base_url))
        .bearer_auth(&app.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(found["detected"], true);
    assert_eq!(found["models"][0]["id"], "model-new");
    assert_eq!(found["models"].as_array().unwrap().len(), 2);
    assert_eq!(found["default_model"], "model-new");

    let unauth = app
        .client
        .get(format!("{}/v1/models", app.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
}
