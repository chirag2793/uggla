#[cfg(all(feature = "edition-hosted", feature = "edition-local"))]
compile_error!(
    "Features `edition-hosted` and `edition-local` are mutually exclusive; enable only one."
);

/// The host side talks to the guest over a Unix socket, which Windows does not have yet.
#[cfg(not(unix))]
fn main() {
    eprintln!("sandboxd-host is not available on this platform yet: it needs Unix sockets.");
    std::process::exit(2);
}

#[cfg(unix)]
use std::net::SocketAddr;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::Arc;

#[cfg(unix)]
use tracing_subscriber::EnvFilter;
#[cfg(unix)]
use uggla_core::SandboxId;
#[cfg(unix)]
use uggla_sandbox::egress::{EgressPolicyConfig, EgressProxy, HickoryDnsResolver};
#[cfg(unix)]
use uggla_sandbox::host_channel::HostChannelListener;

#[cfg(unix)]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .json()
        .init();

    let sandbox_id = std::env::var("UGGLA_SANDBOX_ID")
        .ok()
        .and_then(|s| s.parse::<uuid::Uuid>().ok())
        .map(SandboxId::from_uuid)
        .unwrap_or_default();

    let channel_sock = PathBuf::from(
        std::env::var("UGGLA_HOST_CHAN_SOCK")
            .unwrap_or_else(|_| format!("/tmp/uggla-sbx-{sandbox_id}/chan.sock")),
    );
    let proxy_addr: SocketAddr = std::env::var("UGGLA_EGRESS_BIND")
        .unwrap_or_else(|_| "127.0.0.1:0".to_string())
        .parse()?;

    // No default: a guessable token would let any local process pose as the guest.
    let start_token: [u8; 32] = hex::decode(
        std::env::var("UGGLA_START_TOKEN_HEX")
            .map_err(|_| "UGGLA_START_TOKEN_HEX must be set")?
            .trim(),
    )?
    .try_into()
    .map_err(|_| "UGGLA_START_TOKEN_HEX must be 32 bytes")?;

    let resolver = Arc::new(HickoryDnsResolver::system_or_default());
    let proxy = EgressProxy::start(
        proxy_addr,
        sandbox_id,
        EgressPolicyConfig::default(),
        resolver,
    )
    .await?;
    let listener = HostChannelListener::bind(&channel_sock, sandbox_id, start_token).await?;

    tracing::info!(
        %sandbox_id,
        channel = %channel_sock.display(),
        egress_proxy = %proxy.local_addr(),
        "sandboxd-host listening for outbound guest connection"
    );

    let mut session = listener.accept_authenticated().await?;
    let health = session.health().await?;
    tracing::info!(%sandbox_id, uptime = health.uptime_secs, "guest authenticated and healthy");

    tokio::signal::ctrl_c().await?;
    proxy.shutdown().await;
    Ok(())
}
