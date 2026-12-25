//! The mask put on everything a model or a harness says before it is shown or stored.

use uggla_redactor::stream::StreamMask;

/// Settings that hold a key this server or a harness it starts was given.
const KEY_SETTINGS: [&str; 7] = [
    "UGGLA_LLM_API_KEY",
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "GEMINI_API_KEY",
    "UGGLA_SLACK_BOT_TOKEN",
    "UGGLA_TELEGRAM_BOT_TOKEN",
];

/// A mask that hides API keys by their shape, and this server's own keys whatever their shape.
#[must_use]
pub(crate) fn new() -> StreamMask {
    StreamMask::new(KEY_SETTINGS.iter().filter_map(|k| std::env::var(k).ok()))
}
