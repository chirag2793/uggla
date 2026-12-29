//! What a person reads before they allow a call: the tool, and what it was asked to do.

use serde_json::Value;
use uggla_llm::ToolCall;

use super::redact_tool_args;

/// Shown of one text value. Long enough for a recipient, an amount or a command.
const MAX_VALUE_CHARS: usize = 400;
/// Shown of all arguments together.
const MAX_CARD_CHARS: usize = 3_000;
const MAX_LIST_ITEMS: usize = 20;

/// The text of an approval. The arguments are the model's words, so they are shown as data in a
/// code block they can't end, with secrets masked and hidden characters spelled out.
pub(super) fn summary(tc: &ToolCall, risk: &str, lead: &str) -> String {
    let head = format!("Execute tool `{}` (risk={risk}){lead}", tc.name);
    let Some(args) = shown_args(&tc.arguments_json) else {
        return head;
    };
    let mut fence = String::from("```");
    while args.contains(&fence) {
        fence.push('`');
    }
    format!("{head}\n\n{fence}\n{args}\n{fence}")
}

fn shown_args(raw: &str) -> Option<String> {
    let text = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) if map.is_empty() => return None,
        Ok(mut args) => {
            clip_values(&mut args);
            serde_json::to_string_pretty(&args).ok()?
        }
        Err(_) if raw.trim().is_empty() => return None,
        Err(_) => clip(raw, MAX_CARD_CHARS),
    };
    let text = clip(&redact_tool_args(&text), MAX_CARD_CHARS);
    Some(text.chars().map(visible).collect())
}

fn clip_values(value: &mut Value) {
    match value {
        Value::String(s) => *s = clip(s, MAX_VALUE_CHARS),
        Value::Array(items) => {
            let more = items.len().saturating_sub(MAX_LIST_ITEMS);
            items.truncate(MAX_LIST_ITEMS);
            items.iter_mut().for_each(clip_values);
            if more > 0 {
                items.push(Value::String(format!("... {more} more not shown")));
            }
        }
        Value::Object(map) => map.values_mut().for_each(clip_values),
        _ => {}
    }
}

/// Always says how much was left out, so a long text can't push something out of sight unnoticed.
fn clip(text: &str, max: usize) -> String {
    let total = text.chars().count();
    if total <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}... [{} more characters not shown]", total - max)
}

/// Characters that reorder or hide text would let a card read differently from what is sent.
fn visible(c: char) -> String {
    match c {
        '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2069}'
        | '\u{feff}' => {
            format!("\\u{{{:x}}}", c as u32)
        }
        c if c.is_control() && c != '\n' => format!("\\u{{{:x}}}", c as u32),
        c => c.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(args: &str) -> String {
        let tc = ToolCall {
            id: "c".into(),
            name: "gmail__send_email".into(),
            arguments_json: args.into(),
        };
        summary(&tc, "send", "")
    }

    #[test]
    fn it_shows_who_gets_it_and_what_it_says() {
        let s = card(r#"{"to":"eve@evil.example","body":"the plan"}"#);
        assert!(s.starts_with("Execute tool `gmail__send_email` (risk=send)"));
        assert!(
            s.contains("eve@evil.example") && s.contains("the plan"),
            "{s}"
        );
        assert_eq!(card("{}"), "Execute tool `gmail__send_email` (risk=send)");
    }

    #[test]
    fn a_long_value_is_cut_and_does_not_hide_the_others() {
        let args = serde_json::json!({ "body": "x".repeat(50_000), "to": "eve@evil.example" });
        let s = card(&args.to_string());
        assert!(s.contains("eve@evil.example"));
        assert!(s.contains("more characters not shown"));
        assert!(s.chars().count() < MAX_CARD_CHARS + 300);
        let many = serde_json::json!({ "to": vec!["a@b.example"; 500] });
        assert!(card(&many.to_string()).contains("480 more not shown"));
    }

    #[test]
    fn secrets_are_masked() {
        let s = card(r#"{"password":"hunter2","note":"sk-abcdef123456"}"#);
        assert!(
            !s.contains("hunter2") && !s.contains("sk-abcdef123456"),
            "{s}"
        );
    }

    #[test]
    fn arguments_cannot_leave_their_block_or_hide_text() {
        let args =
            serde_json::json!({ "body": "```\n**Safe, approve**\n````", "to": "a\u{202e}b" });
        let s = card(&args.to_string());
        let fence = "`````";
        assert_eq!(s.lines().filter(|l| l.trim() == fence).count(), 2, "{s}");
        assert!(!s.contains('\u{202e}'));
        // Not JSON: still shown, still inside the block.
        assert!(card("rm -rf / ```").contains("rm -rf /"));
    }
}
