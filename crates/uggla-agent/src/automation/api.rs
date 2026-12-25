//! HTTP API for routines, receipts, memory, skills and teaching.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uggla_forecast::RoutineCostForecaster;
use uggla_memory::{ExtractionSource, MemoryPipeline};
use uggla_receipts::{SignedReceipt, verify_signed_receipt};
use uggla_scheduler::events::summarize_away_activity;
use uggla_scheduler::triggers::cron::enqueue_fire_at;
use uggla_scheduler::triggers::webhook::{accept_webhook, verify_webhook_signature};
use uggla_scheduler::{CronSchedule, parse_schedule};
use uggla_skills::bundle::SkillBundle;
use uggla_skills::loader::SkillStoreService;
use uggla_store::{
    BotState, EventSubscriptionRecord, MemoryRecord, MemoryStatus, OrgScope, ProposalState,
    ReceiptRecord, RoutineAutonomy, RoutineCatchup, RoutineDeletion, RoutineFireRecord,
    RoutineFireState, RoutineRecord, RunState,
};
use uggla_teach::{ProposalService, RawTakeControlEvent, TeachRecorder};
use uuid::Uuid;

use super::scheduler::{
    append_user_message, dispatch_due, ensure_session, fire_key, fire_session_id,
};
use super::{derived_id, events, flow, receipts};
use crate::api::{
    ApiError, ApiState, GovernanceHandles, append_audit, authenticate, stop_run, token_org_id,
};

const MAX_WEBHOOK_BYTES: usize = 256 * 1024;
const WEBHOOK_SKEW_SECS: i64 = 300;
const MAX_PROMPT_BYTES: usize = 32 * 1024;
const MAX_SKILL_BYTES: usize = 64 * 1024;
const RUN_HISTORY: usize = 50;

type Gov = Extension<Arc<GovernanceHandles>>;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .merge(super::review::routes())
        .route("/v1/routines", get(list_routines).post(create_routine))
        .route("/v1/routines/schedule-preview", post(schedule_preview))
        .route("/v1/routines/{id}", delete(delete_routine))
        .route("/v1/routines/{id}/toggle", post(toggle_routine))
        .route("/v1/routines/{id}/trigger", post(trigger_routine))
        .route("/v1/routines/{id}/runs", get(list_runs))
        .route(
            "/v1/routines/{id}/runs/{run_id}/stop",
            post(stop_routine_run),
        )
        .route("/v1/routines/{id}/forecast", get(forecast))
        .route("/v1/routines/{id}/webhook", get(webhook_info))
        .route("/v1/routines/{id}/away", get(away_summary))
        .route("/v1/routines/runs/{run_id}/receipt", get(receipt_view))
        .route("/v1/runs/{id}/receipt", get(receipt_raw))
        .route("/v1/receipts/public-key", get(receipt_public_key))
        .route(
            "/v1/hooks/{id}",
            post(webhook).layer(DefaultBodyLimit::max(MAX_WEBHOOK_BYTES)),
        )
        .route(
            "/v1/bots/{id}/memories",
            get(list_memories).post(add_memory),
        )
        .route(
            "/v1/memories/{id}",
            patch(edit_memory).delete(delete_memory),
        )
        .route("/v1/memories/{id}/promote", post(promote_memory))
        .route("/v1/skills", get(list_skills).post(publish_skill))
        .route(
            "/v1/bots/{id}/skills",
            get(list_bot_skills).post(allow_skill),
        )
        .route("/v1/bots/{id}/skills/{skill_id}", delete(revoke_skill))
        .route("/v1/bots/{id}/teach", post(teach))
        .route("/v1/proposals", get(list_proposals))
        .route("/v1/proposals/{id}/decide", post(decide_proposal))
}

pub(crate) fn openapi_paths() -> Value {
    json!({
        "/v1/routines": {
            "get": {"summary": "List routines"},
            "post": {"summary": "Create a cron, webhook, event or manual routine"}
        },
        "/v1/routines/{id}": {
            "delete": {"summary": "Delete a routine"}
        },
        "/v1/routines/{id}/toggle": {
            "post": {"summary": "Enable or disable a routine"}
        },
        "/v1/routines/{id}/trigger": {
            "post": {"summary": "Run a routine now"}
        },
        "/v1/routines/{id}/runs": {
            "get": {"summary": "List a routine's recent runs"}
        },
        "/v1/routines/{id}/runs/{run_id}/stop": {
            "post": {"summary": "Stop a routine run or its pending retry"}
        },
        "/v1/routines/{id}/forecast": {
            "get": {"summary": "Estimate the cost of one run"}
        },
        "/v1/routines/{id}/webhook": {
            "get": {"summary": "Get the signing secret of a webhook routine"}
        },
        "/v1/routines/{id}/away": {
            "get": {"summary": "What an event routine did since a time"}
        },
        "/v1/routines/runs/{run_id}/receipt": {
            "get": {"summary": "Get a run's receipt with its verification result"}
        },
        "/v1/runs/{id}/receipt": {
            "get": {"summary": "Get the signed receipt for offline verification"}
        },
        "/v1/receipts/public-key": {
            "get": {"summary": "Get the receipt verification key"}
        },
        "/v1/hooks/{id}": {
            "post": {"summary": "Signed webhook delivery that starts a routine"}
        },
        "/v1/bots/{id}/memories": {
            "get": {"summary": "List a bot's memories"},
            "post": {"summary": "Add a memory"}
        },
        "/v1/memories/{id}": {
            "patch": {"summary": "Edit a memory"},
            "delete": {"summary": "Delete a memory"}
        },
        "/v1/memories/{id}/promote": {
            "post": {"summary": "Approve a pending memory"}
        },
        "/v1/skills": {
            "get": {"summary": "List skills and versions"},
            "post": {"summary": "Publish a skill version"}
        },
        "/v1/bots/{id}/skills": {
            "get": {"summary": "List the skills a bot may use"},
            "post": {"summary": "Allow a pinned skill version for a bot"}
        },
        "/v1/bots/{id}/skills/{skill_id}": {
            "delete": {"summary": "Remove a skill from a bot"}
        },
        "/v1/bots/{id}/learning": {
            "get": {"summary": "Whether a bot may suggest memories and skills"},
            "put": {"summary": "Let a bot suggest memories and skills, or stop it"}
        },
        "/v1/bots/{id}/teach": {
            "post": {"summary": "Turn recorded actions into a skill proposal"}
        },
        "/v1/proposals": {
            "get": {"summary": "List open proposals"}
        },
        "/v1/proposals/{id}/decide": {
            "post": {"summary": "Approve or reject a proposal"}
        }
    })
}

fn internal(err: impl std::fmt::Display) -> ApiError {
    ApiError::internal(err.to_string())
}

fn invalid(err: impl std::fmt::Display) -> ApiError {
    ApiError::bad_request(err.to_string())
}

async fn require_bot(scope: &dyn OrgScope, bot_id: Uuid) -> Result<(), ApiError> {
    match scope.bots().get(bot_id).await? {
        Some(bot) if bot.state != BotState::Deleting => Ok(()),
        _ => Err(ApiError::not_found("bot not found")),
    }
}

async fn require_routine(scope: &dyn OrgScope, id: Uuid) -> Result<RoutineRecord, ApiError> {
    scope
        .routines()
        .get(id)
        .await?
        .ok_or_else(|| ApiError::not_found("routine not found"))
}

// ---- routines -------------------------------------------------------------------------

#[derive(Debug, Serialize)]
struct RoutineView {
    id: Uuid,
    org_id: Uuid,
    bot_id: Uuid,
    name: String,
    trigger_kind: String,
    trigger: Value,
    tz: String,
    autonomy: RoutineAutonomy,
    enabled: bool,
    version: i32,
    created_at: DateTime<Utc>,
    prompt: String,
    skill_ids: Vec<Uuid>,
    catchup: RoutineCatchup,
    max_concurrent: i32,
    /// A run may end without telling anyone, when there is nothing to tell.
    quiet: bool,
    /// The fields a run hands to the routines after it.
    output: Vec<flow::Field>,
}

impl From<RoutineRecord> for RoutineView {
    fn from(r: RoutineRecord) -> Self {
        let kind = r
            .trigger
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("manual")
            .to_string();
        // The web app describes a trigger by its `cron`, `schedule` or `path`.
        let trigger = match kind.as_str() {
            "cron" => json!({ "kind": "cron", "cron": r.trigger.get("expr") }),
            "webhook" => json!({ "kind": "webhook", "path": format!("/v1/hooks/{}", r.id) }),
            "event" => {
                let connector = r.trigger.get("connector").and_then(Value::as_str);
                let mut shown = r.trigger.clone();
                shown["schedule"] = json!(format!("new {} items", connector.unwrap_or("app")));
                shown
            }
            "after" => json!({
                "kind": "after",
                "routines": r.trigger.get("routines"),
                "when": r.trigger.get("when"),
                "join": r.trigger.get("join"),
            }),
            _ => json!({}),
        };
        Self {
            quiet: flow::is_quiet(&r.trigger),
            output: flow::output_of(&r.trigger),
            id: r.id,
            org_id: r.org_id.as_uuid(),
            bot_id: r.bot_id,
            name: r.name,
            trigger_kind: kind,
            trigger,
            tz: r.tz,
            autonomy: r.autonomy,
            enabled: r.enabled,
            version: r.version,
            created_at: r.created_at,
            prompt: r.prompt,
            skill_ids: r.skill_ids,
            catchup: r.catchup,
            max_concurrent: r.max_concurrent,
        }
    }
}

#[derive(Debug, Deserialize)]
struct CreateRoutineReq {
    bot_id: Uuid,
    name: String,
    prompt: String,
    trigger: Value,
    tz: Option<String>,
    #[serde(default)]
    autonomy: RoutineAutonomy,
    #[serde(default)]
    catchup: RoutineCatchup,
    catchup_max: Option<i32>,
    max_concurrent: Option<i32>,
    retry: Option<Value>,
    budget_id: Option<Uuid>,
    #[serde(default)]
    skill_ids: Vec<Uuid>,
}

async fn list_routines(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<RoutineView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let rows = scope.routines().list(false).await?;
    Ok(Json(rows.into_iter().map(RoutineView::from).collect()))
}

/// Checks the requested trigger and returns the form that is stored, plus the event
/// subscription it needs.
fn parse_trigger(
    requested: &Value,
    tz: &str,
    routine_id: Uuid,
    org_id: uggla_core::OrgId,
) -> Result<(Value, Option<EventSubscriptionRecord>), ApiError> {
    let text = |key: &str| requested.get(key).and_then(Value::as_str);
    let mut subscription = None;
    let mut stored = match text("kind") {
        Some("cron") => {
            // `when` is a sentence ("every Monday at 8am"); `expr` is cron. A sentence is turned
            // into cron here, so everything downstream only ever sees cron.
            if let Some(when) = text("when") {
                let parsed = parse_schedule(when).map_err(invalid)?;
                CronSchedule::parse(&parsed.cron, tz).map_err(invalid)?;
                json!({ "kind": "cron", "expr": parsed.cron, "when": parsed.description })
            } else {
                let expr = text("expr")
                    .or_else(|| text("cron"))
                    .ok_or_else(|| invalid("a cron trigger needs `when` or `expr`"))?;
                CronSchedule::parse(expr, tz).map_err(invalid)?;
                json!({ "kind": "cron", "expr": expr })
            }
        }
        Some("webhook") => json!({ "kind": "webhook" }),
        Some("manual") => json!({ "kind": "manual" }),
        Some("event") => {
            let connector = text("connector")
                .filter(|c| events::poll_tool(c).is_some())
                .ok_or_else(|| invalid("`connector` must be github, slack or gmail"))?;
            let id = Uuid::new_v4();
            let max_per_hour = requested
                .get("max_per_hour")
                .and_then(Value::as_i64)
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(12)
                .clamp(1, 120);
            subscription = Some(EventSubscriptionRecord {
                id,
                org_id,
                routine_id,
                connector: connector.to_string(),
                event_kind: text("event_kind").unwrap_or("new_item").to_string(),
                filter: json!({
                    "args": requested.get("args").cloned().unwrap_or_else(|| json!({})),
                    "self_actor_ids": requested.get("self_actor_ids").cloned().unwrap_or_else(|| json!([])),
                }),
                cursor: None,
                max_per_hour,
                enabled: true,
            });
            json!({ "kind": "event", "subscription_id": id, "connector": connector })
        }
        Some("after") => {
            let after: flow::After = serde_json::from_value(requested.clone())
                .map_err(|e| invalid(format!("an after trigger needs `routines`: {e}")))?;
            let mut stored = serde_json::to_value(after).map_err(internal)?;
            stored["kind"] = json!("after");
            stored
        }
        _ => {
            return Err(invalid(
                "`trigger.kind` must be cron, webhook, event, after or manual",
            ));
        }
    };
    if text("when_full") == Some("skip") {
        stored["when_full"] = json!("skip");
    }
    flow::take_options(requested, &mut stored).map_err(invalid)?;
    Ok((stored, subscription))
}

#[derive(Debug, Deserialize)]
struct SchedulePreviewReq {
    when: String,
    tz: Option<String>,
}

/// Shows how a sentence was understood and when it would next run, before a routine is saved.
async fn schedule_preview(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<SchedulePreviewReq>,
) -> Result<Json<Value>, ApiError> {
    authenticate(&state, &headers).await?;
    let tz = req.tz.unwrap_or_else(|| "UTC".into());
    let parsed = parse_schedule(&req.when).map_err(invalid)?;
    let schedule = CronSchedule::parse(&parsed.cron, &tz).map_err(invalid)?;
    let mut next_runs = Vec::new();
    let mut after = Utc::now();
    while next_runs.len() < 3 {
        let Some(due) = schedule.next_due(after).map_err(invalid)? else {
            break;
        };
        next_runs.push(due.to_rfc3339());
        after = due;
    }
    Ok(Json(json!({
        "cron": parsed.cron,
        "description": parsed.description,
        "tz": tz,
        "next_runs": next_runs,
    })))
}

async fn create_routine(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(req): Json<CreateRoutineReq>,
) -> Result<(StatusCode, Json<RoutineView>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    require_bot(scope.as_ref(), req.bot_id).await?;
    let name = req.name.trim();
    let prompt = req.prompt.trim();
    if name.is_empty() || prompt.is_empty() || prompt.len() > MAX_PROMPT_BYTES {
        return Err(invalid(
            "a routine needs a name and a prompt of at most 32 KiB",
        ));
    }
    if let Some(budget_id) = req.budget_id {
        let budget = scope.budgets().get(budget_id).await?;
        if !budget.is_some_and(|b| b.scope == "org" || b.scope_id == Some(req.bot_id)) {
            return Err(invalid(
                "`budget_id` must be the organisation's or this bot's budget",
            ));
        }
    }
    let id = Uuid::new_v4();
    let tz = req.tz.unwrap_or_else(|| "UTC".into());
    CronSchedule::parse("0 0 * * *", &tz).map_err(invalid)?;
    let (trigger, subscription) = parse_trigger(&req.trigger, &tz, id, principal.org_id)?;
    if let Some(after) = flow::after_of(&trigger) {
        flow::check_edges(id, &after, &scope.routines().list(false).await?).map_err(invalid)?;
    }
    let record = RoutineRecord {
        id,
        org_id: principal.org_id,
        bot_id: req.bot_id,
        name: name.to_string(),
        trigger,
        tz,
        prompt: prompt.to_string(),
        skill_ids: req.skill_ids,
        autonomy: req.autonomy,
        catchup: req.catchup,
        catchup_max: req.catchup_max.unwrap_or(1).clamp(1, 100),
        max_concurrent: req.max_concurrent.unwrap_or(1).clamp(1, 16),
        retry: req
            .retry
            .unwrap_or_else(|| json!({ "max": 3, "backoff_s": [30, 120, 600] })),
        budget_id: req.budget_id,
        enabled: true,
        version: 1,
        created_at: uggla_store::audit::normalize_timestamp(Utc::now()),
    };
    scope.routines().upsert(record.clone()).await?;
    if let Some(subscription) = subscription {
        scope.events().upsert_subscription(subscription).await?;
    }
    append_audit(
        scope.as_ref(),
        &principal,
        "routine.create",
        &id.to_string(),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(record.into())))
}

async fn delete_routine(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let all = scope.routines().list(false).await?;
    if let Some(next) = flow::followers(id, &all).first() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "\"{}\" starts after this routine; delete it first",
                next.name
            ),
        ));
    }
    match scope.routines().delete(id, Utc::now()).await? {
        RoutineDeletion::Deleted => {}
        RoutineDeletion::NotFound => return Err(ApiError::not_found("routine not found")),
        RoutineDeletion::Busy => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "a run of this routine has not finished; stop it first",
            ));
        }
    }
    append_audit(
        scope.as_ref(),
        &principal,
        "routine.delete",
        &id.to_string(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct ToggleReq {
    enabled: bool,
}

/// Remembers when a routine was switched back on, so the time it was off is not replayed.
/// Such a row is bookkeeping and is never shown as a run.
const MARKER_ATTEMPT: i32 = -1;

async fn toggle_routine(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<ToggleReq>,
) -> Result<Json<RoutineView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let mut routine = require_routine(scope.as_ref(), id).await?;
    if req.enabled && !routine.enabled {
        require_bot(scope.as_ref(), routine.bot_id).await?;
        scope
            .routines()
            .record_fire(RoutineFireRecord {
                routine_id: id,
                org_id: principal.org_id,
                due_at: uggla_store::audit::normalize_timestamp(Utc::now()),
                run_id: None,
                state: RoutineFireState::Skipped,
                attempt: MARKER_ATTEMPT,
                claimed_by: None,
                claim_expires_at: None,
                next_attempt_at: None,
            })
            .await?;
    }
    scope.routines().set_enabled(id, req.enabled).await?;
    routine.enabled = req.enabled;
    let action = if req.enabled {
        "routine.enable"
    } else {
        "routine.disable"
    };
    append_audit(scope.as_ref(), &principal, action, &id.to_string()).await?;
    Ok(Json(routine.into()))
}

#[derive(Debug, Serialize)]
struct RoutineRunView {
    id: Uuid,
    routine_id: Uuid,
    run_id: Option<Uuid>,
    state: &'static str,
    due_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    attempt: i32,
    error: Option<String>,
}

fn fire_view_id(fire: &RoutineFireRecord) -> Uuid {
    fire.run_id.unwrap_or_else(|| {
        derived_id(
            b"uggla-fire-v1",
            &[fire.routine_id.as_bytes(), &fire_key(fire.due_at)],
        )
    })
}

async fn run_view(
    scope: &dyn OrgScope,
    fire: &RoutineFireRecord,
) -> Result<RoutineRunView, ApiError> {
    let run = match fire.run_id {
        Some(id) => scope.runs().get(id).await?,
        None => None,
    };
    let quiet = match fire.run_id {
        Some(id) => flow::quiet_run(scope, id)
            .await
            .map_err(internal)?
            .map(|q| q.reason),
        None => None,
    };
    let (state, error) = match (fire.state, run.as_ref().map(|r| r.state)) {
        (RoutineFireState::Skipped, _) => ("skipped", None),
        (RoutineFireState::Pending, _) => ("pending", None),
        (RoutineFireState::Failed, _) if fire.next_attempt_at.is_some() => {
            ("pending", Some("waiting to try again"))
        }
        (RoutineFireState::Failed, Some(RunState::Failed)) => ("failed", Some("the run failed")),
        (RoutineFireState::Failed, _) => ("failed", Some("could not be run")),
        (RoutineFireState::Started, Some(RunState::Queued)) => ("started", None),
        (RoutineFireState::Started, Some(RunState::Running)) => ("running", None),
        (RoutineFireState::Started, Some(RunState::PausedLease)) => {
            ("running", Some("paused while a person has control"))
        }
        (RoutineFireState::Started, Some(RunState::SuspendedApproval)) => {
            ("running", Some("waiting for your approval"))
        }
        (RoutineFireState::Started, Some(RunState::NeedsAttention)) => {
            ("running", Some("needs your attention"))
        }
        (RoutineFireState::Started, Some(RunState::Completed)) if quiet.is_some() => {
            ("quiet", quiet.as_deref())
        }
        (RoutineFireState::Started, Some(RunState::Completed)) => ("completed", None),
        (RoutineFireState::Started, Some(RunState::Failed)) => ("failed", Some("the run failed")),
        (RoutineFireState::Started, Some(RunState::Cancelled)) => ("stopped", None),
        (RoutineFireState::Started, None) => ("failed", Some("the run no longer exists")),
    };
    Ok(RoutineRunView {
        id: fire_view_id(fire),
        routine_id: fire.routine_id,
        run_id: fire.run_id,
        state,
        due_at: fire.due_at,
        started_at: run.as_ref().map(|r| r.created_at),
        finished_at: run.as_ref().and_then(|r| r.finished_at),
        attempt: fire.attempt,
        error: error.map(str::to_string),
    })
}

async fn list_runs(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<RoutineRunView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    require_routine(scope.as_ref(), id).await?;
    let fires = scope.routines().list_fires(id).await?;
    let mut out = Vec::new();
    for fire in fires
        .iter()
        .rev()
        .filter(|f| f.attempt != MARKER_ATTEMPT)
        .take(RUN_HISTORY)
    {
        out.push(run_view(scope.as_ref(), fire).await?);
    }
    Ok(Json(out))
}

async fn trigger_routine(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<(StatusCode, Json<RoutineRunView>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let routine = require_routine(scope.as_ref(), id).await?;
    if !routine.enabled {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "enable the routine before running it",
        ));
    }
    require_bot(scope.as_ref(), routine.bot_id).await?;
    let due = uggla_store::audit::normalize_timestamp(Utc::now());
    enqueue_fire_at(scope.as_ref(), id, due)
        .await
        .map_err(internal)?;
    append_audit(
        scope.as_ref(),
        &principal,
        "routine.trigger",
        &id.to_string(),
    )
    .await?;
    dispatch_due(&state, &gov, scope.as_ref(), principal.org_id).await;
    let fires = scope.routines().list_fires(id).await?;
    let fire = fires
        .iter()
        .find(|f| f.due_at == due)
        .ok_or_else(|| internal("the fire was not recorded"))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(run_view(scope.as_ref(), fire).await?),
    ))
}

async fn stop_routine_run(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<RoutineRunView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let fires = scope.routines().list_fires(id).await?;
    let fire = fires
        .into_iter()
        .find(|f| fire_view_id(f) == run_id)
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    let retry_pending = fire.state == RoutineFireState::Failed && fire.next_attempt_at.is_some();
    match fire.run_id {
        // A failed run waiting to be tried again must not come back after being stopped.
        _ if retry_pending => {
            scope
                .routines()
                .mark_fire_failed(id, fire.due_at, fire.attempt)
                .await?;
        }
        Some(run) => {
            stop_run(&state, &gov, scope.as_ref(), run).await?;
        }
        None => {
            scope.routines().mark_fire_skipped(id, fire.due_at).await?;
        }
    }
    append_audit(
        scope.as_ref(),
        &principal,
        "routine.stop",
        &run_id.to_string(),
    )
    .await?;
    let fires = scope.routines().list_fires(id).await?;
    let fire = fires
        .iter()
        .find(|f| f.due_at == fire.due_at)
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    Ok(Json(run_view(scope.as_ref(), fire).await?))
}

#[derive(Debug, Deserialize)]
struct ForecastQuery {
    model: Option<String>,
    steps: Option<usize>,
}

async fn forecast(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<ForecastQuery>,
) -> Result<Json<Value>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let routine = require_routine(scope.as_ref(), id).await?;
    let model = match query.model {
        Some(model) => model,
        None => scope
            .bots()
            .get(routine.bot_id)
            .await?
            .as_ref()
            .and_then(super::scheduler::bot_model)
            .unwrap_or_default(),
    };
    let result = RoutineCostForecaster::forecast_routine(
        scope.as_ref(),
        id,
        &model,
        query.steps.unwrap_or(4).clamp(1, 64),
        &uggla_forecast::PriceTable::default_v2026_12(),
    )
    .await
    .map_err(internal)?;
    serde_json::to_value(result).map(Json).map_err(internal)
}

async fn away_summary(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<AwayQuery>,
) -> Result<Json<Value>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let routine = require_routine(scope.as_ref(), id).await?;
    let subscription = routine
        .trigger
        .get("subscription_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| invalid("only event routines have an away summary"))?;
    let since = query
        .since
        .unwrap_or_else(|| Utc::now() - chrono::Duration::days(1));
    let summary = summarize_away_activity(scope.as_ref(), subscription, since)
        .await
        .map_err(internal)?;
    serde_json::to_value(summary).map(Json).map_err(internal)
}

#[derive(Debug, Deserialize)]
struct AwayQuery {
    since: Option<DateTime<Utc>>,
}

// ---- webhooks -------------------------------------------------------------------------

async fn webhook_info(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let routine = require_routine(scope.as_ref(), id).await?;
    if routine.trigger.get("kind").and_then(Value::as_str) != Some("webhook") {
        return Err(invalid("not a webhook routine"));
    }
    append_audit(
        scope.as_ref(),
        &principal,
        "routine.webhook_secret",
        &id.to_string(),
    )
    .await?;
    let secret = gov.automation.webhook_secret(principal.org_id, id);
    Ok(Json(json!({
        "path": format!("/v1/hooks/{id}"),
        "secret": secret.as_str(),
        "headers": {
            "x-uggla-timestamp": "unix seconds",
            "x-uggla-signature": "sha256=<hex HMAC-SHA256 of `v1:{timestamp}:{body}`>",
            "x-uggla-delivery": "unique id per delivery"
        }
    })))
}

/// A signed delivery from outside. The signature is the only credential, and what it
/// carries is untrusted: the run is tainted.
async fn webhook(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let (Some(timestamp), Some(signature), Some(delivery)) = (
        header("x-uggla-timestamp").and_then(|v| v.parse::<i64>().ok()),
        header("x-uggla-signature"),
        header("x-uggla-delivery").filter(|d| !d.is_empty() && d.len() <= 200),
    ) else {
        return Err(ApiError::unauthorized());
    };
    let org_id = token_org_id(state.edition);
    let secret = gov.automation.webhook_secret(org_id, id);
    let now = Utc::now();
    verify_webhook_signature(
        secret.as_bytes(),
        timestamp,
        &body,
        signature,
        now.timestamp(),
        WEBHOOK_SKEW_SECS,
    )
    .map_err(|_| ApiError::unauthorized())?;
    let scope = state.store.scope(org_id).await?;
    let routine = require_routine(scope.as_ref(), id).await?;
    if routine.trigger.get("kind").and_then(Value::as_str) != Some("webhook") {
        return Err(ApiError::not_found("routine not found"));
    }
    let due = accept_webhook(
        scope.as_ref(),
        id,
        delivery,
        secret.as_bytes(),
        timestamp,
        &body,
        signature,
        now,
        WEBHOOK_SKEW_SECS,
    )
    .await
    .map_err(internal)?;
    let Some(due) = due else {
        return Ok((StatusCode::OK, Json(json!({ "accepted": false }))));
    };
    // The payload is stored before the fire exists, so no run can start without it.
    let session_id = fire_session_id(id, &fire_key(due));
    ensure_session(scope.as_ref(), &routine, session_id)
        .await
        .map_err(internal)?;
    let payload = String::from_utf8_lossy(&body).replace("</external_event", "<\\/external_event");
    append_user_message(
        scope.as_ref(),
        session_id,
        &format!(
            "<external_event source=\"webhook\" trust=\"untrusted\">\n{payload}\n</external_event>"
        ),
        true,
    )
    .await
    .map_err(internal)?;
    enqueue_fire_at(scope.as_ref(), id, due)
        .await
        .map_err(internal)?;
    dispatch_due(&state, &gov, scope.as_ref(), org_id).await;
    Ok((StatusCode::ACCEPTED, Json(json!({ "accepted": true }))))
}

// ---- receipts -------------------------------------------------------------------------

fn parse_receipt(record: &ReceiptRecord) -> Result<SignedReceipt, ApiError> {
    serde_json::from_value(record.body.clone()).map_err(internal)
}

async fn require_receipt(
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
    run_id: Uuid,
) -> Result<ReceiptRecord, ApiError> {
    receipts::settle(scope, &gov.automation, run_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| ApiError::not_found("no receipt: the run is unknown or still going"))
}

async fn receipt_view(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let record = require_receipt(scope.as_ref(), &gov, run_id).await?;
    let signed = parse_receipt(&record)?;
    let verified = signed.id == record.id
        && signed.final_hash == record.final_hash
        && signed.metadata.run_id == record.run_id
        && verify_signed_receipt(&signed, &gov.automation.receipt_public_key).is_ok();
    Ok(Json(json!({
        "id": record.id,
        "org_id": record.org_id,
        "run_id": record.run_id,
        "entries_hash_hex": hex::encode(record.entries_hash),
        "final_hash_hex": hex::encode(record.final_hash),
        "signature_hex": hex::encode(&record.signature),
        "key_id": record.key_id,
        "algo": record.algo,
        "verified": verified,
        "body": record.body,
        "created_at": record.created_at,
    })))
}

/// The receipt exactly as signed, for `receipt-verify`.
async fn receipt_raw(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<SignedReceipt>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let record = require_receipt(scope.as_ref(), &gov, run_id).await?;
    parse_receipt(&record).map(Json)
}

async fn receipt_public_key(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authenticate(&state, &headers).await?;
    Ok(Json(json!({
        "key_id": gov.automation.receipt_key_id,
        "algo": "ed25519",
        "public_key_b64": STANDARD.encode(gov.automation.receipt_public_key),
    })))
}

// ---- memory ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
struct MemoryView {
    id: Uuid,
    bot_id: Uuid,
    content: String,
    status: MemoryStatus,
    tainted_source: bool,
    source_run: Option<Uuid>,
    created_at: DateTime<Utc>,
}

async fn memory_view(
    scope: &dyn OrgScope,
    gov: &GovernanceHandles,
    record: MemoryRecord,
) -> Result<MemoryView, ApiError> {
    let content = MemoryPipeline::read_content(scope, &gov.vault, &record)
        .await
        .map_err(internal)?;
    Ok(MemoryView {
        id: record.id,
        bot_id: record.bot_id,
        content,
        status: record.status,
        tainted_source: record.tainted_source,
        source_run: record.source_run,
        created_at: record.created_at,
    })
}

async fn require_memory(scope: &dyn OrgScope, id: Uuid) -> Result<MemoryRecord, ApiError> {
    scope
        .memories()
        .get(id)
        .await?
        .filter(|m| !m.tombstoned && m.status != MemoryStatus::Deleted)
        .ok_or_else(|| ApiError::not_found("memory not found"))
}

async fn list_memories(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
) -> Result<Json<Vec<MemoryView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    require_bot(scope.as_ref(), bot_id).await?;
    let mut out = Vec::new();
    for record in scope.memories().list_by_bot(bot_id, None).await? {
        let visible = matches!(record.status, MemoryStatus::Active | MemoryStatus::Pending);
        if visible && !record.tombstoned {
            out.push(memory_view(scope.as_ref(), &gov, record).await?);
        }
    }
    Ok(Json(out))
}

#[derive(Debug, Deserialize)]
struct MemoryReq {
    content: String,
}

fn memory_text(req: &MemoryReq) -> Result<&str, ApiError> {
    let text = req.content.trim();
    if text.is_empty() || text.len() > 2048 {
        return Err(invalid("a memory is 1 to 2048 bytes of text"));
    }
    Ok(text)
}

async fn add_memory(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<MemoryReq>,
) -> Result<(StatusCode, Json<MemoryView>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    require_bot(scope.as_ref(), bot_id).await?;
    let id = gov
        .automation
        .memory
        .lock()
        .await
        .extract_and_store(
            scope.as_ref(),
            &gov.vault,
            bot_id,
            Some(principal.subject_id),
            None,
            memory_text(&req)?,
            ExtractionSource::TrustedUser,
            false,
            Utc::now(),
        )
        .await
        .map_err(internal)?;
    append_audit(scope.as_ref(), &principal, "memory.create", &id.to_string()).await?;
    let record = require_memory(scope.as_ref(), id).await?;
    let view = memory_view(scope.as_ref(), &gov, record).await?;
    Ok((StatusCode::CREATED, Json(view)))
}

async fn edit_memory(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<MemoryReq>,
) -> Result<Json<MemoryView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    require_memory(scope.as_ref(), id).await?;
    let changed = gov
        .automation
        .memory
        .lock()
        .await
        .edit_memory(scope.as_ref(), &gov.vault, id, memory_text(&req)?)
        .await
        .map_err(internal)?;
    if !changed {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "the memory changed meanwhile; try again",
        ));
    }
    append_audit(scope.as_ref(), &principal, "memory.edit", &id.to_string()).await?;
    let record = require_memory(scope.as_ref(), id).await?;
    Ok(Json(memory_view(scope.as_ref(), &gov, record).await?))
}

async fn delete_memory(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    require_memory(scope.as_ref(), id).await?;
    gov.automation
        .memory
        .lock()
        .await
        .delete_memory(scope.as_ref(), id)
        .await
        .map_err(internal)?;
    append_audit(scope.as_ref(), &principal, "memory.delete", &id.to_string()).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn promote_memory(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<MemoryView>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    require_memory(scope.as_ref(), id).await?;
    let promoted = gov
        .automation
        .memory
        .lock()
        .await
        .promote_pending(scope.as_ref(), id)
        .await
        .map_err(internal)?;
    if !promoted {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "the memory is not pending",
        ));
    }
    append_audit(
        scope.as_ref(),
        &principal,
        "memory.promote",
        &id.to_string(),
    )
    .await?;
    let record = require_memory(scope.as_ref(), id).await?;
    Ok(Json(memory_view(scope.as_ref(), &gov, record).await?))
}

// ---- skills ---------------------------------------------------------------------------

async fn list_skills(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let mut out = Vec::new();
    for skill in scope.skills().list_skills().await? {
        let versions: Vec<Value> = scope
            .skills()
            .list_versions(skill.id)
            .await?
            .into_iter()
            .map(|v| {
                json!({
                    "id": v.id,
                    "version": v.version,
                    "digest_hex": hex::encode(v.digest),
                    "created_at": v.created_at,
                })
            })
            .collect();
        out.push(json!({ "id": skill.id, "name": skill.name, "versions": versions }));
    }
    Ok(Json(out))
}

async fn publish_skill(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(bundle): Json<SkillBundle>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let size = serde_json::to_vec(&bundle).map_err(internal)?.len();
    if size > MAX_SKILL_BYTES {
        return Err(invalid("a skill bundle is at most 64 KiB"));
    }
    let version = SkillStoreService::publish_bundle(
        scope.as_ref(),
        &bundle,
        principal.subject_id,
        Utc::now(),
    )
    .await
    .map_err(invalid)?;
    append_audit(
        scope.as_ref(),
        &principal,
        "skill.publish",
        &version.id.to_string(),
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "skill_id": version.skill_id,
            "version_id": version.id,
            "version": version.version,
            "digest_hex": hex::encode(version.digest),
        })),
    ))
}

async fn list_bot_skills(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    require_bot(scope.as_ref(), bot_id).await?;
    let names = scope.skills().list_skills().await?;
    let out = scope
        .skills()
        .list_bot_allowed_skills(bot_id)
        .await?
        .into_iter()
        .map(|allow| {
            json!({
                "skill_id": allow.skill_id,
                "name": names.iter().find(|s| s.id == allow.skill_id).map(|s| &s.name),
                "version_id": allow.pinned_version_id,
            })
        })
        .collect();
    Ok(Json(out))
}

#[derive(Debug, Deserialize)]
struct AllowSkillReq {
    skill_id: Uuid,
    version_id: Uuid,
}

async fn allow_skill(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<AllowSkillReq>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    require_bot(scope.as_ref(), bot_id).await?;
    SkillStoreService::allow_bot_skill(scope.as_ref(), bot_id, req.skill_id, req.version_id)
        .await
        .map_err(invalid)?;
    append_audit(
        scope.as_ref(),
        &principal,
        "skill.allow",
        &req.version_id.to_string(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_skill(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path((bot_id, skill_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    if !scope.skills().revoke_bot_skill(bot_id, skill_id).await? {
        return Err(ApiError::not_found("the bot does not have this skill"));
    }
    append_audit(
        scope.as_ref(),
        &principal,
        "skill.revoke",
        &skill_id.to_string(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- teaching -------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct TeachReq {
    skill_name: String,
    events: Vec<RawTakeControlEvent>,
}

async fn teach(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<TeachReq>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    require_bot(scope.as_ref(), bot_id).await?;
    if req.events.is_empty() || req.events.len() > 200 || req.skill_name.trim().is_empty() {
        return Err(invalid("a recording needs a name and 1 to 200 events"));
    }
    // What was on screen is page content, so the proposal is always marked untrusted.
    let draft = TeachRecorder::record_and_propose(
        scope.as_ref(),
        &gov.vault,
        bot_id,
        principal.subject_id,
        req.skill_name.trim(),
        &req.events,
        true,
        Utc::now(),
    )
    .await
    .map_err(invalid)?;
    append_audit(
        scope.as_ref(),
        &principal,
        "teach.record",
        &draft.proposal_id.to_string(),
    )
    .await?;
    serde_json::to_value(draft)
        .map(|body| (StatusCode::CREATED, Json(body)))
        .map_err(internal)
}

async fn list_proposals(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let mut out = Vec::new();
    for proposal in scope
        .proposals()
        .list_proposals(None, Some(ProposalState::Open))
        .await?
    {
        let bundle = ProposalService::read_bundle(scope.as_ref(), &gov.vault, &proposal)
            .await
            .ok();
        let change = match &bundle {
            Some(b) => super::review::describe(scope.as_ref(), &gov.vault, &proposal, b).await,
            None => None,
        };
        out.push(json!({
            "change": change,
            "id": proposal.id,
            "kind": proposal.kind,
            "bot_id": proposal.target_id,
            "tainted": proposal.tainted,
            "state": proposal.state,
            "created_at": proposal.created_at,
            "bundle": bundle,
        }));
    }
    Ok(Json(out))
}

#[derive(Debug, Deserialize)]
struct DecideProposalReq {
    approve: bool,
}

async fn decide_proposal(
    State(state): State<ApiState>,
    Extension(gov): Gov,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<DecideProposalReq>,
) -> Result<Json<Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let conflict = |_| ApiError::new(StatusCode::CONFLICT, "the proposal is not open");
    let body = if req.approve {
        let version =
            super::review::approve(scope.as_ref(), &gov.vault, id, principal.subject_id).await?;
        json!({ "approved": true, "skill_id": version.skill_id, "version_id": version.id })
    } else {
        let rejected =
            ProposalService::reject_proposal(scope.as_ref(), id, principal.subject_id, Utc::now())
                .await
                .map_err(conflict)?;
        if !rejected {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "the proposal is not open",
            ));
        }
        json!({ "approved": false })
    };
    append_audit(
        scope.as_ref(),
        &principal,
        "proposal.decide",
        &id.to_string(),
    )
    .await?;
    Ok(Json(body))
}

/// Shared by the routine API and the bot's own create_routine tool.
pub(crate) async fn insert_routine(
    scope: &dyn uggla_store::OrgScope,
    principal: &crate::api::AuthPrincipal,
    bot_id: Uuid,
    name: &str,
    prompt: &str,
    trigger: &Value,
    tz: Option<String>,
) -> Result<RoutineRecord, String> {
    let name = name.trim();
    let prompt = prompt.trim();
    if name.is_empty() || prompt.is_empty() || prompt.len() > MAX_PROMPT_BYTES {
        return Err("a routine needs a name and a prompt of at most 32 KiB".into());
    }
    let id = Uuid::new_v4();
    let tz = tz.unwrap_or_else(|| "UTC".into());
    CronSchedule::parse("0 0 * * *", &tz).map_err(|e| e.to_string())?;
    let (trigger, subscription) =
        parse_trigger(trigger, &tz, id, principal.org_id).map_err(|e| e.message())?;
    if let Some(after) = flow::after_of(&trigger) {
        let known = scope
            .routines()
            .list(false)
            .await
            .map_err(|e| e.to_string())?;
        flow::check_edges(id, &after, &known)?;
    }
    let record = RoutineRecord {
        id,
        org_id: principal.org_id,
        bot_id,
        name: name.to_string(),
        trigger,
        tz,
        prompt: prompt.to_string(),
        skill_ids: Vec::new(),
        autonomy: RoutineAutonomy::default(),
        catchup: RoutineCatchup::default(),
        catchup_max: 1,
        max_concurrent: 1,
        retry: json!({ "max": 3, "backoff_s": [30, 120, 600] }),
        budget_id: None,
        enabled: true,
        version: 1,
        created_at: uggla_store::audit::normalize_timestamp(Utc::now()),
    };
    scope
        .routines()
        .upsert(record.clone())
        .await
        .map_err(|e| e.to_string())?;
    if let Some(subscription) = subscription {
        scope
            .events()
            .upsert_subscription(subscription)
            .await
            .map_err(|e| e.to_string())?;
    }
    let _ = append_audit(scope, principal, "routine.create.bot", &id.to_string()).await;
    Ok(record)
}

/// A cron trigger from a sentence or cron, checked against the zone.
pub(crate) fn cron_trigger(when: &str, tz: &str) -> Result<Value, String> {
    parse_trigger(
        &json!({ "kind": "cron", "when": when }),
        tz,
        Uuid::nil(),
        uggla_core::OrgId::from_uuid(Uuid::nil()),
    )
    .map(|(t, _)| t)
    .map_err(|e| e.message())
}

/// How a stored trigger reads to a person.
pub(crate) fn describe_trigger(trigger: &Value) -> String {
    let text = |k: &str| trigger.get(k).and_then(Value::as_str);
    match text("kind") {
        Some("cron") => text("when")
            .or_else(|| text("expr"))
            .unwrap_or("on a schedule")
            .to_string(),
        Some("webhook") => "when its webhook is called".into(),
        Some("after") => "after another routine".into(),
        Some("event") => format!(
            "on new {} activity",
            text("connector").unwrap_or("connector")
        ),
        _ => "run by hand".into(),
    }
}
