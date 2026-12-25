//! Steering: a message sent while the bot is working is taken into account at its next step,
//! instead of starting a second run beside the first.
//!
//! The message is stored in the conversation like any other. The running bot reads it before
//! its next model call (see `context::build_steered_request`). If the run is already on its last
//! step, or fails, a follow-up run answers it, so no message is left without an answer.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use uggla_store::{MessageRole, OrgScope, RunRecord, RunState};
use uuid::Uuid;

use crate::api::{
    ApiState, AuthPrincipal, GovernanceHandles, RUN_LEASE_SECS, append_audit, spawn_run_boxed,
};
use crate::error::AgentError;

/// A run that is still going and will read new messages before its next model call.
#[must_use]
pub(crate) fn is_steerable(state: RunState) -> bool {
    matches!(state, RunState::Queued | RunState::Running)
}

/// Whether a user message made at `sent` is too late for a run whose last model call began at
/// `last_model_call`. The call has already read the conversation by then.
#[must_use]
pub(crate) fn missed_by_run(
    sent: DateTime<Utc>,
    run_started: DateTime<Utc>,
    run_finished: Option<DateTime<Utc>>,
    last_model_call: Option<DateTime<Utc>>,
    later_runs: &[DateTime<Utc>],
) -> bool {
    sent > run_started
        && run_finished.is_none_or(|f| sent <= f)
        && last_model_call.is_none_or(|t| sent > t)
        // A run that began after the message has read it already.
        && later_runs.iter().all(|started| *started <= sent)
}

/// The run now working in `session`, if one is. One a harness holds counts while it waits for an
/// approval too: the harness keeps its conversation open and takes the message afterwards.
pub(crate) async fn active_run(
    scope: &dyn OrgScope,
    harnesses: &crate::harness::HarnessManager,
    session_id: Uuid,
) -> Result<Option<RunRecord>, AgentError> {
    Ok(scope
        .runs()
        .list_by_session(session_id)
        .await?
        .into_iter()
        .find(|r| {
            is_steerable(r.state)
                || (r.state == RunState::SuspendedApproval && harnesses.owns_run(r.id))
        }))
}

/// Starts a run to answer messages sent after `run_id`'s last model call, if there are any.
/// `read_until` is when the last message was sent that the run read by other means: a harness
/// makes its model calls itself.
pub(crate) async fn follow_up_if_missed(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    principal: &AuthPrincipal,
    model: &str,
    session_id: Uuid,
    run_id: Uuid,
    read_until: Option<DateTime<Utc>>,
) -> Result<(), AgentError> {
    let scope = state.store.scope(principal.org_id).await?;
    let Some(run) = scope.runs().get(run_id).await? else {
        return Ok(());
    };
    // A cancelled run is left alone: the person stopped it.
    if !matches!(run.state, RunState::Completed | RunState::Failed) {
        return Ok(());
    }
    let calls: Vec<DateTime<Utc>> = scope
        .steps()
        .list_steps(run_id)
        .await?
        .iter()
        .filter(|s| s.kind == "llm_call")
        .map(|s| s.started_at)
        .collect();
    let last_call = if run.state == RunState::Failed {
        // It answered nothing it read on the way. What came before its first call is its own
        // question, which is not asked again: a routine stores that after the run.
        calls.into_iter().min().or(read_until).or(run.finished_at)
    } else {
        calls.into_iter().chain(read_until).max()
    };
    let later_runs: Vec<DateTime<Utc>> = scope
        .runs()
        .list_by_session(session_id)
        .await?
        .into_iter()
        .filter(|r| r.id != run_id)
        .map(|r| r.created_at)
        .collect();
    let mut after = 0u64;
    let mut missed = false;
    loop {
        let page = scope
            .messages()
            .list_paginated(session_id, after, 200)
            .await?;
        let Some(last) = page.last() else { break };
        after = last.seq;
        missed |= page.iter().any(|m| {
            m.role == MessageRole::User
                && missed_by_run(
                    m.created_at,
                    run.created_at,
                    run.finished_at,
                    last_call,
                    &later_runs,
                )
        });
    }
    if !missed {
        return Ok(());
    }
    // Someone else may already be answering.
    if active_run(scope.as_ref(), &gov.harnesses, session_id)
        .await?
        .is_some()
    {
        return Ok(());
    }
    let follow_up = Uuid::new_v4();
    let now = Utc::now();
    scope
        .runs()
        .create(RunRecord {
            id: follow_up,
            org_id: principal.org_id,
            session_id,
            bot_id: run.bot_id,
            state: RunState::Queued,
            claimed_by: Some(gov.worker_id.clone()),
            claim_expires_at: Some(now + chrono::Duration::seconds(RUN_LEASE_SECS)),
            tainted: run.tainted,
            created_at: now,
            finished_at: None,
        })
        .await?;
    append_audit(
        scope.as_ref(),
        principal,
        "run.queued",
        &follow_up.to_string(),
    )
    .await
    .map_err(|_| AgentError::ToolFailed("could not record the follow-up run".into()))?;
    spawn_run_boxed(
        state.clone(),
        Arc::clone(gov),
        principal.clone(),
        session_id,
        follow_up,
        model.to_string(),
    )
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn only_a_working_run_can_be_steered() {
        assert!(is_steerable(RunState::Running) && is_steerable(RunState::Queued));
        for s in [
            RunState::Completed,
            RunState::Failed,
            RunState::Cancelled,
            RunState::SuspendedApproval,
            RunState::NeedsAttention,
        ] {
            assert!(!is_steerable(s), "{s:?}");
        }
    }

    #[test]
    fn a_message_after_the_last_model_call_was_missed() {
        let t0 = Utc::now();
        let call = t0 + Duration::seconds(5);
        let end = t0 + Duration::seconds(9);
        let missed = |sent| missed_by_run(sent, t0, Some(end), Some(call), &[]);
        assert!(missed(call + Duration::seconds(1)));
        assert!(!missed(call - Duration::seconds(1)));
    }

    #[test]
    fn a_message_after_the_run_ended_belongs_to_its_own_run() {
        let t0 = Utc::now();
        let end = t0 + Duration::seconds(9);
        assert!(!missed_by_run(
            end + Duration::seconds(1),
            t0,
            Some(end),
            None,
            &[]
        ));
    }

    #[test]
    fn a_message_a_later_run_already_read_is_not_missed() {
        let t0 = Utc::now();
        let sent = t0 + Duration::seconds(3);
        let later = sent + Duration::seconds(1);
        assert!(!missed_by_run(sent, t0, None, None, &[later]));
    }

    #[test]
    fn the_message_that_started_the_run_is_never_missed() {
        let t0 = Utc::now();
        assert!(!missed_by_run(
            t0 - Duration::seconds(1),
            t0,
            None,
            None,
            &[]
        ));
        assert!(!missed_by_run(t0, t0, None, None, &[]));
        assert!(missed_by_run(
            t0 + Duration::seconds(1),
            t0,
            None,
            None,
            &[]
        ));
    }
}
