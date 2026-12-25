//! The key pool with a real adapter and real HTTP answers.

use std::sync::Arc;

use secrecy::SecretString;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use uggla_llm::adapters::AdapterConfig;
use uggla_llm::adapters::openai_compat::OpenAiCompatAdapter;
use uggla_llm::pool::{KeyPool, KeyState};
use uggla_llm::{ChatMessage, CompletionRequest, LlmProvider, Role};

/// Answers by key: `spent` is over its limit, `low` is nearly there.
async fn server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut conn, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut got = Vec::new();
                let mut buf = [0u8; 4096];
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = conn.read(&mut buf).await.unwrap();
                    got.extend_from_slice(&buf[..n]);
                }
                let text = String::from_utf8_lossy(&got).to_ascii_lowercase();
                let answer = if text.contains("bearer spent") {
                    "HTTP/1.1 429 Too Many Requests\r\nx-ratelimit-limit-tokens: 100\r\n\
                     x-ratelimit-remaining-tokens: 0\r\nx-ratelimit-reset-tokens: 20m\r\n\
                     content-length: 0\r\nconnection: close\r\n\r\n"
                        .to_string()
                } else {
                    let left = if text.contains("bearer low") { 7 } else { 70 };
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                         x-ratelimit-limit-tokens: 100\r\n\
                         x-ratelimit-remaining-tokens: {left}\r\n\
                         x-ratelimit-reset-tokens: 5m\r\nconnection: close\r\n\r\n\
                         data: [DONE]\n\n"
                    )
                };
                let _ = conn.write_all(answer.as_bytes()).await;
                let _ = conn.shutdown().await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn reads_the_limits_from_the_answers_and_moves_on() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let base = server().await;
    let members = ["spent", "low", "fresh"]
        .map(|key| {
            Arc::new(
                OpenAiCompatAdapter::new(AdapterConfig {
                    api_key: Some(SecretString::from(key.to_string())),
                    base_url: base.clone(),
                    zdr_metadata: None,
                    allow_insecure_localhost: true,
                    extra_version_header: None,
                })
                .unwrap(),
            ) as Arc<dyn LlmProvider>
        })
        .to_vec();
    let pool = KeyPool::new(members, 10).unwrap();
    let req = CompletionRequest {
        model: "m".into(),
        system: None,
        messages: vec![ChatMessage {
            role: Role::User,
            content: "hi".into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        }],
        tools: Vec::new(),
        max_tokens: None,
        temperature: None,
        enable_vision: false,
    };
    for _ in 0..2 {
        drop(
            pool.stream(req.clone(), CancellationToken::new())
                .await
                .unwrap(),
        );
    }
    let status = pool.status();
    let states: Vec<KeyState> = status.iter().map(|s| s.state).collect();
    assert_eq!(
        states,
        [KeyState::Limited, KeyState::Resting, KeyState::Ready]
    );
    let back = status[0].until.unwrap() - chrono::Utc::now();
    assert!((19..=20).contains(&back.num_minutes()), "{back}");
}
