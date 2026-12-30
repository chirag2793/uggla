//! Picks a run up from its stored steps.

use chrono::Utc;
use uggla_core::ActorId;
use uggla_llm::budget::BudgetService;
use uggla_llm::{ChatMessage, Role};
use uggla_store::{NewAudit, RunState, RunStepRecord};

use super::state::{Flow, LoopState, RunCtx};
use super::{emit, run_audit_hmac};
use crate::checkpoint::{
    RecoveryAction, StepIntent, StepKind, StepResult, classify_step_on_resume,
};
use crate::context::AgentEvent;
use uggla_agent_types::error::AgentError;

/// Replays completed steps into the transcript. If the last one was interrupted and is safe to
/// repeat, it becomes the next step, so the loop finishes it in place of starting a new one.
pub(super) async fn replay(ctx: &RunCtx<'_>, st: &mut LoopState) -> Result<Flow, AgentError> {
    let RunCtx {
        scope,
        run,
        events,
        gov,
        ..
    } = *ctx;
    let run_id = run.id;
    let existing = scope.steps().list_steps(run_id).await?;
    let mut in_flight: Option<(RunStepRecord, StepIntent)> = None;

    for step in existing {
        // Only the last step can still be in flight: the run went on after any earlier one.
        in_flight = None;
        st.next_step_no = st.next_step_no.max(step.step_no + 1);
        match classify_step_on_resume(&step, scope)? {
            RecoveryAction::SkipCompleted(res)
                if step.kind == crate::loops::gate::VERIFY_STEP_KIND =>
            {
                if let Some(v) = crate::loops::gate::verdict_of(&res) {
                    if v.decision == crate::loops::gate::Decision::Rework {
                        st.replay_msgs
                            .push(crate::loops::gate::feedback_message(&v));
                        st.step_cap += crate::loops::gate::REWORK_STEPS;
                    }
                    st.gate_history.absorb(&v);
                }
            }
            RecoveryAction::SkipCompleted(res)
                if step.kind == super::compaction::COMPACT_STEP_KIND =>
            {
                super::compaction::replay(st, &res);
            }
            RecoveryAction::SkipCompleted(_)
                if step.kind == crate::run_failure::FAILED_STEP_KIND => {}
            RecoveryAction::SkipCompleted(res) => {
                // The model was asked again, so calls still open here were skipped.
                if res.tool_output.is_none() {
                    st.skip_pending();
                    st.stood_in = res.answered_by.is_some();
                }
                st.run_tainted |= res.tainted;
                append_replay_result(&mut st.replay_msgs, &res);
                if res.tool_output.is_some() {
                    if let Some(tc) = res.tool_calls.first() {
                        st.call_answered(tc);
                    }
                } else {
                    st.pending_calls = res.tool_calls;
                }
            }
            RecoveryAction::PauseNeedsAttention(_, intent) => {
                let reason = format!(
                    "non-idempotent step {} ({:?}) interrupted before commit",
                    step.step_no, intent.kind
                );
                scope
                    .runs()
                    .update_state(run_id, RunState::NeedsAttention, st.run_tainted, None)
                    .await?;
                let _ = scope
                    .audit()
                    .append(NewAudit {
                        id: None,
                        actor_uuid: ActorId::from_uuid(run.bot_id),
                        action_class: "run.needs_attention".into(),
                        payload_hmac: run_audit_hmac(scope.audit(), run_id, &reason).await,
                        created_at: None,
                    })
                    .await;
                emit(
                    events,
                    AgentEvent::RunState {
                        run_id,
                        state: RunState::NeedsAttention,
                        reason: Some(reason),
                    },
                );
                return Ok(Flow::Finish(RunState::NeedsAttention));
            }
            RecoveryAction::RetryIdempotent(rec, intent) => {
                in_flight = Some((rec, intent));
            }
        }
    }

    if let Some((rec, intent)) = in_flight {
        if intent.kind != StepKind::ToolCall && gov.enforce_policy {
            release_stranded_reservations(ctx).await?;
        }
        let reopen = match (intent.kind, intent.tool_call) {
            (StepKind::ToolCall, Some(tc)) => {
                // The model's own version of the call is already pending, and is the one
                // approvals are for. The stored one has private values in it.
                if st.pending_calls.first().is_none_or(|c| c.id != tc.id) {
                    st.pending_calls.insert(0, tc);
                }
                true
            }
            (StepKind::LlmCall, _) => {
                if rec.step_no >= st.step_cap {
                    st.skip_pending();
                }
                st.pending_calls.is_empty()
            }
            // A goal check is made again as a new step, after a new answer.
            _ => false,
        };
        if reopen {
            // Its first start says nothing about this attempt: a message sent in between is read
            // by it, and the run is not stuck.
            scope
                .steps()
                .restart_step(run_id, rec.step_no, Utc::now())
                .await?;
            st.next_step_no = rec.step_no;
            st.step_is_open = true;
        }
    }
    Ok(Flow::Continue)
}

/// Gives back what the interrupted model call had reserved, since it will reserve again.
async fn release_stranded_reservations(ctx: &RunCtx<'_>) -> Result<(), AgentError> {
    for budget in ctx.scope.budgets().list().await? {
        for held in ctx.scope.budgets().list_reservations(budget.id).await? {
            if held.run_id == ctx.run.id && held.state == "held" {
                let _ = BudgetService::release(ctx.scope, held.id).await;
            }
        }
    }
    Ok(())
}

/// Stands in the transcript for an empty reply.
const SAID_NOTHING: &str = "[Notice from the system, not the user] Your last reply was empty: no \
     text and no tool call. You may have used all of it for thinking. Think briefly, then use a \
     tool or answer the user.";

pub fn said_nothing(text: &str, calls: &[uggla_llm::ToolCall]) -> bool {
    text.trim().is_empty() && calls.is_empty()
}

/// How many replies in a row, up to the last, were empty.
pub fn empty_replies(replay: &[ChatMessage]) -> usize {
    replay
        .iter()
        .rev()
        .take_while(|m| m.role == Role::User && m.content == SAID_NOTHING)
        .count()
}

/// Adds one recorded step to the transcript sent to the model.
///
/// An LLM step records the assistant message with *all* of its tool calls; each call is then run
/// as its own step whose result is the matching `tool` message. OpenAI-style APIs require the
/// `tool` messages to follow that assistant message directly, one per call, each naming its
/// call. So a tool step adds only the `tool` message; adding another assistant message for it
/// would leave the first one's calls unanswered.
pub fn append_replay_result(replay: &mut Vec<ChatMessage>, res: &StepResult) {
    if let Some(out) = &res.tool_output {
        replay.push(ChatMessage {
            role: Role::Tool,
            content: out.summary.clone(),
            tool_call_id: res.tool_calls.first().map(|c| c.id.clone()),
            tool_calls: vec![],
            images: Vec::new(),
        });
        return;
    }
    if said_nothing(&res.assistant_text, &res.tool_calls) {
        // An empty message is refused by some providers, so only the reminder is kept.
        replay.push(ChatMessage {
            role: Role::User,
            content: SAID_NOTHING.into(),
            tool_call_id: None,
            tool_calls: vec![],
            images: Vec::new(),
        });
    } else {
        replay.push(ChatMessage {
            role: Role::Assistant,
            content: res.assistant_text.clone(),
            tool_call_id: None,
            tool_calls: res.tool_calls.clone(),
            images: Vec::new(),
        });
    }
}

#[cfg(test)]
mod replay_shape_tests {
    use super::*;
    use crate::agent_loop::ToolOutput;
    use uggla_llm::adapters::build_openai_chat_request_body;
    use uggla_llm::{CompletionRequest, ToolCall};

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments_json: "{}".into(),
        }
    }

    fn tool_step(tc: ToolCall, summary: &str) -> StepResult {
        StepResult {
            assistant_text: String::new(),
            tool_calls: vec![tc],
            tool_output: Some(ToolOutput {
                summary: summary.into(),
                raw_json: serde_json::json!({}),
                idempotent: true,
                tainted: false,
            }),
            tainted: false,
            answered_by: None,
        }
    }

    /// OpenAI-style APIs (OpenAI, DeepSeek, compatible servers) reject a transcript unless every
    /// `tool` message directly follows the assistant message that made the call and names it,
    /// with one `tool` message per call. A model that makes two calls in one step is the case
    /// that broke runs with HTTP 422.
    #[test]
    fn a_step_with_several_tool_calls_replays_as_one_assistant_message_then_one_tool_message_each()
    {
        let mut replay = Vec::new();
        append_replay_result(
            &mut replay,
            &StepResult {
                assistant_text: "Let me take a look.".into(),
                tool_calls: vec![call("c1", "shell_exec"), call("c2", "shell_exec")],
                tool_output: None,
                tainted: false,
                answered_by: None,
            },
        );
        append_replay_result(&mut replay, &tool_step(call("c1", "shell_exec"), "out one"));
        append_replay_result(&mut replay, &tool_step(call("c2", "shell_exec"), "out two"));

        let req = CompletionRequest {
            model: "m".into(),
            system: None,
            messages: replay,
            tools: vec![],
            max_tokens: None,
            temperature: None,
            enable_vision: false,
        };
        let body = build_openai_chat_request_body(&req);
        let msgs = body["messages"].as_array().unwrap();
        let roles: Vec<&str> = msgs.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["assistant", "tool", "tool"], "{msgs:#?}");
        assert_eq!(msgs[0]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(msgs[1]["tool_call_id"], "c1");
        assert_eq!(msgs[2]["tool_call_id"], "c2");
        assert_eq!(msgs[1]["content"], "out one");
    }

    #[test]
    fn every_tool_message_names_a_call_made_by_the_assistant_message_before_it() {
        let mut replay = Vec::new();
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            let id = format!("id{i}");
            append_replay_result(
                &mut replay,
                &StepResult {
                    assistant_text: String::new(),
                    tool_calls: vec![call(&id, name)],
                    tool_output: None,
                    tainted: false,
                    answered_by: None,
                },
            );
            append_replay_result(&mut replay, &tool_step(call(&id, name), "ok"));
        }
        let mut open: Vec<String> = Vec::new();
        for m in &replay {
            match m.role {
                Role::Assistant => {
                    assert!(open.is_empty(), "calls left unanswered: {open:?}");
                    open = m.tool_calls.iter().map(|c| c.id.clone()).collect();
                }
                Role::Tool => {
                    let id = m.tool_call_id.as_ref().expect("tool message needs an id");
                    let pos = open
                        .iter()
                        .position(|o| o == id)
                        .expect("answers a known call");
                    open.remove(pos);
                }
                _ => {}
            }
        }
        assert!(open.is_empty());
    }
}
