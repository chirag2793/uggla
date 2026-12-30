//! Something a run can call, and what comes back.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uggla_llm::{ToolCall, ToolDefinition};

use crate::error::AgentError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub summary: String,
    pub raw_json: serde_json::Value,
    pub idempotent: bool,
    pub tainted: bool,
}

#[async_trait]
pub trait ToolExecutor: Send + Sync {
    fn definitions(&self) -> Vec<ToolDefinition>;
    fn is_idempotent(&self, tool_name: &str) -> bool;
    async fn execute(
        &self,
        call: &ToolCall,
        idempotency_key: &str,
    ) -> Result<ToolOutput, AgentError>;
}
