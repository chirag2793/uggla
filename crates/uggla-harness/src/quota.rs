//! Reads "you are out of quota, try again in ..." messages.
//!
//! Harness programs report a used-up quota as text, not as a field, and each words it its own way
//! ("Resets in 3h24m12s", "try again in 5 minutes"). Knowing when it ends lets a turn wait a
//! short while instead of failing, and lets a failed one say when to come back.

use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};

/// The longest wait a turn sits out by itself; a longer one is told to the person.
const DEFAULT_MAX_WAIT: Duration = Duration::from_secs(600);
/// Added to every wait: the reset is announced to the second and clocks differ.
const MARGIN: Duration = Duration::from_secs(2);

/// How long a harness is left alone after an error that trying again at once makes worse.
pub const REST: Duration = Duration::from_secs(60);
/// Two rate limits with no reset time count as repeated when they come this close together.
pub(crate) const REPEATED_WITHIN: Duration = Duration::from_secs(600);

/// Why a harness was stopped and is left alone for [`REST`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trip {
    /// The provider refuses the account (403).
    Forbidden,
    /// Rate limited again and again, with no word on when it ends.
    RateLimited,
    /// The program reported a failed model call and may go on trying.
    ApiError,
}

impl Trip {
    #[must_use]
    pub fn why(self) -> &'static str {
        match self {
            Self::Forbidden => "its provider refused access (403)",
            Self::RateLimited => "its provider limited it repeatedly (429)",
            Self::ApiError => "a failed call to its provider",
        }
    }
}

static FORBIDDEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)permission_denied|\b(?:code|status|error|http(?:/\d(?:\.\d)?)?)\W{0,3}403\b|\(403\)|\b403\W{1,3}forbidden",
    )
    .expect("valid pattern")
});
static ATTEMPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)api error \(attempt \d+\)").expect("valid pattern"));

/// Whether a failed turn's message must stop the harness at the first sight of it.
#[must_use]
pub fn trips_at_once(message: &str) -> Option<Trip> {
    if FORBIDDEN.is_match(message) {
        Some(Trip::Forbidden)
    } else if ATTEMPT.is_match(message) {
        Some(Trip::ApiError)
    } else {
        None
    }
}

/// Like [`trips_at_once`], for a piece of the reply. Antigravity writes a failed model call there
/// as a piece of its own; only one that begins with it counts, not a reply that talks about it.
#[must_use]
pub fn reply_trips(piece: &str) -> Option<Trip> {
    let at = ATTEMPT.find(piece)?;
    piece[..at.start()].trim().is_empty().then_some(())?;
    trips_at_once(piece)
}

/// A rate limit that does not say when it ends.
#[must_use]
pub fn limited_without_end(message: &str, now: DateTime<Utc>) -> bool {
    is_quota_error(message) && reset_after(message, now).is_none()
}

static AFTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix) (?:resets?|reset\s+will\s+be|(?:try|retry)(?:\s+again)?|available(?:\s+again)?)
            \s+ (?:in|after) \s* :? \s* ((?:\d+(?:\.\d+)?\s*[a-z]*[\s,]*(?:and\s+)?)+)",
    )
    .expect("valid pattern")
});
static PART: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(\d+(?:\.\d+)?)\s*([a-z]*)").expect("valid pattern"));
static AT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)resets?\s+(?:at|on)\s+(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d))",
    )
    .expect("valid pattern")
});

/// Whether an error message is about a used-up quota or a rate limit.
#[must_use]
pub fn is_quota_error(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    [
        "quota",
        "rate limit",
        "rate_limit",
        "ratelimit",
        "usage limit",
        "too many requests",
        "resource_exhausted",
        "resource exhausted",
        "status 429",
        "error 429",
        "429 ",
    ]
    .iter()
    .any(|s| m.contains(s))
}

/// How long until the quota in `message` is back, if the message says.
#[must_use]
pub fn reset_after(message: &str, now: DateTime<Utc>) -> Option<Duration> {
    if let Some(at) = AT
        .captures(message)
        .and_then(|c| DateTime::parse_from_rfc3339(&c[1]).ok())
    {
        return (at.with_timezone(&Utc) - now).to_std().ok();
    }
    let span = AFTER.captures(message)?;
    let mut secs = 0f64;
    let mut any = false;
    for part in PART.captures_iter(&span[1]) {
        let n: f64 = part[1].parse().ok()?;
        let unit = part[2].to_ascii_lowercase();
        let scale = match unit.as_str() {
            "" | "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            "ms" | "millisecond" | "milliseconds" => 0.001,
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3_600.0,
            "d" | "day" | "days" => 86_400.0,
            // A number that belongs to the next sentence.
            _ => break,
        };
        secs += n * scale;
        any = true;
    }
    // A year is more than any real reset, and keeps the arithmetic below safe.
    (any && secs.is_finite() && secs <= 31_536_000.0).then(|| Duration::from_secs_f64(secs))
}

/// What to do about a failed turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Not about quota, or it does not say when.
    Fail,
    /// Soon enough to wait for.
    Wait(Duration),
    /// Too far off to wait for; tell the person when.
    TellWhen(Duration),
}

pub fn next(message: &str, now: DateTime<Utc>, max: Duration) -> Next {
    if !is_quota_error(message) {
        return Next::Fail;
    }
    match reset_after(message, now) {
        None => Next::Fail,
        Some(d) if d + MARGIN <= max => Next::Wait(d + MARGIN),
        Some(d) => Next::TellWhen(d),
    }
}

/// `UGGLA_HARNESS_MAX_QUOTA_WAIT_SECS`: how long a turn may wait for quota. 0 never waits.
pub fn max_wait() -> Duration {
    std::env::var("UGGLA_HARNESS_MAX_QUOTA_WAIT_SECS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .map_or(DEFAULT_MAX_WAIT, Duration::from_secs)
}

/// "3 h 24 min", for a person.
#[must_use]
pub fn in_words(d: Duration) -> String {
    let mins = d.as_secs().div_ceil(60);
    match (mins / 1_440, (mins % 1_440) / 60, mins % 60) {
        (0, 0, m) => format!("{m} min"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(m: &str) -> Option<u64> {
        reset_after(m, "2026-12-25T10:00:00Z".parse().unwrap()).map(|d| d.as_secs())
    }

    #[test]
    fn reads_the_ways_programs_say_it() {
        assert_eq!(
            secs("Quota exceeded. Resets in 3h24m12s."),
            Some(3 * 3600 + 24 * 60 + 12)
        );
        assert_eq!(secs("Your quota will reset after 45s."), Some(45));
        assert_eq!(
            secs("rate limited, try again in 1 hour and 5 minutes"),
            Some(3900)
        );
        assert_eq!(secs("Please retry in 28.6s"), Some(28));
        assert_eq!(secs("retry after 30"), Some(30));
        assert_eq!(
            secs("usage limit; resets at 2026-12-25T10:02:00Z"),
            Some(120)
        );
        assert_eq!(
            secs("Rate limit reached. Try again in 20s. 3 files left"),
            Some(20)
        );
        assert_eq!(secs("quota exceeded"), None);
        assert_eq!(secs("resets at 2020-01-01T00:00:00Z"), None, "already past");
    }

    #[test]
    fn some_errors_stop_the_harness_at_once_and_talk_about_them_does_not() {
        for m in [
            "PERMISSION_DENIED: the caller does not have permission",
            "ACP JSON-RPC error (403): no",
            "request failed with status 403",
            "HTTP 403",
            "API error (attempt 1): 403 Forbidden",
        ] {
            assert_eq!(trips_at_once(m), Some(Trip::Forbidden), "{m}");
        }
        let retry = "API error (attempt 2): RESOURCE_EXHAUSTED";
        assert_eq!(trips_at_once(retry), Some(Trip::ApiError));
        assert_eq!(trips_at_once("line 403 of main.rs is wrong"), None);
        assert_eq!(trips_at_once("RESOURCE_EXHAUSTED"), None);

        assert_eq!(reply_trips(&format!("\n{retry}")), Some(Trip::ApiError));
        assert_eq!(reply_trips(&format!("The log says: {retry}")), None);
        assert_eq!(reply_trips("status 403 means forbidden"), None);
    }

    #[test]
    fn a_limit_without_an_end_is_told_from_one_with_it() {
        let now = Utc::now();
        assert!(limited_without_end("429 RESOURCE_EXHAUSTED", now));
        assert!(!limited_without_end(
            "RESOURCE_EXHAUSTED, resets in 3h",
            now
        ));
        assert!(!limited_without_end("file not found", now));
    }

    #[test]
    fn waits_only_for_a_quota_that_is_back_soon() {
        let now = Utc::now();
        let max = Duration::from_secs(600);
        assert_eq!(
            next("quota: resets in 60s", now, max),
            Next::Wait(Duration::from_secs(62))
        );
        assert_eq!(
            next("quota: resets in 3h", now, max),
            Next::TellWhen(Duration::from_secs(10_800))
        );
        assert_eq!(next("file not found, retry in 5s", now, max), Next::Fail);
        assert_eq!(next("quota exceeded", now, max), Next::Fail);
        assert_eq!(in_words(Duration::from_secs(12_240)), "3 h 24 min");
    }
}
