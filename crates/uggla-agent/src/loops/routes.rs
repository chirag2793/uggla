//! HTTP routes for the loops (spec 018).

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::Utc;
use serde_json::{Value, json};
use uggla_llm::ProviderCallContext;
use uuid::Uuid;

use super::evals::{ReplayReport, ReplayRequest};
use super::experiments::{Experiment, ExperimentRequest};
use super::gate::Verdict;
use super::goal::GoalSpec;
use super::model::OneShot;
use super::policy::PolicyReport;
use crate::api::{ApiError, ApiState, GovernanceHandles, append_audit, authenticate};
use crate::automation::receipts;

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route(
            "/v1/runs/{id}/goal",
            get(get_run_goal).put(put_run_goal).delete(delete_run_goal),
        )
        .route("/v1/runs/{id}/verification", get(run_verification))
        .route("/v1/runs/{id}/trace", get(run_trace))
        .route(
            "/v1/routines/{id}/goal",
            get(get_routine_goal)
                .put(put_routine_goal)
                .delete(delete_routine_goal),
        )
        .route("/v1/policy/suggestions", get(policy_report))
        .route(
            "/v1/policy/suggestions/{id}/accept",
            post(accept_suggestion),
        )
        .route(
            "/v1/policy/suggestions/{id}/dismiss",
            post(dismiss_suggestion),
        )
        .route("/v1/policy/reviewed", post(mark_policy_reviewed))
        .route("/v1/policy/rules", get(list_rules))
        .route("/v1/policy/rules/{id}", axum::routing::delete(delete_rule))
        .route("/v1/evals/replay", post(replay_evals))
        .route(
            "/v1/experiments",
            get(list_experiments).post(start_experiment),
        )
        .route("/v1/experiments/{id}", get(get_experiment))
        .route("/v1/experiments/{id}/promote", post(promote_experiment))
        .route("/v1/experiments/{id}/reject", post(reject_experiment))
}

pub(crate) fn openapi_paths() -> Value {
    json!({
        "/v1/runs/{id}/goal": {
            "get": {"summary": "The goal a run must meet before it may finish"},
            "put": {"summary": "Set a goal on a run that has not finished"},
            "delete": {"summary": "Remove a run's goal"}
        },
        "/v1/runs/{id}/verification": {
            "get": {"summary": "A run's goal-check verdicts, round by round"}
        },
        "/v1/runs/{id}/trace": {
            "get": {"summary": "A run as OpenTelemetry spans (OTLP/JSON), metadata only"}
        },
        "/v1/routines/{id}/goal": {
            "get": {"summary": "The goal every run of a routine gets"},
            "put": {"summary": "Set a routine's goal"},
            "delete": {"summary": "Remove a routine's goal"}
        },
        "/v1/policy/suggestions": {
            "get": {"summary": "Suggested rules, unused rules and policy drift"}
        },
        "/v1/policy/suggestions/{id}/accept": {
            "post": {"summary": "Add the rule a suggestion proposes"}
        },
        "/v1/policy/suggestions/{id}/dismiss": {
            "post": {"summary": "Hide a suggestion"}
        },
        "/v1/policy/reviewed": {
            "post": {"summary": "Mark the current rules as reviewed"}
        },
        "/v1/policy/rules": {
            "get": {"summary": "The standing rules that apply now, such as what \"always approve\" allowed"}
        },
        "/v1/policy/rules/{id}": {
            "delete": {"summary": "Remove a standing rule, so the bot asks again"}
        },
        "/v1/evals/replay": {
            "post": {"summary": "Judge recorded runs again against their goal checks"}
        },
        "/v1/experiments": {
            "get": {"summary": "Experiments that score prompt and model variants"},
            "post": {"summary": "Start an experiment"}
        },
        "/v1/experiments/{id}": {
            "get": {"summary": "One experiment and its scores"}
        },
        "/v1/experiments/{id}/promote": {
            "post": {"summary": "Apply the recommended variant to the bot"}
        },
        "/v1/experiments/{id}/reject": {
            "post": {"summary": "Close an experiment without applying it"}
        }
    })
}

fn bad(e: impl ToString) -> ApiError {
    ApiError::bad_request(e.to_string())
}

async fn get_run_goal(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<Option<GoalSpec>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    Ok(Json(super::goal::load_run_goal(&*scope, run_id).await?))
}

async fn put_run_goal(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
    Json(goal): Json<GoalSpec>,
) -> Result<Json<GoalSpec>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    if receipts::is_finished(run.state) {
        return Err(ApiError::bad_request("the run has already finished"));
    }
    goal.validate().map_err(ApiError::bad_request)?;
    super::goal::save_run_goal(&*scope, run_id, &goal).await?;
    append_audit(&*scope, &principal, "goal.set", &run_id.to_string()).await?;
    Ok(Json(goal))
}

async fn delete_run_goal(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let removed = scope
        .loop_docs()
        .delete(super::goal::RUN_GOAL, run_id)
        .await?;
    if removed {
        append_audit(&*scope, &principal, "goal.removed", &run_id.to_string()).await?;
    }
    Ok(Json(json!({ "removed": removed })))
}

async fn run_verification(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<Vec<Verdict>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    Ok(Json(super::gate::verdicts(&*scope, run_id).await?))
}

async fn run_trace(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    Ok(Json(super::trace::run_trace(&*scope, &run).await?))
}

async fn get_routine_goal(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(routine_id): Path<Uuid>,
) -> Result<Json<Option<GoalSpec>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    Ok(Json(
        super::goal::load_routine_goal(&*scope, routine_id).await?,
    ))
}

async fn put_routine_goal(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(routine_id): Path<Uuid>,
    Json(goal): Json<GoalSpec>,
) -> Result<Json<GoalSpec>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    scope
        .routines()
        .get(routine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("routine not found"))?;
    goal.validate().map_err(ApiError::bad_request)?;
    super::goal::save_routine_goal(&*scope, routine_id, &goal).await?;
    append_audit(
        &*scope,
        &principal,
        "routine.goal.set",
        &routine_id.to_string(),
    )
    .await?;
    Ok(Json(goal))
}

async fn delete_routine_goal(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(routine_id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let removed = scope
        .loop_docs()
        .delete(super::goal::ROUTINE_GOAL, routine_id)
        .await?;
    if removed {
        append_audit(
            &*scope,
            &principal,
            "routine.goal.removed",
            &routine_id.to_string(),
        )
        .await?;
    }
    Ok(Json(json!({ "removed": removed })))
}

async fn policy_report(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<PolicyReport>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    Ok(Json(super::policy::report(&*scope, Utc::now()).await?))
}

async fn accept_suggestion(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let rule = super::policy::accept(&*scope, id, principal.subject_id)
        .await?
        .ok_or_else(|| ApiError::not_found("no such suggestion now"))?;
    append_audit(
        &*scope,
        &principal,
        "policy.suggestion.accepted",
        &rule.id.to_string(),
    )
    .await?;
    Ok(Json(json!({
        "rule_id": rule.id,
        "tool_glob": rule.tool_glob,
        "expires_at": rule.expires_at,
    })))
}

async fn dismiss_suggestion(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    super::policy::dismiss(&*scope, id, principal.subject_id).await?;
    append_audit(
        &*scope,
        &principal,
        "policy.suggestion.dismissed",
        &id.to_string(),
    )
    .await?;
    Ok(Json(json!({ "dismissed": true })))
}

/// A standing rule as the person sees it.
#[derive(Debug, serde::Serialize)]
struct RuleView {
    #[serde(flatten)]
    rule: super::policy::RuleSnapshot,
    bot_name: Option<String>,
    expires_at: Option<String>,
}

async fn list_rules(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<RuleView>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    let now = Utc::now();
    let mut views = Vec::new();
    for rule in scope.policy_rules().list().await? {
        if rule.expires_at.is_some_and(|at| at <= now) {
            continue;
        }
        let bot_name = match rule.bot_id {
            Some(id) => scope.bots().get(id).await?.map(|bot| bot.name),
            None => None,
        };
        views.push(RuleView {
            bot_name,
            expires_at: rule.expires_at.map(|at| at.to_rfc3339()),
            rule: super::policy::RuleSnapshot::from(&rule),
        });
    }
    Ok(Json(views))
}

async fn delete_rule(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<axum::http::StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    if !scope.policy_rules().delete(id).await? {
        return Err(ApiError::not_found("no such rule"));
    }
    append_audit(&*scope, &principal, "policy.rule.deleted", &id.to_string()).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

async fn mark_policy_reviewed(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    super::policy::mark_reviewed(&*scope, principal.subject_id).await?;
    append_audit(&*scope, &principal, "policy.reviewed", "rules").await?;
    Ok(Json(json!({ "reviewed": true })))
}

async fn replay_evals(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<ReplayRequest>,
) -> Result<Json<ReplayReport>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let ctx = ProviderCallContext {
        org_residency: principal.residency,
        waiver: crate::model_settings::stored_waiver(&*scope, state.provider.kind()).await,
        now: Utc::now(),
    };
    let call = OneShot {
        scope: &*scope,
        provider: state.provider.as_ref(),
        ctx: &ctx,
        price_table: &state.price_table,
        vault: Some(gov.vault.as_ref()),
        enforce_budgets: gov.enforces_policy(),
        // Replaced by each replayed run's own ids.
        run_id: Uuid::nil(),
        session_id: Uuid::nil(),
        bot_id: None,
        subject: principal.subject_id,
    };
    let report = super::evals::replay(&call, &req).await?;
    append_audit(
        &*scope,
        &principal,
        "evals.replay",
        &report.cases.len().to_string(),
    )
    .await?;
    Ok(Json(report))
}

async fn list_experiments(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Experiment>>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    Ok(Json(super::experiments::list(&*scope).await?))
}

async fn start_experiment(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Json(req): Json<ExperimentRequest>,
) -> Result<Json<Experiment>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let exp = super::experiments::start(&state, &gov, &principal, req)
        .await
        .map_err(bad)?;
    append_audit(&*scope, &principal, "experiment.start", &exp.id.to_string()).await?;
    Ok(Json(exp))
}

async fn get_experiment(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Experiment>, ApiError> {
    let (_principal, scope) = authenticate(&state, &headers).await?;
    super::experiments::get(&*scope, id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::not_found("experiment not found"))
}

async fn promote_experiment(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Experiment>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let exp = super::experiments::promote(&*scope, id, principal.subject_id.as_uuid())
        .await
        .map_err(bad)?;
    append_audit(&*scope, &principal, "experiment.promote", &id.to_string()).await?;
    Ok(Json(exp))
}

async fn reject_experiment(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Experiment>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let exp = super::experiments::reject(&*scope, id, principal.subject_id.as_uuid())
        .await
        .map_err(bad)?;
    append_audit(&*scope, &principal, "experiment.reject", &id.to_string()).await?;
    Ok(Json(exp))
}
