use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::{Host, Url};

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum OriginError {
    #[error("invalid origin URL: {0}")]
    InvalidUrl(String),
    #[error("unsupported or insecure scheme `{0}`")]
    UnsupportedScheme(String),
    #[error("userinfo not permitted in origin")]
    UserinfoForbidden,
    #[error("invalid or non-canonical host: {0}")]
    InvalidHost(String),
}

/// Canonical `(scheme, punycode_host, port)` origin (`R5` / `SC-005`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NormalizedOrigin {
    scheme: String,
    host: String,
    port: u16,
    canonical: String,
}

impl NormalizedOrigin {
    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.canonical
    }
}

/// Normalizes an origin or page URL to canonical `(scheme, punycode_host, effective_port)`.
///
/// Rejects control characters, whitespace, backslashes in authority, userinfo (`@`),
/// non-`http`/`https` schemes, invalid DNS/punycode labels, and trailing-dot FQDNs.
pub fn normalize_origin(raw: &str) -> Result<NormalizedOrigin, OriginError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        || trimmed.len() > 2048
    {
        return Err(OriginError::InvalidUrl(
            "empty, oversized, or control chars".into(),
        ));
    }
    // Reject backslash authority confusion (`https://allowed.com\@evil.com`) and
    // Unicode compatibility confusable folds (e.g. fullwidth `ｌ` -> `l`) that bypass punycode.
    if let Some((_, after_scheme)) = trimmed.split_once("://") {
        let authority = after_scheme
            .split(&['/', '?', '#'][..])
            .next()
            .unwrap_or(after_scheme);
        if authority.contains('\\') || authority.contains('@') {
            return Err(OriginError::UserinfoForbidden);
        }
        let raw_host = if authority.starts_with('[') {
            authority
        } else {
            authority.split(':').next().unwrap_or(authority)
        };
        for label in raw_host.split('.') {
            if !label.is_ascii() {
                let ascii = idna::domain_to_ascii_strict(label)
                    .map_err(|e| OriginError::InvalidHost(format!("{label}: {e:?}")))?;
                if !ascii.to_ascii_lowercase().starts_with("xn--") {
                    return Err(OriginError::InvalidHost(format!(
                        "unicode compatibility homograph label rejected: {label}"
                    )));
                }
            }
        }
    }

    let url = Url::parse(trimmed).map_err(|e| OriginError::InvalidUrl(e.to_string()))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(OriginError::UserinfoForbidden);
    }

    let scheme = url.scheme().to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err(OriginError::UnsupportedScheme(scheme));
    }

    let port = url
        .port_or_known_default()
        .ok_or_else(|| OriginError::UnsupportedScheme(scheme.clone()))?;

    let host_str = match url.host() {
        Some(Host::Domain(dom)) => {
            if dom.is_empty() || dom.ends_with('.') {
                return Err(OriginError::InvalidHost(dom.to_string()));
            }
            let ascii = idna::domain_to_ascii_strict(dom)
                .map_err(|e| OriginError::InvalidHost(format!("{dom}: {e:?}")))?;
            if ascii.is_empty() || ascii.ends_with('.') {
                return Err(OriginError::InvalidHost(ascii));
            }
            ascii.to_ascii_lowercase()
        }
        Some(Host::Ipv4(ip)) => ip.to_string(),
        Some(Host::Ipv6(ip)) => format!("[{ip}]"),
        None => return Err(OriginError::InvalidHost("missing host".into())),
    };

    let canonical = format!("{scheme}://{host_str}:{port}");
    Ok(NormalizedOrigin {
        scheme,
        host: host_str,
        port,
        canonical,
    })
}

/// Strictly compares a bound grant origin against an observed candidate origin/URL (`R5` / `SC-005`).
#[must_use]
pub fn origin_matches(bound_origin: &str, candidate_origin: &str) -> bool {
    let Ok(bound) = normalize_origin(bound_origin) else {
        return false;
    };
    let Ok(candidate) = normalize_origin(candidate_origin) else {
        return false;
    };
    bound == candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_origin_accessors_and_canonical_boundaries() {
        let ok = normalize_origin("HTTPS://App.Example.COM:8443/login?next=1").unwrap();
        assert_eq!(ok.scheme(), "https");
        assert_eq!(ok.host(), "app.example.com");
        assert_eq!(ok.port(), 8443);
        assert_eq!(ok.as_str(), "https://app.example.com:8443");

        let exact_2048 = format!("https://example.com/{}", "a".repeat(2048 - 20));
        assert_eq!(exact_2048.len(), 2048);
        assert!(normalize_origin(&exact_2048).is_ok());
        assert!(normalize_origin(&format!("{exact_2048}a")).is_err());

        assert!(normalize_origin("").is_err());
        assert!(normalize_origin("https://bad host.example.com").is_err());
        assert!(normalize_origin("https://bad\nhost.example.com").is_err());
        assert!(normalize_origin("ftp://example.com").is_err());
        assert!(normalize_origin("https://user@example.com").is_err());
        assert!(normalize_origin("https://example.com\\@evil.com").is_err());
        assert!(normalize_origin("https://example.com./path").is_err());
        assert!(normalize_origin("https://\u{ff4c}ogin.example.com").is_err());
        assert!(normalize_origin("https://m\u{fc}nchen.de").is_ok());

        let v4 = normalize_origin("http://127.0.0.1:8080/api").unwrap();
        assert_eq!(v4.host(), "127.0.0.1");
        assert_eq!(v4.port(), 8080);

        let v6 = normalize_origin("https://[::1]/a").unwrap();
        assert_eq!(v6.host(), "[::1]");
        assert_eq!(v6.port(), 443);

        assert!(origin_matches(
            "https://app.example.com",
            "https://APP.EXAMPLE.COM:443/x"
        ));
        assert!(!origin_matches(
            "https://app.example.com",
            "http://app.example.com"
        ));
        assert!(!origin_matches("not-a-url", "https://app.example.com"));
        assert!(!origin_matches("https://app.example.com", "not-a-url"));
    }

    /// Each of these is also refused further on for some inputs, so the errors are checked.
    #[test]
    fn each_early_check_rejects_on_its_own() {
        assert!(matches!(
            normalize_origin("https://bad host.example.com"),
            Err(OriginError::InvalidUrl(reason)) if reason.contains("control chars")
        ));
        // Nothing after the URL parser would refuse these two.
        for raw in ["https://@example.com", "https://example.com\\path"] {
            assert_eq!(
                normalize_origin(raw),
                Err(OriginError::UserinfoForbidden),
                "{raw}"
            );
        }
        // Without `//` the authority check does not run.
        assert_eq!(
            normalize_origin("https:user@example.com"),
            Err(OriginError::UserinfoForbidden)
        );
    }
}
