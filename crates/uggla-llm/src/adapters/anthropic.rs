use async_trait::async_trait;
use http::HeaderValue;
use secrecy::ExposeSecret;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uggla_core::ProviderZdrMetadata;

use crate::adapters::{AdapterConfig, post_sse_stream, tls13_http_client, validate_endpoint_url};
use crate::error::LlmError;
use crate::pricing::PriceTable;
use crate::types::{
    ChatMessage, CompletionRequest, Delta, DeltaStream, FinishReason, LlmProvider,
    ProviderCapabilities, ProviderKind, Role,
};
use crate::usage::{LabelledFigure, TokenUsage, UsageSummary, limits_of, usage_from_response};

pub struct AnthropicAdapter {
    cfg: AdapterConfig,
    base_url: url::Url,
    client: reqwest::Client,
}

impl AnthropicAdapter {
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

pub fn parse_anthropic_sse_event(event_type: &str, data: &str) -> Result<Vec<Delta>, LlmError> {
    if data.trim().is_empty() {
        return Ok(Vec::new());
    }
    let v: Value = serde_json::from_str(data)
        .map_err(|e| LlmError::StreamParse(format!("anthropic json: {e}")))?;
    let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or(event_type);

    let mut out = Vec::new();
    match ty {
        "message_start" => {
            if let Some(u) = v.get("message").and_then(|m| m.get("usage")) {
                out.push(Delta::Usage(TokenUsage {
                    input_tokens: u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                    output_tokens: u.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                    cached_tokens: u.get("cache_read_input_tokens").and_then(|x| x.as_u64()),
                }));
            }
        }
        "content_block_start" => {
            let index = v.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
            if let Some(cb) = v.get("content_block")
                && cb.get("type").and_then(|t| t.as_str()) == Some("tool_use")
            {
                let id = cb
                    .get("id")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string();
                let name = cb
                    .get("name")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string();
                out.push(Delta::ToolCallStart { index, id, name });
            }
        }
        "content_block_delta" => {
            let index = v.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
            if let Some(delta) = v.get("delta") {
                match delta.get("type").and_then(|t| t.as_str()) {
                    Some("text_delta") => {
                        if let Some(text) = delta.get("text").and_then(|s| s.as_str())
                            && !text.is_empty()
                        {
                            out.push(Delta::Text(text.to_string()));
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(partial) = delta.get("partial_json").and_then(|s| s.as_str())
                            && !partial.is_empty()
                        {
                            out.push(Delta::ToolCallArgsDelta {
                                index,
                                json_fragment: partial.to_string(),
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        "message_delta" => {
            if let Some(u) = v.get("usage") {
                out.push(Delta::Usage(TokenUsage {
                    input_tokens: u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                    output_tokens: u.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                    cached_tokens: None,
                }));
            }
            if let Some(reason) = v
                .get("delta")
                .and_then(|d| d.get("stop_reason"))
                .and_then(|s| s.as_str())
            {
                let finish = match reason {
                    "tool_use" => FinishReason::ToolUse,
                    "max_tokens" => FinishReason::Length,
                    _ => FinishReason::Stop,
                };
                out.push(Delta::Done(finish));
            }
        }
        "message_stop" => {}
        _ => {}
    }
    Ok(out)
}

fn image_block(img: &crate::types::ImagePart) -> Value {
    serde_json::json!({
        "type": "image",
        "source": { "type": "base64", "media_type": img.media_type, "data": img.data_base64 },
    })
}

fn text_and_images(m: &ChatMessage, vision: bool) -> Vec<Value> {
    let mut blocks = Vec::new();
    if !m.content.is_empty() {
        blocks.push(serde_json::json!({ "type": "text", "text": m.content }));
    }
    if vision {
        blocks.extend(m.images.iter().map(image_block));
    }
    blocks
}

/// Builds the Messages API body. Pure, so the mapping is covered by tests without a network.
///
/// The Messages API differs from the chat-completions shape the rest of the crate speaks:
/// - there is no `system` or `tool` role in `messages`. System text joins the top-level `system`
///   field, and a tool result is a `tool_result` block inside a `user` message;
/// - an assistant's tool calls are `tool_use` blocks with parsed `input`, not a `tool_calls` list;
/// - all the results answering one assistant turn go in a single `user` message, so consecutive
///   messages that map to the same role are merged;
/// - empty text blocks are rejected, so they are left out;
/// - `tool_use` and `tool_result` blocks are rejected when the request defines no tools (the
///   last steps of a run offer none), so earlier calls and results are then written as text.
#[must_use]
pub fn build_anthropic_request_body(req: &CompletionRequest) -> Value {
    let mut system_parts: Vec<String> = req.system.iter().cloned().collect();
    let mut msgs: Vec<(&'static str, Vec<Value>)> = Vec::new();
    let vision = req.enable_vision;
    let tools_defined = !req.tools.is_empty();
    for m in &req.messages {
        let (role, blocks) = match m.role {
            Role::System => {
                if !m.content.is_empty() {
                    system_parts.push(m.content.clone());
                }
                continue;
            }
            Role::User => ("user", text_and_images(m, vision)),
            Role::Assistant => {
                let mut blocks = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(serde_json::json!({ "type": "text", "text": m.content }));
                }
                for c in &m.tool_calls {
                    if !tools_defined {
                        blocks.push(serde_json::json!({
                            "type": "text",
                            "text": format!("[called {} with {}]", c.name, c.arguments_json),
                        }));
                        continue;
                    }
                    let input: Value = serde_json::from_str(&c.arguments_json)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| serde_json::json!({}));
                    blocks.push(serde_json::json!({
                        "type": "tool_use", "id": c.id, "name": c.name, "input": input,
                    }));
                }
                ("assistant", blocks)
            }
            Role::Tool => match &m.tool_call_id {
                Some(id) if tools_defined => {
                    let mut content = text_and_images(m, vision);
                    if content.is_empty() {
                        content.push(serde_json::json!({ "type": "text", "text": "(no output)" }));
                    }
                    let block = serde_json::json!({
                        "type": "tool_result", "tool_use_id": id, "content": content,
                    });
                    ("user", vec![block])
                }
                // A result with no call to answer, or with no tools defined, cannot be a
                // tool_result; keep its text and pictures.
                _ => {
                    let mut blocks = text_and_images(m, vision);
                    if let Some(Value::Object(first)) = blocks.first_mut()
                        && let Some(Value::String(t)) = first.get_mut("text")
                    {
                        *t = format!("[tool result]\n{t}");
                    }
                    ("user", blocks)
                }
            },
        };
        if blocks.is_empty() {
            continue;
        }
        match msgs.last_mut() {
            Some((last_role, last_blocks)) if *last_role == role => {
                // tool_result blocks must come before any other block in a user message.
                if role == "user" && blocks.iter().any(is_tool_result) {
                    let at = last_blocks.iter().take_while(|b| is_tool_result(b)).count();
                    for (n, b) in blocks.into_iter().enumerate() {
                        last_blocks.insert(at + n, b);
                    }
                } else {
                    last_blocks.extend(blocks);
                }
            }
            _ => msgs.push((role, blocks)),
        }
    }
    let messages: Vec<Value> = msgs
        .into_iter()
        .map(|(role, content)| serde_json::json!({ "role": role, "content": content }))
        .collect();
    let mut body = serde_json::json!({
        "model": req.model,
        "max_tokens": req.max_tokens.unwrap_or(1024),
        "messages": messages,
        "stream": true,
    });
    if !system_parts.is_empty() {
        body["system"] = serde_json::json!(system_parts.join("\n\n"));
    }
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.input_schema,
                })
            })
            .collect();
        body["tools"] = serde_json::json!(tools);
    }
    body
}

fn is_tool_result(b: &Value) -> bool {
    b.get("type").and_then(Value::as_str) == Some("tool_result")
}

#[async_trait]
impl LlmProvider for AnthropicAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            provider: ProviderKind::Anthropic,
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
            .ok_or_else(|| LlmError::InvalidConfig("anthropic requires api_key".into()))?;
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "x-api-key",
            HeaderValue::from_str(key.expose_secret())
                .map_err(|e| LlmError::InvalidConfig(e.to_string()))?,
        );
        let version = self
            .cfg
            .extra_version_header
            .as_deref()
            .unwrap_or("2023-06-01");
        headers.insert(
            "anthropic-version",
            HeaderValue::from_str(version).map_err(|e| LlmError::InvalidConfig(e.to_string()))?,
        );

        let body = build_anthropic_request_body(&req);

        let url = format!(
            "{}/v1/messages",
            self.base_url.as_str().trim_end_matches('/')
        );
        post_sse_stream(
            &self.client,
            &url,
            headers,
            body,
            cancel,
            parse_anthropic_sse_event,
        )
        .await
    }

    fn usage_of(&self, response: &Value, model: &str, table: &PriceTable) -> UsageSummary {
        let u = response.get("usage").unwrap_or(response);
        let computed = TokenUsage {
            input_tokens: u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
            output_tokens: u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
            cached_tokens: u.get("cache_read_input_tokens").and_then(|v| v.as_u64()),
        };
        usage_from_response(ProviderKind::Anthropic, model, Some(u), computed, table)
    }

    fn limits_of(&self, headers: &http::HeaderMap) -> Vec<LabelledFigure> {
        limits_of(ProviderKind::Anthropic, headers)
    }

    async fn list_models(&self) -> Result<Vec<crate::adapters::models::ModelInfo>, LlmError> {
        crate::adapters::models::fetch_models(
            &self.client,
            &self.cfg,
            &self.base_url,
            ProviderKind::Anthropic,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ImagePart, ToolCall, ToolDefinition};

    fn msg(role: Role, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }

    fn req(messages: Vec<ChatMessage>, with_tools: bool) -> CompletionRequest {
        CompletionRequest {
            model: "claude-sonnet-5-5".into(),
            system: Some("be brief".into()),
            messages,
            tools: if with_tools {
                vec![ToolDefinition {
                    name: "desktop_screenshot".into(),
                    description: "look".into(),
                    input_schema: serde_json::json!({"type": "object", "properties": {}}),
                }]
            } else {
                Vec::new()
            },
            max_tokens: Some(100),
            temperature: Some(0.0),
            enable_vision: true,
        }
    }

    fn tool_turn() -> Vec<ChatMessage> {
        let mut call = msg(Role::Assistant, "");
        call.tool_calls = vec![
            ToolCall {
                id: "toolu_1".into(),
                name: "desktop_screenshot".into(),
                arguments_json: "{}".into(),
            },
            ToolCall {
                id: "toolu_2".into(),
                name: "desktop_windows".into(),
                arguments_json: "not json".into(),
            },
        ];
        let mut shot = msg(Role::Tool, "saved screenshots/shot-1.png");
        shot.tool_call_id = Some("toolu_1".into());
        shot.images = vec![ImagePart {
            media_type: "image/png".into(),
            data_base64: "iVBORw0K".into(),
        }];
        let mut windows = msg(Role::Tool, "window 1: \"xterm\"");
        windows.tool_call_id = Some("toolu_2".into());
        vec![
            msg(Role::System, "notes from earlier"),
            msg(Role::User, "open a terminal"),
            call,
            shot,
            windows,
            msg(Role::User, "also check the clock"),
        ]
    }

    #[test]
    fn tool_calls_and_results_use_the_messages_api_shapes() {
        let body = build_anthropic_request_body(&req(tool_turn(), true));
        // System messages join the top-level system prompt; no `system` or `tool` role remains.
        assert_eq!(body["system"], "be brief\n\nnotes from earlier");
        let msgs = body["messages"].as_array().unwrap();
        let roles: Vec<&str> = msgs.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["user", "assistant", "user"]);

        // The assistant's calls are tool_use blocks with parsed input (bad JSON becomes {}).
        let calls = msgs[1]["content"].as_array().unwrap();
        assert_eq!(calls.len(), 2, "an empty text block is left out");
        assert_eq!(calls[0]["type"], "tool_use");
        assert_eq!(calls[0]["id"], "toolu_1");
        assert_eq!(calls[0]["input"], serde_json::json!({}));
        assert_eq!(calls[1]["input"], serde_json::json!({}));

        // Both results go in one user message, first, followed by the user's new text.
        let results = msgs[2]["content"].as_array().unwrap();
        assert_eq!(results[0]["type"], "tool_result");
        assert_eq!(results[0]["tool_use_id"], "toolu_1");
        assert_eq!(results[1]["tool_use_id"], "toolu_2");
        assert_eq!(results[2]["type"], "text");
        assert_eq!(results[2]["text"], "also check the clock");

        // The screenshot travels inside its tool_result as a base64 image block.
        let inner = results[0]["content"].as_array().unwrap();
        assert_eq!(inner[0]["type"], "text");
        assert_eq!(inner[1]["type"], "image");
        assert_eq!(inner[1]["source"]["type"], "base64");
        assert_eq!(inner[1]["source"]["media_type"], "image/png");
        assert_eq!(inner[1]["source"]["data"], "iVBORw0K");
    }

    #[test]
    fn pictures_are_not_sent_unless_vision_is_enabled() {
        let mut r = req(tool_turn(), true);
        r.enable_vision = false;
        let body = build_anthropic_request_body(&r);
        assert!(!body.to_string().contains("iVBORw0K"));
    }

    #[test]
    fn without_tools_earlier_calls_and_results_become_text() {
        let body = build_anthropic_request_body(&req(tool_turn(), false));
        assert!(body.get("tools").is_none());
        let text = body["messages"].to_string();
        assert!(!text.contains("tool_use") && !text.contains("tool_result"));
        assert!(text.contains("[called desktop_screenshot with {}]"));
        assert!(text.contains("[tool result]"));
    }
}
