//! What a turn used: tokens, and the cost the harness reports.
//!
//! Harnesses report in several ways at once. The running total of a session (`cumulativeUsage` and
//! `cost`) counts everything, helpers included, so a turn is what it grew by. Without a total, a
//! figure for the turn counts (Antigravity's `turnUsage`, or `usage` in the answer to the prompt).
//! Each turn is counted from one of them, never from two.

use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Tokens {
    /// With the ones read from or written to the cache.
    input: u64,
    output: u64,
    /// Read from the cache.
    cached: u64,
}

impl Tokens {
    fn plus(self, other: Self) -> Self {
        Self {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cached: self.cached.saturating_add(other.cached),
        }
    }

    /// How much more this total is than `before`. A smaller one was started anew.
    fn since(self, before: Self) -> Self {
        let grown = || {
            Some(Self {
                input: self.input.checked_sub(before.input)?,
                output: self.output.checked_sub(before.output)?,
                cached: self.cached.checked_sub(before.cached)?,
            })
        };
        grown().unwrap_or(self)
    }

    fn read(v: &Value) -> Option<Self> {
        let get = |names: &[&str]| names.iter().find_map(|n| v.get(n).and_then(Value::as_u64));
        let input = get(&["inputTokens", "input_tokens", "promptTokenCount"]);
        let output = get(&["outputTokens", "output_tokens", "candidatesTokenCount"]);
        if input.is_none() && output.is_none() {
            return None;
        }
        let cached = get(&[
            "cachedReadTokens",
            "cachedInputTokens",
            "cache_read_input_tokens",
            "cachedContentTokenCount",
        ])
        .unwrap_or(0);
        let written = get(&["cachedWriteTokens", "cache_creation_input_tokens"]).unwrap_or(0);
        let thought = get(&["thoughtTokens", "thoughtsTokenCount"]).unwrap_or(0);
        let mut t = Self {
            input: input.unwrap_or(0),
            output: output.unwrap_or(0),
            cached,
        };
        // Some count the cached and the thinking tokens inside the others, some beside them. The
        // total tells which.
        let beside = get(&["totalTokens", "total_tokens", "totalTokenCount"])
            .unwrap_or(0)
            .saturating_sub(t.input.saturating_add(t.output));
        let in_cache = cached.saturating_add(written);
        if beside > 0 {
            if beside == in_cache || beside == in_cache.saturating_add(thought) {
                t.input = t.input.saturating_add(in_cache);
            }
            if beside == thought || beside == in_cache.saturating_add(thought) {
                t.output = t.output.saturating_add(thought);
            }
        }
        Some(t)
    }
}

/// What one turn used, as the harness reported it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    /// In millionths of `currency`.
    pub cost_micro: Option<i64>,
    pub currency: Option<String>,
    pub model: Option<String>,
}

/// Keeps what a program has reported and which of it is counted.
#[derive(Debug, Default)]
pub(crate) struct Ledger {
    /// The session's running total, if it was reported since the last count.
    total: Option<Tokens>,
    counted: Tokens,
    /// What the prompt in progress used, if there is a figure for it.
    turn: Option<Tokens>,
    /// The same for the prompts before it that are not counted yet: a turn may take several.
    earlier: Option<Tokens>,
    /// The session's running cost, if it was reported since the last count.
    cost: Option<(i64, String)>,
    cost_counted: i64,
    model: Option<String>,
}

impl Ledger {
    pub(crate) fn set_model(&mut self, model: Option<String>) {
        if model.is_some() {
            self.model = model;
        }
    }

    /// A new prompt begins: figures from now on are its own.
    pub(crate) fn prompt_begins(&mut self) {
        if let Some(turn) = self.turn.take() {
            self.earlier = Some(self.earlier.unwrap_or_default().plus(turn));
        }
    }

    /// Reads a `session/update`, whatever kind it is.
    pub(crate) fn update(&mut self, update: &Value) {
        self.turn_usage(update);
        if update.get("sessionUpdate").and_then(Value::as_str) != Some("usage_update") {
            return;
        }
        if let Some(total) = update.get("cumulativeUsage").and_then(Tokens::read) {
            self.total = Some(total);
        }
        if let Some(cost) = update.get("cost")
            && let Some(amount) = cost.get("amount").and_then(Value::as_f64)
            && amount.is_finite()
            && (0.0..1e9).contains(&amount)
        {
            let currency = cost.get("currency").and_then(Value::as_str);
            #[allow(clippy::cast_possible_truncation)]
            let micro = (amount * 1e6).round() as i64;
            self.cost = Some((micro, currency.unwrap_or("USD").chars().take(12).collect()));
        }
        let model = update.pointer("/_meta/_claude~1model");
        self.set_model(model.and_then(Value::as_str).map(str::to_string));
    }

    /// Reads the answer to a prompt.
    pub(crate) fn answer(&mut self, answer: &Value) {
        self.turn_usage(answer);
        if self.turn.is_none() {
            self.turn = answer.get("usage").and_then(Tokens::read);
        }
    }

    fn turn_usage(&mut self, v: &Value) {
        if let Some(turn) = v.pointer("/_meta/antigravity/turnUsage")
            && let Some(tokens) = Tokens::read(turn)
        {
            self.turn = Some(tokens);
        }
    }

    /// What was used since the last call, counted once.
    pub(crate) fn take(&mut self) -> Option<TurnUsage> {
        self.prompt_begins();
        let turn = self.earlier.take();
        let tokens = if let Some(total) = self.total.take() {
            let grown = total.since(self.counted);
            self.counted = total;
            Some(grown)
        } else {
            // A later total includes this turn too.
            if let Some(t) = turn {
                self.counted = self.counted.plus(t);
            }
            turn
        };
        let cost = self.cost.take().map(|(total, currency)| {
            let grown = total - self.cost_counted;
            self.cost_counted = total;
            (if grown < 0 { total } else { grown }, currency)
        });
        if tokens.is_none_or(|t| t == Tokens::default())
            && cost.as_ref().is_none_or(|(c, _)| *c == 0)
        {
            return None;
        }
        let tokens = tokens.unwrap_or_default();
        let (cost_micro, currency) = cost.unzip();
        Some(TurnUsage {
            input_tokens: tokens.input,
            output_tokens: tokens.output,
            cached_tokens: tokens.cached,
            cost_micro,
            currency,
            model: self.model.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn total(input: u64, output: u64, cached: u64, cost: f64) -> Value {
        json!({ "sessionUpdate": "usage_update", "used": 1, "size": 2,
                "cost": { "amount": cost, "currency": "USD" },
                "cumulativeUsage": { "inputTokens": input, "outputTokens": output,
                                     "cachedReadTokens": cached, "cachedWriteTokens": 0,
                                     "totalTokens": input + output },
                "_meta": { "_claude/model": "claude-x" } })
    }

    fn figures(u: Option<TurnUsage>) -> Option<(u64, u64, u64, Option<i64>)> {
        u.map(|u| {
            (
                u.input_tokens,
                u.output_tokens,
                u.cached_tokens,
                u.cost_micro,
            )
        })
    }

    #[test]
    fn a_running_total_is_counted_once_per_turn() {
        let mut l = Ledger::default();
        // Two reports in one turn, and the same turn again in the answer.
        l.update(&total(60, 5, 10, 0.01));
        l.update(&total(100, 10, 40, 0.0125));
        l.answer(
            &json!({ "usage": { "inputTokens": 60, "outputTokens": 10, "totalTokens": 110,
                                     "cachedReadTokens": 40, "cachedWriteTokens": 0 } }),
        );
        let first = l.take().unwrap();
        assert_eq!(first.model.as_deref(), Some("claude-x"));
        assert_eq!(first.currency.as_deref(), Some("USD"));
        assert_eq!(figures(Some(first)), Some((100, 10, 40, Some(12_500))));
        assert_eq!(l.take(), None, "nothing new");
        l.update(&total(130, 12, 50, 0.02));
        assert_eq!(figures(l.take()), Some((30, 2, 10, Some(7_500))));
        // The agent began its total anew.
        l.update(&total(7, 1, 0, 0.001));
        assert_eq!(figures(l.take()), Some((7, 1, 0, Some(1_000))));
    }

    #[test]
    fn a_turn_without_a_total_is_not_counted_again_when_the_total_comes() {
        let mut l = Ledger::default();
        l.answer(
            &json!({ "usage": { "inputTokens": 5, "outputTokens": 3, "totalTokens": 28,
                                     "cachedReadTokens": 20, "cachedWriteTokens": 0 } }),
        );
        assert_eq!(figures(l.take()), Some((25, 3, 20, None)));
        l.update(&total(35, 4, 21, 0.5));
        assert_eq!(figures(l.take()), Some((10, 1, 1, Some(500_000))));
    }

    #[test]
    fn antigravitys_figure_for_a_turn_is_read_wherever_it_comes() {
        let meta = |i, o| {
            json!({ "antigravity": { "turnUsage": {
            "promptTokenCount": i, "candidatesTokenCount": o, "thoughtsTokenCount": 4,
            "cachedContentTokenCount": 2, "totalTokenCount": i + o + 4 } } })
        };
        let mut l = Ledger::default();
        l.update(&json!({ "sessionUpdate": "agent_message_chunk", "_meta": meta(10, 1) }));
        // The later figure is of the same turn, so it takes the place of the first.
        l.answer(&json!({ "stopReason": "end_turn", "_meta": meta(12, 6),
                          "usage": { "inputTokens": 99, "outputTokens": 99 } }));
        assert_eq!(figures(l.take()), Some((12, 10, 2, None)));
        l.update(&json!({ "sessionUpdate": "usage_update", "used": 5, "size": 9 }));
        assert_eq!(l.take(), None, "only how full the context is");
    }

    #[test]
    fn several_prompts_of_one_turn_are_added_up() {
        let mut l = Ledger::default();
        for _ in 0..2 {
            l.prompt_begins();
            l.answer(&json!({ "usage": { "inputTokens": 5, "outputTokens": 3 } }));
        }
        assert_eq!(figures(l.take()), Some((10, 6, 0, None)));
        assert_eq!(l.take(), None);
    }

    #[test]
    fn a_cost_nobody_could_run_up_is_not_believed() {
        let mut l = Ledger::default();
        for amount in [json!(-1.0), json!(1e300), json!("7")] {
            l.update(&json!({ "sessionUpdate": "usage_update", "cost": { "amount": amount } }));
        }
        assert_eq!(l.take(), None);
    }
}
