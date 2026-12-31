//! Runs the agent loop for one run: its tools, lease, model and system prompt.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::Utc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uggla_core::{OrgId, SandboxId};
use uggla_llm::ProviderCallContext;
use uggla_store::{OrgScope, RunRecord, RunState};
use uuid::Uuid;

use super::{ApiState, AuthPrincipal, GovernanceHandles};
use crate::agent_loop::{
    GovernanceContext, RunConfig, ToolExecutor, execute_or_resume_run_governed,
};
use crate::automation::{receipts, run_context};
use crate::checkpoint::StepIntent;
use crate::context::AgentEvent;
use crate::error::AgentError;
use crate::sandbox::{SandboxTools, VaultFillContext};
use crate::tasks;

/// Steps one chat request may take; every model call and every tool call is a step. Eight
/// was too few for browsing: open, read, open, read used them all.
/// Model calls and tool calls both count. Reading a page or two in a browser takes about twenty.
const DEFAULT_MAX_STEPS: u32 = 100;
/// There is always a limit: a bot going in circles would otherwise spend money until it is noticed.
const MOST_MAX_STEPS: u32 = 1_000;

/// `UGGLA_MAX_STEPS`: how many steps one run may take before it has to answer.
fn max_steps() -> u32 {
    max_steps_from(std::env::var("UGGLA_MAX_STEPS").ok().as_deref())
}

fn max_steps_from(value: Option<&str>) -> u32 {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return DEFAULT_MAX_STEPS;
    };
    match value.parse::<u32>() {
        // Fewer leaves no room for a tool and an answer.
        Ok(n) => n.clamp(4, MOST_MAX_STEPS),
        Err(_) => {
            tracing::warn!(
                value,
                "UGGLA_MAX_STEPS is not a whole number; using the default"
            );
            DEFAULT_MAX_STEPS
        }
    }
}

struct WorkerSlotGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) async fn spawn_run_execution(
    state: ApiState,
    gov: Arc<GovernanceHandles>,
    principal: AuthPrincipal,
    session_id: Uuid,
    run_id: Uuid,
    model_owned: String,
) {
    // Evaluation runs (spec 018) are executed only by their experiment, with no tools. One the
    // recovery loop finds was interrupted: it fails instead of running with real tools.
    if let Ok(scope) = state.store.scope(principal.org_id).await
        && crate::loops::experiments::is_eval_session(scope.as_ref(), session_id)
            .await
            .unwrap_or(false)
    {
        let _ = scope
            .runs()
            .update_state(run_id, RunState::Failed, false, Some(Utc::now()))
            .await;
        return;
    }
    // With a harness chosen in Settings, a chat turn goes to it whole. Background tasks and
    // routines keep Uggla's own loop: they depend on Uggla's tools.
    if let Some(harness_id) = gov.harnesses.active_id().await
        && let Ok(scope) = state.store.scope(principal.org_id).await
        && !matches!(scope.background_tasks().get(run_id).await, Ok(Some(_)))
        && !matches!(scope.routines().get_fire_by_run(run_id).await, Ok(Some(_)))
    {
        crate::harness::chat::spawn_turn(state, gov, principal, session_id, run_id, harness_id)
            .await;
        return;
    }
    let cancel = CancellationToken::new();
    // From here on, so a computer that takes long to start does not cost the run its lease.
    // Taken before the tokens are stored, see `forget_tokens`.
    let mut hold = Some(RunHold::take(
        &state,
        &gov,
        principal.org_id,
        run_id,
        cancel.clone(),
    ));
    state
        .run_cancels
        .lock()
        .await
        .insert(run_id, cancel.clone());
    gov.run_models
        .lock()
        .await
        .insert(run_id, model_owned.clone());
    let abandon = CancellationToken::new();
    gov.run_abandons
        .lock()
        .await
        .insert(run_id, abandon.clone());

    gov.active_run_workers.fetch_add(1, Ordering::SeqCst);
    let slot_guard = WorkerSlotGuard {
        counter: Arc::clone(&gov.active_run_workers),
    };
    let verifying_key = gov.signer.verifying_key();
    let enforce_policy = gov.enforces_policy();
    let vault = Arc::clone(&gov.vault);
    let connector_dispatch = gov.connector_dispatch.clone();
    let local_browser = gov
        .sandboxes
        .as_ref()
        .map(|manager| Arc::clone(manager.local_browser()));

    let gov = Arc::clone(&gov);
    let model_for_wake = model_owned.clone();
    tokio::spawn(async move {
        let _guard = slot_guard;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let hub = Arc::clone(&state.ws_hub);
        let forwarder = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                let _ = hub.publish(session_id, ev).await;
            }
        });

        let outcome = match state.store.scope(principal.org_id).await {
            Ok(bg_scope) => {
                let session = bg_scope.sessions().get(session_id).await.ok().flatten();
                // A task its parent lent a computer to works on the parent's, not its own.
                let computer_owner =
                    match crate::shared_computer::shared_computer_owner(bg_scope.as_ref(), run_id)
                        .await
                    {
                        Ok(Some(owner)) => Some(owner),
                        _ => session.as_ref().map(|s| s.bot_id),
                    };
                let sandbox = gov.sandboxes.clone().zip(computer_owner);
                let mut tools: Arc<dyn ToolExecutor> = match &sandbox {
                    Some((manager, bot_id)) => {
                        // Restoring closes the browser too, so not when the run goes on with
                        // the page it left open.
                        let goes_on = bg_scope
                            .steps()
                            .list_steps(run_id)
                            .await
                            .is_ok_and(|steps| !steps.is_empty());
                        if !(goes_on && manager.is_awake(*bot_id).await) {
                            let _ = manager
                                .restore_profile_from_store(&*bg_scope, &gov.vault, *bot_id)
                                .await;
                        }
                        Arc::new(
                            SandboxTools::new(Arc::clone(manager), *bot_id).with_vault_context(
                                VaultFillContext {
                                    store: Arc::clone(&state.store),
                                    vault: Arc::clone(&gov.vault),
                                    org_id: principal.org_id,
                                    actor: principal.subject_id,
                                },
                            ),
                        )
                    }
                    None => Arc::clone(&state.tools),
                };
                if enforce_policy && let Some(session) = &session {
                    tools = Arc::new(run_context::MemoryTools {
                        inner: tools,
                        store: Arc::clone(&state.store),
                        gov: Arc::clone(&gov),
                        org_id: principal.org_id,
                        bot_id: session.bot_id,
                        subject_id: session.subject_id,
                        run_id,
                    });
                }
                // Only where every call is checked: each action on the person's files asks.
                if enforce_policy && let Some(session) = &session {
                    let lock = *gov.policy_lock.lock().await;
                    tools = crate::local_files::LocalFilesTools::wrap(
                        tools,
                        Arc::clone(&gov.local_files),
                        Arc::clone(&state.store),
                        principal.org_id,
                        session.bot_id,
                        lock,
                    )
                    .await;
                }
                if let Some(dispatch) = gov.connector_dispatch.as_ref()
                    && let Some(session) = &session
                {
                    tools = Arc::new(crate::background_calls::BackgroundTools {
                        inner: tools,
                        calls: Arc::clone(&dispatch.background),
                        bot_id: session.bot_id,
                    });
                }
                tools = Arc::new(crate::ask_user::AskUserTools { inner: tools });
                tools = Arc::new(crate::plan::PlanTools { inner: tools });
                tools = Arc::new(crate::session_memory::NotesTools {
                    inner: tools,
                    store: Arc::clone(&state.store),
                    org_id: principal.org_id,
                    session_id,
                    run_id,
                });
                // Only where `browser_type` can take a `secret_handle`, and for the bot whose
                // grants that fill checks (the computer's owner), so the list matches what works.
                if let Some((_, owner)) = &sandbox {
                    tools = Arc::new(crate::vault_handles::VaultHandlesTools {
                        inner: tools,
                        store: Arc::clone(&state.store),
                        org_id: principal.org_id,
                        bot_id: *owner,
                    });
                }
                if let Some(session) = &session {
                    tools = Arc::new(crate::pages::PageTools {
                        inner: tools,
                        state: state.clone(),
                        principal: principal.clone(),
                        bot_id: session.bot_id,
                        run_id,
                    });
                }
                if let Some(session) = &session {
                    tools = Arc::new(crate::automation::coworker::CoworkerTools {
                        inner: tools,
                        state: state.clone(),
                        principal: principal.clone(),
                        bot_id: session.bot_id,
                    });
                }
                let is_task = bg_scope
                    .background_tasks()
                    .get(run_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some();
                // No nesting, and nothing unattended starts more unattended work.
                let fire = bg_scope
                    .routines()
                    .get_fire_by_run(run_id)
                    .await
                    .ok()
                    .flatten();
                let from_routine = fire.is_some();
                let routine = match fire {
                    Some(f) => bg_scope.routines().get(f.routine_id).await.ok().flatten(),
                    None => None,
                };
                tools = crate::automation::flow::FlowTools::wrap(
                    tools,
                    Arc::clone(&state.store),
                    principal.org_id,
                    session_id,
                    run_id,
                    routine.as_ref(),
                );
                if enforce_policy
                    && !is_task
                    && !from_routine
                    && let Some(session) = &session
                {
                    tools = Arc::new(tasks::TaskTools {
                        inner: tools,
                        state: state.clone(),
                        gov: Arc::clone(&gov),
                        principal: principal.clone(),
                        session: session.clone(),
                        run_id,
                        model: model_owned.clone(),
                        from_person: false,
                    });
                }
                let mut base_prompt =
                    with_working_method(bot_system_prompt(bg_scope.as_ref(), session_id).await);
                if let Some(carried) =
                    crate::plan::carried_over(bg_scope.as_ref(), session_id, run_id).await
                {
                    base_prompt = format!("{base_prompt}\n\n{carried}");
                }
                // Only where `browser_type` can take a `secret_handle` (see `VaultHandlesTools`).
                let base_prompt =
                    crate::vault_handles::with_vault_note(base_prompt, sandbox.is_some());
                let base_prompt = Some(base_prompt);
                let context =
                    run_context::prepare(bg_scope.as_ref(), &gov, run_id, base_prompt).await;
                let (system_prompt, unattended, mut refused) = match context {
                    Ok(c) => (c.system_prompt, c.routine.is_some(), None),
                    Err(err) => (None, false, Some(err)),
                };
                let cfg = RunConfig {
                    worker_id: gov.worker_id.clone(),
                    provider_ctx: ProviderCallContext {
                        org_residency: principal.residency,
                        waiver: crate::model_settings::stored_waiver(
                            bg_scope.as_ref(),
                            state.provider.kind(),
                        )
                        .await,
                        now: Utc::now(),
                    },
                    model: model_owned,
                    system_prompt,
                    max_steps: max_steps(),
                    sandbox_id: sandbox.as_ref().map(|(_, id)| SandboxId::from_uuid(*id)),
                };
                let mut gov_ctx = GovernanceContext::enforced(Some(verifying_key))
                    .with_vault_tokenization(vault, false);
                #[cfg(any(test, feature = "test-util"))]
                if !enforce_policy {
                    gov_ctx = GovernanceContext::legacy_unrestricted();
                }
                if let Some(cd) = connector_dispatch {
                    gov_ctx = gov_ctx.with_connector_dispatch(cd);
                }
                gov_ctx.local_browser = local_browser;
                gov_ctx.sandboxes = gov.sandboxes.clone();
                gov_ctx.local_files = Some(Arc::clone(&gov.local_files));
                // The bot's cheaper model for steps that only read tool output, if it has one.
                if let Ok(Some(session)) = bg_scope.sessions().get(session_id).await
                    && let Ok(Some(bot)) = bg_scope.bots().get(session.bot_id).await
                {
                    gov_ctx.tool_followup_model =
                        crate::model_routing::bot_followup_model(&bot.config);
                    gov_ctx.screenshots_to_model =
                        crate::model_routing::bot_screenshots_to_model(&bot.config);
                    gov_ctx.context_window_tokens =
                        crate::context_window::bot_context_window(&bot.config);
                }
                // Approved fallback models on this provider, for a model that keeps failing.
                if let Some(chain) = gov.fallback_chains.lock().await.get(&principal.org_id) {
                    gov_ctx.fallback_models = chain.models_after(
                        state.provider.kind(),
                        &cfg.model,
                        &state.price_table,
                        &uggla_llm::TokenUsage {
                            input_tokens: 2_000,
                            output_tokens: 500,
                            cached_tokens: None,
                        },
                    );
                }
                let backup = match &gov.model_settings {
                    Some(settings) => settings.backup().await,
                    None => None,
                };
                if let Some(to) = backup.or_else(|| gov.env_backup.clone()) {
                    let kind = to.provider.kind();
                    gov_ctx.backup = Some(crate::agent_loop::Backup {
                        to,
                        ctx: ProviderCallContext {
                            org_residency: principal.residency,
                            waiver: crate::model_settings::stored_waiver(bg_scope.as_ref(), kind)
                                .await,
                            now: Utc::now(),
                        },
                    });
                }
                if unattended {
                    gov_ctx.approval_ttl_secs = run_context::ROUTINE_APPROVAL_TTL_SECS;
                }
                let execution = execute_or_resume_run_governed(
                    &*bg_scope,
                    state.provider.as_ref(),
                    tools.as_ref(),
                    run_id,
                    &cfg,
                    &state.price_table,
                    Some(tx.clone()),
                    cancel,
                    &gov_ctx,
                );
                // Losing the lease drops the execution without touching the run, because
                // another executor now owns it.
                match refused.take() {
                    // A skill that fails its digest check stops the run before the model
                    // sees anything.
                    Some(err) => Err(err),
                    None => tokio::select! {
                        biased;
                        () = lost(&mut hold) => Ok(RunState::Running),
                        () = abandon.cancelled() => Ok(RunState::Running),
                        done = execution => {
                            drop(hold.take());
                            // Sealing closes the browser. A run that only waits, for an approval
                            // say, still needs its page: what it was allowed to do is on it.
                            if !matches!(&done, Ok(state) if !receipts::is_finished(*state))
                                && let Some((ref manager, bot_id)) = sandbox
                                && manager
                                    .driver()
                                    .browser_is_up(SandboxId::from_uuid(bot_id))
                                    .await
                            {
                                let _ = manager
                                    .seal_and_store_profile(&*bg_scope, &gov.vault, bot_id)
                                    .await;
                            }
                            done
                        }
                    },
                }
            }
            Err(e) => Err(AgentError::Store(e)),
        };
        drop(hold);

        if let Err(err) = outcome {
            tracing::warn!(%run_id, %err, "run failed");
            if let Ok(scope) = state.store.scope(principal.org_id).await {
                crate::run_failure::record_failure(scope.as_ref(), run_id, &err.to_string()).await;
            }
            mark_run_failed(&state, principal.org_id, run_id).await;
            let _ = tx.send(AgentEvent::Error {
                run_id,
                message: err.to_string(),
            });
        }
        drop(tx);
        let _ = forwarder.await;
        forget_tokens(&state, &gov, run_id).await;
        if let Ok(scope) = state.store.scope(principal.org_id).await {
            // From here on the run's first checkpoint says which model it used.
            if let Ok(Some(run)) = scope.runs().get(run_id).await
                && receipts::is_finished(run.state)
            {
                gov.run_models.lock().await.remove(&run_id);
            }
            receipts::settle_quietly(scope.as_ref(), &gov.automation, run_id).await;
            tasks::report_quietly(scope.as_ref(), run_id).await;
        }
        tasks::start_queued(&state, &gov, &principal, run_id).await;
        // Spec 018: send the finished run's trace to the configured OTLP endpoint, if any.
        if let Ok(scope) = state.store.scope(principal.org_id).await {
            crate::loops::trace::export_if_configured(scope.as_ref(), run_id).await;
        }
        // Spec 017: fold older messages into the conversation's summary, off the reply path.
        if let Ok(scope) = state.store.scope(principal.org_id).await
            && let Ok(Some(run)) = scope.runs().get(run_id).await
            && run.state == RunState::Completed
        {
            let (state, gov, principal, model) = (
                state.clone(),
                Arc::clone(&gov),
                principal.clone(),
                model_for_wake.clone(),
            );
            tokio::spawn(async move {
                crate::session_memory_api::summarise_quietly(
                    &state, &gov, &principal, session_id, run_id, &model,
                )
                .await;
                crate::automation::review::review_quietly(
                    &state, &gov, &principal, session_id, run_id, &model,
                )
                .await;
            });
        }
        if let Err(err) =
            tasks::wake_after_reply(&state, &gov, &principal, &model_for_wake, run_id).await
        {
            tracing::warn!(%run_id, %err, "could not give the asking bot a turn");
        }
        if let Err(err) = crate::steer::follow_up_if_missed(
            &state,
            &gov,
            &principal,
            &model_for_wake,
            session_id,
            run_id,
            None,
        )
        .await
        {
            tracing::warn!(%run_id, %err, "could not answer a message sent at the end of a run");
        }
    });
}

pub(crate) const RUN_LEASE_SECS: i64 = 30;

/// [`spawn_run_execution`] behind a boxed future, so a running task can start another
/// without the compiler having to expand the type into itself.
pub(crate) fn spawn_run_boxed(
    state: ApiState,
    gov: Arc<GovernanceHandles>,
    principal: AuthPrincipal,
    session_id: Uuid,
    run_id: Uuid,
    model: String,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(spawn_run_execution(
        state, gov, principal, session_id, run_id, model,
    ))
}

/// How often a lease is renewed. Tests do not wait for it.
const RENEW_EVERY: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(50)
} else {
    std::time::Duration::from_secs(10)
};

/// Kept while this process executes a run: it renews the run's lease and tells
/// [`super::boot::recover_runs`] to leave the run alone. Dropping it ends both, also when the
/// execution panics.
pub(crate) struct RunHold {
    executing: super::ExecutingRuns,
    run_id: Uuid,
    keeper: tokio::task::JoinHandle<()>,
}

impl RunHold {
    pub(crate) fn take(
        state: &ApiState,
        gov: &GovernanceHandles,
        org_id: OrgId,
        run_id: Uuid,
        cancel: CancellationToken,
    ) -> Self {
        let executing = Arc::clone(&gov.executing_runs);
        *lock(&executing).entry(run_id).or_insert(0) += 1;
        let (store, worker) = (Arc::clone(&state.store), gov.worker_id.clone());
        let keeper = tokio::spawn(async move {
            loop {
                match store.scope(org_id).await {
                    Ok(scope) => {
                        return keep_lease(scope.as_ref(), run_id, &worker, &cancel).await;
                    }
                    Err(err) => tracing::warn!(%run_id, %err, "could not renew the run lease"),
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
        Self {
            executing,
            run_id,
            keeper,
        }
    }
}

impl Drop for RunHold {
    fn drop(&mut self) {
        self.keeper.abort();
        let mut executing = lock(&self.executing);
        if let Some(n) = executing.get_mut(&self.run_id) {
            *n -= 1;
            if *n == 0 {
                executing.remove(&self.run_id);
            }
        }
    }
}

/// Forgets how to stop a run whose execution is over. A run that waited for an approval may be
/// going again by now, and what is stored is then the new execution's: without it a stop would
/// reach nobody. That execution counts itself before it stores its tokens.
pub(crate) async fn forget_tokens(state: &ApiState, gov: &GovernanceHandles, run_id: Uuid) {
    let mut cancels = state.run_cancels.lock().await;
    let mut abandons = gov.run_abandons.lock().await;
    if !lock(&gov.executing_runs).contains_key(&run_id) {
        cancels.remove(&run_id);
        abandons.remove(&run_id);
    }
}

fn lock(
    executing: &super::ExecutingRuns,
) -> std::sync::MutexGuard<'_, std::collections::HashMap<Uuid, usize>> {
    executing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) fn executes_here(gov: &GovernanceHandles, run_id: Uuid) -> bool {
    lock(&gov.executing_runs).contains_key(&run_id)
}

/// Returns when another executor took the run over.
async fn lost(hold: &mut Option<RunHold>) {
    match hold {
        Some(hold) => {
            let _ = (&mut hold.keeper).await;
        }
        None => std::future::pending().await,
    }
}

/// Renews the lease until it is lost. A finished run no longer accepts a claim, so this
/// only returns while the execution it races is still going if someone else took over. A run
/// cancelled in the store, perhaps by another process, is cancelled here too.
pub(crate) async fn keep_lease(
    scope: &dyn OrgScope,
    run_id: Uuid,
    worker_id: &str,
    cancel: &CancellationToken,
) {
    loop {
        tokio::time::sleep(RENEW_EVERY).await;
        match scope
            .runs()
            .claim(run_id, worker_id, Utc::now(), RUN_LEASE_SECS)
            .await
        {
            Ok(true) => {}
            Ok(false) => match scope.runs().get(run_id).await {
                Ok(Some(run)) if run.state == RunState::Cancelled => cancel.cancel(),
                Ok(Some(run)) if run.finished_at.is_none() => return,
                _ => {}
            },
            Err(err) => tracing::warn!(%run_id, %err, "could not renew the run lease"),
        }
    }
}

/// The model a run was using: the one this process started it with, else the one in its
/// first checkpoint, else the bot's configured model.
pub(crate) async fn run_model(
    gov: &GovernanceHandles,
    scope: &dyn OrgScope,
    run: &RunRecord,
) -> Option<String> {
    if let Some(model) = gov.run_models.lock().await.get(&run.id) {
        return Some(model.clone());
    }
    let checkpointed = scope
        .steps()
        .list_steps(run.id)
        .await
        .ok()
        .and_then(|steps| {
            let plain = scope.unseal_interim(&steps.first()?.intent_enc).ok()?;
            serde_json::from_slice::<StepIntent>(&plain)
                .ok()
                .map(|intent| intent.model)
        });
    if checkpointed.is_some() {
        return checkpointed;
    }
    let bot = scope.bots().get(run.bot_id).await.ok()??;
    bot.config
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// How every bot is told to work: plan, batch, then verify. This is guidance to the model, not
/// enforcement; the loop's budgets, repeat nudge and step cap are what actually bound a run.
pub(crate) const WORKING_METHOD: &str = "\
Working method:
1. For anything needing more than two or three tool calls, first write a short plan with update_plan (one line per step), then keep it current: one step in_progress, finished steps done.
2. Batch independent lookups: pass several queries to web_search in `queries`, and several files to read_file in `paths`, instead of one call per item.
3. To change part of an existing file use edit_file rather than rewriting it, and look around with list_dir, find_files and search_files. A page may be longer than one snapshot. When a snapshot looks cut off, call browser_read and follow its `offset` until you have what you need. To test a web page the way a person would, after each action check what happened: browser_wait for the text, element or load you expect (not a fixed pause), browser_logs for console errors and failed requests, and browser_screenshot to see how it looks. browser_hover, browser_key, browser_scroll, browser_tabs and browser_upload do what a person's mouse and keyboard would.
4. For programs with a window rather than a web page, use the desktop_* tools (desktop_run, desktop_windows, desktop_screenshot, desktop_click, desktop_type, desktop_key, desktop_focus). You cannot see the screen, so use desktop_windows to find where things are and check results from files or the shell.
5. If you have list_bots and delegate_to_bot, split work that suits other bots: call list_bots, hand each independent piece to the bot whose role fits (delegate_to_bot, with complete instructions), and tell the user who has what. Their results are posted back here; summarise them when they arrive. For follow-ups and questions use message_bot: that bot remembers the conversation, its reply arrives here, and you get a turn to answer it. Use create_bot only when no existing bot fits. To make several bots, call create_bots once with the whole list (up to 100) so the person approves once, never create_bot repeatedly. To remove a bot the person asks you to remove, call delete_bot (they are asked to approve it); you cannot delete yourself.
6. For a report people will come back to, write it with publish_page (Markdown, one slug per report) and update the same page next time instead of pasting it into chat.
7. Before you answer, check the result against what was asked. If a step failed or returned nothing, say so plainly rather than guessing, and change approach rather than repeating the same call.";

#[must_use]
pub(crate) fn with_working_method(base: Option<String>) -> String {
    match base {
        Some(b) if !b.trim().is_empty() => format!("{b}\n\n{WORKING_METHOD}"),
        _ => WORKING_METHOD.to_string(),
    }
}

pub(crate) async fn bot_system_prompt(scope: &dyn OrgScope, session_id: Uuid) -> Option<String> {
    let session = scope.sessions().get(session_id).await.ok()??;
    let bot = scope.bots().get(session.bot_id).await.ok()??;
    let own = bot
        .config
        .get("system_prompt")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let own = match (own, role_note(&bot.config)) {
        (Some(p), Some(r)) if !p.trim().is_empty() => Some(format!("{p}\n\n{r}")),
        (_, Some(r)) => Some(r),
        (p, None) => p,
    };
    match crate::groups::group_note(scope, session_id).await {
        Some(note) => Some(match own {
            Some(p) if !p.trim().is_empty() => format!("{p}\n\n{note}"),
            _ => note,
        }),
        None => own,
    }
}

/// The bot's role from its settings (config.role: job, owns, escalate_to) as a prompt note.
pub(crate) fn role_note(config: &serde_json::Value) -> Option<String> {
    let role = config.get("role")?;
    let text = |k: &str| {
        role.get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|t| !t.is_empty())
    };
    let job = text("job");
    let owns = text("owns");
    let escalate = text("escalate_to");
    if job.is_none() && owns.is_none() && escalate.is_none() {
        return None;
    }
    let mut note = String::from("Your role on this team:");
    if let Some(j) = job {
        note.push_str(&format!("\n- Job: {j}"));
    }
    if let Some(o) = owns {
        note.push_str(&format!(
            "\n- You own: {o}. Take this work on yourself without being asked twice."
        ));
    }
    if let Some(e) = escalate {
        note.push_str(&format!("\n- Escalate to {e} when something is outside your job, needs a decision you cannot make, or is blocked."));
    }
    Some(note)
}

pub(super) async fn mark_run_failed(state: &ApiState, org_id: OrgId, run_id: Uuid) {
    let Ok(scope) = state.store.scope(org_id).await else {
        return;
    };
    if let Ok(Some(run)) = scope.runs().get(run_id).await
        && run.finished_at.is_none()
    {
        let _ = scope
            .runs()
            .update_state(run_id, RunState::Failed, run.tainted, Some(Utc::now()))
            .await;
    }
}

#[cfg(test)]
mod working_method_tests {
    use super::*;

    #[test]
    fn the_step_limit_can_be_set_but_not_removed() {
        assert_eq!(max_steps_from(None), DEFAULT_MAX_STEPS);
        assert_eq!(max_steps_from(Some(" 250 ")), 250);
        assert_eq!(max_steps_from(Some("0")), 4);
        assert_eq!(max_steps_from(Some("999999")), MOST_MAX_STEPS);
        assert_eq!(max_steps_from(Some("unlimited")), DEFAULT_MAX_STEPS);
    }

    #[test]
    fn the_bots_own_prompt_comes_first_and_is_kept() {
        let p = with_working_method(Some("You are Ada.".into()));
        assert!(p.starts_with("You are Ada."));
        assert!(p.contains("Working method:"));
    }

    #[test]
    fn a_bot_without_a_prompt_still_gets_the_method() {
        assert_eq!(with_working_method(None), WORKING_METHOD);
        assert_eq!(with_working_method(Some("  ".into())), WORKING_METHOD);
    }

    #[test]
    fn the_method_names_the_tools_that_exist() {
        for name in [
            "web_search",
            "read_file",
            "browser_read",
            "browser_wait",
            "browser_logs",
            "browser_screenshot",
        ] {
            assert!(WORKING_METHOD.contains(name));
        }
    }
}
