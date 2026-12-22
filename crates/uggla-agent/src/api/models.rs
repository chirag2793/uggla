//! The provider's model list and the default model.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use uggla_llm::ProviderKind;

use super::{ApiError, ApiState, GovernanceHandles, authenticate};

/// A provider's model list and when it was read.
pub type ModelCache = Option<(std::time::Instant, Vec<uggla_llm::ModelInfo>)>;

const MODEL_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(300);

#[derive(Serialize)]
pub struct ModelsView {
    pub provider: ProviderKind,
    pub models: Vec<uggla_llm::ModelInfo>,
    /// What a new bot should use: `UGGLA_LLM_MODEL` when set and the provider comes from the
    /// environment, else the provider's first model.
    pub default_model: Option<String>,
    /// The provider answered with a list. False when it cannot list models or could not be
    /// reached, in which case the person types a model id.
    pub detected: bool,
}

#[derive(Deserialize)]
pub(super) struct ModelsQuery {
    #[serde(default)]
    refresh: bool,
}

/// Puts the configured default first in the list when the provider's list leaves it out (DeepSeek
/// lists only some of the ids it accepts), so the model picker can show the model bots use.
fn with_default_model(
    mut models: Vec<uggla_llm::ModelInfo>,
    default_model: Option<&str>,
) -> Vec<uggla_llm::ModelInfo> {
    if let Some(id) = default_model
        && !models.is_empty()
        && !models.iter().any(|m| m.id == id)
    {
        models.insert(
            0,
            uggla_llm::ModelInfo {
                id: id.to_string(),
                name: None,
            },
        );
    }
    models
}

/// The model a new bot starts with. `UGGLA_LLM_MODEL` names a model of the environment's
/// provider; once a provider is chosen in the app that model may not exist there, so the new
/// provider's own first model is used instead.
fn default_model_for(
    env_model: Option<&str>,
    chosen_in_app: bool,
    models: &[uggla_llm::ModelInfo],
) -> Option<String> {
    env_model
        .map(str::trim)
        .filter(|m| !m.is_empty() && !chosen_in_app)
        .map(str::to_string)
        .or_else(|| models.first().map(|m| m.id.clone()))
}

pub(super) async fn list_models_handler(
    State(state): State<ApiState>,
    Extension(gov): Extension<Arc<GovernanceHandles>>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<ModelsQuery>,
) -> Result<Json<ModelsView>, ApiError> {
    let (_principal, _scope) = authenticate(&state, &headers).await?;
    let cached = {
        let guard = gov.model_cache.lock().await;
        guard
            .as_ref()
            .filter(|(at, _)| !q.refresh && at.elapsed() < MODEL_CACHE_TTL)
            .map(|(_, models)| models.clone())
    };
    let models = match cached {
        Some(models) => models,
        None => match state.provider.list_models().await {
            Ok(models) => {
                *gov.model_cache.lock().await = Some((std::time::Instant::now(), models.clone()));
                models
            }
            // Not being able to list is not an error for the person: they can type an id.
            Err(_) => Vec::new(),
        },
    };
    let chosen_in_app = match &gov.model_settings {
        Some(settings) => settings.is_saved().await,
        None => false,
    };
    let env_model = std::env::var("UGGLA_LLM_MODEL").ok();
    let default_model = default_model_for(env_model.as_deref(), chosen_in_app, &models);
    let models = with_default_model(models, default_model.as_deref());
    Ok(Json(ModelsView {
        provider: state.provider.kind(),
        detected: !models.is_empty(),
        models,
        default_model,
    }))
}

#[cfg(test)]
mod with_default_model_tests {
    use super::{default_model_for, with_default_model};
    use uggla_llm::ModelInfo;

    fn info(id: &str) -> ModelInfo {
        ModelInfo {
            id: id.into(),
            name: None,
        }
    }

    #[test]
    fn adds_a_missing_default_first() {
        let out = with_default_model(vec![info("deepseek-flash")], Some("deepseek-chat"));
        let ids: Vec<_> = out.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["deepseek-chat", "deepseek-flash"]);
    }

    #[test]
    fn leaves_a_listed_default_and_an_empty_list_alone() {
        assert_eq!(
            with_default_model(vec![info("a"), info("b")], Some("b")).len(),
            2
        );
        // An empty list means listing failed; the picker then asks for a typed id.
        assert!(with_default_model(Vec::new(), Some("x")).is_empty());
    }

    #[test]
    fn the_environment_model_counts_only_for_the_environment_provider() {
        let local = [info("qwen3-coder"), info("llama-3.1")];
        // Provider from the environment: its configured model is the default.
        assert_eq!(
            default_model_for(Some("deepseek-flash"), false, &local).as_deref(),
            Some("deepseek-flash")
        );
        // A provider chosen in the app: the environment's model is ignored.
        assert_eq!(
            default_model_for(Some("deepseek-flash"), true, &local).as_deref(),
            Some("qwen3-coder")
        );
        // Unset or blank: the provider's first model.
        assert_eq!(
            default_model_for(Some("  "), false, &local).as_deref(),
            Some("qwen3-coder")
        );
        assert_eq!(default_model_for(None, false, &[]), None);
    }
}
