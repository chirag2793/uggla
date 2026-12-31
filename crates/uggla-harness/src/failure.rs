//! What kind of failure an error of a harness is.
//!
//! The kind a program names itself (`errorKind`, a JSON-RPC code) comes before its words.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::acp::AcpError;
use crate::quota;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// Nobody is signed in, or the key is not a valid one (401).
    SignedOut,
    /// The provider refuses this account or key (403).
    Refused,
    /// A used-up quota or a rate limit.
    RateLimit,
    /// The program, or the agent inside it, is gone: only a new session helps.
    Gone,
    /// The provider refused this harness a moment ago, so it is not started.
    Paused,
    Other,
}

/// A number in a message is a status only next to a word that says so: "403 files" is not one.
fn status(code: &str, words: &str) -> Regex {
    Regex::new(&format!(
        r"(?i)(?:\b(?:error|status|code|http)\W{{0,4}}(?:code\W{{0,4}})?{code}\b|\b{code}\W{{1,4}}(?:{words}))"
    ))
    .expect("valid pattern")
}

static REFUSED: LazyLock<Regex> = LazyLock::new(|| status("403", "forbidden|permission"));
static UNAUTHORIZED: LazyLock<Regex> = LazyLock::new(|| status("401", "unauthorized|invalid|auth"));
static SIGN_IN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)authentication (?:is )?(?:required|failed|error)|failed to authenticate|authentication_|\bnot (?:logged|signed) in\b|\b(?:log|sign)[ -]in\b|/login\b|\blogin (?:required|expired)|\bunauthenticated\b|\bunauthorized\b|invalid (?:x-)?api[ -]key|api key (?:is )?(?:not valid|invalid|missing)",
    )
    .expect("valid pattern")
});
static GONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)start a new session|session has ended|process (?:exited|died|ended|terminated)|(?:session|conversation) not found|not ready for writing",
    )
    .expect("valid pattern")
});
static ALREADY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)already (?:been )?(?:authenticated|logged in|signed in)")
        .expect("valid pattern")
});

/// Whether `message` says that the provider refuses the account.
pub(crate) fn says_refused(message: &str) -> bool {
    message.contains("PERMISSION_DENIED") || REFUSED.is_match(message)
}

fn kind(data: Option<&Value>) -> Option<&str> {
    data?.get("errorKind")?.as_str()
}

impl AcpError {
    #[must_use]
    pub fn failure(&self) -> Failure {
        let (code, message, data) = match self {
            Self::Closed | Self::Io(_) => return Failure::Gone,
            Self::Paused { .. } => return Failure::Paused,
            Self::Rpc {
                code,
                message,
                data,
            } => (*code, message, data.as_ref()),
            _ => return Failure::Other,
        };
        match kind(data) {
            Some("rate_limit") => return Failure::RateLimit,
            Some("authentication_failed") if REFUSED.is_match(message) => return Failure::Refused,
            Some("authentication_failed") => return Failure::SignedOut,
            Some("oauth_org_not_allowed") => return Failure::Refused,
            Some("transport_lost" | "worker_shutdown") => return Failure::Gone,
            _ => {}
        }
        if ALREADY.is_match(message) {
            return Failure::Other;
        }
        let text = self.to_string();
        if says_refused(&text) {
            Failure::Refused
        } else if code == -32003 || quota::is_quota_error(&text) {
            Failure::RateLimit
        // The code ACP keeps for "authentication required".
        } else if code == -32000 || UNAUTHORIZED.is_match(&text) || SIGN_IN.is_match(&text) {
            Failure::SignedOut
        } else if GONE.is_match(&text) {
            Failure::Gone
        } else {
            Failure::Other
        }
    }

    /// True when the agent refused because nobody is signed in.
    #[must_use]
    pub fn is_auth_required(&self) -> bool {
        self.failure() == Failure::SignedOut
    }

    /// The agent only says that it is signed in as it is.
    #[must_use]
    pub fn is_already_signed_in(&self) -> bool {
        matches!(self, Self::Rpc { message, .. } if ALREADY.is_match(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(code: i64, message: &str, data: Option<Value>) -> Failure {
        AcpError::Rpc {
            code,
            message: message.into(),
            data,
        }
        .failure()
    }

    #[test]
    fn what_a_program_names_itself_counts_first() {
        let k = |k: &str| Some(json!({ "errorKind": k }));
        assert_eq!(of(-32603, "Oops", k("rate_limit")), Failure::RateLimit);
        assert_eq!(
            of(-32603, "Oops", k("authentication_failed")),
            Failure::SignedOut
        );
        assert_eq!(
            of(
                -32603,
                "API Error: 403 Forbidden",
                k("authentication_failed")
            ),
            Failure::Refused
        );
        assert_eq!(of(-32603, "Oops", k("transport_lost")), Failure::Gone);
        assert_eq!(of(-32603, "Oops", k("server_error")), Failure::Other);
        assert_eq!(of(-32003, "Quota exceeded", None), Failure::RateLimit);
        assert_eq!(of(-32000, "Something", None), Failure::SignedOut);
    }

    #[test]
    fn words_are_read_with_care() {
        for (message, want) in [
            (
                "Failed to authenticate. API Error: 401 invalid x-api-key",
                Failure::SignedOut,
            ),
            ("Not logged in · Please run /login", Failure::SignedOut),
            ("rpc error: PERMISSION_DENIED: no access", Failure::Refused),
            ("API error: status 403", Failure::Refused),
            (
                "The Claude Agent process exited unexpectedly. Please start a new session.",
                Failure::Gone,
            ),
            ("Session not found: abc", Failure::Gone),
            // These name no such thing.
            ("could not read 403 files", Failure::Other),
            ("the author of the file is unknown", Failure::Other),
            ("open notes.txt: permission denied", Failure::Other),
            ("Already authenticated", Failure::Other),
        ] {
            assert_eq!(of(-32603, message, None), want, "{message}");
        }
        assert_eq!(AcpError::Closed.failure(), Failure::Gone);
        assert_eq!(
            AcpError::Timeout(std::time::Duration::ZERO).failure(),
            Failure::Other
        );
    }

    #[test]
    fn a_reason_in_the_data_counts_too() {
        let data = json!({ "details": "429 Too Many Requests" });
        assert_eq!(of(-32603, "Internal error", Some(data)), Failure::RateLimit);
    }
}
