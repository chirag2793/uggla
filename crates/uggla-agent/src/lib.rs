pub mod api;
pub(crate) mod artifacts;
pub mod automation;
pub(crate) mod computer_api;
pub mod credentials;
pub(crate) mod extra_surfaces_api;
pub(crate) mod groups;
pub mod harness;
mod interrupted;
pub(crate) mod long_running;
pub mod loops;
pub mod mcp_servers_api;
mod model_settings_api;
pub mod oauth_flow;
pub(crate) mod pages;
mod session_memory_api;
pub(crate) mod steer;
pub(crate) mod tasks;
#[cfg(test)]
mod tools_on_offer;
pub mod update_check;
pub(crate) mod vault_handles;
pub mod web;
pub mod ws;

pub use uggla_agent_types::error;
pub(crate) use uggla_computer::undo_journal;
pub use uggla_computer::{
    activity_log, browser_qa_tools, browser_risk, desktop, local_browser, sandbox, scheduler_hooks,
};
pub use uggla_runtime::{
    agent_loop, background_calls, checkpoint, connector_dispatch, context, context_window, lease,
    local_files, model_settings, runtime,
};
pub(crate) use uggla_runtime::{
    ask_user, model_routing, output_mask, plan, run_failure, session_memory, shared_computer,
    tool_registry,
};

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
    PolicyLockState, Served, StaticTokenVerifier, bind_addr, build_default_server_router,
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
