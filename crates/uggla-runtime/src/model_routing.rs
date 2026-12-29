//! Which model does which job. Tasks use the bot's model; housekeeping
//! that only condenses text (the rolling conversation summary) can use a cheaper, faster model
//! from the same provider, set per bot (`fast_model` in its settings) or for the server (`UGGLA_FAST_MODEL`). Staying on one provider keeps the
//! residency and zero-retention checks that were made for it valid.

/// The model that writes conversation summaries: the bot's own cheaper model if it has one, else
/// the server's (`UGGLA_FAST_MODEL`), else the bot's task model. Tasks never go through this;
/// they always use the bot's model.
#[must_use]
pub fn summary_model<'a>(
    task_model: &'a str,
    bot_fast: Option<&'a str>,
    server_fast: Option<&'a str>,
) -> &'a str {
    [bot_fast, server_fast]
        .into_iter()
        .flatten()
        .find(|m| !m.trim().is_empty())
        .unwrap_or(task_model)
}

/// The model for one step of a run. A step that follows a tool result uses the bot's
/// `tool_followup_model` if it has one; every other step uses the bot's own model.
#[must_use]
pub fn step_model<'a>(
    task_model: &'a str,
    followup: Option<&'a str>,
    after_tool_result: bool,
) -> &'a str {
    if after_tool_result {
        followup
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(task_model)
    } else {
        task_model
    }
}

/// A bot's cheaper model for steps after a tool result, from its `tool_followup_model` setting.
#[must_use]
pub fn bot_followup_model(config: &serde_json::Value) -> Option<String> {
    config
        .get("tool_followup_model")
        .and_then(serde_json::Value::as_str)
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
}

/// Whether a bot shows its desktop screenshots to the model, from its `screenshots_to_model`
/// setting. Off unless set to `true`.
#[must_use]
pub fn bot_screenshots_to_model(config: &serde_json::Value) -> bool {
    config
        .get("screenshots_to_model")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// A bot's own cheaper model, from its `fast_model` setting.
#[must_use]
pub fn bot_fast_model(config: &serde_json::Value) -> Option<String> {
    config
        .get("fast_model")
        .and_then(serde_json::Value::as_str)
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
}

/// The cheaper model from the environment, if one is set.
#[must_use]
pub fn fast_model_from_env() -> Option<String> {
    std::env::var("UGGLA_FAST_MODEL")
        .ok()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
}

/// The model a bot is set to use.
pub fn bot_model(bot: &uggla_store::BotRecord) -> Option<String> {
    bot.config
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bots_own_fast_model_wins_over_the_servers_which_wins_over_the_task_model() {
        assert_eq!(summary_model("big", Some("bot"), Some("srv")), "bot");
        assert_eq!(summary_model("big", None, Some("srv")), "srv");
        assert_eq!(summary_model("big", None, None), "big");
        assert_eq!(summary_model("big", Some("  "), Some("srv")), "srv");
        assert_eq!(summary_model("big", Some(""), Some(" ")), "big");
    }

    #[test]
    fn only_a_step_after_a_tool_result_uses_the_followup_model() {
        assert_eq!(step_model("big", Some("small"), true), "small");
        assert_eq!(step_model("big", Some("small"), false), "big");
        assert_eq!(step_model("big", None, true), "big");
        assert_eq!(step_model("big", Some("  "), true), "big");
        assert_eq!(
            bot_followup_model(&serde_json::json!({"tool_followup_model": " m "})),
            Some("m".into())
        );
        assert_eq!(
            bot_followup_model(&serde_json::json!({"fast_model": "m"})),
            None
        );
    }

    #[test]
    fn a_bots_fast_model_is_read_from_its_config() {
        assert_eq!(
            bot_fast_model(&serde_json::json!({"model": "m", "fast_model": " small "})),
            Some("small".into())
        );
        assert_eq!(bot_fast_model(&serde_json::json!({"model": "m"})), None);
        assert_eq!(bot_fast_model(&serde_json::json!({"fast_model": 3})), None);
    }

    #[test]
    fn screenshots_reach_the_model_only_when_the_bot_says_so() {
        use serde_json::json;
        assert!(!bot_screenshots_to_model(&json!({})));
        assert!(!bot_screenshots_to_model(
            &json!({"screenshots_to_model": "yes"})
        ));
        assert!(bot_screenshots_to_model(
            &json!({"screenshots_to_model": true})
        ));
    }
}
