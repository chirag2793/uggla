//! Several API keys for one provider, used one after another.
//!
//! The pool stays with one key (so the provider's prompt cache keeps helping) until that key is
//! nearly used up or is refused, then moves to the next. "Nearly" leaves a margin of the rate
//! limit unused, because other programs may share the key and one more large request could end
//! in the middle of the allowance. Every key belongs to the server's owner and was typed in by
//! them; nothing here borrows a sign-in from another program.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use tokio_util::sync::CancellationToken;
use uggla_core::ProviderZdrMetadata;

use crate::error::LlmError;
use crate::pricing::PriceTable;
use crate::types::{
    CompletionRequest, DeltaStream, LlmProvider, ProviderCapabilities, ProviderKind,
};
use crate::usage::{LabelledFigure, UsageSummary};

/// How much of a rate limit is left unused, in percent.
pub const DEFAULT_MARGIN_PERCENT: u8 = 10;
const MARGIN_RANGE: std::ops::RangeInclusive<u8> = 5..=15;
/// How long a key rests after a refusal that does not say when to come back.
const UNKNOWN_REST: Duration = Duration::seconds(60);
/// A key the provider does not accept is tried again this much later, in case it was a mistake
/// on their side.
const REJECTED_REST: Duration = Duration::minutes(30);
/// No rate limit is longer; a date further off is a misread header.
const LONGEST_REST: Duration = Duration::days(31);

/// One rate limit as the provider reports it with an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateWindow {
    pub limit: i64,
    pub remaining: i64,
    pub resets_at: DateTime<Utc>,
}

/// What a response's headers say about rate limits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Limits {
    pub windows: Vec<RateWindow>,
}

/// A span as OpenAI writes it: `1s`, `6m0s`, `350ms`, `1h2m3s`; a bare number is seconds.
fn span(text: &str) -> Option<Duration> {
    let mut total = 0f64;
    let mut number = String::new();
    let mut unit = String::new();
    let mut parts = Vec::new();
    for c in text.trim().chars() {
        if c.is_ascii_digit() || c == '.' {
            if !unit.is_empty() {
                parts.push((std::mem::take(&mut number), std::mem::take(&mut unit)));
            }
            number.push(c);
        } else {
            unit.push(c);
        }
    }
    parts.push((number, unit));
    for (number, unit) in parts {
        let n: f64 = number.parse().ok()?;
        total += n * match unit.as_str() {
            "" | "s" => 1.0,
            "ms" => 0.001,
            "m" => 60.0,
            "h" => 3_600.0,
            "d" => 86_400.0,
            _ => return None,
        };
    }
    #[allow(clippy::cast_possible_truncation)]
    (total <= LONGEST_REST.num_seconds() as f64)
        .then(|| Duration::milliseconds((total * 1_000.0) as i64))
}

/// Reads the rate-limit headers Anthropic and the OpenAI-compatible servers send.
#[must_use]
pub fn limits_from_headers(headers: &http::HeaderMap, now: DateTime<Utc>) -> Limits {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let number = |name: &str| text(name).and_then(|v| v.trim().parse::<i64>().ok());
    let mut windows = Vec::new();
    for what in ["requests", "tokens", "input-tokens", "output-tokens"] {
        let name = |field: &str| format!("anthropic-ratelimit-{what}-{field}");
        if let (Some(limit), Some(remaining), Some(resets_at)) = (
            number(&name("limit")),
            number(&name("remaining")),
            text(&name("reset")).and_then(|t| DateTime::parse_from_rfc3339(t).ok()),
        ) {
            windows.push(RateWindow {
                limit,
                remaining,
                resets_at: resets_at.with_timezone(&Utc),
            });
        }
        let name = |field: &str| format!("x-ratelimit-{field}-{what}");
        if let (Some(limit), Some(remaining), Some(rest)) = (
            number(&name("limit")),
            number(&name("remaining")),
            text(&name("reset")).and_then(span),
        ) {
            windows.push(RateWindow {
                limit,
                remaining,
                resets_at: now + rest,
            });
        }
    }
    windows.retain(|w| w.limit > 0 && w.resets_at <= now + LONGEST_REST);
    Limits { windows }
}

tokio::task_local! {
    /// Where the adapters leave the limits of the response they just got.
    static SEEN: Arc<Mutex<Option<Limits>>>;
}

/// Called by the adapters with every response's headers. Does nothing outside a pool.
pub(crate) fn observe(headers: &http::HeaderMap) {
    let _ = SEEN.try_with(|seen| {
        if let Ok(mut seen) = seen.lock() {
            *seen = Some(limits_from_headers(headers, Utc::now()));
        }
    });
}

/// Why a key is not used right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyState {
    Ready,
    /// Nearly used up; the margin is kept free until its limit resets.
    Resting,
    /// The provider refused it for its rate limit.
    Limited,
    /// The provider does not accept it (wrong, revoked or out of credit).
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct KeyStatus {
    pub state: KeyState,
    /// When it is used again.
    pub until: Option<DateTime<Utc>>,
}

const READY: KeyStatus = KeyStatus {
    state: KeyState::Ready,
    until: None,
};

struct State {
    keys: Vec<KeyStatus>,
    /// The key in use.
    at: usize,
}

pub struct KeyPool {
    members: Vec<Arc<dyn LlmProvider>>,
    state: Mutex<State>,
    margin_percent: u8,
}

impl KeyPool {
    /// `members` are the same provider with different keys, in the order to use them. An empty
    /// list is an error.
    pub fn new(members: Vec<Arc<dyn LlmProvider>>, margin_percent: u8) -> Result<Self, LlmError> {
        if members.is_empty() {
            return Err(LlmError::InvalidConfig("no API key in the pool".into()));
        }
        Ok(Self {
            state: Mutex::new(State {
                keys: vec![READY; members.len()],
                at: 0,
            }),
            members,
            margin_percent: margin_percent.clamp(*MARGIN_RANGE.start(), *MARGIN_RANGE.end()),
        })
    }

    /// How each key stands, in the order given to [`Self::new`].
    #[must_use]
    pub fn status(&self) -> Vec<KeyStatus> {
        let now = Utc::now();
        self.state.lock().map_or_else(
            |_| vec![READY; self.members.len()],
            |s| s.keys.iter().map(|k| current(k, now)).collect(),
        )
    }

    /// The keys to try for one call: those ready, from the one in use on, then the others by when
    /// they are back. Nothing is left out: a key that should be resting is better than no answer.
    fn order(&self, now: DateTime<Utc>) -> Vec<usize> {
        let Ok(state) = self.state.lock() else {
            return (0..self.members.len()).collect();
        };
        let n = self.members.len();
        let mut order: Vec<usize> = (0..n).map(|i| (state.at + i) % n).collect();
        order.sort_by_key(|i| {
            let k = current(&state.keys[*i], now);
            let rank = match k.state {
                KeyState::Ready => 0,
                KeyState::Resting => 1,
                KeyState::Limited => 2,
                KeyState::Rejected => 3,
            };
            (rank, k.until)
        });
        order
    }

    fn set(&self, i: usize, status: KeyStatus, in_use: bool) {
        if let Ok(mut s) = self.state.lock() {
            s.keys[i] = status;
            if in_use {
                s.at = i;
            }
        }
    }

    /// How a key stands after an answer with these limits.
    fn after(&self, limits: &Limits, now: DateTime<Utc>) -> KeyStatus {
        let until = limits
            .windows
            .iter()
            .filter(|w| w.resets_at > now)
            // remaining / limit < margin / 100, in whole numbers.
            .filter(|w| {
                w.remaining.saturating_mul(100)
                    < w.limit.saturating_mul(i64::from(self.margin_percent))
            })
            .map(|w| w.resets_at)
            .max();
        match until {
            Some(_) => KeyStatus {
                state: KeyState::Resting,
                until,
            },
            None => READY,
        }
    }
}

fn current(k: &KeyStatus, now: DateTime<Utc>) -> KeyStatus {
    if k.until.is_some_and(|u| u > now) {
        *k
    } else {
        READY
    }
}

/// What a refusal says about the key, if it is about the key and not the request.
fn refusal(err: &LlmError, limits: Option<&Limits>, now: DateTime<Utc>) -> Option<KeyStatus> {
    let limited = |rest: Duration| KeyStatus {
        state: KeyState::Limited,
        until: Some(now + rest.min(LONGEST_REST)),
    };
    match err {
        LlmError::RateLimited { retry_after_secs } => {
            let said = retry_after_secs
                .and_then(|s| i64::try_from(s).ok())
                .and_then(Duration::try_seconds);
            let used_up = || {
                limits?
                    .windows
                    .iter()
                    .filter(|w| w.remaining <= 0 && w.resets_at > now)
                    .map(|w| w.resets_at - now)
                    .max()
            };
            Some(limited(said.or_else(used_up).unwrap_or(UNKNOWN_REST)))
        }
        LlmError::HttpStatus { status: 429, .. } => Some(limited(UNKNOWN_REST)),
        LlmError::HttpStatus {
            status: 401..=403, ..
        } => Some(KeyStatus {
            state: KeyState::Rejected,
            until: Some(now + REJECTED_REST),
        }),
        _ => None,
    }
}

#[async_trait]
impl LlmProvider for KeyPool {
    fn kind(&self) -> ProviderKind {
        self.members[0].kind()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.members[0].capabilities()
    }

    fn metadata(&self) -> Option<&ProviderZdrMetadata> {
        self.members[0].metadata()
    }

    async fn stream(
        &self,
        req: CompletionRequest,
        cancel: CancellationToken,
    ) -> Result<DeltaStream, LlmError> {
        let mut first_refusal: Option<LlmError> = None;
        let mut soonest: Option<u64> = None;
        for i in self.order(Utc::now()) {
            let seen = Arc::new(Mutex::new(None));
            let answer = SEEN
                .scope(
                    Arc::clone(&seen),
                    self.members[i].stream(req.clone(), cancel.clone()),
                )
                .await;
            let limits = seen.lock().ok().and_then(|mut s| s.take());
            let now = Utc::now();
            match answer {
                Ok(stream) => {
                    let status = limits.map_or(READY, |l| self.after(&l, now));
                    self.set(i, status, true);
                    return Ok(stream);
                }
                Err(err) => {
                    let Some(status) = refusal(&err, limits.as_ref(), now) else {
                        return Err(err);
                    };
                    self.set(i, status, false);
                    tracing::warn!(key = i, %err, "this API key was refused; trying the next one");
                    if status.state == KeyState::Limited {
                        let secs = status
                            .until
                            .and_then(|u| u64::try_from((u - now).num_seconds()).ok());
                        soonest = match (soonest, secs) {
                            (Some(a), Some(b)) => Some(a.min(b)),
                            (a, b) => a.or(b),
                        };
                    }
                    first_refusal.get_or_insert(err);
                }
            }
        }
        // With one key its own answer stands. With more, waiting helps as soon as any is back.
        match first_refusal {
            Some(_) if self.members.len() > 1 && soonest.is_some() => Err(LlmError::RateLimited {
                retry_after_secs: soonest,
            }),
            Some(err) => Err(err),
            None => Err(LlmError::InvalidConfig("no API key in the pool".into())),
        }
    }

    fn usage_of(
        &self,
        response: &serde_json::Value,
        model: &str,
        table: &PriceTable,
    ) -> UsageSummary {
        self.members[0].usage_of(response, model, table)
    }

    fn limits_of(&self, headers: &http::HeaderMap) -> Vec<LabelledFigure> {
        self.members[0].limits_of(headers)
    }

    async fn list_models(&self) -> Result<Vec<crate::adapters::models::ModelInfo>, LlmError> {
        let i = self.order(Utc::now()).first().copied().unwrap_or(0);
        self.members[i].list_models().await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    type Script = Box<dyn Fn(usize) -> (Option<Limits>, Result<(), LlmError>) + Send + Sync>;

    struct Key {
        calls: AtomicUsize,
        script: Script,
    }

    #[async_trait]
    impl LlmProvider for Key {
        fn kind(&self) -> ProviderKind {
            ProviderKind::Fake
        }
        fn capabilities(&self) -> ProviderCapabilities {
            unreachable!()
        }
        fn metadata(&self) -> Option<&ProviderZdrMetadata> {
            None
        }
        async fn stream(
            &self,
            _: CompletionRequest,
            _: CancellationToken,
        ) -> Result<DeltaStream, LlmError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let (limits, result) = (self.script)(n);
            SEEN.with(|s| *s.lock().unwrap() = limits);
            result.map(|()| Box::pin(futures_util::stream::empty()) as DeltaStream)
        }
        fn usage_of(&self, _: &serde_json::Value, _: &str, _: &PriceTable) -> UsageSummary {
            unreachable!()
        }
        fn limits_of(&self, _: &http::HeaderMap) -> Vec<LabelledFigure> {
            Vec::new()
        }
    }

    fn key(
        script: impl Fn(usize) -> (Option<Limits>, Result<(), LlmError>) + Send + Sync + 'static,
    ) -> Arc<Key> {
        Arc::new(Key {
            calls: AtomicUsize::new(0),
            script: Box::new(script),
        })
    }

    fn left(remaining: i64) -> Option<Limits> {
        Some(Limits {
            windows: vec![RateWindow {
                limit: 100,
                remaining,
                resets_at: Utc::now() + Duration::minutes(5),
            }],
        })
    }

    async fn call(pool: &KeyPool) -> Result<(), LlmError> {
        let req = CompletionRequest {
            model: "m".into(),
            system: None,
            messages: Vec::new(),
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            enable_vision: false,
        };
        pool.stream(req, CancellationToken::new()).await.map(drop)
    }

    fn calls(k: &Key) -> usize {
        k.calls.load(Ordering::SeqCst)
    }

    #[tokio::test]
    async fn a_key_is_kept_until_its_margin_is_reached_and_then_rests() {
        let a = key(|n| (left(if n == 0 { 50 } else { 9 }), Ok(())));
        let b = key(|_| (left(90), Ok(())));
        let pool = KeyPool::new(vec![a.clone(), b.clone()], 10).unwrap();
        call(&pool).await.unwrap();
        call(&pool).await.unwrap();
        assert_eq!((calls(&a), calls(&b)), (2, 0), "stays with one key");
        assert_eq!(pool.status()[0].state, KeyState::Resting);
        call(&pool).await.unwrap();
        assert_eq!((calls(&a), calls(&b)), (2, 1));
    }

    #[tokio::test]
    async fn a_refused_key_is_followed_by_the_next_in_the_same_call() {
        let a = key(|_| {
            (
                None,
                Err(LlmError::RateLimited {
                    retry_after_secs: Some(300),
                }),
            )
        });
        let b = key(|_| {
            (
                None,
                Err(LlmError::HttpStatus {
                    status: 401,
                    body: String::new(),
                }),
            )
        });
        let c = key(|n| {
            if n == 0 {
                (None, Ok(()))
            } else {
                (
                    None,
                    Err(LlmError::RateLimited {
                        retry_after_secs: Some(20),
                    }),
                )
            }
        });
        let pool = KeyPool::new(vec![a.clone(), b.clone(), c.clone()], 10).unwrap();
        call(&pool).await.unwrap();
        let states: Vec<KeyState> = pool.status().iter().map(|s| s.state).collect();
        assert_eq!(
            states,
            [KeyState::Limited, KeyState::Rejected, KeyState::Ready]
        );
        // All are out now: the caller is told to wait for the first one that is back.
        assert_eq!(
            call(&pool).await.unwrap_err(),
            LlmError::RateLimited {
                retry_after_secs: Some(20)
            }
        );
    }

    #[tokio::test]
    async fn an_error_about_the_request_is_not_tried_on_every_key() {
        let bad = || LlmError::HttpStatus {
            status: 400,
            body: "bad request".into(),
        };
        let a = key(move |_| (None, Err(bad())));
        let b = key(|_| (None, Ok(())));
        let pool = KeyPool::new(vec![a, b.clone()], 10).unwrap();
        assert_eq!(call(&pool).await.unwrap_err(), bad());
        assert_eq!(calls(&b), 0);
    }

    #[test]
    fn reads_both_kinds_of_header() {
        let now: DateTime<Utc> = "2026-12-25T10:00:00Z".parse().unwrap();
        let mut h = http::HeaderMap::new();
        for (k, v) in [
            ("anthropic-ratelimit-tokens-limit", "1000"),
            ("anthropic-ratelimit-tokens-remaining", "40"),
            ("anthropic-ratelimit-tokens-reset", "2026-12-25T10:01:00Z"),
            ("x-ratelimit-limit-requests", "60"),
            ("x-ratelimit-remaining-requests", "59"),
            ("x-ratelimit-reset-requests", "6m0s"),
            ("x-ratelimit-limit-tokens", "60"),
            ("x-ratelimit-remaining-tokens", "59"),
            ("x-ratelimit-reset-tokens", "soon"),
        ] {
            h.insert(k, v.parse().unwrap());
        }
        let l = limits_from_headers(&h, now);
        assert_eq!(l.windows.len(), 2, "{l:?}");
        assert!(
            l.windows
                .iter()
                .any(|w| w.resets_at == now + Duration::minutes(6))
        );
        assert_eq!(span("1h2m3s"), Some(Duration::seconds(3_723)));
        assert_eq!(span("350ms"), Some(Duration::milliseconds(350)));
        assert_eq!(span(""), None);
        assert_eq!(span("99999999999d"), None);
    }

    #[test]
    fn the_margin_is_kept_between_five_and_fifteen_percent() {
        for (asked, got) in [(0, 5), (10, 10), (90, 15)] {
            let pool = KeyPool::new(vec![key(|_| (None, Ok(())))], asked).unwrap();
            assert_eq!(pool.margin_percent, got);
        }
    }
}
