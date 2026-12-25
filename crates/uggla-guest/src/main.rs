//! `sandboxd`, the daemon inside a bot computer. It runs only in the Linux guest.

#[cfg(not(unix))]
fn main() {
    eprintln!("sandboxd runs inside the Linux guest image only.");
    std::process::exit(1);
}

#[cfg(unix)]
use std::path::PathBuf;

#[cfg(unix)]
use tracing_subscriber::EnvFilter;
#[cfg(unix)]
use uggla_core::SandboxId;
#[cfg(unix)]
use uggla_guest::browser::{BrowserEngine, ChromiumSettings};
#[cfg(unix)]
use uggla_guest::{ChannelEndpoint, GuestConfig, run_guest_on};

#[cfg(unix)]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // `sandboxd relay` is the container's first process when the host reaches the guest through
    // Docker's attach stream. It must not print anything: stdout is the channel.
    // nosemgrep: rust.lang.security.args.args -- picks the `relay` mode only; argv[0] is unused.
    if std::env::args().nth(1).as_deref() == Some("relay") {
        let sock = PathBuf::from(
            std::env::var("UGGLA_CHAN_SOCK")
                .unwrap_or_else(|_| "/run/uggla-chan/chan.sock".to_string()),
        );
        let code = uggla_guest::relay::run_relay(&sock).await?;
        std::process::exit(code);
    }
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .json()
        .init();

    // A microVM guest learns who it is from its read-only boot config drive and dials the host
    // over vsock; a container guest gets the same facts in its environment and a Unix socket.
    let (sandbox_id, start_token, endpoint) = match std::env::var_os("UGGLA_BOOT_CONFIG_DEVICE") {
        Some(device) => {
            use std::io::Read as _;
            let mut raw = vec![0u8; uggla_sandbox::microvm_boot::BOOT_CONFIG_BYTES];
            std::fs::File::open(&device)?.read_exact(&mut raw)?;
            let boot = uggla_sandbox::microvm_boot::MicroVmBootConfig::decode(&raw)?;
            let token = boot.start_token()?;
            let endpoint = ChannelEndpoint::Vsock {
                cid: boot.host_cid,
                port: boot.channel_port,
            };
            (boot.sandbox_id, token, endpoint)
        }
        None => {
            let sock_path = PathBuf::from(
                std::env::var("UGGLA_CHAN_SOCK")
                    .unwrap_or_else(|_| "/run/uggla-chan/chan.sock".to_string()),
            );
            let sandbox_id_str = std::env::var("UGGLA_SANDBOX_ID")?;
            let sandbox_id = SandboxId::from_uuid(sandbox_id_str.parse()?);
            let token_hex = std::env::var("UGGLA_START_TOKEN_HEX")?;
            let token_vec = hex::decode(token_hex.trim())?;
            let start_token: [u8; 32] = token_vec
                .try_into()
                .map_err(|_| "UGGLA_START_TOKEN_HEX must be 64 hex chars")?;
            (sandbox_id, start_token, ChannelEndpoint::Unix(sock_path))
        }
    };
    let workspace_root = PathBuf::from(
        std::env::var("UGGLA_WORKSPACE").unwrap_or_else(|_| "/workspace".to_string()),
    );

    // The browser is chosen explicitly. A real Chromium needs its binary and the loopback proxy;
    // the HTTP-only stand-in exists for tests and must be asked for by name. An image with no
    // browser reports that plainly instead of pretending to have one.
    let engine = match std::env::var("UGGLA_BROWSER_BIN") {
        Ok(bin) if !bin.is_empty() => BrowserEngine::Chromium(ChromiumSettings {
            local: None,
            bin: PathBuf::from(bin),
            proxy_addr: std::env::var("UGGLA_PROXY_LISTEN")
                .unwrap_or_else(|_| "127.0.0.1:8888".to_string()),
            devtools_port: std::env::var("UGGLA_DEVTOOLS_PORT")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or(9222),
            on_desktop: matches!(
                std::env::var("UGGLA_BROWSER_ON_DESKTOP").as_deref(),
                Ok("1" | "true" | "on")
            ),
        }),
        _ if std::env::var("UGGLA_BROWSER_TEST_DOUBLE").as_deref() == Ok("1") => {
            BrowserEngine::TestDouble
        }
        _ => BrowserEngine::Disabled,
    };

    // Shell tools need the way out through the host's proxy too. With Chromium it is started
    // along with the browser.
    if !matches!(engine, BrowserEngine::Chromium(_))
        && let Ok(listen) = std::env::var("UGGLA_PROXY_LISTEN")
    {
        uggla_guest::proxy_bridge::serve_loopback_proxy_bridge(
            &listen,
            endpoint.clone(),
            sandbox_id,
            start_token,
        )
        .await?;
    }

    let channel_socket = match &endpoint {
        ChannelEndpoint::Unix(path) => path.clone(),
        ChannelEndpoint::Vsock { .. } => PathBuf::from("/nonexistent-vsock-guest"),
    };
    run_guest_on(
        GuestConfig {
            sandbox_id,
            start_token,
            channel_socket,
            workspace_root,
        },
        engine,
        endpoint,
    )
    .await?;

    Ok(())
}
