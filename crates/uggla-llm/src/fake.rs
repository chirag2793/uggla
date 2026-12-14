use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::stream;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uggla_core::ProviderZdrMetadata;

use crate::error::LlmError;
use crate::pricing::PriceTable;
use crate::types::{
    CompletionRequest, Delta, DeltaStream, LlmProvider, ProviderCapabilities, ProviderKind,
};
use crate::usage::{LabelledFigure, TokenUsage, UsageSummary, usage_from_response};

#[derive(Debug, Clone)]
pub enum FakeResponse {
    Stream {
        deltas: Vec<Delta>,
        per_delta_delay: Duration,
    },
    FailBeforeStream(LlmError),
    FailMidStream {
        before_error: Vec<Delta>,
        error: LlmError,
    },
}

pub struct FakeProvider {
    kind: ProviderKind,
    metadata: Option<ProviderZdrMetadata>,
    capabilities: ProviderCapabilities,
    script: Mutex<VecDeque<FakeResponse>>,
    calls: Mutex<Vec<CompletionRequest>>,
    models: Vec<crate::adapters::models::ModelInfo>,
}

impl FakeProvider {
    #[must_use]
    pub fn new(metadata: Option<ProviderZdrMetadata>) -> Self {
        Self {
            kind: ProviderKind::Fake,
            metadata,
            capabilities: ProviderCapabilities {
                provider: ProviderKind::Fake,
                supports_streaming: true,
                supports_tools: true,
                supports_vision: false,
            },
            script: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
            models: Vec::new(),
        }
    }

    /// The models this provider reports when asked, as a real one would.
    #[must_use]
    pub fn with_models(mut self, ids: &[&str]) -> Self {
        self.models = ids
            .iter()
            .map(|id| crate::adapters::models::ModelInfo {
                id: (*id).to_string(),
                name: None,
            })
            .collect();
        self
    }

    /// Makes this provider accept pictures, like a model that can see.
    #[must_use]
    pub fn with_vision(mut self) -> Self {
        self.capabilities.supports_vision = true;
        self
    }

    #[must_use]
    pub fn with_kind(mut self, kind: ProviderKind) -> Self {
        self.kind = kind;
        self.capabilities.provider = kind;
        self
    }

    pub async fn push_response(&self, resp: FakeResponse) {
        self.script.lock().await.push_back(resp);
    }

    pub async fn recorded_calls(&self) -> Vec<CompletionRequest> {
        self.calls.lock().await.clone()
    }
}

#[async_trait]
impl LlmProvider for FakeProvider {
    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities.clone()
    }

    fn metadata(&self) -> Option<&ProviderZdrMetadata> {
        self.metadata.as_ref()
    }

    async fn stream(
        &self,
        req: CompletionRequest,
        cancel: CancellationToken,
    ) -> Result<DeltaStream, LlmError> {
        req.validate(&self.capabilities)?;
        self.calls.lock().await.push(req);

        let next = self
            .script
            .lock()
            .await
            .pop_front()
            .ok_or_else(|| LlmError::InvalidConfig("no fake response scripted".into()))?;

        match next {
            FakeResponse::FailBeforeStream(err) => Err(err),
            FakeResponse::FailMidStream {
                before_error,
                error,
            } => {
                let mut items: Vec<Result<Delta, LlmError>> =
                    before_error.into_iter().map(Ok).collect();
                items.push(Err(error));
                Ok(Box::pin(stream::iter(items)))
            }
            FakeResponse::Stream {
                deltas,
                per_delta_delay,
            } => {
                let s = stream::unfold(
                    (deltas.into_iter(), cancel, false),
                    move |(mut iter, cancel, done)| async move {
                        if done {
                            return None;
                        }
                        if cancel.is_cancelled() {
                            return Some((Err(LlmError::Cancelled), (iter, cancel, true)));
                        }
                        let item = iter.next()?;
                        if !per_delta_delay.is_zero() {
                            tokio::select! {
                                _ = cancel.cancelled() => {
                                    return Some((Err(LlmError::Cancelled), (iter, cancel, true)));
                                }
                                _ = tokio::time::sleep(per_delta_delay) => {}
                            }
                        }
                        if cancel.is_cancelled() {
                            Some((Err(LlmError::Cancelled), (iter, cancel, true)))
                        } else {
                            Some((Ok(item), (iter, cancel, false)))
                        }
                    },
                );
                Ok(Box::pin(s))
            }
        }
    }

    fn usage_of(
        &self,
        response: &serde_json::Value,
        model: &str,
        table: &PriceTable,
    ) -> UsageSummary {
        let computed = TokenUsage {
            input_tokens: response
                .get("input_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            output_tokens: response
                .get("output_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            cached_tokens: response.get("cached_tokens").and_then(|v| v.as_u64()),
        };
        usage_from_response(self.kind, model, Some(response), computed, table)
    }

    fn limits_of(&self, _headers: &http::HeaderMap) -> Vec<LabelledFigure> {
        Vec::new()
    }

    async fn list_models(
        &self,
    ) -> Result<Vec<crate::adapters::models::ModelInfo>, crate::error::LlmError> {
        Ok(self.models.clone())
    }
}

#[must_use]
pub fn shared_fake(metadata: Option<ProviderZdrMetadata>) -> Arc<FakeProvider> {
    Arc::new(FakeProvider::new(metadata))
}
