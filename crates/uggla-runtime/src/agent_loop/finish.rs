//! Checks an answer against the run's goal, then delivers it.

use chrono::Utc;
use uggla_core::{ActorId, SubjectId};
use uggla_store::{NewAudit, NewReply, RunState};

use super::state::{Flow, LoopState, RunCtx};
use super::{emit, run_audit_hmac, stop_cancelled};
use crate::context::AgentEvent;
use crate::loops::goal::GoalSpec;
use uggla_agent_types::error::AgentError;

/// Ends the run with `answer`, unless its goal says the work is not done yet.
pub(super) async fn finish(
    ctx: &RunCtx<'_>,
    st: &mut LoopState,
    goal: Option<&GoalSpec>,
    answer: String,
) -> Result<Flow, AgentError> {
    let (final_text, note) = match goal {
        Some(goal) => match check_goal(ctx, st, goal, &answer).await? {
            Checked::Rework => return Ok(Flow::Continue),
            Checked::Deliver { text, note } => (text, note),
        },
        None => (answer, None),
    };
    let RunCtx {
        scope,
        run,
        events,
        cancel,
        ..
    } = *ctx;
    let run_id = run.id;
    let reply = if final_text.is_empty() {
        None
    } else {
        let sess = scope.sessions().get(run.session_id).await?;
        let subj = sess
            .map(|s| s.subject_id)
            .unwrap_or_else(|| uggla_core::SubjectId::from_uuid(run.bot_id));
        Some(NewReply {
            session_id: run.session_id,
            subject_id: subj,
            content_enc: scope.seal_interim(final_text.as_bytes())?,
            content_key_ref: "org_interim_kek_v1".into(),
        })
    };
    // A run the person stopped stays stopped, and its reply is not kept, however late the stop.
    if cancel.is_cancelled()
        || !scope
            .runs()
            .complete(run_id, reply, st.run_tainted, Utc::now())
            .await?
    {
        return Ok(Flow::Finish(stop_cancelled(ctx, st.run_tainted).await?));
    }
    emit(
        events,
        AgentEvent::RunState {
            run_id,
            state: RunState::Completed,
            reason: note,
        },
    );
    Ok(Flow::Finish(RunState::Completed))
}

enum Checked {
    /// The run goes back to work, with the feedback in its transcript and more steps.
    Rework,
    Deliver {
        text: String,
        note: Option<String>,
    },
}

async fn check_goal(
    ctx: &RunCtx<'_>,
    st: &mut LoopState,
    goal: &GoalSpec,
    answer: &str,
) -> Result<Checked, AgentError> {
    let RunCtx {
        scope,
        provider,
        run,
        cfg,
        price_table,
        events,
        gov,
        ..
    } = *ctx;
    let run_id = run.id;
    let skill_checks = if goal.skill_checks {
        crate::loops::checks::skill_checks(scope, run_id, run.bot_id)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let subject = scope
        .sessions()
        .get(run.session_id)
        .await?
        .map_or_else(|| SubjectId::from_uuid(run.bot_id), |s| s.subject_id);
    let outcome = crate::loops::gate::check(&crate::loops::gate::GateInput {
        call: crate::loops::model::OneShot {
            scope,
            provider,
            ctx: &cfg.provider_ctx,
            price_table,
            vault: gov.vault.as_deref().filter(|_| !gov.local_llm_egress),
            enforce_budgets: gov.enforce_policy,
            run_id,
            session_id: run.session_id,
            bot_id: Some(run.bot_id),
            subject,
        },
        goal,
        skill_checks: &skill_checks,
        answer,
        transcript: &st.replay_msgs,
        history: &st.gate_history,
        run_model: &cfg.model,
    })
    .await;
    let verify_step = st.next_step_no;
    st.next_step_no += 1;
    crate::loops::gate::record(
        scope,
        run_id,
        verify_step,
        &cfg.model,
        &outcome.verdict,
        st.run_tainted,
    )
    .await?;
    st.gate_history.absorb(&outcome.verdict);
    emit(
        events,
        AgentEvent::Verification {
            run_id,
            round: outcome.verdict.round,
            max_attempts: outcome.verdict.max_attempts,
            decision: format!("{:?}", outcome.verdict.decision).to_lowercase(),
            score: outcome.verdict.score.map(|s| s.to_string()),
            feedback: outcome.verdict.feedback.clone(),
        },
    );
    let label = match outcome.verdict.decision {
        crate::loops::gate::Decision::Pass => "goal.met",
        crate::loops::gate::Decision::Rework => "goal.rework",
        crate::loops::gate::Decision::GiveUp => "goal.unmet",
        crate::loops::gate::Decision::Unverified => "goal.unverified",
    };
    let _ = scope
        .audit()
        .append(NewAudit {
            id: None,
            actor_uuid: ActorId::from_uuid(run.bot_id),
            action_class: label.into(),
            payload_hmac: run_audit_hmac(
                scope.audit(),
                run_id,
                &format!("{label}:{}", outcome.verdict.round),
            )
            .await,
            created_at: None,
        })
        .await;
    if outcome.verdict.decision == crate::loops::gate::Decision::Rework {
        st.replay_msgs
            .push(crate::loops::gate::feedback_message(&outcome.verdict));
        st.step_cap += crate::loops::gate::REWORK_STEPS;
        st.pending_calls = Vec::new();
        return Ok(Checked::Rework);
    }
    let note = match outcome.verdict.decision {
        crate::loops::gate::Decision::GiveUp => Some(format!(
            "goal not met after {} attempts",
            outcome.verdict.round
        )),
        crate::loops::gate::Decision::Unverified => outcome
            .verdict
            .note
            .clone()
            .map(|n| format!("goal not checked: {n}")),
        _ => None,
    };
    Ok(Checked::Deliver {
        text: outcome.deliver,
        note,
    })
}
