//! Uggla's tools offered to a harness over MCP on HTTP, from the server Uggla already runs.
//!
//! A harness is given this endpoint and a token when a turn starts. Every request
//! carries that token; it is checked on each call by [`super::mcp_server::dispatch`], which also
//! holds a write until the person approves it. The tools run Uggla's own functions for the run's
//! bot, so memory behaves exactly as it does for Uggla's own loop. Design: `docs/harnesses.md`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Extension;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uggla_core::Edition;
use uuid::Uuid;

use super::mcp_server::{Dispatched, RunGrant, RunTokens, SessionToken, UgglaTools, dispatch};
use super::mcp_tools::{LiveGate, LiveTools};
use crate::api::{ApiState, AuthPrincipal, GovernanceHandles};
use crate::context::AgentEvent;

/// The largest JSON-RPC message this endpoint reads.
const MAX_MESSAGE_BYTES: usize = 256 * 1024;

/// The part of a JSON-RPC message this endpoint looks at; anything else in it is ignored.
#[derive(serde::Deserialize)]
struct RpcMessage {
    id: Option<RpcId>,
    method: Option<String>,
    params: Option<RpcParams>,
}

/// A JSON-RPC id is a number or a string; nothing else is accepted.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum RpcId {
    Num(i64),
    Text(String),
}

impl RpcId {
    fn to_value(&self) -> Value {
        match self {
            Self::Num(n) => json!(n),
            Self::Text(t) => json!(t),
        }
    }
}

/// The only parameters this endpoint reads. Tool arguments stay a JSON object, which the
/// tool checks against its own schema before it acts.
#[derive(serde::Deserialize, Default)]
struct RpcParams {
    #[serde(rename = "protocolVersion")]
    protocol_version: Option<String>,
    name: Option<String>,
    arguments: Option<serde_json::Map<String, Value>>,
}

/// A token outlives its turn by a margin only; the turn's end revokes it sooner.
fn token_ttl() -> Duration {
    super::chat::longest_turn() + Duration::from_secs(15 * 60)
}

/// What the endpoint needs to know about a run it serves.
pub(crate) struct RunLive {
    /// Who the run is for: what the tools do, they do as this person.
    pub principal: AuthPrincipal,
    pub tx: mpsc::UnboundedSender<AgentEvent>,
    pub cancel: CancellationToken,
    /// Shared with the turn's own approvals, so step numbers never repeat within a run.
    pub step: AtomicI32,
    /// The harness's name, for the approval cards.
    pub harness: String,
    /// Text to show the person in the middle of the turn.
    pub say: mpsc::UnboundedSender<String>,
}

impl RunLive {
    pub(crate) fn next_step(&self) -> i32 {
        self.step.fetch_add(1, Ordering::SeqCst) + 1
    }
}

/// The runs a harness is working on. Each function takes the [`RunTokens`] of the
/// [`super::HarnessManager`] the run belongs to.
#[derive(Default)]
pub struct McpHub {
    live: Mutex<HashMap<Uuid, Arc<RunLive>>>,
}

impl McpHub {
    fn add(&self, run_id: Uuid, live: RunLive) -> Arc<RunLive> {
        let live = Arc::new(live);
        if let Ok(mut map) = self.live.lock() {
            map.insert(run_id, Arc::clone(&live));
        }
        live
    }

    /// Start serving `grant`'s run on a session's token.
    pub(crate) fn begin_on(
        &self,
        session: &SessionToken,
        grant: RunGrant,
        live: RunLive,
    ) -> Arc<RunLive> {
        let live = self.add(grant.run_id, live);
        session.bind(grant);
        live
    }

    /// Start serving `grant`'s run. Returns its token and its shared state.
    pub(crate) fn begin(
        &self,
        tokens: &RunTokens,
        grant: RunGrant,
        live: RunLive,
    ) -> (String, Arc<RunLive>) {
        let live = self.add(grant.run_id, live);
        (tokens.mint(grant, token_ttl()), live)
    }

    /// The run is over: its token stops working at once.
    pub(crate) fn end(&self, tokens: &RunTokens, run_id: Uuid) {
        tokens.revoke_run(run_id);
        if let Ok(mut map) = self.live.lock() {
            map.remove(&run_id);
        }
    }

    pub(super) fn live(&self, run_id: Uuid) -> Option<Arc<RunLive>> {
        self.live.lock().ok()?.get(&run_id).cloned()
    }
}

impl GovernanceHandles {
    /// Start serving a run's tools the way a harness turn does, and return its token. Only for
    /// tests that call the endpoint directly.
    #[doc(hidden)]
    pub fn serve_run_for_test(
        &self,
        grant: RunGrant,
        principal: AuthPrincipal,
        tx: mpsc::UnboundedSender<AgentEvent>,
        cancel: CancellationToken,
    ) -> String {
        let live = RunLive {
            principal,
            tx,
            cancel,
            step: AtomicI32::new(0),
            harness: "The harness".into(),
            say: mpsc::unbounded_channel().0,
        };
        self.harness_runs
            .begin(self.harnesses.tokens(), grant, live)
            .0
    }

    /// Stop serving a run's tools; its token stops working. Only for tests.
    #[doc(hidden)]
    pub fn end_run_for_test(&self, run_id: Uuid) {
        self.harness_runs.end(self.harnesses.tokens(), run_id);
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
    let tokens = gov.harnesses.tokens();
    let Some(token) = bearer(&headers).map(str::to_string) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !tokens.known(&token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // Only a holder of a live run token gets this far, and its message is read into a fixed
    // shape after a size cap, never into an arbitrary value.
    if body.len() > MAX_MESSAGE_BYTES {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    // axum's own JSON reader: it also checks that the bytes are JSON before reading them.
    let Ok(axum::Json(msg)) = axum::Json::<RpcMessage>::from_bytes(&body) else {
        return rpc_err(&Value::Null, -32700, "not JSON");
    };
    // A notification has no id and gets no reply.
    let Some(id) = msg.id.as_ref().map(RpcId::to_value) else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = msg.params.unwrap_or_default();
    let tools = LiveTools {
        store: Arc::clone(&state.store),
        gov: Arc::clone(&gov),
    };
    match msg.method.as_deref() {
        Some("initialize") => {
            let version = params.protocol_version.as_deref().unwrap_or("2025-06-18");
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
            let name = params.name.as_deref().unwrap_or("");
            let args = Value::Object(params.arguments.unwrap_or_default());
            let gate = LiveGate {
                store: Arc::clone(&state.store),
                gov: Arc::clone(&gov),
            };
            match dispatch(tokens, &token, &tools, &gate, name, args).await {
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
