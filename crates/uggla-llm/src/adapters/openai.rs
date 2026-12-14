use async_trait::async_trait;
use http::HeaderValue;
use secrecy::ExposeSecret;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uggla_core::ProviderZdrMetadata;

use crate::adapters::{
    AdapterConfig, build_openai_chat_request_body, openai_chat_usage_summary, post_sse_stream,
    tls13_http_client, validate_endpoint_url,
};
use crate::error::LlmError;
use crate::pricing::PriceTable;
use crate::types::{
    CompletionRequest, Delta, DeltaStream, FinishReason, LlmProvider, ProviderCapabilities,
    ProviderKind,
};
use crate::usage::{LabelledFigure, TokenUsage, UsageSummary, limits_of};

pub struct OpenAiAdapter {
    cfg: AdapterConfig,
    base_url: url::Url,
    client: reqwest::Client,
}

impl OpenAiAdapter {
    pub fn new(cfg: AdapterConfig) -> Result<Self, LlmError> {
        let base_url = validate_endpoint_url(&cfg.base_url, cfg.allow_insecure_localhost)?;
        let client = tls13_http_client()?;
        Ok(Self {
            cfg,
            base_url,
            client,
        })
    }
}

pub fn parse_openai_sse_data(data: &str) -> Result<Vec<Delta>, LlmError> {
    let trimmed = data.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return Ok(Vec::new());
    }
    let v: Value = serde_json::from_str(trimmed)
        .map_err(|e| LlmError::StreamParse(format!("openai json: {e}")))?;

    let mut out = Vec::new();
    if let Some(choices) = v.get("choices").and_then(|c| c.as_array()) {
        for choice in choices {
            if let Some(delta) = choice.get("delta") {
                if let Some(text) = delta.get("content").and_then(|c| c.as_str())
                    && !text.is_empty()
                {
                    out.push(Delta::Text(text.to_string()));
                }
                if let Some(tcs) = delta.get("tool_calls").and_then(|t| t.as_array()) {
                    for tc in tcs {
                        let index = tc.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                        let func = tc.get("function");
                        if let Some(id) = tc.get("id").and_then(|s| s.as_str()) {
                            let name = func
                                .and_then(|f| f.get("name"))
                                .and_then(|s| s.as_str())
                                .unwrap_or("")
                                .to_string();
                            out.push(Delta::ToolCallStart {
                                index,
                                id: id.to_string(),
                                name,
                            });
                        }
                        if let Some(args) = func
                            .and_then(|f| f.get("arguments"))
                            .and_then(|s| s.as_str())
                            && !args.is_empty()
                        {
                            out.push(Delta::ToolCallArgsDelta {
                                index,
                                json_fragment: args.to_string(),
                            });
                        }
                    }
                }
            }
            if let Some(reason) = choice.get("finish_reason").and_then(|r| r.as_str()) {
                let finish = match reason {
                    "tool_calls" | "function_call" => FinishReason::ToolUse,
                    "length" => FinishReason::Length,
                    _ => FinishReason::Stop,
                };
                out.push(Delta::Done(finish));
            }
        }
    }

    if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
        out.push(Delta::Usage(TokenUsage {
            input_tokens: u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
            output_tokens: u
                .get("completion_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0),
            cached_tokens: u.get("prompt_cache_hit_tokens").and_then(|x| x.as_u64()),
        }));
    }

    Ok(out)
}

#[async_trait]
impl LlmProvider for OpenAiAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAi
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider: ProviderKind::OpenAi,
            supports_streaming: true,
            supports_tools: true,
            supports_vision: true,
        }
    }

    fn metadata(&self) -> Option<&ProviderZdrMetadata> {
        self.cfg.zdr_metadata.as_ref()
    }

    async fn stream(
        &self,
        req: CompletionRequest,
        cancel: CancellationToken,
    ) -> Result<DeltaStream, LlmError> {
        req.validate(&self.capabilities())?;
        let key = self
            .cfg
            .api_key
            .as_ref()
            .ok_or_else(|| LlmError::InvalidConfig("openai requires api_key".into()))?;
        let mut headers = http::HeaderMap::new();
        headers.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", key.expose_secret()))
                .map_err(|e| LlmError::InvalidConfig(e.to_string()))?,
        );
        let url = format!(
            "{}/chat/completions",
            self.base_url.as_str().trim_end_matches('/')
        );
        post_sse_stream(
            &self.client,
            &url,
            headers,
            build_openai_chat_request_body(&req),
            cancel,
            |_, data| parse_openai_sse_data(data),
        )
        .await
    }

    fn usage_of(&self, response: &Value, model: &str, table: &PriceTable) -> UsageSummary {
        openai_chat_usage_summary(ProviderKind::OpenAi, response, model, table)
    }

    fn limits_of(&self, headers: &http::HeaderMap) -> Vec<LabelledFigure> {
        limits_of(ProviderKind::OpenAi, headers)
    }

    async fn list_models(&self) -> Result<Vec<crate::adapters::models::ModelInfo>, LlmError> {
        crate::adapters::models::fetch_models(
            &self.client,
            &self.cfg,
            &self.base_url,
            ProviderKind::OpenAi,
        )
        .await
    }
}
