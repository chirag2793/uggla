//! A run that stopped in the middle of a call which must not be repeated by itself, such as a
//! sent message: what the call was, and the person's decision to make it again or leave it.

use std::sync::Arc;

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uggla_llm::ToolCall;
use uggla_store::{OrgScope, RunRecord, RunState};
use uuid::Uuid;

use crate::agent_loop::{ToolOutput, redact_tool_args};
use crate::api::{ApiError, ApiState, GovernanceHandles, append_audit, authenticate};
use crate::checkpoint::{RecoveryAction, StepResult, classify_step_on_resume};

/// What the model is told about a call the person chose not to repeat.
const LEFT_ALONE: &str = "[Notice from the system, not the tool] The server stopped while this \
     call was running, so it is not known whether it took effect. The person decided not to \
     repeat it. Do not make the same call again unless they ask. If it matters, check whether \
     it took effect, and say so in your answer.";

/// One decision at a time, so that two clicks cannot start the run twice.
static DECIDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Serialize)]
pub(crate) struct InterruptedStep {
    pub step_no: u32,
    pub tool: String,
    /// The call's arguments as JSON text, with secrets and personal data masked.
    pub arguments: String,
    pub started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Choice {
    /// Make the call again. It is checked, and approved, like a new one.
    Again,
    /// Leave it, and go on with the run.
    Skip,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DecideReq {
    pub step_no: u32,
    pub choice: Choice,
}

/// The call `run` was making when it was cut off, if that is why it needs attention.
async fn interrupted_call(
    scope: &dyn OrgScope,
    run: &RunRecord,
) -> Result<(u32, DateTime<Utc>, ToolCall), ApiError> {
    let none = || ApiError::not_found("no interrupted step is waiting for a decision");
    if run.state != RunState::NeedsAttention {
        return Err(none());
    }
    let steps = scope.steps().list_steps(run.id).await?;
    let last = steps.iter().max_by_key(|s| s.step_no).ok_or_else(none)?;
    match classify_step_on_resume(last, scope) {
        Ok(RecoveryAction::PauseNeedsAttention(step, intent)) => {
            let call = intent.tool_call.ok_or_else(none)?;
            Ok((step.step_no, step.started_at, call))
        }
        Ok(_) => Err(none()),
        Err(err) => Err(ApiError::internal(err.to_string())),
    }
}

pub(crate) async fn get_interrupted(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
) -> Result<Json<InterruptedStep>, ApiError> {
    let (_, scope) = authenticate(&state, &headers).await?;
    let run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    let (step_no, started_at, call) = interrupted_call(&*scope, &run).await?;
    Ok(Json(InterruptedStep {
        step_no,
        tool: call.name,
        arguments: redact_tool_args(&call.arguments_json),
        started_at,
    }))
}

pub(crate) async fn decide_interrupted(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    Path(run_id): Path<Uuid>,
    Json(req): Json<DecideReq>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let _deciding = DECIDING.lock().await;
    let run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("run not found"))?;
    let (step_no, _, call) = interrupted_call(&*scope, &run).await?;
    // The person decided about the call they were shown, not about a later one.
    if step_no != req.step_no {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "the run has moved on to another step",
        ));
    }
    let action = match req.choice {
        Choice::Again => {
            scope.steps().discard_open_step(run_id, step_no).await?;
            "run.step_repeated"
        }
        Choice::Skip => {
            let result = StepResult {
                assistant_text: String::new(),
                tool_calls: vec![call],
                tool_output: Some(ToolOutput {
                    summary: LEFT_ALONE.into(),
                    raw_json: serde_json::json!({ "interrupted": true }),
                    idempotent: false,
                    tainted: false,
                }),
                tainted: run.tainted,
                answered_by: None,
            };
            let bytes =
                serde_json::to_vec(&result).map_err(|e| ApiError::internal(e.to_string()))?;
            scope
                .steps()
                .record_result(run_id, step_no, scope.seal_interim(&bytes)?, Utc::now())
                .await?;
            "run.step_skipped"
        }
    };
    append_audit(&*scope, &principal, action, &run_id.to_string()).await?;
    crate::computer_api::carry_on(&state, &gov, principal, &*scope, &run, "step_decided").await?;
    Ok(StatusCode::NO_CONTENT)
}
