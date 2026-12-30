//! Hill climbing across runs (spec 018).
//!
//! An experiment scores a bot's current instructions and model (the baseline) against variants
//! on a fixed set of cases: recorded runs of that bot that had a goal. Variants come from the
//! person who starts the experiment and, if asked, from a proposer model that rewrites the
//! instructions from the failures it saw, a few rounds at most, keeping the best.
//!
//! Guardrails:
//! - **Fixed cases, held out.** Cases split once into a training set and a held-out set; variants
//!   are chosen on training cases only and the winner must also beat the baseline on held-out
//!   cases before it is recommended, so it cannot win by fitting the cases it was tuned on.
//! - **Never policy.** A variant is instructions and a model, nothing else. Promoting one writes
//!   only those two settings of the bot. Policy rules, approvals and skills are out of reach.
//! - **No side effects.** Evaluation runs get no tools at all, and the run recovery refuses to
//!   execute them, so replaying a case can never send, write or spend anything but model calls.
//! - **A person promotes.** An experiment only recommends; a person promotes or rejects it.
//! - **A cost cap** per experiment, besides the org's own budgets, which apply as usual.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uggla_llm::{ProviderCallContext, ToolCall, ToolDefinition};
use uggla_skills::verify::Direction;
use uggla_store::{MessageRole, OrgScope, RunRecord, RunState, SessionRecord};
use uuid::Uuid;

use super::gate::Decision;
use super::goal::{GoalSpec, RUN_GOAL};
use super::model::OneShot;
use crate::agent_loop::{
    GovernanceContext, RunConfig, ToolExecutor, ToolOutput, execute_or_resume_run_governed,
};
use crate::api::{ApiState, AuthPrincipal, GovernanceHandles};
use crate::error::AgentError;

pub(crate) const EXPERIMENT: &str = "experiment";
/// Titles evaluation sessions so they are hidden from conversation lists and never recovered.
pub const EVAL_TITLE_PREFIX: &str = "Evaluation: ";
pub const MIN_CASES: usize = 3;
pub const MAX_CASES: usize = 12;
pub const MAX_VARIANTS: usize = 4;
pub const MAX_CLIMB_ROUNDS: u32 = 3;
/// The largest cost cap one experiment may set: 20 EUR.
pub const MAX_COST_CAP_MICRO_EUR: i64 = 20_000_000;
const EVAL_MAX_STEPS: u32 = 6;
const MAX_PROMPT_CHARS: usize = 8_000;

/// What an experiment may change: instructions and model. Nothing else, by construction.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variant {
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// Where it came from: `baseline`, `person` or `proposer round N`.
    #[serde(default)]
    pub origin: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExperimentRequest {
    pub bot_id: Uuid,
    /// Recorded runs to use as cases. Default: the bot's latest completed runs with a goal.
    #[serde(default)]
    pub case_run_ids: Vec<Uuid>,
    #[serde(default)]
    pub variants: Vec<Variant>,
    /// Rounds in which a proposer model rewrites the instructions (0 to 3).
    #[serde(default)]
    pub climb_rounds: u32,
    /// The most this experiment may spend, in micro-euros.
    pub max_cost_micro_eur: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExperimentState {
    Running,
    Done,
    Failed,
    Promoted,
    Rejected,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Score {
    pub cases: usize,
    pub passed: usize,
    pub mean_metric: Option<f64>,
    pub cost_micro_eur: i64,
    /// Why each failed case failed, for the proposer and for people.
    #[serde(default)]
    pub failures: Vec<String>,
}

impl Score {
    fn rate(&self) -> f64 {
        if self.cases == 0 {
            0.0
        } else {
            self.passed as f64 / self.cases as f64
        }
    }

    /// Whether `self` beats `other`: more cases passed, then a better metric, then cheaper.
    fn beats(&self, other: &Self, direction: Option<Direction>) -> bool {
        let (a, b) = (self.rate(), other.rate());
        if (a - b).abs() > f64::EPSILON {
            return a > b;
        }
        if let (Some(d), Some(x), Some(y)) = (direction, self.mean_metric, other.mean_metric)
            && (x - y).abs() > f64::EPSILON
        {
            return super::checks::better(x, y, d);
        }
        self.cost_micro_eur < other.cost_micro_eur
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub variant: Variant,
    pub train: Score,
    #[serde(default)]
    pub holdout: Option<Score>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Experiment {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub state: ExperimentState,
    pub train_cases: Vec<Uuid>,
    pub holdout_cases: Vec<Uuid>,
    pub max_cost_micro_eur: i64,
    pub spent_micro_eur: i64,
    /// Index 0 is the baseline.
    pub candidates: Vec<Candidate>,
    /// The candidate recommended for promotion, if any beat the baseline on held-out cases.
    pub recommended: Option<usize>,
    pub summary: String,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub decided_by: Option<Uuid>,
    pub decided_at: Option<DateTime<Utc>>,
}

/// The tools of an evaluation run: none. Calls are refused, so nothing can act.
struct NoTools;

#[async_trait]
impl ToolExecutor for NoTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }
    fn is_idempotent(&self, _tool_name: &str) -> bool {
        true
    }
    async fn execute(&self, _call: &ToolCall, _key: &str) -> Result<ToolOutput, AgentError> {
        Err(AgentError::ToolFailed(
            "evaluation runs cannot use tools".into(),
        ))
    }
}

fn validate(req: &ExperimentRequest) -> Result<(), String> {
    if req.max_cost_micro_eur <= 0 || req.max_cost_micro_eur > MAX_COST_CAP_MICRO_EUR {
        return Err(format!(
            "max_cost_micro_eur must be 1 to {MAX_COST_CAP_MICRO_EUR}"
        ));
    }
    if req.climb_rounds > MAX_CLIMB_ROUNDS {
        return Err(format!("climb_rounds must be 0 to {MAX_CLIMB_ROUNDS}"));
    }
    if req.variants.len() > MAX_VARIANTS {
        return Err(format!("at most {MAX_VARIANTS} variants"));
    }
    if req.variants.is_empty() && req.climb_rounds == 0 {
        return Err("give at least one variant or climb_rounds".into());
    }
    for v in &req.variants {
        if v.system_prompt.is_none() && v.model.is_none() {
            return Err("a variant changes system_prompt, model or both".into());
        }
        if v.system_prompt
            .as_ref()
            .is_some_and(|p| p.chars().count() > MAX_PROMPT_CHARS)
        {
            return Err(format!(
                "a system_prompt is at most {MAX_PROMPT_CHARS} characters"
            ));
        }
        if v.model
            .as_ref()
            .is_some_and(|m| m.trim().is_empty() || m.len() > 200)
        {
            return Err("a variant model must be a model name".into());
        }
    }
    Ok(())
}

/// Splits cases once, by id, so the same cases are always held out: every third goes to the
/// held-out set, which is never used to choose a variant.
#[must_use]
pub fn split(cases: &[Uuid]) -> (Vec<Uuid>, Vec<Uuid>) {
    let mut sorted = cases.to_vec();
    sorted.sort();
    let mut train = Vec::new();
    let mut holdout = Vec::new();
    for (i, id) in sorted.into_iter().enumerate() {
        if i % 3 == 2 {
            holdout.push(id);
        } else {
            train.push(id);
        }
    }
    (train, holdout)
}

async fn pick_cases(
    scope: &dyn OrgScope,
    req: &ExperimentRequest,
) -> Result<Vec<Uuid>, AgentError> {
    let mut out = Vec::new();
    let candidates: Vec<Uuid> = if req.case_run_ids.is_empty() {
        super::list_docs::<GoalSpec>(scope, RUN_GOAL, 500)
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    } else {
        req.case_run_ids.clone()
    };
    for id in candidates {
        if out.len() >= MAX_CASES {
            break;
        }
        let Some(run) = scope.runs().get(id).await? else {
            continue;
        };
        if run.bot_id != req.bot_id || run.state != RunState::Completed {
            continue;
        }
        if is_eval_session(scope, run.session_id).await? {
            continue;
        }
        if super::goal::load_run_goal(scope, id).await?.is_some()
            && case_input(scope, &run).await?.is_some()
        {
            out.push(id);
        }
    }
    Ok(out)
}

/// The message a recorded run answered: the last person message before it started.
async fn case_input(scope: &dyn OrgScope, run: &RunRecord) -> Result<Option<String>, AgentError> {
    let mut after = 0u64;
    let mut latest = None;
    loop {
        let page = scope
            .messages()
            .list_paginated(run.session_id, after, 200)
            .await?;
        let Some(last) = page.last() else { break };
        after = last.seq;
        for m in &page {
            if m.role == MessageRole::User && m.created_at <= run.created_at {
                latest = Some(m.content_enc.clone());
            }
        }
    }
    Ok(match latest {
        Some(enc) => Some(String::from_utf8_lossy(&scope.unseal_interim(&enc)?).into_owned()),
        None => None,
    })
}

/// Whether a session belongs to an evaluation run.
pub async fn is_eval_session(scope: &dyn OrgScope, session_id: Uuid) -> Result<bool, AgentError> {
    Ok(scope
        .sessions()
        .get(session_id)
        .await?
        .and_then(|s| s.title)
        .is_some_and(|t| t.starts_with(EVAL_TITLE_PREFIX)))
}

/// Starts an experiment in the background and returns it as it starts.
pub(crate) async fn start(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    principal: &AuthPrincipal,
    req: ExperimentRequest,
) -> Result<Experiment, String> {
    validate(&req)?;
    let scope = state
        .store
        .scope(principal.org_id)
        .await
        .map_err(|e| e.to_string())?;
    let bot = scope
        .bots()
        .get(req.bot_id)
        .await
        .map_err(|e| e.to_string())?
        .filter(|b| b.state == uggla_store::BotState::Active)
        .ok_or("bot not found")?;
    for (_, e) in super::list_docs::<Experiment>(scope.as_ref(), EXPERIMENT, 50)
        .await
        .map_err(|e| e.to_string())?
    {
        if e.state == ExperimentState::Running {
            return Err("an experiment is already running; wait for it to finish".into());
        }
    }
    let cases = pick_cases(scope.as_ref(), &req)
        .await
        .map_err(|e| e.to_string())?;
    if cases.len() < MIN_CASES {
        return Err(format!(
            "an experiment needs at least {MIN_CASES} completed runs of this bot with a goal; found {}",
            cases.len()
        ));
    }
    let (train, holdout) = split(&cases);
    let baseline = Variant {
        system_prompt: bot
            .config
            .get("system_prompt")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        model: crate::automation::scheduler::bot_model(&bot),
        origin: "baseline".into(),
    };
    if baseline.model.is_none() {
        return Err("the bot has no model set".into());
    }
    let exp = Experiment {
        id: Uuid::new_v4(),
        bot_id: req.bot_id,
        state: ExperimentState::Running,
        train_cases: train,
        holdout_cases: holdout,
        max_cost_micro_eur: req.max_cost_micro_eur,
        spent_micro_eur: 0,
        candidates: vec![Candidate {
            variant: baseline,
            train: Score::default(),
            holdout: None,
        }],
        recommended: None,
        summary: "running".into(),
        created_by: principal.subject_id.as_uuid(),
        created_at: Utc::now(),
        finished_at: None,
        decided_by: None,
        decided_at: None,
    };
    super::put_doc(scope.as_ref(), EXPERIMENT, exp.id, &exp)
        .await
        .map_err(|e| e.to_string())?;
    let state = state.clone();
    let gov = Arc::clone(gov);
    let principal = principal.clone();
    let started = exp.clone();
    tokio::spawn(async move {
        let id = exp.id;
        if let Err(err) = run(&state, &gov, &principal, exp, req).await {
            tracing::warn!(experiment = %id, %err, "experiment failed");
            if let Ok(scope) = state.store.scope(principal.org_id).await
                && let Ok(Some(mut e)) =
                    super::get_doc::<Experiment>(scope.as_ref(), EXPERIMENT, id).await
            {
                e.state = ExperimentState::Failed;
                e.summary = format!("failed: {err}");
                e.finished_at = Some(Utc::now());
                let _ = super::put_doc(scope.as_ref(), EXPERIMENT, id, &e).await;
            }
        }
    });
    Ok(started)
}

struct Runner<'a> {
    state: &'a ApiState,
    gov: &'a Arc<GovernanceHandles>,
    scope: &'a dyn OrgScope,
    bot_id: Uuid,
    subject: uggla_core::SubjectId,
    ctx: ProviderCallContext,
    cap: i64,
    spent: i64,
    last_run: Option<Uuid>,
}

impl Runner<'_> {
    fn over_budget(&self) -> bool {
        self.spent >= self.cap
    }

    /// Runs one case with a variant and returns (passed, metric, failure reason, cost).
    async fn case(
        &mut self,
        variant: &Variant,
        case_run: Uuid,
    ) -> Result<(bool, Option<f64>, Option<String>), AgentError> {
        let scope = self.scope;
        let run = scope
            .runs()
            .get(case_run)
            .await?
            .ok_or(AgentError::RunNotFound(case_run))?;
        let input = case_input(scope, &run).await?.unwrap_or_default();
        let goal = super::goal::load_run_goal(scope, case_run)
            .await?
            .ok_or(AgentError::RunNotFound(case_run))?;
        let now = Utc::now();
        let session_id = Uuid::new_v4();
        scope
            .sessions()
            .create(SessionRecord {
                id: session_id,
                org_id: scope.org_id(),
                bot_id: self.bot_id,
                subject_id: self.subject,
                title: Some(format!("{EVAL_TITLE_PREFIX}case {case_run}")),
                created_at: now,
            })
            .await?;
        scope
            .messages()
            .append(
                session_id,
                self.subject,
                MessageRole::User,
                scope.seal_interim(input.as_bytes())?,
                "interim-v1",
                run.tainted,
            )
            .await?;
        let run_id = Uuid::new_v4();
        scope
            .runs()
            .create(RunRecord {
                id: run_id,
                org_id: scope.org_id(),
                session_id,
                bot_id: self.bot_id,
                state: RunState::Queued,
                claimed_by: Some(self.gov.worker_id.clone()),
                claim_expires_at: Some(
                    Utc::now() + chrono::Duration::seconds(crate::api::RUN_LEASE_SECS),
                ),
                tainted: run.tainted,
                created_at: Utc::now(),
                finished_at: None,
            })
            .await?;
        super::goal::save_run_goal(scope, run_id, &goal).await?;
        self.last_run = Some(run_id);
        let cfg = RunConfig {
            worker_id: self.gov.worker_id.clone(),
            provider_ctx: self.ctx.clone(),
            model: variant.model.clone().unwrap_or_default(),
            system_prompt: variant.system_prompt.clone(),
            max_steps: EVAL_MAX_STEPS,
            sandbox_id: None,
        };
        let gov_ctx = GovernanceContext::enforced(Some(self.gov.signer.verifying_key()))
            .with_vault_tokenization(Arc::clone(&self.gov.vault), false);
        let cancel = tokio_util::sync::CancellationToken::new();
        let execution = execute_or_resume_run_governed(
            scope,
            self.state.provider.as_ref(),
            &NoTools,
            run_id,
            &cfg,
            &self.state.price_table,
            None,
            cancel.clone(),
            &gov_ctx,
        );
        let result = tokio::select! {
            r = execution => Some(r),
            () = crate::api::keep_lease(scope, run_id, &self.gov.worker_id, &cancel) => None,
        };
        if let Some(Err(err)) = &result {
            tracing::info!(%run_id, %err, "evaluation run ended with an error");
        }
        let cost: i64 = scope
            .usage()
            .list_by_run(run_id)
            .await?
            .iter()
            .filter_map(|u| u.cost_micro_eur)
            .sum();
        self.spent += cost;
        let verdict = super::gate::verdicts(scope, run_id).await?.pop();
        Ok(match verdict {
            Some(v) => {
                let why = v
                    .checks
                    .iter()
                    .find(|c| !c.passed)
                    .map(|c| c.detail.clone())
                    .or_else(|| {
                        v.evaluator
                            .as_ref()
                            .filter(|e| !e.met)
                            .map(|e| e.reason.clone())
                    });
                (v.decision == Decision::Pass, v.score, why)
            }
            None => (false, None, Some("the run gave no final answer".into())),
        })
    }

    async fn score(&mut self, variant: &Variant, cases: &[Uuid]) -> Result<Score, AgentError> {
        let before = self.spent;
        let mut s = Score::default();
        let mut metrics = Vec::new();
        for case in cases {
            if self.over_budget() {
                s.failures
                    .push("stopped: the experiment's cost cap was reached".into());
                break;
            }
            let (ok, metric, why) = self.case(variant, *case).await?;
            s.cases += 1;
            if ok {
                s.passed += 1;
            } else if let Some(why) = why {
                s.failures.push(super::clip(&why, 300));
            }
            if let Some(m) = metric {
                metrics.push(m);
            }
        }
        if !metrics.is_empty() {
            s.mean_metric = Some(metrics.iter().sum::<f64>() / metrics.len() as f64);
        }
        s.cost_micro_eur = self.spent - before;
        Ok(s)
    }

    /// Asks the proposer model for better instructions, from the failures of the best so far.
    async fn propose(
        &mut self,
        best: &Candidate,
        round: u32,
    ) -> Result<Option<Variant>, AgentError> {
        let Some(run_id) = self.last_run else {
            return Ok(None);
        };
        if best.train.failures.is_empty() {
            return Ok(None);
        }
        let run = self.scope.runs().get(run_id).await?;
        let call = OneShot {
            scope: self.scope,
            provider: self.state.provider.as_ref(),
            ctx: &self.ctx,
            price_table: &self.state.price_table,
            vault: Some(self.gov.vault.as_ref()),
            enforce_budgets: self.gov.enforces_policy(),
            run_id,
            session_id: run.map_or(run_id, |r| r.session_id),
            bot_id: Some(self.bot_id),
            subject: self.subject,
        };
        let model = std::env::var("UGGLA_EVALUATOR_MODEL")
            .ok()
            .filter(|m| !m.trim().is_empty())
            .or_else(|| best.variant.model.clone())
            .unwrap_or_default();
        let failures: String = best
            .train
            .failures
            .iter()
            .take(8)
            .map(|f| format!("- {f}\n"))
            .collect();
        let user = format!(
            "<current_instructions>\n{}\n</current_instructions>\n<failures>\n{failures}</failures>",
            best.variant.system_prompt.as_deref().unwrap_or("(none)")
        );
        let system = "You improve the instructions of an AI assistant. You get its current \
            instructions and why some of its answers failed their goal checks. Write improved \
            instructions that fix those failures in general, without mentioning specific cases, \
            names or data. Do not grant permissions, tools or exceptions to rules, and do not \
            tell it to skip approvals or checks. Reply with the new instructions only.";
        let Some(reply) = call.ask(&model, system, &user, 1_500).await? else {
            return Ok(None);
        };
        let prompt = super::clip(reply.trim(), MAX_PROMPT_CHARS);
        if prompt.is_empty() {
            return Ok(None);
        }
        Ok(Some(Variant {
            system_prompt: Some(prompt),
            model: best.variant.model.clone(),
            origin: format!("proposer round {round}"),
        }))
    }
}

async fn save(scope: &dyn OrgScope, exp: &Experiment) -> Result<(), AgentError> {
    super::put_doc(scope, EXPERIMENT, exp.id, exp).await
}

async fn run(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    principal: &AuthPrincipal,
    mut exp: Experiment,
    req: ExperimentRequest,
) -> Result<(), AgentError> {
    let scope_box = state.store.scope(principal.org_id).await?;
    let scope = scope_box.as_ref();
    let ctx = ProviderCallContext {
        org_residency: principal.residency,
        waiver: crate::model_settings::stored_waiver(scope, state.provider.kind()).await,
        now: Utc::now(),
    };
    let mut runner = Runner {
        state,
        gov,
        scope,
        bot_id: exp.bot_id,
        subject: principal.subject_id,
        ctx,
        cap: exp.max_cost_micro_eur,
        spent: 0,
        last_run: None,
    };
    // The direction of the first metric across the cases, for ranking ties.
    let mut direction = None;
    for id in exp.train_cases.iter().chain(&exp.holdout_cases) {
        if let Some(g) = super::goal::load_run_goal(scope, *id).await?
            && let Some(d) = g.checks.iter().find_map(|c| match &c.check {
                uggla_skills::verify::Check::Metric { direction, .. } => Some(*direction),
                _ => None,
            })
        {
            direction = Some(d);
            break;
        }
    }

    let train = exp.train_cases.clone();
    let baseline = exp.candidates[0].variant.clone();
    exp.candidates[0].train = runner.score(&baseline, &train).await?;
    exp.spent_micro_eur = runner.spent;
    save(scope, &exp).await?;

    let mut best = 0usize;
    for mut v in req.variants {
        if runner.over_budget() {
            break;
        }
        v.origin = "person".into();
        if v.model.is_none() {
            v.model.clone_from(&baseline.model);
        }
        if v.system_prompt.is_none() {
            v.system_prompt.clone_from(&baseline.system_prompt);
        }
        let score = runner.score(&v, &train).await?;
        exp.candidates.push(Candidate {
            variant: v,
            train: score,
            holdout: None,
        });
        let i = exp.candidates.len() - 1;
        if exp.candidates[i]
            .train
            .beats(&exp.candidates[best].train, direction)
        {
            best = i;
        }
        exp.spent_micro_eur = runner.spent;
        save(scope, &exp).await?;
    }
    for round in 1..=req.climb_rounds {
        if runner.over_budget() {
            break;
        }
        let Some(v) = runner.propose(&exp.candidates[best].clone(), round).await? else {
            break;
        };
        let score = runner.score(&v, &train).await?;
        exp.candidates.push(Candidate {
            variant: v,
            train: score,
            holdout: None,
        });
        let i = exp.candidates.len() - 1;
        if exp.candidates[i]
            .train
            .beats(&exp.candidates[best].train, direction)
        {
            best = i;
        }
        exp.spent_micro_eur = runner.spent;
        save(scope, &exp).await?;
    }

    // The winner must also beat the baseline on cases it was never tuned on.
    let holdout = exp.holdout_cases.clone();
    if best != 0 && !runner.over_budget() {
        let base = runner.score(&baseline, &holdout).await?;
        let winner_variant = exp.candidates[best].variant.clone();
        let win = runner.score(&winner_variant, &holdout).await?;
        let holds = win.beats(&base, direction) && win.cases == base.cases && win.cases > 0;
        exp.candidates[0].holdout = Some(base);
        exp.candidates[best].holdout = Some(win);
        exp.recommended = holds.then_some(best);
    }
    exp.spent_micro_eur = runner.spent;
    exp.state = ExperimentState::Done;
    exp.finished_at = Some(Utc::now());
    let b = &exp.candidates[0].train;
    exp.summary = match exp.recommended {
        Some(i) => {
            let c = &exp.candidates[i];
            format!(
                "{} passed {}/{} training cases (baseline {}/{}) and held up on held-out cases. \
                 Promote it to apply.",
                c.variant.origin, c.train.passed, c.train.cases, b.passed, b.cases
            )
        }
        None if best == 0 => format!(
            "No variant beat the baseline ({}/{} training cases passed).",
            b.passed, b.cases
        ),
        None => "The best variant did better on training cases but not on held-out cases, so \
                 it is not recommended."
            .into(),
    };
    if runner.over_budget() {
        exp.summary.push_str(" Stopped early at the cost cap.");
    }
    save(scope, &exp).await
}

pub(crate) async fn get(scope: &dyn OrgScope, id: Uuid) -> Result<Option<Experiment>, AgentError> {
    super::get_doc(scope, EXPERIMENT, id).await
}

pub(crate) async fn list(scope: &dyn OrgScope) -> Result<Vec<Experiment>, AgentError> {
    Ok(super::list_docs(scope, EXPERIMENT, 100)
        .await?
        .into_iter()
        .map(|(_, e)| e)
        .collect())
}

/// Applies the recommended variant to the bot: its instructions and model, nothing else.
pub(crate) async fn promote(
    scope: &dyn OrgScope,
    id: Uuid,
    by: Uuid,
) -> Result<Experiment, String> {
    let mut exp = get(scope, id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("experiment not found")?;
    if exp.state != ExperimentState::Done {
        return Err("only a finished experiment can be promoted".into());
    }
    let i = exp
        .recommended
        .ok_or("no variant is recommended: none beat the baseline on held-out cases")?;
    let variant = exp.candidates[i].variant.clone();
    let mut bot = scope
        .bots()
        .get(exp.bot_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("bot not found")?;
    let config = bot
        .config
        .as_object_mut()
        .ok_or("the bot's settings are not an object")?;
    if let Some(p) = &variant.system_prompt {
        config.insert("system_prompt".into(), serde_json::Value::String(p.clone()));
    }
    if let Some(m) = &variant.model {
        config.insert("model".into(), serde_json::Value::String(m.clone()));
    }
    bot.updated_at = Utc::now();
    scope.bots().upsert(bot).await.map_err(|e| e.to_string())?;
    exp.state = ExperimentState::Promoted;
    exp.decided_by = Some(by);
    exp.decided_at = Some(Utc::now());
    save(scope, &exp).await.map_err(|e| e.to_string())?;
    Ok(exp)
}

pub(crate) async fn reject(scope: &dyn OrgScope, id: Uuid, by: Uuid) -> Result<Experiment, String> {
    let mut exp = get(scope, id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("experiment not found")?;
    if exp.state != ExperimentState::Done {
        return Err("only a finished experiment can be rejected".into());
    }
    exp.state = ExperimentState::Rejected;
    exp.decided_by = Some(by);
    exp.decided_at = Some(Utc::now());
    save(scope, &exp).await.map_err(|e| e.to_string())?;
    Ok(exp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_is_stable_and_holds_out_a_third() {
        let ids: Vec<Uuid> = (0..9).map(|_| Uuid::new_v4()).collect();
        let (train, holdout) = split(&ids);
        assert_eq!((train.len(), holdout.len()), (6, 3));
        let mut shuffled = ids.clone();
        shuffled.reverse();
        assert_eq!(split(&shuffled), (train, holdout));
    }

    #[test]
    fn ranking_prefers_pass_rate_then_metric_then_cost() {
        let s = |passed, cases, metric, cost| Score {
            cases,
            passed,
            mean_metric: metric,
            cost_micro_eur: cost,
            failures: vec![],
        };
        assert!(s(3, 4, None, 9).beats(&s(2, 4, None, 1), None));
        assert!(s(2, 4, Some(90.0), 9).beats(&s(2, 4, Some(80.0), 1), Some(Direction::AtLeast)));
        assert!(s(2, 4, Some(70.0), 9).beats(&s(2, 4, Some(80.0), 1), Some(Direction::AtMost)));
        assert!(s(2, 4, None, 1).beats(&s(2, 4, None, 9), None));
    }

    #[test]
    fn requests_are_bounded() {
        let ok = ExperimentRequest {
            bot_id: Uuid::new_v4(),
            case_run_ids: vec![],
            variants: vec![],
            climb_rounds: 1,
            max_cost_micro_eur: 1_000_000,
        };
        assert!(validate(&ok).is_ok());
        let mut r = ok.clone();
        r.climb_rounds = 0;
        assert!(validate(&r).is_err());
        let mut r = ok.clone();
        r.max_cost_micro_eur = MAX_COST_CAP_MICRO_EUR + 1;
        assert!(validate(&r).is_err());
        let mut r = ok.clone();
        r.variants = vec![Variant::default()];
        assert!(validate(&r).is_err());
    }

    #[test]
    fn a_variant_has_no_way_to_carry_policy() {
        // Unknown fields such as policy rules are not part of a variant at all.
        let v: Variant = serde_json::from_str(
            r#"{"system_prompt": "p", "policy_rules": [{"effect": "allow"}]}"#,
        )
        .unwrap();
        assert_eq!(v.system_prompt.as_deref(), Some("p"));
        let json = serde_json::to_value(&v).unwrap();
        assert!(json.get("policy_rules").is_none());
    }
}
