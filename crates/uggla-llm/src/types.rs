use std::pin::Pin;

use async_trait::async_trait;
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uggla_core::ProviderZdrMetadata;

use crate::error::LlmError;
use crate::pricing::PriceTable;
use crate::usage::{LabelledFigure, TokenUsage, UsageSummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
    Gemini,
    #[serde(rename = "deepseek")]
    DeepSeek,
    #[serde(rename = "openai_compat")]
    OpenAiCompat,
    Fake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments_json: String,
}

/// A picture sent to the model with a message, such as a screenshot of the bot's desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImagePart {
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
    pub media_type: String,
    /// The image bytes, base64-encoded (standard alphabet, no line breaks).
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    pub tool_call_id: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    /// Pictures that go with this message. Sent only when the request has `enable_vision` set
    /// and the provider supports it; see [`CompletionRequest::fit_to`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImagePart>,
}

/// Replaces a picture the model cannot be shown, so it knows one existed.
pub const IMAGE_NOT_SENT_NOTE: &str =
    "[a screenshot was taken but is not shown to this model; it is saved in the workspace]";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletionRequest {
    pub model: String,
    pub system: Option<String>,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolDefinition>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    #[serde(default)]
    pub enable_vision: bool,
}

impl CompletionRequest {
    /// Whether any message carries a picture.
    #[must_use]
    pub fn has_images(&self) -> bool {
        self.messages.iter().any(|m| !m.images.is_empty())
    }

    /// Makes the request one this provider can take: pictures stay, and `enable_vision` is set,
    /// only when the provider supports vision and `allow_images` is true. Otherwise each picture
    /// is replaced by a short note in its message's text, so the model still knows it was taken.
    pub fn fit_to(&mut self, caps: &ProviderCapabilities, allow_images: bool) {
        let keep = allow_images && caps.supports_vision;
        if !keep {
            strip_images(&mut self.messages, IMAGE_NOT_SENT_NOTE);
        }
        self.enable_vision = keep && self.has_images();
    }

    pub fn validate(&self, caps: &ProviderCapabilities) -> Result<(), LlmError> {
        if self.model.trim().is_empty() {
            return Err(LlmError::MissingModel);
        }
        if self.enable_vision && !caps.supports_vision {
            return Err(LlmError::VisionNotEnabled);
        }
        Ok(())
    }
}

/// Removes every picture from `messages`, adding `note` to the text of each message that had one.
pub fn strip_images(messages: &mut [ChatMessage], note: &str) {
    for m in messages.iter_mut().filter(|m| !m.images.is_empty()) {
        m.images.clear();
        if !m.content.contains(note) {
            if !m.content.is_empty() {
                m.content.push('\n');
            }
            m.content.push_str(note);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub provider: ProviderKind,
    pub supports_streaming: bool,
    pub supports_tools: bool,
    pub supports_vision: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    ToolUse,
    Length,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delta {
    Text(String),
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
    },
    ToolCallArgsDelta {
        index: usize,
        json_fragment: String,
    },
    Usage(TokenUsage),
    Done(FinishReason),
}

pub type DeltaStream = Pin<Box<dyn Stream<Item = Result<Delta, LlmError>> + Send>>;

/// Normalizes arbitrary raw provider deltas into canonical non-empty chunks with
/// a single terminal `Delta::Done`.
#[derive(Debug, Default)]
pub struct DeltaNormalizer {
    finished: bool,
}

impl DeltaNormalizer {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, delta: Delta) -> Vec<Delta> {
        if self.finished {
            return Vec::new();
        }
        match delta {
            Delta::Text(s) if s.is_empty() => Vec::new(),
            Delta::ToolCallArgsDelta {
                ref json_fragment, ..
            } if json_fragment.is_empty() => Vec::new(),
            Delta::Done(reason) => {
                self.finished = true;
                vec![Delta::Done(reason)]
            }
            other => vec![other],
        }
    }

    pub fn finish(&mut self) -> Option<Delta> {
        if self.finished {
            None
        } else {
            self.finished = true;
            Some(Delta::Done(FinishReason::Stop))
        }
    }
}

#[async_trait]
pub trait LlmProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn capabilities(&self) -> ProviderCapabilities;
    fn metadata(&self) -> Option<&ProviderZdrMetadata>;
    async fn stream(
        &self,
        req: CompletionRequest,
        cancel: CancellationToken,
    ) -> Result<DeltaStream, LlmError>;
    fn usage_of(
        &self,
        response: &serde_json::Value,
        model: &str,
        table: &PriceTable,
    ) -> UsageSummary;
    fn limits_of(&self, headers: &http::HeaderMap) -> Vec<LabelledFigure>;

    /// The models the configured key can use. Providers that cannot say return an empty list.
    async fn list_models(&self) -> Result<Vec<crate::adapters::models::ModelInfo>, LlmError> {
        Ok(Vec::new())
    }
}
