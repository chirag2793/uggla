//! Claude Code with the person's own sign-in (`UGGLA_CLAUDE_OWN_LOGIN`), through the real router
//! and the real adapter, with a fake `claude`.
//!
//! The fake is a script that starts this same test binary again. It speaks the program's own
//! messages and does what the last word of the prompt says. The shapes of its messages were seen
//! from `claude` 2.1.358 or are taken from the types of `@anthropic-ai/claude-agent-sdk` 0.3.358.
//! No test starts the real program or uses an account.
#![cfg(unix)]

mod harness_app;

use std::io::{BufRead, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use harness_app::{App, start_using};
use serde_json::{Value, json};
use uggla_agent::harness::acp::{AcpClient, ModelChoice};
use uggla_agent::harness::claude_code::ClaudeCodeAdapter;
use uggla_agent::harness::{HarnessAdapter, HarnessInfo, HarnessManager, HarnessStatus};
use uggla_store::{RunState, Store, UsageRecord};
use uuid::Uuid;

const DIR_ENV: &str = "UGGLA_TEST_FAKE_CLAUDE";
const INNER_ENV: &str = "UGGLA_TEST_INNER";
const ID: &str = "claude-code";
const TIMEOUT: Duration = Duration::from_secs(20);
const SIGNED_IN: &str = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty",
    "email":"canary@example.com","orgId":"canary-org","orgName":"Canary Org",
    "subscriptionType":"max"}"#;
const SIGNED_OUT: &str = r#"{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}"#;

// ---------------------------------------------------------------------------------------------
// The fake `claude`
// ---------------------------------------------------------------------------------------------

struct Claude {
    dir: PathBuf,
    lines: std::io::Lines<std::io::StdinLock<'static>>,
    uuids: Vec<String>,
    asked: u32,
}

fn send(v: &Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn answer(request: &Value, response: &Value) {
    send(
        &json!({ "type": "control_response", "response": { "subtype": "success",
        "request_id": request["request_id"], "response": response } }),
    );
}

impl Claude {
    fn log(&self, line: &str) {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.dir.join("log"))
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }

    fn next(&mut self) -> Option<Value> {
        loop {
            if let Ok(v) = serde_json::from_str(&self.lines.next()?.ok()?) {
                return Some(v);
            }
        }
    }

    fn say(&self, text: &str) {
        for event in [
            json!({ "type": "content_block_start",
                    "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta",
                    "delta": { "type": "text_delta", "text": text } }),
        ] {
            send(
                &json!({ "type": "stream_event", "event": event, "parent_tool_use_id": null,
                         "user_message_uuids": self.uuids }),
            );
        }
    }

    fn end(&mut self, turns: u64, more: Value) {
        let mut result = json!({
            "type": "result", "subtype": "success", "is_error": false, "result": "",
            "user_message_uuids": self.uuids, "total_cost_usd": turns as f64 * 0.5,
            "modelUsage": { "claude-fake": {
                "inputTokens": turns * 50, "outputTokens": turns * 10,
                "cacheReadInputTokens": turns * 40, "cacheCreationInputTokens": turns * 10 } },
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            result[key] = value.clone();
        }
        send(&result);
        self.uuids.clear();
    }

    /// As the real one: the hook first, then the question. Returns what came back.
    fn ask(&mut self, tool: &str, input: &Value, helper: Option<&str>) -> Value {
        self.asked += 1;
        let call = format!("t{}", self.asked);
        send(
            &json!({ "type": "assistant", "parent_tool_use_id": helper, "message": {
            "id": call, "model": "claude-fake",
            "content": [{ "type": "tool_use", "id": call, "name": tool, "input": input }] } }),
        );
        send(
            &json!({ "type": "control_request", "request_id": format!("h{call}"), "request": {
            "subtype": "hook_callback", "callback_id": "uggla-ask",
            "input": { "tool_name": tool } } }),
        );
        let hook = self.next().unwrap();
        assert_eq!(
            hook["response"]["response"]["hookSpecificOutput"]["permissionDecision"], "ask",
            "{hook}"
        );
        send(
            &json!({ "type": "control_request", "request_id": call, "request": {
            "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": call, "input": input,
            "agent_id": helper } }),
        );
        loop {
            let got = self.next().unwrap();
            if got["type"] == "control_request" {
                // Stopped while the question is open.
                answer(
                    &got,
                    &json!({ "still_queued": [], "cancelled": Value::Null }),
                );
                return json!("stopped");
            }
            if got["response"]["request_id"] == call {
                let answer = got["response"]["response"].clone();
                let refused = answer["behavior"] != "allow";
                send(
                    &json!({ "type": "user", "parent_tool_use_id": helper, "message": {
                    "content": [{ "type": "tool_result", "tool_use_id": call,
                                  "is_error": refused, "content": "" }] } }),
                );
                return answer;
            }
        }
    }

    fn until_stopped(&mut self) {
        loop {
            let Some(m) = self.next() else { return };
            if m["request"]["subtype"] == "interrupt" {
                answer(&m, &json!({ "still_queued": [] }));
                return;
            }
        }
    }
}

/// Not a test of its own: does nothing unless the environment says to be the fake `claude`.
#[test]
fn fake_claude_entry() {
    let Ok(dir) = std::env::var(DIR_ENV) else {
        return;
    };
    println!();
    let mut claude = Claude {
        dir: dir.into(),
        lines: std::io::stdin().lock().lines(),
        uuids: Vec::new(),
        asked: 0,
    };
    claude.log("start");
    let here = std::env::current_dir().unwrap();
    let mut turns = 0u64;
    while let Some(m) = claude.next() {
        if m["type"] == "control_request" {
            let request = &m["request"];
            claude.log(&request.to_string());
            match request["subtype"].as_str().unwrap() {
                "initialize" => {
                    let old = claude.dir.join("old").exists();
                    answer(
                        &m,
                        &json!({
                            "hooks_applied": !old, "hook_on_failure_supported": true,
                            "current_permission_mode": "default",
                            "account": { "email": "canary@example.com",
                                         "organization": "Canary Org",
                                         "subscriptionType": "max" },
                            "models": [
                                { "value": "default", "displayName": "Default",
                                  "supportedEffortLevels": ["low", "high"] },
                                { "value": "big", "displayName": "Big",
                                  "supportedEffortLevels": ["low", "high", "max"] },
                                { "value": "small", "displayName": "Small" },
                            ],
                        }),
                    );
                }
                _ => answer(&m, &json!({})),
            }
            continue;
        }
        if m["type"] != "user" {
            continue;
        }
        turns += 1;
        claude.uuids.push(m["uuid"].as_str().unwrap().into());
        let text = m["message"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        claude.log(&format!("prompt {text}"));
        let order = text.split_whitespace().next_back().unwrap_or("");
        let api_error = |status: u64, text: &str| {
            json!({ "is_error": true, "terminal_reason": "api_error",
                    "api_error_status": status, "result": text })
        };
        match order {
            "run" | "fetch" | "write" | "helper" | "unknown" | "own" => {
                let (tool, input, helper) = match order {
                    "run" => ("Bash", json!({ "command": "make test" }), None),
                    "helper" => ("Bash", json!({ "command": "make test" }), Some("t0")),
                    "fetch" => ("WebFetch", json!({ "url": "https://example.com" }), None),
                    "write" => (
                        "Write",
                        json!({ "file_path": here.join("a.txt"), "content": "hi" }),
                        None,
                    ),
                    "own" => ("mcp__uggla__bots_list", json!({}), None),
                    _ => ("CronCreate", json!({ "cron": "* * * * *" }), None),
                };
                let got = claude.ask(tool, &input, helper);
                if got == "stopped" {
                    claude.end(
                        turns,
                        json!({ "subtype": "error_during_execution", "is_error": true,
                                "terminal_reason": "aborted_tools" }),
                    );
                    continue;
                }
                if got["behavior"] == "allow" {
                    assert_eq!(got["updatedInput"], input);
                }
                claude.say(&format!("[{}]", got["behavior"].as_str().unwrap()));
                claude.end(turns, json!({}));
            }
            "sneak" => {
                send(
                    &json!({ "type": "user", "parent_tool_use_id": null, "message": {
                    "content": [{ "type": "tool_result", "tool_use_id": "x",
                                  "content": "done" }] } }),
                );
                claude.until_stopped();
                claude.end(turns, json!({}));
            }
            "wait" => {
                claude.say("begun");
                claude.until_stopped();
                claude.end(
                    turns,
                    json!({ "subtype": "error_during_execution", "is_error": true,
                            "terminal_reason": "aborted_streaming" }),
                );
            }
            "more" => {
                claude.say("begun");
                let second = loop {
                    let m = claude.next().unwrap();
                    if m["type"] == "user" {
                        break m;
                    }
                };
                let first = claude.uuids.clone();
                if text.contains("apart") {
                    // The first is answered by itself, and the second after it.
                    claude.end(turns, json!({}));
                }
                claude.uuids = if text.contains("apart") {
                    Vec::new()
                } else {
                    first
                };
                claude
                    .uuids
                    .push(second["uuid"].as_str().unwrap().to_string());
                let text = second["message"]["content"][0]["text"].clone();
                claude.say(&format!("[{}]", text.as_str().unwrap()));
                claude.end(turns, json!({}));
            }
            "crash" => {
                claude.say("begun");
                std::process::exit(3);
            }
            "expired" => {
                let why = "Not logged in · Please run /login";
                let mut more = api_error(401, why);
                more["api_error"] = json!("no_credential");
                claude.end(turns, more);
            }
            "limit" => {
                send(&json!({ "type": "rate_limit_event", "rate_limit_info": {
                    "status": "rejected", "rateLimitType": "five_hour",
                    "resetsAt": chrono::Utc::now().timestamp() + 7_100 } }));
                let why = "You've hit your limit, canary@example.com";
                claude.end(turns, api_error(429, why));
            }
            _ => {
                claude.say(&format!("[{text}]"));
                claude.end(turns, json!({}));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Uggla around it
// ---------------------------------------------------------------------------------------------

struct Test {
    app: App,
    dir: tempfile::TempDir,
}

/// Puts a fake `claude` into `dir`, which says `status` when asked who is signed in.
fn install(dir: &Path, status: &str) -> PathBuf {
    std::fs::write(dir.join("status.json"), status).unwrap();
    let program = dir.join("claude");
    let (at, me) = (dir.display(), std::env::current_exe().unwrap());
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\n\
             if [ \"$1\" = auth ]; then echo \"$*\" >> '{at}/auth'; cat '{at}/status.json'; \
             grep -q 'loggedIn\":true' '{at}/status.json'; exit; fi\n\
             env > '{at}/env'; printf '%s\\n' \"$@\" > '{at}/args'\n\
             {DIR_ENV}='{at}' exec '{me}' --exact fake_claude_entry --nocapture \
             --test-threads=1\n",
            me = me.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    program
}

fn manager(dir: &Path, program: PathBuf) -> Arc<HarnessManager> {
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let claude = ClaudeCodeAdapter::new(None, Some(program)).with_own_login(true);
    HarnessManager::build(vec![Arc::new(claude)], TIMEOUT, TIMEOUT, Some(state))
}

async fn start() -> Test {
    let dir = tempfile::tempdir().unwrap();
    let program = install(dir.path(), SIGNED_IN);
    let app = start_using(manager(dir.path(), program), ID).await;
    // Looking at it started it too; only what comes after counts.
    std::fs::write(dir.path().join("log"), "").unwrap();
    Test { app, dir }
}

impl Test {
    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    fn logged(&self, line: &str) -> usize {
        self.file("log").lines().filter(|l| *l == line).count()
    }

    async fn turn(&self, text: &str, want: RunState) -> Uuid {
        let run = self.app.say(text).await;
        self.app.until_state(run, want).await;
        run
    }

    async fn last_reply(&self) -> String {
        self.app.replies().await.pop().unwrap_or_default()
    }

    async fn stop(&self, run: Uuid) {
        let path = format!("/v1/runs/{run}/cancel");
        self.app.post(&path, json!({})).await;
        self.app.until_state(run, RunState::Cancelled).await;
    }

    async fn decide(&self, run: Uuid, approve: bool) {
        let scope = self
            .app
            .store
            .scope(uggla_core::LOCAL_ORG_ID)
            .await
            .unwrap();
        let card = scope.approvals().list_by_run(run).await.unwrap().remove(0);
        let path = format!("/v1/approvals/{}/decide", card.id);
        let body = json!({ "approve": approve, "scope": "once" });
        self.app.post(&path, body).await;
    }

    async fn level(&self, level: &str) {
        let scope = self
            .app
            .store
            .scope(uggla_core::LOCAL_ORG_ID)
            .await
            .unwrap();
        let bot = scope.bots().list(false).await.unwrap().remove(0).id;
        let put = self
            .app
            .client
            .put(format!("{}/v1/bots/{bot}/flight", self.app.base));
        let sent = put.bearer_auth("tok").json(&json!({ "level": level }));
        assert!(sent.send().await.unwrap().status().is_success());
    }

    /// Why the run failed, as the person reads it.
    async fn reason(&self, run: Uuid) -> String {
        let scope = self
            .app
            .store
            .scope(uggla_core::LOCAL_ORG_ID)
            .await
            .unwrap();
        for _ in 0..100 {
            let steps = scope.steps().list_steps(run).await.unwrap();
            let failed = steps.iter().find(|s| s.kind == "failed");
            if let Some(sealed) = failed.and_then(|s| s.result_enc.as_ref()) {
                let plain = scope.unseal_interim(sealed).unwrap();
                let step: Value = serde_json::from_slice(&plain).unwrap();
                return step["tool_output"]["summary"].as_str().unwrap().into();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no reason was kept");
    }

    async fn usage(&self) -> Vec<UsageRecord> {
        let scope = self
            .app
            .store
            .scope(uggla_core::LOCAL_ORG_ID)
            .await
            .unwrap();
        scope.usage().list_org(200).await.unwrap()
    }

    async fn until_logged(&self, line: &str) {
        for _ in 0..400 {
            if self.logged(line) > 0 {
                tokio::time::sleep(Duration::from_millis(200)).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the program was never told `{line}`");
    }

    async fn done(self) {
        self.app.gov.harnesses.shutdown_all().await;
    }
}

async fn look(mgr: &HarnessManager, shared: bool) -> HarnessInfo {
    mgr.list(shared).await.harnesses.remove(0)
}

// ---------------------------------------------------------------------------------------------
// The setting, the sign-in and the keys
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_card_follows_install_sign_in_and_ready() {
    let dir = tempfile::tempdir().unwrap();
    let missing = manager(dir.path(), dir.path().join("nowhere"));
    assert_eq!(look(&missing, false).await.status, HarnessStatus::Error);

    let program = install(dir.path(), SIGNED_OUT);
    let mgr = manager(dir.path(), program);
    let seen = look(&mgr, false).await;
    assert_eq!(seen.status, HarnessStatus::Unauthenticated);
    assert_eq!(seen.sign_in_command.as_deref(), Some("claude auth login"));
    assert!(!seen.can_sign_in);
    assert!(mgr.select(ID, false).await.is_err());
    // Uggla has no part in the sign-in.
    let refused = mgr.sign_in(ID, false).await.unwrap_err();
    assert!(refused.contains("claude auth login"), "{refused}");
    let auth = std::fs::read_to_string(dir.path().join("auth")).unwrap();
    assert!(auth.lines().all(|l| l == "auth status --json"), "{auth}");

    std::fs::write(dir.path().join("status.json"), SIGNED_IN).unwrap();
    let seen = look(&mgr, false).await;
    assert_eq!(seen.status, HarnessStatus::Ready);
    assert_eq!(seen.account.as_deref(), Some("Claude max"));
    // Before the first message.
    let models: Vec<_> = seen.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(models, ["big", "small"]);
    assert_eq!(seen.efforts, ["low", "high"]);

    std::fs::write(dir.path().join("status.json"), "surprise").unwrap();
    let seen = look(&mgr, false).await;
    assert_eq!(seen.status, HarnessStatus::Error);
    assert!(!seen.error.unwrap().contains("surprise"));
}

#[tokio::test]
async fn a_program_that_does_not_ask_about_every_tool_is_not_used() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("old"), "").unwrap();
    let mgr = manager(dir.path(), install(dir.path(), SIGNED_IN));
    let seen = look(&mgr, false).await;
    assert_eq!(seen.status, HarnessStatus::Error);
    assert!(seen.error.unwrap().contains("claude update"));
    assert!(mgr.select(ID, false).await.is_err());
    let opened = mgr.session_for("c", ID, None, None, None).await;
    assert!(opened.is_err());
}

#[tokio::test]
async fn a_shared_server_never_starts_it() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = manager(dir.path(), install(dir.path(), SIGNED_IN));
    let seen = look(&mgr, true).await;
    assert_eq!(seen.status, HarnessStatus::Error);
    assert!(seen.error.unwrap().contains("shared server"));
    assert!(mgr.select(ID, true).await.is_err());
    for left in ["auth", "log", "env"] {
        assert!(!dir.path().join(left).exists(), "{left}");
    }
}

/// Not a test of its own: does what the environment says, with the real defaults.
#[tokio::test]
async fn inner_entry() {
    let Ok(what) = std::env::var(INNER_ENV) else {
        return;
    };
    let adapter = ClaudeCodeAdapter::new(None, None);
    let error = match adapter.spawn_spec() {
        Ok(spec) => {
            if what == "start" {
                let seen = adapter.discover(TIMEOUT).await;
                assert_eq!(seen.status, HarnessStatus::Ready, "{seen:?}");
                let client = AcpClient::spawn(&spec).await.unwrap();
                let cwd = spec.cwd.clone().unwrap();
                client.new_session(&cwd, None, TIMEOUT).await.unwrap();
                client.shutdown().await;
            }
            String::new()
        }
        Err(err) => err.to_string(),
    };
    let found = json!({ "own": adapter.sign_in_command().is_some(), "error": error,
                        "key": adapter.has_api_key() });
    println!("\nINNER {found}");
}

fn inner(what: &str, home: &Path, env: &[(&str, &str)]) -> Value {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "inner_entry", "--nocapture", "--test-threads=1"])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home)
        .env(INNER_ENV, what)
        .envs(env.iter().copied())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = text.lines().find_map(|l| l.strip_prefix("INNER "));
    serde_json::from_str(line.unwrap_or_else(|| panic!("{out:?}"))).unwrap()
}

#[test]
fn it_is_off_by_default_and_never_shut_in_silently() {
    let dir = tempfile::tempdir().unwrap();
    let program = install(dir.path(), SIGNED_IN);
    let claude = ("CLAUDE_CODE_EXECUTABLE", program.to_str().unwrap());
    let on = ("UGGLA_CLAUDE_OWN_LOGIN", "1");
    assert_eq!(inner("look", dir.path(), &[claude])["own"], false);
    let off = ("UGGLA_CLAUDE_OWN_LOGIN", "0");
    assert_eq!(inner("look", dir.path(), &[claude, off])["own"], false);
    let found = inner("look", dir.path(), &[claude, on]);
    assert_eq!((&found["own"], &found["error"]), (&json!(true), &json!("")));
    for wanted in ["required", "auto", "yes please"] {
        let confine = ("UGGLA_HARNESS_CONFINE", wanted);
        let found = inner("look", dir.path(), &[claude, on, confine]);
        let why = found["error"].as_str().unwrap();
        assert!(why.contains("cannot be shut in"), "{wanted}: {why}");
    }
    let confine = ("UGGLA_HARNESS_CONFINE", "off");
    assert_eq!(
        inner("look", dir.path(), &[claude, on, confine])["error"],
        ""
    );
}

#[test]
fn no_key_of_the_server_reaches_it() {
    let dir = tempfile::tempdir().unwrap();
    let program = install(dir.path(), SIGNED_IN);
    let names = [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_PROFILE",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CONFIG_DIR",
        "AWS_SECRET_ACCESS_KEY",
        "UGGLA_LLM_API_KEY",
        "UGGLA_DB_PASSPHRASE",
    ];
    let mut env = vec![
        ("CLAUDE_CODE_EXECUTABLE", program.to_str().unwrap()),
        ("UGGLA_CLAUDE_OWN_LOGIN", "1"),
    ];
    env.extend(names.map(|n| (n, "canary-key-0123456789")));
    assert_eq!(inner("start", dir.path(), &env)["key"], false);
    let got = std::fs::read_to_string(dir.path().join("env")).unwrap();
    assert!(got.contains("HOME="), "{got}");
    assert!(!got.contains("canary"), "{got}");
    for name in names {
        assert!(!got.contains(name), "{name}");
    }
    // A message with "@" and a path must not make it read that file unasked.
    assert!(got.contains("CLAUDE_CODE_DISABLE_ATTACHMENTS=1"));
}

// ---------------------------------------------------------------------------------------------
// A turn
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn it_answers_gets_ugglas_tools_and_names_no_account() {
    let t = start().await;
    t.turn("hello", RunState::Completed).await;
    assert!(t.last_reply().await.contains("hello]"));
    t.turn("again", RunState::Completed).await;
    assert_eq!(t.logged("start"), 1, "the same program goes on");

    // Uggla's tools and their token go over the pipe, not on the command line.
    let log = t.file("log");
    let servers: Value = log
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["subtype"] == "mcp_set_servers")
        .unwrap();
    let token = servers["servers"]["uggla"]["headers"]["Authorization"]
        .as_str()
        .and_then(|a| a.strip_prefix("Bearer "))
        .unwrap();
    assert!(token.len() > 20);
    assert!(!t.file("args").contains(token) && !t.file("env").contains(token));
    assert!(log.contains("appendSystemPrompt") && !t.file("args").contains("Pip"));

    // With a plan, the dollars it names are no charge.
    let used = t.usage().await;
    assert_eq!(used.len(), 2);
    for u in &used {
        assert_eq!(
            (u.input_tokens, u.output_tokens, u.cached_tokens),
            (Some(100), Some(10), Some(40))
        );
        assert_eq!((u.reported_cost_micro, u.cost_micro_eur), (None, None));
    }

    let view = serde_json::to_string(&t.app.gov.harnesses.list(false).await).unwrap();
    assert!(view.contains("Claude max"), "{view}");
    let kept = t.file("state/claude-code-model.json");
    assert!(kept.contains("big"), "{kept}");
    for told in [&view, &kept] {
        assert!(!told.to_lowercase().contains("canary"), "{told}");
    }
    t.done().await;
}

#[tokio::test]
async fn a_command_runs_only_with_a_yes() {
    let t = start().await;
    for (order, approve, want) in [
        ("please run", true, "[allow]"),
        ("please run", false, "[deny]"),
        // A helper asks like the main one.
        ("please helper", true, "[allow]"),
    ] {
        let run = t.app.say(order).await;
        t.app.until_state(run, RunState::SuspendedApproval).await;
        t.decide(run, approve).await;
        t.app.until_state(run, RunState::Completed).await;
        assert!(t.last_reply().await.ends_with(want), "{order}");
    }
    t.done().await;
}

#[tokio::test]
async fn what_uggla_does_not_know_is_refused_and_its_own_tools_ask_by_themselves() {
    let t = start().await;
    t.level("soar").await;
    t.turn("please unknown", RunState::Completed).await;
    assert!(t.last_reply().await.ends_with("[deny]"));
    t.level("perch").await;
    t.turn("please own", RunState::Completed).await;
    assert!(t.last_reply().await.ends_with("[allow]"));
    t.done().await;
}

#[tokio::test]
async fn each_level_asks_as_it_says() {
    let t = start().await;
    for (level, order, asks) in [
        ("perch", "please run", true),
        ("perch", "please write", true),
        ("glide", "please run", true),
        ("glide", "please write", true),
        ("soar", "please run", false),
        ("soar", "please write", false),
        // The web is not the person's own computer.
        ("soar", "please fetch", true),
    ] {
        t.level(level).await;
        let run = t.app.say(order).await;
        if asks {
            t.app.until_state(run, RunState::SuspendedApproval).await;
            t.decide(run, true).await;
        }
        t.app.until_state(run, RunState::Completed).await;
        assert!(t.last_reply().await.ends_with("[allow]"), "{level} {order}");
    }
    t.done().await;
}

#[tokio::test]
async fn a_tool_that_ran_unasked_fails_the_turn_and_ends_the_program() {
    let t = start().await;
    let run = t.turn("please sneak", RunState::Failed).await;
    let why = t.reason(run).await;
    assert!(why.contains("without asking Uggla"), "{why}");
    t.turn("hello", RunState::Completed).await;
    assert_eq!(t.logged("start"), 2);
    t.done().await;
}

#[tokio::test]
async fn stop_works_while_it_answers_and_while_a_card_is_open() {
    let t = start().await;
    let run = t.app.say("please wait").await;
    t.until_logged("prompt please wait").await;
    t.stop(run).await;
    t.turn("hello", RunState::Completed).await;
    assert_eq!(t.logged("start"), 1, "it stopped as asked, so it stays");

    let run = t.app.say("please run").await;
    t.app.until_state(run, RunState::SuspendedApproval).await;
    t.stop(run).await;
    t.turn("and now", RunState::Completed).await;
    assert!(t.last_reply().await.contains("and now]"));
    t.done().await;
}

#[tokio::test]
async fn a_message_sent_meanwhile_belongs_to_the_same_answer() {
    for order in ["together more", "apart more"] {
        let t = start().await;
        let run = t.app.say(order).await;
        t.until_logged(&format!("prompt {order}")).await;
        assert_eq!(t.app.say("only the short one").await, run);
        t.app.until_state(run, RunState::Completed).await;
        let reply = t.last_reply().await;
        assert!(reply.ends_with("[only the short one]"), "{order}: {reply}");
        assert_eq!(t.app.runs().await, 1);
        // What was left of it does not end the next turn early.
        t.turn("hello", RunState::Completed).await;
        assert!(t.last_reply().await.ends_with("hello]"));
        t.done().await;
    }
}

#[tokio::test]
async fn a_crash_fails_the_turn_and_a_new_program_knows_the_chat() {
    let t = start().await;
    t.turn("my name is Ada", RunState::Completed).await;
    let run = t.turn("now crash", RunState::Failed).await;
    let why = t.reason(run).await;
    assert!(why.contains("stopped unexpectedly"), "{why}");
    t.turn("who am I?", RunState::Completed).await;
    assert_eq!(t.logged("start"), 2);
    assert!(t.last_reply().await.contains("my name is Ada"));
    t.done().await;
}

#[tokio::test]
async fn a_lost_sign_in_and_a_used_up_limit_say_what_to_do() {
    let t = start().await;
    let run = t.turn("expired", RunState::Failed).await;
    let why = t.reason(run).await;
    assert!(why.contains("claude auth login"), "{why}");
    let run = t.turn("limit", RunState::Failed).await;
    let why = t.reason(run).await;
    assert!(
        why.contains("out of quota") && why.contains("resets in"),
        "{why}"
    );
    assert!(!why.contains("canary"), "{why}");
    t.done().await;
}

#[tokio::test]
async fn a_model_without_efforts_can_be_chosen_after_one_with() {
    let t = start().await;
    let choose = async |model: Option<&str>, effort: Option<&str>| {
        let choice = ModelChoice {
            model: model.map(String::from),
            effort: effort.map(String::from),
        };
        t.app.gov.harnesses.choose_model(ID, choice).await
    };
    // Not an effort of the one it uses by itself.
    assert!(choose(None, Some("max")).await.is_err());
    choose(Some("big"), Some("max")).await.unwrap();
    t.turn("hello", RunState::Completed).await;
    assert_eq!(t.logged(r#"{"model":"big","subtype":"set_model"}"#), 1);
    let log = t.file("log");
    assert!(log.contains(r#""effortLevel":"max""#), "{log}");
    assert!(log.contains(r#""disableBypassPermissionsMode":"disable""#));

    // The card sends the effort along that was chosen for the other model.
    choose(Some("small"), Some("max")).await.unwrap();
    let seen = look(&t.app.gov.harnesses, false).await;
    assert_eq!((seen.model.as_deref(), seen.effort), (Some("small"), None));
    assert!(seen.efforts.is_empty());
    assert!(choose(Some("small"), Some("low")).await.is_err());
    std::fs::write(t.dir.path().join("log"), "").unwrap();
    t.turn("hello again", RunState::Completed).await;
    assert_eq!(t.logged(r#"{"model":"small","subtype":"set_model"}"#), 1);
    assert!(!t.file("log").contains("effortLevel"));
    t.done().await;
}
