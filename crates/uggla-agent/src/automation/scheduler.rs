//! The background loop that turns routines into runs.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uggla_core::OrgId;
use uggla_scheduler::claim::{ClaimEngine, ConcurrencyPolicy, DispatchOutcome, FirePreparer};
use uggla_scheduler::triggers::cron::enqueue_cron_dues;
use uggla_scheduler::{SchedulerError, TriggerSpec};
use uggla_store::{
    BotRecord, BotState, MessageRole, OrgScope, RoutineCatchup, RoutineFireRecord, RoutineRecord,
    RunState, SessionRecord,
};
use uuid::Uuid;

use super::{derived_id, events, receipts};
use crate::api::{
    ApiState, AuthPrincipal, GovernanceHandles, RUN_LEASE_SECS, owner_subject, spawn_run_execution,
};

const TICK: Duration = Duration::from_secs(5);
/// A `skip` routine still runs a fire this late, so an ordinary tick delay is not a miss.
const SKIP_GRACE_SECS: i64 = 90;
const FIRE_LEASE_SECS: i64 = 60;
/// Bounded, so one organisation's backlog is spread over several ticks.
const FIRES_PER_TICK: usize = 8;

pub(crate) async fn run_loop(state: ApiState, gov: Arc<GovernanceHandles>) {
    let mut ticks = tokio::time::interval(TICK);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let poll_every = events::poll_interval();
    let mut next_poll = tokio::time::Instant::now();
    loop {
        ticks.tick().await;
        let poll = tokio::time::Instant::now() >= next_poll;
        if poll {
            next_poll = tokio::time::Instant::now() + poll_every;
        }
        tick(&state, &gov, poll).await;
    }
}

pub(crate) async fn tick(state: &ApiState, gov: &Arc<GovernanceHandles>, poll_events: bool) {
    let Ok(orgs) = state.store.list_org_ids().await else {
        return;
    };
    for org_id in orgs {
        let Ok(scope) = state.store.scope(org_id).await else {
            continue;
        };
        let scope = scope.as_ref();
        if let Err(err) = enqueue_schedules(scope, Utc::now()).await {
            tracing::warn!(%err, "could not schedule routines");
        }
        if let Err(err) = expire_waiting(scope, gov, Utc::now()).await {
            tracing::warn!(%err, "could not expire unanswered approvals");
        }
        if let Err(err) = retry_failed(scope, gov, Utc::now()).await {
            tracing::warn!(%err, "could not retry failed routine runs");
        }
        if let Err(err) = super::flow::advance(scope).await {
            tracing::warn!(%err, "could not move routine flows on");
        }
        if poll_events {
            events::poll(state, gov, scope, org_id).await;
        }
        dispatch_due(state, gov, scope, org_id).await;
    }
}

async fn enqueue_schedules(scope: &dyn OrgScope, now: DateTime<Utc>) -> Result<(), SchedulerError> {
    for routine in scope.routines().list(true).await? {
        let Ok(TriggerSpec::Cron { expr }) = serde_json::from_value(routine.trigger.clone()) else {
            continue;
        };
        let mut from = scope
            .routines()
            .latest_fire_due(routine.id)
            .await?
            .unwrap_or(routine.created_at);
        let mut routine = routine;
        // "Skip" means missed fires are dropped, not that the schedule never fires.
        if routine.catchup == RoutineCatchup::Skip {
            from = from.max(now - chrono::Duration::seconds(SKIP_GRACE_SECS));
            routine.catchup = RoutineCatchup::RunOnce;
        }
        if let Err(err) = enqueue_cron_dues(scope, &routine, &expr, from, now).await {
            tracing::warn!(routine_id = %routine.id, %err, "invalid routine schedule");
        }
    }
    Ok(())
}

/// A run nobody answered in time is stopped. It is not retried: that would only ask again.
async fn expire_waiting(
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
    now: DateTime<Utc>,
) -> Result<(), SchedulerError> {
    scope.approvals().expire_overdue(now).await?;
    for fire in scope
        .routines()
        .list_fires_by_run_state(RunState::SuspendedApproval)
        .await?
    {
        let Some(run_id) = fire.run_id else {
            continue;
        };
        let asked = scope.approvals().list_by_run(run_id).await?;
        let unanswered = asked.iter().any(|a| a.state == "expired")
            && !asked.iter().any(|a| a.state == "pending");
        if unanswered && let Some(run) = scope.runs().get(run_id).await? {
            scope
                .runs()
                .update_state(run_id, RunState::Cancelled, run.tainted, Some(now))
                .await?;
            receipts::settle_quietly(scope, &gov.automation, run_id).await;
        }
    }
    Ok(())
}

/// Whether the run already did something that must not be done twice.
async fn had_side_effect(scope: &dyn OrgScope, run_id: Uuid) -> Result<bool, SchedulerError> {
    Ok(scope
        .steps()
        .list_steps(run_id)
        .await?
        .iter()
        .any(|step| step.kind == "tool_call" && !step.idempotent))
}

async fn retry_failed(
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
    now: DateTime<Utc>,
) -> Result<(), SchedulerError> {
    for fire in scope
        .routines()
        .list_fires_by_run_state(RunState::Failed)
        .await?
    {
        let Some(routine) = scope.routines().get(fire.routine_id).await? else {
            continue;
        };
        if let Some(run_id) = fire.run_id {
            receipts::settle_quietly(scope, &gov.automation, run_id).await;
            if had_side_effect(scope, run_id).await? {
                scope
                    .routines()
                    .mark_fire_failed(routine.id, fire.due_at, fire.attempt + 1)
                    .await?;
                continue;
            }
        }
        ClaimEngine::record_fire_failure(scope, &routine, &fire, &gov.worker_id, now).await?;
    }
    Ok(())
}

pub(crate) fn fire_session_id(routine_id: Uuid, key: &[u8]) -> Uuid {
    derived_id(b"uggla-routine-session-v1", &[routine_id.as_bytes(), key])
}

pub(crate) fn fire_key(due_at: DateTime<Utc>) -> Vec<u8> {
    uggla_store::audit::format_timestamp_rfc3339(due_at).into_bytes()
}

pub(crate) async fn append_user_message(
    scope: &dyn OrgScope,
    session_id: Uuid,
    text: &str,
    tainted: bool,
) -> Result<(), SchedulerError> {
    let sealed = scope.seal_interim(text.as_bytes())?;
    scope
        .messages()
        .append(
            session_id,
            owner_subject(scope.org_id()),
            MessageRole::User,
            sealed,
            "org_interim_kek_v1",
            tainted,
        )
        .await?;
    Ok(())
}

/// The conversation a fire runs in, created with the routine's prompt if it is new.
pub(crate) async fn ensure_session(
    scope: &dyn OrgScope,
    routine: &RoutineRecord,
    session_id: Uuid,
) -> Result<(), SchedulerError> {
    if scope.sessions().get(session_id).await?.is_none() {
        scope
            .sessions()
            .create(SessionRecord {
                id: session_id,
                org_id: scope.org_id(),
                bot_id: routine.bot_id,
                subject_id: owner_subject(scope.org_id()),
                title: Some(routine.name.clone()),
                created_at: Utc::now(),
            })
            .await?;
    }
    let existing = scope.messages().list_paginated(session_id, 0, 1).await?;
    if existing.is_empty() {
        append_user_message(scope, session_id, &routine.prompt, false).await?;
    }
    Ok(())
}

pub(crate) fn bot_model(bot: &BotRecord) -> Option<String> {
    bot.config
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

pub(crate) async fn budget_exhausted(
    scope: &dyn OrgScope,
    routine: &RoutineRecord,
) -> Result<bool, SchedulerError> {
    let Some(budget_id) = routine.budget_id else {
        return Ok(false);
    };
    Ok(scope
        .budgets()
        .get(budget_id)
        .await?
        .is_some_and(|b| b.cap_micro_eur - b.spent_micro_eur - b.reserved_micro_eur <= 0))
}

struct Prepare;

#[async_trait]
impl FirePreparer for Prepare {
    async fn prepare(
        &self,
        scope: &dyn OrgScope,
        routine: &RoutineRecord,
        fire: &RoutineFireRecord,
    ) -> Result<(Uuid, bool), SchedulerError> {
        let bot = scope.bots().get(routine.bot_id).await?;
        let runnable = bot.as_ref().is_some_and(|b| b.state == BotState::Active);
        if !runnable || budget_exhausted(scope, routine).await? {
            scope
                .routines()
                .mark_fire_skipped(routine.id, fire.due_at)
                .await?;
            return Err(SchedulerError::InvalidConfig(
                "skipped: the bot is not active or its budget is spent".into(),
            ));
        }
        if bot.as_ref().and_then(bot_model).is_none() {
            scope
                .routines()
                .mark_fire_failed(routine.id, fire.due_at, fire.attempt + 1)
                .await?;
            return Err(SchedulerError::InvalidConfig(
                "the bot has no model configured".into(),
            ));
        }
        let session_id = fire_session_id(routine.id, &fire_key(fire.due_at));
        ensure_session(scope, routine, session_id).await?;
        let mut tainted = false;
        for message in scope.messages().list_paginated(session_id, 0, 200).await? {
            tainted |= message.tainted;
        }
        Ok((session_id, tainted))
    }
}

/// `when_full: "skip"` in the trigger drops a fire while the routine is at its limit;
/// otherwise it waits its turn.
fn concurrency_of(routine: &RoutineRecord) -> ConcurrencyPolicy {
    if routine.trigger.get("when_full").and_then(|v| v.as_str()) == Some("skip") {
        ConcurrencyPolicy::SkipWhenFull
    } else {
        ConcurrencyPolicy::QueueWhenFull
    }
}

/// Claims a queued run and executes it, unless another executor already has it.
pub(crate) async fn start_run(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    scope: &dyn OrgScope,
    org_id: OrgId,
    run_id: Uuid,
) {
    let Ok(Some(run)) = scope.runs().get(run_id).await else {
        return;
    };
    let Some(model) = scope
        .bots()
        .get(run.bot_id)
        .await
        .ok()
        .flatten()
        .as_ref()
        .and_then(bot_model)
    else {
        return;
    };
    // Event-driven goals (spec 018): the routine's goal becomes the run's.
    if let Err(err) = crate::loops::goal::inherit_routine_goal(scope, run_id).await {
        tracing::warn!(%run_id, %err, "could not give the routine's goal to its run");
    }
    let claimed = scope
        .runs()
        .claim(run_id, &gov.worker_id, Utc::now(), RUN_LEASE_SECS)
        .await;
    if matches!(claimed, Ok(true)) {
        let principal = AuthPrincipal {
            org_id,
            subject_id: owner_subject(org_id),
            residency: crate::runtime::residency_from_env(),
        };
        spawn_run_execution(
            state.clone(),
            Arc::clone(gov),
            principal,
            run.session_id,
            run_id,
            model,
        )
        .await;
    }
}

pub(crate) async fn dispatch_due(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    scope: &dyn OrgScope,
    org_id: OrgId,
) {
    for _ in 0..FIRES_PER_TICK {
        let outcome = ClaimEngine::claim_and_dispatch_with(
            scope,
            &gov.worker_id,
            &Prepare,
            Utc::now(),
            FIRE_LEASE_SECS,
            concurrency_of,
        )
        .await;
        match outcome {
            Ok(Some(DispatchOutcome::Started { run_id, .. })) => {
                start_run(state, gov, scope, org_id, run_id).await;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(err) => tracing::warn!(%err, "routine fire not started"),
        }
    }
}
