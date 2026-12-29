use serde::{Deserialize, Serialize};
use uggla_llm::ToolCall;
use uggla_store::{OrgScope, RunStepRecord};

use crate::agent_loop::ToolOutput;
use uggla_agent_types::error::AgentError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    LlmCall,
    ToolCall,
    /// A goal check (spec 018): the result holds the verdict.
    Verify,
    /// A summary that stands in for the run's older steps.
    Compact,
    /// Why the run failed. Always its last step.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepIntent {
    pub kind: StepKind,
    pub model: String,
    pub tool_call: Option<ToolCall>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepResult {
    pub assistant_text: String,
    pub tool_calls: Vec<ToolCall>,
    pub tool_output: Option<ToolOutput>,
    pub tainted: bool,
    /// The model that answered, when it was not the one asked: a fallback or the backup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryAction {
    SkipCompleted(StepResult),
    RetryIdempotent(RunStepRecord, StepIntent),
    PauseNeedsAttention(RunStepRecord, StepIntent),
}

pub fn classify_step_on_resume(
    step: &RunStepRecord,
    scope: &dyn OrgScope,
) -> Result<RecoveryAction, AgentError> {
    let intent_bytes = scope.unseal_interim(&step.intent_enc)?;
    let intent: StepIntent = serde_json::from_slice(&intent_bytes).map_err(|e| {
        AgentError::CorruptCheckpoint(format!("decode step {} intent: {e}", step.step_no))
    })?;

    if let Some(res_enc) = &step.result_enc {
        let res_bytes = scope.unseal_interim(res_enc)?;
        let result: StepResult = serde_json::from_slice(&res_bytes).map_err(|e| {
            AgentError::CorruptCheckpoint(format!("decode step {} result: {e}", step.step_no))
        })?;
        return Ok(RecoveryAction::SkipCompleted(result));
    }

    if step.idempotent {
        Ok(RecoveryAction::RetryIdempotent(step.clone(), intent))
    } else {
        Ok(RecoveryAction::PauseNeedsAttention(step.clone(), intent))
    }
}
