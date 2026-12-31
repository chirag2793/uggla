//! Runs one tool call the model asked for.

use chrono::{DateTime, Utc};
use uggla_core::{ActorId, SubjectId};
use uggla_llm::{ChatMessage, Role, ToolCall};
use uggla_store::{MessageRole, NewAudit, RunState, RunStepRecord};
use uggla_tools::rehydrate::rehydrate_text;
use uuid::Uuid;

use super::authorize::{Authorization, CallTarget, ProposedCall, authorize};
use super::replay::append_replay_result;
use super::state::{Flow, LoopState, RunCtx};
use super::{ToolOutput, emit, redact_tool_args, run_audit_hmac, stop_cancelled, take_tool_image};
use crate::checkpoint::{StepIntent, StepKind, StepResult};
use crate::context::AgentEvent;
use uggla_agent_types::error::AgentError;

tokio::task_local! {
    /// Whether the run had read content from outside when it made the call being executed.
    static AFTER_OUTSIDE_CONTENT: bool;
}

/// Whether the tool call being executed comes from a run that has read content from outside.
/// Where that is not known, it is taken to be so.
pub fn after_outside_content() -> bool {
    AFTER_OUTSIDE_CONTENT.try_with(|t| *t).unwrap_or(true)
}

/// What the transcript says of a call that a person stopped.
const STOPPED: &str =
    "error: stopped by the person before it finished. Part of it may have happened.";

/// Authorizes `tc`, the first pending call, then runs it: intent stored before, result after.
pub(super) async fn run(
    ctx: &RunCtx<'_>,
    st: &mut LoopState,
    mut tc: ToolCall,
) -> Result<Flow, AgentError> {
    let RunCtx {
        scope,
        run,
        cfg,
        events,
        cancel,
        gov,
        ..
    } = *ctx;
    let run_id = run.id;
    let step_no = st.next_step_no;
    let now = Utc::now();

    if tc.name == uggla_computer::sandbox::ASK_HUMAN_TOOL {
        return ask_human(ctx, st, tc, step_no, now).await;
    }

    let call = ProposedCall {
        tc: &tc,
        step_no,
        run_tainted: st.run_tainted,
        now,
    };
    let (decision, idempotent, target) = match authorize(ctx, &call).await? {
        Authorization::Suspended => return Ok(Flow::Finish(RunState::SuspendedApproval)),
        Authorization::Authorized {
            decision,
            idempotent,
            target,
        } => (decision, idempotent, target),
    };

    // Shown in the trace: what the model asked for, before private values go back in.
    let args_shown = redact_tool_args(&tc.arguments_json);
    if let (Some(vault), Some(dec)) = (gov.vault.as_deref(), decision.as_ref()) {
        let rehydrated = rehydrate_text(scope, vault, run_id, &tc.arguments_json, dec)
            .await
            .map_err(|e| AgentError::PolicyDenied(e.to_string()))?;
        st.private_values_shown |= rehydrated != tc.arguments_json;
        tc.arguments_json = rehydrated;
    }
    st.private_values_shown |= super::state::fills_a_secret(&tc);

    st.pending_calls.remove(0);
    let (_, open) = st.take_step();
    let idem_key = format!("{run_id}:{step_no}");

    if !open {
        let intent = StepIntent {
            kind: StepKind::ToolCall,
            model: cfg.model.clone(),
            tool_call: Some(tc.clone()),
        };
        let intent_enc = scope.seal_interim(&serde_json::to_vec(&intent).unwrap())?;
        scope
            .steps()
            .record_intent(RunStepRecord {
                run_id,
                org_id: scope.org_id(),
                step_no,
                kind: "tool_call".into(),
                idempotency_key: idem_key.clone(),
                idempotent,
                intent_enc,
                result_enc: None,
                started_at: Utc::now(),
                finished_at: None,
            })
            .await?;

        emit(
            events,
            AgentEvent::ToolCall {
                run_id,
                call_id: tc.id.clone(),
                tool: tc.name.clone(),
                args_redacted: args_shown,
            },
        );
    }

    // Stopping does not wait for the call: dropping it ends the command in the bot's computer. A
    // call that is done by then keeps its result.
    let done = tokio::select! {
        biased;
        done = AFTER_OUTSIDE_CONTENT.scope(st.run_tainted, execute(ctx, target, &tc, &idem_key)) => {
            Some(done?)
        }
        () = cancel.cancelled() => None,
    };
    let stopped = done.is_none();
    let mut out = done.unwrap_or_else(|| ToolOutput {
        summary: STOPPED.into(),
        raw_json: serde_json::json!({ "ok": false, "stopped": true }),
        idempotent,
        tainted: false,
    });
    // A run that keeps getting the same answer to the same call is going in circles.
    if let Some(note) = repeat_nudge(&st.replay_msgs, &tc, &out.summary) {
        out.summary.push_str(&note);
    }
    st.run_tainted |= out.tainted;
    let summary_redacted = redact_tool_args(&out.summary);
    emit(
        events,
        AgentEvent::ToolResult {
            run_id,
            call_id: tc.id.clone(),
            tool: tc.name.clone(),
            summary_redacted: summary_redacted.clone(),
            tainted: out.tainted,
        },
    );

    let msg_enc = scope.seal_interim(summary_redacted.as_bytes())?;
    let _ = scope
        .messages()
        .append(
            run.session_id,
            uggla_core::SubjectId::from_uuid(run.bot_id),
            MessageRole::Tool,
            msg_enc,
            "org_interim_kek_v1",
            true,
        )
        .await?;

    store_result(ctx, st, step_no, tc, out).await?;
    if stopped {
        return Ok(Flow::Finish(stop_cancelled(ctx, st.run_tainted).await?));
    }
    Ok(Flow::Continue)
}

async fn execute(
    ctx: &RunCtx<'_>,
    target: CallTarget,
    tc: &ToolCall,
    idem_key: &str,
) -> Result<ToolOutput, AgentError> {
    let RunCtx {
        scope, tools, run, ..
    } = *ctx;
    match target {
        CallTarget::Connector(cd, prepared) => {
            let mut conn_out = cd
                .execute_prepared_call(
                    scope,
                    run,
                    SubjectId::from_uuid(run.bot_id),
                    *prepared,
                    tc,
                    Utc::now(),
                )
                .await?;
            conn_out.tainted = true;
            Ok(conn_out)
        }
        CallTarget::Search(cd) => {
            let mut search_out = cd.execute_search_call(tc).await?;
            search_out.tainted = true;
            Ok(search_out)
        }
        CallTarget::BuiltIn => tools.execute(tc, idem_key).await,
    }
}

/// Stores what a tool returned as the result of its step, and adds it to the transcript.
async fn store_result(
    ctx: &RunCtx<'_>,
    st: &mut LoopState,
    step_no: u32,
    tc: ToolCall,
    mut out: ToolOutput,
) -> Result<(), AgentError> {
    let RunCtx {
        scope, run, gov, ..
    } = *ctx;
    let run_id = run.id;
    // A screenshot's picture is kept only in memory for the next model steps, never in
    // the stored step or message.
    let image = take_tool_image(&mut out.raw_json);
    let res = StepResult {
        assistant_text: String::new(),
        tool_calls: vec![tc],
        tool_output: Some(out),
        tainted: st.run_tainted,
        answered_by: None,
    };
    let res_enc = scope.seal_interim(&serde_json::to_vec(&res).unwrap())?;
    scope
        .steps()
        .record_result(run_id, step_no, res_enc, Utc::now())
        .await?;
    append_replay_result(&mut st.replay_msgs, &res);
    if let (Some(image), Some(last)) = (image, st.replay_msgs.last_mut())
        && gov.screenshots_to_model
    {
        last.images.push(image);
    }
    Ok(())
}

/// Asks a person for help and stops the run. The step is stored as already done, so the run
/// carries on after it once the person hands back. An open step has already asked.
async fn ask_human(
    ctx: &RunCtx<'_>,
    st: &LoopState,
    tc: ToolCall,
    step_no: u32,
    now: DateTime<Utc>,
) -> Result<Flow, AgentError> {
    let RunCtx {
        scope,
        run,
        cfg,
        events,
        ..
    } = *ctx;
    let run_id = run.id;
    let args: serde_json::Value =
        serde_json::from_str(&tc.arguments_json).unwrap_or(serde_json::Value::Null);
    let reason = match args
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("other")
    {
        "sign_in" => uggla_store::HelpRequestReason::SignIn,
        "one_time_code" => uggla_store::HelpRequestReason::OneTimeCode,
        "captcha" => uggla_store::HelpRequestReason::Captcha,
        _ => uggla_store::HelpRequestReason::Other,
    };
    if !st.step_is_open {
        scope
            .computer()
            .create_help_request(uggla_store::HelpRequestRecord {
                id: Uuid::new_v4(),
                org_id: scope.org_id(),
                run_id,
                reason,
                state: uggla_store::HelpRequestState::Waiting,
                created_at: now,
                expires_at: now + chrono::Duration::minutes(30),
            })
            .await?;
        let _ = scope
            .audit()
            .append(NewAudit {
                id: None,
                actor_uuid: ActorId::from_uuid(run.bot_id),
                action_class: "help.requested".into(),
                payload_hmac: run_audit_hmac(scope.audit(), run_id, reason.as_db_str()).await,
                created_at: None,
            })
            .await;
        let intent = StepIntent {
            kind: StepKind::ToolCall,
            model: cfg.model.clone(),
            tool_call: Some(tc.clone()),
        };
        let intent_enc = scope.seal_interim(&serde_json::to_vec(&intent).unwrap())?;
        scope
            .steps()
            .record_intent(RunStepRecord {
                run_id,
                org_id: scope.org_id(),
                step_no,
                kind: "tool_call".into(),
                idempotency_key: format!("{run_id}:{step_no}"),
                idempotent: true,
                intent_enc,
                result_enc: None,
                started_at: now,
                finished_at: None,
            })
            .await?;
    }
    let res = StepResult {
        assistant_text: String::new(),
        tool_calls: vec![tc],
        tool_output: Some(ToolOutput {
            raw_json: serde_json::json!({"resolved_by_human": true}),
            summary: "Human completed requested assistance.".into(),
            idempotent: true,
            tainted: false,
        }),
        tainted: st.run_tainted,
        answered_by: None,
    };
    let res_enc = scope.seal_interim(&serde_json::to_vec(&res).unwrap())?;
    scope
        .steps()
        .record_result(run_id, step_no, res_enc, Utc::now())
        .await?;
    scope
        .runs()
        .update_state(run_id, RunState::NeedsAttention, st.run_tainted, None)
        .await?;
    emit(
        events,
        AgentEvent::RunState {
            run_id,
            state: RunState::NeedsAttention,
            reason: Some(format!("help_requested:{}", reason.as_db_str())),
        },
    );
    Ok(Flow::Finish(RunState::NeedsAttention))
}

const REPEAT_NOTICE_MARKER: &str = "\n\n[Notice: this exact call";
/// The call has already returned this same result this many times before the nudge appears.
const REPEATS_BEFORE_NUDGE: usize = 2;

/// A short notice to append when `call` has just produced `summary` and the earlier history
/// shows the same call producing the same result at least [`REPEATS_BEFORE_NUDGE`] times: the
/// run is going in circles. Comparing results, not just calls, matters: a page snapshot is
/// asked for with identical arguments after every click, and that is fine while the page changes.
fn repeat_nudge(history: &[ChatMessage], call: &ToolCall, summary: &str) -> Option<String> {
    let without_notice = |text: &str| {
        text.split(REPEAT_NOTICE_MARKER)
            .next()
            .unwrap_or("")
            .to_string()
    };
    let same_call: Vec<&str> = history
        .iter()
        .flat_map(|m| m.tool_calls.iter())
        .filter(|c| c.name == call.name && c.arguments_json == call.arguments_json)
        .map(|c| c.id.as_str())
        .collect();
    let earlier = history
        .iter()
        .filter(|m| m.role == Role::Tool)
        .filter(|m| {
            m.tool_call_id
                .as_deref()
                .is_some_and(|id| same_call.contains(&id))
        })
        .filter(|m| without_notice(&m.content) == summary)
        .count();
    (earlier >= REPEATS_BEFORE_NUDGE).then(|| {
        format!(
            "{REPEAT_NOTICE_MARKER} has returned this same result {} times. It is not working; \
             try something different, or answer with what you have.]",
            earlier + 1
        )
    })
}

#[cfg(test)]
mod repeat_tests {
    use super::*;

    fn call(id: &str, name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments_json: args.into(),
        }
    }
    fn assistant(calls: Vec<ToolCall>) -> ChatMessage {
        ChatMessage {
            role: Role::Assistant,
            content: String::new(),
            tool_call_id: None,
            tool_calls: calls,
            images: Vec::new(),
        }
    }
    fn result(id: &str, text: &str) -> ChatMessage {
        ChatMessage {
            role: Role::Tool,
            content: text.into(),
            tool_call_id: Some(id.into()),
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }

    fn history(results: &[&str]) -> Vec<ChatMessage> {
        let mut h = Vec::new();
        for (i, r) in results.iter().enumerate() {
            let id = format!("c{i}");
            h.push(assistant(vec![call(&id, "browser_snapshot", "{}")]));
            h.push(result(&id, r));
        }
        h
    }

    #[test]
    fn the_same_call_returning_the_same_result_again_and_again_is_flagged() {
        let h = history(&["page A", "page A"]);
        let now = call("c2", "browser_snapshot", "{}");
        let nudge = repeat_nudge(&h, &now, "page A").expect("third identical result");
        assert!(
            nudge.contains("3 times") && nudge.contains("something different"),
            "{nudge}"
        );
    }

    #[test]
    fn a_page_that_changed_is_not_a_loop() {
        let h = history(&["page A", "page B"]);
        let now = call("c2", "browser_snapshot", "{}");
        assert!(repeat_nudge(&h, &now, "page C").is_none());
        // The same arguments again, but the page moved on in between.
        assert!(repeat_nudge(&history(&["page A", "page B"]), &now, "page A").is_none());
    }

    #[test]
    fn different_arguments_are_different_calls() {
        let h = history(&["same", "same"]);
        let now = call("c2", "browser_snapshot", r#"{"page_id":"p2"}"#);
        assert!(repeat_nudge(&h, &now, "same").is_none());
    }

    #[test]
    fn earlier_notices_do_not_hide_the_repetition() {
        let noticed =
            format!("page A{REPEAT_NOTICE_MARKER} has returned this same result 3 times.]");
        let h = history(&["page A", "page A", &noticed]);
        let now = call("c3", "browser_snapshot", "{}");
        assert!(repeat_nudge(&h, &now, "page A").is_some());
    }
}
