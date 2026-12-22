//! Picks a run up from its stored steps.

use chrono::Utc;
use uggla_core::ActorId;
use uggla_llm::{ChatMessage, Role};
use uggla_store::{NewAudit, RunState, RunStepRecord};

use super::state::{Flow, LoopState, RunCtx};
use super::{check_cancel_or_lease, emit, redact_tool_args, run_audit_hmac, take_tool_image};
use crate::checkpoint::{
    RecoveryAction, StepIntent, StepKind, StepResult, classify_step_on_resume,
};
use crate::context::AgentEvent;
use crate::error::AgentError;

/// Replays completed steps into the transcript, then finishes the one that was interrupted, if
/// it is safe to repeat.
pub(super) async fn replay(ctx: &RunCtx<'_>, st: &mut LoopState) -> Result<Flow, AgentError> {
    let RunCtx {
        scope, run, events, ..
    } = *ctx;
    let run_id = run.id;
    let existing = scope.steps().list_steps(run_id).await?;
    let mut pending_idem: Option<(RunStepRecord, StepIntent)> = None;

    for step in existing {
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
            RecoveryAction::SkipCompleted(res) => {
                st.run_tainted |= res.tainted;
                append_replay_result(&mut st.replay_msgs, &res);
                if let Some(out) = &res.tool_output {
                    if let Some(tc) = res.tool_calls.first() {
                        st.pending_calls.retain(|c| c.id != tc.id);
                    }
                    let _ = out;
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
                pending_idem = Some((rec, intent));
                break;
            }
        }
    }

    match pending_idem {
        Some((rec, intent)) => finish_in_flight(ctx, st, rec, intent).await,
        None => Ok(Flow::Continue),
    }
}

/// Completes an in-flight idempotent step WITHOUT writing a duplicate step row.
async fn finish_in_flight(
    ctx: &RunCtx<'_>,
    st: &mut LoopState,
    rec: RunStepRecord,
    intent: StepIntent,
) -> Result<Flow, AgentError> {
    let RunCtx {
        scope,
        tools,
        run,
        events,
        gov,
        ..
    } = *ctx;
    let run_id = run.id;
    if let Some(stopped) = check_cancel_or_lease(ctx, st.run_tainted).await? {
        return Ok(Flow::Finish(stopped));
    }
    if intent.kind == StepKind::ToolCall
        && let Some(tc) = intent.tool_call
    {
        let mut out = tools.execute(&tc, &rec.idempotency_key).await?;
        st.run_tainted |= out.tainted;
        emit(
            events,
            AgentEvent::ToolResult {
                run_id,
                call_id: tc.id.clone(),
                tool: tc.name.clone(),
                summary_redacted: redact_tool_args(&out.summary),
                tainted: out.tainted,
            },
        );
        // A screenshot's picture is kept only in memory for the next model steps, never in
        // the stored step or message.
        let image = take_tool_image(&mut out.raw_json);
        let res = StepResult {
            assistant_text: String::new(),
            tool_calls: vec![tc],
            tool_output: Some(out),
            tainted: st.run_tainted,
        };
        let res_enc = scope.seal_interim(&serde_json::to_vec(&res).unwrap())?;
        scope
            .steps()
            .record_result(run_id, rec.step_no, res_enc, Utc::now())
            .await?;
        append_replay_result(&mut st.replay_msgs, &res);
        if let (Some(image), Some(last)) = (image, st.replay_msgs.last_mut())
            && gov.screenshots_to_model
        {
            last.images.push(image);
        }
    }
    Ok(Flow::Continue)
}

/// Adds one recorded step to the transcript sent to the model.
///
/// An LLM step records the assistant message with *all* of its tool calls; each call is then run
/// as its own step whose result is the matching `tool` message. OpenAI-style APIs require the
/// `tool` messages to follow that assistant message directly, one per call, each naming its
/// call. So a tool step adds only the `tool` message; adding another assistant message for it
/// would leave the first one's calls unanswered.
pub(crate) fn append_replay_result(replay: &mut Vec<ChatMessage>, res: &StepResult) {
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
    if !res.assistant_text.is_empty() || !res.tool_calls.is_empty() {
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
