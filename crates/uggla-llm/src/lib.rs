//! Control-plane LLM provider abstraction, residency guard, SSE/stream parsers,
//! API-key adapters, versioned pricing, and labelled usage metering (`002-agent-core`).

pub mod adapters;
pub mod budget;
pub mod error;
pub mod fake;
pub mod fallback;
pub mod pool;
pub mod pricing;
pub mod residency;
pub mod types;
pub mod usage;

pub use adapters::models::ModelInfo;
pub use error::LlmError;
pub use fake::{FakeProvider, FakeResponse};
pub use pricing::{PriceEntry, PriceTable};
pub use residency::{
    FallbackOutcome, ProviderCallContext, stream_with_fallback, stream_with_guard,
};
pub use types::{
    ChatMessage, CompletionRequest, Delta, DeltaNormalizer, DeltaStream, FinishReason,
    IMAGE_NOT_SENT_NOTE, ImagePart, LlmProvider, ProviderCapabilities, ProviderKind, Role,
    ToolCall, ToolDefinition, strip_images,
};
pub use usage::{
    FigureKind, LabelledFigure, TokenUsage, UsageSummary, limits_of, usage_from_response,
};
