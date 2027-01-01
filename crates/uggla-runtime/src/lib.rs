//! The agent loop: a run from the person's message to its answer. What the model is sent, which
//! tools may run and who approves them, and the checkpoints that let a run go on after a stop.
//! Knows nothing of HTTP, routines or the bots that start runs.

pub mod agent_loop;
pub mod ask_user;
pub mod background_calls;
pub mod checkpoint;
pub mod connector_dispatch;
pub mod context;
pub mod context_window;
pub mod flight;
pub mod lease;
pub mod local_files;
pub mod loops;
pub mod model_routing;
pub mod model_settings;
pub mod output_mask;
pub mod plan;
pub mod run_failure;
pub mod runtime;
pub mod session_memory;
pub mod shared_computer;
pub mod text_diff;
pub mod tool_registry;

pub use uggla_agent_types::AgentError;
