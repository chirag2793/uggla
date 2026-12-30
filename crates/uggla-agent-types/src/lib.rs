//! What the agent's crates agree on: how a tool is described and run, and how a run fails.

pub mod error;
pub mod tool;
pub mod tool_spec;

pub use error::AgentError;
pub use tool::{ToolExecutor, ToolOutput};
pub use tool_spec::{Judged, ToolSpec};
