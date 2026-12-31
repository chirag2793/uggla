//! Asks the model for the next step.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures_util::StreamExt;
use uggla_approvals::decision::compute_request_hash;
use uggla_core::{ActorId, SubjectId};
use uggla_llm::budget::{BudgetService, OnCapAction, ReserveOutcome};
use uggla_llm::residency::decide_and_audit_provider_from_store;
use uggla_llm::{
    ChatMessage, CompletionRequest, Delta, FinishReason, LlmError, ProviderKind, Role, TokenUsage,
    ToolCall, ToolDefinition, usage_from_response,
};
use uggla_store::{OrgScope, RunState, RunStepRecord, UsageRecord};
use uggla_tools::tokenize::Tokenizer;
use uuid::Uuid;

use super::authorize::{Answer, Question};
use super::replay::{append_replay_result, empty_replies, said_nothing};
use super::state::{LoopState, RunCtx};
use super::{emit, open_model_stream, stop_cancelled};
use crate::checkpoint::{StepIntent, StepKind, StepResult};
use crate::context::AgentEvent;
use uggla_agent_types::error::AgentError;

/// How a model step ended.
pub(super) enum ModelStep {
    /// The run stops here, already stored in this state.
    Stopped(RunState),
    /// The model asked for tools; they are now the pending calls.
    Calls,
    /// The model answered, with this text.
    Answer(String),
    /// It used up its replies without saying anything, asked again or not.
    NoAnswer,
}

/// How many empty replies in a row a run puts up with.
const MAX_EMPTY_REPLIES: usize = 3;

/// Runs one model step: intent stored before the call, result after.
pub(super) async fn run(
    ctx: &RunCtx<'_>,
    st: &mut LoopState,
    tool_defs: &[ToolDefinition],
) -> Result<ModelStep, AgentError> {
    let RunCtx {
        scope,
        run,
        cfg,
        gov,
        ..
    } = *ctx;
    let run_id = run.id;
    // A step that only digests tool output can use the bot's cheaper model, if it has one.
    let step_model = crate::model_routing::step_model(
        &cfg.model,
        gov.tool_followup_model.as_deref(),
        st.replay_msgs.last().is_some_and(|m| m.role == Role::Tool),
    )
    .to_string();
    let mut req = assemble_request(ctx, st, tool_defs, st.next_step_no, &step_model).await?;
    let mut compacting = super::compaction::plan(ctx, st, &req);
    // A reopened step already has its number, so nothing can be stored before it.
    if let Some(plan) = compacting.take_if(|p| p.urgent && !st.step_is_open) {
        let summary = super::compaction::summarise(ctx, &plan).await;
        super::compaction::store(ctx, st, &plan, summary).await?;
        req = assemble_request(ctx, st, tool_defs, st.next_step_no, &step_model).await?;
    }
    let (step_no, open) = st.take_step();
    let idem_key = format!("{run_id}:{step_no}");
    if !open {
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
    }

    // The order matters: whatever is added or shortened is tokenized, and only a request that
    // may be sent holds money.
    fit_request(ctx, &mut req, step_no);
    tokenize_request(ctx, &mut req).await?;
    use_wire_tool_names(&mut req);
    check_residency(ctx).await?;
    let held = match reserve_budgets(ctx, st.run_tainted, step_no, &mut req).await? {
        Budget::Held(held) => held,
        Budget::Suspended => return Ok(ModelStep::Stopped(RunState::SuspendedApproval)),
    };
    // Older steps are summarised while the model works, so the run does not wait for it.
    let (reply, summary) = tokio::join!(read_reply(ctx, req), async {
        match &compacting {
            Some(plan) => super::compaction::summarise(ctx, plan).await,
            None => None,
        }
    });
    let reply = match reply {
        Ok(reply) => reply,
        Err(err) => {
            release(scope, &held).await;
            return match err {
                LlmError::Cancelled => {
                    let state = stop_cancelled(ctx, st.run_tainted).await?;
                    Ok(ModelStep::Stopped(state))
                }
                // The caller tells the person why; it does that for every error.
                err => {
                    let now = Some(Utc::now());
                    scope
                        .runs()
                        .update_state(run_id, RunState::Failed, st.run_tainted, now)
                        .await?;
                    Err(AgentError::Llm(err))
                }
            };
        }
    };
    record_usage(ctx, reply.provider, &reply.model, reply.usage, &held).await?;
    if st.stood_in && !reply.stands_in {
        // The usual model is back, so the screen stops naming the other one.
        emit(
            ctx.events,
            AgentEvent::RunState {
                run_id,
                state: RunState::Running,
                reason: None,
            },
        );
    }
    st.stood_in = reply.stands_in;

    let mut calls: Vec<ToolCall> = reply
        .tool_calls
        .into_values()
        .map(|(id, name, arguments_json)| ToolCall {
            id,
            name: internal_tool_name(name),
            arguments_json,
        })
        .collect();

    // No tools were offered on the last step, but some models ask for one all the same. What it
    // said with that is the best answer there is.
    let ran_out = step_no >= st.step_cap && !reply.text.trim().is_empty();
    if ran_out {
        calls.clear();
    }

    let step_res = StepResult {
        assistant_text: reply.text.clone(),
        tool_calls: calls.clone(),
        tool_output: None,
        tainted: st.run_tainted,
        answered_by: reply.stands_in.then(|| reply.model.clone()),
    };
    let res_enc = scope.seal_interim(&serde_json::to_vec(&step_res).unwrap())?;
    scope
        .steps()
        .record_result(run_id, step_no, res_enc, Utc::now())
        .await?;
    append_replay_result(&mut st.replay_msgs, &step_res);
    if let Some(plan) = &compacting {
        super::compaction::store(ctx, st, plan, summary).await?;
    }

    if said_nothing(&reply.text, &calls) {
        // Asked again with a reminder, which the next request carries.
        if empty_replies(&st.replay_msgs) < MAX_EMPTY_REPLIES && step_no < st.step_cap {
            return Ok(ModelStep::Calls);
        }
        // Cut off is a failure. A model that ends on nothing of its own accord has just nothing
        // to add, for instance after its tools did the work.
        if reply.finish_reason == FinishReason::Length {
            return Ok(ModelStep::NoAnswer);
        }
    }
    if calls.is_empty() && (ran_out || reply.finish_reason != FinishReason::ToolUse) {
        return Ok(ModelStep::Answer(reply.text));
    }
    st.pending_calls = calls;
    Ok(ModelStep::Calls)
}

/// The next request: the conversation and this run's steps, before any check of its size.
async fn assemble_request(
    ctx: &RunCtx<'_>,
    st: &mut LoopState,
    tool_defs: &[ToolDefinition],
    step_no: u32,
    step_model: &str,
) -> Result<CompletionRequest, AgentError> {
    let RunCtx {
        scope,
        provider,
        run,
        cfg,
        gov,
        steer_after,
        ..
    } = *ctx;
    st.history
        .read_new(scope, run.session_id, Some(steer_after))
        .await?;
    let mut req = st.history.request(
        step_model.to_string(),
        cfg.system_prompt.clone(),
        tool_defs.to_vec(),
        &st.replay_msgs,
    );

    let window = gov
        .context_window_tokens
        .unwrap_or_else(|| crate::context_window::model_window(step_model));
    req.max_tokens = Some(crate::context_window::reply_limit(step_model, window));

    // The last steps of a run offer no tools, so a run that is still working when it runs
    // low on steps ends with an answer about what it found instead of a bare failure.
    if step_no + 1 >= st.step_cap {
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
        gov.screenshots_to_model && !st.private_values_shown,
    );
    Ok(req)
}

/// Shortens the request if it would not fit the model's window.
fn fit_request(ctx: &RunCtx<'_>, req: &mut CompletionRequest, step_no: u32) {
    let run_id = ctx.run.id;
    // Every step re-sends the history, so check it still fits the model's window.
    let window = ctx
        .gov
        .context_window_tokens
        .unwrap_or_else(|| crate::context_window::model_window(&req.model));
    match crate::context_window::fit_to_window(req, window) {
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
}

/// Swaps private values for tokens, unless the model runs on this machine.
async fn tokenize_request(ctx: &RunCtx<'_>, req: &mut CompletionRequest) -> Result<(), AgentError> {
    let RunCtx {
        scope, run, gov, ..
    } = *ctx;
    let run_id = run.id;
    if let Some(vault) = gov.vault.as_deref()
        && !gov.local_llm_egress
    {
        let now = Utc::now();
        let sess = scope.sessions().get(run.session_id).await?;
        let subj = sess
            .map(|s| s.subject_id)
            .unwrap_or_else(|| SubjectId::from_uuid(run.bot_id));
        let denied = |e: uggla_tools::ToolsError| AgentError::PolicyDenied(e.to_string());
        // One read of the map and at most one write, however long the conversation is.
        let mut tokens = Tokenizer::open(scope, vault, run_id)
            .await
            .map_err(denied)?;
        for msg in &mut req.messages {
            msg.content = tokens.tokenize(&msg.content);
            for tc in &mut msg.tool_calls {
                tc.arguments_json = tokens.tokenize(&tc.arguments_json);
            }
        }
        if let Some(sys) = req.system.as_mut() {
            *sys = tokens.tokenize(sys);
        }
        tokens
            .save(scope, vault, subj, now + ChronoDuration::hours(24), now)
            .await
            .map_err(denied)?;
    }
    Ok(())
}

fn use_wire_tool_names(req: &mut CompletionRequest) {
    // Model APIs reject `:` in tool names. Only the request uses the wire form; policy,
    // approvals, audit and history keep `connector:tool`.
    for def in &mut req.tools {
        def.name = wire_tool_name(&def.name);
    }
    for tc in req.messages.iter_mut().flat_map(|m| &mut m.tool_calls) {
        tc.name = wire_tool_name(&tc.name);
    }
}

fn wire_tool_name(name: &str) -> String {
    name.replacen(':', "__", 1)
}

fn internal_tool_name(name: String) -> String {
    name.replacen("__", ":", 1)
}

/// Stops the run here if the organisation's data may not go to this provider.
async fn check_residency(ctx: &RunCtx<'_>) -> Result<(), AgentError> {
    let RunCtx {
        scope,
        provider,
        run,
        cfg,
        gov,
        ..
    } = *ctx;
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
    Ok(())
}

enum Budget {
    /// The reservations made, to settle or release once the call is over.
    Held(Vec<Uuid>),
    /// Waiting for a person to allow going over a cap. Nothing stays reserved.
    Suspended,
}

/// Reserves an estimate on every budget this run counts against. An error leaves nothing held.
async fn reserve_budgets(
    ctx: &RunCtx<'_>,
    run_tainted: bool,
    step_no: u32,
    req: &mut CompletionRequest,
) -> Result<Budget, AgentError> {
    let mut held = Vec::new();
    match reserve_each(ctx, run_tainted, step_no, req, &mut held).await {
        Ok(true) => Ok(Budget::Held(held)),
        Ok(false) => {
            release(ctx.scope, &held).await;
            Ok(Budget::Suspended)
        }
        Err(err) => {
            release(ctx.scope, &held).await;
            Err(err)
        }
    }
}

/// Adds each reservation to `held`. False means the run now waits for a person.
async fn reserve_each(
    ctx: &RunCtx<'_>,
    run_tainted: bool,
    step_no: u32,
    req: &mut CompletionRequest,
    held: &mut Vec<Uuid>,
) -> Result<bool, AgentError> {
    let RunCtx {
        scope, run, gov, ..
    } = *ctx;
    let run_id = run.id;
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
                ReserveOutcome::Reserved(rec) => held.push(rec.id),
                ReserveOutcome::CapReached { action, .. } => match action {
                    OnCapAction::Stop => {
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
                        if !over_budget_approved(ctx, run_tainted, step_no, b.id, now_b).await? {
                            return Ok(false);
                        }
                        held.push(reserve_over_cap(scope, b.id, run_id, est, now_b).await?);
                    }
                    OnCapAction::Degrade => {
                        req.max_tokens = Some(req.max_tokens.unwrap_or(512).min(128));
                        held.push(reserve_over_cap(scope, b.id, run_id, est, now_b).await?);
                    }
                },
            }
        }
    }
    Ok(true)
}

/// Going over a cap is allowed here, but what it costs still has to count.
async fn reserve_over_cap(
    scope: &dyn OrgScope,
    budget_id: Uuid,
    run_id: Uuid,
    estimate: i64,
    now: DateTime<Utc>,
) -> Result<Uuid, AgentError> {
    BudgetService::reserve_over_cap(scope, budget_id, run_id, estimate, now)
        .await
        .map(|rec| rec.id)
        .map_err(AgentError::Llm)
}

/// Whether a person has approved going over this budget at this step. If not, asks them once
/// and stores the run as suspended. A refusal is an error, as it is for a tool.
async fn over_budget_approved(
    ctx: &RunCtx<'_>,
    run_tainted: bool,
    step_no: u32,
    budget_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, AgentError> {
    let question = Question {
        step_no,
        request_hash: compute_request_hash(
            ctx.run.id,
            step_no as i32,
            "budget.cap",
            budget_id.as_bytes(),
            None,
            run_tainted,
        ),
        run_tainted,
        waiting_reason: "budget_cap_approval_required",
        now,
    };
    let answer = match question.answer(ctx).await? {
        Some(answer) => answer,
        None => {
            let summary = format!("Budget cap reached for {budget_id}");
            question
                .ask(ctx, None, summary, "budget_override".into(), None)
                .await?
        }
    };
    Ok(matches!(answer, Answer::Approved(_)))
}

async fn release(scope: &dyn OrgScope, held: &[Uuid]) {
    for rid in held {
        let _ = BudgetService::release(scope, *rid).await;
    }
}

/// What the model sent back.
struct Reply {
    text: String,
    /// Per call: id, name and arguments, in the order the model numbered them.
    tool_calls: BTreeMap<usize, (String, String, String)>,
    usage: TokenUsage,
    finish_reason: FinishReason,
    /// Who answered, which is not always who was asked first.
    provider: ProviderKind,
    model: String,
    /// The model that was asked could not answer; this one did.
    stands_in: bool,
}

/// Opens the stream and reads it to the end.
async fn read_reply(ctx: &RunCtx<'_>, req: CompletionRequest) -> Result<Reply, LlmError> {
    let RunCtx {
        provider,
        run,
        cfg,
        events,
        cancel,
        gov,
        ..
    } = *ctx;
    let run_id = run.id;
    let super::Answering {
        stream: mut delta_stream,
        provider: answered_by,
        model: answered_with,
        stands_in,
    } = open_model_stream(
        provider,
        &cfg.provider_ctx,
        req,
        cancel,
        events,
        run_id,
        gov,
    )
    .await?;
    if stands_in {
        emit(
            events,
            AgentEvent::RunState {
                run_id,
                state: RunState::Running,
                reason: Some(format!("answered_by: {answered_with}")),
            },
        );
    }

    let mut assistant_text = String::new();
    let mut tool_builders: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
    let mut usage_tokens = TokenUsage::default();
    let mut finish_reason = FinishReason::Stop;
    // A key the model repeats (from a file it read, say) is neither shown nor stored, even when
    // it arrives in two pieces. Tool arguments are left as they are: masking them would change
    // what the tool does, and they are redacted where they are shown.
    let mut mask = crate::output_mask::new();

    loop {
        // Checked here too, so a stop does not depend on the provider noticing it. Dropping the
        // stream closes the connection, which ends the generation.
        let item = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(LlmError::Cancelled),
            item = delta_stream.next() => item,
        };
        let Some(item) = item else {
            break;
        };
        match item? {
            Delta::Text(chunk) => {
                let chunk = mask.push(&chunk);
                if chunk.is_empty() {
                    continue;
                }
                assistant_text.push_str(&chunk);
                emit(
                    events,
                    AgentEvent::Delta {
                        run_id,
                        text: chunk,
                    },
                );
            }
            Delta::ToolCallStart { index, id, name } => {
                tool_builders
                    .entry(index)
                    .or_insert_with(|| (id, name, String::new()));
            }
            Delta::ToolCallArgsDelta {
                index,
                json_fragment,
            } => {
                tool_builders
                    .entry(index)
                    .or_default()
                    .2
                    .push_str(&json_fragment);
            }
            Delta::Usage(u) => {
                usage_tokens = u;
            }
            Delta::Done(reason) => {
                finish_reason = reason;
            }
        }
    }

    let rest = mask.finish();
    if !rest.is_empty() {
        assistant_text.push_str(&rest);
        emit(events, AgentEvent::Delta { run_id, text: rest });
    }

    Ok(Reply {
        text: assistant_text,
        tool_calls: tool_builders,
        usage: usage_tokens,
        finish_reason,
        provider: answered_by,
        model: answered_with,
        stands_in,
    })
}

async fn record_usage(
    ctx: &RunCtx<'_>,
    provider: ProviderKind,
    step_model: &str,
    tokens: TokenUsage,
    held: &[Uuid],
) -> Result<(), AgentError> {
    let RunCtx {
        scope,
        run,
        price_table,
        events,
        ..
    } = *ctx;
    let run_id = run.id;
    // Persist labelled usage figures cleanly (`computed` + `estimated`)
    let summary = usage_from_response(provider, step_model, None, tokens, price_table);
    // A model with no price would otherwise count as free and run past every budget, so
    // budgets charge it at the provider's highest listed price. The usage record itself
    // keeps no cost figure, since none is known.
    let actual_cost = summary.cost_micro_eur.or_else(|| {
        let worst = price_table.worst_case_cost_micro_eur(provider, &tokens);
        if !held.is_empty() {
            tracing::warn!(
                %run_id, model = %step_model, charged = ?worst,
                "no price for this model; charging budgets the provider's highest price"
            );
        }
        worst
    });
    let actual_cost = actual_cost.unwrap_or(0);
    for rid in held {
        let _ = BudgetService::settle(scope, *rid, actual_cost).await;
    }
    scope
        .usage()
        .record(UsageRecord {
            id: Uuid::new_v4(),
            org_id: scope.org_id(),
            run_id: Some(run_id),
            provider: serde_json::to_string(&provider)
                .unwrap_or_default()
                .trim_matches('"')
                .to_string(),
            model: step_model.to_string(),
            input_tokens: Some(tokens.input_tokens as i64),
            output_tokens: Some(tokens.output_tokens as i64),
            cached_tokens: tokens.cached_tokens.and_then(|n| i64::try_from(n).ok()),
            figure_kind: if summary.cost_micro_eur.is_some() {
                "estimated".into()
            } else {
                "computed".into()
            },
            cost_micro_eur: summary.cost_micro_eur,
            reported_cost_micro: None,
            reported_currency: None,
            price_table_version: summary.price_table_version.clone(),
            created_at: Utc::now(),
        })
        .await?;
    emit(events, AgentEvent::Usage { run_id, summary });
    Ok(())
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
