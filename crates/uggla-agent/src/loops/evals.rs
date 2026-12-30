//! The evaluation harness (spec 018): replays recorded runs against their goal checks.
//!
//! Each recorded run with a goal is judged again, from its stored final answer and tool output,
//! with the goal's checks and the bot's current skill checks, and (when asked) the current
//! evaluator model. Comparing with what was recorded shows regressions after a prompt, skill or
//! model change. Nothing is re-run: no tool is called and no message is sent.

use serde::{Deserialize, Serialize};
use uggla_llm::ChatMessage;
use uggla_store::{OrgScope, RunState};
use uuid::Uuid;

use super::gate::{self, Decision, GateInput, History};
use super::goal::{GoalSpec, RUN_GOAL};
use super::model::OneShot;
use crate::checkpoint::{RecoveryAction, StepResult, classify_step_on_resume};
use crate::error::AgentError;

/// Most runs one replay reads.
pub const MAX_CASES: u32 = 200;

#[derive(Debug, Clone, Deserialize)]
pub struct ReplayRequest {
    /// Only runs of this bot.
    #[serde(default)]
    pub bot_id: Option<Uuid>,
    /// Only these runs.
    #[serde(default)]
    pub run_ids: Vec<Uuid>,
    #[serde(default)]
    pub limit: Option<u32>,
    /// Also ask the evaluator model (costs a call per run). Without it only checks run.
    #[serde(default)]
    pub with_model: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseResult {
    pub run_id: Uuid,
    pub bot_id: Uuid,
    /// The last decision recorded by the run, if it recorded one.
    pub recorded: Option<Decision>,
    pub now: Decision,
    pub score: Option<f64>,
    /// The first reason it does not pass now.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayReport {
    pub cases: Vec<CaseResult>,
    pub passed_before: usize,
    pub passed_now: usize,
    /// Passed when recorded, fail now.
    pub regressions: Vec<Uuid>,
    /// Failed when recorded, pass now.
    pub improvements: Vec<Uuid>,
    /// Runs skipped because nothing could be checked without the model.
    pub skipped: usize,
}

/// A recorded run rebuilt for judging: its transcript and final answer.
pub(crate) struct Recorded {
    pub transcript: Vec<ChatMessage>,
    pub answer: String,
    pub verdicts: Vec<gate::Verdict>,
}

pub(crate) async fn recorded(scope: &dyn OrgScope, run_id: Uuid) -> Result<Recorded, AgentError> {
    let mut transcript = Vec::new();
    let mut answer = String::new();
    let mut verdicts = Vec::new();
    for step in scope.steps().list_steps(run_id).await? {
        let Ok(RecoveryAction::SkipCompleted(res)) = classify_step_on_resume(&step, scope) else {
            continue;
        };
        if step.kind == gate::VERIFY_STEP_KIND {
            if let Some(v) = gate::verdict_of(&res) {
                verdicts.push(v);
            }
            continue;
        }
        if res.tool_output.is_none() && res.tool_calls.is_empty() && !res.assistant_text.is_empty()
        {
            answer.clone_from(&res.assistant_text);
        }
        append(&mut transcript, &res);
    }
    Ok(Recorded {
        transcript,
        answer,
        verdicts,
    })
}

fn append(transcript: &mut Vec<ChatMessage>, res: &StepResult) {
    crate::agent_loop::append_replay_result(transcript, res);
}

fn passed(d: Decision) -> bool {
    d == Decision::Pass
}

/// Replays the selected runs.
pub(crate) async fn replay(
    call: &OneShot<'_>,
    req: &ReplayRequest,
) -> Result<ReplayReport, AgentError> {
    let scope = call.scope;
    let limit = req.limit.unwrap_or(50).clamp(1, MAX_CASES);
    let ids: Vec<(Uuid, GoalSpec)> = if req.run_ids.is_empty() {
        super::list_docs(scope, RUN_GOAL, MAX_CASES).await?
    } else {
        let mut out = Vec::new();
        for id in req.run_ids.iter().take(MAX_CASES as usize) {
            if let Some(g) = super::goal::load_run_goal(scope, *id).await? {
                out.push((*id, g));
            }
        }
        out
    };
    let mut cases = Vec::new();
    let mut skipped = 0;
    for (run_id, mut goal) in ids {
        if cases.len() as u32 >= limit {
            break;
        }
        let Some(run) = scope.runs().get(run_id).await? else {
            continue;
        };
        if run.state != RunState::Completed || req.bot_id.is_some_and(|b| b != run.bot_id) {
            continue;
        }
        let rec = recorded(scope, run_id).await?;
        if rec.answer.is_empty() {
            continue;
        }
        if !req.with_model {
            goal.goal.clear();
            goal.review = None;
        }
        let skill_checks = if goal.skill_checks {
            crate::loops::checks::skill_checks(scope, run_id, run.bot_id).await?
        } else {
            Vec::new()
        };
        if goal.goal.is_empty()
            && goal.review.is_none()
            && goal.checks.is_empty()
            && skill_checks.is_empty()
        {
            skipped += 1;
            continue;
        }
        // Judged as a single, last attempt, so a miss reads as "not met" rather than "rework".
        goal.max_attempts = 1;
        let run_model = scope
            .bots()
            .get(run.bot_id)
            .await?
            .as_ref()
            .and_then(crate::automation::scheduler::bot_model)
            .unwrap_or_default();
        let call_for_run = OneShot {
            run_id,
            session_id: run.session_id,
            bot_id: Some(run.bot_id),
            ..*call
        };
        let outcome = gate::check(&GateInput {
            call: call_for_run,
            goal: &goal,
            skill_checks: &skill_checks,
            answer: &rec.answer,
            transcript: &rec.transcript,
            history: &History::default(),
            run_model: &run_model,
        })
        .await;
        let v = &outcome.verdict;
        let reason = v
            .checks
            .iter()
            .find(|c| !c.passed)
            .map(|c| c.detail.clone())
            .or_else(|| {
                v.evaluator
                    .as_ref()
                    .filter(|e| !e.met)
                    .map(|e| e.reason.clone())
            })
            .or_else(|| v.note.clone());
        cases.push(CaseResult {
            run_id,
            bot_id: run.bot_id,
            recorded: rec.verdicts.last().map(|r| r.decision),
            now: v.decision,
            score: v.score,
            reason,
        });
    }
    let passed_before = cases
        .iter()
        .filter(|c| c.recorded.is_some_and(passed))
        .count();
    let passed_now = cases.iter().filter(|c| passed(c.now)).count();
    let regressions = cases
        .iter()
        .filter(|c| c.recorded.is_some_and(passed) && !passed(c.now))
        .map(|c| c.run_id)
        .collect();
    let improvements = cases
        .iter()
        .filter(|c| c.recorded.is_some_and(|d| !passed(d)) && passed(c.now))
        .map(|c| c.run_id)
        .collect();
    Ok(ReplayReport {
        cases,
        passed_before,
        passed_now,
        regressions,
        improvements,
        skipped,
    })
}
