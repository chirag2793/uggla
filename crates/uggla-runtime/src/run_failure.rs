//! Why a run failed, kept with the run.
//!
//! The reason used to be sent only to whoever was watching, so after a reload a failed reply said
//! nothing. It is stored as one more step, sealed like the others, after the run's own steps.

use chrono::Utc;
use uggla_store::{MessageRole, OrgScope, RunStepRecord};
use uuid::Uuid;

use crate::agent_loop::{ToolOutput, redact_tool_args};
use crate::checkpoint::{StepIntent, StepKind, StepResult};
use uggla_agent_types::error::AgentError;

pub const FAILED_STEP_KIND: &str = "failed";
const MAX_REASON_CHARS: usize = 300;

/// Stores `reason` with the run, unless one is stored already. The first is the cause.
pub async fn record(scope: &dyn OrgScope, run_id: Uuid, reason: &str) -> Result<(), AgentError> {
    let steps = scope.steps().list_steps(run_id).await?;
    if steps.iter().any(|s| s.kind == FAILED_STEP_KIND) {
        return Ok(());
    }
    let step_no = steps.iter().map(|s| s.step_no).max().unwrap_or(0) + 1;
    let intent = StepIntent {
        kind: StepKind::Failed,
        model: String::new(),
        tool_call: None,
    };
    let result = StepResult {
        assistant_text: String::new(),
        tool_calls: Vec::new(),
        tool_output: Some(ToolOutput {
            summary: redact_tool_args(reason)
                .chars()
                .take(MAX_REASON_CHARS)
                .collect(),
            raw_json: serde_json::Value::Null,
            idempotent: true,
            tainted: false,
        }),
        tainted: false,
        answered_by: None,
    };
    let now = Utc::now();
    scope
        .steps()
        .record_intent(RunStepRecord {
            run_id,
            org_id: scope.org_id(),
            step_no,
            kind: FAILED_STEP_KIND.into(),
            idempotency_key: format!("{run_id}:{step_no}"),
            idempotent: true,
            intent_enc: scope.seal_interim(&serde_json::to_vec(&intent).unwrap_or_default())?,
            result_enc: None,
            started_at: now,
            finished_at: None,
        })
        .await?;
    let sealed = scope.seal_interim(&serde_json::to_vec(&result).unwrap_or_default())?;
    scope
        .steps()
        .record_result(run_id, step_no, sealed, now)
        .await?;
    Ok(())
}

/// Starts the task session's note of why a run stopped.
pub const FAILURE_PREFIX: &str = "Stopped: ";

/// Keeps why a run failed. For a background task the reason is also noted in the task's own
/// conversation, so it can be shown on the task and reported to whoever asked for it.
pub async fn record_failure(scope: &dyn OrgScope, run_id: Uuid, reason: &str) {
    if let Err(err) = record(scope, run_id, reason).await {
        tracing::warn!(%run_id, %err, "could not record why a run failed");
    }
    let result: Result<(), AgentError> = async {
        let Some(task) = scope.background_tasks().get(run_id).await? else {
            return Ok(());
        };
        let Some(session) = scope.sessions().get(task.task_session_id).await? else {
            return Ok(());
        };
        let text = format!(
            "{FAILURE_PREFIX}{}",
            reason.chars().take(300).collect::<String>()
        );
        scope
            .messages()
            .append(
                session.id,
                session.subject_id,
                MessageRole::Assistant,
                scope.seal_interim(text.as_bytes())?,
                "interim-v1",
                false,
            )
            .await?;
        Ok(())
    }
    .await;
    if let Err(err) = result {
        tracing::warn!(%run_id, %err, "could not record why a task failed");
    }
}
