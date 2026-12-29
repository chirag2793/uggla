//! A question the bot puts to the person, with answers they can pick. The run does not stop and
//! wait: the bot is told to end its turn, and the person's answer arrives as their next message
//! like any other. The app shows the question from the tool's own arguments as buttons.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use uggla_llm::{ToolCall, ToolDefinition};

use crate::agent_loop::{ToolExecutor, ToolOutput};
use uggla_agent_types::error::AgentError;

pub const ASK_USER_TOOL: &str = "ask_user";

const MAX_QUESTION_CHARS: usize = 500;
const MAX_OPTIONS: usize = 6;
const MAX_OPTION_CHARS: usize = 80;

/// A question and its choices, cleaned up. `None` if there is no question.
pub struct Question {
    pub text: String,
    pub options: Vec<String>,
}

pub fn parse_question(args: &Value) -> Option<Question> {
    let text: String = args
        .get("question")?
        .as_str()?
        .trim()
        .chars()
        .take(MAX_QUESTION_CHARS)
        .collect();
    if text.is_empty() {
        return None;
    }
    let mut options: Vec<String> = Vec::new();
    for option in args
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let option: String = option.trim().chars().take(MAX_OPTION_CHARS).collect();
        if !option.is_empty() && !options.contains(&option) {
            options.push(option);
        }
        if options.len() == MAX_OPTIONS {
            break;
        }
    }
    Some(Question { text, options })
}

/// Adds `ask_user` to every tool set it wraps.
pub struct AskUserTools {
    pub inner: Arc<dyn ToolExecutor>,
}

#[async_trait]
impl ToolExecutor for AskUserTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut defs = self.inner.definitions();
        defs.push(ToolDefinition {
            name: ASK_USER_TOOL.into(),
            description: "Ask the person a question when you need their decision and cannot \
                          reasonably guess, for example which of several files to use. Give up \
                          to six short `options` they can pick, or none for a free answer. The \
                          question is shown to them; END YOUR TURN afterwards and wait. Their \
                          answer arrives as their next message. Do not use it for things you can \
                          find out yourself."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "question": { "type": "string", "maxLength": MAX_QUESTION_CHARS },
                    "options": {
                        "type": "array",
                        "maxItems": MAX_OPTIONS,
                        "items": { "type": "string", "maxLength": MAX_OPTION_CHARS }
                    }
                },
                "required": ["question"]
            }),
        });
        defs
    }

    fn is_idempotent(&self, tool_name: &str) -> bool {
        tool_name == ASK_USER_TOOL || self.inner.is_idempotent(tool_name)
    }

    async fn execute(
        &self,
        call: &ToolCall,
        idempotency_key: &str,
    ) -> Result<ToolOutput, AgentError> {
        if call.name != ASK_USER_TOOL {
            return self.inner.execute(call, idempotency_key).await;
        }
        let args = serde_json::from_str::<Value>(&call.arguments_json).unwrap_or(Value::Null);
        let (summary, ok) = match parse_question(&args) {
            Some(q) => (
                format!(
                    "Question shown to the person: \"{}\"{} Stop now and wait; their answer will \
                     be their next message. Do not guess or carry on without it.",
                    q.text,
                    if q.options.is_empty() {
                        String::new()
                    } else {
                        format!(" (choices: {})", q.options.join(" / "))
                    }
                ),
                true,
            ),
            None => ("Not asked: give the `question`.".into(), false),
        };
        Ok(ToolOutput {
            summary,
            raw_json: json!({ "ok": ok }),
            idempotent: true,
            tainted: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_cleaned_and_bounded() {
        let args = json!({
            "question": "  Which file?  ",
            "options": ["a.csv", " a.csv ", "", "b.csv", 3, "c", "d", "e", "f", "g"]
        });
        let q = parse_question(&args).unwrap();
        assert_eq!(q.text, "Which file?");
        assert_eq!(
            q.options,
            ["a.csv", "b.csv", "c", "d", "e", "f"],
            "no duplicates, at most six"
        );
        assert!(parse_question(&json!({"question": "   "})).is_none());
        assert!(parse_question(&json!({})).is_none());
        let long = "x".repeat(900);
        assert_eq!(
            parse_question(&json!({"question": long}))
                .unwrap()
                .text
                .chars()
                .count(),
            MAX_QUESTION_CHARS
        );
    }
}
