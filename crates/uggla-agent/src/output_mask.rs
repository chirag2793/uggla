//! The mask put on everything a model or a harness says before it is shown or stored.

use uggla_redactor::stream::StreamMask;

/// Settings that hold a key this server or a harness it starts was given.
const KEY_SETTINGS: [&str; 9] = [
    "UGGLA_LLM_API_KEY",
    "UGGLA_LLM_EXTRA_API_KEYS",
    "UGGLA_LLM_BACKUP_API_KEY",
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
    StreamMask::new(
        KEY_SETTINGS
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            // One setting may hold several keys.
            .flat_map(|v| {
                v.split([',', '\n'])
                    .map(|k| k.trim().to_string())
                    .collect::<Vec<_>>()
            })
            .filter(|k| !k.is_empty()),
    )
}

/// `text` as it may be shown.
pub(crate) fn masked(text: &str) -> String {
    let mut mask = new();
    mask.push(text) + &mask.finish()
}

/// Whether `text` holds something the mask would hide.
pub(crate) fn masks(text: &str) -> bool {
    masked(text) != text
}
