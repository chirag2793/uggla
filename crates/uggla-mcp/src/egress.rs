//! Per-connector egress allowlist enforcement and SSRF guard (`R6` / `FR-009` / `SC-004`).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use reqwest::redirect::Policy;
use uggla_sandbox::egress::{
    DnsResolver, HickoryDnsResolver, domain_allowed, is_denied_ip, proxy_upstream_tls13_config,
};
use url::Url;

use crate::error::McpError;
use crate::manifest::ConnectorManifest;

/// Enforces manifest-declared `[egress].domains` plus SSRF IP deny rules
/// (`is_denied_ip` for private, loopback, link-local, metadata, CGNAT, ULA, and host IPs).
#[derive(Debug, Clone)]
pub struct ConnectorEgressGuard {
    allowed_domains: Vec<String>,
    host_interface_ips: Vec<IpAddr>,
    allow_loopback_for_test: bool,
}

impl ConnectorEgressGuard {
    /// Builds an egress guard restricted strictly to `manifest.egress.domains`.
    #[must_use]
    pub fn from_manifest(manifest: &ConnectorManifest) -> Self {
        Self::new(manifest.egress.domains.clone())
    }

    /// Builds an egress guard for an explicit domain allowlist.
    ///
    /// An empty allowlist fails closed (denies all hosts).
    #[must_use]
    pub fn new(allowed_domains: Vec<String>) -> Self {
        Self {
            allowed_domains,
            host_interface_ips: Vec::new(),
            allow_loopback_for_test: false,
        }
    }

    /// Opt-in flag strictly for local mock tests against `127.0.0.1` / `localhost`.
    /// Disabled by default.
    #[must_use]
    pub fn with_allow_loopback_for_test(mut self, allow: bool) -> Self {
        self.allow_loopback_for_test = allow;
        self
    }

    /// Configures host interface IPs that must never be reachable by connectors.
    #[must_use]
    pub fn with_host_interface_ips(mut self, ips: Vec<IpAddr>) -> Self {
        self.host_interface_ips = ips;
        self
    }

    /// Returns the configured domain allowlist.
    #[must_use]
    pub fn allowed_domains(&self) -> &[String] {
        &self.allowed_domains
    }

    /// Checks whether `host` is allowed by the manifest domain allowlist (fail-closed if empty).
    pub fn check_host(&self, host: &str) -> Result<(), McpError> {
        let trimmed = host.trim().trim_matches(|c| c == '[' || c == ']');
        if trimmed.is_empty() {
            return Err(McpError::EgressDenied("empty host".into()));
        }
        if self.allowed_domains.is_empty() {
            return Err(McpError::EgressDenied(
                "connector egress allowlist is empty".into(),
            ));
        }

        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            if self.allow_loopback_for_test
                && ip.is_loopback()
                && self
                    .allowed_domains
                    .iter()
                    .any(|d| d == trimmed || d.eq_ignore_ascii_case("localhost"))
            {
                return Ok(());
            }
            return Err(McpError::EgressDenied(format!(
                "raw IP literal `{trimmed}` is denied by connector egress policy"
            )));
        }

        if !domain_allowed(trimmed, &self.allowed_domains) {
            return Err(McpError::EgressDenied(format!(
                "domain `{trimmed}` is not in manifest [egress].domains"
            )));
        }
        Ok(())
    }

    /// Validates `raw_url` against scheme, manifest domain allowlist, and DNS/SSRF IP checks
    /// using the provided `resolver`.
    pub async fn validate_url_with_resolver(
        &self,
        raw_url: &str,
        resolver: &dyn DnsResolver,
    ) -> Result<(Url, Vec<IpAddr>), McpError> {
        let parsed = Url::parse(raw_url)
            .map_err(|e| McpError::EgressDenied(format!("invalid url `{raw_url}`: {e}")))?;

        let host = parsed
            .host_str()
            .ok_or_else(|| McpError::EgressDenied("url missing host".into()))?;
        let trimmed_host = host.trim_matches(|c| c == '[' || c == ']');

        let scheme = parsed.scheme();
        let is_loopback_host = trimmed_host.eq_ignore_ascii_case("localhost")
            || trimmed_host
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if scheme != "https"
            && !(self.allow_loopback_for_test && scheme == "http" && is_loopback_host)
        {
            return Err(McpError::EgressDenied(format!(
                "scheme `{scheme}` is denied for `{trimmed_host}`"
            )));
        }

        self.check_host(trimmed_host)?;

        if let Ok(ip) = trimmed_host.parse::<IpAddr>() {
            if is_denied_ip(ip, &self.host_interface_ips)
                && !(self.allow_loopback_for_test && ip.is_loopback())
            {
                return Err(McpError::EgressDenied(format!(
                    "resolved denied ip {ip} for `{trimmed_host}`"
                )));
            }
            return Ok((parsed, vec![ip]));
        }

        if self.allow_loopback_for_test && trimmed_host.eq_ignore_ascii_case("localhost") {
            return Ok((parsed, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]));
        }

        let ips = resolver.resolve(trimmed_host).await.map_err(|e| {
            McpError::EgressDenied(format!("dns check failed for `{trimmed_host}`: {e}"))
        })?;

        for ip in &ips {
            if is_denied_ip(*ip, &self.host_interface_ips)
                && !(self.allow_loopback_for_test && ip.is_loopback())
            {
                return Err(McpError::EgressDenied(format!(
                    "ssrf guard blocked resolved ip {ip} for `{trimmed_host}`"
                )));
            }
        }

        Ok((parsed, ips))
    }

    /// Validates `raw_url` using the system [`HickoryDnsResolver`].
    pub async fn validate_url(&self, raw_url: &str) -> Result<(Url, Vec<IpAddr>), McpError> {
        let resolver = HickoryDnsResolver::system_or_default();
        self.validate_url_with_resolver(raw_url, &resolver).await
    }

    /// Builds a hardened TLS 1.3 `reqwest::Client` with redirects disabled so upstream HTTP
    /// 302 responses cannot pivot egress to an undeclared domain.
    pub fn build_tls13_client(&self) -> Result<reqwest::Client, McpError> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_cfg = proxy_upstream_tls13_config(roots)
            .map_err(|e| McpError::EgressDenied(format!("tls13 client config failed: {e}")))?;

        reqwest::Client::builder()
            .use_preconfigured_tls(tls_cfg)
            .redirect(Policy::none())
            .build()
            .map_err(|e| McpError::Transport(format!("failed to build http client: {e}")))
    }

    /// Validates `raw_url` and builds a `reqwest::Client` pinned to the validated IP
    /// addresses to prevent DNS rebinding (TOCTOU) between validation and TCP connect. All of
    /// them are pinned, so a computer without IPv6 still reaches a host that lists IPv6 first.
    pub async fn build_pinned_client_for_url(
        &self,
        raw_url: &str,
        resolver: &dyn DnsResolver,
    ) -> Result<(Url, reqwest::Client), McpError> {
        let (parsed, ips) = self.validate_url_with_resolver(raw_url, resolver).await?;
        if ips.is_empty() {
            return Err(McpError::EgressDenied("no validated ip returned".into()));
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| McpError::EgressDenied("url missing host".into()))?;
        let port = parsed.port_or_known_default().unwrap_or(443);

        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_cfg = proxy_upstream_tls13_config(roots)
            .map_err(|e| McpError::EgressDenied(format!("tls13 client config failed: {e}")))?;

        let mut builder = reqwest::Client::builder()
            .use_preconfigured_tls(tls_cfg)
            .redirect(Policy::none());
        if host.parse::<IpAddr>().is_err() {
            let addrs: Vec<_> = ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
            builder = builder.resolve_to_addrs(host, &addrs);
        }
        let client = builder
            .build()
            .map_err(|e| McpError::Transport(format!("failed to build pinned http client: {e}")))?;
        Ok((parsed, client))
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use uggla_sandbox::egress::EgressError;

    use super::*;

    /// Lists an address nothing listens on before the one that works.
    struct TwoAddresses;

    #[async_trait]
    impl DnsResolver for TwoAddresses {
        async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, EgressError> {
            Ok(vec![
                IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
            ])
        }
    }

    #[tokio::test]
    async fn the_pinned_client_falls_back_to_the_next_validated_address() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "https://two.test:{}/",
            listener.local_addr().unwrap().port()
        );
        let guard =
            ConnectorEgressGuard::new(vec!["two.test".into()]).with_allow_loopback_for_test(true);
        let (url, client) = guard
            .build_pinned_client_for_url(&url, &TwoAddresses)
            .await
            .unwrap();
        // The request fails at TLS (nothing speaks it here); reaching the listener is the point.
        let request = tokio::spawn(async move { client.get(url).send().await });
        tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept())
            .await
            .expect("the second address was never tried")
            .unwrap();
        request.abort();
    }
}
