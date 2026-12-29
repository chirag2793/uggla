pub mod anthropic;
pub mod deepseek;
pub mod gemini;
pub mod models;
pub mod openai;
pub mod openai_compat;

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

use eventsource_stream::Eventsource;
use futures_util::{StreamExt, stream};
use rustls::ClientConfig;
use secrecy::SecretString;
use tokio_util::sync::CancellationToken;
use uggla_core::ProviderZdrMetadata;

use crate::error::LlmError;
use crate::types::{CompletionRequest, Delta, DeltaStream, ProviderKind, Role};
use crate::usage::{TokenUsage, UsageSummary, usage_from_response};

#[derive(Clone)]
pub struct AdapterConfig {
    pub api_key: Option<SecretString>,
    pub base_url: String,
    pub zdr_metadata: Option<ProviderZdrMetadata>,
    pub allow_insecure_localhost: bool,
    pub extra_version_header: Option<String>,
}

impl fmt::Debug for AdapterConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdapterConfig")
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("base_url", &self.base_url)
            .field("zdr_metadata", &self.zdr_metadata)
            .field("allow_insecure_localhost", &self.allow_insecure_localhost)
            .finish()
    }
}

/// How long to wait for a server to answer at all.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// The longest silence, before the first byte or between two. Long, because a large model on a
/// person's own machine may read a long prompt for minutes before it says anything.
const IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

pub fn tls13_http_client() -> Result<reqwest::Client, LlmError> {
    http_client(IDLE_TIMEOUT)
}

fn http_client(idle: std::time::Duration) -> Result<reqwest::Client, LlmError> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls_cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| LlmError::InvalidConfig(format!("tls13 config: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();

    reqwest::Client::builder()
        .use_preconfigured_tls(tls_cfg)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(idle)
        .build()
        .map_err(|e| LlmError::Transport(e.to_string()))
}

pub fn validate_endpoint_url(
    base_url: &str,
    allow_insecure_localhost: bool,
) -> Result<url::Url, LlmError> {
    let parsed = url::Url::parse(base_url)
        .map_err(|e| LlmError::InvalidConfig(format!("invalid base_url `{base_url}`: {e}")))?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if allow_insecure_localhost => {
            let host = parsed.host_str().unwrap_or_default();
            if host == "127.0.0.1" || host == "localhost" || host == "::1" || host == "[::1]" {
                Ok(parsed)
            } else {
                Err(LlmError::InvalidConfig(
                    "insecure http:// permitted only on localhost".into(),
                ))
            }
        }
        _ => Err(LlmError::InvalidConfig(
            "HTTPS (TLS 1.3) required for provider endpoints".into(),
        )),
    }
}

pub fn role_str(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

/// Drops a byte order mark at the start of a stream. `eventsource-stream` 0.2.3 panics on one
/// (RUSTSEC-2026-0733), and any server the person points Uggla at can send it.
fn without_bom<S, B, E>(stream: S) -> impl futures_util::Stream<Item = Result<Vec<u8>, E>>
where
    S: futures_util::Stream<Item = Result<B, E>>,
    B: AsRef<[u8]>,
{
    const BOM: &[u8] = b"\xef\xbb\xbf";
    // What came so far, while it may still be (part of) a mark.
    let mut start = Some(Vec::new());
    stream.map(move |chunk| {
        let chunk = chunk?;
        let Some(held) = start.as_mut() else {
            return Ok(chunk.as_ref().to_vec());
        };
        held.extend_from_slice(chunk.as_ref());
        while held.starts_with(BOM) {
            held.drain(..BOM.len());
        }
        if BOM.starts_with(held) {
            return Ok(Vec::new());
        }
        Ok(start.take().unwrap_or_default())
    })
}

/// Executes an SSE streaming POST and maps parsed SSE events into a cancellable `DeltaStream`.
pub async fn post_sse_stream<F>(
    client: &reqwest::Client,
    url: &str,
    headers: http::HeaderMap,
    body: serde_json::Value,
    cancel: CancellationToken,
    parser: F,
) -> Result<DeltaStream, LlmError>
where
    F: Fn(&str, &str) -> Result<Vec<Delta>, LlmError> + Send + Sync + 'static,
{
    let req_fut = client.post(url).headers(headers).json(&body).send();
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(LlmError::Cancelled),
        r = req_fut => r.map_err(|e| LlmError::Transport(e.to_string()))?,
    };

    crate::pool::observe(resp.headers());
    let status = resp.status();
    if !status.is_success() {
        if status.as_u16() == 429 {
            let retry_after_secs = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok());
            return Err(LlmError::RateLimited { retry_after_secs });
        }
        let err_body = resp.text().await.unwrap_or_default();
        return Err(LlmError::HttpStatus {
            status: status.as_u16(),
            body: err_body,
        });
    }

    let es = Box::pin(without_bom(resp.bytes_stream()).eventsource());
    let parser = Arc::new(parser);

    let delta_stream = stream::unfold(
        (
            es,
            VecDeque::<Result<Delta, LlmError>>::new(),
            cancel,
            parser,
            false,
        ),
        |(mut es, mut queue, cancel, parser, done)| async move {
            loop {
                if let Some(item) = queue.pop_front() {
                    return Some((item, (es, queue, cancel, parser, done)));
                }
                if done {
                    return None;
                }
                if cancel.is_cancelled() {
                    return Some((Err(LlmError::Cancelled), (es, queue, cancel, parser, true)));
                }
                let next_ev = tokio::select! {
                    _ = cancel.cancelled() => {
                        return Some((Err(LlmError::Cancelled), (es, queue, cancel, parser, true)));
                    }
                    ev = es.next() => ev,
                };
                match next_ev {
                    Some(Ok(ev)) => match parser(&ev.event, &ev.data) {
                        Ok(deltas) => {
                            for d in deltas {
                                queue.push_back(Ok(d));
                            }
                        }
                        Err(e) => {
                            queue.push_back(Err(e));
                            return Some((
                                queue.pop_front().unwrap(),
                                (es, queue, cancel, parser, true),
                            ));
                        }
                    },
                    Some(Err(e)) => {
                        return Some((
                            Err(LlmError::StreamParse(e.to_string())),
                            (es, queue, cancel, parser, true),
                        ));
                    }
                    None => return None,
                }
            }
        },
    );

    Ok(Box::pin(delta_stream))
}

pub fn openai_chat_usage_summary(
    kind: ProviderKind,
    response: &serde_json::Value,
    model: &str,
    table: &crate::pricing::PriceTable,
) -> UsageSummary {
    let usage_obj = response.get("usage").unwrap_or(response);
    let computed = TokenUsage {
        input_tokens: usage_obj
            .get("prompt_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        output_tokens: usage_obj
            .get("completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        cached_tokens: usage_obj
            .get("prompt_cache_hit_tokens")
            .and_then(|v| v.as_u64()),
    };
    usage_from_response(kind, model, Some(usage_obj), computed, table)
}

fn openai_image_part(img: &crate::types::ImagePart) -> serde_json::Value {
    serde_json::json!({
        "type": "image_url",
        "image_url": { "url": format!("data:{};base64,{}", img.media_type, img.data_base64) },
    })
}

/// Builds the chat-completions body shared by the OpenAI, DeepSeek and OpenAI-compatible
/// adapters. Pictures are sent only when `enable_vision` is set. A `tool` message can carry text
/// only, so the pictures from a run of tool results follow it in one `user` message; putting the
/// user message any earlier would split the results from the assistant turn they answer.
fn tool_images_message(images: Vec<serde_json::Value>) -> serde_json::Value {
    let mut parts = vec![serde_json::json!({
        "type": "text",
        "text": "[Screenshots returned by the tool calls above]",
    })];
    parts.extend(images);
    serde_json::json!({ "role": "user", "content": parts })
}

pub fn build_openai_chat_request_body(req: &CompletionRequest) -> serde_json::Value {
    let mut messages = Vec::new();
    if let Some(sys) = &req.system {
        messages.push(serde_json::json!({ "role": "system", "content": sys }));
    }
    let vision = req.enable_vision;
    let mut pending_tool_images: Vec<serde_json::Value> = Vec::new();
    for m in &req.messages {
        if m.role != Role::Tool && !pending_tool_images.is_empty() {
            messages.push(tool_images_message(std::mem::take(
                &mut pending_tool_images,
            )));
        }
        let content = if vision && m.role == Role::User && !m.images.is_empty() {
            let mut parts = Vec::new();
            if !m.content.is_empty() {
                parts.push(serde_json::json!({ "type": "text", "text": m.content }));
            }
            parts.extend(m.images.iter().map(openai_image_part));
            serde_json::json!(parts)
        } else {
            serde_json::json!(m.content)
        };
        if vision && m.role == Role::Tool {
            pending_tool_images.extend(m.images.iter().map(openai_image_part));
        }
        let mut msg = serde_json::json!({
            "role": role_str(m.role),
            "content": content,
        });
        if let Some(tc_id) = &m.tool_call_id {
            msg["tool_call_id"] = serde_json::json!(tc_id);
        }
        if !m.tool_calls.is_empty() {
            let calls: Vec<_> = m
                .tool_calls
                .iter()
                .map(|c| {
                    serde_json::json!({
                        "id": c.id,
                        "type": "function",
                        "function": { "name": c.name, "arguments": c.arguments_json }
                    })
                })
                .collect();
            msg["tool_calls"] = serde_json::json!(calls);
        }
        messages.push(msg);
    }
    if !pending_tool_images.is_empty() {
        messages.push(tool_images_message(pending_tool_images));
    }

    let mut body = serde_json::json!({
        "model": req.model,
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if !req.tools.is_empty() {
        let tools: Vec<_> = req
            .tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.input_schema
                    }
                })
            })
            .collect();
        body["tools"] = serde_json::json!(tools);
    }
    if let Some(max) = req.max_tokens {
        body["max_tokens"] = serde_json::json!(max);
    }
    if let Some(temp) = req.temperature {
        body["temperature"] = serde_json::json!(temp);
    }
    body
}

#[cfg(test)]
mod openai_body_tests {
    use super::*;
    use crate::types::{ChatMessage, ImagePart, ToolCall};

    fn msg(role: Role, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }
    }

    fn png() -> Vec<ImagePart> {
        vec![ImagePart {
            media_type: "image/png".into(),
            data_base64: "iVBORw0K".into(),
        }]
    }

    fn request(vision: bool) -> CompletionRequest {
        let mut call = msg(Role::Assistant, "");
        call.tool_calls = vec![
            ToolCall {
                id: "c1".into(),
                name: "desktop_screenshot".into(),
                arguments_json: "{}".into(),
            },
            ToolCall {
                id: "c2".into(),
                name: "desktop_windows".into(),
                arguments_json: "{}".into(),
            },
        ];
        let mut shot = msg(Role::Tool, "saved");
        shot.tool_call_id = Some("c1".into());
        shot.images = png();
        let mut windows = msg(Role::Tool, "xterm");
        windows.tool_call_id = Some("c2".into());
        let mut user = msg(Role::User, "what is this?");
        user.images = png();
        CompletionRequest {
            model: "gpt-6.2-sol".into(),
            system: None,
            messages: vec![user, call, shot, windows, msg(Role::User, "next")],
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            enable_vision: vision,
        }
    }

    #[test]
    fn tool_pictures_follow_the_whole_run_of_tool_results() {
        let body = build_openai_chat_request_body(&request(true));
        let msgs = body["messages"].as_array().unwrap();
        let roles: Vec<&str> = msgs.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["user", "assistant", "tool", "tool", "user", "user"]);
        // The user's own picture is part of their message.
        assert_eq!(msgs[0]["content"][1]["type"], "image_url");
        // Tool messages stay text; the screenshot comes after both results.
        assert_eq!(msgs[2]["content"], "saved");
        assert_eq!(msgs[4]["content"][1]["type"], "image_url");
        assert_eq!(
            msgs[4]["content"][1]["image_url"]["url"],
            "data:image/png;base64,iVBORw0K"
        );
        assert_eq!(msgs[5]["content"], "next");
    }

    #[test]
    fn no_pictures_without_vision() {
        let body = build_openai_chat_request_body(&request(false));
        assert!(!body.to_string().contains("iVBORw0K"));
        assert_eq!(body["messages"].as_array().unwrap().len(), 5);
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn data_of(chunks: &[&[u8]]) -> Vec<String> {
        let chunks: Vec<Result<Vec<u8>, std::convert::Infallible>> =
            chunks.iter().map(|c| Ok(c.to_vec())).collect();
        without_bom(stream::iter(chunks))
            .eventsource()
            .map(|e| e.unwrap().data)
            .collect()
            .await
    }

    #[tokio::test]
    async fn a_byte_order_mark_does_not_stop_the_stream() {
        let bom: &[u8] = b"\xef\xbb\xbf";
        assert_eq!(data_of(&[b"data: a\n\n"]).await, ["a"]);
        assert_eq!(data_of(&[bom, b"data: a\n\n"]).await, ["a"]);
        assert_eq!(data_of(&[bom, bom, b"data: a\n\n"]).await, ["a"]);
        assert_eq!(
            data_of(&[b"\xef", b"\xbb", b"\xbfdata: a\n\n", b"data: b\n\n"]).await,
            ["a", "b"]
        );
    }

    #[tokio::test]
    async fn a_server_that_goes_quiet_ends_the_call() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            // The first caller gets half an answer, the second none. Both stay connected.
            let mut open = Vec::new();
            for answer in [
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\ndata: a\n\n",
                "",
            ] {
                let (mut s, _) = listener.accept().await.unwrap();
                let _ = s.read(&mut [0u8; 4096]).await;
                s.write_all(answer.as_bytes()).await.unwrap();
                open.push(s);
            }
            std::future::pending::<()>().await;
        });
        let client = http_client(Duration::from_millis(300)).unwrap();
        let call = || {
            post_sse_stream(
                &client,
                &url,
                http::HeaderMap::new(),
                serde_json::json!({}),
                CancellationToken::new(),
                |_, data| Ok(vec![Delta::Text(data.into())]),
            )
        };
        let began = Instant::now();
        let mut answer = call().await.unwrap();
        assert!(matches!(answer.next().await, Some(Ok(Delta::Text(t))) if t == "a"));
        assert!(matches!(answer.next().await, Some(Err(_))));
        assert!(matches!(call().await, Err(LlmError::Transport(_))));
        assert!(began.elapsed() < Duration::from_secs(10));
    }
}
