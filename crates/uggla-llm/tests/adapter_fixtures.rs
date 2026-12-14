use std::sync::Arc;

use futures_util::StreamExt;
use secrecy::SecretString;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uggla_core::{ProviderZdrMetadata, Region, ZdrStatus};
use uggla_llm::adapters::anthropic::{AnthropicAdapter, parse_anthropic_sse_event};
use uggla_llm::adapters::deepseek::{DeepSeekAdapter, parse_deepseek_sse_data};
use uggla_llm::adapters::gemini::{GeminiAdapter, parse_gemini_sse_data};
use uggla_llm::adapters::openai::{OpenAiAdapter, parse_openai_sse_data};
use uggla_llm::adapters::openai_compat::OpenAiCompatAdapter;
use uggla_llm::adapters::{AdapterConfig, validate_endpoint_url};
use uggla_llm::{ChatMessage, CompletionRequest, Delta, FinishReason, LlmError, LlmProvider, Role};

fn meta_eu() -> ProviderZdrMetadata {
    ProviderZdrMetadata {
        region: Region::EuCentral1,
        zdr_status: ZdrStatus::PlatformManagedZdr,
    }
}

fn parse_raw_sse(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for block in raw.split("\n\n") {
        let block = block.trim();
        if block.is_empty() {
            continue;
        }
        let mut ev = String::new();
        let mut data_lines = Vec::new();
        for line in block.lines() {
            if let Some(rest) = line.strip_prefix("event:") {
                ev = rest.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.trim());
            }
        }
        if !data_lines.is_empty() {
            out.push((ev, data_lines.join("\n")));
        }
    }
    out
}

#[test]
fn recorded_fixtures_parse_for_all_five_adapters() {
    // 1. Anthropic
    let anth = include_str!("fixtures/anthropic_stream.sse");
    let mut anth_deltas = Vec::new();
    for (ev, data) in parse_raw_sse(anth) {
        anth_deltas.extend(parse_anthropic_sse_event(&ev, &data).unwrap());
    }
    assert!(
        anth_deltas
            .iter()
            .any(|d| matches!(d, Delta::Text(s) if s == "Hello "))
    );
    assert!(
        anth_deltas
            .iter()
            .any(|d| matches!(d, Delta::ToolCallStart { name, .. } if name == "web_open"))
    );
    assert!(
        anth_deltas
            .iter()
            .any(|d| matches!(d, Delta::Done(FinishReason::ToolUse)))
    );

    // 2. OpenAI
    let oai = include_str!("fixtures/openai_stream.sse");
    let mut oai_deltas = Vec::new();
    for (_, data) in parse_raw_sse(oai) {
        oai_deltas.extend(parse_openai_sse_data(&data).unwrap());
    }
    assert!(
        oai_deltas
            .iter()
            .any(|d| matches!(d, Delta::Text(s) if s == "Summary: "))
    );
    assert!(
        oai_deltas
            .iter()
            .any(|d| matches!(d, Delta::ToolCallStart { name, .. } if name == "fetch_page"))
    );
    assert!(
        oai_deltas
            .iter()
            .any(|d| matches!(d, Delta::Usage(u) if u.input_tokens == 20 && u.output_tokens == 11))
    );

    // 3. Gemini
    let gem = include_str!("fixtures/gemini_stream.sse");
    let mut gem_deltas = Vec::new();
    for (_, data) in parse_raw_sse(gem) {
        gem_deltas.extend(parse_gemini_sse_data(&data).unwrap());
    }
    assert!(
        gem_deltas
            .iter()
            .any(|d| matches!(d, Delta::Text(s) if s == "Examining "))
    );
    assert!(
        gem_deltas
            .iter()
            .any(|d| matches!(d, Delta::ToolCallStart { name, .. } if name == "web_open"))
    );
    assert!(
        gem_deltas
            .iter()
            .any(|d| matches!(d, Delta::Usage(u) if u.cached_tokens == Some(3)))
    );

    // 4. DeepSeek
    let ds = include_str!("fixtures/deepseek_stream.sse");
    let mut ds_deltas = Vec::new();
    for (_, data) in parse_raw_sse(ds) {
        ds_deltas.extend(parse_deepseek_sse_data(&data).unwrap());
    }
    assert!(
        ds_deltas
            .iter()
            .any(|d| matches!(d, Delta::Text(s) if s == "Reasoning output "))
    );
    assert!(
        ds_deltas
            .iter()
            .any(|d| matches!(d, Delta::Usage(u) if u.cached_tokens == Some(10)))
    );

    // 5. OpenAI-compatible local format reuses OpenAI SSE schema
    let compat = include_str!("fixtures/openai_compat_stream.sse");
    let mut compat_deltas = Vec::new();
    for (_, data) in parse_raw_sse(compat) {
        compat_deltas.extend(parse_openai_sse_data(&data).unwrap());
    }
    assert!(
        compat_deltas
            .iter()
            .any(|d| matches!(d, Delta::Text(s) if s == "Example Domain"))
    );
    assert!(
        compat_deltas
            .iter()
            .any(|d| matches!(d, Delta::Done(FinishReason::Stop)))
    );
}

#[test]
fn endpoint_url_requires_https_unless_explicit_localhost() {
    assert!(validate_endpoint_url("https://api.openai.com/v1", false).is_ok());
    assert!(validate_endpoint_url("http://api.openai.com/v1", true).is_err());
    assert!(validate_endpoint_url("http://127.0.0.1:11434/v1", false).is_err());
    assert!(validate_endpoint_url("http://127.0.0.1:11434/v1", true).is_ok());
    assert!(validate_endpoint_url("http://localhost:8000/v1", true).is_ok());
}

#[test]
fn adapter_config_debug_redacts_api_key() {
    let canary = "sk-uggla-canary-987654321";
    let cfg = AdapterConfig {
        api_key: Some(SecretString::from(canary.to_string())),
        base_url: "https://api.anthropic.com".into(),
        zdr_metadata: Some(meta_eu()),
        allow_insecure_localhost: false,
        extra_version_header: None,
    };
    let dbg = format!("{cfg:?}");
    assert!(!dbg.contains(canary));
    assert!(dbg.contains("[REDACTED]"));

    let _a = AnthropicAdapter::new(cfg.clone()).unwrap();
    let _o = OpenAiAdapter::new(cfg.clone()).unwrap();
    let _g = GeminiAdapter::new(cfg.clone()).unwrap();
    let _d = DeepSeekAdapter::new(cfg).unwrap();
}

#[tokio::test]
async fn openai_compat_streams_over_local_mock_endpoint_and_gemini_never_puts_key_in_url() {
    let sse_body = include_str!("fixtures/openai_compat_stream.sse");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let srv = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = sock.read(&mut buf).await.unwrap();
        let req_txt = String::from_utf8_lossy(&buf[..n]).to_string();
        assert!(req_txt.contains("/v1/chat/completions"));
        assert!(req_txt.contains("Bearer local-test-secret"));
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            sse_body.len(),
            sse_body
        );
        sock.write_all(resp.as_bytes()).await.unwrap();
    });

    let adapter: Arc<dyn LlmProvider> = Arc::new(
        OpenAiCompatAdapter::new(AdapterConfig {
            api_key: Some(SecretString::from("local-test-secret".to_string())),
            base_url: format!("http://{addr}/v1"),
            zdr_metadata: Some(meta_eu()),
            allow_insecure_localhost: true,
            extra_version_header: None,
        })
        .unwrap(),
    );

    let req = CompletionRequest {
        model: "qwen2.5-local".into(),
        system: None,
        messages: vec![ChatMessage {
            role: Role::User,
            content: "Hello".into(),
            tool_call_id: None,
            tool_calls: vec![],
            images: Vec::new(),
        }],
        tools: vec![],
        max_tokens: Some(64),
        temperature: Some(0.0),
        enable_vision: false,
    };

    let mut stream = adapter.stream(req, CancellationToken::new()).await.unwrap();
    let mut text = String::new();
    let mut done = None;
    while let Some(item) = stream.next().await {
        match item.unwrap() {
            Delta::Text(t) => text.push_str(&t),
            Delta::Done(r) => done = Some(r),
            _ => {}
        }
    }
    assert_eq!(text, "Example Domain");
    assert_eq!(done, Some(FinishReason::Stop));
    srv.await.unwrap();

    // Verify Gemini sends key via x-goog-api-key header, NEVER in URL query string
    let gem_sse = include_str!("fixtures/gemini_stream.sse");
    let gem_canary = "AIzaUgglaCanarySecretKey999";
    let gem_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gem_addr = gem_listener.local_addr().unwrap();
    let gem_srv = tokio::spawn(async move {
        let (mut sock, _) = gem_listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = sock.read(&mut buf).await.unwrap();
        let req_txt = String::from_utf8_lossy(&buf[..n]).to_string();
        let first_line = req_txt.lines().next().unwrap_or("");
        assert!(
            !first_line.contains(gem_canary),
            "API key must NEVER be in URL: {first_line}"
        );
        assert!(req_txt.to_ascii_lowercase().contains(&format!(
            "x-goog-api-key: {}",
            gem_canary.to_ascii_lowercase()
        )));
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            gem_sse.len(),
            gem_sse
        );
        sock.write_all(resp.as_bytes()).await.unwrap();
    });

    let gem = GeminiAdapter::new(AdapterConfig {
        api_key: Some(SecretString::from(gem_canary.to_string())),
        base_url: format!("http://{gem_addr}"),
        zdr_metadata: Some(meta_eu()),
        allow_insecure_localhost: true,
        extra_version_header: None,
    })
    .unwrap();
    let mut g_stream = gem
        .stream(
            CompletionRequest {
                model: "gemini-2.5-pro".into(),
                system: None,
                messages: vec![ChatMessage {
                    role: Role::User,
                    content: "Hi".into(),
                    tool_call_id: None,
                    tool_calls: vec![],
                    images: Vec::new(),
                }],
                tools: vec![],
                max_tokens: None,
                temperature: None,
                enable_vision: false,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    while let Some(ev) = g_stream.next().await {
        ev.unwrap();
    }
    gem_srv.await.unwrap();

    // Non-retryable rate-limit mapping test (429 with Retry-After)
    let rl_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rl_addr = rl_listener.local_addr().unwrap();
    let rl_srv = tokio::spawn(async move {
        let (mut sock, _) = rl_listener.accept().await.unwrap();
        let mut buf = vec![0u8; 2048];
        let _ = sock.read(&mut buf).await;
        sock.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow")
            .await
            .unwrap();
    });
    let rl = OpenAiCompatAdapter::new(AdapterConfig {
        api_key: None,
        base_url: format!("http://{rl_addr}/v1"),
        zdr_metadata: Some(meta_eu()),
        allow_insecure_localhost: true,
        extra_version_header: None,
    })
    .unwrap();
    let err = match rl
        .stream(
            CompletionRequest {
                model: "local-model".into(),
                system: None,
                messages: vec![],
                tools: vec![],
                max_tokens: None,
                temperature: None,
                enable_vision: false,
            },
            CancellationToken::new(),
        )
        .await
    {
        Ok(_) => panic!("expected RateLimited error"),
        Err(e) => e,
    };
    assert_eq!(
        err,
        LlmError::RateLimited {
            retry_after_secs: Some(7)
        }
    );
    rl_srv.await.unwrap();
}

#[tokio::test]
async fn anthropic_openai_and_deepseek_adapters_stream_usage_and_limits() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    async fn serve_once(body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            sock.write_all(hdr.as_bytes()).await.unwrap();
            sock.write_all(body.as_bytes()).await.unwrap();
        });
        format!("http://{addr}")
    }

    let req = CompletionRequest {
        model: "m1".into(),
        system: Some("sys".into()),
        messages: vec![ChatMessage {
            role: Role::User,
            content: "hi".into(),
            tool_call_id: None,
            tool_calls: vec![],
            images: Vec::new(),
        }],
        tools: vec![uggla_llm::ToolDefinition {
            name: "ping".into(),
            description: "Ping".into(),
            input_schema: serde_json::json!({"type":"object"}),
        }],
        max_tokens: Some(64),
        temperature: Some(0.0),
        enable_vision: false,
    };
    let table = uggla_llm::PriceTable::embedded_v1();

    // Anthropic HTTP stream
    let a_url = serve_once(include_str!("fixtures/anthropic_stream.sse")).await;
    let anth = AnthropicAdapter::new(AdapterConfig {
        api_key: Some(SecretString::from("sk-ant-test")),
        base_url: a_url,
        zdr_metadata: Some(meta_eu()),
        allow_insecure_localhost: true,
        extra_version_header: None,
    })
    .unwrap();
    let _ = anth.capabilities();
    let mut a_s = anth
        .stream(req.clone(), CancellationToken::new())
        .await
        .unwrap();
    while let Some(ev) = a_s.next().await {
        ev.unwrap();
    }
    let _ = anth.usage_of(
        &serde_json::json!({"usage":{"input_tokens":5,"output_tokens":3}}),
        "claude-sonnet-4-5",
        &table,
    );
    let _ = anth.limits_of(&http::HeaderMap::new());

    // OpenAI HTTP stream
    let o_url = serve_once(include_str!("fixtures/openai_stream.sse")).await;
    let oai = OpenAiAdapter::new(AdapterConfig {
        api_key: Some(SecretString::from("sk-oai-test")),
        base_url: format!("{o_url}/v1"),
        zdr_metadata: Some(meta_eu()),
        allow_insecure_localhost: true,
        extra_version_header: None,
    })
    .unwrap();
    let _ = oai.capabilities();
    let mut o_s = oai
        .stream(req.clone(), CancellationToken::new())
        .await
        .unwrap();
    while let Some(ev) = o_s.next().await {
        ev.unwrap();
    }
    let _ = oai.usage_of(
        &serde_json::json!({"usage":{"prompt_tokens":5,"completion_tokens":3}}),
        "gpt-5-mini",
        &table,
    );
    let _ = oai.limits_of(&http::HeaderMap::new());

    // DeepSeek HTTP stream
    let d_url = serve_once(include_str!("fixtures/deepseek_stream.sse")).await;
    let dsk = DeepSeekAdapter::new(AdapterConfig {
        api_key: Some(SecretString::from("sk-dsk-test")),
        base_url: format!("{d_url}/v1"),
        zdr_metadata: Some(meta_eu()),
        allow_insecure_localhost: true,
        extra_version_header: None,
    })
    .unwrap();
    let _ = dsk.kind();
    let _ = dsk.capabilities();
    let _ = dsk.metadata();
    let mut d_s = dsk.stream(req, CancellationToken::new()).await.unwrap();
    while let Some(ev) = d_s.next().await {
        ev.unwrap();
    }
    let _ = dsk.usage_of(
        &serde_json::json!({"usage":{"prompt_tokens":5,"completion_tokens":3}}),
        "deepseek-chat",
        &table,
    );
    let _ = dsk.limits_of(&http::HeaderMap::new());
}
