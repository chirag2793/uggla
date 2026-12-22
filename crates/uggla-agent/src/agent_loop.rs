use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use futures_util::StreamExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uggla_approvals::decision::{compute_request_hash, verify_decision_signature};
use uggla_approvals::policy::{
    InitiatorKind, PolicyDecision, PolicyEffect, PolicyInput, RiskClass, evaluate,
};
use uggla_approvals::queue::{ApprovalRequestInput, ApprovalService};
use uggla_core::{ActorId, SandboxId, SubjectId};
use uggla_llm::budget::{BudgetService, OnCapAction, ReserveOutcome};
use uggla_llm::residency::decide_and_audit_provider_from_store;
use uggla_llm::{
    ChatMessage, CompletionRequest, Delta, DeltaStream, FinishReason, LlmError, LlmProvider,
    PriceTable, ProviderCallContext, Role, TokenUsage, ToolCall, ToolDefinition, stream_with_guard,
    usage_from_response,
};
use uggla_store::{MessageRole, NewAudit, OrgScope, RunState, RunStepRecord, UsageRecord};
use uggla_tools::rehydrate::rehydrate_text;
use uggla_tools::tokenize::Tokenizer;
use uggla_vault::VaultService;
use uuid::Uuid;

use crate::checkpoint::{
    RecoveryAction, StepIntent, StepKind, StepResult, classify_step_on_resume,
};
use crate::connector_dispatch::{
    ConnectorAuthOutcome, ConnectorDispatchContext, DispatchTarget, PreparedConnectorCall,
};
use crate::context::{AgentEvent, build_steered_request};
use crate::error::AgentError;
use crate::lease::ControlLeaseService;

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

#[derive(Debug, Clone)]
pub struct RunConfig {
    pub worker_id: String,
    pub provider_ctx: ProviderCallContext,
    pub model: String,
    pub system_prompt: Option<String>,
    pub max_steps: u32,
    pub sandbox_id: Option<SandboxId>,
}

fn wire_tool_name(name: &str) -> String {
    name.replacen(':', "__", 1)
}

fn internal_tool_name(name: String) -> String {
    name.replacen("__", ":", 1)
}

/// Governance options controlling `003` policy, taint-gated approvals, tokenization, verification, and `005` connector dispatch.
#[derive(Clone)]
pub struct GovernanceContext {
    /// Private, so only the constructors below set it. The one that turns it off exists only in
    /// tests.
    enforce_policy: bool,
    pub approval_verifying_key: Option<Vec<u8>>,
    pub approval_ttl_secs: i64,
    pub vault: Option<Arc<VaultService>>,
    pub local_llm_egress: bool,
    pub connector_dispatch: Option<Arc<ConnectorDispatchContext>>,
    /// The visible browser on the person's own machine, when this server can drive one. Browser
    /// actions there act as the person, so they are held to stricter approval rules.
    pub local_browser: Option<Arc<crate::local_browser::LocalBrowserManager>>,
    /// The person's shared folders, so an approval to change or delete one of their files can
    /// show what the change would do.
    pub local_files: Option<Arc<crate::local_files::LocalFiles>>,
    /// Other models on the same provider to try, in order, when the run's model keeps failing
    /// before it answers. Empty unless the person approved a fallback chain.
    pub fallback_models: Vec<String>,
    /// A cheaper model (same provider) for the steps that read what a tool returned, set on the
    /// bot. The step that plans, and the one that starts an answer, keep the bot's own model.
    pub tool_followup_model: Option<String>,
    /// Show desktop screenshots to the model, set on the bot. Off unless the bot opts in: a
    /// picture can't be tokenized, so whatever is on screen goes to the model provider as is.
    /// Pictures are never stored with the run, and once a private value has been put back into a
    /// tool call this run stops sending them, since it may be on screen.
    pub screenshots_to_model: bool,
    /// The bot's own context window, in tokens, for a model the built-in table doesn't know.
    pub context_window_tokens: Option<usize>,
}

impl GovernanceContext {
    /// Policy and approvals off. Tests only.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn legacy_unrestricted() -> Self {
        Self {
            enforce_policy: false,
            approval_verifying_key: None,
            approval_ttl_secs: 0,
            vault: None,
            local_llm_egress: false,
            connector_dispatch: None,
            local_browser: None,
            local_files: None,
            fallback_models: Vec::new(),
            tool_followup_model: None,
            screenshots_to_model: false,
            context_window_tokens: None,
        }
    }

    #[must_use]
    pub fn enforced(approval_verifying_key: Option<Vec<u8>>) -> Self {
        Self {
            enforce_policy: true,
            approval_verifying_key,
            approval_ttl_secs: 900,
            vault: None,
            local_llm_egress: false,
            connector_dispatch: None,
            local_browser: None,
            local_files: None,
            fallback_models: Vec::new(),
            tool_followup_model: None,
            screenshots_to_model: false,
            context_window_tokens: None,
        }
    }

    #[must_use]
    pub fn with_vault_tokenization(
        mut self,
        vault: Arc<VaultService>,
        local_llm_egress: bool,
    ) -> Self {
        self.vault = Some(vault);
        self.local_llm_egress = local_llm_egress;
        self
    }

    #[must_use]
    pub fn with_connector_dispatch(mut self, dispatch: Arc<ConnectorDispatchContext>) -> Self {
        self.connector_dispatch = Some(dispatch);
        self
    }
}

enum ApprovalCheckOutcome {
    Approved(PolicyDecision),
    Suspended,
}

#[allow(clippy::too_many_arguments)]
async fn check_or_request_approval(
    scope: &dyn uggla_store::OrgScope,
    gov: &GovernanceContext,
    run_id: Uuid,
    bot_id: Uuid,
    step_no: u32,
    tc: &ToolCall,
    risk_class: RiskClass,
    origin: Option<String>,
    run_tainted: bool,
    events: &Option<mpsc::UnboundedSender<AgentEvent>>,
    now: chrono::DateTime<Utc>,
) -> Result<ApprovalCheckOutcome, AgentError> {
    let req_hash = compute_request_hash(
        run_id,
        step_no as i32,
        &tc.name,
        tc.arguments_json.as_bytes(),
        origin.as_deref(),
        run_tainted,
    );
    let existing_approvals = scope.approvals().list_by_run(run_id).await?;
    let matching = existing_approvals
        .into_iter()
        .rfind(|a| a.step_no == step_no as i32 && a.request_hash == req_hash);
    match matching {
        Some(appr) if appr.state == "approved" => {
            if let Some(vk) = gov.approval_verifying_key.as_deref() {
                verify_decision_signature(vk, &appr).map_err(|e| {
                    AgentError::PolicyDenied(format!("invalid approval signature: {e}"))
                })?;
            }
            Ok(ApprovalCheckOutcome::Approved(PolicyDecision {
                effect: PolicyEffect::Allow,
                risk_class,
                matched_rule_ids: vec![appr.id],
                reason: "human approved".into(),
            }))
        }
        Some(appr)
            if appr.state == "denied" || appr.state == "expired" || appr.expires_at <= now =>
        {
            scope
                .runs()
                .update_state(run_id, RunState::Failed, run_tainted, Some(Utc::now()))
                .await?;
            Err(AgentError::PolicyDenied(
                "approval denied or expired".into(),
            ))
        }
        Some(_) => {
            scope
                .runs()
                .update_state(run_id, RunState::SuspendedApproval, run_tainted, None)
                .await?;
            emit(
                events,
                AgentEvent::RunState {
                    run_id,
                    state: RunState::SuspendedApproval,
                    reason: Some("awaiting_approval".into()),
                },
            );
            Ok(ApprovalCheckOutcome::Suspended)
        }
        None => {
            let ttl_secs = if gov.approval_ttl_secs > 0 {
                gov.approval_ttl_secs
            } else {
                900
            };
            if let Some(files) = &gov.local_files {
                files
                    .remember_preview(scope, bot_id, &tc.name, &tc.arguments_json, req_hash)
                    .await;
            }
            ApprovalService::request_approval(
                scope,
                ApprovalRequestInput {
                    run_id,
                    step_no: step_no as i32,
                    request_hash: req_hash,
                    summary: format!(
                        "Execute tool `{}` (risk={}){}",
                        tc.name,
                        risk_class.as_db_str(),
                        approval_detail(tc)
                    ),
                    risk_class: risk_class.as_db_str().into(),
                    origin,
                    tainted: run_tainted,
                    ttl: ChronoDuration::seconds(ttl_secs),
                    actor: SubjectId::from_uuid(bot_id),
                    now,
                },
            )
            .await
            .map_err(|e| AgentError::PolicyDenied(e.to_string()))?;
            scope
                .runs()
                .update_state(run_id, RunState::SuspendedApproval, run_tainted, None)
                .await?;
            emit(
                events,
                AgentEvent::RunState {
                    run_id,
                    state: RunState::SuspendedApproval,
                    reason: Some("awaiting_approval".into()),
                },
            );
            Ok(ApprovalCheckOutcome::Suspended)
        }
    }
}

/// What an approval for an upload is about, so the person sees which file goes where. Only for
/// the upload tool: other approvals keep their short summary.
/// What an approval for a batch of bots is about: how many, and the first few names.
fn create_bots_detail(tc: &ToolCall) -> String {
    let Ok(args) = serde_json::from_str::<serde_json::Value>(&tc.arguments_json) else {
        return String::new();
    };
    let Some(list) = args.get("bots").and_then(serde_json::Value::as_array) else {
        return String::new();
    };
    let names: Vec<String> = list
        .iter()
        .filter_map(|b| b.get("name").and_then(serde_json::Value::as_str))
        .map(|n| n.chars().filter(|c| !c.is_control()).take(60).collect())
        .collect();
    let shown = names.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
    let more = names.len().saturating_sub(8);
    if more > 0 {
        format!(" — creates {} bots: {shown} and {more} more", names.len())
    } else {
        format!(" — creates {} bots: {shown}", names.len())
    }
}

fn approval_detail(tc: &ToolCall) -> String {
    if tc.name == crate::tasks::CREATE_BOTS_TOOL {
        return create_bots_detail(tc);
    }
    if tc.name != crate::workspace_tools::UPLOAD_FILE {
        return String::new();
    }
    let Ok(args) = serde_json::from_str::<serde_json::Value>(&tc.arguments_json) else {
        return String::new();
    };
    let field = |key: &str| -> String {
        args.get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("?")
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect()
    };
    format!(
        " — sends your workspace file `{}` to {}",
        field("path"),
        field("url")
    )
}

fn extract_origin_hint(args_json: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(args_json).ok()?;
    val.get("origin")
        .or_else(|| val.get("url"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

static SECRET_RE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        Regex::new(
            r#"(?i)("(?:api_?key|secret|token|password|authorization|credential)"\s*:\s*)"[^"]*""#,
        )
        .unwrap(),
        Regex::new(r"\b(?:sk|rk|pk)-[A-Za-z0-9_\-]{6,}\b").unwrap(),
        Regex::new(r"(?i)bearer\s+[A-Za-z0-9_\-.=]{6,}").unwrap(),
    ]
});

/// Masks secrets/tokens before emitting trace events or storing summaries in event logs.
#[must_use]
pub fn redact_tool_args(raw_json: &str) -> String {
    let mut out = SECRET_RE[0]
        .replace_all(raw_json, "$1\"[REDACTED]\"")
        .to_string();
    out = SECRET_RE[1].replace_all(&out, "[REDACTED]").to_string();
    out = SECRET_RE[2]
        .replace_all(&out, "Bearer [REDACTED]")
        .to_string();
    out
}

fn emit(tx: &Option<mpsc::UnboundedSender<AgentEvent>>, ev: AgentEvent) {
    if let Some(sender) = tx {
        let _ = sender.send(ev);
    }
}

/// Keyed hash for best-effort run audit rows: if the org salt cannot be loaded the row is still
/// written (with a zero hash) so the event itself stays on the chain.
async fn run_audit_hmac(audit: &dyn uggla_store::AuditRepo, run_id: Uuid, label: &str) -> [u8; 32] {
    uggla_store::audit::scoped_payload_hmac(audit, &("run", run_id, label))
        .await
        .unwrap_or_default()
}

/// Adds one recorded step to the transcript sent to the model.
///
/// An LLM step records the assistant message with *all* of its tool calls; each call is then run
/// as its own step whose result is the matching `tool` message. OpenAI-style APIs require the
/// `tool` messages to follow that assistant message directly, one per call, each naming its
/// call. So a tool step adds only the `tool` message; adding another assistant message for it
/// would leave the first one's calls unanswered.
/// Takes a picture a tool returned (`{"image": {"media_type", "data_base64"}}`) out of its raw
/// output, so it is never stored with the step.
pub(crate) fn take_tool_image(raw: &mut serde_json::Value) -> Option<uggla_llm::ImagePart> {
    let image = raw.as_object_mut()?.remove("image")?;
    let part: uggla_llm::ImagePart = serde_json::from_value(image).ok()?;
    (!part.data_base64.is_empty() && part.media_type.starts_with("image/")).then_some(part)
}

pub(crate) fn append_replay_result(replay: &mut Vec<ChatMessage>, res: &StepResult) {
    if let Some(out) = &res.tool_output {
        replay.push(ChatMessage {
            role: Role::Tool,
            content: out.summary.clone(),
            tool_call_id: res.tool_calls.first().map(|c| c.id.clone()),
            tool_calls: vec![],
            images: Vec::new(),
        });
        return;
    }
    if !res.assistant_text.is_empty() || !res.tool_calls.is_empty() {
        replay.push(ChatMessage {
            role: Role::Assistant,
            content: res.assistant_text.clone(),
            tool_call_id: None,
            tool_calls: res.tool_calls.clone(),
            images: Vec::new(),
        });
    }
}

/// How many times one model call is tried before a temporary error fails the run.
const MODEL_ATTEMPTS: u32 = 4;
/// The longest wait between two tries, even when the provider asks for longer.
const MAX_RETRY_WAIT_SECS: u64 = 60;

/// How long to wait before trying again after `err` on try number `attempt` (counted from 1),
/// or `None` when the error is not temporary or the tries are used up. Waits double from two
/// seconds; a rate limit's own `retry-after` is used when it gives one.
fn retry_wait(attempt: u32, err: &LlmError) -> Option<std::time::Duration> {
    if attempt >= MODEL_ATTEMPTS || !err.is_retryable() {
        return None;
    }
    let secs = match err {
        LlmError::RateLimited {
            retry_after_secs: Some(s),
        } => (*s).max(1),
        _ => 2u64.saturating_pow(attempt),
    };
    Some(std::time::Duration::from_secs(
        secs.min(MAX_RETRY_WAIT_SECS),
    ))
}

/// Opens the model stream, trying again on temporary errors (rate limits, timeouts, 5xx,
/// dropped connections) that happen before the model has produced anything. Once output has
/// arrived an error is not retried, so nothing is shown or acted on twice. The run's lease is
/// renewed by its own task meanwhile, and cancelling ends the wait at once.
async fn open_model_stream(
    provider: &dyn LlmProvider,
    ctx: &ProviderCallContext,
    req: CompletionRequest,
    cancel: &CancellationToken,
    events: &Option<mpsc::UnboundedSender<AgentEvent>>,
    run_id: Uuid,
    fallbacks: &[String],
) -> Result<DeltaStream, LlmError> {
    let mut attempt = 1;
    loop {
        let err = match first_chunk(provider, ctx, req.clone(), cancel).await {
            Ok(stream) => return Ok(stream),
            Err(err) => err,
        };
        let Some(wait) = retry_wait(attempt, &err) else {
            // The model is still failing after every try. Before any output there is nothing to
            // repeat or undo, so the approved fallback models get one try each, in order.
            if err.is_retryable() {
                for model in fallbacks {
                    tracing::warn!(%run_id, %model, "model keeps failing; trying an approved fallback");
                    emit(
                        events,
                        AgentEvent::RunState {
                            run_id,
                            state: RunState::Running,
                            reason: Some(format!(
                                "model_fallback: {} keeps failing, trying {model}",
                                req.model
                            )),
                        },
                    );
                    let mut other = req.clone();
                    other.model.clone_from(model);
                    match first_chunk(provider, ctx, other, cancel).await {
                        Ok(stream) => return Ok(stream),
                        Err(LlmError::Cancelled) => return Err(LlmError::Cancelled),
                        Err(_) => {}
                    }
                }
            }
            return Err(err);
        };
        tracing::warn!(%run_id, attempt, %err, "temporary model error; trying again");
        emit(
            events,
            AgentEvent::RunState {
                run_id,
                state: RunState::Running,
                reason: Some(format!(
                    "model_retry: temporary model error, trying again in {}s ({} of {})",
                    wait.as_secs(),
                    attempt + 1,
                    MODEL_ATTEMPTS
                )),
            },
        );
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = cancel.cancelled() => return Err(LlmError::Cancelled),
        }
        attempt += 1;
    }
}

/// Opens the stream and waits for its first piece, so an error before any output can be told
/// apart from one in the middle of an answer.
async fn first_chunk(
    provider: &dyn LlmProvider,
    ctx: &ProviderCallContext,
    req: CompletionRequest,
    cancel: &CancellationToken,
) -> Result<DeltaStream, LlmError> {
    let mut stream = stream_with_guard(provider, ctx, req, cancel.clone()).await?;
    match stream.next().await {
        Some(Ok(first)) => {
            let head = futures_util::stream::once(async move { Ok(first) });
            Ok(Box::pin(head.chain(stream)))
        }
        Some(Err(err)) => Err(err),
        None => Ok(Box::pin(futures_util::stream::empty())),
    }
}

#[cfg(test)]
mod retry_tests {
    use super::*;

    #[test]
    fn temporary_errors_wait_longer_each_time_then_give_up() {
        let err = LlmError::Transport("reset".into());
        let waits: Vec<_> = (1..=4).map(|a| retry_wait(a, &err)).collect();
        assert_eq!(waits[0], Some(std::time::Duration::from_secs(2)));
        assert_eq!(waits[1], Some(std::time::Duration::from_secs(4)));
        assert_eq!(waits[2], Some(std::time::Duration::from_secs(8)));
        assert_eq!(waits[3], None);
    }

    #[test]
    fn a_rate_limit_uses_its_own_wait_within_the_cap() {
        let short = LlmError::RateLimited {
            retry_after_secs: Some(5),
        };
        assert_eq!(
            retry_wait(1, &short),
            Some(std::time::Duration::from_secs(5))
        );
        let long = LlmError::RateLimited {
            retry_after_secs: Some(3600),
        };
        assert_eq!(
            retry_wait(1, &long),
            Some(std::time::Duration::from_secs(MAX_RETRY_WAIT_SECS))
        );
    }

    #[test]
    fn permanent_errors_are_not_retried() {
        for err in [
            LlmError::HttpStatus {
                status: 401,
                body: String::new(),
            },
            LlmError::Cancelled,
            LlmError::MissingModel,
        ] {
            assert_eq!(retry_wait(1, &err), None, "{err}");
        }
    }

    fn fake() -> uggla_llm::FakeProvider {
        uggla_llm::FakeProvider::new(Some(uggla_core::ProviderZdrMetadata {
            region: uggla_core::Region::parse("eu-central-1"),
            zdr_status: uggla_core::ZdrStatus::PlatformManagedZdr,
        }))
    }

    fn ctx() -> ProviderCallContext {
        ProviderCallContext {
            org_residency: uggla_core::OrgResidency::Eu,
            waiver: None,
            now: Utc::now(),
        }
    }

    fn request(model: &str) -> CompletionRequest {
        CompletionRequest {
            model: model.into(),
            system: None,
            messages: Vec::new(),
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            enable_vision: false,
        }
    }

    fn overloaded() -> uggla_llm::FakeResponse {
        uggla_llm::FakeResponse::FailBeforeStream(LlmError::RateLimited {
            retry_after_secs: Some(1),
        })
    }

    fn answer(text: &str) -> uggla_llm::FakeResponse {
        uggla_llm::FakeResponse::Stream {
            deltas: vec![
                uggla_llm::Delta::Text(text.into()),
                uggla_llm::Delta::Done(uggla_llm::FinishReason::Stop),
            ],
            per_delta_delay: std::time::Duration::ZERO,
        }
    }

    async fn collected(stream: DeltaStream) -> String {
        let mut stream = stream;
        let mut out = String::new();
        while let Some(Ok(delta)) = stream.next().await {
            if let uggla_llm::Delta::Text(t) = delta {
                out.push_str(&t);
            }
        }
        out
    }

    #[tokio::test]
    async fn a_model_that_keeps_failing_hands_over_to_the_approved_fallback_and_says_so() {
        let provider = fake();
        for _ in 0..MODEL_ATTEMPTS {
            provider.push_response(overloaded()).await;
        }
        provider.push_response(answer("from the fallback")).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let events = Some(tx);
        let stream = open_model_stream(
            &provider,
            &ctx(),
            request("big"),
            &CancellationToken::new(),
            &events,
            Uuid::new_v4(),
            &["small".to_string()],
        )
        .await
        .unwrap();
        assert_eq!(collected(stream).await, "from the fallback");
        let models: Vec<String> = provider
            .recorded_calls()
            .await
            .into_iter()
            .map(|c| c.model)
            .collect();
        assert_eq!(models, ["big", "big", "big", "big", "small"]);
        let mut said = false;
        while let Ok(event) = rx.try_recv() {
            if let AgentEvent::RunState {
                reason: Some(r), ..
            } = event
            {
                said |= r.starts_with("model_fallback:") && r.contains("small");
            }
        }
        assert!(said, "the person is told which model took over");
    }

    #[tokio::test]
    async fn with_no_approved_fallback_the_error_stands_and_a_permanent_error_never_falls_back() {
        let provider = fake();
        provider
            .push_response(uggla_llm::FakeResponse::FailBeforeStream(
                LlmError::HttpStatus {
                    status: 401,
                    body: String::new(),
                },
            ))
            .await;
        let err = open_model_stream(
            &provider,
            &ctx(),
            request("big"),
            &CancellationToken::new(),
            &None,
            Uuid::new_v4(),
            &["small".to_string()],
        )
        .await
        .err()
        .unwrap();
        assert!(matches!(err, LlmError::HttpStatus { status: 401, .. }));
        assert_eq!(
            provider.recorded_calls().await.len(),
            1,
            "no second model tried"
        );
    }
}

async fn check_cancel_or_lease(
    scope: &dyn OrgScope,
    run_id: Uuid,
    tainted: bool,
    sandbox_id: Option<SandboxId>,
    cancel: &CancellationToken,
    events: &Option<mpsc::UnboundedSender<AgentEvent>>,
) -> Result<Option<RunState>, AgentError> {
    if cancel.is_cancelled() {
        scope
            .runs()
            .update_state(run_id, RunState::Cancelled, tainted, Some(Utc::now()))
            .await?;
        emit(
            events,
            AgentEvent::RunState {
                run_id,
                state: RunState::Cancelled,
                reason: Some("cancelled".into()),
            },
        );
        return Ok(Some(RunState::Cancelled));
    }

    if let Some(sbx) = sandbox_id
        && ControlLeaseService::is_active(scope, sbx, Utc::now()).await?
    {
        scope
            .runs()
            .update_state(run_id, RunState::PausedLease, tainted, None)
            .await?;
        emit(
            events,
            AgentEvent::RunState {
                run_id,
                state: RunState::PausedLease,
                reason: Some("human holds control lease".into()),
            },
        );
        return Ok(Some(RunState::PausedLease));
    }

    // Paused by the user (spec 017): stop here, before the next step, and wait to be resumed.
    // The run goes back to `queued`; recovery leaves a paused run alone.
    if scope.run_pauses().is_paused(run_id).await? {
        scope
            .runs()
            .update_state(run_id, RunState::Queued, tainted, None)
            .await?;
        emit(
            events,
            AgentEvent::RunState {
                run_id,
                state: RunState::Queued,
                reason: Some("paused_by_user".into()),
            },
        );
        return Ok(Some(RunState::Queued));
    }

    Ok(None)
}

/// Runs with policy and approvals off. Tests only.
#[cfg(any(test, feature = "test-util"))]
#[allow(clippy::too_many_arguments)]
pub async fn execute_or_resume_run(
    scope: &dyn OrgScope,
    provider: &dyn LlmProvider,
    tools: &dyn ToolExecutor,
    run_id: Uuid,
    cfg: &RunConfig,
    price_table: &PriceTable,
    events: Option<mpsc::UnboundedSender<AgentEvent>>,
    cancel: CancellationToken,
) -> Result<RunState, AgentError> {
    execute_or_resume_run_governed(
        scope,
        provider,
        tools,
        run_id,
        cfg,
        price_table,
        events,
        cancel,
        &GovernanceContext::legacy_unrestricted(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_or_resume_run_governed(
    scope: &dyn OrgScope,
    provider: &dyn LlmProvider,
    tools: &dyn ToolExecutor,
    run_id: Uuid,
    cfg: &RunConfig,
    price_table: &PriceTable,
    events: Option<mpsc::UnboundedSender<AgentEvent>>,
    cancel: CancellationToken,
    gov: &GovernanceContext,
) -> Result<RunState, AgentError> {
    let run = scope
        .runs()
        .get(run_id)
        .await?
        .ok_or(AgentError::RunNotFound(run_id))?;

    // Messages the user sends after this moment are read as steering, not as history. A run's own
    // `created_at` cannot say that: a task's instructions are written after its run is created.
    let steer_after = Utc::now();
    let mut run_tainted = run.tainted;
    // Set once a private value goes back into a tool call; from then on no screenshot is sent.
    let mut private_values_shown = false;
    scope
        .runs()
        .update_state(run_id, RunState::Running, run_tainted, None)
        .await?;
    emit(
        &events,
        AgentEvent::RunState {
            run_id,
            state: RunState::Running,
            reason: None,
        },
    );

    // Phase 1: Replay prior completed checkpoints and detect any in-flight step
    let existing = scope.steps().list_steps(run_id).await?;
    let mut replay_msgs: Vec<ChatMessage> = Vec::new();
    let mut pending_calls: Vec<ToolCall> = Vec::new();
    let mut pending_idem: Option<(RunStepRecord, StepIntent)> = None;
    let mut next_step_no: u32 = 1;
    // Goal checks already made by this run (spec 018), and the steps they gave back.
    let mut gate_history = crate::loops::gate::History::default();
    let mut bonus_steps: u32 = 0;

    for step in existing {
        next_step_no = next_step_no.max(step.step_no + 1);
        match classify_step_on_resume(&step, scope)? {
            RecoveryAction::SkipCompleted(res)
                if step.kind == crate::loops::gate::VERIFY_STEP_KIND =>
            {
                if let Some(v) = crate::loops::gate::verdict_of(&res) {
                    if v.decision == crate::loops::gate::Decision::Rework {
                        replay_msgs.push(crate::loops::gate::feedback_message(&v));
                        bonus_steps += crate::loops::gate::REWORK_STEPS;
                    }
                    gate_history.absorb(&v);
                }
            }
            RecoveryAction::SkipCompleted(res) => {
                run_tainted |= res.tainted;
                append_replay_result(&mut replay_msgs, &res);
                if let Some(out) = &res.tool_output {
                    if let Some(tc) = res.tool_calls.first() {
                        pending_calls.retain(|c| c.id != tc.id);
                    }
                    let _ = out;
                } else {
                    pending_calls = res.tool_calls;
                }
            }
            RecoveryAction::PauseNeedsAttention(_, intent) => {
                let reason = format!(
                    "non-idempotent step {} ({:?}) interrupted before commit",
                    step.step_no, intent.kind
                );
                scope
                    .runs()
                    .update_state(run_id, RunState::NeedsAttention, run_tainted, None)
                    .await?;
                let _ = scope
                    .audit()
                    .append(NewAudit {
                        id: None,
                        actor_uuid: ActorId::from_uuid(run.bot_id),
                        action_class: "run.needs_attention".into(),
                        payload_hmac: run_audit_hmac(scope.audit(), run_id, &reason).await,
                        created_at: None,
                    })
                    .await;
                emit(
                    &events,
                    AgentEvent::RunState {
                        run_id,
                        state: RunState::NeedsAttention,
                        reason: Some(reason),
                    },
                );
                return Ok(RunState::NeedsAttention);
            }
            RecoveryAction::RetryIdempotent(rec, intent) => {
                pending_idem = Some((rec, intent));
                break;
            }
        }
    }

    // Phase 2: Complete any in-flight idempotent step WITHOUT writing a duplicate step row
    if let Some((rec, intent)) = pending_idem {
        if let Some(stopped) =
            check_cancel_or_lease(scope, run_id, run_tainted, cfg.sandbox_id, &cancel, &events)
                .await?
        {
            return Ok(stopped);
        }
        if intent.kind == StepKind::ToolCall
            && let Some(tc) = intent.tool_call
        {
            let mut out = tools.execute(&tc, &rec.idempotency_key).await?;
            run_tainted |= out.tainted;
            emit(
                &events,
                AgentEvent::ToolResult {
                    run_id,
                    call_id: tc.id.clone(),
                    tool: tc.name.clone(),
                    summary_redacted: redact_tool_args(&out.summary),
                    tainted: out.tainted,
                },
            );
            // A screenshot's picture is kept only in memory for the next model steps, never in
            // the stored step or message.
            let image = take_tool_image(&mut out.raw_json);
            let res = StepResult {
                assistant_text: String::new(),
                tool_calls: vec![tc],
                tool_output: Some(out),
                tainted: run_tainted,
            };
            let res_enc = scope.seal_interim(&serde_json::to_vec(&res).unwrap())?;
            scope
                .steps()
                .record_result(run_id, rec.step_no, res_enc, Utc::now())
                .await?;
            append_replay_result(&mut replay_msgs, &res);
            if let (Some(image), Some(last)) = (image, replay_msgs.last_mut())
                && gov.screenshots_to_model
            {
                last.images.push(image);
            }
        }
    }

    // Phase 3: Checkpointed agent loop
    let mut tool_defs = tools.definitions();
    if let Some(cd) = gov.connector_dispatch.as_ref() {
        for def in cd.tool_definitions_for_bot(scope, run.bot_id).await? {
            if !tool_defs.iter().any(|existing| existing.name == def.name) {
                tool_defs.push(def);
            }
        }
    }
    let max_steps = cfg.max_steps.max(1) + bonus_steps;
    let goal = crate::loops::goal::load_run_goal(scope, run_id).await?;
    let mut step_cap = max_steps;
    while next_step_no <= step_cap {
        if let Some(stopped) =
            check_cancel_or_lease(scope, run_id, run_tainted, cfg.sandbox_id, &cancel, &events)
                .await?
        {
            return Ok(stopped);
        }

        // Execute queued tool calls sequentially with step intent/result checkpoints
        if let Some(mut tc) = pending_calls.first().cloned() {
            let step_no = next_step_no;
            let now = Utc::now();
            let mut approved_decision: Option<PolicyDecision> = None;
            let mut prepared_connector: Option<(
                Arc<ConnectorDispatchContext>,
                PreparedConnectorCall,
            )> = None;
            let mut dispatch_search: Option<Arc<ConnectorDispatchContext>> = None;
            let mut is_idem = tools.is_idempotent(&tc.name);

            if tc.name == crate::sandbox::ASK_HUMAN_TOOL {
                let args: serde_json::Value =
                    serde_json::from_str(&tc.arguments_json).unwrap_or(serde_json::Value::Null);
                let reason = match args
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("other")
                {
                    "sign_in" => uggla_store::HelpRequestReason::SignIn,
                    "one_time_code" => uggla_store::HelpRequestReason::OneTimeCode,
                    "captcha" => uggla_store::HelpRequestReason::Captcha,
                    _ => uggla_store::HelpRequestReason::Other,
                };
                scope
                    .computer()
                    .create_help_request(uggla_store::HelpRequestRecord {
                        id: Uuid::new_v4(),
                        org_id: scope.org_id(),
                        run_id,
                        reason,
                        state: uggla_store::HelpRequestState::Waiting,
                        created_at: now,
                        expires_at: now + chrono::Duration::minutes(30),
                    })
                    .await?;
                let _ = scope
                    .audit()
                    .append(NewAudit {
                        id: None,
                        actor_uuid: ActorId::from_uuid(run.bot_id),
                        action_class: "help.requested".into(),
                        payload_hmac: run_audit_hmac(scope.audit(), run_id, reason.as_db_str())
                            .await,
                        created_at: None,
                    })
                    .await;
                let intent = StepIntent {
                    kind: StepKind::ToolCall,
                    model: cfg.model.clone(),
                    tool_call: Some(tc.clone()),
                };
                let intent_enc = scope.seal_interim(&serde_json::to_vec(&intent).unwrap())?;
                scope
                    .steps()
                    .record_intent(RunStepRecord {
                        run_id,
                        org_id: scope.org_id(),
                        step_no,
                        kind: "tool_call".into(),
                        idempotency_key: format!("{run_id}:{step_no}"),
                        idempotent: true,
                        intent_enc,
                        result_enc: None,
                        started_at: now,
                        finished_at: None,
                    })
                    .await?;
                let res = StepResult {
                    assistant_text: String::new(),
                    tool_calls: vec![tc],
                    tool_output: Some(ToolOutput {
                        raw_json: serde_json::json!({"resolved_by_human": true}),
                        summary: "Human completed requested assistance.".into(),
                        idempotent: true,
                        tainted: false,
                    }),
                    tainted: run_tainted,
                };
                let res_enc = scope.seal_interim(&serde_json::to_vec(&res).unwrap())?;
                scope
                    .steps()
                    .record_result(run_id, step_no, res_enc, Utc::now())
                    .await?;
                scope
                    .runs()
                    .update_state(run_id, RunState::NeedsAttention, run_tainted, None)
                    .await?;
                emit(
                    &events,
                    AgentEvent::RunState {
                        run_id,
                        state: RunState::NeedsAttention,
                        reason: Some(format!("help_requested:{}", reason.as_db_str())),
                    },
                );
                return Ok(RunState::NeedsAttention);
            }

            if let Some(cd) = gov.connector_dispatch.as_ref()
                && let Some(target) = cd.resolve_target(&tc.name)
            {
                match target {
                    DispatchTarget::Connector {
                        connector_id,
                        tool_name,
                        connector,
                    } => {
                        let actor = SubjectId::from_uuid(run.bot_id);
                        match cd
                            .authorize_connector_call(
                                scope,
                                &run,
                                actor,
                                &connector_id,
                                &tool_name,
                                Arc::clone(&connector),
                                run_tainted,
                                gov.enforce_policy,
                                false,
                                now,
                            )
                            .await
                        {
                            Ok(ConnectorAuthOutcome::Authorized(prepared)) => {
                                is_idem = prepared.classified.idempotent;
                                approved_decision = Some(prepared.decision.clone());
                                prepared_connector = Some((Arc::clone(cd), *prepared));
                            }
                            Ok(ConnectorAuthOutcome::ApprovalRequired {
                                risk_class,
                                origin,
                                reason: _,
                            }) => {
                                let eff_origin = extract_origin_hint(&tc.arguments_json).or(origin);
                                match check_or_request_approval(
                                    scope,
                                    gov,
                                    run_id,
                                    run.bot_id,
                                    step_no,
                                    &tc,
                                    risk_class,
                                    eff_origin,
                                    run_tainted,
                                    &events,
                                    now,
                                )
                                .await?
                                {
                                    ApprovalCheckOutcome::Suspended => {
                                        return Ok(RunState::SuspendedApproval);
                                    }
                                    ApprovalCheckOutcome::Approved(app_dec) => {
                                        match cd
                                            .authorize_connector_call(
                                                scope,
                                                &run,
                                                actor,
                                                &connector_id,
                                                &tool_name,
                                                connector,
                                                run_tainted,
                                                gov.enforce_policy,
                                                true,
                                                now,
                                            )
                                            .await
                                        {
                                            Ok(ConnectorAuthOutcome::Authorized(prepared)) => {
                                                is_idem = prepared.classified.idempotent;
                                                approved_decision = Some(app_dec);
                                                prepared_connector =
                                                    Some((Arc::clone(cd), *prepared));
                                            }
                                            Ok(ConnectorAuthOutcome::ApprovalRequired {
                                                reason,
                                                ..
                                            }) => {
                                                return Err(AgentError::PolicyDenied(reason));
                                            }
                                            Err(err) => {
                                                scope
                                                    .runs()
                                                    .update_state(
                                                        run_id,
                                                        RunState::Failed,
                                                        run_tainted,
                                                        Some(Utc::now()),
                                                    )
                                                    .await?;
                                                return Err(err);
                                            }
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                scope
                                    .runs()
                                    .update_state(
                                        run_id,
                                        RunState::Failed,
                                        run_tainted,
                                        Some(Utc::now()),
                                    )
                                    .await?;
                                return Err(err);
                            }
                        }
                    }
                    DispatchTarget::Search { .. } => {
                        is_idem = true;
                        if gov.enforce_policy {
                            let origin = extract_origin_hint(&tc.arguments_json);
                            let rules = scope
                                .policy_rules()
                                .list_applicable(Some(run.bot_id), now)
                                .await?;
                            let dec = evaluate(
                                &rules,
                                &PolicyInput {
                                    org_id: scope.org_id(),
                                    bot_id: run.bot_id,
                                    tool_name: tc.name.clone(),
                                    risk_class: Some(RiskClass::Read),
                                    origin: origin.clone(),
                                    tainted: run_tainted,
                                    initiator: InitiatorKind::Bot,
                                    now,
                                },
                            );
                            crate::loops::policy::record_rule_hits(scope, &dec.matched_rule_ids)
                                .await;
                            match dec.effect {
                                PolicyEffect::Deny => {
                                    scope
                                        .runs()
                                        .update_state(
                                            run_id,
                                            RunState::Failed,
                                            run_tainted,
                                            Some(Utc::now()),
                                        )
                                        .await?;
                                    return Err(AgentError::PolicyDenied(dec.reason));
                                }
                                PolicyEffect::Ask => {
                                    match check_or_request_approval(
                                        scope,
                                        gov,
                                        run_id,
                                        run.bot_id,
                                        step_no,
                                        &tc,
                                        dec.risk_class,
                                        origin,
                                        run_tainted,
                                        &events,
                                        now,
                                    )
                                    .await?
                                    {
                                        ApprovalCheckOutcome::Suspended => {
                                            return Ok(RunState::SuspendedApproval);
                                        }
                                        ApprovalCheckOutcome::Approved(app_dec) => {
                                            approved_decision = Some(app_dec);
                                        }
                                    }
                                }
                                PolicyEffect::Allow => {
                                    approved_decision = Some(dec);
                                }
                            }
                        }
                        dispatch_search = Some(Arc::clone(cd));
                    }
                }
            } else if gov.enforce_policy {
                let origin = extract_origin_hint(&tc.arguments_json);
                let rules = scope
                    .policy_rules()
                    .list_applicable(Some(run.bot_id), now)
                    .await?;
                let args: serde_json::Value =
                    serde_json::from_str(&tc.arguments_json).unwrap_or(serde_json::Value::Null);
                let risk_class = if tc.name == crate::automation::run_context::REMEMBER_TOOL
                    || tc.name == crate::plan::UPDATE_PLAN_TOOL
                    || tc.name == crate::session_memory::UPDATE_NOTES_TOOL
                    || tc.name == crate::pages::PUBLISH_PAGE_TOOL
                    || tc.name == crate::background_calls::TASK_RESULT_TOOL
                    || tc.name == crate::ask_user::ASK_USER_TOOL
                {
                    Some(RiskClass::Read)
                } else if let Some(risk) = crate::automation::coworker::tool_risk(&tc.name) {
                    Some(risk)
                } else if let Some(risk) = crate::vault_handles::tool_risk(&tc.name) {
                    Some(risk)
                } else if let Some(risk) = crate::tasks::tool_risk_for(&tc.name, &args) {
                    Some(risk)
                } else if crate::local_files::is_local_files_tool(&tc.name) {
                    Some(crate::local_files::classify(scope, run.bot_id, &tc.name, &args).await)
                } else if crate::sandbox::is_computer_tool(&tc.name) {
                    // The bot's own computer: routine work goes ahead without asking.
                    Some(RiskClass::Read)
                } else if crate::sandbox::is_browser_tool(&tc.name) {
                    // A visible browser on the person's own machine acts as them, so it is held
                    // to the strict rules; the bot's container browser is not.
                    let on_users_machine = match gov.local_browser.as_ref() {
                        Some(browser) => {
                            let lender = crate::tasks::shared_computer_owner(scope, run_id)
                                .await?
                                .unwrap_or(run.bot_id);
                            browser.is_active(run.bot_id).await || browser.is_active(lender).await
                        }
                        None => false,
                    };
                    Some(if on_users_machine {
                        crate::sandbox::classify_browser_tool_risk(&tc.name, &args)
                    } else {
                        crate::sandbox::classify_container_browser_risk(&tc.name, &args)
                    })
                } else {
                    None
                };
                let dec = crate::local_files::require_asking(
                    &tc.name,
                    evaluate(
                        &rules,
                        &PolicyInput {
                            org_id: scope.org_id(),
                            bot_id: run.bot_id,
                            tool_name: tc.name.clone(),
                            risk_class,
                            origin: origin.clone(),
                            tainted: run_tainted,
                            initiator: InitiatorKind::Bot,
                            now,
                        },
                    ),
                );
                crate::loops::policy::record_rule_hits(scope, &dec.matched_rule_ids).await;
                match dec.effect {
                    PolicyEffect::Deny => {
                        let _ = scope
                            .audit()
                            .append(NewAudit {
                                id: None,
                                actor_uuid: ActorId::from_uuid(run.bot_id),
                                action_class: "policy.denied".into(),
                                payload_hmac: run_audit_hmac(scope.audit(), run_id, &tc.name).await,
                                created_at: None,
                            })
                            .await;
                        scope
                            .runs()
                            .update_state(run_id, RunState::Failed, run_tainted, Some(Utc::now()))
                            .await?;
                        return Err(AgentError::PolicyDenied(dec.reason));
                    }
                    PolicyEffect::Ask => {
                        match check_or_request_approval(
                            scope,
                            gov,
                            run_id,
                            run.bot_id,
                            step_no,
                            &tc,
                            dec.risk_class,
                            origin,
                            run_tainted,
                            &events,
                            now,
                        )
                        .await?
                        {
                            ApprovalCheckOutcome::Suspended => {
                                return Ok(RunState::SuspendedApproval);
                            }
                            ApprovalCheckOutcome::Approved(app_dec) => {
                                approved_decision = Some(app_dec);
                            }
                        }
                    }
                    PolicyEffect::Allow => {
                        approved_decision = Some(dec);
                    }
                }
            }

            // Shown in the trace: what the model asked for, before private values go back in.
            let args_shown = redact_tool_args(&tc.arguments_json);
            if let (Some(vault), Some(dec)) = (gov.vault.as_deref(), approved_decision.as_ref()) {
                let rehydrated = rehydrate_text(scope, vault, run_id, &tc.arguments_json, dec)
                    .await
                    .map_err(|e| AgentError::PolicyDenied(e.to_string()))?;
                private_values_shown |= rehydrated != tc.arguments_json;
                tc.arguments_json = rehydrated;
            } else {
                let _ = RiskClass::Read;
            }

            pending_calls.remove(0);
            next_step_no += 1;
            let idem_key = format!("{run_id}:{step_no}");

            let intent = StepIntent {
                kind: StepKind::ToolCall,
                model: cfg.model.clone(),
                tool_call: Some(tc.clone()),
            };
            let intent_enc = scope.seal_interim(&serde_json::to_vec(&intent).unwrap())?;
            scope
                .steps()
                .record_intent(RunStepRecord {
                    run_id,
                    org_id: scope.org_id(),
                    step_no,
                    kind: "tool_call".into(),
                    idempotency_key: idem_key.clone(),
                    idempotent: is_idem,
                    intent_enc,
                    result_enc: None,
                    started_at: Utc::now(),
                    finished_at: None,
                })
                .await?;

            emit(
                &events,
                AgentEvent::ToolCall {
                    run_id,
                    call_id: tc.id.clone(),
                    tool: tc.name.clone(),
                    args_redacted: args_shown,
                },
            );

            let mut out = if let Some((cd, prepared)) = prepared_connector {
                let mut conn_out = cd
                    .execute_prepared_call(
                        scope,
                        &run,
                        SubjectId::from_uuid(run.bot_id),
                        prepared,
                        &tc,
                        Utc::now(),
                    )
                    .await?;
                conn_out.tainted = true;
                conn_out
            } else if let Some(cd) = dispatch_search {
                let mut search_out = cd.execute_search_call(&tc).await?;
                search_out.tainted = true;
                search_out
            } else {
                tools.execute(&tc, &idem_key).await?
            };
            // A run that keeps getting the same answer to the same call is going in circles.
            if let Some(note) = repeat_nudge(&replay_msgs, &tc, &out.summary) {
                out.summary.push_str(&note);
            }
            run_tainted |= out.tainted;
            let summary_redacted = redact_tool_args(&out.summary);
            emit(
                &events,
                AgentEvent::ToolResult {
                    run_id,
                    call_id: tc.id.clone(),
                    tool: tc.name.clone(),
                    summary_redacted: summary_redacted.clone(),
                    tainted: out.tainted,
                },
            );

            let msg_enc = scope.seal_interim(summary_redacted.as_bytes())?;
            let _ = scope
                .messages()
                .append(
                    run.session_id,
                    uggla_core::SubjectId::from_uuid(run.bot_id),
                    MessageRole::Tool,
                    msg_enc,
                    "org_interim_kek_v1",
                    true,
                )
                .await?;

            // A screenshot's picture is kept only in memory for the next model steps, never in
            // the stored step or message.
            let image = take_tool_image(&mut out.raw_json);
            let res = StepResult {
                assistant_text: String::new(),
                tool_calls: vec![tc],
                tool_output: Some(out),
                tainted: run_tainted,
            };
            let res_enc = scope.seal_interim(&serde_json::to_vec(&res).unwrap())?;
            scope
                .steps()
                .record_result(run_id, step_no, res_enc, Utc::now())
                .await?;
            append_replay_result(&mut replay_msgs, &res);
            if let (Some(image), Some(last)) = (image, replay_msgs.last_mut())
                && gov.screenshots_to_model
            {
                last.images.push(image);
            }
            continue;
        }

        // Otherwise execute next LLM completion step
        let step_no = next_step_no;
        next_step_no += 1;
        let idem_key = format!("{run_id}:{step_no}");
        // A step that only digests tool output can use the bot's cheaper model, if it has one.
        let step_model = crate::model_routing::step_model(
            &cfg.model,
            gov.tool_followup_model.as_deref(),
            replay_msgs.last().is_some_and(|m| m.role == Role::Tool),
        )
        .to_string();
        let intent = StepIntent {
            kind: StepKind::LlmCall,
            model: step_model.clone(),
            tool_call: None,
        };
        let intent_enc = scope.seal_interim(&serde_json::to_vec(&intent).unwrap())?;
        scope
            .steps()
            .record_intent(RunStepRecord {
                run_id,
                org_id: scope.org_id(),
                step_no,
                kind: "llm_call".into(),
                idempotency_key: idem_key,
                idempotent: true,
                intent_enc,
                result_enc: None,
                started_at: Utc::now(),
                finished_at: None,
            })
            .await?;

        let mut req = build_steered_request(
            scope,
            run.session_id,
            Some(steer_after),
            step_model.clone(),
            cfg.system_prompt.clone(),
            tool_defs.clone(),
            &replay_msgs,
        )
        .await?;

        // The last steps of a run offer no tools, so a run that is still working when it runs
        // low on steps ends with an answer about what it found instead of a bare failure.
        if step_no + 1 >= step_cap {
            req.tools.clear();
            req.messages.push(ChatMessage {
                role: Role::User,
                content: "[Notice from the system, not the user] You are out of steps for this \
                          request, so no more tools are available. Answer now with what you have \
                          found: say what you did, what you learned, and what is still \
                          unfinished, so the user can ask you to continue."
                    .into(),
                tool_call_id: None,
                tool_calls: Vec::new(),
                images: Vec::new(),
            });
        }

        // Every step re-sends the history; old tool output is shortened so cost does not grow
        // with every page the bot has looked at.
        crate::context::compact_old_tool_outputs(
            &mut req.messages,
            crate::context::KEEP_RECENT_TOOL_OUTPUTS,
            crate::context::OLD_TOOL_OUTPUT_CHARS,
        );
        crate::context::drop_old_images(&mut req.messages, crate::context::KEEP_RECENT_IMAGES);
        req.fit_to(
            &provider.capabilities(),
            gov.screenshots_to_model && !private_values_shown,
        );
        // Every step re-sends the history, so check it still fits the model's window.
        let window = gov
            .context_window_tokens
            .unwrap_or_else(|| crate::context_window::model_window(&req.model));
        match crate::context_window::fit_to_window(&mut req, window) {
            crate::context_window::Fit::Fits => {}
            crate::context_window::Fit::Shortened { before, after } => tracing::info!(
                %run_id, step_no, window, before, after,
                "shortened the request to fit the model's context window"
            ),
            crate::context_window::Fit::StillTooLarge { estimate, budget } => tracing::warn!(
                %run_id, step_no, window, estimate, budget,
                "request is still estimated larger than the model's context window; sending it anyway"
            ),
        }

        if let Some(vault) = gov.vault.as_deref()
            && !gov.local_llm_egress
        {
            let now = Utc::now();
            let sess = scope.sessions().get(run.session_id).await?;
            let subj = sess
                .map(|s| s.subject_id)
                .unwrap_or_else(|| SubjectId::from_uuid(run.bot_id));
            let expires_at = now + ChronoDuration::hours(24);
            for msg in &mut req.messages {
                if !msg.content.is_empty() {
                    msg.content = Tokenizer::tokenize_and_persist(
                        scope,
                        vault,
                        run_id,
                        subj,
                        &msg.content,
                        expires_at,
                        now,
                    )
                    .await
                    .map_err(|e| AgentError::PolicyDenied(e.to_string()))?;
                }
                for tc in &mut msg.tool_calls {
                    if !tc.arguments_json.is_empty() {
                        tc.arguments_json = Tokenizer::tokenize_and_persist(
                            scope,
                            vault,
                            run_id,
                            subj,
                            &tc.arguments_json,
                            expires_at,
                            now,
                        )
                        .await
                        .map_err(|e| AgentError::PolicyDenied(e.to_string()))?;
                    }
                }
            }
            if let Some(sys) = req.system.as_mut() {
                *sys = Tokenizer::tokenize_and_persist(
                    scope, vault, run_id, subj, sys, expires_at, now,
                )
                .await
                .map_err(|e| AgentError::PolicyDenied(e.to_string()))?;
            }
        }

        // Model APIs reject `:` in tool names. Only the request uses the wire form; policy,
        // approvals, audit and history keep `connector:tool`.
        for def in &mut req.tools {
            def.name = wire_tool_name(&def.name);
        }
        for tc in req.messages.iter_mut().flat_map(|m| &mut m.tool_calls) {
            tc.name = wire_tool_name(&tc.name);
        }

        if gov.enforce_policy && cfg.provider_ctx.waiver.is_none() {
            let pid = crate::model_settings::policy_id(provider.kind());
            decide_and_audit_provider_from_store(
                scope,
                cfg.provider_ctx.org_residency,
                &pid,
                provider.metadata(),
                ActorId::from_uuid(run.bot_id),
                Utc::now(),
            )
            .await?;
        }

        let mut held_reservations: Vec<Uuid> = Vec::new();
        if gov.enforce_policy {
            let budgets = scope.budgets().list().await?;
            let now_b = Utc::now();
            let subj_b = SubjectId::from_uuid(run.bot_id);
            for b in budgets.into_iter().filter(|b| {
                b.scope == "org"
                    || (b.scope == "bot" && b.scope_id == Some(run.bot_id))
                    || (b.scope == "session" && b.scope_id == Some(run.session_id))
            }) {
                let est = 100i64;
                match BudgetService::reserve(scope, b.id, run_id, est, subj_b, now_b)
                    .await
                    .map_err(AgentError::Llm)?
                {
                    ReserveOutcome::Reserved(rec) => held_reservations.push(rec.id),
                    ReserveOutcome::CapReached { action, .. } => match action {
                        OnCapAction::Stop => {
                            for rid in &held_reservations {
                                let _ = BudgetService::release(scope, *rid).await;
                            }
                            scope
                                .runs()
                                .update_state(run_id, RunState::Failed, run_tainted, Some(now_b))
                                .await?;
                            return Err(AgentError::Llm(LlmError::BudgetCapReached {
                                budget_id: b.id,
                                action: "stop".into(),
                            }));
                        }
                        OnCapAction::Ask => {
                            let req_hash = compute_request_hash(
                                run_id,
                                step_no as i32,
                                "budget.cap",
                                b.id.as_bytes(),
                                None,
                                run_tainted,
                            );
                            let existing_approvals = scope.approvals().list_by_run(run_id).await?;
                            let approved = existing_approvals
                                .iter()
                                .rfind(|a| {
                                    a.step_no == step_no as i32 && a.request_hash == req_hash
                                })
                                .is_some_and(|a| a.state == "approved");
                            if !approved {
                                for rid in &held_reservations {
                                    let _ = BudgetService::release(scope, *rid).await;
                                }
                                let ttl_secs = if gov.approval_ttl_secs > 0 {
                                    gov.approval_ttl_secs
                                } else {
                                    900
                                };
                                ApprovalService::request_approval(
                                    scope,
                                    ApprovalRequestInput {
                                        run_id,
                                        step_no: step_no as i32,
                                        request_hash: req_hash,
                                        summary: format!("Budget cap reached for {}", b.id),
                                        risk_class: "budget_override".into(),
                                        origin: None,
                                        tainted: run_tainted,
                                        ttl: ChronoDuration::seconds(ttl_secs),
                                        actor: SubjectId::from_uuid(run.bot_id),
                                        now: now_b,
                                    },
                                )
                                .await
                                .map_err(|e| AgentError::PolicyDenied(e.to_string()))?;
                                scope
                                    .runs()
                                    .update_state(
                                        run_id,
                                        RunState::SuspendedApproval,
                                        run_tainted,
                                        None,
                                    )
                                    .await?;
                                emit(
                                    &events,
                                    AgentEvent::RunState {
                                        run_id,
                                        state: RunState::SuspendedApproval,
                                        reason: Some("budget_cap_approval_required".into()),
                                    },
                                );
                                return Ok(RunState::SuspendedApproval);
                            }
                        }
                        OnCapAction::Degrade => {
                            req.max_tokens = Some(req.max_tokens.unwrap_or(512).min(128));
                        }
                    },
                }
            }
        }

        let mut delta_stream = match open_model_stream(
            provider,
            &cfg.provider_ctx,
            req,
            &cancel,
            &events,
            run_id,
            &gov.fallback_models,
        )
        .await
        {
            Ok(s) => s,
            Err(LlmError::Cancelled) => {
                for rid in &held_reservations {
                    let _ = BudgetService::release(scope, *rid).await;
                }
                scope
                    .runs()
                    .update_state(run_id, RunState::Cancelled, run_tainted, Some(Utc::now()))
                    .await?;
                return Ok(RunState::Cancelled);
            }
            Err(e) => {
                for rid in &held_reservations {
                    let _ = BudgetService::release(scope, *rid).await;
                }
                return Err(AgentError::Llm(e));
            }
        };

        let mut assistant_text = String::new();
        let mut tool_builders: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
        let mut usage_tokens = TokenUsage::default();
        let mut finish_reason = FinishReason::Stop;

        while let Some(item) = delta_stream.next().await {
            match item {
                Ok(Delta::Text(chunk)) => {
                    assistant_text.push_str(&chunk);
                    emit(
                        &events,
                        AgentEvent::Delta {
                            run_id,
                            text: chunk,
                        },
                    );
                }
                Ok(Delta::ToolCallStart { index, id, name }) => {
                    tool_builders
                        .entry(index)
                        .or_insert_with(|| (id, name, String::new()));
                }
                Ok(Delta::ToolCallArgsDelta {
                    index,
                    json_fragment,
                }) => {
                    tool_builders
                        .entry(index)
                        .or_default()
                        .2
                        .push_str(&json_fragment);
                }
                Ok(Delta::Usage(u)) => {
                    usage_tokens = u;
                }
                Ok(Delta::Done(reason)) => {
                    finish_reason = reason;
                }
                Err(LlmError::Cancelled) => {
                    for rid in &held_reservations {
                        let _ = BudgetService::release(scope, *rid).await;
                    }
                    scope
                        .runs()
                        .update_state(run_id, RunState::Cancelled, run_tainted, Some(Utc::now()))
                        .await?;
                    return Ok(RunState::Cancelled);
                }
                Err(e) => {
                    for rid in &held_reservations {
                        let _ = BudgetService::release(scope, *rid).await;
                    }
                    scope
                        .runs()
                        .update_state(run_id, RunState::Failed, run_tainted, Some(Utc::now()))
                        .await?;
                    emit(
                        &events,
                        AgentEvent::Error {
                            run_id,
                            message: e.to_string(),
                        },
                    );
                    return Err(AgentError::Llm(e));
                }
            }
        }

        // Persist labelled usage figures cleanly (`computed` + `estimated`)
        let summary = usage_from_response(
            provider.kind(),
            &step_model,
            None,
            usage_tokens,
            price_table,
        );
        // A model with no price would otherwise count as free and run past every budget, so
        // budgets charge it at the provider's highest listed price. The usage record itself
        // keeps no cost figure, since none is known.
        let actual_cost = summary.cost_micro_eur.or_else(|| {
            let worst = price_table.worst_case_cost_micro_eur(provider.kind(), &usage_tokens);
            if !held_reservations.is_empty() {
                tracing::warn!(
                    %run_id, model = %step_model, charged = ?worst,
                    "no price for this model; charging budgets the provider's highest price"
                );
            }
            worst
        });
        let actual_cost = actual_cost.unwrap_or(0);
        for rid in &held_reservations {
            let _ = BudgetService::settle(scope, *rid, actual_cost).await;
        }
        scope
            .usage()
            .record(UsageRecord {
                id: Uuid::new_v4(),
                org_id: scope.org_id(),
                run_id: Some(run_id),
                provider: serde_json::to_string(&provider.kind())
                    .unwrap_or_default()
                    .trim_matches('"')
                    .to_string(),
                model: step_model.clone(),
                input_tokens: Some(usage_tokens.input_tokens as i64),
                output_tokens: Some(usage_tokens.output_tokens as i64),
                figure_kind: if summary.cost_micro_eur.is_some() {
                    "estimated".into()
                } else {
                    "computed".into()
                },
                cost_micro_eur: summary.cost_micro_eur,
                price_table_version: summary.price_table_version.clone(),
                created_at: Utc::now(),
            })
            .await?;
        emit(&events, AgentEvent::Usage { run_id, summary });

        let calls: Vec<ToolCall> = tool_builders
            .into_values()
            .map(|(id, name, arguments_json)| ToolCall {
                id,
                name: internal_tool_name(name),
                arguments_json,
            })
            .collect();

        let step_res = StepResult {
            assistant_text: assistant_text.clone(),
            tool_calls: calls.clone(),
            tool_output: None,
            tainted: run_tainted,
        };
        let res_enc = scope.seal_interim(&serde_json::to_vec(&step_res).unwrap())?;
        scope
            .steps()
            .record_result(run_id, step_no, res_enc, Utc::now())
            .await?;
        append_replay_result(&mut replay_msgs, &step_res);

        if calls.is_empty() && finish_reason != FinishReason::ToolUse {
            let mut final_text = assistant_text.clone();
            let mut finish_reason_note: Option<String> = None;
            if let Some(goal) = goal.as_ref() {
                let skill_checks = if goal.skill_checks {
                    crate::automation::run_context::skill_checks(scope, run_id, run.bot_id)
                        .await
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let subject = scope
                    .sessions()
                    .get(run.session_id)
                    .await?
                    .map_or_else(|| SubjectId::from_uuid(run.bot_id), |s| s.subject_id);
                let outcome = crate::loops::gate::check(&crate::loops::gate::GateInput {
                    call: crate::loops::model::OneShot {
                        scope,
                        provider,
                        ctx: &cfg.provider_ctx,
                        price_table,
                        vault: gov.vault.as_deref().filter(|_| !gov.local_llm_egress),
                        enforce_budgets: gov.enforce_policy,
                        run_id,
                        session_id: run.session_id,
                        bot_id: Some(run.bot_id),
                        subject,
                    },
                    goal,
                    skill_checks: &skill_checks,
                    answer: &assistant_text,
                    transcript: &replay_msgs,
                    history: &gate_history,
                    run_model: &cfg.model,
                })
                .await;
                let verify_step = next_step_no;
                next_step_no += 1;
                crate::loops::gate::record(
                    scope,
                    run_id,
                    verify_step,
                    &cfg.model,
                    &outcome.verdict,
                    run_tainted,
                )
                .await?;
                gate_history.absorb(&outcome.verdict);
                emit(
                    &events,
                    AgentEvent::Verification {
                        run_id,
                        round: outcome.verdict.round,
                        max_attempts: outcome.verdict.max_attempts,
                        decision: format!("{:?}", outcome.verdict.decision).to_lowercase(),
                        score: outcome.verdict.score.map(|s| s.to_string()),
                        feedback: outcome.verdict.feedback.clone(),
                    },
                );
                let label = match outcome.verdict.decision {
                    crate::loops::gate::Decision::Pass => "goal.met",
                    crate::loops::gate::Decision::Rework => "goal.rework",
                    crate::loops::gate::Decision::GiveUp => "goal.unmet",
                    crate::loops::gate::Decision::Unverified => "goal.unverified",
                };
                let _ = scope
                    .audit()
                    .append(NewAudit {
                        id: None,
                        actor_uuid: ActorId::from_uuid(run.bot_id),
                        action_class: label.into(),
                        payload_hmac: run_audit_hmac(
                            scope.audit(),
                            run_id,
                            &format!("{label}:{}", outcome.verdict.round),
                        )
                        .await,
                        created_at: None,
                    })
                    .await;
                if outcome.verdict.decision == crate::loops::gate::Decision::Rework {
                    replay_msgs.push(crate::loops::gate::feedback_message(&outcome.verdict));
                    step_cap += crate::loops::gate::REWORK_STEPS;
                    pending_calls = Vec::new();
                    continue;
                }
                final_text = outcome.deliver;
                finish_reason_note = match outcome.verdict.decision {
                    crate::loops::gate::Decision::GiveUp => Some(format!(
                        "goal not met after {} attempts",
                        outcome.verdict.round
                    )),
                    crate::loops::gate::Decision::Unverified => outcome
                        .verdict
                        .note
                        .clone()
                        .map(|n| format!("goal not checked: {n}")),
                    _ => None,
                };
            }
            if !final_text.is_empty() {
                let enc = scope.seal_interim(final_text.as_bytes())?;
                let sess = scope.sessions().get(run.session_id).await?;
                let subj = sess
                    .map(|s| s.subject_id)
                    .unwrap_or_else(|| uggla_core::SubjectId::from_uuid(run.bot_id));
                let _ = scope
                    .messages()
                    .append(
                        run.session_id,
                        subj,
                        MessageRole::Assistant,
                        enc,
                        "org_interim_kek_v1",
                        run_tainted,
                    )
                    .await?;
            }
            scope
                .runs()
                .update_state(run_id, RunState::Completed, run_tainted, Some(Utc::now()))
                .await?;
            emit(
                &events,
                AgentEvent::RunState {
                    run_id,
                    state: RunState::Completed,
                    reason: finish_reason_note,
                },
            );
            return Ok(RunState::Completed);
        }

        pending_calls = calls;
    }

    let _ = HashMap::<String, ()>::new();
    scope
        .runs()
        .update_state(run_id, RunState::Failed, run_tainted, Some(Utc::now()))
        .await?;
    emit(
        &events,
        AgentEvent::RunState {
            run_id,
            state: RunState::Failed,
            reason: Some(format!(
                "step limit reached ({step_cap} steps) without a final answer"
            )),
        },
    );
    Ok(RunState::Failed)
}

const REPEAT_NOTICE_MARKER: &str = "\n\n[Notice: this exact call";
/// The call has already returned this same result this many times before the nudge appears.
const REPEATS_BEFORE_NUDGE: usize = 2;

/// A short notice to append when `call` has just produced `summary` and the earlier history
/// shows the same call producing the same result at least [`REPEATS_BEFORE_NUDGE`] times: the
/// run is going in circles. Comparing results, not just calls, matters: a page snapshot is
/// asked for with identical arguments after every click, and that is fine while the page changes.
fn repeat_nudge(history: &[ChatMessage], call: &ToolCall, summary: &str) -> Option<String> {
    let without_notice = |text: &str| {
        text.split(REPEAT_NOTICE_MARKER)
            .next()
            .unwrap_or("")
            .to_string()
    };
    let same_call: Vec<&str> = history
        .iter()
        .flat_map(|m| m.tool_calls.iter())
        .filter(|c| c.name == call.name && c.arguments_json == call.arguments_json)
        .map(|c| c.id.as_str())
        .collect();
    let earlier = history
        .iter()
        .filter(|m| m.role == Role::Tool)
        .filter(|m| {
            m.tool_call_id
                .as_deref()
                .is_some_and(|id| same_call.contains(&id))
        })
        .filter(|m| without_notice(&m.content) == summary)
        .count();
    (earlier >= REPEATS_BEFORE_NUDGE).then(|| {
        format!(
            "{REPEAT_NOTICE_MARKER} has returned this same result {} times. It is not working; \
             try something different, or answer with what you have.]",
            earlier + 1
        )
    })
}

#[cfg(test)]
mod repeat_tests {
    use super::*;

    fn call(id: &str, name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments_json: args.into(),
        }
    }
    fn assistant(calls: Vec<ToolCall>) -> ChatMessage {
        ChatMessage {
            role: Role::Assistant,
            content: String::new(),
            tool_call_id: None,
            tool_calls: calls,
            images: Vec::new(),
        }
    }
    fn result(id: &str, text: &str) -> ChatMessage {
        ChatMessage {
            role: Role::Tool,
            content: text.into(),
            tool_call_id: Some(id.into()),
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }

    fn history(results: &[&str]) -> Vec<ChatMessage> {
        let mut h = Vec::new();
        for (i, r) in results.iter().enumerate() {
            let id = format!("c{i}");
            h.push(assistant(vec![call(&id, "browser_snapshot", "{}")]));
            h.push(result(&id, r));
        }
        h
    }

    #[test]
    fn the_same_call_returning_the_same_result_again_and_again_is_flagged() {
        let h = history(&["page A", "page A"]);
        let now = call("c2", "browser_snapshot", "{}");
        let nudge = repeat_nudge(&h, &now, "page A").expect("third identical result");
        assert!(
            nudge.contains("3 times") && nudge.contains("something different"),
            "{nudge}"
        );
    }

    #[test]
    fn a_page_that_changed_is_not_a_loop() {
        let h = history(&["page A", "page B"]);
        let now = call("c2", "browser_snapshot", "{}");
        assert!(repeat_nudge(&h, &now, "page C").is_none());
        // The same arguments again, but the page moved on in between.
        assert!(repeat_nudge(&history(&["page A", "page B"]), &now, "page A").is_none());
    }

    #[test]
    fn different_arguments_are_different_calls() {
        let h = history(&["same", "same"]);
        let now = call("c2", "browser_snapshot", r#"{"page_id":"p2"}"#);
        assert!(repeat_nudge(&h, &now, "same").is_none());
    }

    #[test]
    fn earlier_notices_do_not_hide_the_repetition() {
        let noticed =
            format!("page A{REPEAT_NOTICE_MARKER} has returned this same result 3 times.]");
        let h = history(&["page A", "page A", &noticed]);
        let now = call("c3", "browser_snapshot", "{}");
        assert!(repeat_nudge(&h, &now, "page A").is_some());
    }
}

#[cfg(test)]
mod tool_name_tests {
    use super::*;

    #[test]
    fn connector_names_round_trip_through_the_model_form() {
        let wire = wire_tool_name("google-calendar:list_events");
        assert_eq!(wire, "google-calendar__list_events");
        assert_eq!(internal_tool_name(wire), "google-calendar:list_events");
        assert_eq!(internal_tool_name("web_search".into()), "web_search");
    }
}

#[cfg(test)]
mod replay_shape_tests {
    use super::*;
    use uggla_llm::CompletionRequest;
    use uggla_llm::adapters::build_openai_chat_request_body;

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments_json: "{}".into(),
        }
    }

    fn tool_step(tc: ToolCall, summary: &str) -> StepResult {
        StepResult {
            assistant_text: String::new(),
            tool_calls: vec![tc],
            tool_output: Some(ToolOutput {
                summary: summary.into(),
                raw_json: serde_json::json!({}),
                idempotent: true,
                tainted: false,
            }),
            tainted: false,
        }
    }

    /// OpenAI-style APIs (OpenAI, DeepSeek, compatible servers) reject a transcript unless every
    /// `tool` message directly follows the assistant message that made the call and names it,
    /// with one `tool` message per call. A model that makes two calls in one step is the case
    /// that broke runs with HTTP 422.
    #[test]
    fn a_step_with_several_tool_calls_replays_as_one_assistant_message_then_one_tool_message_each()
    {
        let mut replay = Vec::new();
        append_replay_result(
            &mut replay,
            &StepResult {
                assistant_text: "Let me take a look.".into(),
                tool_calls: vec![call("c1", "shell_exec"), call("c2", "shell_exec")],
                tool_output: None,
                tainted: false,
            },
        );
        append_replay_result(&mut replay, &tool_step(call("c1", "shell_exec"), "out one"));
        append_replay_result(&mut replay, &tool_step(call("c2", "shell_exec"), "out two"));

        let req = CompletionRequest {
            model: "m".into(),
            system: None,
            messages: replay,
            tools: vec![],
            max_tokens: None,
            temperature: None,
            enable_vision: false,
        };
        let body = build_openai_chat_request_body(&req);
        let msgs = body["messages"].as_array().unwrap();
        let roles: Vec<&str> = msgs.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["assistant", "tool", "tool"], "{msgs:#?}");
        assert_eq!(msgs[0]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(msgs[1]["tool_call_id"], "c1");
        assert_eq!(msgs[2]["tool_call_id"], "c2");
        assert_eq!(msgs[1]["content"], "out one");
    }

    #[test]
    fn every_tool_message_names_a_call_made_by_the_assistant_message_before_it() {
        let mut replay = Vec::new();
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            let id = format!("id{i}");
            append_replay_result(
                &mut replay,
                &StepResult {
                    assistant_text: String::new(),
                    tool_calls: vec![call(&id, name)],
                    tool_output: None,
                    tainted: false,
                },
            );
            append_replay_result(&mut replay, &tool_step(call(&id, name), "ok"));
        }
        let mut open: Vec<String> = Vec::new();
        for m in &replay {
            match m.role {
                Role::Assistant => {
                    assert!(open.is_empty(), "calls left unanswered: {open:?}");
                    open = m.tool_calls.iter().map(|c| c.id.clone()).collect();
                }
                Role::Tool => {
                    let id = m.tool_call_id.as_ref().expect("tool message needs an id");
                    let pos = open
                        .iter()
                        .position(|o| o == id)
                        .expect("answers a known call");
                    open.remove(pos);
                }
                _ => {}
            }
        }
        assert!(open.is_empty());
    }
}
