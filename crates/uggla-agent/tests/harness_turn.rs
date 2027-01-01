//! A whole chat turn answered by a harness, through the real router: Codex's own protocol, a
//! message sent in the middle of a turn, and a quota that comes back.
//!
//! The mock harness is this same test binary, started again (see `tests/harness_acp.rs`).
//!
//! `real_*` start the installed programs, shut in as in production, when
//! `UGGLA_TEST_REAL_HARNESS=1` is set. They use a made-up key and stop before a model is called.

mod harness_app;

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use harness_app::App;
use serde_json::{Value, json};
use uggla_agent::harness::acp::{
    AcpAuthMethod, AcpClient, AcpError, AcpSpawnSpec, Dialect, ModelChoice,
};
use uggla_agent::harness::{
    HarnessAdapter, HarnessDiscovery, HarnessManager, SignIn, discover_via_acp,
};
use uggla_store::{BackgroundTaskRecord, MessageRole, RunRecord, RunState, SessionRecord, Store};
use uuid::Uuid;

const MODE_ENV: &str = "UGGLA_TEST_TURN_MOCK";
const ENTRY: &str = "mock_harness_entry";
const TIMEOUT: Duration = Duration::from_secs(20);

fn send(v: &Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn ok(id: &Value, result: Value) {
    send(&json!({ "id": id, "result": result }));
}

fn chunk(text: &str) {
    send(
        &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s",
        "update": { "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": text } } } }),
    );
}

/// Not a test of its own: does nothing unless the environment says to be the mock harness.
#[test]
fn mock_harness_entry() {
    let Ok(mode) = std::env::var(MODE_ENV) else {
        return;
    };
    println!();
    let mut lines = std::io::stdin().lock().lines();
    let mut next = move || -> Option<Value> {
        loop {
            if let Ok(v) = serde_json::from_str(&lines.next()?.ok()?) {
                return Some(v);
            }
        }
    };
    if mode == "codex" {
        mock_codex(&mut next);
    } else if ["busy", "quota"].contains(&mode.as_str()) {
        mock_acp(&mode, &mut next);
    } else {
        mock_models(&mode, &mut next);
    }
}

/// What a mock says about the prompt it was given: its text, and the pictures with it.
fn describe(params: &Value, model: &str) -> String {
    let blocks = params["prompt"].as_array().unwrap();
    let images: Vec<String> = blocks[1..]
        .iter()
        .map(|b| format!("{} {} {}", b["type"], b["mimeType"], b["data"]))
        .collect();
    format!("[{model}: {} {}]", blocks[0]["text"], images.join(";"))
}

/// Offers models, takes pictures and answers with what it was given. In the mode `ends` it ends
/// after its first answer. Its options are as Claude Code names them, and `plain` has no efforts.
fn mock_models(mode: &str, next: &mut dyn FnMut() -> Option<Value>) {
    let mut model = "small".to_string();
    let mut effort = "low".to_string();
    let options = |model: &str, effort: &str| {
        let models = json!({
            "id": "model", "category": "model", "type": "select", "currentValue": model,
            "options": [{ "value": "default", "name": "Default" },
                        { "value": "small", "name": "Small" }, { "value": "big", "name": "Big" },
                        { "value": "plain" }]
        });
        if model == "plain" {
            return json!([models]);
        }
        json!([models,
            { "id": "effort", "category": "thought_level", "type": "select", "currentValue": effort,
              "options": [{ "value": "default" }, { "value": "low" }, { "value": "high" }] },
        ])
    };
    while let Some(m) = next() {
        let id = m["id"].clone();
        match m["method"].as_str().unwrap_or("") {
            "initialize" => ok(
                &id,
                json!({ "protocolVersion": 1,
                        "agentCapabilities": { "promptCapabilities": { "image": true } } }),
            ),
            "session/new" => ok(
                &id,
                json!({ "sessionId": "s", "configOptions": options(&model, &effort) }),
            ),
            "session/set_config_option" => {
                let value = m["params"]["value"].as_str().unwrap().to_string();
                match m["params"]["configId"].as_str().unwrap() {
                    "model" => model = value,
                    "effort" if model != "plain" => effort = value,
                    _ => std::process::exit(2),
                }
                ok(&id, json!({ "configOptions": options(&model, &effort) }));
            }
            "session/prompt" => {
                chunk(&describe(&m["params"], &model));
                let used = json!({ "inputTokens": 250, "outputTokens": 12 });
                ok(&id, json!({ "stopReason": "end_turn", "usage": used }));
                if mode == "ends" {
                    std::process::exit(1);
                }
            }
            _ => ok(&id, json!({})),
        }
    }
}

fn mock_acp(mode: &str, next: &mut dyn FnMut() -> Option<Value>) {
    let mut prompts = 0;
    while let Some(m) = next() {
        let id = m["id"].clone();
        match m["method"].as_str().unwrap_or("") {
            "initialize" => ok(&id, json!({ "protocolVersion": 1 })),
            "session/new" => ok(&id, json!({ "sessionId": "s" })),
            "session/prompt" => {
                prompts += 1;
                let text = m["params"]["prompt"][0]["text"].as_str().unwrap_or("");
                if prompts > 1 {
                    chunk(&format!("[again: {text}]"));
                    ok(&id, json!({ "stopReason": "end_turn" }));
                    continue;
                }
                chunk("started");
                if mode == "quota" {
                    send(&json!({ "id": id, "error": { "code": -32603,
                        "message": "Quota exceeded. Resets in 1s." } }));
                    continue;
                }
                // Busy until told to stop.
                while let Some(m) = next() {
                    if m["method"] == "session/cancel" {
                        break;
                    }
                }
                ok(&id, json!({ "stopReason": "cancelled" }));
            }
            _ => ok(&id, json!({})),
        }
    }
}

fn note(method: &str, params: Value) {
    send(&json!({ "method": method, "params": params }));
}

fn mock_codex(next: &mut dyn FnMut() -> Option<Value>) {
    while let Some(m) = next() {
        let id = m["id"].clone();
        let p = &m["params"];
        match m["method"].as_str().unwrap_or("") {
            "initialize" => ok(&id, json!({ "userAgent": "mock" })),
            "account/read" => ok(
                &id,
                json!({ "account": { "type": "apiKey" }, "requiresOpenaiAuth": true }),
            ),
            "account/login/start" => ok(
                &id,
                json!({ "type": "chatgptDeviceCode", "loginId": "l", "userCode": "AB-12",
                        "verificationUrl": "https://auth.example/device" }),
            ),
            "thread/start" => {
                let server = &p["config"]["mcp_servers"]["uggla"];
                let safe = p["approvalPolicy"] == "untrusted"
                    && p["sandbox"] == "workspace-write"
                    && server["http_headers"]["Authorization"]
                        .as_str()
                        .is_some_and(|a| a.starts_with("Bearer "));
                let policy = if safe { "untrusted" } else { "never" };
                ok(
                    &id,
                    json!({ "thread": { "id": "t" }, "model": "m", "approvalPolicy": policy,
                            "sandbox": { "type": "workspaceWrite" } }),
                );
            }
            "model/list" => ok(
                &id,
                json!({ "data": [{ "id": "m", "displayName": "Model M" }] }),
            ),
            "turn/start" => {
                ok(&id, json!({ "turn": { "id": "u" } }));
                note("turn/started", json!({ "turn": { "id": "u" } }));
                note("item/agentMessage/delta", json!({ "delta": "Looking. " }));
                note(
                    "item/started",
                    json!({ "item": { "type": "commandExecution", "id": "c1",
                                      "command": "make test" } }),
                );
                send(
                    &json!({ "id": 900, "method": "item/commandExecution/requestApproval",
                    "params": { "itemId": "c1", "command": "make test", "cwd": "/ws",
                                "reason": "to run the tests" } }),
                );
                let mut decision = String::new();
                let mut steered = String::new();
                while decision.is_empty() || steered.is_empty() {
                    let Some(m) = next() else { return };
                    if m["id"] == 900 && m.get("method").is_none() {
                        decision = m["result"]["decision"].as_str().unwrap_or("?").into();
                    } else if m["method"] == "turn/steer" {
                        steered = m["params"]["input"][0]["text"]
                            .as_str()
                            .unwrap_or("?")
                            .into();
                        ok(&m["id"], json!({ "turnId": "u" }));
                    }
                }
                note(
                    "item/completed",
                    json!({ "item": { "type": "commandExecution", "id": "c1",
                                      "status": "completed" } }),
                );
                note(
                    "item/agentMessage/delta",
                    json!({ "delta": format!("[{decision}; {steered}]") }),
                );
                note(
                    "turn/completed",
                    json!({ "turn": { "id": "u", "status": "completed" } }),
                );
            }
            _ => ok(&id, json!({})),
        }
    }
}

struct Mock {
    mode: &'static str,
    dialect: Dialect,
}

#[async_trait]
impl HarnessAdapter for Mock {
    fn id(&self) -> &'static str {
        "mock"
    }
    fn name(&self) -> &'static str {
        "Mocky"
    }
    fn install_command(&self) -> &'static str {
        ""
    }
    fn api_key_env_hint(&self) -> &'static str {
        ""
    }
    fn has_api_key(&self) -> bool {
        false
    }
    fn spawn_spec(&self) -> Result<AcpSpawnSpec, AcpError> {
        Ok(AcpSpawnSpec {
            program: std::env::current_exe().unwrap(),
            args: ["--exact", ENTRY, "--nocapture", "--test-threads=1"]
                .map(String::from)
                .to_vec(),
            env: vec![(MODE_ENV.into(), self.mode.into())],
            dialect: self.dialect,
            ..AcpSpawnSpec::default()
        })
    }
    async fn discover(&self, timeout: Duration) -> HarnessDiscovery {
        discover_via_acp(self.spawn_spec(), timeout, "").await
    }
    fn can_choose_model(&self) -> bool {
        true
    }
    fn sign_in_method(&self, _: bool, _: &[AcpAuthMethod]) -> Result<String, String> {
        Ok("device".into())
    }
}

/// A manager as a server that keeps its state in `dir` has it: a second one is that server started
/// again.
fn manager_in(dir: &std::path::Path, mode: &'static str) -> Arc<HarnessManager> {
    let dialect = Dialect::Acp;
    let mock = Arc::new(Mock { mode, dialect });
    HarnessManager::build(vec![mock], TIMEOUT, TIMEOUT, Some(dir.into()))
}

async fn start(mode: &'static str, dialect: Dialect) -> App {
    let mock = Arc::new(Mock { mode, dialect });
    harness_app::start_with(HarnessManager::with_timeouts(vec![mock], TIMEOUT, TIMEOUT)).await
}

#[tokio::test]
async fn codex_asks_before_a_command_and_takes_a_message_in_the_middle_of_a_turn() {
    let app = start("codex", Dialect::Codex).await;
    let run = app.say("run the tests").await;
    app.until_state(run, RunState::SuspendedApproval).await;

    let scope = app.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
    let card = scope.approvals().list_by_run(run).await.unwrap().remove(0);
    let shown = app
        .client
        .get(format!("{}/v1/approvals/{}", app.base, card.id))
        .bearer_auth("tok")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        shown.contains("Mocky wants to") && shown.contains("make test"),
        "{shown}"
    );

    // Sent while the approval waits: it belongs to this run, not to one beside it.
    assert_eq!(app.say("only the unit tests").await, run);
    app.post(
        &format!("/v1/approvals/{}/decide", card.id),
        json!({ "approve": true, "scope": "once" }),
    )
    .await;
    app.until_state(run, RunState::Completed).await;
    assert_eq!(
        app.replies().await,
        ["Looking. [accept; only the unit tests]"]
    );
    // The message was read by this turn, so nothing follows it up.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(app.runs().await, 1);
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn a_harness_that_can_not_be_steered_is_stopped_and_told_in_the_same_run() {
    let app = start("busy", Dialect::Acp).await;
    let run = app.say("write a long story").await;
    app.until_state(run, RunState::Running).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(app.say("make it short").await, run);
    app.until_state(run, RunState::Completed).await;
    let replies = app.replies().await;
    assert_eq!(replies.len(), 1);
    assert!(
        replies[0].starts_with("started") && replies[0].contains("make it short]"),
        "{replies:?}"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(app.runs().await, 1);
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn a_turn_waits_for_a_quota_that_is_back_soon_and_carries_on() {
    let app = start("quota", Dialect::Acp).await;
    let run = app.say("count the files").await;
    app.until_state(run, RunState::Completed).await;
    let reply = app.replies().await.remove(0);
    assert!(reply.contains("out of quota"), "{reply}");
    // It had begun, so it is asked to carry on, not to start again.
    assert!(
        reply.contains("[again: Your quota is back.") && !reply.contains("count the files"),
        "{reply}"
    );
    app.gov.harnesses.shutdown_all().await;
}

/// The coding agent is the one that asked here, and was busy when the other bot answered.
#[tokio::test]
async fn a_harness_gets_its_turn_with_another_bots_result_once_it_is_free() {
    let app = start("quota", Dialect::Acp).await;
    let run = app.say("add it up").await;
    let scope = app.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
    let asked = scope.sessions().get(app.session).await.unwrap().unwrap();
    let now = Utc::now();
    let task_session = SessionRecord {
        id: Uuid::new_v4(),
        title: Some("Delegated: sum".into()),
        ..asked
    };
    scope.sessions().create(task_session.clone()).await.unwrap();
    scope
        .messages()
        .append(
            task_session.id,
            task_session.subject_id,
            MessageRole::Assistant,
            scope.seal_interim(b"399").unwrap(),
            "interim-v1",
            false,
        )
        .await
        .unwrap();
    let task_run = RunRecord {
        id: Uuid::new_v4(),
        session_id: task_session.id,
        state: RunState::Completed,
        finished_at: Some(now),
        ..scope.runs().get(run).await.unwrap().unwrap()
    };
    scope.runs().create(task_run.clone()).await.unwrap();
    scope
        .background_tasks()
        .insert(BackgroundTaskRecord {
            run_id: task_run.id,
            org_id: scope.org_id(),
            parent_session_id: app.session,
            parent_run_id: run,
            task_session_id: task_session.id,
            title_enc: scope.seal_interim(b"sum").unwrap(),
            created_at: now,
            reported_at: None,
        })
        .await
        .unwrap();
    // Listing the tasks reports the finished one, as the open chat does.
    let listed = app
        .client
        .get(format!("{}/v1/sessions/{}/tasks", app.base, app.session))
        .bearer_auth("tok")
        .send()
        .await
        .unwrap();
    assert!(listed.status().is_success());

    app.until_state(run, RunState::Completed).await;
    let deadline = std::time::Instant::now() + TIMEOUT;
    loop {
        let replies = app.replies().await;
        if replies.iter().any(|r| {
            r.contains("[again: ") && r.contains("[Automatic: reply from Pip]") && r.contains("399")
        }) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{replies:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(app.runs().await, 2);
    app.gov.harnesses.shutdown_all().await;
}

/// The one card of a codex turn is for a command on the person's own computer.
#[tokio::test]
async fn a_command_on_their_computer_goes_ahead_only_when_the_person_said_so() {
    let app = start("codex", Dialect::Codex).await;
    let scope = app.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
    let bot = scope.bots().list(false).await.unwrap().remove(0).id;
    let url = format!("{}/v1/bots/{bot}/flight", app.base);
    let set = async |level: &str| {
        let put = app.client.put(&url).bearer_auth("tok");
        let sent = put.json(&json!({ "level": level })).send().await.unwrap();
        sent.status()
    };
    let got = app.client.get(&url).bearer_auth("tok").send().await;
    assert_eq!(
        got.unwrap().json::<Value>().await.unwrap(),
        json!({ "level": "glide" })
    );
    assert_eq!(set("fly").await, 422);
    let nobody = app.client.put(&url).json(&json!({ "level": "soar" }));
    assert_eq!(nobody.send().await.unwrap().status(), 401);

    for level in ["perch", "glide"] {
        assert!(set(level).await.is_success());
        let run = app.say("run the tests").await;
        app.until_state(run, RunState::SuspendedApproval).await;
        app.post(&format!("/v1/runs/{run}/cancel"), json!({})).await;
        app.until_state(run, RunState::Cancelled).await;
    }

    assert!(set("soar").await.is_success());
    let run = app.say("run the tests").await;
    // The mock waits for a second message before it ends its turn. Sent before the command was
    // allowed, it could still become part of the first prompt.
    for _ in 0..200 {
        let audit = scope.audit().list_from(1).await.unwrap();
        if audit.iter().any(|a| a.action_class == "approval.not_asked") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(app.say("only the unit tests").await, run);
    app.until_state(run, RunState::Completed).await;
    assert!(scope.approvals().list_by_run(run).await.unwrap().is_empty());
    assert!(app.replies().await[0].contains("[accept;"));

    // A choice nobody can read means asking.
    let key = format!("flight:{bot}");
    let desktop = scope.desktop();
    desktop.set_app_setting(&key, json!("fly")).await.unwrap();
    let run = app.say("run the tests").await;
    app.until_state(run, RunState::SuspendedApproval).await;
    app.gov.harnesses.shutdown_all().await;
}

/// The next message is sent at once: whoever notices first that the program ended, it costs nothing.
#[tokio::test]
async fn a_harness_that_ended_between_two_messages_costs_no_message() {
    let app = start("ends", Dialect::Acp).await;
    for text in ["one", "two", "three"] {
        let run = app.say(text).await;
        app.until_state(run, RunState::Completed).await;
    }
    let reply = app.replies().await.remove(2);
    assert!(
        reply.contains("Person: one") && reply.contains("three"),
        "{reply}"
    );
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn another_model_answers_the_same_chat_and_knows_what_was_said() {
    let kept = tempfile::tempdir().unwrap();
    let app = harness_app::start_with(manager_in(kept.path(), "models")).await;
    let run = app.say("my number is 41").await;
    app.until_state(run, RunState::Completed).await;
    let put = async |body: Value| {
        app.client
            .put(format!("{}/v1/settings/harnesses/mock/model", app.base))
            .bearer_auth("tok")
            .json(&body)
            .send()
            .await
            .unwrap()
    };
    assert_eq!(put(json!({ "model": "huge" })).await.status(), 400);
    assert_eq!(put(json!({ "effort": "wild" })).await.status(), 400);
    let res = put(json!({ "model": "big", "effort": "high" })).await;
    assert!(res.status().is_success());
    let view: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    let card = &view["harnesses"][0];
    assert_eq!(
        (&card["model"], &card["effort"]),
        (&json!("big"), &json!("high"))
    );
    // What it calls "default" is the person's "no choice".
    let ids: Vec<_> = card["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["id"])
        .collect();
    assert_eq!(ids, ["small", "big", "plain"]);
    assert_eq!(card["efforts"], json!(["low", "high"]));

    let run = app.say("what is my number?").await;
    app.until_state(run, RunState::Completed).await;
    let replies = app.replies().await;
    assert!(replies[0].starts_with("[small:"), "{replies:?}");
    assert!(
        replies[1].starts_with("[big:") && replies[1].contains("my number is 41"),
        "{replies:?}"
    );
    // Each is counted under the model that answered.
    let scope = app.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
    let mut usage = scope.usage().list_org(9).await.unwrap();
    usage.sort_by_key(|u| u.created_at);
    let counted: Vec<_> = usage
        .iter()
        .map(|u| (u.model.as_str(), u.input_tokens, u.output_tokens))
        .collect();
    assert_eq!(
        counted,
        [
            ("small (low)", Some(250), Some(12)),
            ("big (high)", Some(250), Some(12))
        ]
    );
    // The list and the choice are there before any session after a restart.
    let again = manager_in(kept.path(), "models");
    let card = again.list(false).await.harnesses.remove(0);
    assert_eq!((card.model.as_deref(), card.models.len()), (Some("big"), 3));
    // A model without efforts answers all the same, and its card offers none.
    let res = put(json!({ "model": "plain", "effort": "high" })).await;
    assert!(res.status().is_success());
    let run = app.say("and now?").await;
    app.until_state(run, RunState::Completed).await;
    let replies = app.replies().await;
    assert!(replies[2].starts_with("[plain:"), "{replies:?}");
    let card = app.gov.harnesses.list(false).await.harnesses.remove(0);
    assert_eq!(card.model.as_deref(), Some("plain"));
    assert!(card.effort.is_none() && card.efforts.is_empty());
    again
        .choose_model("mock", ModelChoice::default())
        .await
        .unwrap();
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn an_attached_picture_goes_with_the_message_and_not_with_the_next() {
    let app = start("pictures", Dialect::Acp).await;
    let scope = app.store.scope(uggla_core::LOCAL_ORG_ID).await.unwrap();
    let bot = scope
        .sessions()
        .get(app.session)
        .await
        .unwrap()
        .unwrap()
        .bot_id;
    let file = json!({ "filename": "dot.png", "content_base64": "aGVsbG8=" });
    app.post(&format!("/v1/bots/{bot}/files"), file).await;
    let run = app
        .say("what is this?\n[Attached file: dot.png]\n[Attached file: gone.png]")
        .await;
    app.until_state(run, RunState::Completed).await;
    let run = app.say("thanks").await;
    app.until_state(run, RunState::Completed).await;
    let replies = app.replies().await;
    assert_eq!(replies[0].matches("\"image\"").count(), 1, "{replies:?}");
    assert!(
        replies[0].contains("\"image\" \"image/png\" \"aGVsbG8=\""),
        "{replies:?}"
    );
    assert!(!replies[1].contains("image/png"), "{replies:?}");
    app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn a_device_sign_in_gives_the_person_the_page_and_the_code() {
    let mgr = HarnessManager::with_timeouts(
        vec![Arc::new(Mock {
            mode: "codex",
            dialect: Dialect::Codex,
        })],
        TIMEOUT,
        TIMEOUT,
    );
    let SignIn::Link(link) = mgr.begin_sign_in("mock", false).await.unwrap() else {
        panic!("the mock never finishes a sign-in");
    };
    assert_eq!(link.url, "https://auth.example/device");
    assert_eq!(link.code.as_deref(), Some("AB-12"));
}

fn real() -> bool {
    std::env::var("UGGLA_TEST_REAL_HARNESS").as_deref() == Ok("1")
}

/// Starts a real program as in production and opens a session with Uggla's server in it.
async fn open_real(adapter: &dyn HarnessAdapter) -> String {
    let spec = adapter.spawn_spec().expect("installed");
    assert!(spec.confine.is_some(), "never started unconfined");
    let client = AcpClient::spawn(&spec).await.unwrap();
    let init = client.initialize(Duration::from_secs(30)).await.unwrap();
    println!("{:?} {:?}", init.agent_name, init.agent_version);
    let workspace =
        std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".uggla/harness-workspace");
    let session = client
        .new_session_with(
            &workspace,
            Some("You are Pip."),
            Some(("http://127.0.0.1:9/v1/harness/mcp", "canary-token")),
            Duration::from_secs(90),
        )
        .await
        .unwrap();
    println!("{session:?}");
    if adapter.can_choose_model() {
        let menu = session.menu();
        let choice = ModelChoice {
            model: menu.models.last().map(|m| m.id.clone()),
            effort: menu.efforts.first().cloned(),
        };
        let now = client
            .choose_model(&session.session_id, &choice, menu, Duration::from_secs(30))
            .await
            .unwrap();
        println!("{choice:?} -> {now:?}");
        assert_eq!(now.model, choice.model);
    }
    client.shutdown().await;
    session.session_id
}

#[tokio::test]
async fn real_codex_opens_a_confined_thread() {
    if !real() {
        return;
    }
    let id = open_real(&uggla_agent::harness::codex::CodexAdapter::new(None)).await;
    assert!(!id.is_empty());
}

#[tokio::test]
async fn real_claude_code_opens_a_confined_session() {
    if !real() {
        return;
    }
    let adapter = uggla_agent::harness::claude_code::ClaudeCodeAdapter::new(None, None);
    assert!(!open_real(&adapter).await.is_empty());
}
