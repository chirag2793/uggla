//! A minimal client for Firecracker's REST API, which it serves on a Unix socket.
//!
//! Only `PUT` with a JSON body is needed to describe and start a machine. Each request uses
//! its own connection, so a confused or hung VMM cannot wedge later requests.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;

use crate::driver::DriverError;

#[async_trait]
pub trait FirecrackerApi: Send + Sync {
    /// Sends one request. Anything but a 2xx answer is an error carrying Firecracker's
    /// `fault_message` when it gave one.
    async fn put(&self, path: &str, body: &Value) -> Result<(), DriverError>;
}

/// Talks to a real Firecracker over its API socket.
pub struct UdsApi {
    socket: PathBuf,
    timeout: Duration,
}

impl UdsApi {
    #[must_use]
    pub fn new(socket: PathBuf) -> Self {
        Self {
            socket,
            timeout: Duration::from_secs(10),
        }
    }
}

/// Largest response read back. Firecracker's answers are tiny; a flood means something is wrong.
const MAX_RESPONSE: usize = 64 * 1024;

/// Builds the request bytes. Paths come from this module only, never from a guest.
#[must_use]
pub fn encode_put(path: &str, body: &Value) -> Vec<u8> {
    let body = body.to_string();
    let mut out = format!(
        "PUT {path} HTTP/1.1\r\nHost: localhost\r\nAccept: application/json\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body.as_bytes());
    out
}

/// Whether `raw` holds a whole response: the headers, then as many body bytes as
/// `Content-Length` says. A response that names no length ends with the connection, except
/// `204 No Content`, which has no body.
fn is_complete(raw: &[u8]) -> bool {
    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&raw[..end]);
    let length = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())?
    });
    match length {
        Some(length) => raw.len() - (end + 4) >= length,
        None => head.split_whitespace().nth(1) == Some("204"),
    }
}

/// Reads the status line and, on failure, the fault message from a whole response.
pub fn decode_response(raw: &[u8]) -> Result<(), DriverError> {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| DriverError::Runtime("firecracker API: malformed response".into()))?;
    if (200..300).contains(&status) {
        return Ok(());
    }
    let fault = serde_json::from_str::<Value>(body.trim())
        .ok()
        .and_then(|v| {
            v.get("fault_message")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.trim().chars().take(200).collect());
    Err(DriverError::Runtime(format!(
        "firecracker API answered {status}: {fault}"
    )))
}

#[async_trait]
impl FirecrackerApi for UdsApi {
    async fn put(&self, path: &str, body: &Value) -> Result<(), DriverError> {
        let exchange = async {
            let mut stream = UnixStream::connect(&self.socket).await?;
            stream.write_all(&encode_put(path, body)).await?;
            // Firecracker keeps the connection open whatever the request asks, so read the
            // one response rather than to the end of the stream.
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            while !is_complete(&raw) && raw.len() < MAX_RESPONSE {
                let n = stream.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..n]);
            }
            Ok::<_, std::io::Error>(raw)
        };
        let raw = tokio::time::timeout(self.timeout, exchange)
            .await
            .map_err(|_| DriverError::Runtime(format!("firecracker API {path}: timed out")))?
            .map_err(|e| DriverError::Runtime(format!("firecracker API {path}: {e}")))?;
        decode_response(&raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    #[test]
    fn requests_are_plain_http_with_an_exact_length() {
        let req = encode_put("/vsock", &serde_json::json!({"guest_cid": 3}));
        let text = String::from_utf8(req).unwrap();
        assert!(text.starts_with("PUT /vsock HTTP/1.1\r\n"));
        assert!(text.contains("Content-Length: 15\r\n"));
        assert!(text.ends_with("\r\n\r\n{\"guest_cid\":3}"));
    }

    #[test]
    fn faults_are_reported_and_successes_pass() {
        assert!(decode_response(b"HTTP/1.1 204 No Content\r\n\r\n").is_ok());
        let err = decode_response(
            b"HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\n\r\n{\"fault_message\":\"bad drive\"}",
        )
        .unwrap_err();
        assert!(err.to_string().contains("400: bad drive"), "{err}");
        assert!(decode_response(b"garbage").is_err());
    }

    #[tokio::test]
    async fn talks_to_a_server_on_a_unix_socket() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("api.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            for answer in [
                "HTTP/1.1 204 No Content\r\n\r\n",
                "HTTP/1.1 400 Bad Request\r\n\r\n{\"fault_message\":\"nope\"}",
            ] {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap();
                seen.push(String::from_utf8_lossy(&buf[..n]).into_owned());
                s.write_all(answer.as_bytes()).await.unwrap();
            }
            seen
        });
        let api = UdsApi::new(sock);
        api.put("/machine-config", &serde_json::json!({"vcpu_count": 1}))
            .await
            .unwrap();
        let err = api
            .put(
                "/actions",
                &serde_json::json!({"action_type": "InstanceStart"}),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("nope"));
        let seen = server.await.unwrap();
        assert!(seen[0].starts_with("PUT /machine-config "));
        assert!(seen[1].contains("InstanceStart"));
    }

    /// What the real VMM does: it answers and leaves the connection open.
    #[tokio::test]
    async fn does_not_wait_for_the_server_to_close_the_connection() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("api.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = tokio::spawn(async move {
            let mut open = Vec::new();
            for parts in [
                &["HTTP/1.1 204 No Content\r\nServer: Firecracker API\r\n\r\n"][..],
                &[
                    "HTTP/1.1 400 Bad Request\r\nContent-Length: 24\r\n\r\n",
                    "{\"fault_message\":\"nope\"}",
                ],
            ] {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = s.read(&mut buf).await.unwrap();
                for part in parts {
                    s.write_all(part.as_bytes()).await.unwrap();
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                open.push(s);
            }
            open
        });
        let api = UdsApi {
            socket: sock,
            timeout: Duration::from_secs(2),
        };
        api.put("/machine-config", &serde_json::json!({}))
            .await
            .unwrap();
        let err = api
            .put("/actions", &serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("400: nope"), "{err}");
        drop(server.await.unwrap());
    }
}
