use http::HeaderMap;
use serde_json::json;
use uggla_llm::{FigureKind, PriceTable, ProviderKind, TokenUsage, limits_of, usage_from_response};

#[test]
fn pricing_table_loads_and_computes_estimated_micro_eur() {
    let table = PriceTable::embedded_v1();
    assert_eq!(table.version, "2026-12-14.v1");

    let usage = TokenUsage {
        input_tokens: 1_000,
        output_tokens: 500,
        cached_tokens: None,
    };
    let est = table
        .estimate_cost_micro_eur(ProviderKind::OpenAi, "gpt-4o", &usage)
        .expect("gpt-4o price entry exists");
    assert_eq!(est.kind, FigureKind::Estimated);
    assert_eq!(est.unit, "micro_eur");
    assert_eq!(est.price_table_version.as_deref(), Some("2026-12-14.v1"));
    // 1000 * 2300 / 1000 + 500 * 9200 / 1000 = 2300 + 4600 = 6900
    assert_eq!(est.value, 6_900);

    // Unknown model returns None rather than inventing zero or wrong figure
    assert!(
        table
            .estimate_cost_micro_eur(ProviderKind::OpenAi, "unknown-model-xyz", &usage)
            .is_none()
    );
}

#[test]
fn usage_and_limits_preserve_100_percent_figure_labels() {
    let table = PriceTable::embedded_v1();
    let reported = json!({"input_tokens": 200, "output_tokens": 100});
    let summary = usage_from_response(
        ProviderKind::Anthropic,
        "claude-sonnet-4-5",
        Some(&reported),
        TokenUsage {
            input_tokens: 200,
            output_tokens: 100,
            cached_tokens: Some(50),
        },
        &table,
    );

    assert!(!summary.figures.is_empty());
    assert!(
        summary
            .figures
            .iter()
            .any(|f| f.metric == "input_tokens" && f.kind == FigureKind::Computed)
    );
    assert!(
        summary
            .figures
            .iter()
            .any(|f| f.metric == "cost_micro_eur" && f.kind == FigureKind::Estimated)
    );
    assert_eq!(summary.cost_micro_eur, Some(1960));

    // Rate-limit headers become ProviderReported figures
    let mut headers = HeaderMap::new();
    headers.insert(
        "anthropic-ratelimit-requests-remaining",
        "42".parse().unwrap(),
    );
    headers.insert(
        "anthropic-ratelimit-tokens-remaining",
        "9000".parse().unwrap(),
    );
    headers.insert("x-ratelimit-remaining-requests", "19".parse().unwrap());

    let anth_limits = limits_of(ProviderKind::Anthropic, &headers);
    assert!(
        anth_limits
            .iter()
            .all(|f| f.kind == FigureKind::ProviderReported)
    );
    assert!(
        anth_limits
            .iter()
            .any(|f| f.metric == "requests_remaining" && f.value == 42)
    );
    assert!(
        anth_limits
            .iter()
            .any(|f| f.metric == "tokens_remaining" && f.value == 9000)
    );

    let oai_limits = limits_of(ProviderKind::OpenAi, &headers);
    assert!(
        oai_limits
            .iter()
            .all(|f| f.kind == FigureKind::ProviderReported)
    );
    assert!(
        oai_limits
            .iter()
            .any(|f| f.metric == "requests_remaining" && f.value == 19)
    );
}

#[test]
fn dated_snapshots_share_their_model_price_but_other_models_do_not() {
    let table = PriceTable::embedded_v1();
    let usage = TokenUsage {
        input_tokens: 1_000_000,
        output_tokens: 0,
        cached_tokens: None,
    };
    let cost = |provider, model: &str| {
        table
            .estimate_cost_micro_eur(provider, model, &usage)
            .map(|f| f.value)
    };
    assert_eq!(
        cost(ProviderKind::Anthropic, "claude-haiku-4-5-20251001"),
        cost(ProviderKind::Anthropic, "claude-haiku-4-5")
    );
    assert_eq!(
        cost(ProviderKind::OpenAi, "gpt-5.5-2026-04-23"),
        cost(ProviderKind::OpenAi, "gpt-5.5")
    );
    assert!(cost(ProviderKind::Anthropic, "claude-sonnet-5-5").is_some());
    // A different model that only starts the same way gets no price, rather than a wrong one.
    assert!(cost(ProviderKind::Anthropic, "claude-sonnet-5-5-preview").is_none());
    assert!(cost(ProviderKind::OpenAi, "gpt-6.2-sol-mini").is_none());
    // The same name on another provider is not priced from this one.
    assert!(cost(ProviderKind::DeepSeek, "gpt-6.2-sol").is_none());
}

#[test]
fn every_recommended_model_has_a_price() {
    let table = PriceTable::embedded_v1();
    let raw = include_str!("../config/recommended_models.json");
    let rec: serde_json::Value = serde_json::from_str(raw).unwrap();
    for (provider, models) in rec["recommended"].as_object().unwrap() {
        let kind: ProviderKind = serde_json::from_value(json!(provider)).unwrap();
        for model in models.as_array().unwrap() {
            let model = model.as_str().unwrap();
            assert!(
                table.entry_for(kind, model).is_some(),
                "{provider} {model} is recommended but has no price"
            );
        }
    }
}

#[test]
fn an_unpriced_model_is_charged_its_providers_highest_price_for_budgets() {
    let table = PriceTable::embedded_v1();
    let usage = TokenUsage {
        input_tokens: 1_000,
        output_tokens: 1_000,
        cached_tokens: None,
    };
    let worst = table
        .worst_case_cost_micro_eur(ProviderKind::Anthropic, &usage)
        .unwrap();
    let fable = table
        .estimate_cost_micro_eur(ProviderKind::Anthropic, "claude-fable-5-2", &usage)
        .unwrap()
        .value;
    assert!(worst >= fable);
    // A local model stays free.
    assert_eq!(
        table.worst_case_cost_micro_eur(ProviderKind::OpenAiCompat, &usage),
        Some(0)
    );
}

/// DeepSeek's pricing page no longer lists deepseek-reasoner, so the table has no figure for it that
/// can be checked against a source. Until it has one, a run on it is budgeted at DeepSeek's highest
/// listed price instead of a guess that may be low.
#[test]
fn deepseek_reasoner_is_budgeted_at_the_providers_highest_price_not_a_guess() {
    let table = PriceTable::embedded_v1();
    let usage = TokenUsage {
        input_tokens: 1_000,
        output_tokens: 1_000,
        cached_tokens: None,
    };
    assert!(
        table
            .estimate_cost_micro_eur(ProviderKind::DeepSeek, "deepseek-reasoner", &usage)
            .is_none(),
        "an unverified price must not be listed"
    );
    let worst = table
        .worst_case_cost_micro_eur(ProviderKind::DeepSeek, &usage)
        .expect("DeepSeek has listed prices");
    let pro = table
        .estimate_cost_micro_eur(ProviderKind::DeepSeek, "deepseek-v4-pro", &usage)
        .expect("deepseek-v4-pro is listed")
        .value;
    assert!(worst >= pro);
}
