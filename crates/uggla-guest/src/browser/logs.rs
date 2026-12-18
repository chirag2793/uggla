//! The browser's problem log for `browser_logs`: console warnings and errors, uncaught
//! exceptions, and requests that failed or answered 4xx/5xx.
//!
//! Everything recorded here comes from the page, so it is bounded and cut down before it is
//! kept:
//! - the log holds at most [`MAX_ENTRIES`] entries and [`MAX_TOTAL_BYTES`] of text, oldest out
//!   first, and each entry's text is capped at [`MAX_ENTRY_TEXT_BYTES`];
//! - URLs keep only scheme, host and path: no query, fragment or `user:password@`;
//! - request and response headers, cookies, post data and bodies are never read into it;
//! - any copy of a secret this browser filled (as typed, percent-encoded or JSON-escaped) is
//!   replaced with [`REDACTED`], when it is recorded and again when it is read, so a page that
//!   logs a field's value after a secret fill does not hand that value to the bot.
//!
//! The scrub catches copies of the value, not a page that transforms it (splits, reverses or
//! encodes it some other way). That is the same limit `browser_read` has: a page can always
//! write a value into its own text.

use std::collections::{HashMap, VecDeque};

use serde_json::Value;
use uggla_sandbox::browser_logs::{
    BrowserLogEntry, BrowserLogKind, BrowserLogLevel, BrowserLogsOutput, MAX_BROWSER_LOGS_PER_READ,
};
use zeroize::Zeroizing;

pub const MAX_ENTRIES: usize = 500;
pub const MAX_TOTAL_BYTES: usize = 256 * 1024;
pub const MAX_ENTRY_TEXT_BYTES: usize = 1024;
pub const MAX_URL_BYTES: usize = 300;
/// Requests remembered between `requestWillBeSent` and their answer, to name a failed one.
pub const MAX_TRACKED_REQUESTS: usize = 1_000;
/// Secrets remembered for scrubbing. Older ones are forgotten (and zeroized) first.
pub const MAX_REMEMBERED_SECRETS: usize = 16;
pub const REDACTED: &str = "[REDACTED]";

#[derive(Debug, Clone)]
struct RequestInfo {
    method: String,
    url: String,
    resource: String,
}

/// See the module docs.
#[derive(Default)]
pub struct LogBuffer {
    entries: VecDeque<BrowserLogEntry>,
    bytes: usize,
    next_seq: u64,
    /// Highest `seq` pushed out before it was read by anyone.
    evicted_through: u64,
    requests: HashMap<String, RequestInfo>,
    request_order: VecDeque<String>,
    secrets: VecDeque<Zeroizing<String>>,
}

impl std::fmt::Debug for LogBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogBuffer")
            .field("entries", &self.entries.len())
            .field("bytes", &self.bytes)
            .field("secrets", &self.secrets.len())
            .finish_non_exhaustive()
    }
}

impl LogBuffer {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of entries held now.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Bytes of text held now (text plus URL of every entry).
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Remembers a secret the browser is about to type, so copies of it are scrubbed. Called
    /// *before* the text is sent, because the page can log it before the browser answers.
    pub fn remember_secret(&mut self, secret: &str) {
        if secret.is_empty() {
            return;
        }
        if self.secrets.iter().any(|s| s.as_str() == secret) {
            return;
        }
        while self.secrets.len() >= MAX_REMEMBERED_SECRETS {
            self.secrets.pop_front();
        }
        self.secrets.push_back(Zeroizing::new(secret.to_string()));
        // Anything already recorded is scrubbed too.
        let secrets = &self.secrets;
        for e in &mut self.entries {
            e.text = scrub(&e.text, secrets);
            e.url = scrub(&e.url, secrets);
        }
        self.bytes = self.entries.iter().map(entry_bytes).sum();
    }

    /// Takes one DevTools event. Events this log does not record are ignored.
    pub fn on_cdp_event(&mut self, method: &str, params: &Value) {
        match method {
            "Runtime.consoleAPICalled" => self.on_console(params),
            "Runtime.exceptionThrown" => self.on_exception(params),
            "Network.requestWillBeSent" => self.on_request(params),
            "Network.responseReceived" => self.on_response(params),
            "Network.loadingFinished" => {
                if let Some(id) = params.get("requestId").and_then(Value::as_str) {
                    self.requests.remove(id);
                }
            }
            "Network.loadingFailed" => self.on_failed(params),
            _ => {}
        }
    }

    fn on_console(&mut self, p: &Value) {
        let level = match p.get("type").and_then(Value::as_str) {
            Some("error" | "assert") => BrowserLogLevel::Error,
            Some("warning") => BrowserLogLevel::Warning,
            _ => return,
        };
        let text = p
            .get("args")
            .and_then(Value::as_array)
            .map(|args| {
                args.iter()
                    .map(render_remote_object)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let frame = p.pointer("/stackTrace/callFrames/0");
        let url = frame
            .and_then(|f| f.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let line = frame.and_then(line_of);
        self.push(BrowserLogKind::Console, level, &text, url, line, None);
    }

    fn on_exception(&mut self, p: &Value) {
        let Some(d) = p.get("exceptionDetails") else {
            return;
        };
        let text = d
            .pointer("/exception/description")
            .and_then(Value::as_str)
            .or_else(|| d.get("text").and_then(Value::as_str))
            .unwrap_or("uncaught exception");
        let url = d.get("url").and_then(Value::as_str).unwrap_or("");
        let line = line_of(d);
        self.push(
            BrowserLogKind::Exception,
            BrowserLogLevel::Error,
            text,
            url,
            line,
            None,
        );
    }

    fn on_request(&mut self, p: &Value) {
        let Some(id) = p.get("requestId").and_then(Value::as_str) else {
            return;
        };
        let info = RequestInfo {
            method: p
                .pointer("/request/method")
                .and_then(Value::as_str)
                .unwrap_or("GET")
                .chars()
                .take(16)
                .collect(),
            url: strip_url(
                p.pointer("/request/url")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            ),
            resource: p
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("Other")
                .chars()
                .take(24)
                .collect(),
        };
        // A redirect reuses the request id: replace, do not add.
        if self.requests.insert(id.to_string(), info).is_none() {
            self.request_order.push_back(id.to_string());
        }
        while self.request_order.len() > MAX_TRACKED_REQUESTS {
            if let Some(old) = self.request_order.pop_front() {
                self.requests.remove(&old);
            }
        }
    }

    fn on_response(&mut self, p: &Value) {
        let status = p
            .pointer("/response/status")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if status < 400.0 || status > 999.0 {
            return;
        }
        let status = status as u16;
        let id = p.get("requestId").and_then(Value::as_str).unwrap_or("");
        let known = self.requests.get(id).cloned();
        let url = known.as_ref().map_or_else(
            || {
                p.pointer("/response/url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            },
            |r| r.url.clone(),
        );
        let (method, resource) = known.map_or_else(
            || {
                (
                    "GET".to_string(),
                    p.get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("Other")
                        .to_string(),
                )
            },
            |r| (r.method, r.resource),
        );
        let reason = p
            .pointer("/response/statusText")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(60)
            .collect::<String>();
        let text = format!("HTTP {status} {reason} for {method} ({resource})");
        self.push(
            BrowserLogKind::Network,
            BrowserLogLevel::Error,
            text.trim(),
            &url,
            None,
            Some(status),
        );
    }

    fn on_failed(&mut self, p: &Value) {
        let id = p.get("requestId").and_then(Value::as_str).unwrap_or("");
        let known = self.requests.remove(id);
        // A request the page or a navigation cancelled is not a fault.
        if p.get("canceled").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let error = p
            .get("errorText")
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        let blocked = p
            .get("blockedReason")
            .and_then(Value::as_str)
            .map(|b| format!(" (blocked: {b})"))
            .unwrap_or_default();
        let (method, url, resource) = known.map_or_else(
            || {
                (
                    "GET".to_string(),
                    String::new(),
                    p.get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("Other")
                        .to_string(),
                )
            },
            |r| (r.method, r.url, r.resource),
        );
        let text = format!("{error}{blocked} for {method} ({resource})");
        self.push(
            BrowserLogKind::Network,
            BrowserLogLevel::Error,
            &text,
            &url,
            None,
            None,
        );
    }

    fn push(
        &mut self,
        kind: BrowserLogKind,
        level: BrowserLogLevel,
        text: &str,
        url: &str,
        line: Option<u32>,
        status: Option<u16>,
    ) {
        self.next_seq += 1;
        let text = cap_bytes(
            &scrub(&clean_text(text), &self.secrets),
            MAX_ENTRY_TEXT_BYTES,
        );
        let url = scrub(&strip_url(url), &self.secrets);
        let entry = BrowserLogEntry {
            seq: self.next_seq,
            kind,
            level,
            text,
            url,
            line,
            status,
        };
        self.bytes += entry_bytes(&entry);
        self.entries.push_back(entry);
        while self.entries.len() > MAX_ENTRIES || self.bytes > MAX_TOTAL_BYTES {
            let Some(old) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= entry_bytes(&old);
            self.evicted_through = old.seq;
        }
    }

    /// Entries after `since` at `min_level` or above, at most `max` (capped at
    /// [`MAX_BROWSER_LOGS_PER_READ`]). Reading does not remove anything.
    #[must_use]
    pub fn read(&self, since: u64, max: u32, min_level: BrowserLogLevel) -> BrowserLogsOutput {
        let max = max.clamp(1, MAX_BROWSER_LOGS_PER_READ) as usize;
        let mut entries = Vec::new();
        let mut next_since = since;
        let mut full = false;
        for e in self.entries.iter().filter(|e| e.seq > since) {
            if entries.len() == max {
                full = true;
                break;
            }
            next_since = e.seq;
            if e.level >= min_level {
                let mut out = e.clone();
                out.text = scrub(&out.text, &self.secrets);
                out.url = scrub(&out.url, &self.secrets);
                entries.push(out);
            }
        }
        if !full {
            next_since = next_since.max(self.next_seq);
        }
        BrowserLogsOutput {
            entries,
            next_since,
            missed: self.evicted_through.saturating_sub(since),
        }
    }
}

fn entry_bytes(e: &BrowserLogEntry) -> usize {
    e.text.len() + e.url.len()
}

fn line_of(v: &Value) -> Option<u32> {
    v.get("lineNumber")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n.saturating_add(1)).ok())
}

/// A console argument as text: primitives by value, everything else by the description the
/// browser made (which it already keeps short). Object properties are not walked.
fn render_remote_object(v: &Value) -> String {
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "string" => v
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "undefined" => "undefined".into(),
        "number" | "boolean" | "bigint" => v
            .get("unserializableValue")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| v.get("value").map(|x| x.to_string()))
            .or_else(|| {
                v.get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default(),
        _ => {
            if v.get("subtype").and_then(Value::as_str) == Some("null") {
                return "null".into();
            }
            v.get("description")
                .or_else(|| v.get("className"))
                .and_then(Value::as_str)
                .unwrap_or(kind)
                .to_string()
        }
    }
}

/// Control characters other than newline and tab become spaces, so a page cannot forge
/// structure in what the bot reads.
fn clean_text(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// The longest prefix of `s` within `max` bytes, on a character boundary, marked when cut.
#[must_use]
pub fn cap_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let marker = "…";
    let mut end = max.saturating_sub(marker.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{marker}", &s[..end])
}

/// Scheme, host and path only: no `user:password@`, query or fragment. `data:` and `blob:`
/// URLs carry content, not a location, so they are reduced to their scheme.
#[must_use]
pub fn strip_url(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    let lower = raw.to_ascii_lowercase();
    for scheme in ["data:", "blob:", "javascript:", "about:"] {
        if lower.starts_with(scheme) {
            return if scheme == "about:" {
                cap_bytes(&clean_text(raw.split(['?', '#']).next().unwrap_or("")), 40)
            } else {
                format!("{scheme}…")
            };
        }
    }
    let no_frag = raw.split('#').next().unwrap_or("");
    let no_query = no_frag.split('?').next().unwrap_or("");
    let out = match no_query.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = match rest.find('/') {
                Some(i) => rest.split_at(i),
                None => (rest, ""),
            };
            let host = authority.rsplit('@').next().unwrap_or(authority);
            format!("{scheme}://{host}{path}")
        }
        None => no_query.to_string(),
    };
    cap_bytes(&clean_text(&out), MAX_URL_BYTES)
}

/// Replaces every copy of a remembered secret, in the forms a page is likely to log it in.
fn scrub(s: &str, secrets: &VecDeque<Zeroizing<String>>) -> String {
    if secrets.is_empty() || s.is_empty() {
        return s.to_string();
    }
    let mut out = s.to_string();
    for secret in secrets {
        for form in secret_forms(secret) {
            if !form.is_empty() && out.contains(form.as_str()) {
                out = out.replace(form.as_str(), REDACTED);
            }
        }
    }
    out
}

fn secret_forms(secret: &str) -> Vec<Zeroizing<String>> {
    let mut forms = vec![Zeroizing::new(secret.to_string())];
    let mut add = |f: String| {
        let f = Zeroizing::new(f);
        if !forms.iter().any(|x| x.as_str() == f.as_str()) {
            forms.push(f);
        }
    };
    // JSON.stringify escapes quotes, backslashes and control characters.
    if let Ok(json) = serde_json::to_string(secret) {
        add(json[1..json.len() - 1].to_string());
    }
    let upper = Zeroizing::new(percent_encode(secret, false));
    add(percent_encode(secret, true));
    add(upper.to_ascii_lowercase());
    add(upper.to_string());
    forms
}

fn percent_encode(s: &str, plus_for_space: bool) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' if plus_for_space => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn console(kind: &str, text: &str) -> Value {
        json!({
            "type": kind,
            "args": [{ "type": "string", "value": text }],
            "stackTrace": { "callFrames": [{ "url": "https://app.test/a.js?v=1", "lineNumber": 9 }] }
        })
    }

    #[test]
    fn only_warnings_and_errors_are_kept_from_the_console() {
        let mut b = LogBuffer::new();
        for kind in ["log", "info", "debug", "trace", "dir", "table"] {
            b.on_cdp_event("Runtime.consoleAPICalled", &console(kind, "noise"));
        }
        assert!(b.is_empty());
        b.on_cdp_event("Runtime.consoleAPICalled", &console("warning", "w"));
        b.on_cdp_event("Runtime.consoleAPICalled", &console("error", "e"));
        b.on_cdp_event("Runtime.consoleAPICalled", &console("assert", "a"));
        let out = b.read(0, 50, BrowserLogLevel::Warning);
        let levels: Vec<_> = out.entries.iter().map(|e| e.level).collect();
        assert_eq!(
            levels,
            [
                BrowserLogLevel::Warning,
                BrowserLogLevel::Error,
                BrowserLogLevel::Error
            ]
        );
        assert_eq!(out.entries[0].url, "https://app.test/a.js");
        assert_eq!(out.entries[0].line, Some(10), "lines are 1-based");
    }

    #[test]
    fn exceptions_and_failed_requests_are_recorded_with_stripped_urls() {
        let mut b = LogBuffer::new();
        b.on_cdp_event(
            "Runtime.exceptionThrown",
            &json!({ "exceptionDetails": {
                "text": "Uncaught",
                "exception": { "description": "TypeError: x is undefined\n    at f (app.js:3)" },
                "url": "https://app.test/app.js#frag", "lineNumber": 2
            }}),
        );
        b.on_cdp_event(
            "Network.requestWillBeSent",
            &json!({ "requestId": "1", "type": "Fetch",
                     "request": { "method": "POST", "url": "https://u:pw@api.test/v1/items?token=abc",
                                  "headers": { "Authorization": "Bearer zzz" }, "postData": "pw=hunter2" } }),
        );
        b.on_cdp_event(
            "Network.responseReceived",
            &json!({ "requestId": "1", "type": "Fetch",
                     "response": { "status": 500, "statusText": "Internal Server Error",
                                   "url": "https://api.test/v1/items?token=abc",
                                   "headers": { "Set-Cookie": "sid=secretcookie" } } }),
        );
        b.on_cdp_event(
            "Network.requestWillBeSent",
            &json!({ "requestId": "2", "type": "Script", "request": { "method": "GET", "url": "https://cdn.test/lib.js" } }),
        );
        b.on_cdp_event(
            "Network.loadingFailed",
            &json!({ "requestId": "2", "type": "Script", "errorText": "net::ERR_TUNNEL_CONNECTION_FAILED", "canceled": false }),
        );
        b.on_cdp_event(
            "Network.requestWillBeSent",
            &json!({ "requestId": "3", "type": "Image", "request": { "method": "GET", "url": "https://cdn.test/a.png" } }),
        );
        b.on_cdp_event(
            "Network.loadingFailed",
            &json!({ "requestId": "3", "errorText": "net::ERR_ABORTED", "canceled": true }),
        );
        let out = b.read(0, 50, BrowserLogLevel::Warning);
        assert_eq!(out.entries.len(), 3, "a cancelled request is not a fault");
        assert_eq!(out.entries[0].kind, BrowserLogKind::Exception);
        assert!(out.entries[0].text.starts_with("TypeError: x is undefined"));
        assert_eq!(out.entries[0].url, "https://app.test/app.js");
        assert_eq!(out.entries[1].status, Some(500));
        assert_eq!(out.entries[1].url, "https://api.test/v1/items");
        assert!(out.entries[1].text.contains("POST"));
        assert!(
            out.entries[2]
                .text
                .contains("net::ERR_TUNNEL_CONNECTION_FAILED")
        );
        let all = format!("{:?}", out.entries);
        for leak in [
            "u:pw",
            "token",
            "abc",
            "Bearer",
            "zzz",
            "hunter2",
            "secretcookie",
        ] {
            assert!(!all.contains(leak), "{leak} leaked: {all}");
        }
    }

    #[test]
    fn successful_and_redirected_responses_are_not_problems() {
        let mut b = LogBuffer::new();
        for status in [200, 204, 301, 304, 399] {
            b.on_cdp_event(
                "Network.responseReceived",
                &json!({ "requestId": "x", "response": { "status": status, "url": "https://a.test/" } }),
            );
        }
        assert!(b.is_empty());
        b.on_cdp_event(
            "Network.responseReceived",
            &json!({ "requestId": "y", "response": { "status": 404, "url": "https://a.test/missing" } }),
        );
        let out = b.read(0, 10, BrowserLogLevel::Error);
        assert_eq!(out.entries[0].status, Some(404));
    }

    #[test]
    fn the_log_is_bounded_by_count_and_bytes_and_reports_what_was_missed() {
        let mut b = LogBuffer::new();
        for i in 0..(MAX_ENTRIES + 50) {
            b.on_cdp_event(
                "Runtime.consoleAPICalled",
                &console("error", &format!("e{i}")),
            );
        }
        assert_eq!(b.len(), MAX_ENTRIES);
        let out = b.read(0, MAX_BROWSER_LOGS_PER_READ, BrowserLogLevel::Warning);
        assert_eq!(out.missed, 50);
        assert_eq!(out.entries[0].seq, 51);
        assert_eq!(out.entries.len(), MAX_BROWSER_LOGS_PER_READ as usize);

        let mut big = LogBuffer::new();
        let huge = "x".repeat(10 * 1024);
        for _ in 0..1000 {
            big.on_cdp_event("Runtime.consoleAPICalled", &console("error", &huge));
        }
        assert!(big.bytes() <= MAX_TOTAL_BYTES);
        let one = big.read(0, 1, BrowserLogLevel::Warning);
        assert!(one.entries[0].text.len() <= MAX_ENTRY_TEXT_BYTES);
        assert!(one.entries[0].text.ends_with('…'));
    }

    #[test]
    fn reading_pages_through_the_log_with_a_cursor() {
        let mut b = LogBuffer::new();
        for i in 0..5 {
            let kind = if i % 2 == 0 { "error" } else { "warning" };
            b.on_cdp_event("Runtime.consoleAPICalled", &console(kind, &format!("m{i}")));
        }
        let first = b.read(0, 2, BrowserLogLevel::Warning);
        assert_eq!(first.entries.len(), 2);
        assert_eq!(first.next_since, 2);
        let rest = b.read(first.next_since, 50, BrowserLogLevel::Warning);
        assert_eq!(rest.entries.len(), 3);
        assert_eq!(rest.next_since, 5);
        let none = b.read(rest.next_since, 50, BrowserLogLevel::Warning);
        assert!(none.entries.is_empty());
        assert_eq!(none.next_since, 5);
        // Filtering by level still moves the cursor past what it skipped.
        let errors = b.read(0, 50, BrowserLogLevel::Error);
        assert_eq!(errors.entries.len(), 3);
        assert_eq!(errors.next_since, 5);
        assert_eq!(errors.missed, 0);
    }

    #[test]
    fn a_filled_secret_never_comes_back_through_the_log() {
        let mut b = LogBuffer::new();
        let secret = "p@ss w\"rd/1";
        // Logged before the browser even answered the fill.
        b.on_cdp_event(
            "Runtime.consoleAPICalled",
            &console("error", &format!("early {secret}")),
        );
        b.remember_secret(secret);
        b.on_cdp_event(
            "Runtime.consoleAPICalled",
            &console("error", &format!("value is {secret}")),
        );
        b.on_cdp_event(
            "Runtime.consoleAPICalled",
            &console(
                "warning",
                &format!("json {}", serde_json::to_string(secret).unwrap()),
            ),
        );
        b.on_cdp_event(
            "Runtime.consoleAPICalled",
            &console("warning", "query p%40ss+w%22rd%2F1 and p%40ss%20w%22rd%2f1"),
        );
        b.on_cdp_event(
            "Network.requestWillBeSent",
            &json!({ "requestId": "9", "request": { "method": "GET", "url": "https://a.test/u/p%40ss%20w%22rd%2F1" } }),
        );
        b.on_cdp_event(
            "Network.loadingFailed",
            &json!({ "requestId": "9", "errorText": "net::ERR_FAILED" }),
        );
        let out = b.read(0, 50, BrowserLogLevel::Warning);
        let all = format!("{:?}", out.entries);
        assert!(!all.contains(secret), "{all}");
        assert!(!all.contains("p%40ss"), "{all}");
        assert!(!all.contains("w\\\"rd"), "{all}");
        assert!(all.contains(REDACTED));
        assert_eq!(out.entries.len(), 5);
    }

    #[test]
    fn remembered_secrets_are_bounded() {
        let mut b = LogBuffer::new();
        for i in 0..(MAX_REMEMBERED_SECRETS + 4) {
            b.remember_secret(&format!("secret-{i}"));
        }
        assert_eq!(b.secrets.len(), MAX_REMEMBERED_SECRETS);
        b.remember_secret("");
        assert_eq!(b.secrets.len(), MAX_REMEMBERED_SECRETS);
    }

    #[test]
    fn page_text_cannot_forge_structure() {
        let mut b = LogBuffer::new();
        b.on_cdp_event(
            "Runtime.consoleAPICalled",
            &console("error", "a\u{1b}[31mb\rc\u{0}d\ne"),
        );
        let out = b.read(0, 1, BrowserLogLevel::Warning);
        assert_eq!(out.entries[0].text, "a [31mb c d\ne");
    }

    #[test]
    fn console_arguments_render_without_walking_objects() {
        let args = json!([
            { "type": "string", "value": "s" },
            { "type": "number", "value": 3 },
            { "type": "number", "unserializableValue": "NaN" },
            { "type": "undefined" },
            { "type": "object", "subtype": "null", "value": null },
            { "type": "object", "className": "Object", "description": "Object",
              "preview": { "properties": [{ "name": "password", "value": "x" }] } }
        ]);
        let mut b = LogBuffer::new();
        b.on_cdp_event(
            "Runtime.consoleAPICalled",
            &json!({ "type": "error", "args": args }),
        );
        let out = b.read(0, 1, BrowserLogLevel::Warning);
        assert_eq!(out.entries[0].text, "s 3 NaN undefined null Object");
    }

    #[test]
    fn urls_keep_only_scheme_host_and_path() {
        assert_eq!(
            strip_url("https://user:pw@example.test:8443/a/b?x=1#y"),
            "https://example.test:8443/a/b"
        );
        assert_eq!(strip_url("data:text/html;base64,AAAA"), "data:…");
        assert_eq!(strip_url("blob:https://a.test/uuid"), "blob:…");
        assert_eq!(strip_url("about:blank"), "about:blank");
        assert_eq!(strip_url(""), "");
        let long = format!("https://a.test/{}", "p".repeat(1000));
        assert!(strip_url(&long).len() <= MAX_URL_BYTES);
    }

    #[test]
    fn tracked_requests_are_bounded() {
        let mut b = LogBuffer::new();
        for i in 0..(MAX_TRACKED_REQUESTS + 100) {
            b.on_cdp_event(
                "Network.requestWillBeSent",
                &json!({ "requestId": i.to_string(), "request": { "url": "https://a.test/" } }),
            );
        }
        assert_eq!(b.requests.len(), MAX_TRACKED_REQUESTS);
        assert_eq!(b.request_order.len(), MAX_TRACKED_REQUESTS);
        b.on_cdp_event(
            "Network.loadingFinished",
            &json!({ "requestId": (MAX_TRACKED_REQUESTS + 99).to_string() }),
        );
        assert_eq!(b.requests.len(), MAX_TRACKED_REQUESTS - 1);
    }
}
