//! The bot's own task list: a short checklist it writes before starting and keeps up to date.
//!
//! The list is the arguments of the call, so it is stored with the run's steps and comes back
//! after a restart like any other step. The tool changes nothing outside the conversation.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use uggla_llm::{ToolCall, ToolDefinition};

use crate::agent_loop::{ToolExecutor, ToolOutput};
use crate::error::AgentError;

pub(crate) const UPDATE_PLAN_TOOL: &str = "update_plan";
const MAX_ITEMS: usize = 20;
const MAX_ITEM_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlanItem {
    pub text: String,
    pub status: Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Pending,
    InProgress,
    Done,
}

impl Status {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "done" => Some(Self::Done),
            _ => None,
        }
    }

    fn mark(self) -> &'static str {
        match self {
            Self::Pending => "[ ]",
            Self::InProgress => "[~]",
            Self::Done => "[x]",
        }
    }
}

/// Reads and checks the list a model sent.
pub(crate) fn parse_plan(args: &Value) -> Result<Vec<PlanItem>, String> {
    let items = args
        .get("items")
        .and_then(Value::as_array)
        .ok_or("give `items`: a list of {text, status}")?;
    if items.is_empty() || items.len() > MAX_ITEMS {
        return Err(format!("a plan has 1 to {MAX_ITEMS} items"));
    }
    let mut plan = Vec::new();
    for item in items {
        let text = item
            .get("text")
            .and_then(Value::as_str)
            .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|t| !t.is_empty())
            .ok_or("every item needs `text`")?;
        if text.chars().count() > MAX_ITEM_CHARS {
            return Err(format!("keep each item under {MAX_ITEM_CHARS} characters"));
        }
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .and_then(Status::parse)
            .ok_or("`status` is pending, in_progress or done")?;
        plan.push(PlanItem { text, status });
    }
    if plan
        .iter()
        .filter(|i| i.status == Status::InProgress)
        .count()
        > 1
    {
        return Err("only one item can be in_progress at a time".into());
    }
    Ok(plan)
}

/// The list as the model reads it back, with what is next.
pub(crate) fn render(plan: &[PlanItem]) -> String {
    let done = plan.iter().filter(|i| i.status == Status::Done).count();
    let mut out = format!("Plan updated: {done} of {} done.\n", plan.len());
    for item in plan {
        out.push_str(&format!("{} {}\n", item.status.mark(), item.text));
    }
    match plan.iter().find(|i| i.status != Status::Done) {
        Some(next) => out.push_str(&format!("Next: {}", next.text)),
        None => out.push_str("Everything is done: check the result, then answer."),
    }
    out
}

/// How many earlier runs of a conversation are searched for an unfinished task list.
const CARRY_OVER_RUNS: usize = 5;

/// The task list this conversation was last working from, if it still has steps left, as a
/// note for the start of a new run. Without it a follow-up ("and now do the next one") would
/// start from a blank list.
pub(crate) async fn carried_over(
    scope: &dyn uggla_store::OrgScope,
    session_id: uuid::Uuid,
    current_run: uuid::Uuid,
) -> Option<String> {
    let mut runs = scope.runs().list_by_session(session_id).await.ok()?;
    runs.retain(|r| r.id != current_run);
    runs.sort_by_key(|r| std::cmp::Reverse(r.created_at));
    for run in runs.into_iter().take(CARRY_OVER_RUNS) {
        let mut steps = scope.steps().list_steps(run.id).await.ok()?;
        steps.sort_by_key(|s| std::cmp::Reverse(s.step_no));
        for step in steps {
            let Ok(plain) = scope.unseal_interim(&step.intent_enc) else {
                continue;
            };
            let Ok(intent) = serde_json::from_slice::<crate::checkpoint::StepIntent>(&plain) else {
                continue;
            };
            let Some(call) = intent.tool_call.filter(|c| c.name == UPDATE_PLAN_TOOL) else {
                continue;
            };
            let args = serde_json::from_str::<Value>(&call.arguments_json).ok()?;
            let plan = parse_plan(&args).ok()?;
            // The newest list is the one that counts; if it is finished there is nothing to carry.
            if plan.iter().all(|i| i.status == Status::Done) {
                return None;
            }
            return Some(format!(
                "Your task list from earlier in this conversation. The person's newest message \
                 comes first: go on with this list only if that message asks for it, and update \
                 it with update_plan if you do.\n{}",
                render(&plan)
            ));
        }
    }
    None
}

/// Adds `update_plan` to every tool set it wraps.
pub(crate) struct PlanTools {
    pub inner: Arc<dyn ToolExecutor>,
}

#[async_trait]
impl ToolExecutor for PlanTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut defs = self.inner.definitions();
        defs.push(ToolDefinition {
            name: UPDATE_PLAN_TOOL.into(),
            description: "Keep your own task list. Write it before work that takes several \
                          steps, and update it as you go: mark the step you are on in_progress \
                          (only one) and finished steps done. The person can see it. Send the \
                          whole list every time."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "maxItems": MAX_ITEMS,
                        "items": {
                            "type": "object",
                            "properties": {
                                "text": { "type": "string" },
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "done"]
                                }
                            },
                            "required": ["text", "status"]
                        }
                    }
                },
                "required": ["items"]
            }),
        });
        defs
    }

    fn is_idempotent(&self, tool_name: &str) -> bool {
        tool_name == UPDATE_PLAN_TOOL || self.inner.is_idempotent(tool_name)
    }

    async fn execute(
        &self,
        call: &ToolCall,
        idempotency_key: &str,
    ) -> Result<ToolOutput, AgentError> {
        if call.name != UPDATE_PLAN_TOOL {
            return self.inner.execute(call, idempotency_key).await;
        }
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let (summary, raw_json) = match parse_plan(&args) {
            Ok(plan) => (render(&plan), json!({ "ok": true })),
            Err(why) => (format!("Plan not saved: {why}."), json!({ "ok": false })),
        };
        Ok(ToolOutput {
            summary,
            raw_json,
            idempotent: true,
            tainted: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(v: Value) -> Value {
        json!({ "items": v })
    }

    #[test]
    fn a_plan_is_read_and_rendered_with_what_is_next() {
        let plan = parse_plan(&items(json!([
            {"text": "Find the page", "status": "done"},
            {"text": " Read   it ", "status": "in_progress"},
            {"text": "Summarise", "status": "pending"}
        ])))
        .unwrap();
        let text = render(&plan);
        assert!(text.starts_with("Plan updated: 1 of 3 done."));
        assert!(text.contains("[~] Read it"));
        assert!(text.ends_with("Next: Read it"));
    }

    #[test]
    fn a_plan_with_steps_left_is_rendered_for_carrying_over() {
        let plan = parse_plan(&items(json!([
            {"text": "a", "status": "done"},
            {"text": "b", "status": "pending"}
        ])))
        .unwrap();
        assert!(plan.iter().any(|i| i.status != Status::Done));
        assert!(render(&plan).contains("Next: b"));
    }

    #[test]
    fn a_finished_plan_says_to_check_and_answer() {
        let plan = parse_plan(&items(json!([{"text": "a", "status": "done"}]))).unwrap();
        assert!(render(&plan).contains("check the result"));
    }

    #[test]
    fn bad_plans_are_refused_with_a_reason() {
        let bad = |v| parse_plan(&items(v)).unwrap_err();
        assert!(bad(json!([])).contains("1 to 20"));
        assert!(bad(json!([{"text": "", "status": "done"}])).contains("text"));
        assert!(bad(json!([{"text": "a", "status": "later"}])).contains("status"));
        assert!(
            bad(json!([
                {"text": "a", "status": "in_progress"},
                {"text": "b", "status": "in_progress"}
            ]))
            .contains("only one")
        );
        assert!(parse_plan(&json!({})).is_err());
    }
}
