use std::time::Duration;

use futures_util::StreamExt;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uggla_core::{ProviderZdrMetadata, Region, ZdrStatus};
use uggla_llm::{
    ChatMessage, CompletionRequest, Delta, FakeProvider, FakeResponse, FinishReason, LlmError,
    LlmProvider, PriceTable, Role, TokenUsage, ToolDefinition,
};

fn sample_req(model: &str) -> CompletionRequest {
    CompletionRequest {
        model: model.to_string(),
        system: Some("You are helpful.".into()),
        messages: vec![ChatMessage {
            role: Role::User,
            content: "Summarise example.org".into(),
            tool_call_id: None,
            tool_calls: vec![],
            images: Vec::new(),
        }],
        tools: vec![ToolDefinition {
            name: "web_open".into(),
            description: "Open URL".into(),
            input_schema: json!({"type": "object", "properties": {"url": {"type": "string"}}}),
        }],
        max_tokens: Some(256),
        temperature: Some(0.0),
        enable_vision: false,
    }
}

#[tokio::test]
async fn fake_provider_streams_text_tool_calls_usage_and_rejects_empty_model() {
    let provider = FakeProvider::new(Some(ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::PlatformManagedZdr,
    }));

    // R6: empty model must fail with MissingModel (never falls back to hard-coded default)
    let cancel = CancellationToken::new();
    let err = match provider.stream(sample_req(""), cancel.clone()).await {
        Ok(_) => panic!("expected MissingModel error"),
        Err(e) => e,
    };
    assert_eq!(err, LlmError::MissingModel);

    // Vision disabled by default must fail closed when enable_vision = true
    let mut vision_req = sample_req("fake-model");
    vision_req.enable_vision = true;
    let err_vis = match provider.stream(vision_req, cancel.clone()).await {
        Ok(_) => panic!("expected VisionNotEnabled error"),
        Err(e) => e,
    };
    assert_eq!(err_vis, LlmError::VisionNotEnabled);

    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("Checking ".into()),
                Delta::ToolCallStart {
                    index: 0,
                    id: "tc_1".into(),
                    name: "web_open".into(),
                },
                Delta::ToolCallArgsDelta {
                    index: 0,
                    json_fragment: "{\"url\":\"https://example.org\"}".into(),
                },
                Delta::Usage(TokenUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    cached_tokens: None,
                }),
                Delta::Done(FinishReason::ToolUse),
            ],
            per_delta_delay: Duration::from_millis(1),
        })
        .await;

    let mut stream = provider
        .stream(sample_req("fake-model"), cancel)
        .await
        .unwrap();
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        events.push(item.unwrap());
    }

    assert!(
        events
            .iter()
            .any(|d| matches!(d, Delta::Text(s) if s == "Checking "))
    );
    assert!(
        events
            .iter()
            .any(|d| matches!(d, Delta::ToolCallStart { name, .. } if name == "web_open"))
    );
    assert_eq!(events.last(), Some(&Delta::Done(FinishReason::ToolUse)));
    assert_eq!(provider.recorded_calls().await.len(), 1);

    let table = PriceTable::embedded_v1();
    let summary = provider.usage_of(
        &json!({"input_tokens": 10, "output_tokens": 5}),
        "fake-model",
        &table,
    );
    assert_eq!(summary.usage.input_tokens, 10);
    assert_eq!(summary.usage.output_tokens, 5);
}

#[tokio::test]
async fn fake_provider_honors_cancellation_mid_stream() {
    let provider = FakeProvider::new(None);
    provider
        .push_response(FakeResponse::Stream {
            deltas: vec![
                Delta::Text("one".into()),
                Delta::Text("two".into()),
                Delta::Text("three".into()),
                Delta::Done(FinishReason::Stop),
            ],
            per_delta_delay: Duration::from_millis(40),
        })
        .await;

    let cancel = CancellationToken::new();
    let mut stream = provider
        .stream(sample_req("fake-model"), cancel.clone())
        .await
        .unwrap();
    let first = stream.next().await.unwrap().unwrap();
    assert_eq!(first, Delta::Text("one".into()));
    cancel.cancel();

    let mut saw_cancelled = false;
    while let Some(item) = stream.next().await {
        if matches!(item, Err(LlmError::Cancelled)) {
            saw_cancelled = true;
            break;
        }
    }
    assert!(
        saw_cancelled,
        "expected LlmError::Cancelled after token cancel"
    );
}
