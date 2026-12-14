use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use uggla_core::SandboxId;

use crate::{ChannelEndpoint, connect_channel};
use uggla_sandbox::protocol::{
    Frame, Message, PROTO_VERSION, compute_hello_mac, read_frame, write_frame,
};

/// Runs the in-guest loopback HTTP/CONNECT proxy that tunnels outbound browser connections
/// strictly over the authenticated host channel UDS (`network_mode: none` stays preserved).
pub async fn serve_loopback_proxy_bridge(
    listen_addr: &str,
    channel: impl Into<ChannelEndpoint>,
    sandbox_id: SandboxId,
    start_token: [u8; 32],
) -> std::io::Result<std::net::SocketAddr> {
    let channel_socket: ChannelEndpoint = channel.into();
    let listener = TcpListener::bind(listen_addr).await?;
    let addr = listener.local_addr()?;

    tokio::spawn(async move {
        loop {
            let Ok((client, _)) = listener.accept().await else {
                break;
            };
            let sock = channel_socket.clone();
            tokio::spawn(async move {
                let _ = handle_browser_proxy_conn(client, &sock, sandbox_id, start_token).await;
            });
        }
    });
    Ok(addr)
}

async fn handle_browser_proxy_conn(
    client: TcpStream,
    channel_socket: &ChannelEndpoint,
    sandbox_id: SandboxId,
    start_token: [u8; 32],
) -> std::io::Result<()> {
    let mut reader = BufReader::new(client);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).await? == 0 {
        return Ok(());
    }
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        headers.push(line);
    }

    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        let mut s = reader.into_inner();
        let _ = s
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            .await;
        return Ok(());
    }
    let method = parts[0];
    let target = parts[1];

    let (host, port, path_opt) = if method.eq_ignore_ascii_case("CONNECT") {
        let Some((h, p)) = parse_host_port(target, 443) else {
            return Ok(());
        };
        (h, p, None)
    } else if let Some((h, p, path)) = parse_http_url(target) {
        (h, p, Some(path))
    } else {
        let mut s = reader.into_inner();
        let _ = s
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            .await;
        return Ok(());
    };

    let mut chan = connect_channel(channel_socket).await?;
    let nonce: [u8; 16] = rand::random();
    let mac = compute_hello_mac(&start_token, sandbox_id, &nonce);

    write_frame(
        &mut chan,
        &Frame {
            id: 1,
            message: Message::ProxyConnect {
                proto_version: PROTO_VERSION,
                sandbox_id,
                nonce,
                mac,
                target_host: host,
                target_port: port,
            },
        },
    )
    .await
    .map_err(std::io::Error::other)?;

    let ack = read_frame(&mut chan).await.map_err(std::io::Error::other)?;
    // Bytes the reader already pulled past the headers (the start of a POST body, or early TLS
    // data) belong to the tunnel; dropping them would corrupt the request.
    let buffered = reader.buffer().to_vec();
    let mut client = reader.into_inner();
    match ack.message {
        Message::ProxyConnectAck { ok: true, .. } => {
            if let Some(path) = path_opt {
                let version = parts.get(2).copied().unwrap_or("HTTP/1.1");
                chan.write_all(format!("{method} {path} {version}\r\n").as_bytes())
                    .await?;
                for h in &headers {
                    if !h.to_ascii_lowercase().starts_with("proxy-connection:") {
                        chan.write_all(h.as_bytes()).await?;
                    }
                }
                chan.write_all(b"\r\n").await?;
            } else {
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await?;
            }
            if !buffered.is_empty() {
                chan.write_all(&buffered).await?;
            }
            let _ = tokio::io::copy_bidirectional(&mut client, &mut chan).await;
        }
        _ => {
            let _ = client
                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .await;
        }
    }
    Ok(())
}

fn parse_host_port(target: &str, default_port: u16) -> Option<(String, u16)> {
    if let Some(rest) = target.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse().ok()?
        } else {
            default_port
        };
        return Some((host.to_string(), port));
    }
    if let Some((h, p)) = target.rsplit_once(':')
        && !h.contains(':')
    {
        return Some((h.to_string(), p.parse().ok()?));
    }
    Some((target.to_string(), default_port))
}

fn parse_http_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = parse_host_port(authority, 80)?;
    Some((host, port, path.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tokio::io::AsyncReadExt;

    #[test]
    fn proxy_url_and_host_port_parsers_handle_ipv6_and_ports() {
        assert_eq!(
            parse_host_port("example.com:8443", 443),
            Some(("example.com".into(), 8443))
        );
        assert_eq!(
            parse_host_port("[2001:db8::1]:9000", 443),
            Some(("2001:db8::1".into(), 9000))
        );
        assert_eq!(
            parse_host_port("[2001:db8::1]", 443),
            Some(("2001:db8::1".into(), 443))
        );
        assert_eq!(
            parse_http_url("http://example.org:8080/a/b"),
            Some(("example.org".into(), 8080, "/a/b".into()))
        );
        assert!(parse_http_url("https://example.org/").is_none());
    }

    #[tokio::test]
    async fn proxy_bridge_rejects_malformed_request_with_400() {
        let addr = serve_loopback_proxy_bridge(
            "127.0.0.1:0",
            PathBuf::from("/nonexistent"),
            SandboxId::new(),
            [0x11u8; 32],
        )
        .await
        .unwrap();
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"BADLINE\r\n\r\n").await.unwrap();
        let mut buf = [0u8; 256];
        let n = s.read(&mut buf).await.unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).contains("400 Bad Request"));
    }

    /// A fake host end of the channel: authenticates nothing, acks the tunnel, then records
    /// everything the bridge forwards.
    async fn fake_host(sock: PathBuf) -> tokio::task::JoinHandle<Vec<u8>> {
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        tokio::spawn(async move {
            let (mut st, _) = listener.accept().await.unwrap();
            let req = read_frame(&mut st).await.unwrap();
            assert!(matches!(req.message, Message::ProxyConnect { .. }));
            write_frame(
                &mut st,
                &Frame {
                    id: req.id,
                    message: Message::ProxyConnectAck {
                        ok: true,
                        error: None,
                    },
                },
            )
            .await
            .unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 1024];
            while let Ok(n) = st.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
                if got.windows(5).any(|w| w == b"hello") {
                    break;
                }
            }
            got
        })
    }

    #[tokio::test]
    async fn plain_http_post_body_sent_with_the_headers_is_not_dropped() {
        // The bridge reads the request head through a buffered reader. Bytes it has already
        // pulled past the blank line are the start of the body and must reach the host.
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("chan.sock");
        let host = fake_host(sock.clone()).await;
        let addr = serve_loopback_proxy_bridge("127.0.0.1:0", sock, SandboxId::new(), [7u8; 32])
            .await
            .unwrap();

        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(
            b"POST http://example.test/form HTTP/1.1\r\nHost: example.test\r\nContent-Length: 5\r\n\r\nhello",
        )
        .await
        .unwrap();
        let forwarded = tokio::time::timeout(std::time::Duration::from_secs(5), host)
            .await
            .expect("host should receive the request")
            .unwrap();
        let text = String::from_utf8_lossy(&forwarded);
        assert!(text.starts_with("POST /form HTTP/1.1\r\n"), "{text}");
        assert!(
            text.ends_with("\r\n\r\nhello"),
            "body was dropped: {text:?}"
        );
        assert!(!text.to_ascii_lowercase().contains("proxy-connection"));
    }
}
