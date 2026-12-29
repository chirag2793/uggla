//! Goals: what "done" means for a run, a background task or a routine (spec 018).

use serde::{Deserialize, Serialize};
use uggla_skills::verify::{Check, CheckSpec, validate_checks};
use uggla_store::OrgScope;
use uuid::Uuid;

use uggla_agent_types::error::AgentError;

pub const RUN_GOAL: &str = "run_goal";
pub const ROUTINE_GOAL: &str = "routine_goal";

/// Longest goal text.
pub const MAX_GOAL_CHARS: usize = 2_000;
/// Most verification rounds one run may take before it gives up.
pub const MAX_ATTEMPTS: u32 = 10;
/// Most times a reviewer may send work back.
pub const MAX_REVIEW_ROUNDS: u32 = 2;

fn default_attempts() -> u32 {
    3
}

fn yes() -> bool {
    true
}

fn one() -> u32 {
    1
}

/// A fresh-context review before a run may finish.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewSpec {
    /// The bot whose instructions and model review the work. Without one, a neutral reviewer
    /// on the evaluator model does.
    #[serde(default)]
    pub reviewer_bot: Option<Uuid>,
    /// How many times the reviewer may send the work back (1 or 2).
    #[serde(default = "one")]
    pub max_rounds: u32,
}

/// What a run must achieve before it may finish.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalSpec {
    /// The success condition in plain words, checked by the evaluator model. May be empty when
    /// the checks say everything.
    #[serde(default)]
    pub goal: String,
    /// Deterministic checks. A `metric` check turns on hill climbing within the run.
    #[serde(default)]
    pub checks: Vec<CheckSpec>,
    /// Verification rounds before the run gives up and reports what it has (1 to 10).
    #[serde(default = "default_attempts")]
    pub max_attempts: u32,
    /// The model that judges the goal. Defaults to `UGGLA_EVALUATOR_MODEL`, then the run's own.
    #[serde(default)]
    pub evaluator_model: Option<String>,
    #[serde(default)]
    pub review: Option<ReviewSpec>,
    /// Whether the checks declared by the bot's skills apply too.
    #[serde(default = "yes")]
    pub skill_checks: bool,
}

impl GoalSpec {
    /// A goal given only in words, as a bot writes it when it hands work off.
    #[must_use]
    pub fn from_text(goal: &str) -> Self {
        Self {
            goal: goal.trim().to_string(),
            checks: Vec::new(),
            max_attempts: default_attempts(),
            evaluator_model: None,
            review: None,
            skill_checks: true,
        }
    }

    /// Rejects an empty or oversized goal and out-of-range caps.
    pub fn validate(&self) -> Result<(), String> {
        if self.goal.chars().count() > MAX_GOAL_CHARS {
            return Err(format!("a goal is at most {MAX_GOAL_CHARS} characters"));
        }
        if self.goal.trim().is_empty() && self.checks.is_empty() && self.review.is_none() {
            return Err("give a goal, at least one check or a review".into());
        }
        if !(1..=MAX_ATTEMPTS).contains(&self.max_attempts) {
            return Err(format!("max_attempts must be 1 to {MAX_ATTEMPTS}"));
        }
        if let Some(r) = &self.review
            && !(1..=MAX_REVIEW_ROUNDS).contains(&r.max_rounds)
        {
            return Err(format!(
                "a review may send work back 1 to {MAX_REVIEW_ROUNDS} times"
            ));
        }
        if let Some(m) = &self.evaluator_model
            && (m.trim().is_empty() || m.len() > 200)
        {
            return Err("evaluator_model must be a model name".into());
        }
        validate_checks(&self.checks).map_err(|e| e.to_string())
    }

    /// Whether any check is a metric, which makes the run keep its best attempt.
    #[must_use]
    pub fn has_metric(&self) -> bool {
        self.checks
            .iter()
            .any(|c| matches!(c.check, Check::Metric { .. }))
    }
}

pub async fn load_run_goal(
    scope: &dyn OrgScope,
    run_id: Uuid,
) -> Result<Option<GoalSpec>, AgentError> {
    super::get_doc(scope, RUN_GOAL, run_id).await
}

pub async fn save_run_goal(
    scope: &dyn OrgScope,
    run_id: Uuid,
    goal: &GoalSpec,
) -> Result<(), AgentError> {
    goal.validate().map_err(AgentError::PolicyDenied)?;
    super::put_doc(scope, RUN_GOAL, run_id, goal).await
}

pub async fn load_routine_goal(
    scope: &dyn OrgScope,
    routine_id: Uuid,
) -> Result<Option<GoalSpec>, AgentError> {
    super::get_doc(scope, ROUTINE_GOAL, routine_id).await
}

pub async fn save_routine_goal(
    scope: &dyn OrgScope,
    routine_id: Uuid,
    goal: &GoalSpec,
) -> Result<(), AgentError> {
    goal.validate().map_err(AgentError::PolicyDenied)?;
    super::put_doc(scope, ROUTINE_GOAL, routine_id, goal).await
}

/// Gives a routine's run the routine's goal, unless the run already has one (event-driven
/// goals). Returns whether a goal was attached.
pub async fn inherit_routine_goal(scope: &dyn OrgScope, run_id: Uuid) -> Result<bool, AgentError> {
    if load_run_goal(scope, run_id).await?.is_some() {
        return Ok(false);
    }
    let Some(fire) = scope.routines().get_fire_by_run(run_id).await? else {
        return Ok(false);
    };
    let Some(goal) = load_routine_goal(scope, fire.routine_id).await? else {
        return Ok(false);
    };
    save_run_goal(scope, run_id, &goal).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uggla_skills::verify::{Direction, MetricSource};

    #[test]
    fn defaults_and_validation() {
        let g: GoalSpec = serde_json::from_str(r#"{"goal": "List three options"}"#).unwrap();
        assert_eq!(g.max_attempts, 3);
        assert!(g.skill_checks);
        assert!(g.validate().is_ok());
        assert!(!g.has_metric());

        let empty: GoalSpec = serde_json::from_str("{}").unwrap();
        assert!(empty.validate().is_err());

        let mut too_many = GoalSpec::from_text("x");
        too_many.max_attempts = MAX_ATTEMPTS + 1;
        assert!(too_many.validate().is_err());

        let mut review = GoalSpec::from_text("x");
        review.review = Some(ReviewSpec {
            reviewer_bot: None,
            max_rounds: 3,
        });
        assert!(review.validate().is_err());

        let mut metric = GoalSpec::from_text("");
        metric.checks.push(CheckSpec {
            check: Check::Metric {
                source: MetricSource::Answer,
                pattern: r"score (\d+)".into(),
                target: 90.0,
                direction: Direction::AtLeast,
            },
            note: None,
        });
        assert!(metric.validate().is_ok());
        assert!(metric.has_metric());
    }
}
