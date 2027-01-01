//! What happens when a harness program dies, does not stop, sits idle, is refused by its provider
//! or is not where it is looked for: through the real router, with a fake agent.
//!
//! The fake agent is this same test binary, started again (see `tests/harness_acp.rs`). It speaks
//! ACP as Claude Code's adapter or as Antigravity, and does what the last word of the prompt says.
//! No test starts the real programs or uses a key.

mod harness_app;

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use harness_app::{App, start_with};
use serde_json::{Value, json};
use uggla_agent::harness::acp::{
    AcpAuthMethod, AcpClient, AcpError, AcpEvent, AcpSpawnSpec, Dialect, ModelChoice,
};
use uggla_agent::harness::antigravity::AntigravityAdapter;
use uggla_agent::harness::claude_code::ClaudeCodeAdapter;
#[cfg(target_os = "linux")]
use uggla_agent::harness::confine;
use uggla_agent::harness::confine::Confine;
use uggla_agent::harness::{HarnessAdapter, HarnessDiscovery, HarnessManager, discover_via_acp};
use uggla_store::{RunState, Store, UsageRecord};
use uuid::Uuid;

const AGENT_ENV: &str = "UGGLA_TEST_FAKE_AGENT";
const LOG_ENV: &str = "UGGLA_TEST_FAKE_LOG";
const LOOKUP_ENV: &str = "UGGLA_TEST_LOOKUP";
const KEY: &str = "sk-ant-canary-0123456789";
const TIMEOUT: Duration = Duration::from_secs(20);
const IDLE: Duration = Duration::from_secs(300);

// ---------------------------------------------------------------------------------------------
// The fake agent
// ---------------------------------------------------------------------------------------------

struct Agent {
    /// The permission mode of its session, and how it takes a request to change it.
    mode: Option<String>,
    set: String,
    claude: bool,
    lines: std::io::Lines<std::io::StdinLock<'static>>,
}

impl Agent {
    fn next(&mut self) -> Option<Value> {
        loop {
            if let Ok(v) = serde_json::from_str(&self.lines.next()?.ok()?) {
                return Some(v);
            }
        }
    }

    fn until_cancelled(&mut self) {
        while self.next().is_some_and(|m| m["method"] != "session/cancel") {}
    }

    fn options(&self) -> Value {
        match &self.mode {
            Some(mode) => json!([{ "id": "mode", "currentValue": mode },
                                 { "id": "model", "currentValue": "claude-fake-1",
                                   "options": [{ "value": "claude-fake-1" },
                                               { "value": "claude-fake-2" }] }]),
            None => json!([]),
        }
    }
}

fn send(v: &Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn ok(id: &Value, result: Value) {
    send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

fn fail(id: &Value, code: i64, message: &str, data: Value) {
    send(&json!({ "jsonrpc": "2.0", "id": id,
                  "error": { "code": code, "message": message, "data": data } }));
}

fn update(update: Value) {
    send(&json!({ "jsonrpc": "2.0", "method": "session/update",
                  "params": { "sessionId": "s", "update": update } }));
}

fn chunk(text: &str) {
    update(json!({ "sessionUpdate": "agent_message_chunk",
                   "content": { "type": "text", "text": text } }));
}

fn log(line: &str) {
    let path = std::env::var(LOG_ENV).unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .unwrap();
    writeln!(file, "{line}").unwrap();
}

/// Starts a command that loses its parent and, on Linux, leaves the process group, and one that
/// does not. Both carry `mark` in their command line.
#[allow(clippy::zombie_processes)] // Leaving them behind is the point.
fn start_children(mark: &str) {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "leave=$(command -v setsid); ($leave sh -c 'sleep 300; : {mark}' &) ; \
             sleep 300; : {mark}"
        ))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
}

/// Not a test of its own: does nothing unless the environment says to be the fake agent.
#[test]
fn fake_agent_entry() {
    let Ok(kind) = std::env::var(AGENT_ENV) else {
        return;
    };
    println!();
    log("start");
    let mut kind = kind.split(',');
    let mut agent = Agent {
        claude: kind.next() == Some("claude"),
        mode: kind.next().filter(|m| *m != "none").map(String::from),
        set: kind.next().unwrap_or("works").into(),
        lines: std::io::stdin().lock().lines(),
    };
    let mut gone = false;
    let mut turns = 0u64;
    while let Some(m) = agent.next() {
        let id = m["id"].clone();
        match m["method"].as_str().unwrap_or("") {
            "initialize"
                if Path::new(&std::env::var(LOG_ENV).unwrap())
                    .with_file_name("broken")
                    .exists() =>
            {
                std::process::exit(1)
            }
            "initialize" => ok(&id, json!({ "protocolVersion": 1 })),
            "session/new" => {
                let options = agent.options();
                ok(&id, json!({ "sessionId": "s", "configOptions": options }));
            }
            "session/set_config_option" => {
                log(&format!("option {}", m["params"]["value"]));
                if m["params"]["configId"] == "model" {
                    // Another model brings another mode with it.
                    agent.mode = Some("auto".into());
                } else if agent.set == "works" {
                    agent.mode = m["params"]["value"].as_str().map(String::from);
                }
                // The real one may leave the old value in place without an error.
                ok(&id, json!({ "configOptions": agent.options() }));
            }
            "session/set_mode" => {
                log(&format!("mode {}", m["params"]["modeId"]));
                if agent.set == "old" {
                    agent.mode = m["params"]["modeId"].as_str().map(String::from);
                    update(json!({ "sessionUpdate": "current_mode_update",
                                   "currentModeId": agent.mode }));
                }
                ok(&id, json!({}));
            }
            "session/prompt" => {
                log("prompt");
                let text = m["params"]["prompt"][0]["text"].as_str().unwrap_or("");
                let mut words = text.split_whitespace().rev();
                let last = words.next().unwrap_or("").to_string();
                let (order, mark) = last.split_once('=').unwrap_or((&last, ""));
                if gone {
                    fail(&id, -32002, "Resource not found: s", json!({ "uri": "s" }));
                    continue;
                }
                turns += 1;
                match order {
                    "crash" => {
                        chunk("begun");
                        std::process::exit(3);
                    }
                    "leave" => {
                        chunk("bye");
                        ok(&id, json!({ "stopReason": "end_turn" }));
                        std::thread::sleep(Duration::from_millis(100));
                        std::process::exit(0);
                    }
                    "lose" => {
                        gone = true;
                        fail(
                            &id,
                            -32603,
                            "The Claude Agent process exited unexpectedly. Please start a new \
                             session.",
                            Value::Null,
                        );
                    }
                    "hang" => {
                        chunk("begun");
                        while agent.next().is_some() {}
                    }
                    "wait" => {
                        chunk("begun");
                        agent.until_cancelled();
                        ok(&id, json!({ "stopReason": "cancelled" }));
                    }
                    "slow" => {
                        std::thread::sleep(Duration::from_millis(1_500));
                        chunk("slowly");
                        ok(&id, json!({ "stopReason": "end_turn" }));
                    }
                    "children" | "ask" | "askcrash" => {
                        start_children(mark);
                        if order != "children" {
                            send(&json!({ "jsonrpc": "2.0", "id": 900,
                                "method": "session/request_permission",
                                "params": { "sessionId": "s",
                                    "toolCall": { "toolCallId": "t", "title": "Run it",
                                                  "kind": "execute" },
                                    "options": [
                                        { "optionId": "y", "kind": "allow_once", "name": "Yes" },
                                        { "optionId": "n", "kind": "reject_once", "name": "No" }
                                    ] } }));
                        }
                        chunk("begun");
                        if order == "askcrash" {
                            std::thread::sleep(Duration::from_secs(2));
                            std::process::exit(3);
                        }
                        agent.until_cancelled();
                        // It says that it stopped, and leaves its commands running.
                        ok(&id, json!({ "stopReason": "cancelled" }));
                    }
                    "used" | "usedcrash" => {
                        // Each turn: 100 in, 40 of them cached, 10 out, 0.0125.
                        if agent.claude {
                            for part in [turns * 2 - 1, turns * 2] {
                                update(json!({ "sessionUpdate": "usage_update", "used": 1,
                                    "size": 2,
                                    "cost": { "amount": part as f64 * 0.00625,
                                              "currency": "USD" },
                                    "cumulativeUsage": {
                                        "inputTokens": part * 50, "outputTokens": part * 5,
                                        "cachedReadTokens": part * 20, "cachedWriteTokens": 0,
                                        "totalTokens": part * 55 } }));
                            }
                        } else {
                            update(json!({ "sessionUpdate": "usage_update", "used": 1,
                                "size": 2, "_meta": { "antigravity": { "turnUsage": {
                                    "inputTokens": 100, "outputTokens": 10,
                                    "cachedReadTokens": 40, "totalTokens": 110 } } } }));
                        }
                        chunk("counted");
                        if order == "usedcrash" {
                            std::process::exit(3);
                        }
                        ok(
                            &id,
                            json!({ "stopReason": "end_turn",
                            "usage": { "inputTokens": 60, "outputTokens": 10,
                                       "cachedReadTokens": 40, "cachedWriteTokens": 0,
                                       "totalTokens": 110 } }),
                        );
                    }
                    "badkey" => fail(
                        &id,
                        -32603,
                        &format!("Failed to authenticate. API Error: 401 invalid key {KEY}"),
                        json!({ "errorKind": "authentication_failed", "key": KEY }),
                    ),
                    "forbidden" => fail(
                        &id,
                        -32603,
                        "403 Forbidden",
                        json!({ "details": "PERMISSION_DENIED: not for this account" }),
                    ),
                    "limit" => fail(
                        &id,
                        -32603,
                        "API Error: 429 Too Many Requests",
                        json!({ "errorKind": "rate_limit" }),
                    ),
                    "soon" => {
                        let at = chrono::Utc::now().timestamp();
                        fail(
                            &id,
                            -32603,
                            "Rate limited",
                            json!({ "errorKind": "rate_limit",
                                    "rateLimit": { "resetsAt": at } }),
                        );
                    }
                    "attempts" => {
                        // It goes on by itself, for as long as it is let.
                        for n in 1..u32::MAX {
                            eprintln!("API error (attempt {n}): 503 from the provider");
                            log("attempt");
                            std::thread::sleep(Duration::from_millis(400));
                        }
                    }
                    "essay" => {
                        // An answer about such errors, and a log line that is not about any.
                        eprintln!("read 403 files");
                        chunk("When you see PERMISSION_DENIED or ");
                        chunk("API error (attempt 3), wait.");
                        ok(&id, json!({ "stopReason": "end_turn" }));
                    }
                    "notice" => {
                        chunk("API error (attempt 1): quota");
                        ok(&id, json!({ "stopReason": "end_turn" }));
                    }
                    _ => {
                        chunk(&format!("[{text}]"));
                        ok(&id, json!({ "stopReason": "end_turn" }));
                    }
                }
            }
            _ if id.is_null() => {}
            _ => ok(&id, json!({})),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Uggla around it
// ---------------------------------------------------------------------------------------------

struct Fake {
    kind: String,
    dir: PathBuf,
    confined: bool,
}

impl Fake {
    fn new(kind: &str, dir: &Path) -> Self {
        Self {
            kind: kind.into(),
            dir: dir.into(),
            confined: false,
        }
    }

    fn claude(&self) -> bool {
        self.kind.starts_with("claude")
    }
}

#[async_trait]
impl HarnessAdapter for Fake {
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
        true
    }
    fn can_choose_model(&self) -> bool {
        true
    }
    fn spawn_spec(&self) -> Result<AcpSpawnSpec, AcpError> {
        let program = std::env::current_exe().unwrap();
        Ok(AcpSpawnSpec {
            args: [
                "--exact",
                "fake_agent_entry",
                "--nocapture",
                "--test-threads=1",
            ]
            .map(String::from)
            .to_vec(),
            env: vec![
                (AGENT_ENV.into(), self.kind.clone()),
                (LOG_ENV.into(), self.dir.join("log").display().to_string()),
                ("ANTHROPIC_API_KEY".into(), KEY.into()),
            ],
            dialect: if self.claude() {
                Dialect::Claude
            } else {
                Dialect::Acp
            },
            confine: self.confined.then(|| Confine {
                writable: vec![self.dir.clone()],
                readable: vec![program.clone()],
                ..Confine::default()
            }),
            program,
            cwd: None,
        })
    }
    async fn discover(&self, timeout: Duration) -> HarnessDiscovery {
        discover_via_acp(self.spawn_spec(), timeout, "").await
    }
    fn sign_in_method(&self, _: bool, _: &[AcpAuthMethod]) -> Result<String, String> {
        Ok("device".into())
    }
    fn sign_in_advice(&self) -> String {
        if self.claude() {
            ClaudeCodeAdapter::new(None, None).sign_in_advice()
        } else {
            AntigravityAdapter::new(None).sign_in_advice()
        }
    }
    fn keeps_retrying(&self) -> bool {
        !self.claude() && AntigravityAdapter::new(None).keeps_retrying()
    }
}

/// How the fake agent starts out: Claude Code asking, and Antigravity.
const BOTH: [&str; 2] = ["claude,default", "agy"];

struct Test {
    app: App,
    dir: tempfile::TempDir,
}

async fn start(kind: &str) -> Test {
    start_as(kind, false, IDLE).await
}

async fn start_as(kind: &str, confined: bool, idle: Duration) -> Test {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(kind, &dir.path().canonicalize().unwrap());
    fake.confined = confined;
    let state = dir.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let harnesses = HarnessManager::build(vec![Arc::new(fake)], TIMEOUT, idle, Some(state));
    let app = start_with(harnesses).await;
    // Choosing it started it to look whether it works; only what comes after counts.
    std::fs::write(dir.path().join("log"), "").unwrap();
    Test { app, dir }
}

impl Test {
    fn logged(&self, line: &str) -> usize {
        std::fs::read_to_string(self.dir.path().join("log"))
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == line)
            .count()
    }

    /// Sends `text` and waits for the run to end like `want`.
    async fn turn(&self, text: &str, want: RunState) -> Uuid {
        let run = self.app.say(text).await;
        self.app.until_state(run, want).await;
        run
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
            if let Some(sealed) = steps
                .iter()
                .find(|s| s.kind == "failed")
                .and_then(|s| s.result_enc.as_ref())
            {
                let plain = scope.unseal_interim(sealed).unwrap();
                let step: Value = serde_json::from_slice(&plain).unwrap();
                return step["tool_output"]["summary"].as_str().unwrap().into();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no reason was kept");
    }

    /// Waits until the fake agent has done its part of a turn it does not end by itself.
    async fn until_prompted(&self, prompts: usize) {
        for _ in 0..400 {
            if self.logged("prompt") >= prompts {
                tokio::time::sleep(Duration::from_millis(300)).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the agent got no prompt");
    }

    async fn stop(&self, run: Uuid) {
        self.app
            .post(&format!("/v1/runs/{run}/cancel"), json!({}))
            .await;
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

    async fn last_reply(&self) -> String {
        self.app.replies().await.pop().unwrap_or_default()
    }
}

/// How many processes have `mark` in their command line.
#[cfg(unix)]
fn running(mark: &str) -> usize {
    let out = std::process::Command::new("ps")
        .args(["-axww", "-o", "command="])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.contains(mark))
        .count()
}

#[cfg(unix)]
async fn until_running(mark: &str, ok: impl Fn(usize) -> bool, within: Duration) {
    let end = Instant::now() + within;
    while !ok(running(mark)) {
        assert!(
            Instant::now() < end,
            "{} processes still run",
            running(mark)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---------------------------------------------------------------------------------------------
// A program that dies
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_crash_fails_the_turn_and_the_next_message_starts_a_new_program_that_knows_the_chat() {
    for kind in BOTH {
        let t = start(kind).await;
        t.turn("my name is Ada", RunState::Completed).await;
        let run = t.turn("delete it, then crash", RunState::Failed).await;
        let why = t.reason(run).await;
        assert!(why.contains("Mocky stopped unexpectedly"), "{kind}: {why}");
        assert_eq!(t.app.runs().await, 2, "nothing is sent again by itself");
        assert_eq!(t.logged("start"), 1, "{kind}");

        t.turn("who am I?", RunState::Completed).await;
        assert_eq!(t.logged("start"), 2, "{kind}: a new program");
        let got = t.last_reply().await;
        assert!(got.contains("Person: my name is Ada"), "{kind}: {got}");
        // What may be half done is told as such, not simply asked again.
        let (before, new) = got
            .split_once("The person's new message:\n\nwho am I?")
            .unwrap();
        assert!(
            before.contains("part of it may be done") && before.contains("delete it, then crash"),
            "{kind}: {got}"
        );
        assert_eq!(new, "]");
        t.app.gov.harnesses.shutdown_all().await;
    }
}

#[tokio::test]
async fn a_program_that_died_between_two_turns_is_replaced_without_a_failed_turn() {
    for kind in BOTH {
        let t = start(kind).await;
        t.turn("leave", RunState::Completed).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        t.turn("still there?", RunState::Completed).await;
        assert_eq!(t.logged("start"), 2, "{kind}");
        assert!(t.last_reply().await.contains("still there?"));
        t.app.gov.harnesses.shutdown_all().await;
    }
}

#[tokio::test]
async fn a_coding_agent_that_died_inside_its_adapter_is_replaced_too() {
    let t = start("claude,default").await;
    let run = t.turn("lose", RunState::Failed).await;
    let why = t.reason(run).await;
    assert!(why.contains("Mocky stopped unexpectedly"), "{why}");
    t.turn("carry on", RunState::Completed).await;
    assert_eq!(t.logged("start"), 2);
    t.app.gov.harnesses.shutdown_all().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_crash_while_a_card_is_open_ends_the_turn_and_what_the_program_started() {
    for kind in BOTH {
        let t = start(kind).await;
        let mark = Uuid::new_v4().to_string();
        let run = t.app.say(&format!("askcrash={mark}")).await;
        t.app.until_state(run, RunState::SuspendedApproval).await;
        until_running(&mark, |n| n > 1, TIMEOUT).await;
        t.app.until_state(run, RunState::Failed).await;
        until_running(&mark, |n| n == 0, Duration::from_secs(3)).await;
        t.turn("hello again", RunState::Completed).await;
        t.app.gov.harnesses.shutdown_all().await;
    }
}

// ---------------------------------------------------------------------------------------------
// Stop
// ---------------------------------------------------------------------------------------------

#[cfg(unix)]
async fn stop_ends_everything(kind: &str, confined: bool, order: &str) {
    let t = start_as(kind, confined, IDLE).await;
    let other = start(kind).await;
    let (mark, others) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let bystander = other.app.say(&format!("children={others}")).await;
    until_running(&others, |n| n > 1, TIMEOUT).await;
    let bystanders = running(&others);

    let run = t.app.say(&format!("{order}={mark}")).await;
    if order == "ask" {
        t.app.until_state(run, RunState::SuspendedApproval).await;
    }
    until_running(&mark, |n| n > 1, TIMEOUT).await;
    t.stop(run).await;
    t.app.until_state(run, RunState::Cancelled).await;
    // The person can write again at once; it waits for the stopped turn to be cleared away.
    t.turn("and now?", RunState::Completed).await;
    assert_eq!(running(&mark), 0, "{kind} {confined} {order}");
    assert_eq!(t.logged("start"), 2);
    // What was stopped is told as such, and is not part of what is asked now.
    let got = t.last_reply().await;
    let (earlier, new) = got.split_once("The person's new message:").unwrap();
    assert!(
        earlier.contains(&mark) && earlier.contains("The person stopped this"),
        "{got}"
    );
    assert!(new.contains("and now?") && !new.contains(&mark), "{got}");
    assert_eq!(
        running(&others),
        bystanders,
        "another conversation's were touched"
    );
    other.stop(bystander).await;
    until_running(&others, |n| n == 0, Duration::from_secs(8)).await;
}

#[cfg(unix)]
#[tokio::test]
async fn stop_ends_what_an_unconfined_program_started() {
    tokio::join!(
        stop_ends_everything("claude,default", false, "children"),
        stop_ends_everything("agy", false, "children"),
    );
}

#[cfg(unix)]
#[tokio::test]
async fn stop_works_while_a_card_is_open() {
    tokio::join!(
        stop_ends_everything("claude,default", false, "ask"),
        stop_ends_everything("agy", false, "ask"),
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stop_ends_what_a_confined_program_started() {
    if confine::available() != confine::Confinement::Bubblewrap {
        eprintln!("skipped: bwrap does not work here");
        return;
    }
    tokio::join!(
        stop_ends_everything("claude,default", true, "children"),
        stop_ends_everything("agy", true, "ask"),
    );
}

#[tokio::test]
async fn a_program_that_ignores_stop_is_ended_within_seconds() {
    for kind in BOTH {
        let t = start(kind).await;
        let run = t.app.say("hang").await;
        t.until_prompted(1).await;
        let began = Instant::now();
        t.stop(run).await;
        t.turn("hello", RunState::Completed).await;
        assert!(
            began.elapsed() < Duration::from_secs(8),
            "{:?}",
            began.elapsed()
        );
        assert_eq!(t.logged("start"), 2, "{kind}");
        t.app.gov.harnesses.shutdown_all().await;
    }
}

#[tokio::test]
async fn a_program_that_stops_as_asked_keeps_its_session() {
    for kind in BOTH {
        let t = start(kind).await;
        let run = t.app.say("wait").await;
        t.until_prompted(1).await;
        t.stop(run).await;
        t.turn("hello", RunState::Completed).await;
        assert_eq!(t.logged("start"), 1, "{kind}: nothing was left to end");
        t.app.gov.harnesses.shutdown_all().await;
    }
}

// ---------------------------------------------------------------------------------------------
// Permission mode
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn claude_is_put_in_the_mode_that_asks_before_its_first_prompt() {
    // How the session starts, how it takes a change, and what it was asked.
    for (kind, options, modes) in [
        ("claude,default", 0, 0),
        ("claude,auto", 1, 0),
        ("claude,none", 1, 0),
        // It refuses the setting without a word, and takes the older request.
        ("claude,acceptEdits,old", 1, 1),
    ] {
        let t = start(kind).await;
        t.turn("hello", RunState::Completed).await;
        assert_eq!(t.logged("option \"default\""), options, "{kind}");
        assert_eq!(t.logged("mode \"default\""), modes, "{kind}");
        let log = std::fs::read_to_string(t.dir.path().join("log")).unwrap();
        assert_eq!(log.lines().last(), Some("prompt"), "{kind}: set before it");
        t.app.gov.harnesses.shutdown_all().await;
    }
}

#[tokio::test]
async fn claude_asks_first_also_after_another_model_was_chosen() {
    let t = start("claude,default").await;
    t.turn("hello", RunState::Completed).await;
    let choice = ModelChoice {
        model: Some("claude-fake-2".into()),
        effort: None,
    };
    t.app
        .gov
        .harnesses
        .choose_model("mock", choice)
        .await
        .unwrap();
    t.turn("hello again", RunState::Completed).await;
    let log = std::fs::read_to_string(t.dir.path().join("log")).unwrap();
    let last: Vec<_> = log.lines().rev().take(3).collect();
    assert_eq!(
        last,
        ["prompt", "option \"default\"", "option \"claude-fake-2\""]
    );
    t.app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn claude_gets_no_prompt_when_it_can_not_be_put_in_that_mode() {
    for kind in ["claude,bypassPermissions,never", "claude,none,never"] {
        let t = start(kind).await;
        let run = t.turn("hello", RunState::Failed).await;
        let why = t.reason(run).await;
        assert!(why.contains("mode that asks before each edit"), "{why}");
        assert_eq!(t.logged("prompt"), 0, "{kind}");
        t.app.gov.harnesses.shutdown_all().await;
    }
}

// ---------------------------------------------------------------------------------------------
// Idle programs and the end of the server
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn idle_programs_are_ended_and_answering_ones_are_not() {
    for kind in BOTH {
        let t = start_as(kind, false, Duration::from_secs(1)).await;
        let mgr = Arc::clone(&t.app.gov.harnesses);
        let reaping = tokio::spawn(async move { mgr.reap_forever().await });
        // Longer than a program may be idle.
        t.turn("slow", RunState::Completed).await;
        t.turn("hello", RunState::Completed).await;
        assert_eq!(
            t.logged("start"),
            1,
            "{kind}: idle only since the turn ended"
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
        t.turn("back again", RunState::Completed).await;
        assert_eq!(t.logged("start"), 2, "{kind}: ended meanwhile");
        assert!(
            t.last_reply()
                .await
                .contains("Earlier in this conversation")
        );
        reaping.abort();
        t.app.gov.harnesses.shutdown_all().await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_stopping_server_ends_every_program_and_starts_no_other() {
    for kind in BOTH {
        let t = start(kind).await;
        let mark = Uuid::new_v4().to_string();
        t.app.say(&format!("children={mark}")).await;
        until_running(&mark, |n| n > 1, TIMEOUT).await;
        t.app.gov.harnesses.stop().await;
        assert_eq!(running(&mark), 0, "{kind}");
        let refused = t
            .app
            .gov
            .harnesses
            .session_for("c", "mock", None, None, None);
        assert!(refused.await.is_err());
        assert_eq!(t.logged("start"), 1);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_dropped_client_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let client = AcpClient::spawn(&Fake::new("agy", dir.path()).spawn_spec().unwrap())
        .await
        .unwrap();
    client.initialize(TIMEOUT).await.unwrap();
    let mark = Uuid::new_v4().to_string();
    let prompt = format!("children={mark}");
    let _ = client.prompt("s", &prompt, Duration::from_secs(1)).await;
    until_running(&mark, |n| n > 1, TIMEOUT).await;
    drop(client);
    until_running(&mark, |n| n == 0, Duration::from_secs(5)).await;
}

// ---------------------------------------------------------------------------------------------
// Usage
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn each_turn_is_counted_once_with_its_cost() {
    for kind in BOTH {
        let t = start(kind).await;
        t.turn("used", RunState::Completed).await;
        t.turn("used", RunState::Completed).await;
        // Paid for, although it failed.
        let last = t.turn("usedcrash", RunState::Failed).await;
        t.turn("hello", RunState::Completed).await;
        let used = t.usage().await;
        assert_eq!(used.len(), 3, "{kind}: {used:?}");
        for u in &used {
            assert_eq!(
                (u.input_tokens, u.output_tokens, u.cached_tokens),
                (Some(100), Some(10), Some(40)),
                "{kind}"
            );
            assert_eq!(u.provider, "mock");
            assert_eq!(u.figure_kind, "provider_reported");
            // Dollars are never passed off as euros.
            assert_eq!(u.cost_micro_eur, None);
            if kind == "agy" {
                assert_eq!(u.reported_cost_micro, None);
            } else {
                assert_eq!(u.reported_cost_micro, Some(12_500));
                assert_eq!(u.reported_currency.as_deref(), Some("USD"));
                assert_eq!(u.model, "claude-fake-1");
            }
        }
        assert_eq!(used[2].run_id, Some(last));
        t.app.gov.harnesses.shutdown_all().await;
    }
}

// ---------------------------------------------------------------------------------------------
// Refusals of the provider
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn a_refused_key_says_what_to_do_and_never_shows_the_key() {
    let t = start("claude,default").await;
    for order in ["badkey", "forbidden"] {
        let run = t.turn(order, RunState::Failed).await;
        let why = t.reason(run).await;
        assert!(why.contains("ANTHROPIC_API_KEY"), "{order}: {why}");
        assert!(!why.contains(KEY) && !why.contains("canary"), "{why}");
    }
    assert_eq!(t.logged("prompt"), 2, "neither was tried again");
    t.app.gov.harnesses.shutdown_all().await;

    let agy = start("agy").await;
    let run = agy.turn("badkey", RunState::Failed).await;
    let why = agy.reason(run).await;
    assert!(why.contains("Settings → Models"), "{why}");
    agy.app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn an_error_never_carries_the_key_to_the_log_or_the_chat() {
    let dir = tempfile::tempdir().unwrap();
    let spec = Fake::new("claude,default", dir.path())
        .spawn_spec()
        .unwrap();
    let client = AcpClient::spawn(&spec).await.unwrap();
    client.initialize(TIMEOUT).await.unwrap();
    client.new_session(dir.path(), None, TIMEOUT).await.unwrap();
    let err = client.prompt("s", "badkey", TIMEOUT).await.unwrap_err();
    assert!(err.to_string().contains("invalid key [key]"), "{err}");
    assert!(!format!("{err:?}").contains(KEY), "{err:?}");
    client.shutdown().await;
}

#[tokio::test]
async fn rate_limits_are_waited_for_only_so_often() {
    let t = start("claude,default").await;
    let run = t.turn("soon", RunState::Failed).await;
    let why = t.reason(run).await;
    assert!(why.contains("has reached a rate limit"), "{why}");
    assert_eq!(t.logged("prompt"), 4, "once, and after three waits");
    t.app.gov.harnesses.shutdown_all().await;

    // Without a time it is not tried again.
    let t = start("claude,default").await;
    let run = t.turn("limit", RunState::Failed).await;
    let why = t.reason(run).await;
    assert!(
        why.contains("rate limit") && why.contains("stopped trying"),
        "{why}"
    );
    assert_eq!(t.logged("prompt"), 1);
    t.app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn antigravity_is_ended_when_it_goes_on_asking_and_stays_off_for_a_while() {
    let t = start("agy").await;
    let run = t.turn("attempts", RunState::Failed).await;
    let why = t.reason(run).await;
    assert!(
        why.contains("Uggla stopped Mocky") && why.contains("attempt 1"),
        "{why}"
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(t.logged("attempt") <= 3, "it was ended at once");

    // Not started again by the next message, nor by a server that was restarted.
    let run = t.turn("hello", RunState::Failed).await;
    let why = t.reason(run).await;
    assert!(why.contains("paused for another"), "{why}");
    assert_eq!(t.logged("start"), 1);
    let dir = t.dir.path().canonicalize().unwrap();
    let restarted = || {
        HarnessManager::build(
            vec![Arc::new(Fake::new("agy", &dir))],
            TIMEOUT,
            IDLE,
            Some(dir.join("state")),
        )
    };
    let refused = restarted().session_for("c", "mock", None, None, None).await;
    match refused.err() {
        Some(AcpError::Paused { left, why }) => {
            assert!(left > Duration::from_secs(40) && left <= Duration::from_secs(60));
            assert!(why.contains("attempt 1"), "{why}");
        }
        other => panic!("{other:?}"),
    }

    // Its time is over.
    let file = dir.join("state/mock-pause.json");
    let mut pause: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    pause["until"] = json!(chrono::Utc::now() - chrono::Duration::seconds(1));
    std::fs::write(&file, pause.to_string()).unwrap();
    let mgr = restarted();
    mgr.session_for("c", "mock", None, None, None)
        .await
        .unwrap();
    assert!(!file.exists());
    mgr.stop().await;
}

#[tokio::test]
async fn a_message_the_agent_never_got_is_handed_over_as_new() {
    for kind in BOTH {
        let t = start(kind).await;
        t.turn("first crash", RunState::Failed).await;
        std::fs::write(t.dir.path().join("broken"), "").unwrap();
        let run = t.turn("water the plants", RunState::Failed).await;
        let why = t.reason(run).await;
        assert!(why.contains("Could not start Mocky"), "{why}");
        std::fs::remove_file(t.dir.path().join("broken")).unwrap();
        t.turn("and the garden", RunState::Completed).await;
        let got = t.last_reply().await;
        let (begun, new) = got.split_once("The person's new message:").unwrap();
        assert!(
            begun.contains("first crash") && !begun.contains("water"),
            "{got}"
        );
        assert!(new.contains("water the plants\n\nand the garden"), "{got}");
        t.app.gov.harnesses.shutdown_all().await;
    }
}

#[tokio::test]
async fn antigravity_is_paused_by_a_403_and_by_a_second_limit_without_an_end() {
    let t = start("agy").await;
    t.turn("forbidden", RunState::Failed).await;
    let run = t.turn("hello", RunState::Failed).await;
    assert!(t.reason(run).await.contains("paused for another"));

    let t = start("agy").await;
    let first = t.turn("limit", RunState::Failed).await;
    assert!(t.reason(first).await.contains("stopped trying"));
    tokio::time::sleep(Duration::from_millis(600)).await;
    let second = t.turn("limit", RunState::Failed).await;
    assert!(t.reason(second).await.contains("Uggla stopped Mocky"));

    // A turn that went well in between starts the count anew.
    let t = start("agy").await;
    t.turn("limit", RunState::Failed).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    t.turn("hello", RunState::Completed).await;
    let again = t.turn("limit", RunState::Failed).await;
    assert!(t.reason(again).await.contains("stopped trying"));
    t.app.gov.harnesses.shutdown_all().await;
}

#[tokio::test]
async fn an_answer_about_such_errors_stops_nothing() {
    for kind in BOTH {
        let t = start(kind).await;
        t.turn("essay", RunState::Completed).await;
        t.turn("hello", RunState::Completed).await;
        assert_eq!(t.logged("start"), 1, "{kind}");
        t.app.gov.harnesses.shutdown_all().await;
    }
}

#[tokio::test]
async fn only_a_notice_of_the_provider_is_passed_on_as_one() {
    let dir = tempfile::tempdir().unwrap();
    let client = AcpClient::spawn(&Fake::new("agy", dir.path()).spawn_spec().unwrap())
        .await
        .unwrap();
    client.initialize(TIMEOUT).await.unwrap();
    let mut events = client.take_events().await.unwrap();
    client.prompt("s", "essay", TIMEOUT).await.unwrap();
    let mut text = String::new();
    let mut troubles = 0;
    while let Ok(ev) = events.try_recv() {
        match ev {
            AcpEvent::TextDelta { text: t } => text.push_str(&t),
            AcpEvent::ProviderTrouble { .. } => troubles += 1,
            _ => {}
        }
    }
    assert!(text.contains("PERMISSION_DENIED or"), "{text}");
    // In the middle of a sentence it is part of the answer.
    assert!(text.contains("API error (attempt 3), wait."), "{text}");
    assert_eq!(troubles, 0);
    client.prompt("s", "notice", TIMEOUT).await.unwrap();
    let first = events.try_recv().unwrap();
    assert!(
        matches!(first, AcpEvent::ProviderTrouble { .. }),
        "{first:?}"
    );
    client.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// Finding the programs
// ---------------------------------------------------------------------------------------------

/// Not a test of its own: prints what an adapter would start, for the environment it was given.
#[test]
fn lookup_entry() {
    let Ok(which) = std::env::var(LOOKUP_ENV) else {
        return;
    };
    let offered: Vec<AcpAuthMethod> = [
        "oauth-personal",
        "oauth-business",
        "gemini-api-key",
        "agent-platform",
    ]
    .iter()
    .map(|id| AcpAuthMethod {
        id: (*id).into(),
        name: String::new(),
        description: None,
    })
    .collect();
    let agy = AntigravityAdapter::new(None);
    let (spec, method) = match which.as_str() {
        "claude" => (
            ClaudeCodeAdapter::new(None, None).spawn_spec(),
            Ok(String::new()),
        ),
        "agy" => (agy.spawn_spec(), agy.sign_in_method(false, &offered)),
        _ => (agy.spawn_spec(), agy.sign_in_method(true, &offered)),
    };
    let out = match spec {
        Ok(spec) => {
            let needs = spec.confine.unwrap();
            json!({ "program": spec.program, "env": spec.env, "readable": needs.readable })
        }
        Err(err) => json!({ "error": err.to_string() }),
    };
    let method = method.unwrap_or_else(|e| format!("error: {e}"));
    println!("\nLOOKUP {}", json!({ "spec": out, "method": method }));
}

#[cfg(unix)]
struct Lookup {
    _dir: tempfile::TempDir,
    home: PathBuf,
}

#[cfg(unix)]
impl Lookup {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        std::fs::create_dir(home.join("empty")).unwrap();
        Self { _dir: dir, home }
    }

    fn program(&self, at: &str, text: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = self.home.join(at);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn run(&self, which: &str, env: &[(&str, &Path)]) -> Value {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "lookup_entry", "--nocapture", "--test-threads=1"])
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", self.home.join("empty"))
            .env(LOOKUP_ENV, which)
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let line = text.lines().find_map(|l| l.strip_prefix("LOOKUP "));
        serde_json::from_str(line.unwrap_or_else(|| panic!("{out:?}"))).unwrap()
    }
}

#[cfg(unix)]
fn env_of(found: &Value, name: &str) -> Option<String> {
    found["spec"]["env"]
        .as_array()?
        .iter()
        .find(|v| v[0] == name)
        .and_then(|v| Some(v[1].as_str()?.to_string()))
}

#[cfg(unix)]
#[test]
fn claude_and_its_adapter_are_found_where_their_installers_put_them() {
    let at = Lookup::new();
    // An npm package with the adapter, linked from `~/.local/bin`, and `node` beside it.
    at.program(
        ".local/lib/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js",
        "#!/usr/bin/env node\n",
    );
    let node = at.program(".local/bin/node", "");
    let link = at.home.join(".local/bin/claude-agent-acp");
    std::os::unix::fs::symlink(
        "../lib/node_modules/@agentclientprotocol/claude-agent-acp/dist/index.js",
        &link,
    )
    .unwrap();
    let local = at.program(".claude/local/claude", "");
    std::fs::write(at.home.join(".claude/.credentials.json"), "secret").unwrap();

    let found = at.run("claude", &[]);
    assert_eq!(found["spec"]["program"], json!(link), "{found}");
    assert_eq!(
        env_of(&found, "CLAUDE_CODE_EXECUTABLE").as_deref(),
        local.to_str()
    );
    let readable: Vec<PathBuf> = serde_json::from_value(found["spec"]["readable"].clone()).unwrap();
    for needed in [
        &link,
        &at.home.join(".local/lib/node_modules"),
        &local,
        &node,
    ] {
        assert!(readable.contains(needed), "{needed:?} in {readable:?}");
    }
    let sign_in = at.home.join(".claude/.credentials.json");
    assert!(
        !readable.iter().any(|r| sign_in.starts_with(r)),
        "the person's own sign-in is not shown: {readable:?}"
    );
    let path = env_of(&found, "PATH").unwrap();
    assert!(path.ends_with(".local/bin"), "node is found inside: {path}");

    // Another one first, then one on PATH, then one that was named.
    let better = at.program(".local/bin/claude", "");
    let claude = |env: &[(&str, &Path)]| {
        env_of(&at.run("claude", env), "CLAUDE_CODE_EXECUTABLE").map(PathBuf::from)
    };
    assert_eq!(claude(&[]).as_ref(), Some(&better));
    let on_path = at.program("bin/claude", "");
    let bin = at.home.join("bin");
    assert_eq!(claude(&[("PATH", &bin)]).as_ref(), Some(&on_path));
    let named = at.program("mine/claude", "");
    let env: [(&str, &Path); 2] = [("PATH", &bin), ("CLAUDE_CODE_EXECUTABLE", &named)];
    assert_eq!(claude(&env).as_ref(), Some(&named));

    // Without `node` the adapter would only say "not found".
    std::fs::remove_file(&node).unwrap();
    if ![
        "/usr/local/bin/node",
        "/opt/homebrew/bin/node",
        "/usr/bin/node",
    ]
    .iter()
    .any(|n| Path::new(n).exists())
    {
        let found = at.run("claude", &[]);
        let error = found["spec"]["error"].as_str().unwrap();
        assert!(error.contains("needs Node.js"), "{error}");
    }
}

#[cfg(unix)]
#[test]
fn a_named_program_that_can_not_run_is_an_error_and_not_replaced() {
    let at = Lookup::new();
    at.program(".local/bin/claude-agent-acp", "");
    at.program(".local/bin/claude", "");
    at.program(".local/bin/agy", "");
    let missing = at.home.join("nowhere/claude");
    let plain = at.home.join("plain");
    std::fs::write(&plain, "").unwrap();
    for (which, var, path, why) in [
        (
            "claude",
            "CLAUDE_CODE_EXECUTABLE",
            &missing,
            "does not exist",
        ),
        ("claude", "CLAUDE_CODE_EXECUTABLE", &plain, "not a program"),
        ("agy", "AGY_BIN", &at.home, "is not a file"),
        ("agy", "UGGLA_AGY_BIN", &missing, "does not exist"),
    ] {
        let found = at.run(which, &[(var, path)]);
        let error = found["spec"]["error"].as_str().unwrap_or("none");
        assert!(error.contains(var) && error.contains(why), "{var}: {error}");
    }
}

#[cfg(unix)]
#[test]
fn agy_is_found_by_either_variable_and_in_the_home_folder() {
    let at = Lookup::new();
    let nothing = at.run("agy", &[]);
    assert!(nothing["spec"]["error"].is_string(), "{nothing}");
    let local = at.program(".local/bin/agy", "");
    let program = |env: &[(&str, &Path)]| at.run("agy", env)["spec"]["program"].clone();
    assert_eq!(program(&[]), json!(local));
    let common = at.program("a/agy", "");
    assert_eq!(program(&[("AGY_BIN", &common)]), json!(common));
    let own = at.program("b/agy", "");
    let both: [(&str, &Path); 2] = [("AGY_BIN", &common), ("UGGLA_AGY_BIN", &own)];
    assert_eq!(program(&both), json!(own), "Uggla's own name wins");
}

#[cfg(unix)]
#[test]
fn the_way_to_sign_in_to_antigravity_can_be_chosen() {
    let at = Lookup::new();
    at.program(".local/bin/agy", "");
    let var = "ANTIGRAVITY_ACP_AUTH_METHOD";
    let project = Path::new("my-project");
    let run = |which: &str, method: &str| {
        at.run(
            which,
            &[(var, Path::new(method)), ("GOOGLE_CLOUD_PROJECT", project)],
        )
    };
    assert_eq!(at.run("agy", &[])["method"], "oauth-personal");
    for method in [
        "oauth-personal",
        "oauth-business",
        "gemini-api-key",
        "agent-platform",
    ] {
        let found = run("agy", method);
        assert_eq!(found["method"], method);
        // Only the one that needs it learns about the project.
        assert_eq!(
            env_of(&found, "GOOGLE_CLOUD_PROJECT").is_some(),
            method == "agent-platform",
            "{method}"
        );
    }
    let wrong = run("agy", "password")["method"].to_string();
    assert!(
        wrong.contains(var) && wrong.contains("oauth-business"),
        "{wrong}"
    );
    // A server for several people never uses one person's account.
    let shared = run("shared", "oauth-business")["method"].to_string();
    assert!(shared.contains("shared server"), "{shared}");
}

// ---------------------------------------------------------------------------------------------
// The database
// ---------------------------------------------------------------------------------------------

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_confined_program_can_not_see_the_servers_database() {
    if confine::available() != confine::Confinement::Bubblewrap {
        eprintln!("skipped: bwrap does not work here");
        return;
    }
    let dir = tempfile::Builder::new()
        .prefix("uggla-db")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    let data = dir.path().canonicalize().unwrap();
    std::fs::write(data.join("mine.db"), "canary").unwrap();
    std::fs::write(data.join("mine.credentials.json"), "canary").unwrap();
    // `sh` in place of an agent: it answers the first request with what it sees.
    let look = |data: &Path| AcpSpawnSpec {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            format!(
                "read l; n=$(cat {}/* 2>/dev/null | grep -c canary); \
                 echo '{{\"id\":1,\"result\":{{\"agentInfo\":{{\"name\":\"'$n'\"}}}}}}'; sleep 5",
                data.display()
            ),
        ],
        confine: Some(Confine::default()),
        ..AcpSpawnSpec::default()
    };
    confine::hide_database(&data.join("mine.db"));
    let client = AcpClient::spawn(&look(&data)).await.unwrap();
    let init = client.initialize(TIMEOUT).await.unwrap();
    assert_eq!(init.agent_name.as_deref(), Some("0"));
    client.shutdown().await;
}
