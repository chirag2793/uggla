//! Runs deterministic checks over what a run produced: its final answer and its tool outputs.

use serde::{Deserialize, Serialize};
use uggla_llm::{ChatMessage, Role};
use uggla_skills::verify::{Check, CheckSpec, Direction, MetricSource};

/// What a run produced, as the checks see it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Evidence {
    pub answer: String,
    /// `(tool, output)` in the order the tools returned.
    pub tool_outputs: Vec<(String, String)>,
}

impl Evidence {
    /// Rebuilds the evidence from a run's replayed transcript.
    #[must_use]
    pub fn from_transcript(messages: &[ChatMessage], answer: &str) -> Self {
        let mut names = std::collections::HashMap::new();
        let mut tool_outputs = Vec::new();
        for m in messages {
            for tc in &m.tool_calls {
                names.insert(tc.id.clone(), tc.name.clone());
            }
            if m.role == Role::Tool {
                let name = m
                    .tool_call_id
                    .as_ref()
                    .and_then(|id| names.get(id))
                    .cloned()
                    .unwrap_or_default();
                tool_outputs.push((name, m.content.clone()));
            }
        }
        Self {
            answer: answer.to_string(),
            tool_outputs,
        }
    }

    fn named(tool: &str, name: &str) -> bool {
        name == tool || name.rsplit(':').next() == Some(tool)
    }

    fn latest_output(&self, tool: &str) -> Option<&str> {
        self.tool_outputs
            .iter()
            .rev()
            .find(|(n, _)| Self::named(tool, n))
            .map(|(_, out)| out.as_str())
    }
}

/// One check's result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckOutcome {
    pub kind: String,
    pub passed: bool,
    /// What was found, for people reading the verdict.
    pub detail: String,
    /// What the bot is told to do when the check fails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<String>,
    /// The metric's value, for a metric check that found a number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
}

fn kind_of(check: &Check) -> &'static str {
    match check {
        Check::AnswerContains { .. } => "answer_contains",
        Check::AnswerNotContains { .. } => "answer_not_contains",
        Check::AnswerMatches { .. } => "answer_matches",
        Check::AnswerMaxChars { .. } => "answer_max_chars",
        Check::AnswerJson { .. } => "answer_json",
        Check::ToolCalled { .. } => "tool_called",
        Check::ToolOutputMatches { .. } => "tool_output_matches",
        Check::Metric { .. } => "metric",
    }
}

fn regex(pattern: &str) -> Option<regex::Regex> {
    regex::RegexBuilder::new(pattern)
        .size_limit(1 << 20)
        .build()
        .ok()
}

/// The JSON object in an answer: the whole answer, or its first fenced json block.
fn answer_json(answer: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    let trimmed = answer.trim();
    if let Ok(serde_json::Value::Object(map)) = serde_json::from_str(trimmed) {
        return Some(map);
    }
    let start = trimmed.find("```json")? + "```json".len();
    let rest = &trimmed[start..];
    let end = rest.find("```")?;
    match serde_json::from_str(rest[..end].trim()) {
        Ok(serde_json::Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn read_number(text: &str, pattern: &str) -> Option<f64> {
    let caps = regex(pattern)?.captures(text)?;
    caps.get(1)?
        .as_str()
        .trim()
        .replace([',', '_'], "")
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

/// Whether `value` reaches `target` in `direction`.
#[must_use]
pub fn reaches(value: f64, target: f64, direction: Direction) -> bool {
    match direction {
        Direction::AtLeast => value >= target,
        Direction::AtMost => value <= target,
    }
}

/// Whether `a` is a better metric value than `b`.
#[must_use]
pub fn better(a: f64, b: f64, direction: Direction) -> bool {
    match direction {
        Direction::AtLeast => a > b,
        Direction::AtMost => a < b,
    }
}

/// Runs one check.
#[must_use]
pub fn run_check(spec: &CheckSpec, ev: &Evidence) -> CheckOutcome {
    let lower = ev.answer.to_lowercase();
    let (passed, detail, feedback, score, direction) = match &spec.check {
        Check::AnswerContains { text } => {
            let ok = lower.contains(&text.to_lowercase());
            (
                ok,
                format!(
                    "answer {} \u{201c}{text}\u{201d}",
                    if ok { "mentions" } else { "does not mention" }
                ),
                format!("Your answer must mention \u{201c}{text}\u{201d}."),
                None,
                None,
            )
        }
        Check::AnswerNotContains { text } => {
            let ok = !lower.contains(&text.to_lowercase());
            (
                ok,
                format!(
                    "answer {} \u{201c}{text}\u{201d}",
                    if ok { "avoids" } else { "contains" }
                ),
                format!("Your answer must not contain \u{201c}{text}\u{201d}."),
                None,
                None,
            )
        }
        Check::AnswerMatches { pattern } => {
            let ok = regex(pattern).is_some_and(|r| r.is_match(&ev.answer));
            (
                ok,
                format!(
                    "answer {} the required format",
                    if ok { "matches" } else { "does not match" }
                ),
                format!("Your answer must match the required format (`{pattern}`)."),
                None,
                None,
            )
        }
        Check::AnswerMaxChars { max } => {
            let n = ev.answer.chars().count();
            (
                n <= *max,
                format!("answer is {n} characters (limit {max})"),
                format!("Keep the answer to at most {max} characters; it is {n}."),
                None,
                None,
            )
        }
        Check::AnswerJson { required_keys } => {
            let found = answer_json(&ev.answer);
            let missing: Vec<&str> = match &found {
                Some(map) => required_keys
                    .iter()
                    .filter(|k| !map.contains_key(k.as_str()))
                    .map(String::as_str)
                    .collect(),
                None => required_keys.iter().map(String::as_str).collect(),
            };
            let ok = found.is_some() && missing.is_empty();
            let detail = if found.is_none() {
                "answer is not a JSON object".to_string()
            } else if missing.is_empty() {
                "answer is a JSON object with the required keys".to_string()
            } else {
                format!("JSON answer lacks: {}", missing.join(", "))
            };
            let keys = if required_keys.is_empty() {
                String::new()
            } else {
                format!(" with the keys {}", required_keys.join(", "))
            };
            (
                ok,
                detail,
                format!("Answer with a JSON object{keys}."),
                None,
                None,
            )
        }
        Check::ToolCalled { tool } => {
            let ok = ev.latest_output(tool).is_some();
            (
                ok,
                format!("`{tool}` was {}", if ok { "run" } else { "not run" }),
                format!("Run `{tool}` before you answer."),
                None,
                None,
            )
        }
        Check::ToolOutputMatches { tool, pattern } => match ev.latest_output(tool) {
            Some(out) => {
                let ok = regex(pattern).is_some_and(|r| r.is_match(out));
                (
                    ok,
                    format!(
                        "latest `{tool}` output {} `{pattern}`",
                        if ok { "matches" } else { "does not match" }
                    ),
                    format!("Run `{tool}` again until its output matches `{pattern}`."),
                    None,
                    None,
                )
            }
            None => (
                false,
                format!("`{tool}` was not run"),
                format!("Run `{tool}`; its output must match `{pattern}`."),
                None,
                None,
            ),
        },
        Check::Metric {
            source,
            pattern,
            target,
            direction,
        } => {
            let (text, label) = match source {
                MetricSource::Answer => (Some(ev.answer.as_str()), "the answer".to_string()),
                MetricSource::Tool { tool } => (ev.latest_output(tool), format!("`{tool}`")),
            };
            let value = text.and_then(|t| read_number(t, pattern));
            let ok = value.is_some_and(|v| reaches(v, *target, *direction));
            let want = match direction {
                Direction::AtLeast => format!("at least {target}"),
                Direction::AtMost => format!("at most {target}"),
            };
            let detail = match value {
                Some(v) => format!("{label} reports {v} (target {want})"),
                None => format!("no value found in {label} (target {want})"),
            };
            (
                ok,
                detail,
                format!(
                    "The value from {label} must be {want}; it is {}. Improve it and report it again.",
                    value.map_or_else(|| "missing".to_string(), |v| v.to_string())
                ),
                value,
                Some(*direction),
            )
        }
    };
    CheckOutcome {
        kind: kind_of(&spec.check).to_string(),
        passed,
        detail,
        feedback: (!passed).then(|| spec.note.clone().unwrap_or(feedback)),
        score,
        direction,
    }
}

/// Runs every check, in order.
#[must_use]
pub fn run_checks(specs: &[CheckSpec], ev: &Evidence) -> Vec<CheckOutcome> {
    specs.iter().map(|s| run_check(s, ev)).collect()
}

/// The checks declared by the skills this run may use (spec 018): the bot's allowed skills,
/// narrowed to the routine's when the run is a routine's. A skill that no longer loads adds none;
/// it already stopped the run in `prepare`.
pub async fn skill_checks(
    scope: &dyn uggla_store::OrgScope,
    run_id: uuid::Uuid,
    bot_id: uuid::Uuid,
) -> Result<Vec<uggla_skills::verify::CheckSpec>, uggla_agent_types::error::AgentError> {
    let routine = match scope.routines().get_fire_by_run(run_id).await? {
        Some(fire) => scope.routines().get(fire.routine_id).await?,
        None => None,
    };
    let only = routine.as_ref().map_or(&[][..], |r| r.skill_ids.as_slice());
    let mut out = Vec::new();
    for allow in scope.skills().list_bot_allowed_skills(bot_id).await? {
        if !only.is_empty() && !only.contains(&allow.skill_id) {
            continue;
        }
        if let Some(version) = scope.skills().get_version(allow.pinned_version_id).await?
            && let Ok(bundle) = uggla_skills::loader::stored_bundle(&version)
        {
            out.extend(bundle.manifest.checks);
        }
    }
    out.truncate(uggla_skills::verify::MAX_CHECKS * 2);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uggla_llm::ToolCall;

    fn spec(check: Check) -> CheckSpec {
        CheckSpec { check, note: None }
    }

    fn transcript() -> Vec<ChatMessage> {
        vec![
            ChatMessage {
                role: Role::Assistant,
                content: String::new(),
                tool_call_id: None,
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    name: "sandbox:run_tests".into(),
                    arguments_json: "{}".into(),
                }],
                images: Vec::new(),
            },
            ChatMessage {
                role: Role::Tool,
                content: "12 passed, 0 failed\nLighthouse score: 87".into(),
                tool_call_id: Some("c1".into()),
                tool_calls: vec![],
                images: Vec::new(),
            },
        ]
    }

    #[test]
    fn evidence_names_tool_outputs() {
        let ev = Evidence::from_transcript(&transcript(), "done");
        assert_eq!(ev.tool_outputs.len(), 1);
        assert_eq!(ev.tool_outputs[0].0, "sandbox:run_tests");
        assert!(ev.latest_output("run_tests").is_some());
    }

    #[test]
    fn answer_checks() {
        let ev = Evidence {
            answer: "Here is the PLAN.\n```json\n{\"steps\": 3}\n```".into(),
            tool_outputs: vec![],
        };
        assert!(
            run_check(
                &spec(Check::AnswerContains {
                    text: "plan".into()
                }),
                &ev
            )
            .passed
        );
        let no = run_check(
            &spec(Check::AnswerNotContains {
                text: "plan".into(),
            }),
            &ev,
        );
        assert!(!no.passed && no.feedback.is_some());
        assert!(
            run_check(
                &spec(Check::AnswerJson {
                    required_keys: vec!["steps".into()]
                }),
                &ev
            )
            .passed
        );
        assert!(
            !run_check(
                &spec(Check::AnswerJson {
                    required_keys: vec!["owner".into()]
                }),
                &ev
            )
            .passed
        );
        assert!(!run_check(&spec(Check::AnswerMaxChars { max: 5 }), &ev).passed);
    }

    #[test]
    fn tool_and_metric_checks() {
        let ev = Evidence::from_transcript(&transcript(), "score is 87");
        assert!(
            run_check(
                &spec(Check::ToolCalled {
                    tool: "run_tests".into()
                }),
                &ev
            )
            .passed
        );
        assert!(
            run_check(
                &spec(Check::ToolOutputMatches {
                    tool: "run_tests".into(),
                    pattern: r"\b0 failed".into()
                }),
                &ev
            )
            .passed
        );
        let metric = run_check(
            &spec(Check::Metric {
                source: MetricSource::Tool {
                    tool: "run_tests".into(),
                },
                pattern: r"Lighthouse score: (\d+)".into(),
                target: 90.0,
                direction: Direction::AtLeast,
            }),
            &ev,
        );
        assert!(!metric.passed);
        assert_eq!(metric.score, Some(87.0));
        let missing = run_check(
            &spec(Check::ToolCalled {
                tool: "deploy".into(),
            }),
            &ev,
        );
        assert_eq!(
            missing.feedback.as_deref(),
            Some("Run `deploy` before you answer.")
        );
    }

    #[test]
    fn a_note_replaces_the_feedback() {
        let ev = Evidence::default();
        let out = run_check(
            &CheckSpec {
                check: Check::ToolCalled { tool: "x".into() },
                note: Some("Start the dev server first.".into()),
            },
            &ev,
        );
        assert_eq!(out.feedback.as_deref(), Some("Start the dev server first."));
    }

    #[test]
    fn metric_direction() {
        assert!(reaches(5.0, 5.0, Direction::AtLeast));
        assert!(reaches(4.0, 5.0, Direction::AtMost));
        assert!(better(3.0, 4.0, Direction::AtMost));
        assert!(!better(3.0, 4.0, Direction::AtLeast));
    }
}
