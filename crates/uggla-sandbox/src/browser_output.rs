//! What the guest browser returns to the host. Plain data, so it is shared by every platform,
//! including the stand-in container driver on hosts without Unix sockets.

/// One window of a page's text, as returned by `browser_read`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserReadOutput {
    pub ok: bool,
    pub text: String,
    pub total_chars: u64,
    pub next_offset: Option<u64>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserOpenOutput {
    pub ok: bool,
    pub page_id: String,
    pub url: String,
    pub title: String,
    pub message: String,
}

pub use crate::browser_logs::{
    BrowserLogEntry, BrowserLogKind, BrowserLogLevel, BrowserLogsOutput, MAX_BROWSER_LOGS_PER_READ,
};
