//! Uggla's tools offered to Antigravity over MCP on HTTP, from the server Uggla already runs.
//!
//! Antigravity is given this endpoint and a per-run token when a turn starts. Every request
//! carries that token; it is checked on each call by [`super::mcp_server::dispatch`], which also
//! holds a write until the person approves it. The tools run Uggla's own functions for the run's
//! bot, so memory behaves exactly as it does for Uggla's own loop. Design: `docs/harnesses.md`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Extension;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uggla_core::{Edition, OrgId, SubjectId};
use uggla_store::{RunState, Store};
use uuid::Uuid;

use super::chat::{request_decision, set_state};
use super::mcp_server::{
    ApprovalGate, Dispatched, RunGrant, RunTokens, ToolDef, UgglaTools, dispatch,
};
use crate::api::{ApiState, GovernanceHandles};
use crate::automation::run_context;
use crate::context::AgentEvent;

/// The name Antigravity shows for this server.
pub(crate) const SERVER_NAME: &str = "uggla";
pub(crate) const TOOL_RECALL: &str = "memory_recall";
pub(crate) const TOOL_REMEMBER: &str = "memory_remember";
/// A token outlives its turn by a margin only; the turn's end revokes it sooner.
const TOKEN_TTL: Duration = Duration::from_secs(45 * 60);
/// How much of a fact is shown in the approval.
const PREVIEW_CHARS: usize = 600;

/// What the endpoint needs to know about a run it serves.
pub(crate) struct RunLive {
    pub org_id: OrgId,
    pub subject_id: SubjectId,
    pub tx: mpsc::UnboundedSender<AgentEvent>,
    pub cancel: CancellationToken,
    /// Shared with the turn's own approvals, so step numbers never repeat within a run.
    pub step: AtomicI32,
}

impl RunLive {
    pub(crate) fn next_step(&self) -> i32 {
        self.step.fetch_add(1, Ordering::SeqCst) + 1
    }
}

/// The runs a harness is working on, and the tokens that stand for them.
#[derive(Default)]
pub struct McpHub {
    tokens: Arc<RunTokens>,
    live: Mutex<HashMap<Uuid, Arc<RunLive>>>,
}

impl McpHub {
    /// Start serving `grant`'s run. Returns its token and its shared state.
    pub(crate) fn begin(&self, grant: RunGrant, live: RunLive) -> (String, Arc<RunLive>) {
        let live = Arc::new(live);
        if let Ok(mut map) = self.live.lock() {
            map.insert(grant.run_id, Arc::clone(&live));
        }
        (self.tokens.mint(grant, TOKEN_TTL), live)
    }

    /// The run is over: its token stops working at once.
    pub(crate) fn end(&self, run_id: Uuid) {
        self.tokens.revoke_run(run_id);
        if let Ok(mut map) = self.live.lock() {
            map.remove(&run_id);
        }
    }

    fn live(&self, run_id: Uuid) -> Option<Arc<RunLive>> {
        self.live.lock().ok()?.get(&run_id).cloned()
    }
}

/// Where Antigravity reaches this server: this computer, on the port Uggla listens on.
pub(crate) fn endpoint_url(edition: Edition) -> String {
    let addr = crate::api::bind_addr(edition);
    let hostport = match addr.parse::<SocketAddr>() {
        Ok(a) if a.ip().is_unspecified() => format!("127.0.0.1:{}", a.port()),
        _ => addr,
    };
    format!("http://{hostport}/v1/harness/mcp")
}

/// The `mcpServers` value that points Antigravity at this endpoint with a run's token.
pub(crate) fn servers_json(url: &str, token: &str) -> Value {
    json!([{
        "type": "http",
        "name": SERVER_NAME,
        "url": url,
        "headers": [{ "name": "Authorization", "value": format!("Bearer {token}") }],
    }])
}

/// Whether Antigravity's own permission request is for one of these tools. Uggla's server
/// enforces the token and holds every write for approval itself, so the request needs no second
/// card. Only a tool this server really has counts.
pub(crate) fn is_own_tool(ask: &Value) -> bool {
    let field = |key: &str| {
        ["rawInput", "args"]
            .iter()
            .find_map(|p| ask.get(p)?.get(key)?.as_str())
    };
    // After a resume Antigravity suffixes the name (`uggla_ab12cd34`).
    let server = field("ServerName").unwrap_or_default();
    let ours = server == SERVER_NAME
        || server
            .strip_prefix("uggla_")
            .is_some_and(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric()));
    ours && matches!(field("ToolName"), Some(TOOL_RECALL | TOOL_REMEMBER))
}

struct LiveTools {
    store: Arc<dyn Store>,
    gov: Arc<GovernanceHandles>,
}

fn text_arg(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("`{key}` is needed"))
}

#[async_trait]
impl UgglaTools for LiveTools {
    fn defs(&self) -> Vec<ToolDef> {
        vec![
            ToolDef {
                name: TOOL_RECALL,
                description: "Look up what this bot remembers that bears on a question.",
                input_schema: json!({
                    "type": "object",
                    "properties": { "query": { "type": "string" } },
                    "required": ["query"],
                }),
                writes: false,
            },
            ToolDef {
                name: TOOL_REMEMBER,
                description: "Save one short fact worth remembering in later conversations. \
                              Never save passwords or other secrets. The person is asked first.",
                input_schema: json!({
                    "type": "object",
                    "properties": { "fact": { "type": "string" } },
                    "required": ["fact"],
                }),
                writes: true,
            },
        ]
    }

    async fn call(&self, grant: &RunGrant, name: &str, args: Value) -> Result<String, String> {
        let live = self
            .gov
            .harnesses
            .mcp()
            .live(grant.run_id)
            .ok_or("This run has ended.")?;
        match name {
            TOOL_RECALL => {
                let query = text_arg(&args, "query")?;
                run_context::recall_memories(
                    &self.store,
                    &self.gov,
                    live.org_id,
                    grant.bot_id,
                    &query,
                )
                .await
                .map_err(|e| e.to_string())
            }
            TOOL_REMEMBER => {
                let fact = text_arg(&args, "fact")?;
                run_context::save_memory(
                    &self.store,
                    &self.gov,
                    live.org_id,
                    grant.bot_id,
                    live.subject_id,
                    grant.run_id,
                    &fact,
                )
                .await
                .map(|(summary, _)| summary)
                .map_err(|e| e.to_string())
            }
            other => Err(format!("unknown tool `{other}`")),
        }
    }
}

/// Asks the person through the same approval cards a harness's own tools use.
struct LiveGate {
    store: Arc<dyn Store>,
    gov: Arc<GovernanceHandles>,
}

#[async_trait]
impl ApprovalGate for LiveGate {
    async fn approve(&self, grant: &RunGrant, tool: &str, args: &Value) -> bool {
        let Some(live) = self.gov.harnesses.mcp().live(grant.run_id) else {
            return false;
        };
        let Ok(scope) = self.store.scope(live.org_id).await else {
            return false;
        };
        let fact = args.get("fact").and_then(Value::as_str).unwrap_or_default();
        let mut shown: String = fact.chars().take(PREVIEW_CHARS).collect();
        if shown.len() < fact.len() {
            shown.push('…');
        }
        let summary = format!("Antigravity wants to use Uggla's **{tool}**:\n\n> {shown}");
        let (allowed, _) = request_decision(
            scope.as_ref(),
            &self.gov,
            grant.run_id,
            grant.bot_id,
            live.next_step(),
            &format!("uggla:{tool}"),
            &args.to_string(),
            "external_write",
            summary,
            &live.tx,
            &live.cancel,
        )
        .await;
        if !live.cancel.is_cancelled() {
            set_state(
                scope.as_ref(),
                grant.run_id,
                RunState::Running,
                None,
                &live.tx,
            )
            .await;
        }
        allowed
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
}

fn rpc_ok(id: &Value, result: Value) -> Response {
    json_response(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn rpc_err(id: &Value, code: i32, message: &str) -> Response {
    json_response(
        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    )
}

fn json_response(body: Value) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

/// `POST /v1/harness/mcp`: one JSON-RPC message in, one out. Not for the web app: it is open
/// only to a bearer token minted for a running harness turn.
pub(crate) async fn handle(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let hub = gov.harnesses.mcp();
    let Some(token) = bearer(&headers).map(str::to_string) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if hub.tokens.resolve(&token).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        return rpc_err(&Value::Null, -32700, "not JSON");
    };
    // A notification has no id and gets no reply.
    let Some(id) = msg.get("id").filter(|i| !i.is_null()).cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let tools = LiveTools {
        store: Arc::clone(&state.store),
        gov: Arc::clone(&gov),
    };
    match msg.get("method").and_then(Value::as_str) {
        Some("initialize") => {
            let version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2025-06-18");
            rpc_ok(
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "uggla", "version": env!("CARGO_PKG_VERSION") },
                }),
            )
        }
        Some("ping") => rpc_ok(&id, json!({})),
        Some("tools/list") => {
            let list: Vec<Value> = tools
                .defs()
                .into_iter()
                .map(|d| {
                    json!({
                        "name": d.name,
                        "description": d.description,
                        "inputSchema": d.input_schema,
                        "annotations": { "readOnlyHint": !d.writes },
                    })
                })
                .collect();
            rpc_ok(&id, json!({ "tools": list }))
        }
        Some("tools/call") => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            let gate = LiveGate {
                store: Arc::clone(&state.store),
                gov: Arc::clone(&gov),
            };
            match dispatch(&hub.tokens, &token, &tools, &gate, name, args).await {
                Dispatched::Text(text) => rpc_ok(
                    &id,
                    json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
                ),
                Dispatched::Refused(text) => rpc_ok(
                    &id,
                    json!({ "content": [{ "type": "text", "text": text }], "isError": true }),
                ),
                Dispatched::UnknownTool => rpc_err(&id, -32602, "unknown tool"),
            }
        }
        _ => rpc_err(&id, -32601, "method not found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(server: &str, tool: &str) -> Value {
        json!({ "kind": "execute", "rawInput": { "ServerName": server, "ToolName": tool } })
    }

    #[test]
    fn only_ugglas_own_tools_skip_the_second_card() {
        assert!(is_own_tool(&ask("uggla", TOOL_RECALL)));
        assert!(is_own_tool(&ask("uggla", TOOL_REMEMBER)));
        // After a resume Antigravity renames the server with a suffix.
        assert!(is_own_tool(&ask("uggla_cce98a74", TOOL_REMEMBER)));
        // Another server, another tool, or a lookalike name still asks.
        assert!(!is_own_tool(&ask("other", TOOL_RECALL)));
        assert!(!is_own_tool(&ask("uggla", "delete_everything")));
        assert!(!is_own_tool(&ask("uggla_", TOOL_RECALL)));
        assert!(!is_own_tool(&ask("uggla-evil", TOOL_RECALL)));
        assert!(!is_own_tool(&ask("uggla_x/../y", TOOL_RECALL)));
        assert!(!is_own_tool(
            &json!({ "kind": "execute", "title": "run ls" })
        ));
    }

    #[test]
    fn the_endpoint_is_on_this_computer_at_the_servers_port() {
        // Not set in tests: the default for the local edition.
        if std::env::var("UGGLA_BIND_ADDR").is_err() {
            assert_eq!(
                endpoint_url(Edition::Local),
                "http://127.0.0.1:8081/v1/harness/mcp"
            );
        }
    }

    #[test]
    fn the_token_goes_in_an_authorization_header() {
        let servers = servers_json("http://127.0.0.1:1/v1/harness/mcp", "abc");
        assert_eq!(servers[0]["type"], "http");
        assert_eq!(servers[0]["name"], "uggla");
        assert_eq!(servers[0]["headers"][0]["name"], "Authorization");
        assert_eq!(servers[0]["headers"][0]["value"], "Bearer abc");
    }
}
