//! A server for one bot, "Ada", with a model that says what the test tells it to.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uggla_agent::error::AgentError;
use uggla_agent::sandbox::SandboxManager;
use uggla_agent::{
    ApiState, AuthPrincipal, GovernanceHandles, StaticTokenVerifier, ToolExecutor, ToolOutput,
    WsHub, build_governed_api_router,
};
use uggla_core::{Edition, OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::{
    Delta, FakeProvider, FakeResponse, FinishReason, PriceTable, ProviderKind, TokenUsage, ToolCall,
};
use uggla_store::{BotRecord, BotState, OrgScope, RunState, Store as _};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::support::OwnDisk;

/// Tools that do nothing. `read_page` returns untrusted content.
struct NoTools;

#[async_trait]
impl ToolExecutor for NoTools {
    fn definitions(&self) -> Vec<uggla_llm::ToolDefinition> {
        Vec::new()
    }
    fn is_idempotent(&self, _: &str) -> bool {
        true
    }
    async fn execute(&self, call: &ToolCall, _: &str) -> Result<ToolOutput, AgentError> {
        Ok(ToolOutput {
            raw_json: json!({}),
            summary: "done".into(),
            idempotent: true,
            tainted: call.name == "read_page",
        })
    }
}

pub struct App {
    pub base: String,
    pub client: reqwest::Client,
    pub model: Arc<FakeProvider>,
    pub scope: Box<dyn OrgScope>,
    pub computers: Option<Arc<SandboxManager>>,
    pub bot: Uuid,
    pub subject: SubjectId,
    pub session: Uuid,
    _dir: tempfile::TempDir,
}

impl App {
    pub async fn start(with_computer: bool) -> Self {
        Self::start_with(with_computer.then(OwnDisk::default)).await
    }

    /// With this computer for the bot, whose folders are made here.
    pub async fn start_with(computer: Option<OwnDisk>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        let store = Arc::new(
            SqliteStore::open(SqliteStoreConfig {
                db_path: dir.path().join("t.db"),
                key_source: SqliteKeySource::RawKey(Zeroizing::new([0x31u8; 32])),
                audit_kek: Some([0x71u8; 32]),
                max_connections: 4,
            })
            .await
            .unwrap(),
        );
        store.migrate().await.unwrap();
        let scope = store.local_scope().await.unwrap();
        let (subject, bot, now) = (SubjectId::new(), Uuid::new_v4(), Utc::now());
        scope
            .bots()
            .upsert(BotRecord {
                id: bot,
                org_id: scope.org_id(),
                name: "Ada".into(),
                owner_subject: subject,
                config: json!({"model": "fake-eu"}),
                state: BotState::Active,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        let computers = computer.map(|computer| {
            let driver = OwnDisk {
                root: at("disks"),
                sockets: at("s"),
                ..computer
            };
            SandboxManager::new_with_driver(driver, at("w"), at("ch"), 4, 900)
        });
        let mut verifier = StaticTokenVerifier::new();
        verifier.insert(
            "tok",
            AuthPrincipal {
                org_id: scope.org_id(),
                subject_id: subject,
                residency: OrgResidency::Eu,
            },
        );
        let model = Arc::new(FakeProvider::new(Some(ProviderZdrMetadata {
            region: Region::parse("eu-central-1"),
            zdr_status: ZdrStatus::PlatformManagedZdr,
        })));
        let mut gov = GovernanceHandles::new(true);
        if let Some(manager) = &computers {
            gov = gov.with_sandboxes(Arc::clone(manager));
        }
        let app = build_governed_api_router(
            ApiState {
                store: store.clone(),
                edition: Edition::Local,
                provider: model.clone(),
                tools: Arc::new(NoTools),
                default_provider_kind: ProviderKind::OpenAiCompat,
                price_table: PriceTable::embedded_v1(),
                auth: Arc::new(verifier),
                allowed_origins: vec!["http://127.0.0.1".into()],
                ws_hub: Arc::new(WsHub::default()),
                run_cancels: Arc::new(Mutex::new(HashMap::new())),
            },
            Arc::new(gov),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut this = Self {
            base,
            client: uggla_llm::adapters::tls13_http_client().unwrap(),
            model,
            scope,
            computers,
            bot,
            subject,
            session: Uuid::nil(),
            _dir: dir,
        };
        let made = this
            .post(&format!("/v1/bots/{bot}/sessions"), json!({}))
            .await
            .1;
        this.session = made["id"].as_str().unwrap().parse().unwrap();
        this
    }

    pub async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let res = self
            .client
            .post(format!("{}{path}", self.base))
            .bearer_auth("tok")
            .json(&body)
            .send()
            .await
            .unwrap();
        (
            res.status().as_u16(),
            res.json().await.unwrap_or(Value::Null),
        )
    }

    pub async fn get(&self, path: &str) -> Value {
        let res = self
            .client
            .get(format!("{}{path}", self.base))
            .bearer_auth("tok")
            .send()
            .await
            .unwrap();
        res.json().await.unwrap()
    }

    /// Whether the bot's computer has a file with this name.
    pub fn wrote(&self, name: &str) -> bool {
        let mut dirs = vec![self._dir.path().join("disks")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.file_name() == name {
                    return true;
                }
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    dirs.push(entry.path());
                }
            }
        }
        false
    }

    /// The person chooses how freely the bot works.
    pub async fn fly(&self, level: &str) {
        let res = self
            .client
            .put(format!("{}/v1/bots/{}/flight", self.base, self.bot))
            .bearer_auth("tok")
            .json(&json!({ "level": level }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
    }

    pub async fn model_calls(&self, tool: &str, args: Value) {
        self.model
            .push_response(FakeResponse::Stream {
                deltas: vec![
                    Delta::ToolCallStart {
                        index: 0,
                        id: "c".into(),
                        name: tool.into(),
                    },
                    Delta::ToolCallArgsDelta {
                        index: 0,
                        json_fragment: args.to_string(),
                    },
                    Delta::Usage(usage()),
                    Delta::Done(FinishReason::ToolUse),
                ],
                per_delta_delay: Duration::ZERO,
            })
            .await;
    }

    pub async fn model_says(&self, text: &str) {
        self.model
            .push_response(FakeResponse::Stream {
                deltas: vec![
                    Delta::Text(text.into()),
                    Delta::Usage(usage()),
                    Delta::Done(FinishReason::Stop),
                ],
                per_delta_delay: Duration::ZERO,
            })
            .await;
    }

    /// Sends a message and waits until the run needs a person or is over.
    pub async fn say(&self, text: &str) -> (Uuid, RunState) {
        let (_, sent) = self
            .post(
                &format!("/v1/sessions/{}/messages", self.session),
                json!({ "content": text, "model": "fake-eu" }),
            )
            .await;
        let run: Uuid = sent["run_id"].as_str().unwrap().parse().unwrap();
        (run, self.settled(run, None).await)
    }

    /// Waits for a run to stop for a person (on another approval than `not`) or to end.
    pub async fn settled(&self, run: Uuid, not: Option<&str>) -> RunState {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let now = self.scope.runs().get(run).await.unwrap().unwrap();
            let done = match now.state {
                RunState::SuspendedApproval => {
                    let waiting = self.scope.approvals().list_pending().await.unwrap();
                    waiting
                        .iter()
                        .any(|a| Some(a.id.to_string().as_str()) != not)
                }
                RunState::Queued | RunState::Running => false,
                _ => true,
            };
            if done {
                return now.state;
            }
            if Instant::now() >= deadline {
                let steps = self.get(&format!("/v1/runs/{run}/activity")).await;
                panic!("still {:?}: {steps}", now.state);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub async fn card(&self) -> Value {
        let mut all = self.get("/v1/approvals").await;
        assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
        all[0].take()
    }

    pub async fn decide(&self, card: &Value, scope: &str) -> (u16, Value) {
        let id = card["id"].as_str().unwrap();
        self.post(
            &format!("/v1/approvals/{id}/decide"),
            json!({ "approve": true, "scope": scope, "request_hash_hex": card["request_hash_hex"],
                    "tool_glob": "*" }),
        )
        .await
    }
}

pub fn usage() -> TokenUsage {
    TokenUsage {
        input_tokens: 5,
        output_tokens: 5,
        cached_tokens: None,
    }
}
