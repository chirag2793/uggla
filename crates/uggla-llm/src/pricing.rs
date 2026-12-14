use serde::{Deserialize, Serialize};

use crate::error::LlmError;
use crate::types::ProviderKind;
use crate::usage::{FigureKind, LabelledFigure, TokenUsage};

const EMBEDDED_PRICING_V1: &str = include_str!("../pricing/v2026-12-14.json");

/// `-20251001`, `-2026-04-23`, `@20260101`, `:latest`, `-latest`: what providers add to a model
/// name for a dated snapshot or an alias of the same model.
fn is_snapshot_suffix(rest: &str) -> bool {
    let Some(tail) = rest.strip_prefix(['-', '@', ':']) else {
        return false;
    };
    if tail == "latest" {
        return true;
    }
    let lead = tail.chars().take_while(char::is_ascii_digit).count();
    lead >= 4 && tail.chars().all(|c| c.is_ascii_digit() || c == '-')
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceEntry {
    pub provider: ProviderKind,
    pub model: String,
    pub input_micro_eur_per_1k: i64,
    pub output_micro_eur_per_1k: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceTable {
    pub version: String,
    pub entries: Vec<PriceEntry>,
}

impl PriceTable {
    #[must_use]
    pub fn embedded_v1() -> Self {
        Self::from_json(EMBEDDED_PRICING_V1).expect("embedded pricing JSON is valid")
    }

    pub fn from_json(raw: &str) -> Result<Self, LlmError> {
        serde_json::from_str(raw)
            .map_err(|e| LlmError::InvalidConfig(format!("invalid pricing table JSON: {e}")))
    }

    /// The price for `model`: an exact match, or else the longest entry the model name extends
    /// with a dated snapshot or alias suffix (`claude-haiku-4-5-20251001`, `gpt-5.5-2026-04-23`,
    /// `model@20260101`, `model-latest`). A different model that only shares a prefix
    /// (`claude-sonnet-5` for `claude-sonnet-5-5`) never matches.
    #[must_use]
    pub fn entry_for(&self, provider: ProviderKind, model: &str) -> Option<&PriceEntry> {
        let same = |e: &&PriceEntry| e.provider == provider;
        if let Some(exact) = self.entries.iter().filter(same).find(|e| e.model == model) {
            return Some(exact);
        }
        self.entries
            .iter()
            .filter(same)
            .filter(|e| {
                model
                    .strip_prefix(e.model.as_str())
                    .is_some_and(is_snapshot_suffix)
            })
            .max_by_key(|e| e.model.len())
    }

    /// What `usage` would cost at the highest input and output prices listed for `provider`.
    /// Budgets charge this for a model with no price, so an unpriced model can't run free past a
    /// cap. `None` when the provider has no prices at all.
    #[must_use]
    pub fn worst_case_cost_micro_eur(
        &self,
        provider: ProviderKind,
        usage: &TokenUsage,
    ) -> Option<i64> {
        let ours = || self.entries.iter().filter(|e| e.provider == provider);
        let input = ours().map(|e| e.input_micro_eur_per_1k).max()?;
        let output = ours().map(|e| e.output_micro_eur_per_1k).max()?;
        let in_toks = i64::try_from(usage.input_tokens).ok()?;
        let out_toks = i64::try_from(usage.output_tokens).ok()?;
        in_toks
            .checked_mul(input)?
            .checked_add(out_toks.checked_mul(output)?)
            .map(|t| t / 1000)
    }

    #[must_use]
    pub fn estimate_cost_micro_eur(
        &self,
        provider: ProviderKind,
        model: &str,
        usage: &TokenUsage,
    ) -> Option<LabelledFigure> {
        let entry = self.entry_for(provider, model)?;

        let in_toks = i64::try_from(usage.input_tokens).ok()?;
        let out_toks = i64::try_from(usage.output_tokens).ok()?;
        let in_cost = in_toks.checked_mul(entry.input_micro_eur_per_1k)? / 1000;
        let out_cost = out_toks.checked_mul(entry.output_micro_eur_per_1k)? / 1000;
        let total = in_cost.checked_add(out_cost)?;

        Some(LabelledFigure {
            kind: FigureKind::Estimated,
            metric: "cost_micro_eur".into(),
            value: total,
            unit: "micro_eur".into(),
            price_table_version: Some(self.version.clone()),
        })
    }
}
