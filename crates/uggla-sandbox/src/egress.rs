use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use hickory_resolver::TokioResolver;
use hickory_resolver::config::ResolverConfig;
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use rustls::ClientConfig;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;
use uggla_core::SandboxId;

#[derive(Debug, Error)]
pub enum EgressError {
    #[error("destination denied by egress policy: {0}")]
    Denied(String),
    #[error("dns resolution failed for {host}: {reason}")]
    Dns { host: String, reason: String },
    #[error("egress rate limit exceeded")]
    RateLimited,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EgressDecision {
    Allowed,
    /// Refused by policy (domain list, private/loopback range, rebinding, redirect).
    Denied,
    /// Permitted by policy, but no validated address could be connected to. Recorded so a
    /// network problem is not mistaken for a policy refusal.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressLogEntry {
    pub sandbox_id: SandboxId,
    pub host: String,
    pub port: u16,
    pub decision: EgressDecision,
}

#[derive(Debug, Clone)]
pub struct EgressPolicyConfig {
    /// Allowed domain suffixes (e.g. `example.com`). Empty = allow all public IPs not in deny list.
    pub allowed_domain_suffixes: Vec<String>,
    /// Blocked domain suffixes; evaluated BEFORE `allowed_domain_suffixes`.
    pub blocked_domain_suffixes: Vec<String>,
    /// Host's own interface IP addresses that must never be reachable by guests.
    pub host_interface_ips: Vec<IpAddr>,
    /// Concurrent active proxied connections per sandbox.
    pub max_concurrent_conns: usize,
    /// Optional per-connection byte cap (bytes/run).
    pub max_bytes_per_conn: Option<u64>,
    /// Optional structured destination log sink for audit/test verification (zero payload content).
    pub destination_log: Option<Arc<std::sync::Mutex<Vec<EgressLogEntry>>>>,
}

impl Default for EgressPolicyConfig {
    fn default() -> Self {
        Self {
            allowed_domain_suffixes: Vec::new(),
            blocked_domain_suffixes: Vec::new(),
            host_interface_ips: Vec::new(),
            max_concurrent_conns: 32,
            max_bytes_per_conn: None,
            destination_log: None,
        }
    }
}

fn record_egress_log(
    policy: &EgressPolicyConfig,
    sandbox_id: SandboxId,
    host: &str,
    port: u16,
    decision: EgressDecision,
) {
    if let Some(sink) = &policy.destination_log
        && let Ok(mut guard) = sink.lock()
    {
        guard.push(EgressLogEntry {
            sandbox_id,
            host: host.to_string(),
            port,
            decision,
        });
    }
}

/// How long the list of this machine's addresses is used before it is read again. A laptop that
/// changes networks, or a server given a new address, must not keep the old list for ever.
const OWN_ADDRESSES_FOR: std::time::Duration = std::time::Duration::from_secs(30);

/// Every address of this machine's own network interfaces. A bot must not reach a service on the
/// host by the host's public address: that connection is local, so no outside firewall sees it.
///
/// A server inside a container sees the container's interfaces only, not the machine's.
fn own_addresses() -> Arc<Vec<IpAddr>> {
    type Cached = Option<(std::time::Instant, Arc<Vec<IpAddr>>)>;
    static CACHE: std::sync::Mutex<Cached> = std::sync::Mutex::new(None);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((read_at, list)) = &*cache
        && read_at.elapsed() < OWN_ADDRESSES_FOR
    {
        return Arc::clone(list);
    }
    let list = match if_addrs::get_if_addrs() {
        Ok(found) => Arc::new(found.into_iter().map(|i| i.ip()).collect()),
        Err(error) => {
            tracing::warn!(%error, "could not read this machine's own addresses");
            // The last list known is better than none.
            cache
                .as_ref()
                .map(|(_, l)| Arc::clone(l))
                .unwrap_or_default()
        }
    };
    *cache = Some((std::time::Instant::now(), Arc::clone(&list)));
    list
}

/// The IPv4 address inside an IPv6 one that a gateway would turn back into IPv4: NAT64
/// (`64:ff9b::/96`) and 6to4 (`2002::/16`).
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = ip.segments();
    let v4 = |hi: u16, lo: u16| Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo));
    match s {
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => Some(v4(hi, lo)),
        [0x2002, hi, lo, ..] => Some(v4(hi, lo)),
        _ => None,
    }
}

/// Checks whether `ip` falls inside any denied private, loopback, link-local,
/// metadata, CGNAT, ULA, multicast, unspecified, IPv4-mapped IPv6, or host-owned IP range.
#[must_use]
pub fn is_denied_ip(ip: IpAddr, host_ips: &[IpAddr]) -> bool {
    if host_ips.contains(&ip) || own_addresses().contains(&ip) {
        return true;
    }

    match ip {
        IpAddr::V4(v4) => is_denied_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped_v4) = v6.to_ipv4_mapped() {
                return is_denied_ip(IpAddr::V4(mapped_v4), host_ips);
            }
            if let Some(compat_v4) = v6.to_ipv4() {
                // Only IPv4-compatible `::a.b.c.d` (not normal IPv6)
                if v6.segments()[0..6] == [0, 0, 0, 0, 0, 0] {
                    return is_denied_ip(IpAddr::V4(compat_v4), host_ips);
                }
            }
            if let Some(v4) = embedded_v4(v6) {
                return is_denied_ip(IpAddr::V4(v4), host_ips);
            }
            is_denied_v6(v6)
        }
    }
}

fn is_denied_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    let is_cgnat = o[0] == 100 && (o[1] & 0b1100_0000) == 64; // 100.64.0.0/10
    let is_zero_net = o[0] == 0; // 0.0.0.0/8
    let is_bench = o[0] == 198 && (o[1] == 18 || o[1] == 19); // 198.18.0.0/15
    let is_reserved_future = o[0] >= 240; // 240.0.0.0/4 (reserved + broadcast)
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_unspecified()
        || ip.is_documentation()
        || is_cgnat
        || is_zero_net
        || is_bench
        || is_reserved_future
}

fn is_denied_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let is_ula = (s[0] & 0xfe00) == 0xfc00; // fc00::/7
    let is_link_local = (s[0] & 0xffc0) == 0xfe80; // fe80::/10
    let is_site_local = (s[0] & 0xffc0) == 0xfec0; // fec0::/10, the old private range
    let is_teredo = s[0] == 0x2001 && s[1] == 0; // 2001::/32, hides an IPv4 address
    let is_local_nat64 = s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1; // 64:ff9b:1::/48
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_ula
        || is_link_local
        || is_site_local
        || is_teredo
        || is_local_nat64
}

#[must_use]
pub fn domain_allowed(host: &str, allowed_suffixes: &[String]) -> bool {
    if allowed_suffixes.is_empty() {
        return true;
    }
    matches_any_suffix(host, allowed_suffixes)
}

fn matches_any_suffix(host: &str, suffixes: &[String]) -> bool {
    let host_lc = host.trim_end_matches('.').to_ascii_lowercase();
    suffixes.iter().any(|suf| {
        let s = suf.trim_start_matches('.').to_ascii_lowercase();
        !s.is_empty() && (host_lc == s || host_lc.ends_with(&format!(".{s}")))
    })
}

/// Whether a block rule names this address. It may be written in another way than the address was
/// asked for (`2001:db8:0::1`), so addresses are compared, not text.
fn ip_blocked(ip: IpAddr, blocked: &[String]) -> bool {
    let ip = ip.to_canonical();
    blocked.iter().any(|rule| {
        rule.trim()
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|r| r.to_canonical() == ip)
    })
}

#[must_use]
pub fn domain_permitted(
    host: &str,
    allowed_suffixes: &[String],
    blocked_suffixes: &[String],
) -> bool {
    if matches_any_suffix(host, blocked_suffixes) {
        return false;
    }
    domain_allowed(host, allowed_suffixes)
}

/// TLS 1.3 minimum client configuration for any session terminated by the proxy.
pub fn proxy_upstream_tls13_config(
    roots: rustls::RootCertStore,
) -> Result<ClientConfig, EgressError> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| EgressError::Denied(format!("tls13 config: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth()
        .pipe(Ok)
}

trait PipeExt: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}
impl<X> PipeExt for X {}

#[async_trait]
pub trait DnsResolver: Send + Sync {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, EgressError>;
}

pub struct HickoryDnsResolver {
    inner: TokioResolver,
}

impl HickoryDnsResolver {
    #[must_use]
    pub fn system_or_default() -> Self {
        let inner = TokioResolver::builder_tokio()
            .and_then(|b| b.build())
            .unwrap_or_else(|_| {
                TokioResolver::builder_with_config(
                    ResolverConfig::default(),
                    TokioRuntimeProvider::default(),
                )
                .build()
                .expect("default DNS resolver config is valid")
            });
        Self { inner }
    }
}

#[async_trait]
impl DnsResolver for HickoryDnsResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, EgressError> {
        let resp = self
            .inner
            .lookup_ip(host)
            .await
            .map_err(|e| EgressError::Dns {
                host: host.to_string(),
                reason: e.to_string(),
            })?;
        let ips: Vec<IpAddr> = resp.iter().collect();
        if ips.is_empty() {
            return Err(EgressError::Dns {
                host: host.to_string(),
                reason: "no addresses returned".into(),
            });
        }
        Ok(ips)
    }
}

/// Host-side policy egress proxy (`CONNECT` tunnel + plain HTTP proxy) that performs its
/// own DNS resolution and validates resolved IPs both after lookup and immediately at `connect()`.
pub struct EgressProxy {
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl EgressProxy {
    pub async fn start(
        bind_addr: SocketAddr,
        sandbox_id: SandboxId,
        policy: EgressPolicyConfig,
        resolver: Arc<dyn DnsResolver>,
    ) -> Result<Self, EgressError> {
        let listener = TcpListener::bind(bind_addr).await?;
        let local_addr = listener.local_addr()?;
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let conn_sem = Arc::new(Semaphore::new(policy.max_concurrent_conns.max(1)));
        let policy = Arc::new(policy);

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _peer)) = accepted else { break; };
                        let Ok(permit) = conn_sem.clone().try_acquire_owned() else {
                            let mut s = stream;
                            let _ = s.write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\n\r\n").await;
                            continue;
                        };
                        let pol = Arc::clone(&policy);
                        let res = Arc::clone(&resolver);
                        tokio::spawn(async move {
                            let _permit = permit;
                            let _ = handle_client(stream, sandbox_id, &pol, res.as_ref()).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            shutdown_tx,
            task,
        })
    }

    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        let _ = (&mut self.task).await;
    }
}

impl Drop for EgressProxy {
    /// A proxy nobody holds any more stops listening.
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn handle_client(
    stream: TcpStream,
    sandbox_id: SandboxId,
    policy: &EgressPolicyConfig,
    resolver: &dyn DnsResolver,
) -> Result<(), EgressError> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    let n = reader.read_line(&mut request_line).await?;
    if n == 0 {
        return Ok(());
    }

    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).await?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        headers.push(line);
    }

    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        let mut inner = reader.into_inner();
        let _ = inner
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            .await;
        return Ok(());
    }

    let method = parts[0];
    let target = parts[1];

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = parse_host_port(target, 443) else {
            let mut inner = reader.into_inner();
            let _ = inner
                .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
                .await;
            return Ok(());
        };

        let mut client = reader.into_inner();
        match connect_validated(sandbox_id, &host, port, policy, resolver).await {
            Ok(mut upstream) => {
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await?;
                relay_with_cap(&mut client, &mut upstream, policy.max_bytes_per_conn).await;
            }
            Err(err) => {
                tracing::warn!(%sandbox_id, %host, port, %err, "egress CONNECT denied");
                let _ = client
                    .write_all(denied_response(&host, denial_reason(&err)).as_bytes())
                    .await;
            }
        }
        return Ok(());
    }

    // Plain HTTP proxy request (`GET http://host:port/path HTTP/1.1`)
    let Some((host, port, path)) = parse_http_proxy_url(target) else {
        let mut inner = reader.into_inner();
        let _ = inner
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            .await;
        return Ok(());
    };

    let mut client = reader.into_inner();
    match connect_validated(sandbox_id, &host, port, policy, resolver).await {
        Ok(mut upstream) => {
            let version = parts.get(2).copied().unwrap_or("HTTP/1.1");
            upstream
                .write_all(format!("{method} {path} {version}\r\n").as_bytes())
                .await?;
            for h in &headers {
                if !h.to_ascii_lowercase().starts_with("proxy-connection:") {
                    upstream.write_all(h.as_bytes()).await?;
                }
            }
            upstream.write_all(b"\r\n").await?;
            if !forward_checked_http_response(&mut client, &mut upstream, policy, resolver).await {
                return Ok(());
            }
            relay_with_cap(&mut client, &mut upstream, policy.max_bytes_per_conn).await;
        }
        Err(err) => {
            tracing::warn!(%sandbox_id, %host, port, %err, "egress HTTP denied");
            let _ = client
                .write_all(denied_response(&host, denial_reason(&err)).as_bytes())
                .await;
        }
    }
    Ok(())
}

/// The reason a person can act on, without the resolved address itself (that stays in the log).
fn denial_reason(err: &EgressError) -> &'static str {
    match err {
        EgressError::Denied(text) if text.contains("allow/block policy") => {
            "not allowed by this bot's site list: blocked, or not on the allowlist"
        }
        EgressError::Denied(text)
            if text.contains("resolved denied ip")
                || text.contains("rebinding")
                || text.contains("denied range") =>
        {
            "resolved to a non-public address; fake-IP DNS from some VPNs and proxies causes this"
        }
        EgressError::Dns { .. } => "the name could not be resolved",
        EgressError::RateLimited => "too many requests; try again shortly",
        _ => "refused by the network policy",
    }
}

/// A 403 that says why, so a bot (and the person reading its steps) sees "blocked: not on the
/// allowlist" or "resolved to a non-public address" instead of a bare 403. The reason travels in a
/// header and a short plain-text body; neither carries anything but the host and the policy reason.
fn denied_response(host: &str, reason: &str) -> String {
    let clean = |text: &str| -> String {
        text.chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect::<String>()
    };
    let body = format!(
        "Blocked by Uggla's network filter: {} ({}).\n",
        clean(host),
        clean(reason)
    );
    format!(
        "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain; charset=utf-8\r\nX-Uggla-Egress-Denied: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        clean(reason),
        body.len(),
        body
    )
}

#[cfg(test)]
mod denied_response_tests {
    use super::denied_response;

    #[test]
    fn says_which_host_and_why_without_breaking_the_head() {
        let out = denied_response("en.wikipedia.org\r\nX-Evil: 1", "not on the allowlist");
        assert!(out.starts_with("HTTP/1.1 403 Forbidden\r\n"));
        assert!(out.contains("Blocked by Uggla's network filter: en.wikipedia.org"));
        assert!(
            !out.contains("\r\nX-Evil"),
            "control characters are stripped: {out}"
        );
        let (head, body) = out.split_once("\r\n\r\n").unwrap();
        assert!(head.contains(&format!("Content-Length: {}", body.len())));
    }
}

async fn relay_with_cap(a: &mut TcpStream, b: &mut TcpStream, max_bytes: Option<u64>) {
    match max_bytes {
        Some(limit) => {
            let (ar, mut aw) = a.split();
            let (br, mut bw) = b.split();
            let mut ar_lim = ar.take(limit);
            let mut br_lim = br.take(limit);
            let c2u = async {
                let r = tokio::io::copy(&mut ar_lim, &mut bw).await;
                let _ = bw.shutdown().await;
                r
            };
            let u2c = async {
                let r = tokio::io::copy(&mut br_lim, &mut aw).await;
                let _ = aw.shutdown().await;
                r
            };
            let _ = tokio::join!(c2u, u2c);
        }
        None => {
            let _ = tokio::io::copy_bidirectional(a, b).await;
        }
    }
}

/// Validates that an HTTP redirect `Location` URL does not target a denied IP or blocked suffix.
pub async fn validate_redirect_url(
    location: &str,
    policy: &EgressPolicyConfig,
    resolver: &dyn DnsResolver,
) -> Result<(), EgressError> {
    let trimmed = location.trim();
    let Some(rest) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    else {
        // Relative redirects stay on the already-validated origin; reject unsafe schemes.
        if trimmed.contains("://") {
            return Err(EgressError::Denied(format!(
                "unsupported redirect scheme: {trimmed}"
            )));
        }
        return Ok(());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let default_port = if trimmed.starts_with("https://") {
        443
    } else {
        80
    };
    let (host, _) = parse_host_port(authority, default_port)
        .ok_or_else(|| EgressError::Denied("malformed redirect URL".into()))?;
    validate_target_ips(&host, policy, resolver).await?;
    Ok(())
}

async fn validate_target_ips(
    host: &str,
    policy: &EgressPolicyConfig,
    resolver: &dyn DnsResolver,
) -> Result<Vec<IpAddr>, EgressError> {
    let trimmed_host = host.trim_matches(|c| c == '[' || c == ']');

    if let Ok(ip) = trimmed_host.parse::<IpAddr>() {
        if !policy.allowed_domain_suffixes.is_empty() {
            return Err(EgressError::Denied(
                "raw IP destination blocked when domain allowlist is active".into(),
            ));
        }
        if ip_blocked(ip, &policy.blocked_domain_suffixes)
            || is_denied_ip(ip, &policy.host_interface_ips)
        {
            return Err(EgressError::Denied(ip.to_string()));
        }
        return Ok(vec![ip]);
    }

    if !domain_permitted(
        trimmed_host,
        &policy.allowed_domain_suffixes,
        &policy.blocked_domain_suffixes,
    ) {
        return Err(EgressError::Denied(format!(
            "domain {trimmed_host} denied by allow/block policy"
        )));
    }

    let initial_ips = resolver.resolve(trimmed_host).await?;
    for ip in &initial_ips {
        if is_denied_ip(*ip, &policy.host_interface_ips) {
            return Err(EgressError::Denied(format!(
                "resolved denied ip {ip} for {trimmed_host}"
            )));
        }
    }

    let connect_ips = resolver.resolve(trimmed_host).await?;
    // Every address must pass: one denied address in the answer refuses the whole name, so
    // a name cannot mix a public address with a private one and hope to be picked.
    for ip in &connect_ips {
        if is_denied_ip(*ip, &policy.host_interface_ips) {
            return Err(EgressError::Denied(format!(
                "dns rebinding detected for {trimmed_host}: {ip}"
            )));
        }
    }
    if connect_ips.is_empty() {
        return Err(EgressError::Dns {
            host: trimmed_host.to_string(),
            reason: "empty connect IP list".into(),
        });
    }
    Ok(connect_ips)
}

/// How long one address gets before the next is tried.
const CONNECT_ATTEMPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

async fn forward_checked_http_response(
    client: &mut TcpStream,
    upstream: &mut TcpStream,
    policy: &EgressPolicyConfig,
    resolver: &dyn DnsResolver,
) -> bool {
    let mut up_reader = BufReader::new(upstream);
    let mut head_bytes = Vec::new();
    let mut status_line = String::new();
    if up_reader.read_line(&mut status_line).await.unwrap_or(0) == 0 {
        return false;
    }
    head_bytes.extend_from_slice(status_line.as_bytes());
    let is_redirect = status_line
        .split_whitespace()
        .nth(1)
        .is_some_and(|c| matches!(c, "301" | "302" | "303" | "307" | "308"));
    let mut location_hdr: Option<String> = None;
    loop {
        let mut line = String::new();
        let n = up_reader.read_line(&mut line).await.unwrap_or(0);
        head_bytes.extend_from_slice(line.as_bytes());
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if is_redirect && line.len() > 9 && line[..9].eq_ignore_ascii_case("location:") {
            location_hdr = Some(line[9..].trim().to_string());
        }
    }
    if is_redirect
        && let Some(ref loc) = location_hdr
        && validate_redirect_url(loc, policy, resolver).await.is_err()
    {
        let _ = client
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await;
        return false;
    }
    let _ = client.write_all(&head_bytes).await;
    true
}

pub async fn connect_validated(
    sandbox_id: SandboxId,
    host: &str,
    port: u16,
    policy: &EgressPolicyConfig,
    resolver: &dyn DnsResolver,
) -> Result<TcpStream, EgressError> {
    let ips = match validate_target_ips(host, policy, resolver).await {
        Ok(ips) => ips,
        Err(err) => {
            tracing::info!(%sandbox_id, qname = %host, result_class = "denied", "egress lookup");
            record_egress_log(policy, sandbox_id, host, port, EgressDecision::Denied);
            return Err(err);
        }
    };

    // IPv4 first: a host without an IPv6 route would otherwise stall on an unreachable AAAA
    // record. Each address was already validated; this only orders and bounds the attempts.
    let mut ordered = ips;
    ordered.sort_by_key(|ip| ip.is_ipv6());
    let mut last_err: Option<EgressError> = None;
    let mut connected = None;
    for ip in ordered {
        match tokio::time::timeout(
            CONNECT_ATTEMPT_TIMEOUT,
            TcpStream::connect(SocketAddr::new(ip, port)),
        )
        .await
        {
            Ok(Ok(stream)) => {
                connected = Some(stream);
                break;
            }
            Ok(Err(e)) => last_err = Some(e.into()),
            Err(_) => {
                last_err = Some(EgressError::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("connect to {ip}:{port} timed out"),
                )));
            }
        }
    }
    let Some(stream) = connected else {
        record_egress_log(policy, sandbox_id, host, port, EgressDecision::Failed);
        return Err(last_err.unwrap_or_else(|| EgressError::Dns {
            host: host.to_string(),
            reason: "no address to connect to".into(),
        }));
    };
    // Verify connected peer address to close any kernel/socket-level rebinding race.
    if let Ok(peer) = stream.peer_addr()
        && is_denied_ip(peer.ip(), &policy.host_interface_ips)
    {
        record_egress_log(policy, sandbox_id, host, port, EgressDecision::Denied);
        return Err(EgressError::Denied(format!(
            "connected peer {} is in denied range",
            peer.ip()
        )));
    }
    tracing::info!(%sandbox_id, qname = %host, result_class = "allowed", "egress lookup");
    record_egress_log(policy, sandbox_id, host, port, EgressDecision::Allowed);
    Ok(stream)
}

pub fn parse_host_port(target: &str, default_port: u16) -> Option<(String, u16)> {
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

pub fn parse_http_proxy_url(url: &str) -> Option<(String, u16, String)> {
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
    /// Default-open contract: with no allow rules every public site is reachable and a block
    /// rule closes only that site and its subdomains. Private ranges, loopback and cloud
    /// metadata stay refused regardless of the rules.
    #[test]
    fn no_allow_rules_means_open_with_a_block_list() {
        let none: Vec<String> = Vec::new();
        let blocked = vec!["evil.com".to_string()];
        assert!(domain_permitted("example.org", &none, &blocked));
        assert!(domain_permitted("www.google.com", &none, &blocked));
        assert!(!domain_permitted("evil.com", &none, &blocked));
        assert!(!domain_permitted("cdn.evil.com", &none, &blocked));
        assert!(domain_permitted("notevil.com", &none, &blocked));

        for ip in [
            "10.0.0.1",
            "192.168.1.1",
            "127.0.0.1",
            "169.254.169.254",
            "::1",
        ] {
            assert!(
                is_denied_ip(ip.parse().unwrap(), &[]),
                "{ip} must stay denied"
            );
        }
    }

    #[test]
    fn this_machines_own_addresses_are_denied() {
        let own = own_addresses();
        assert!(own.contains(&IpAddr::V4(Ipv4Addr::LOCALHOST)), "{own:?}");
        for ip in own.iter() {
            assert!(is_denied_ip(*ip, &[]), "{ip}");
        }
    }

    #[tokio::test]
    async fn a_configured_host_address_can_not_be_connected_to() {
        let host_ip: IpAddr = "93.184.216.34".parse().unwrap();
        let policy = EgressPolicyConfig {
            host_interface_ips: vec![host_ip],
            ..EgressPolicyConfig::default()
        };
        let resolver = StaticResolver(vec![host_ip]);
        for target in ["93.184.216.34", "my-server.example.com"] {
            let res = connect_validated(SandboxId::new(), target, 443, &policy, &resolver).await;
            assert!(
                matches!(res, Err(EgressError::Denied(_))),
                "{target}: {res:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_block_rule_covers_an_address_however_it_is_written() {
        let policy = EgressPolicyConfig {
            blocked_domain_suffixes: vec!["93.184.216.34".into(), "2606:4700:0::1".into()],
            ..EgressPolicyConfig::default()
        };
        let resolver = StaticResolver(Vec::new());
        for target in ["93.184.216.34", "::ffff:93.184.216.34", "[2606:4700::1]"] {
            assert!(
                validate_target_ips(target, &policy, &resolver)
                    .await
                    .is_err(),
                "{target}"
            );
        }
        assert!(
            validate_target_ips("93.184.216.35", &policy, &resolver)
                .await
                .is_ok()
        );
    }

    #[test]
    fn private_addresses_wrapped_in_ipv6_are_denied() {
        for ip in [
            "64:ff9b::10.0.0.1",
            "64:ff9b::169.254.169.254",
            "64:ff9b:1::1",
            "2002:7f00:1::",
            "2002:c0a8:101::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
            "fec0::1",
        ] {
            assert!(is_denied_ip(ip.parse().unwrap(), &[]), "{ip}");
        }
        // The same wrappers around a public address are only another way to reach it.
        assert!(!is_denied_ip("64:ff9b::8.8.8.8".parse().unwrap(), &[]));
        assert!(!is_denied_ip("2606:4700::1111".parse().unwrap(), &[]));
    }

    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct StaticResolver(Vec<IpAddr>);

    #[async_trait]
    impl DnsResolver for StaticResolver {
        async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, EgressError> {
            Ok(self.0.clone())
        }
    }

    struct RebindResolver {
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl DnsResolver for RebindResolver {
        async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, EgressError> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
            } else {
                Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))])
            }
        }
    }

    #[test]
    fn ip_and_domain_and_url_helpers_cover_all_branches() {
        let host_ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5));
        assert!(is_denied_ip(host_ip, &[host_ip]));

        // Allowed public IPv4 & denied IPv4 ranges (RFC1918, CGNAT boundaries, 0/8, bench, doc, bcast, 240/4)
        for allowed_v4 in [
            "1.1.1.1",
            "93.184.216.34",
            "100.63.255.254",
            "100.128.0.1",
            "198.17.0.1",
            "198.20.0.1",
        ] {
            let ip: IpAddr = allowed_v4.parse().unwrap();
            assert!(
                !is_denied_ip(ip, &[]),
                "expected public IPv4 {allowed_v4} allowed"
            );
        }
        for denied_v4 in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.0.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
        ] {
            let ip: IpAddr = denied_v4.parse().unwrap();
            assert!(is_denied_ip(ip, &[]), "expected denied IPv4 {denied_v4}");
        }

        // IPv4-mapped & IPv4-compatible IPv6
        let mapped_priv = Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x0a00, 0x0001);
        assert!(is_denied_ip(IpAddr::V6(mapped_priv), &[]));
        let compat_priv = Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0x0a00, 0x0001);
        assert!(is_denied_ip(IpAddr::V6(compat_priv), &[]));

        // IPv6 ULA, link-local, loopback, unspecified, multicast, public
        assert!(is_denied_ip(IpAddr::V6("fd00::1".parse().unwrap()), &[]));
        assert!(is_denied_ip(IpAddr::V6("fe80::1".parse().unwrap()), &[]));
        assert!(is_denied_ip(IpAddr::V6("::1".parse().unwrap()), &[]));
        assert!(is_denied_ip(IpAddr::V6("::".parse().unwrap()), &[]));
        assert!(is_denied_ip(IpAddr::V6("ff02::1".parse().unwrap()), &[]));
        assert!(!is_denied_ip(
            IpAddr::V6("2606:4700:4700::1111".parse().unwrap()),
            &[]
        ));

        assert!(domain_allowed("api.openai.com", &[]));
        assert!(domain_allowed("api.openai.com.", &[".openai.com".into()]));
        assert!(!domain_allowed("evil.com", &["openai.com".into()]));

        assert_eq!(
            parse_host_port("[2001:db8::1]:8443", 443),
            Some(("2001:db8::1".into(), 8443))
        );
        assert_eq!(
            parse_host_port("[2001:db8::1]", 443),
            Some(("2001:db8::1".into(), 443))
        );
        assert_eq!(parse_host_port("[2001:db8::1]:notaport", 443), None);
        assert_eq!(
            parse_host_port("example.com", 80),
            Some(("example.com".into(), 80))
        );
        assert_eq!(
            parse_http_proxy_url("http://example.com:8080/v1/chat"),
            Some(("example.com".into(), 8080, "/v1/chat".into()))
        );
        assert_eq!(
            parse_http_proxy_url("http://example.com"),
            Some(("example.com".into(), 80, "/".into()))
        );
        assert!(parse_http_proxy_url("https://example.com/a").is_none());

        assert!(proxy_upstream_tls13_config(rustls::RootCertStore::empty()).is_ok());
        let _resolver = HickoryDnsResolver::system_or_default();
    }

    #[tokio::test]
    async fn proxy_handles_malformed_denied_rebind_and_rate_limit() {
        let pol = EgressPolicyConfig {
            allowed_domain_suffixes: vec!["example.com".into()],
            max_concurrent_conns: 16,
            ..Default::default()
        };
        let resolver = Arc::new(RebindResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let proxy = EgressProxy::start(
            "127.0.0.1:0".parse().unwrap(),
            SandboxId::new(),
            pol,
            resolver,
        )
        .await
        .unwrap();
        let addr = proxy.local_addr();

        // Immediate EOF
        let s = TcpStream::connect(addr).await.unwrap();
        drop(s);

        // Malformed request line -> 400
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"ONLYONEWORD\r\n\r\n").await.unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).await.unwrap();
        assert!(buf.contains("400 Bad Request"), "got {buf}");

        // Bad CONNECT target -> 400
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"CONNECT [unclosed HTTP/1.1\r\nHost: bad\r\n\r\n")
            .await
            .unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).await.unwrap();
        assert!(buf.contains("400 Bad Request"), "got {buf}");

        // Bad plain HTTP target -> 400
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /relative HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).await.unwrap();
        assert!(buf.contains("400 Bad Request"), "got {buf}");

        // Denied raw IP with allowlist active via plain HTTP -> 403
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET http://1.1.1.1/test HTTP/1.1\r\nHost: 1.1.1.1\r\n\r\n")
            .await
            .unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).await.unwrap();
        assert!(buf.contains("403 Forbidden"), "got {buf}");

        // Rebinding CONNECT -> 403
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"CONNECT api.example.com:443 HTTP/1.1\r\nHost: api.example.com:443\r\n\r\n")
            .await
            .unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).await.unwrap();
        assert!(buf.contains("403 Forbidden"), "got {buf}");

        // Domain not in allowlist CONNECT & GET -> 403
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"CONNECT evil.org:443 HTTP/1.1\r\nHost: evil.org:443\r\n\r\n")
            .await
            .unwrap();
        let mut buf = String::new();
        s.read_to_string(&mut buf).await.unwrap();
        assert!(buf.contains("403 Forbidden"), "got {buf}");

        // Resolver lookup smoke test (nonexistent domain -> Err or empty)
        let res = HickoryDnsResolver::system_or_default();
        let _ = res.resolve("nonexistent.invalid.").await;

        proxy.shutdown().await;

        // 429 rate limit when max_concurrent_conns == 1 is held open
        let pol_rl = EgressPolicyConfig {
            max_concurrent_conns: 1,
            ..Default::default()
        };
        let proxy_rl = EgressProxy::start(
            "127.0.0.1:0".parse().unwrap(),
            SandboxId::new(),
            pol_rl,
            Arc::new(StaticResolver(vec![])),
        )
        .await
        .unwrap();
        let addr_rl = proxy_rl.local_addr();
        let hold = TcpStream::connect(addr_rl).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let mut second = TcpStream::connect(addr_rl).await.unwrap();
        let mut buf = String::new();
        second.read_to_string(&mut buf).await.unwrap();
        assert!(buf.contains("429 Too Many Requests"), "got {buf}");
        drop(hold);
        proxy_rl.shutdown().await;
    }

    #[tokio::test]
    async fn connect_validated_empty_ips_and_relay_with_cap_work() {
        let pol = EgressPolicyConfig::default();
        let err = connect_validated(
            SandboxId::new(),
            "empty.invalid",
            80,
            &pol,
            &StaticResolver(vec![]),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, EgressError::Dns { .. }));

        // Denied initial resolved IP
        let err = connect_validated(
            SandboxId::new(),
            "priv.invalid",
            80,
            &pol,
            &StaticResolver(vec![IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))]),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, EgressError::Denied(_)));

        // relay_with_cap (Some and None)
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let laddr = listener.local_addr().unwrap();
        let accept_fut = tokio::spawn(async move {
            let (mut s1, _) = listener.accept().await.unwrap();
            let (mut s2, _) = listener.accept().await.unwrap();
            relay_with_cap(&mut s1, &mut s2, Some(4)).await;
        });
        let mut c1 = TcpStream::connect(laddr).await.unwrap();
        let mut c2 = TcpStream::connect(laddr).await.unwrap();
        c1.write_all(b"abcdef").await.unwrap();
        c1.shutdown().await.unwrap();
        c2.shutdown().await.unwrap();
        let mut got = Vec::new();
        c2.read_to_end(&mut got).await.unwrap();
        assert_eq!(got, b"abcd");
        drop(c2);
        accept_fut.await.unwrap();

        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let laddr2 = listener2.local_addr().unwrap();
        let accept_fut2 = tokio::spawn(async move {
            let (mut s1, _) = listener2.accept().await.unwrap();
            let (mut s2, _) = listener2.accept().await.unwrap();
            relay_with_cap(&mut s1, &mut s2, None).await;
        });
        let mut d1 = TcpStream::connect(laddr2).await.unwrap();
        let mut d2 = TcpStream::connect(laddr2).await.unwrap();
        d1.write_all(b"hello!").await.unwrap();
        d1.shutdown().await.unwrap();
        d2.shutdown().await.unwrap();
        let mut got2 = Vec::new();
        d2.read_to_end(&mut got2).await.unwrap();
        assert_eq!(got2, b"hello!");
        drop(d2);
        accept_fut2.await.unwrap();
    }
}

/// Tests written to kill mutants that the nightly mutation run (cargo-mutants on `egress.rs`)
/// reported as missed. They pin down what the network filter refuses and what it tells the person.
#[cfg(test)]
mod mutation_killer_tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct PublicResolver;

    #[async_trait]
    impl DnsResolver for PublicResolver {
        async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, EgressError> {
            Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
        }
    }

    struct RebindingResolver(std::sync::atomic::AtomicUsize);

    #[async_trait]
    impl DnsResolver for RebindingResolver {
        async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, EgressError> {
            let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(vec![if n == 0 {
                IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))
            } else {
                IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))
            }])
        }
    }

    // ---- what a person is told ---------------------------------------------------------

    #[test]
    fn denial_reason_tells_the_person_which_rule_applied() {
        const SITE_LIST: &str =
            "not allowed by this bot's site list: blocked, or not on the allowlist";
        const NON_PUBLIC: &str =
            "resolved to a non-public address; fake-IP DNS from some VPNs and proxies causes this";
        const GENERIC: &str = "refused by the network policy";

        let denied = |text: &str| EgressError::Denied(text.to_string());
        assert_eq!(
            denial_reason(&denied("domain evil.org denied by allow/block policy")),
            SITE_LIST
        );
        // Each of the three texts that mean "resolved to a private address" is enough on its own.
        for text in [
            "resolved denied ip 10.0.0.1 for example.com",
            "dns rebinding detected for example.com: 10.0.0.1",
            "connected peer 10.0.0.1 is in denied range",
        ] {
            assert_eq!(denial_reason(&denied(text)), NON_PUBLIC, "{text}");
        }
        // Anything else is the generic refusal: a raw IP, a TLS problem, an unknown text.
        for text in [
            "10.0.0.1",
            "raw IP destination blocked when domain allowlist is active",
            "tls13 config: nope",
        ] {
            assert_eq!(denial_reason(&denied(text)), GENERIC, "{text}");
        }
        assert_eq!(
            denial_reason(&EgressError::Dns {
                host: "x".into(),
                reason: "y".into()
            }),
            "the name could not be resolved"
        );
        assert_eq!(
            denial_reason(&EgressError::RateLimited),
            "too many requests; try again shortly"
        );
        assert_eq!(
            denial_reason(&EgressError::Io(std::io::Error::other("boom"))),
            GENERIC
        );
    }

    // ---- target validation --------------------------------------------------------------

    #[tokio::test]
    async fn bracketed_ip_literals_are_checked_as_ips() {
        let policy = EgressPolicyConfig::default();
        let err = validate_target_ips("[::1]", &policy, &PublicResolver)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, EgressError::Denied(t) if t == "::1"),
            "{err:?}"
        );
        let err = validate_target_ips("[fd00::1]", &policy, &PublicResolver)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, EgressError::Denied(t) if t == "fd00::1"),
            "{err:?}"
        );
        let err = validate_target_ips("10.0.0.1", &policy, &PublicResolver)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, EgressError::Denied(t) if t == "10.0.0.1"),
            "{err:?}"
        );

        let public: IpAddr = "2606:4700:4700::1111".parse().unwrap();
        assert_eq!(
            validate_target_ips("[2606:4700:4700::1111]", &policy, &PublicResolver)
                .await
                .unwrap(),
            vec![public]
        );

        // With a domain allowlist, no raw IP gets through, public or not.
        let strict = EgressPolicyConfig {
            allowed_domain_suffixes: vec!["example.com".into()],
            ..Default::default()
        };
        let err = validate_target_ips("[2606:4700:4700::1111]", &strict, &PublicResolver)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, EgressError::Denied(t) if t.contains("raw IP")),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn a_name_that_rebinds_to_a_private_address_is_refused() {
        let policy = EgressPolicyConfig::default();
        let resolver = RebindingResolver(std::sync::atomic::AtomicUsize::new(0));
        let err = validate_target_ips("rebind.example.com", &policy, &resolver)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, EgressError::Denied(t) if t.contains("rebinding")),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn redirects_to_blocked_places_are_refused_and_others_pass() {
        let policy = EgressPolicyConfig {
            blocked_domain_suffixes: vec!["evil.com".into()],
            ..Default::default()
        };
        for location in [
            "http://10.0.0.1/admin",
            "https://169.254.169.254/latest/meta-data",
            "http://[::1]:8080/",
            "http://127.0.0.1:9000/x?y=1",
            "  http://192.168.1.1/  ",
            "http://cdn.evil.com/payload",
            "ftp://example.com/file",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_redirect_url(location, &policy, &PublicResolver)
                    .await
                    .is_err(),
                "{location} must be refused"
            );
        }
        for location in [
            "https://example.com/next",
            "http://example.com:8080/next?a=b#frag",
            "/relative/path",
            "relative",
            "",
        ] {
            assert!(
                validate_redirect_url(location, &policy, &PublicResolver)
                    .await
                    .is_ok(),
                "{location} must pass"
            );
        }
    }

    // ---- the destination log ------------------------------------------------------------

    #[tokio::test]
    async fn refused_destinations_are_written_to_the_destination_log() {
        let sink = Arc::new(std::sync::Mutex::new(Vec::new()));
        let policy = EgressPolicyConfig {
            destination_log: Some(Arc::clone(&sink)),
            ..Default::default()
        };
        let sandbox = SandboxId::new();
        let err = connect_validated(sandbox, "10.0.0.1", 8080, &policy, &PublicResolver)
            .await
            .unwrap_err();
        assert!(matches!(err, EgressError::Denied(_)));
        let err = connect_validated(
            sandbox,
            "metadata.internal",
            80,
            &policy,
            &RebindingResolver(Default::default()),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, EgressError::Denied(_)));

        let log = sink.lock().unwrap().clone();
        assert_eq!(
            log,
            vec![
                EgressLogEntry {
                    sandbox_id: sandbox,
                    host: "10.0.0.1".into(),
                    port: 8080,
                    decision: EgressDecision::Denied,
                },
                EgressLogEntry {
                    sandbox_id: sandbox,
                    host: "metadata.internal".into(),
                    port: 80,
                    decision: EgressDecision::Denied,
                },
            ]
        );
    }

    // ---- the proxy ----------------------------------------------------------------------

    async fn ask(addr: SocketAddr, request: &[u8]) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(request).await.unwrap();
        let mut buf = String::new();
        tokio::time::timeout(Duration::from_secs(5), s.read_to_string(&mut buf))
            .await
            .expect("the proxy must answer")
            .unwrap();
        buf
    }

    #[tokio::test]
    async fn a_request_line_without_a_version_is_still_a_request_and_gets_the_policy_answer() {
        let proxy = EgressProxy::start(
            "127.0.0.1:0".parse().unwrap(),
            SandboxId::new(),
            EgressPolicyConfig::default(),
            Arc::new(PublicResolver),
        )
        .await
        .unwrap();
        let addr = proxy.local_addr();

        // Two words are enough to name a target: refused by policy (403), not malformed (400).
        let connect = ask(addr, b"CONNECT 127.0.0.1:443\r\n\r\n").await;
        assert!(connect.starts_with("HTTP/1.1 403 Forbidden"), "{connect}");
        assert!(
            connect.contains("X-Uggla-Egress-Denied: refused by the network policy"),
            "{connect}"
        );
        let get = ask(addr, b"GET http://10.0.0.1/\r\n\r\n").await;
        assert!(get.starts_with("HTTP/1.1 403 Forbidden"), "{get}");

        // One word is malformed.
        let one = ask(addr, b"CONNECT\r\n\r\n").await;
        assert!(one.starts_with("HTTP/1.1 400 Bad Request"), "{one}");
        proxy.shutdown().await;
    }

    #[tokio::test]
    async fn the_denial_names_the_rule_in_the_response_header() {
        let policy = EgressPolicyConfig {
            allowed_domain_suffixes: vec!["example.com".into()],
            ..Default::default()
        };
        let proxy = EgressProxy::start(
            "127.0.0.1:0".parse().unwrap(),
            SandboxId::new(),
            policy,
            Arc::new(PublicResolver),
        )
        .await
        .unwrap();
        let resp = ask(proxy.local_addr(), b"CONNECT evil.org:443 HTTP/1.1\r\n\r\n").await;
        assert!(
            resp.contains("X-Uggla-Egress-Denied: not allowed by this bot's site list"),
            "{resp}"
        );
        proxy.shutdown().await;
    }

    #[tokio::test]
    async fn a_dropped_proxy_stops_listening() {
        let proxy = EgressProxy::start(
            "127.0.0.1:0".parse().unwrap(),
            SandboxId::new(),
            EgressPolicyConfig::default(),
            Arc::new(PublicResolver),
        )
        .await
        .unwrap();
        let addr = proxy.local_addr();
        drop(proxy);
        for _ in 0..100 {
            if TcpStream::connect(addr).await.is_err() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("still listening");
    }

    #[tokio::test]
    async fn shutdown_stops_the_proxy_listening() {
        let proxy = EgressProxy::start(
            "127.0.0.1:0".parse().unwrap(),
            SandboxId::new(),
            EgressPolicyConfig::default(),
            Arc::new(PublicResolver),
        )
        .await
        .unwrap();
        let addr = proxy.local_addr();
        assert!(TcpStream::connect(addr).await.is_ok());
        proxy.shutdown().await;
        assert!(
            TcpStream::connect(addr).await.is_err(),
            "nothing may accept connections after shutdown"
        );
    }

    // ---- the system resolver ------------------------------------------------------------

    #[tokio::test]
    async fn the_system_resolver_returns_addresses_for_localhost() {
        let ips = HickoryDnsResolver::system_or_default()
            .resolve("localhost")
            .await
            .unwrap();
        assert!(!ips.is_empty());
        assert!(ips.iter().all(|ip| ip.is_loopback()), "{ips:?}");
    }

    // ---- redirects in upstream responses ------------------------------------------------

    async fn tcp_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (connected, accepted) = tokio::join!(TcpStream::connect(addr), listener.accept());
        (connected.unwrap(), accepted.unwrap().0)
    }

    /// Feeds `response` to `forward_checked_http_response` as the upstream's answer and returns its
    /// verdict and what the client was sent. The upstream stays open unless `close`.
    async fn forward(response: &[u8], close: bool) -> (bool, Vec<u8>) {
        let (mut upstream_peer, mut upstream) = tcp_pair().await;
        let (mut client_peer, mut client) = tcp_pair().await;
        upstream_peer.write_all(response).await.unwrap();
        if close {
            upstream_peer.shutdown().await.unwrap();
        }
        let policy = EgressPolicyConfig::default();
        let verdict = tokio::time::timeout(
            Duration::from_secs(3),
            forward_checked_http_response(&mut client, &mut upstream, &policy, &PublicResolver),
        )
        .await
        .expect(
            "the response head ends at the blank line; it must not wait for the upstream to close",
        );
        drop(client);
        let mut sent = Vec::new();
        client_peer.read_to_end(&mut sent).await.unwrap();
        drop(upstream_peer);
        (verdict, sent)
    }

    const FORBIDDEN: &[u8] = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";

    #[tokio::test]
    async fn a_redirect_to_a_private_address_is_replaced_by_a_403() {
        for code in ["301", "302", "303", "307", "308"] {
            // Short and long headers around the Location, in any letter case.
            let response = format!(
                "HTTP/1.1 {code} Moved\r\nX: y\r\nLOCATION: http://169.254.169.254/latest\r\nContent-Type: text/html\r\n\r\n"
            );
            let (ok, sent) = forward(response.as_bytes(), false).await;
            assert!(!ok, "{code} to a private address must stop the response");
            assert_eq!(sent, FORBIDDEN, "{code}");
        }
        let (ok, sent) = forward(
            b"HTTP/1.1 302 Found\r\nlocation: http://10.0.0.1/\r\n\r\n",
            false,
        )
        .await;
        assert!(!ok);
        assert_eq!(sent, FORBIDDEN);

        // A Location after other headers, in a head that ends with a bare newline.
        let (ok, sent) = forward(
            b"HTTP/1.1 302 Found\nServer: a\nLocation: http://127.0.0.1:8080/\n\n",
            false,
        )
        .await;
        assert!(!ok);
        assert_eq!(sent, FORBIDDEN);
    }

    #[tokio::test]
    async fn responses_that_are_not_blocked_redirects_are_forwarded_whole() {
        // A public redirect.
        let head = b"HTTP/1.1 302 Found\r\nServer: a\r\nLocation: https://example.com/next\r\nX-Last: z\r\n\r\n";
        let (ok, sent) = forward(head, false).await;
        assert!(ok);
        assert_eq!(sent, head);

        // A relative redirect.
        let head = b"HTTP/1.1 301 Moved\r\nLocation: /next\r\n\r\n";
        let (ok, sent) = forward(head, false).await;
        assert!(ok);
        assert_eq!(sent, head);

        // A Location header only means something on a redirect.
        for status in [
            "200 OK",
            "304 Not Modified",
            "404 Not Found",
            "300 Multiple",
        ] {
            let head = format!("HTTP/1.1 {status}\r\nLocation: http://10.0.0.1/\r\nA: b\r\n\r\n");
            let (ok, sent) = forward(head.as_bytes(), false).await;
            assert!(ok, "{status}");
            assert_eq!(sent, head.as_bytes(), "{status}");
        }

        // Heads that end with a bare newline, or with the connection closing.
        let head = b"HTTP/1.1 200 OK\nA: b\n\n";
        let (ok, sent) = forward(head, false).await;
        assert!(ok);
        assert_eq!(sent, head);
        let (ok, sent) = forward(b"HTTP/1.1 200 OK\r\nA: b\r\n", true).await;
        assert!(ok);
        assert_eq!(sent, b"HTTP/1.1 200 OK\r\nA: b\r\n");
    }

    #[tokio::test]
    async fn an_upstream_that_sends_nothing_ends_the_exchange() {
        let (ok, sent) = forward(b"", true).await;
        assert!(!ok);
        assert!(sent.is_empty());
    }
}
