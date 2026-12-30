use thiserror::Error;
use uggla_llm::LlmError;
use uggla_store::StoreError;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("llm provider error: {0}")]
    Llm(#[from] LlmError),
    #[error("run {0} not found")]
    RunNotFound(Uuid),
    #[error("run paused while human holds control lease")]
    PausedLease,
    #[error("run requires human attention: {0}")]
    NeedsAttention(String),
    #[error("run cancelled")]
    Cancelled,
    #[error("tool execution failed: {0}")]
    ToolFailed(String),
    #[error("checkpoint corruption: {0}")]
    CorruptCheckpoint(String),
    #[error("lease conflict: {0}")]
    LeaseConflict(String),
    #[error("policy denied: {0}")]
    PolicyDenied(String),
}
