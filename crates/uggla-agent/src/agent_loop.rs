use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use chrono::Utc;
use futures_util::StreamExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uggla_core::SandboxId;
use uggla_llm::{
    CompletionRequest, DeltaStream, LlmError, LlmProvider, PriceTable, ProviderCallContext,
    ToolCall, ToolDefinition, stream_with_guard,
};
use uggla_store::{OrgScope, RunState};
use uggla_vault::VaultService;
use uuid::Uuid;

use crate::connector_dispatch::ConnectorDispatchContext;
use crate::context::AgentEvent;
use crate::error::AgentError;
use crate::lease::ControlLeaseService;

mod approval_card;
mod authorize;
mod compaction;
mod finish;
mod model_step;
mod replay;
mod state;
mod tool_step;
pub(crate) use tool_step::after_outside_content;

use model_step::ModelStep;
pub(crate) use replay::append_replay_result;
use state::{Flow, LoopState, RunCtx};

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

/// A second provider, ready to call: its residency context carries its own waiver.
#[derive(Clone)]
pub struct Backup {
    pub to: crate::runtime::BackupProvider,
    pub ctx: ProviderCallContext,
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
    /// Bots' own computers: what each browser last showed, and which hold a person's sign-ins.
    pub sandboxes: Option<Arc<crate::sandbox::SandboxManager>>,
    /// The person's shared folders, so an approval to change or delete one of their files can
    /// show what the change would do.
    pub local_files: Option<Arc<crate::local_files::LocalFiles>>,
    /// Other models on the same provider to try, in order, when the run's model keeps failing
    /// before it answers. Empty unless the person approved a fallback chain.
    pub fallback_models: Vec<String>,
    /// Another provider the owner set up for when this one has nothing left. It gets the same
    /// residency check, with its own waiver.
    pub backup: Option<Backup>,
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
            sandboxes: None,
            local_files: None,
            fallback_models: Vec::new(),
            backup: None,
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
            sandboxes: None,
            local_files: None,
            fallback_models: Vec::new(),
            backup: None,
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

/// Takes a picture a tool returned (`{"image": {"media_type", "data_base64"}}`) out of its raw
/// output, so it is never stored with the step.
pub(crate) fn take_tool_image(raw: &mut serde_json::Value) -> Option<uggla_llm::ImagePart> {
    let image = raw.as_object_mut()?.remove("image")?;
    let part: uggla_llm::ImagePart = serde_json::from_value(image).ok()?;
    (!part.data_base64.is_empty() && part.media_type.starts_with("image/")).then_some(part)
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
    gov: &GovernanceContext,
) -> Result<Answering, LlmError> {
    let say = |reason: String| {
        emit(
            events,
            AgentEvent::RunState {
                run_id,
                state: RunState::Running,
                reason: Some(reason),
            },
        );
    };
    let mut attempt = 1;
    let err = loop {
        let err = match first_chunk(provider, ctx, req.clone(), cancel).await {
            Ok(stream) => {
                return Ok(Answering {
                    stream,
                    provider: provider.kind(),
                    model: req.model,
                    stands_in: false,
                });
            }
            Err(err) => err,
        };
        // Nothing is gained by waiting for a limit that resets much later when somebody else
        // can answer now.
        let far_off = matches!(err, LlmError::RateLimited { retry_after_secs: Some(s) }
            if s > MAX_RETRY_WAIT_SECS);
        let Some(wait) = retry_wait(attempt, &err).filter(|_| !(far_off && gov.backup.is_some()))
        else {
            break err;
        };
        tracing::warn!(%run_id, attempt, %err, "temporary model error; trying again");
        say(format!(
            "model_retry: temporary model error, trying again in {}s ({} of {})",
            wait.as_secs(),
            attempt + 1,
            MODEL_ATTEMPTS
        ));
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = cancel.cancelled() => return Err(LlmError::Cancelled),
        }
        attempt += 1;
    };
    // The model is still failing after every try. Before any output there is nothing to repeat
    // or undo, so the approved fallback models get one try each, in order.
    if err.is_retryable() {
        for model in &gov.fallback_models {
            tracing::warn!(%run_id, %model, "model keeps failing; trying an approved fallback");
            say(format!(
                "model_fallback: {} keeps failing, trying {model}",
                req.model
            ));
            let mut other = req.clone();
            other.model.clone_from(model);
            limit_reply(&mut other);
            match first_chunk(provider, ctx, other, cancel).await {
                Ok(stream) => {
                    return Ok(Answering {
                        stream,
                        provider: provider.kind(),
                        model: model.clone(),
                        stands_in: true,
                    });
                }
                Err(LlmError::Cancelled) => return Err(LlmError::Cancelled),
                Err(_) => {}
            }
        }
    }
    // The other provider also helps when this one's keys are refused for good (no credit, say).
    let out_of_keys = matches!(
        err,
        LlmError::HttpStatus {
            status: 401..=403,
            ..
        }
    );
    if let Some(Backup { to, ctx }) = &gov.backup
        && (err.is_retryable() || out_of_keys)
    {
        let model = &to.model;
        tracing::warn!(%run_id, %model, %err, "handing over to the backup provider");
        say(format!(
            "model_fallback: {} can't answer now, trying {model} from the backup provider",
            req.model
        ));
        let mut other = req;
        other.model.clone_from(model);
        limit_reply(&mut other);
        // It may see less at once than the first model, or no pictures.
        other.fit_to(&to.provider.capabilities(), true);
        crate::context_window::fit_to_window(
            &mut other,
            crate::context_window::model_window(model),
        );
        match first_chunk(to.provider.as_ref(), ctx, other, cancel).await {
            Ok(stream) => {
                return Ok(Answering {
                    stream,
                    provider: to.provider.kind(),
                    model: model.clone(),
                    stands_in: true,
                });
            }
            Err(LlmError::Cancelled) => return Err(LlmError::Cancelled),
            Err(second) => tracing::warn!(%run_id, err = %second, "the backup provider failed too"),
        }
    }
    Err(err)
}

/// Keeps the reply within what the request's model, which was not the one asked first, allows.
fn limit_reply(req: &mut CompletionRequest) {
    let window = crate::context_window::model_window(&req.model);
    let most = crate::context_window::reply_limit(&req.model, window);
    req.max_tokens = req.max_tokens.map(|n| n.min(most));
}

/// An answer that has begun, and who gives it: usage is priced and recorded for that model.
struct Answering {
    stream: DeltaStream,
    provider: uggla_llm::ProviderKind,
    model: String,
    /// Not the model that was asked, which could not answer.
    stands_in: bool,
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

/// Ends a cancelled run, wherever the cancel was seen.
async fn stop_cancelled(ctx: &RunCtx<'_>, tainted: bool) -> Result<RunState, AgentError> {
    let run_id = ctx.run.id;
    ctx.scope
        .runs()
        .update_state(run_id, RunState::Cancelled, tainted, Some(Utc::now()))
        .await?;
    emit(
        ctx.events,
        AgentEvent::RunState {
            run_id,
            state: RunState::Cancelled,
            reason: Some("cancelled".into()),
        },
    );
    Ok(RunState::Cancelled)
}

async fn check_cancel_or_lease(
    ctx: &RunCtx<'_>,
    tainted: bool,
) -> Result<Option<RunState>, AgentError> {
    let RunCtx {
        scope,
        run,
        cfg,
        events,
        cancel,
        ..
    } = *ctx;
    let run_id = run.id;
    // Stopped through this process, or through another one, which can only say so in the store.
    let stopped = cancel.is_cancelled()
        || scope
            .runs()
            .get(run_id)
            .await?
            .is_some_and(|r| r.state == RunState::Cancelled);
    if stopped {
        return stop_cancelled(ctx, tainted).await.map(Some);
    }

    if let Some(sbx) = cfg.sandbox_id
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

    let ctx = RunCtx {
        scope,
        provider,
        tools,
        run: &run,
        cfg,
        price_table,
        events: &events,
        cancel: &cancel,
        gov,
        steer_after: Utc::now(),
    };
    let RunCtx { run, events, .. } = ctx;
    let mut st = LoopState::new(run, cfg);
    scope
        .runs()
        .update_state(run_id, RunState::Running, st.run_tainted, None)
        .await?;
    emit(
        events,
        AgentEvent::RunState {
            run_id,
            state: RunState::Running,
            reason: None,
        },
    );

    if let Flow::Finish(state) = replay::replay(&ctx, &mut st).await? {
        return Ok(state);
    }

    let mut tool_defs = tools.definitions();
    if let Some(cd) = gov.connector_dispatch.as_ref() {
        for def in cd.tool_definitions_for_bot(scope, run.bot_id).await? {
            if !tool_defs.iter().any(|existing| existing.name == def.name) {
                tool_defs.push(def);
            }
        }
    }
    let goal = crate::loops::goal::load_run_goal(scope, run_id).await?;
    while st.next_step_no <= st.step_cap {
        if let Some(stopped) = check_cancel_or_lease(&ctx, st.run_tainted).await? {
            return Ok(stopped);
        }

        // The last step is for the answer. Calls that would take it are not run: a model that asks
        // for several at once could otherwise use up the run without ever being told to answer.
        if st.next_step_no >= st.step_cap && !st.step_is_open {
            st.skip_pending();
        }

        // The calls the model asked for run one at a time; then it is asked for the next step.
        let flow = if let Some(tc) = st.pending_calls.first().cloned() {
            tool_step::run(&ctx, &mut st, tc).await?
        } else {
            match model_step::run(&ctx, &mut st, &tool_defs).await? {
                ModelStep::Stopped(state) => Flow::Finish(state),
                ModelStep::Calls => Flow::Continue,
                ModelStep::NoAnswer => {
                    let reason = "the model used its whole reply for thinking and gave no answer; \
                                  ask again, or for less at once";
                    return fail(&ctx, &st, reason.into()).await;
                }
                ModelStep::Answer(text) => {
                    finish::finish(&ctx, &mut st, goal.as_ref(), text).await?
                }
            }
        };
        if let Flow::Finish(state) = flow {
            return Ok(state);
        }
    }

    let reason = format!(
        "step limit reached ({} steps) without a final answer",
        st.step_cap
    );
    fail(&ctx, &st, reason).await
}

/// Ends the run without an answer, and says why.
async fn fail(ctx: &RunCtx<'_>, st: &LoopState, reason: String) -> Result<RunState, AgentError> {
    let run_id = ctx.run.id;
    // First the reason, so nobody finds a failed run without one.
    crate::tasks::record_failure(ctx.scope, run_id, &reason).await;
    ctx.scope
        .runs()
        .update_state(run_id, RunState::Failed, st.run_tainted, Some(Utc::now()))
        .await?;
    emit(
        ctx.events,
        AgentEvent::RunState {
            run_id,
            state: RunState::Failed,
            reason: Some(reason),
        },
    );
    Ok(RunState::Failed)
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

    fn fake_unverified() -> uggla_llm::FakeProvider {
        uggla_llm::FakeProvider::new(Some(uggla_core::ProviderZdrMetadata {
            region: uggla_core::Region::Unknown,
            zdr_status: uggla_core::ZdrStatus::ByoKeyUnverified,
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

    fn small() -> GovernanceContext {
        GovernanceContext {
            fallback_models: vec!["small".into()],
            ..GovernanceContext::enforced(None)
        }
    }

    #[tokio::test]
    async fn a_used_up_provider_hands_over_to_the_backup_without_waiting() {
        let (first, second) = (fake(), Arc::new(fake()));
        first
            .push_response(uggla_llm::FakeResponse::FailBeforeStream(
                LlmError::RateLimited {
                    retry_after_secs: Some(3_600),
                },
            ))
            .await;
        second.push_response(answer("from the backup")).await;
        let gov = GovernanceContext {
            backup: Some(Backup {
                to: crate::runtime::BackupProvider {
                    provider: second.clone(),
                    model: "other".into(),
                },
                ctx: ctx(),
            }),
            ..GovernanceContext::enforced(None)
        };
        let begun = tokio::time::Instant::now();
        let got = open_model_stream(
            &first,
            &ctx(),
            request("big"),
            &CancellationToken::new(),
            &None,
            Uuid::new_v4(),
            &gov,
        )
        .await
        .unwrap();
        assert!(got.stands_in && got.model == "other");
        assert_eq!(got.model, "other");
        assert_eq!(collected(got.stream).await, "from the backup");
        assert!(begun.elapsed().as_secs() < 1);
        assert_eq!(first.recorded_calls().await.len(), 1);
        assert_eq!(second.recorded_calls().await[0].model, "other");
    }

    #[tokio::test]
    async fn the_backup_is_not_used_when_its_data_may_not_leave_the_eu() {
        let (first, second) = (fake(), Arc::new(fake_unverified()));
        let refused = || {
            uggla_llm::FakeResponse::FailBeforeStream(LlmError::HttpStatus {
                status: 402,
                body: String::new(),
            })
        };
        first.push_response(refused()).await;
        let gov = GovernanceContext {
            backup: Some(Backup {
                to: crate::runtime::BackupProvider {
                    provider: second.clone(),
                    model: "other".into(),
                },
                ctx: ProviderCallContext {
                    org_residency: uggla_core::OrgResidency::Eu,
                    waiver: None,
                    now: Utc::now(),
                },
            }),
            ..GovernanceContext::enforced(None)
        };
        let err = open_model_stream(
            &first,
            &ctx(),
            request("big"),
            &CancellationToken::new(),
            &None,
            Uuid::new_v4(),
            &gov,
        )
        .await
        .err()
        .unwrap();
        assert!(matches!(err, LlmError::HttpStatus { status: 402, .. }));
        assert_eq!(second.recorded_calls().await.len(), 0);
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
            &small(),
        )
        .await
        .unwrap();
        assert_eq!(
            (
                stream.model.as_str(),
                collected(stream.stream).await.as_str()
            ),
            ("small", "from the fallback"),
            "the usage record names who answered"
        );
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
            &small(),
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
