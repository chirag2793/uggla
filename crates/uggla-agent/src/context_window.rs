//! Keeps each model request inside the model's context window.
//!
//! A run re-sends its whole history on every step. Old tool output is already shortened and long
//! conversations are summarised every so often, but nothing checked the total against the model's
//! limit, so a long run (or a small local model) could fail with "prompt too long" mid-task. This
//! estimates the size of a request and, when it would not fit, shortens it in steps that lose the
//! least first.
//!
//! The estimate is deliberately rough and errs high: about one token per three characters, which
//! over-counts English prose and is close for JSON and code. No provider tokenizer is called.

use uggla_llm::{ChatMessage, CompletionRequest, Role};

/// Used for a model this table doesn't know. Small on purpose: shortening a request too early is
/// cheaper than a run that fails because it sent too much.
pub const UNKNOWN_MODEL_WINDOW: usize = 32_000;

/// Roughly what a 1280x800 screenshot costs (Anthropic counts about 1,300 tokens for it), rounded
/// up for providers that count differently.
const TOKENS_PER_IMAGE: usize = 1_600;
/// Room left for the provider's own wrapping of messages and tools, and for estimate error.
const SAFETY_SHARE: f64 = 0.10;
/// Output reserved when the request sets no `max_tokens`.
const DEFAULT_OUTPUT_RESERVE: usize = 4_096;

const TRIMMED_NOTE: &str = "[shortened to fit the model's context window";

/// The context window of a model, in tokens, by its name. Covers the models this project
/// recommends; anything else gets [`UNKNOWN_MODEL_WINDOW`] unless the bot sets its own.
#[must_use]
pub fn model_window(model: &str) -> usize {
    let m = model.trim().to_ascii_lowercase();
    let m = m.as_str();
    // Claude: 1M from the 4.6 models on; the older ones have 200k.
    const CLAUDE_200K: [&str; 8] = [
        "claude-haiku-4-5",
        "claude-sonnet-4-5",
        "claude-sonnet-4-0",
        "claude-sonnet-4-2",
        "claude-opus-4-5",
        "claude-opus-4-1",
        "claude-opus-4-0",
        "claude-3",
    ];
    if m.starts_with("claude-") {
        return if CLAUDE_200K.iter().any(|p| m.starts_with(p)) {
            200_000
        } else {
            1_000_000
        };
    }
    if m.starts_with("gpt-6.2-sol") || m.starts_with("gpt-5.5") || m.starts_with("gpt-4.1") {
        return 1_000_000;
    }
    if m.starts_with("gpt-6") || m.starts_with("gpt-5") {
        return 400_000;
    }
    if m.starts_with("gpt-4o") || m.starts_with("o3") || m.starts_with("o4") {
        return 128_000;
    }
    if m.starts_with("gemini-") {
        return 1_000_000;
    }
    if m.starts_with("deepseek-flash") || m.starts_with("deepseek-v4") {
        return 1_000_000;
    }
    if m.starts_with("deepseek-") {
        return 128_000;
    }
    UNKNOWN_MODEL_WINDOW
}

/// A bot's own context window, from its `context_window_tokens` setting, for a model the table
/// doesn't know (a local model, say). Values under 4,000 are ignored.
#[must_use]
pub fn bot_context_window(config: &serde_json::Value) -> Option<usize> {
    config
        .get("context_window_tokens")
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n >= 4_000)
}

/// The most a reply may take. A reasoning model's thinking counts too, and one that spends all of
/// it thinking says nothing.
const MAX_REPLY_TOKENS: usize = 16_384;
/// What a short side job (a summary, a check) may think on top of what it is to write.
const SIDE_JOB_THINKING: u32 = 4_096;

/// How many tokens a reply from `model` may take, thinking included. An eighth of the window, so
/// a small model keeps room for its input, and never more than the model allows: providers refuse
/// a request that asks for more.
#[must_use]
pub fn reply_limit(model: &str, window: usize) -> u32 {
    let m = model.trim().to_ascii_lowercase();
    let most = if m.starts_with("claude-3-5") || m == "deepseek-chat" {
        8_192
    } else if m.starts_with("claude-3-") && !m.starts_with("claude-3-7") {
        4_096
    } else {
        MAX_REPLY_TOKENS
    };
    u32::try_from((window / 8).max(2_048).min(most)).unwrap_or(2_048)
}

/// The limit for a side job that is to write at most `written` tokens.
#[must_use]
pub(crate) fn side_job_limit(model: &str, written: u32) -> u32 {
    reply_limit(model, model_window(model))
        .min(written.saturating_add(SIDE_JOB_THINKING))
        .max(written)
}

fn text_tokens(chars: usize) -> usize {
    chars.div_ceil(3)
}

fn message_tokens(m: &ChatMessage) -> usize {
    let calls: usize = m
        .tool_calls
        .iter()
        .map(|c| c.name.chars().count() + c.arguments_json.chars().count() + c.id.len())
        .sum();
    8 + text_tokens(m.content.chars().count() + calls) + m.images.len() * TOKENS_PER_IMAGE
}

/// A rough, high estimate of the tokens a request sends.
#[must_use]
pub fn estimate_tokens(req: &CompletionRequest) -> usize {
    let system = req.system.as_deref().map_or(0, |s| s.chars().count());
    let tools: usize = req
        .tools
        .iter()
        .map(|t| {
            t.name.chars().count()
                + t.description.chars().count()
                + t.input_schema.to_string().len()
        })
        .sum();
    text_tokens(system + tools) + req.messages.iter().map(message_tokens).sum::<usize>()
}

/// How many tokens of input fit, after the reply and a safety margin are set aside.
#[must_use]
pub fn input_budget(window: usize, max_tokens: Option<u32>) -> usize {
    let reserve = max_tokens.map_or(DEFAULT_OUTPUT_RESERVE, |n| n as usize);
    let margin = (window as f64 * SAFETY_SHARE) as usize;
    window.saturating_sub(reserve).saturating_sub(margin)
}

/// What fitting a request did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// It fitted as it was.
    Fits,
    /// It was shortened and now fits.
    Shortened { before: usize, after: usize },
    /// It was shortened as far as this goes and is still estimated too large. It is sent anyway:
    /// the estimate errs high, and the provider's own error is clearer than a guess.
    StillTooLarge { estimate: usize, budget: usize },
}

fn cut(text: &str, keep: usize) -> Option<String> {
    let total = text.chars().count();
    if total <= keep || text.contains(TRIMMED_NOTE) {
        return None;
    }
    let head: String = text.chars().take(keep).collect();
    Some(format!(
        "{head}\n{TRIMMED_NOTE}: {keep} of {total} characters kept]"
    ))
}

/// Shortens `req` until its estimate fits in `window`. The steps, in order, each tried only if
/// the request still doesn't fit:
///
/// 1. every tool output but the newest is cut to 200 characters;
/// 2. pictures are dropped, oldest first, with a note in their place;
/// 3. the newest tool output is cut to what is left of the budget;
/// 4. older user and assistant messages are cut to 300 characters, oldest first. The last user
///    message, the system prompt and the tools are never touched, and no message is removed, so
///    every tool call keeps its result.
pub fn fit_to_window(req: &mut CompletionRequest, window: usize) -> Fit {
    let budget = input_budget(window, req.max_tokens);
    let before = estimate_tokens(req);
    if before <= budget {
        return Fit::Fits;
    }
    let fits = |r: &CompletionRequest| estimate_tokens(r) <= budget;

    // 1. Older tool outputs.
    let tools: Vec<usize> = (0..req.messages.len())
        .filter(|&i| req.messages[i].role == Role::Tool)
        .collect();
    if let Some((_, older)) = tools.split_last() {
        for &i in older {
            if let Some(short) = cut(&req.messages[i].content, 200) {
                req.messages[i].content = short;
            }
            if fits(req) {
                return Fit::Shortened {
                    before,
                    after: estimate_tokens(req),
                };
            }
        }
    }

    // 2. Pictures, oldest first.
    for i in 0..req.messages.len() {
        if !req.messages[i].images.is_empty() {
            uggla_llm::strip_images(
                &mut req.messages[i..=i],
                "[a screenshot was left out to fit the model's context window]",
            );
            if fits(req) {
                req.enable_vision = req.has_images() && req.enable_vision;
                return Fit::Shortened {
                    before,
                    after: estimate_tokens(req),
                };
            }
        }
    }
    req.enable_vision = req.has_images() && req.enable_vision;

    // 3. The newest tool output, to whatever room is left (at least 500 characters).
    if let Some(&last) = tools.last() {
        let others = estimate_tokens(req) - message_tokens(&req.messages[last]);
        let room_chars = budget.saturating_sub(others).saturating_mul(3).max(500);
        if let Some(short) = cut(&req.messages[last].content, room_chars) {
            req.messages[last].content = short;
        }
        if fits(req) {
            return Fit::Shortened {
                before,
                after: estimate_tokens(req),
            };
        }
    }

    // 4. Older conversation text, oldest first, keeping the last user message whole.
    let last_user = req.messages.iter().rposition(|m| m.role == Role::User);
    for i in 0..req.messages.len() {
        if Some(i) == last_user || req.messages[i].role == Role::Tool {
            continue;
        }
        if let Some(short) = cut(&req.messages[i].content, 300) {
            req.messages[i].content = short;
        }
        if fits(req) {
            return Fit::Shortened {
                before,
                after: estimate_tokens(req),
            };
        }
    }

    let estimate = estimate_tokens(req);
    if estimate <= budget {
        Fit::Shortened {
            before,
            after: estimate,
        }
    } else {
        Fit::StillTooLarge { estimate, budget }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_has_room_to_think_but_never_more_than_the_model_allows() {
        let limit = |m: &str| reply_limit(m, model_window(m));
        assert_eq!(limit("deepseek-flash"), 16_384);
        assert_eq!(limit("claude-opus-5-6"), 16_384);
        assert_eq!(limit("claude-3-haiku-20240307"), 4_096);
        assert_eq!(limit("claude-3-5-sonnet-latest"), 8_192);
        assert_eq!(limit("deepseek-chat"), 8_192);
        assert!(limit("gpt-4o") <= 16_384);
        // A small local model keeps most of its window for what it reads.
        assert_eq!(limit("some-local-model"), 4_000);
        assert_eq!(reply_limit("some-local-model", 8_000), 2_048);
        assert_eq!(side_job_limit("deepseek-flash", 1_200), 5_296);
        assert_eq!(side_job_limit("some-local-model", 5_000), 5_000);
    }
    use uggla_llm::{ImagePart, ToolCall};

    fn msg(role: Role, content: String) -> ChatMessage {
        ChatMessage {
            role,
            content,
            tool_call_id: (role == Role::Tool).then(|| "c".into()),
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }

    fn request(messages: Vec<ChatMessage>) -> CompletionRequest {
        CompletionRequest {
            model: "local-model".into(),
            system: Some("You are a bot.".into()),
            messages,
            tools: Vec::new(),
            max_tokens: Some(2048),
            temperature: None,
            enable_vision: false,
        }
    }

    #[test]
    fn windows_for_known_and_unknown_models() {
        assert_eq!(model_window("claude-sonnet-5-5"), 1_000_000);
        assert_eq!(model_window("claude-haiku-4-5-20251001"), 200_000);
        assert_eq!(model_window("gpt-4o"), 128_000);
        assert_eq!(model_window("deepseek-chat"), 128_000);
        assert_eq!(model_window("llama3:8b"), UNKNOWN_MODEL_WINDOW);
        assert_eq!(
            bot_context_window(&serde_json::json!({"context_window_tokens": 8192})),
            Some(8192)
        );
        assert_eq!(
            bot_context_window(&serde_json::json!({"context_window_tokens": 10})),
            None
        );
    }

    #[test]
    fn a_request_that_fits_is_left_alone() {
        let mut req = request(vec![msg(Role::User, "hi".into())]);
        let copy = req.clone();
        assert_eq!(fit_to_window(&mut req, 32_000), Fit::Fits);
        assert_eq!(req, copy);
    }

    #[test]
    fn older_tool_output_goes_first_and_the_question_is_kept() {
        let question = "What does the log say?".to_string();
        let mut messages = vec![msg(Role::User, question.clone())];
        for _ in 0..6 {
            let mut call = msg(Role::Assistant, String::new());
            call.tool_calls = vec![ToolCall {
                id: "c".into(),
                name: "read_file".into(),
                arguments_json: "{}".into(),
            }];
            messages.push(call);
            messages.push(msg(Role::Tool, "x".repeat(12_000)));
        }
        let mut req = request(messages);
        let n = req.messages.len();
        let fit = fit_to_window(&mut req, 16_000);
        assert!(matches!(fit, Fit::Shortened { .. }), "{fit:?}");
        assert!(estimate_tokens(&req) <= input_budget(16_000, Some(2048)));
        assert_eq!(req.messages.len(), n, "no message is removed");
        assert_eq!(req.messages[0].content, question);
        assert!(req.messages[2].content.contains(TRIMMED_NOTE));
        assert!(
            req.messages[n - 1].content.chars().count() > 200,
            "the newest output keeps as much as fits"
        );
    }

    #[test]
    fn pictures_are_dropped_before_the_newest_output_is_cut() {
        let mut shot = msg(Role::Tool, "saved".into());
        shot.images = vec![
            ImagePart {
                media_type: "image/png".into(),
                data_base64: "AAAA".into(),
            };
            4
        ];
        let mut req = request(vec![msg(Role::User, "look".into()), shot]);
        req.enable_vision = true;
        let fit = fit_to_window(&mut req, 8_000);
        assert!(matches!(fit, Fit::Shortened { .. }), "{fit:?}");
        assert!(!req.has_images() && !req.enable_vision);
        assert!(req.messages[1].content.starts_with("saved"));
    }

    #[test]
    fn a_request_that_cannot_fit_is_reported() {
        let mut req = request(vec![msg(Role::User, "q".repeat(100_000))]);
        assert!(matches!(
            fit_to_window(&mut req, 8_000),
            Fit::StillTooLarge { .. }
        ));
        assert_eq!(
            req.messages[0].content.len(),
            100_000,
            "the question is never cut"
        );
    }
}
