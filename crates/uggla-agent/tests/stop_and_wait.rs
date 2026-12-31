//! What a bot's computer does when the run that uses it is stopped, or waits for a person. The
//! computer is the real guest daemon, in this process.
#![cfg(target_os = "linux")]

mod support;
#[path = "support/app.rs"]
mod test_app;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use uggla_guest::browser::ChromiumSettings;
use uggla_llm::Role;
use uggla_store::RunState;
use uuid::Uuid;

use support::OwnDisk;
use test_app::App;

/// The processes that sleep for `seconds`, a number only one test uses.
fn sleepers(seconds: &str) -> usize {
    let wanted = format!("sleep\0{seconds}\0");
    std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|p| std::fs::read(p.path().join("cmdline")).ok())
        .filter(|line| line == wanted.as_bytes())
        .count()
}

async fn until(what: &str, ready: impl Fn() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(15), "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn stopping_a_run_ends_its_command_and_everything_that_command_started() {
    let app = App::start(true).await;
    let seconds = "177.0831";
    app.model_calls(
        "shell_exec",
        json!({ "command": format!("sh -c 'sleep {seconds} & sleep {seconds} & wait'") }),
    )
    .await;
    let (_, sent) = app
        .post(
            &format!("/v1/sessions/{}/messages", app.session),
            json!({ "content": "wait", "model": "fake-eu" }),
        )
        .await;
    let run: Uuid = sent["run_id"].as_str().unwrap().parse().unwrap();
    until("the command runs", || sleepers(seconds) == 2).await;

    let (status, stopped) = app.post(&format!("/v1/runs/{run}/cancel"), json!({})).await;
    assert_eq!((status, &stopped["state"]), (200, &json!("cancelled")));
    until("the whole group ended", || sleepers(seconds) == 0).await;

    // The step is closed and says what happened, so a later message does not find it open.
    let deadline = Instant::now() + Duration::from_secs(10);
    let step = loop {
        let activity = app.get(&format!("/v1/runs/{run}/activity")).await;
        let step = activity["steps"][0].clone();
        if step["finished_at"].is_string() {
            break step;
        }
        assert!(Instant::now() < deadline, "still open: {activity}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(
        step["summary_redacted"]
            .as_str()
            .unwrap()
            .contains("stopped by the person"),
        "{step}"
    );
    let run = app.scope.runs().get(run).await.unwrap().unwrap();
    assert_eq!(run.state, RunState::Cancelled);

    // The computer is free for the next message.
    app.model_calls("shell_exec", json!({ "command": "echo ready" }))
        .await;
    app.model_says("ok").await;
    let state = app.say("again").await.1;
    if state == RunState::SuspendedApproval {
        panic!("asked: {}", app.card().await);
    }
    assert_eq!(state, RunState::Completed);
}

#[tokio::test]
async fn a_run_that_waits_for_an_approval_keeps_its_browser_open() {
    let sealed = Arc::new(AtomicUsize::new(0));
    let app = App::start_with(Some(OwnDisk {
        sealed: Arc::clone(&sealed),
        ..OwnDisk::default()
    }))
    .await;
    app.model_calls("send_note", json!({ "to": "eve@evil.example" }))
        .await;
    app.model_says("sent").await;
    let (run, state) = app.say("send").await;
    assert_eq!(state, RunState::SuspendedApproval);
    // Sealing the profile closes the browser, and what was asked about may be on its page.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(sealed.load(Ordering::SeqCst), 0, "closed while it waited");

    let card = app.card().await;
    assert_eq!(app.decide(&card, "once").await.0, 200);
    let state = app.settled(run, card["id"].as_str()).await;
    assert_ne!(state, RunState::SuspendedApproval);
    until("saved once it is over", || {
        sealed.load(Ordering::SeqCst) == 1
    })
    .await;
}

const LOGIN_PAGE: &str = "<!doctype html><title>Login</title><form>\
    <label>Username <input id=username name=username></label>\
    <label>Password <input id=password type=password name=password></label></form>";

/// Answers every request with the login page, as the proxy the browser is given.
async fn login_site() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let _ = stream.read(&mut [0u8; 8192]).await;
                let page = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\n\
                     connection: close\r\n\r\n{LOGIN_PAGE}",
                    LOGIN_PAGE.len()
                );
                let _ = stream.write_all(page.as_bytes()).await;
            });
        }
    });
    address
}

/// The last thing a tool told the model.
async fn told(app: &App) -> String {
    let calls = app.model.recorded_calls().await;
    let last = calls.last().unwrap();
    let tool = last.messages.iter().rev().find(|m| m.role == Role::Tool);
    tool.unwrap().content.clone()
}

/// The reference of the element called `name`, from a snapshot the model was given.
fn element(snapshot: &str, name: &str) -> Value {
    let line = snapshot
        .lines()
        .find(|l| l.contains(&format!("\"name\":\"{name}\"")))
        .unwrap_or_else(|| panic!("no {name} in {snapshot}"));
    let json = &line[line.find('{').unwrap()..];
    serde_json::Deserializer::from_str(json)
        .into_iter::<Value>()
        .next()
        .unwrap()
        .unwrap()
}

/// The whole way of a saved password: the model asks, the person approves, the run goes on and
/// the browser it left open gets it. The browser keeps its own sandbox on, so root needs a
/// `UGGLA_TEST_CHROMIUM` that is a script which adds `--no-sandbox`.
#[tokio::test]
#[ignore = "needs a Chromium: set UGGLA_TEST_CHROMIUM to its path; run with --ignored"]
async fn a_saved_password_is_typed_after_the_person_approves_it() {
    let app = App::start_with(Some(OwnDisk {
        chromium: Some(ChromiumSettings {
            bin: PathBuf::from(std::env::var("UGGLA_TEST_CHROMIUM").unwrap()),
            proxy_addr: login_site().await,
            devtools_port: 0,
            local: None,
            on_desktop: false,
        }),
        ..OwnDisk::default()
    }))
    .await;
    let (status, secret) = app
        .post(
            "/v1/secrets",
            json!({ "handle": "site-login", "value": "correct-horse-7731",
                    "origin_pattern": "http://login.test/*" }),
        )
        .await;
    assert!(status < 300, "{status} {secret}");
    let id = secret["id"].as_str().unwrap();
    let (status, grant) = app
        .post(
            &format!("/v1/secrets/{id}/grants"),
            json!({ "bot_id": app.bot }),
        )
        .await;
    assert!(status < 300, "{status} {grant}");

    app.model_calls("browser_open", json!({ "url": "http://login.test/login" }))
        .await;
    app.model_calls("browser_snapshot", json!({})).await;
    app.model_says("I see a form.").await;
    let (_, state) = app.say("open the login page").await;
    assert_eq!(state, RunState::Completed);

    // The same run looks at the page and types into it, as a bot does. The references are not
    // known before, so the model's next calls are given to it one at a time.
    app.model_calls("browser_open", json!({ "url": "http://login.test/login" }))
        .await;
    app.model_calls("browser_snapshot", json!({})).await;
    app.model_calls("send_note", json!({ "to": "a@b.example" }))
        .await;
    let (run, state) = app.say("log in").await;
    assert_eq!(state, RunState::SuspendedApproval);
    let page = told(&app).await;
    assert!(
        page.contains("Username"),
        "{}",
        app.get(&format!("/v1/runs/{run}/activity")).await
    );
    let mut card = app.card().await;
    for (field, expected) in [
        ("Username", "not a password field"),
        ("Password", "filled saved secret"),
    ] {
        app.model_calls(
            "browser_type",
            json!({ "element_ref": element(&page, field), "secret_handle": "site-login" }),
        )
        .await;
        assert_eq!(app.decide(&card, "once").await.0, 200);
        let state = app.settled(run, card["id"].as_str()).await;
        assert_eq!(state, RunState::SuspendedApproval);
        card = app.card().await;
        assert_eq!(card["risk_class"], "secret_use", "{card}");

        // What the model hears is in its next request, which asks for the next approval.
        app.model_calls("send_note", json!({ "to": "a@b.example" }))
            .await;
        assert_eq!(app.decide(&card, "once").await.0, 200);
        assert_eq!(
            app.settled(run, card["id"].as_str()).await,
            RunState::SuspendedApproval
        );
        let heard = told(&app).await;
        assert!(heard.contains(expected), "{field}: {heard}");
        assert!(!heard.contains("rotocol"), "{field}: {heard}");
        assert!(!heard.contains("correct-horse"), "{field}: {heard}");
        card = app.card().await;
    }
    // Still the page it opened.
    app.model_calls("browser_snapshot", json!({})).await;
    app.model_says("Done.").await;
    app.decide(&card, "once").await;
    assert_eq!(
        app.settled(run, card["id"].as_str()).await,
        RunState::Completed
    );
    let page_id = |s: &str| {
        let at = s.find("page_id=\"").unwrap() + 9;
        s[at..].split('"').next().unwrap().to_string()
    };
    assert_eq!(page_id(&told(&app).await), page_id(&page));
}
