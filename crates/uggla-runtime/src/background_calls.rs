//! Connector calls that outlast the wait. A call that has not finished after a while stops
//! holding the run: it carries on in the background and the bot is handed a task id, so it can
//! do other work and come back for the result with `connector_task_result`.
//!
//! The call was authorised and rate-limited before it was started, exactly like any other; only
//! the waiting changes. Results are kept in memory, so a server restart loses calls in flight,
//! and the bot is told so rather than left waiting.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{Mutex, oneshot};
use uggla_llm::{ToolCall, ToolDefinition};
use uuid::Uuid;

use crate::agent_loop::{ToolExecutor, ToolOutput};
use uggla_agent_types::error::AgentError;

pub const TASK_RESULT_TOOL: &str = "connector_task_result";

/// Calls kept at once. Past this, a new slow call is waited for instead of detached.
const MAX_BACKGROUND: usize = 32;
/// Longest the result tool will wait when asked to.
const MAX_WAIT_SECS: u64 = 60;
/// How long an unclaimed result is kept.
const KEEP_FOR: Duration = Duration::from_secs(60 * 60);

type CallResult = Result<ToolOutput, AgentError>;

struct Entry {
    bot_id: Uuid,
    label: String,
    started: Instant,
    rx: oneshot::Receiver<CallResult>,
}

fn dropped() -> AgentError {
    AgentError::ToolFailed("the background call stopped before it answered".into())
}

pub struct BackgroundCalls {
    detach_after: Duration,
    calls: Mutex<HashMap<Uuid, Entry>>,
}

impl BackgroundCalls {
    /// `detach_after` zero turns detaching off: every call is waited for.
    #[must_use]
    pub fn new(detach_after: Duration) -> Self {
        Self {
            detach_after,
            calls: Mutex::new(HashMap::new()),
        }
    }

    /// From `UGGLA_CONNECTOR_DETACH_SECS` (default 30; 0 turns it off).
    #[must_use]
    pub fn from_env() -> Self {
        let secs = std::env::var("UGGLA_CONNECTOR_DETACH_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(30);
        Self::new(Duration::from_secs(secs))
    }

    /// Runs `work`. If it finishes within the wait, its result is returned as usual. If not, it
    /// keeps running and a task id is returned instead.
    pub async fn run(
        &self,
        bot_id: Uuid,
        label: String,
        work: impl Future<Output = CallResult> + Send + 'static,
    ) -> CallResult {
        if self.detach_after.is_zero() {
            return work.await;
        }
        let (tx, mut rx) = oneshot::channel();
        tokio::spawn(async move {
            let _ = tx.send(work.await);
        });
        match tokio::time::timeout(self.detach_after, &mut rx).await {
            Ok(done) => done.unwrap_or_else(|_| Err(dropped())),
            Err(_) => {
                let mut calls = self.calls.lock().await;
                calls.retain(|_, e| e.started.elapsed() < KEEP_FOR);
                if calls.len() >= MAX_BACKGROUND {
                    drop(calls);
                    // Too many already running: wait for this one like any other call.
                    return rx.await.unwrap_or_else(|_| Err(dropped()));
                }
                let id = Uuid::new_v4();
                let secs = self.detach_after.as_secs();
                calls.insert(
                    id,
                    Entry {
                        bot_id,
                        label: label.clone(),
                        started: Instant::now(),
                        rx,
                    },
                );
                Ok(ToolOutput {
                    summary: format!(
                        "`{label}` is still running after {secs} s and carries on in the \
                         background. Task id: {id}. Carry on with other work, then call \
                         {TASK_RESULT_TOOL} with this task_id to get the result."
                    ),
                    raw_json: json!({ "task_id": id, "state": "running" }),
                    idempotent: false,
                    tainted: false,
                })
            }
        }
    }

    /// The result of a background call, once. While it is still running the bot is told so
    /// (after waiting up to `wait` if asked to). Only the bot that started it can collect it.
    /// `Err` with a plain message when there is no such task for this bot; `Ok` carries what the
    /// call itself returned, which may be its own failure.
    pub async fn result(
        &self,
        bot_id: Uuid,
        task_id: Uuid,
        wait: Duration,
    ) -> Result<CallResult, String> {
        // Taken out while waiting, so a long wait does not hold up every other call.
        let entry = {
            let mut calls = self.calls.lock().await;
            if calls.get(&task_id).is_none_or(|e| e.bot_id != bot_id) {
                return Err(format!(
                    "There is no background task {task_id}: it may already have been collected, \
                     or the server restarted while it ran."
                ));
            }
            calls.remove(&task_id)
        };
        let Some(mut entry) = entry else {
            return Err("The task is gone.".into());
        };
        match tokio::time::timeout(wait, &mut entry.rx).await {
            Ok(done) => Ok(done.unwrap_or_else(|_| Err(dropped()))),
            Err(_) => {
                let summary = format!(
                    "`{}` is still running ({} s so far). Check again later.",
                    entry.label,
                    entry.started.elapsed().as_secs()
                );
                self.calls.lock().await.insert(task_id, entry);
                Ok(Ok(ToolOutput {
                    summary,
                    raw_json: json!({ "task_id": task_id, "state": "running" }),
                    idempotent: true,
                    tainted: false,
                }))
            }
        }
    }
}

/// Adds `connector_task_result` to a tool set, when connectors can detach slow calls.
pub struct BackgroundTools {
    pub inner: Arc<dyn ToolExecutor>,
    pub calls: Arc<BackgroundCalls>,
    pub bot_id: Uuid,
}

#[async_trait]
impl ToolExecutor for BackgroundTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut defs = self.inner.definitions();
        defs.push(ToolDefinition {
            name: TASK_RESULT_TOOL.into(),
            description: "Get the result of a connector call that was still running and moved \
                          to the background (you were given a task id). Returns the result once, \
                          or says it is still running. Set `wait_seconds` to wait a little for \
                          it."
            .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string" },
                    "wait_seconds": { "type": "integer", "minimum": 0, "maximum": MAX_WAIT_SECS }
                },
                "required": ["task_id"]
            }),
        });
        defs
    }

    fn is_idempotent(&self, tool_name: &str) -> bool {
        tool_name != TASK_RESULT_TOOL && self.inner.is_idempotent(tool_name)
    }

    async fn execute(&self, call: &ToolCall, idempotency_key: &str) -> CallResult {
        if call.name != TASK_RESULT_TOOL {
            return self.inner.execute(call, idempotency_key).await;
        }
        // Mistakes about the id are answered in words, so the bot can correct itself; they do
        // not fail the run.
        let told = |summary: String| {
            Ok(ToolOutput {
                summary,
                raw_json: json!({ "ok": false }),
                idempotent: true,
                tainted: false,
            })
        };
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let Some(task_id) = args
            .get("task_id")
            .and_then(Value::as_str)
            .and_then(|t| Uuid::parse_str(t.trim()).ok())
        else {
            return told(
                "Give the `task_id` you were told when the call moved to the background.".into(),
            );
        };
        let wait = args
            .get("wait_seconds")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(MAX_WAIT_SECS);
        match self
            .calls
            .result(self.bot_id, task_id, Duration::from_secs(wait))
            .await
        {
            Ok(result) => result,
            Err(message) => told(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(text: &str) -> CallResult {
        Ok(ToolOutput {
            summary: text.into(),
            raw_json: json!({}),
            idempotent: false,
            tainted: true,
        })
    }

    #[tokio::test]
    async fn a_quick_call_returns_its_result_directly() {
        let calls = BackgroundCalls::new(Duration::from_millis(200));
        let got = calls
            .run(Uuid::new_v4(), "x:y".into(), async { out("fast") })
            .await
            .unwrap();
        assert_eq!(got.summary, "fast");
        assert!(got.tainted, "a result keeps its taint");
    }

    #[tokio::test]
    async fn a_slow_call_is_detached_then_collected_once_by_the_bot_that_started_it() {
        let calls = BackgroundCalls::new(Duration::from_millis(30));
        let bot = Uuid::new_v4();
        let started = calls
            .run(bot, "slow:report".into(), async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                out("the report")
            })
            .await
            .unwrap();
        assert!(
            started.summary.contains("still running"),
            "{}",
            started.summary
        );
        let id = Uuid::parse_str(started.raw_json["task_id"].as_str().unwrap()).unwrap();

        // Too early: told to check again, and the task is kept.
        let early = calls
            .result(bot, id, Duration::ZERO)
            .await
            .unwrap()
            .unwrap();
        assert!(early.summary.contains("still running"));
        // Another bot cannot take it.
        assert!(
            calls
                .result(Uuid::new_v4(), id, Duration::from_secs(1))
                .await
                .is_err()
        );

        let done = calls
            .result(bot, id, Duration::from_secs(2))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(done.summary, "the report");
        assert!(
            done.tainted,
            "untrusted content stays untrusted after a wait"
        );
        assert!(
            calls.result(bot, id, Duration::ZERO).await.is_err(),
            "collected once"
        );
    }

    #[tokio::test]
    async fn a_failure_in_the_background_is_reported_not_lost() {
        let calls = BackgroundCalls::new(Duration::from_millis(20));
        let bot = Uuid::new_v4();
        let started = calls
            .run(bot, "slow:fail".into(), async {
                tokio::time::sleep(Duration::from_millis(60)).await;
                Err(AgentError::ToolFailed("upstream said no".into()))
            })
            .await
            .unwrap();
        let id = Uuid::parse_str(started.raw_json["task_id"].as_str().unwrap()).unwrap();
        let err = calls
            .result(bot, id, Duration::from_secs(2))
            .await
            .unwrap()
            .unwrap_err();
        assert!(err.to_string().contains("upstream said no"));
    }

    /// A tool set whose one tool is slow, the way a connector call can be.
    struct SlowTools {
        calls: Arc<BackgroundCalls>,
        bot: Uuid,
    }

    #[async_trait]
    impl ToolExecutor for SlowTools {
        fn definitions(&self) -> Vec<ToolDefinition> {
            Vec::new()
        }
        fn is_idempotent(&self, _: &str) -> bool {
            true
        }
        async fn execute(&self, call: &ToolCall, _: &str) -> CallResult {
            self.calls
                .run(self.bot, call.name.clone(), async {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    out("quarterly numbers")
                })
                .await
        }
    }

    fn call(name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: "c".into(),
            name: name.into(),
            arguments_json: args.into(),
        }
    }

    #[tokio::test]
    async fn the_bot_starts_a_slow_call_and_later_asks_for_it_through_the_tool() {
        let calls = Arc::new(BackgroundCalls::new(Duration::from_millis(20)));
        let bot = Uuid::new_v4();
        let tools = BackgroundTools {
            inner: Arc::new(SlowTools {
                calls: Arc::clone(&calls),
                bot,
            }),
            calls,
            bot_id: bot,
        };
        assert!(
            tools
                .definitions()
                .iter()
                .any(|d| d.name == TASK_RESULT_TOOL)
        );
        assert!(
            !tools.is_idempotent(TASK_RESULT_TOOL),
            "collecting a result is not repeatable"
        );

        let started = tools
            .execute(&call("report:build", "{}"), "k")
            .await
            .unwrap();
        let id = started.raw_json["task_id"].as_str().unwrap().to_string();
        assert!(started.summary.contains(&id));

        let args = format!(r#"{{"task_id":"{id}","wait_seconds":5}}"#);
        let done = tools
            .execute(&call(TASK_RESULT_TOOL, &args), "k2")
            .await
            .unwrap();
        assert_eq!(done.summary, "quarterly numbers");
        assert!(done.tainted);

        // A bad id, a missing id and a repeat are answered in words; none of them fails the run.
        for args in [args.as_str(), r#"{"task_id":"nope"}"#, "{}"] {
            let told = tools
                .execute(&call(TASK_RESULT_TOOL, args), "k3")
                .await
                .unwrap();
            assert_eq!(told.raw_json["ok"], false, "{args}");
        }
    }

    #[tokio::test]
    async fn detaching_can_be_switched_off() {
        let calls = BackgroundCalls::new(Duration::ZERO);
        let got = calls
            .run(Uuid::new_v4(), "x:y".into(), async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                out("waited")
            })
            .await
            .unwrap();
        assert_eq!(got.summary, "waited");
    }
}
