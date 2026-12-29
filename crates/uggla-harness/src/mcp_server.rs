//! Uggla's own tools, offered to a harness (agy) over MCP. Design: `docs/harnesses.md`.
//!
//! This is the transport-independent core: the per-run token, the tool list, and the rule that
//! a tool which writes runs only after a person approves it. It is served with `rmcp` over any
//! stream. It has no tools of its own: they are supplied through [`UgglaTools`], and approvals
//! through [`ApprovalGate`]. The stdio sub-command and the real tools are not part of this module
//! yet, and nothing here has been run against `agy`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData as RmcpError, ServerHandler};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// The name a harness shows for Uggla's own tools.
pub const SERVER_NAME: &str = "uggla";
/// The tool that tells the person something. It shows a message and changes nothing.
pub const NOTIFY_USER: &str = "notify_user";

/// The `mcpServers` value that points Antigravity at this endpoint with a run's token.
pub fn servers_json(url: &str, token: &str) -> Value {
    json!([{
        "type": "http",
        "name": SERVER_NAME,
        "url": url,
        "headers": [{ "name": "Authorization", "value": format!("Bearer {token}") }],
    }])
}

/// What a run's token stands for. Every call is made for exactly this run, bot and conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunGrant {
    pub run_id: Uuid,
    pub bot_id: Uuid,
    pub session_id: Uuid,
}

struct Entry {
    /// `None` between the turns of a session token (see [`SessionToken`]).
    grant: Option<RunGrant>,
    expires: Instant,
    /// Outlives a run: when the run ends the token only stops standing for it.
    session: bool,
}

/// A token that lasts as long as a harness session, for programs that take Uggla's tools only
/// when the session opens. It can run something only while a run is bound to it; between runs it
/// may no more than shake hands and list the tools. Dropping it ends it.
pub struct SessionToken {
    token: String,
    tokens: Arc<RunTokens>,
}

impl SessionToken {
    pub fn new(tokens: Arc<RunTokens>) -> Self {
        let token = tokens.insert(None, SESSION_TOKEN_TTL, true);
        Self { token, tokens }
    }

    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Let the token stand for `grant`'s run until that run ends.
    pub fn bind(&self, grant: RunGrant) {
        if let Ok(mut map) = self.tokens.by_hash.lock()
            && let Some(e) = map.get_mut(&hash(&self.token))
        {
            e.grant = Some(grant);
            e.expires = Instant::now() + SESSION_TOKEN_TTL;
        }
    }
}

impl Drop for SessionToken {
    fn drop(&mut self) {
        if let Ok(mut map) = self.tokens.by_hash.lock() {
            map.remove(&hash(&self.token));
        }
    }
}

/// Renewed at every turn; an unused session is closed long before.
const SESSION_TOKEN_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Short-lived tokens, one per harness run. Only a hash of each token is kept.
#[derive(Default)]
pub struct RunTokens {
    by_hash: Mutex<HashMap<[u8; 32], Entry>>,
}

impl RunTokens {
    /// A new token for `grant`, valid for `ttl`. The caller puts it in the harness's environment;
    /// it is not stored in clear.
    pub fn mint(&self, grant: RunGrant, ttl: Duration) -> String {
        self.insert(Some(grant), ttl, false)
    }

    fn insert(&self, grant: Option<RunGrant>, ttl: Duration, session: bool) -> String {
        use rand::RngCore;
        let mut raw = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut raw);
        let token = hex::encode(raw);
        if let Ok(mut map) = self.by_hash.lock() {
            let now = Instant::now();
            map.retain(|_, e| e.expires > now);
            map.insert(
                hash(&token),
                Entry {
                    grant,
                    expires: now + ttl,
                    session,
                },
            );
        }
        token
    }

    /// The grant behind `token`, if it is known and has not expired.
    pub fn resolve(&self, token: &str) -> Option<RunGrant> {
        let map = self.by_hash.lock().ok()?;
        let e = map.get(&hash(token))?;
        (e.expires > Instant::now()).then_some(e.grant).flatten()
    }

    /// Whether `token` may shake hands and list tools: it stands for a run, or for a session
    /// that is between runs.
    pub fn known(&self, token: &str) -> bool {
        self.by_hash.lock().is_ok_and(|map| {
            map.get(&hash(token))
                .is_some_and(|e| e.expires > Instant::now())
        })
    }

    /// End every token of `run_id` (the run finished or was stopped).
    pub fn revoke_run(&self, run_id: Uuid) {
        if let Ok(mut map) = self.by_hash.lock() {
            map.retain(|_, e| {
                let its = e.grant.is_some_and(|g| g.run_id == run_id);
                if its && e.session {
                    e.grant = None;
                }
                !its || e.session
            });
        }
    }
}

fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// One tool Uggla offers.
#[derive(Debug, Clone)]
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    /// A tool that changes anything is a write: it waits for a person's approval first.
    pub writes: bool,
}

/// Whether a call may run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Run,
    /// After the person approves it; with its risk class.
    Ask(&'static str),
    Refuse(String),
}

/// The tools themselves, backed by Uggla's existing functions.
#[async_trait]
pub trait UgglaTools: Send + Sync {
    fn defs(&self) -> Vec<ToolDef>;
    /// Run `name` for `grant`. Only called for a live grant, and only when [`Self::judge`] let it
    /// through; `approved` says that a person approved this very call.
    async fn call(
        &self,
        grant: &RunGrant,
        name: &str,
        args: Value,
        approved: bool,
    ) -> Result<String, String>;
    /// Whether a write could run at all, asked before the person is. A write that can never work
    /// (a missing argument, a bot that does not exist) is refused without a card.
    async fn check(&self, _grant: &RunGrant, _name: &str, _args: &Value) -> Result<(), String> {
        Ok(())
    }
    /// Whether a call may run: a write waits for the person, unless it could never work.
    async fn judge(&self, grant: &RunGrant, def: &ToolDef, args: &Value) -> Verdict {
        if !def.writes {
            return Verdict::Run;
        }
        match self.check(grant, def.name, args).await {
            Ok(()) => Verdict::Ask("external_write"),
            Err(why) => Verdict::Refuse(why),
        }
    }
}

/// Asks the person. `false` means refused, expired, or anything but a valid approval.
#[async_trait]
pub trait ApprovalGate: Send + Sync {
    async fn approve(&self, grant: &RunGrant, tool: &str, args: &Value, risk: &str) -> bool;
}

/// The MCP server for one harness run.
#[derive(Clone)]
pub struct UgglaMcpServer {
    tokens: Arc<RunTokens>,
    token: String,
    tools: Arc<dyn UgglaTools>,
    gate: Arc<dyn ApprovalGate>,
}

impl UgglaMcpServer {
    pub fn new(
        tokens: Arc<RunTokens>,
        token: String,
        tools: Arc<dyn UgglaTools>,
        gate: Arc<dyn ApprovalGate>,
    ) -> Self {
        Self {
            tokens,
            token,
            tools,
            gate,
        }
    }
}

fn refusal(text: impl Into<String>) -> CallToolResponse {
    CallToolResult::error(vec![ContentBlock::text(text.into())]).into()
}

impl ServerHandler for UgglaMcpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, RmcpError> {
        if self.tokens.resolve(&self.token).is_none() {
            return Err(RmcpError::invalid_request(
                "this run's token has ended",
                None,
            ));
        }
        let tools = self
            .tools
            .defs()
            .into_iter()
            .map(|d| {
                let schema: Map<String, Value> =
                    d.input_schema.as_object().cloned().unwrap_or_default();
                Tool::new(d.name, d.description, Arc::new(schema))
                    .annotate(ToolAnnotations::new().read_only(!d.writes))
            })
            .collect();
        Ok(ListToolsResult {
            tools,
            ..ListToolsResult::default()
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, RmcpError> {
        let args = Value::Object(request.arguments.unwrap_or_default());
        match dispatch(
            &self.tokens,
            &self.token,
            self.tools.as_ref(),
            self.gate.as_ref(),
            request.name.as_ref(),
            args,
        )
        .await
        {
            Dispatched::Text(text) => {
                Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into())
            }
            Dispatched::Refused(text) => Ok(refusal(text)),
            Dispatched::UnknownTool => Err(RmcpError::invalid_params(
                format!("unknown tool `{}`", request.name),
                None,
            )),
        }
    }
}

/// What a tool call came to.
pub enum Dispatched {
    /// The tool ran and this is its answer.
    Text(String),
    /// The call did not run, or the tool failed; the harness is told why.
    Refused(String),
    UnknownTool,
}

/// Run one tool call: the one place the token is checked and a write is held for approval, so
/// every transport behaves the same.
pub async fn dispatch(
    tokens: &RunTokens,
    token: &str,
    tools: &dyn UgglaTools,
    gate: &dyn ApprovalGate,
    name: &str,
    args: Value,
) -> Dispatched {
    // Checked on every call, so a finished run or an expired token stops working at once.
    let Some(grant) = tokens.resolve(token) else {
        return Dispatched::Refused("This run's token has ended.".into());
    };
    let Some(def) = tools.defs().into_iter().find(|d| d.name == name) else {
        return Dispatched::UnknownTool;
    };
    let approved = match tools.judge(&grant, &def, &args).await {
        Verdict::Run => false,
        Verdict::Refuse(why) => return Dispatched::Refused(why),
        Verdict::Ask(risk) => {
            if !gate.approve(&grant, def.name, &args, risk).await {
                return Dispatched::Refused(format!(
                    "`{name}` was not approved, so it did not run."
                ));
            }
            // A person may take a while: if the run ended meanwhile, a late approval runs
            // nothing, also when the token has moved on to a later run.
            if tokens.resolve(token) != Some(grant) {
                return Dispatched::Refused("This run's token has ended.".into());
            }
            true
        }
    };
    match tools.call(&grant, def.name, args, approved).await {
        Ok(text) => Dispatched::Text(text),
        Err(err) => Dispatched::Refused(err),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use rmcp::model::{ClientConfig, ProtocolVersion};
    use rmcp::service::{RoleClient, RunningService, serve_client, serve_server};
    use serde_json::json;

    use super::*;

    struct Fake {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl UgglaTools for Fake {
        fn defs(&self) -> Vec<ToolDef> {
            vec![
                ToolDef {
                    name: "recall",
                    description: "Read memories.",
                    input_schema: json!({"type":"object"}),
                    writes: false,
                },
                ToolDef {
                    name: "remember",
                    description: "Save a memory.",
                    input_schema: json!({"type":"object"}),
                    writes: true,
                },
            ]
        }
        async fn call(
            &self,
            grant: &RunGrant,
            name: &str,
            _args: Value,
            _: bool,
        ) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(format!("{name} for bot {}", grant.bot_id))
        }
    }

    struct Gate(AtomicBool);

    #[async_trait]
    impl ApprovalGate for Gate {
        async fn approve(&self, _g: &RunGrant, _t: &str, _a: &Value, _: &str) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn grant() -> RunGrant {
        RunGrant {
            run_id: Uuid::new_v4(),
            bot_id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
        }
    }

    async fn connect(
        tokens: &Arc<RunTokens>,
        token: String,
        tools: &Arc<Fake>,
        gate: &Arc<Gate>,
    ) -> RunningService<RoleClient, ClientConfig> {
        let server = UgglaMcpServer::new(
            Arc::clone(tokens),
            token,
            Arc::clone(tools) as Arc<dyn UgglaTools>,
            Arc::clone(gate) as Arc<dyn ApprovalGate>,
        );
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            if let Ok(running) = serve_server(server, server_io).await {
                let _ = running.waiting().await;
            }
        });
        let mut cfg = ClientConfig::default();
        cfg.protocol_version = ProtocolVersion::LATEST_WITH_INITIALIZE;
        serve_client(cfg, client_io).await.unwrap()
    }

    async fn call(client: &RunningService<RoleClient, ClientConfig>, name: &str) -> (bool, String) {
        let res = client
            .call_tool(CallToolRequestParams::new(name.to_string()))
            .await
            .unwrap();
        let text = format!("{:?}", res.content);
        (res.is_error == Some(true), text)
    }

    #[test]
    fn a_token_is_scoped_expires_and_ends_with_its_run() {
        let tokens = RunTokens::default();
        let g = grant();
        let t = tokens.mint(g, Duration::from_secs(60));
        assert_eq!(tokens.resolve(&t), Some(g));
        assert_eq!(tokens.resolve("not-a-token"), None);
        assert_ne!(
            tokens.mint(g, Duration::from_secs(60)),
            t,
            "tokens are unique"
        );

        let short = tokens.mint(grant(), Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(
            tokens.resolve(&short),
            None,
            "an expired token resolves to nothing"
        );

        tokens.revoke_run(g.run_id);
        assert_eq!(
            tokens.resolve(&t),
            None,
            "a finished run's tokens stop working"
        );
    }

    #[tokio::test]
    async fn reads_run_and_a_write_needs_approval_every_time() {
        let tokens = Arc::new(RunTokens::default());
        let tools = Arc::new(Fake {
            calls: AtomicUsize::new(0),
        });
        let gate = Arc::new(Gate(AtomicBool::new(false)));
        let g = grant();
        let client = connect(
            &tokens,
            tokens.mint(g, Duration::from_secs(60)),
            &tools,
            &gate,
        )
        .await;

        let listed = client.list_all_tools().await.unwrap();
        assert_eq!(listed.len(), 2);

        let (is_err, text) = call(&client, "recall").await;
        assert!(!is_err && text.contains(&g.bot_id.to_string()), "{text}");

        // Not approved: the tool body never runs.
        let before = tools.calls.load(Ordering::SeqCst);
        let (is_err, text) = call(&client, "remember").await;
        assert!(is_err && text.contains("not approved"), "{text}");
        assert_eq!(tools.calls.load(Ordering::SeqCst), before);

        // Approved once: runs. The gate is asked again for the next call.
        gate.0.store(true, Ordering::SeqCst);
        let (is_err, _) = call(&client, "remember").await;
        assert!(!is_err);
        gate.0.store(false, Ordering::SeqCst);
        let (is_err, _) = call(&client, "remember").await;
        assert!(is_err, "an earlier approval does not carry over");
    }

    #[tokio::test]
    async fn a_revoked_token_stops_an_open_session() {
        let tokens = Arc::new(RunTokens::default());
        let tools = Arc::new(Fake {
            calls: AtomicUsize::new(0),
        });
        let gate = Arc::new(Gate(AtomicBool::new(true)));
        let g = grant();
        let client = connect(
            &tokens,
            tokens.mint(g, Duration::from_secs(60)),
            &tools,
            &gate,
        )
        .await;
        assert!(!call(&client, "recall").await.0);

        tokens.revoke_run(g.run_id);
        let (is_err, text) = call(&client, "recall").await;
        assert!(is_err && text.contains("token has ended"), "{text}");
        let (is_err, _) = call(&client, "remember").await;
        assert!(is_err);
    }

    /// Approves, but only after the run has ended: the tool must not run.
    struct LateGate(Arc<RunTokens>, Uuid);

    #[async_trait]
    impl ApprovalGate for LateGate {
        async fn approve(&self, _g: &RunGrant, _t: &str, _a: &Value, _: &str) -> bool {
            self.0.revoke_run(self.1);
            true
        }
    }

    #[tokio::test]
    async fn an_approval_that_arrives_after_the_run_ended_runs_nothing() {
        let tokens = Arc::new(RunTokens::default());
        let g = grant();
        let token = tokens.mint(g, Duration::from_secs(60));
        let tools = Fake {
            calls: AtomicUsize::new(0),
        };
        let gate = LateGate(Arc::clone(&tokens), g.run_id);
        let out = dispatch(&tokens, &token, &tools, &gate, "remember", json!({})).await;
        assert!(matches!(out, Dispatched::Refused(_)));
        assert_eq!(tools.calls.load(Ordering::SeqCst), 0);
    }
}
