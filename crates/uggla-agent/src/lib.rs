pub mod activity_log;
pub mod agent_loop;
pub mod api;
pub(crate) mod artifacts;
pub(crate) mod ask_user;
pub mod automation;
pub mod background_calls;
pub mod browser_qa_tools;
pub mod browser_risk;
pub mod checkpoint;
pub(crate) mod computer_api;
pub mod connector_dispatch;
pub mod context;
pub mod context_window;
pub mod credentials;
pub mod desktop;
pub mod error;
pub(crate) mod extra_surfaces_api;
pub(crate) mod groups;
pub mod harness;
mod interrupted;
pub mod lease;
pub mod local_browser;
pub mod local_files;
pub(crate) mod long_running;
pub mod loops;
pub mod mcp_servers_api;
pub(crate) mod model_routing;
pub mod model_settings;
pub mod oauth_flow;
pub(crate) mod output_mask;
pub(crate) mod pages;
pub(crate) mod plan;
mod run_failure;
pub mod runtime;
pub mod sandbox;
pub mod scheduler_hooks;
pub(crate) mod session_memory;
pub(crate) mod sign_ins;
pub(crate) mod steer;
pub(crate) mod tasks;
pub(crate) mod text_diff;
pub(crate) mod tool_registry;
pub(crate) mod undo_journal;
pub mod update_check;
pub(crate) mod vault_handles;
pub mod web;
pub(crate) mod workspace_tools;
pub mod ws;

#[cfg(any(test, feature = "test-util"))]
pub use agent_loop::execute_or_resume_run;
pub use agent_loop::{
    GovernanceContext, RunConfig, ToolExecutor, ToolOutput, execute_or_resume_run_governed,
    redact_tool_args,
};
#[cfg(any(test, feature = "test-util"))]
pub use api::build_api_router;
pub use api::{
    ApiState, AuthPrincipal, AuthVerifier, ConnectorListingView, GovernanceHandles,
    PolicyLockState, StaticTokenVerifier, bind_addr, build_default_server_router,
    build_governed_api_router, build_runtime, build_runtime_router, openapi_spec, run_worker,
    verifier_from_env,
};
pub use automation::{Automation, run_due_work, run_relays_once};
pub use checkpoint::{RecoveryAction, StepIntent, StepKind, StepResult, classify_step_on_resume};
pub use connector_dispatch::{
    ConnectorAuthOutcome, ConnectorDispatchContext, ConnectorToolExecutor, DispatchTarget,
    PreparedConnectorCall,
};
pub use context::{AgentEvent, SessionHistory, build_completion_request, build_steered_request};
pub use error::AgentError;
pub use lease::ControlLeaseService;
pub use scheduler_hooks::{
    AdmissionDecision, HostUsage, IdleAction, IdleCheckInput, LayeredIdleController, ResourceCaps,
    admit_workload, evaluate_idle_policy,
};
pub use ws::{WsClientFrame, WsHub, WsServerFrame, parse_ws_client_frame};
