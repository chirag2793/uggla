//! Spec 011 US3 end to end: the person switches on folder access, shares a folder with a bot,
//! and the bot reads and changes files there only with approval.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use reqwest::StatusCode;
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uggla_agent::{
    AgentError, ApiState, AuthPrincipal, GovernanceHandles, StaticTokenVerifier, ToolExecutor,
    ToolOutput, WsHub, build_governed_api_router,
};
use uggla_core::{Edition, OrgResidency, ProviderZdrMetadata, Region, SubjectId, ZdrStatus};
use uggla_llm::{
    Delta, FakeProvider, FakeResponse, FinishReason, PriceTable, ProviderKind, TokenUsage,
    ToolCall, ToolDefinition,
};
use uggla_store::{BotRecord, BotState, RunState, Store};
use uggla_store_sqlite::{SqliteKeySource, SqliteStore, SqliteStoreConfig};
use uuid::Uuid;
use zeroize::Zeroizing;

/// Every wait ends as soon as its condition holds; a CI runner can be ten times slower than usual.
const WAIT: Duration = Duration::from_secs(60);

/// The bot's workspace on disk for the tests that copy files in and out. Set per test; the
/// tests that never copy leave it unset.
static WORKSPACE: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// Where the bots' workspaces are in these tests: a private folder, as the server would set.
fn workspaces_root() -> &'static std::path::Path {
    static ROOT: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| tempfile::tempdir().unwrap()).path()
}

/// A tool set with only the bot's own `read_file` and `write_file`, backed by a folder.
struct NoTools;

#[async_trait]
impl ToolExecutor for NoTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }
    fn is_idempotent(&self, _tool_name: &str) -> bool {
        false
    }
    async fn execute(&self, call: &ToolCall, _key: &str) -> Result<ToolOutput, AgentError> {
        let workspace = WORKSPACE.lock().unwrap().clone();
        let args: serde_json::Value = serde_json::from_str(&call.arguments_json).unwrap();
        let file = workspace
            .zip(args["path"].as_str())
            .map(|(root, rel)| root.join(rel));
        let reply = |summary: String| ToolOutput {
            summary,
            raw_json: serde_json::json!({}),
            idempotent: false,
            tainted: false,
        };
        match (call.name.as_str(), file) {
            ("write_file", Some(file)) => {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, args["content"].as_str().unwrap()).unwrap();
                Ok(reply("wrote it".into()))
            }
            ("read_file", Some(file)) => Ok(reply(std::fs::read_to_string(file).unwrap())),
            _ => Err(AgentError::PolicyDenied(format!(
                "unexpected tool {}",
                call.name
            ))),
        }
    }
}

fn tool_call(id: &str, name: &str, args: &str) -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![
            Delta::ToolCallStart {
                index: 0,
                id: id.into(),
                name: name.into(),
            },
            Delta::ToolCallArgsDelta {
                index: 0,
                json_fragment: args.into(),
            },
            Delta::Usage(TokenUsage {
                input_tokens: 10,
                output_tokens: 5,
                cached_tokens: None,
            }),
            Delta::Done(FinishReason::ToolUse),
        ],
        per_delta_delay: Duration::ZERO,
    }
}

fn text(reply: &str) -> FakeResponse {
    FakeResponse::Stream {
        deltas: vec![
            Delta::Text(reply.into()),
            Delta::Usage(TokenUsage {
                input_tokens: 8,
                output_tokens: 4,
                cached_tokens: None,
            }),
            Delta::Done(FinishReason::Stop),
        ],
        per_delta_delay: Duration::ZERO,
    }
}

struct Server {
    base: String,
    client: reqwest::Client,
}

impl Server {
    async fn post(&self, path: &str, body: serde_json::Value) -> reqwest::Response {
        self.client
            .post(format!("{}{path}", self.base))
            .bearer_auth("tok-011")
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    async fn get(&self, path: &str) -> serde_json::Value {
        self.client
            .get(format!("{}{path}", self.base))
            .bearer_auth("tok-011")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }
}

async fn serve(
    store: Arc<SqliteStore>,
    provider: Arc<FakeProvider>,
    principal: AuthPrincipal,
) -> Server {
    let mut verifier = StaticTokenVerifier::new();
    verifier.insert("tok-011", principal);
    let app = build_governed_api_router(
        ApiState {
            store,
            edition: Edition::Local,
            provider,
            tools: Arc::new(NoTools),
            default_provider_kind: ProviderKind::OpenAiCompat,
            price_table: PriceTable::embedded_v1(),
            auth: Arc::new(verifier),
            allowed_origins: vec!["http://127.0.0.1".into()],
            ws_hub: Arc::new(WsHub::default()),
            run_cancels: Arc::new(Mutex::new(HashMap::new())),
        },
        {
            let gov = GovernanceHandles::new(true);
            gov.local_files
                .set_workspaces_root(workspaces_root().to_path_buf());
            Arc::new(gov)
        },
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Server {
        base: format!("http://{addr}"),
        client: uggla_llm::adapters::tls13_http_client().unwrap(),
    }
}

async fn wait_for(store: &SqliteStore, run_id: Uuid, want: RunState) {
    let scope = store.local_scope().await.unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        let run = scope.runs().get(run_id).await.unwrap().unwrap();
        if run.state == want {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "waiting for {want:?}; state={:?}",
            run.state
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn pending_approval(server: &Server) -> (String, String, String) {
    let pending = server.get("/v1/approvals").await;
    let list = pending.as_array().unwrap();
    assert_eq!(list.len(), 1, "{pending}");
    (
        list[0]["id"].as_str().unwrap().to_string(),
        list[0]["request_hash_hex"].as_str().unwrap().to_string(),
        list[0]["risk_class"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
    )
}

#[tokio::test]
async fn a_shared_folder_is_read_and_changed_only_with_approval() {
    let dir = tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("local_files.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x31u8; 32])),
            audit_kek: Some([0x71u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    let subject = SubjectId::new();
    let bot_id = Uuid::new_v4();
    let now = Utc::now();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "files-bot".into(),
            owner_subject: subject,
            config: serde_json::json!({"model": "fake-eu"}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("notes.txt"), "hello from the person").unwrap();

    let provider = Arc::new(FakeProvider::new(Some(ProviderZdrMetadata {
        region: Region::parse("eu-central-1"),
        zdr_status: ZdrStatus::PlatformManagedZdr,
    })));
    let principal = AuthPrincipal {
        org_id,
        subject_id: subject,
        residency: OrgResidency::Eu,
    };
    let server = serve(Arc::clone(&store), Arc::clone(&provider), principal.clone()).await;
    let roots = format!("/v1/bots/{bot_id}/local-pc/roots");

    // Off by default: no folder can be shared.
    let refused = server
        .post(
            &roots,
            serde_json::json!({"root_path": project, "mode": "read_write"}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    let on = server
        .post(
            "/v1/surfaces/enable",
            serde_json::json!({"surface": "local_pc", "enabled": true}),
        )
        .await;
    assert_eq!(on.status(), StatusCode::OK);

    // The whole disk is never shared.
    let broad = server
        .post(
            &roots,
            serde_json::json!({"root_path": "/", "mode": "read"}),
        )
        .await;
    assert_eq!(broad.status(), StatusCode::BAD_REQUEST);

    let granted = server
        .post(
            &roots,
            serde_json::json!({"root_path": project, "mode": "read_write"}),
        )
        .await;
    assert_eq!(granted.status(), StatusCode::CREATED);
    let grant: serde_json::Value = granted.json().await.unwrap();
    let again = server
        .post(
            &roots,
            serde_json::json!({"root_path": project, "mode": "read"}),
        )
        .await;
    assert_eq!(again.status(), StatusCode::CONFLICT, "shared twice");

    // The bot reads the file, then replaces it, then answers.
    provider
        .push_response(tool_call(
            "c1",
            "local_files_read",
            r#"{"path":"notes.txt"}"#,
        ))
        .await;
    provider
        .push_response(tool_call(
            "c2",
            "local_files_write",
            r#"{"path":"notes.txt","content":"changed by the bot"}"#,
        ))
        .await;
    provider.push_response(text("done")).await;

    let session: serde_json::Value = server
        .post(
            &format!("/v1/bots/{bot_id}/sessions"),
            serde_json::json!({"title": "files"}),
        )
        .await
        .json()
        .await
        .unwrap();
    let session_id = session["id"].as_str().unwrap();
    let sent: serde_json::Value = server
        .post(
            &format!("/v1/sessions/{session_id}/messages"),
            serde_json::json!({"content": "tidy my notes", "model": "fake-eu"}),
        )
        .await
        .json()
        .await
        .unwrap();
    let run_id = Uuid::parse_str(sent["run_id"].as_str().unwrap()).unwrap();

    // Even a read asks first.
    wait_for(&store, run_id, RunState::SuspendedApproval).await;
    let (approval, hash, risk) = pending_approval(&server).await;
    assert_eq!(risk, "read");
    let ok = server
        .post(
            &format!("/v1/approvals/{approval}/decide"),
            serde_json::json!({"approve": true, "scope": "once", "request_hash_hex": hash}),
        )
        .await;
    assert_eq!(ok.status(), StatusCode::OK);

    // Replacing a file that exists cannot be allowed for good, only once.
    wait_for(&store, run_id, RunState::SuspendedApproval).await;
    let (approval, hash, risk) = pending_approval(&server).await;
    assert_eq!(risk, "irreversible");
    assert_eq!(
        std::fs::read_to_string(project.join("notes.txt")).unwrap(),
        "hello from the person",
        "nothing written before approval"
    );
    // Before deciding, the person can read what the change would do to the file.
    let preview = server
        .get(&format!("/v1/approvals/{approval}/preview"))
        .await;
    let shown = preview["preview"].as_str().unwrap_or_default();
    assert!(shown.contains("-hello from the person"), "{preview}");
    assert!(shown.contains("+changed by the bot"), "{preview}");
    for scope in ["always", "run"] {
        let wide = server
            .post(
                &format!("/v1/approvals/{approval}/decide"),
                serde_json::json!({"approve": true, "scope": scope, "request_hash_hex": hash}),
            )
            .await;
        assert_eq!(wide.status(), StatusCode::BAD_REQUEST, "scope {scope}");
    }
    let once = server
        .post(
            &format!("/v1/approvals/{approval}/decide"),
            serde_json::json!({"approve": true, "scope": "once", "request_hash_hex": hash}),
        )
        .await;
    assert_eq!(once.status(), StatusCode::OK);
    wait_for(&store, run_id, RunState::Completed).await;
    assert_eq!(
        std::fs::read_to_string(project.join("notes.txt")).unwrap(),
        "changed by the bot"
    );

    // The read went to the bot: its stored steps carry the file's text.
    let runs = server
        .get(&format!("/v1/sessions/{session_id}/runs"))
        .await
        .to_string();
    assert!(runs.contains("hello from the person"), "{runs}");

    // The change can be undone from the id the write reported: the file is put back, once.
    let undo_id = runs
        .split("undo_id: ")
        .nth(1)
        .and_then(|rest| rest.get(..36))
        .unwrap_or_default()
        .to_string();
    assert!(Uuid::parse_str(&undo_id).is_ok(), "no undo id in {runs}");
    let undo = format!("/v1/bots/{bot_id}/undo/{undo_id}");
    let restored = server.post(&undo, serde_json::json!({})).await;
    assert_eq!(restored.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        std::fs::read_to_string(project.join("notes.txt")).unwrap(),
        "hello from the person"
    );
    let twice = server.post(&undo, serde_json::json!({})).await;
    assert_eq!(twice.status(), StatusCode::NOT_FOUND, "an undo works once");

    // The switch survives a restart: a fresh server on the same data still reports it on.
    let restarted = serve(Arc::clone(&store), provider, principal).await;
    let policy = restarted.get("/v1/policy/lock").await;
    assert_eq!(policy["settings"]["local_pc_enabled"], true, "{policy}");

    // Revoking: the folder is no longer listed as shared.
    let grant_id = grant["id"].as_str().unwrap();
    let revoked = restarted
        .client
        .delete(format!("{}{roots}/{grant_id}", restarted.base))
        .bearer_auth("tok-011")
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
    let listed = restarted.get(&roots).await;
    assert!(listed[0]["revoked_at"].is_string(), "{listed}");
}

#[tokio::test]
async fn files_move_between_a_shared_folder_and_the_bots_workspace_with_approval_preview_and_undo()
{
    let dir = tempdir().unwrap();
    let store = Arc::new(
        SqliteStore::open(SqliteStoreConfig {
            db_path: dir.path().join("sync.db"),
            key_source: SqliteKeySource::RawKey(Zeroizing::new([0x32u8; 32])),
            audit_kek: Some([0x72u8; 32]),
            max_connections: 4,
        })
        .await
        .unwrap(),
    );
    store.migrate().await.unwrap();
    let scope = store.local_scope().await.unwrap();
    let org_id = scope.org_id();
    let subject = SubjectId::new();
    let bot_id = Uuid::new_v4();
    let now = Utc::now();
    scope
        .bots()
        .upsert(BotRecord {
            id: bot_id,
            org_id,
            name: "sync-bot".into(),
            owner_subject: subject,
            config: serde_json::json!({"model": "fake-eu"}),
            state: BotState::Active,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let workspace = workspaces_root().join(bot_id.to_string());
    *WORKSPACE.lock().unwrap() = Some(workspace.clone());

    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("report.txt"), "draft v1\nsecond line").unwrap();

    let provider = Arc::new(FakeProvider::new(Some(ProviderZdrMetadata {
        region: Region::parse("eu-central-1"),
        zdr_status: ZdrStatus::PlatformManagedZdr,
    })));
    let principal = AuthPrincipal {
        org_id,
        subject_id: subject,
        residency: OrgResidency::Eu,
    };
    let server = serve(Arc::clone(&store), Arc::clone(&provider), principal).await;
    server
        .post(
            "/v1/surfaces/enable",
            serde_json::json!({"surface": "local_pc", "enabled": true}),
        )
        .await;
    let granted = server
        .post(
            &format!("/v1/bots/{bot_id}/local-pc/roots"),
            serde_json::json!({"root_path": project, "mode": "read_write"}),
        )
        .await;
    assert_eq!(granted.status(), StatusCode::CREATED);

    // Copy in, edit the copy in the workspace, copy it back, then answer.
    for response in [
        tool_call(
            "c1",
            "local_files_import",
            r#"{"path":"report.txt","workspace_path":"work/report.txt"}"#,
        ),
        tool_call(
            "c2",
            "write_file",
            r#"{"path":"work/report.txt","content":"draft v2\nsecond line"}"#,
        ),
        tool_call(
            "c3",
            "local_files_export",
            r#"{"path":"report.txt","workspace_path":"work/report.txt"}"#,
        ),
        text("done"),
    ] {
        provider.push_response(response).await;
    }
    let session: serde_json::Value = server
        .post(
            &format!("/v1/bots/{bot_id}/sessions"),
            serde_json::json!({"title": "sync"}),
        )
        .await
        .json()
        .await
        .unwrap();
    let session_id = session["id"].as_str().unwrap();
    let sent: serde_json::Value = server
        .post(
            &format!("/v1/sessions/{session_id}/messages"),
            serde_json::json!({"content": "polish the report", "model": "fake-eu"}),
        )
        .await
        .json()
        .await
        .unwrap();
    let run_id = Uuid::parse_str(sent["run_id"].as_str().unwrap()).unwrap();

    // Importing reads the person's file, so it asks; the person's copy is untouched.
    wait_for(&store, run_id, RunState::SuspendedApproval).await;
    let (approval, hash, risk) = pending_approval(&server).await;
    assert_eq!(risk, "read");
    assert!(
        !workspace.join("work/report.txt").exists(),
        "nothing copied before approval"
    );
    let ok = server
        .post(
            &format!("/v1/approvals/{approval}/decide"),
            serde_json::json!({"approve": true, "scope": "once", "request_hash_hex": hash}),
        )
        .await;
    assert_eq!(ok.status(), StatusCode::OK);

    // Exporting over a file that exists is held to one approval at a time, and shows its diff.
    wait_for(&store, run_id, RunState::SuspendedApproval).await;
    let (approval, hash, risk) = pending_approval(&server).await;
    assert_eq!(risk, "irreversible");
    assert_eq!(
        std::fs::read_to_string(workspace.join("work/report.txt")).unwrap(),
        "draft v2\nsecond line",
        "the copy was edited in the workspace"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("report.txt")).unwrap(),
        "draft v1\nsecond line",
        "the original is untouched until the export is approved"
    );
    let preview = server
        .get(&format!("/v1/approvals/{approval}/preview"))
        .await;
    let shown = preview["preview"].as_str().unwrap_or_default();
    assert!(
        shown.contains("-draft v1") && shown.contains("+draft v2"),
        "{preview}"
    );
    let wide = server
        .post(
            &format!("/v1/approvals/{approval}/decide"),
            serde_json::json!({"approve": true, "scope": "always", "request_hash_hex": hash}),
        )
        .await;
    assert_eq!(wide.status(), StatusCode::BAD_REQUEST);
    let once = server
        .post(
            &format!("/v1/approvals/{approval}/decide"),
            serde_json::json!({"approve": true, "scope": "once", "request_hash_hex": hash}),
        )
        .await;
    assert_eq!(once.status(), StatusCode::OK);
    wait_for(&store, run_id, RunState::Completed).await;
    assert_eq!(
        std::fs::read_to_string(project.join("report.txt")).unwrap(),
        "draft v2\nsecond line"
    );

    // The export can be undone like any other change to the person's files.
    let runs = server
        .get(&format!("/v1/sessions/{session_id}/runs"))
        .await
        .to_string();
    let undo_id = runs
        .split("undo_id: ")
        .nth(1)
        .and_then(|rest| rest.get(..36))
        .unwrap_or_default()
        .to_string();
    let restored = server
        .post(
            &format!("/v1/bots/{bot_id}/undo/{undo_id}"),
            serde_json::json!({}),
        )
        .await;
    assert_eq!(restored.status(), StatusCode::NO_CONTENT, "{runs}");
    assert_eq!(
        std::fs::read_to_string(project.join("report.txt")).unwrap(),
        "draft v1\nsecond line"
    );
    std::fs::remove_dir_all(workspace).unwrap();
}
