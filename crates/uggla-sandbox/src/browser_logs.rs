//! What `browser_logs` returns: the page's console problems, uncaught exceptions and failed
//! requests. Plain data, shared by the host-guest protocol and every platform.

/// What kind of problem a [`BrowserLogEntry`] records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserLogKind {
    /// `console.warn`, `console.error` or a failed `console.assert`.
    Console,
    /// An uncaught exception or unhandled promise rejection.
    Exception,
    /// A request that answered 4xx/5xx or failed at the network level.
    Network,
}

/// How serious an entry is. Ordered, so `Warning < Error`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum BrowserLogLevel {
    Warning,
    Error,
}

/// One console, exception or network problem the page produced, as `browser_logs` returns it.
/// Everything here comes from the page, so it is untrusted and already cut down by the guest:
/// URLs carry no query, fragment or credentials, text is capped and secrets the browser filled
/// are replaced. Headers, cookies and bodies are never recorded.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BrowserLogEntry {
    /// Increases by one per recorded entry for the life of the computer's browser.
    pub seq: u64,
    pub kind: BrowserLogKind,
    pub level: BrowserLogLevel,
    pub text: String,
    /// Where it happened: the script for console and exceptions, the request for network.
    pub url: String,
    /// 1-based line in `url`, when the browser reported one.
    pub line: Option<u32>,
    /// HTTP status for a network entry that got an answer.
    pub status: Option<u16>,
}

/// One read of the browser's problem log.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct BrowserLogsOutput {
    pub entries: Vec<BrowserLogEntry>,
    /// Pass this as `since` to read only what comes after this read.
    pub next_since: u64,
    /// Entries after `since` that were dropped because the log was full before they were read.
    pub missed: u64,
}

/// Most entries one `browser_logs` read returns.
pub const MAX_BROWSER_LOGS_PER_READ: u32 = 200;
