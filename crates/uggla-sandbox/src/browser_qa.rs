//! The browser tools a bot uses to test a page the way a person would: hover, press keys,
//! scroll, wait for something to happen, take a screenshot, pick files for an upload and work
//! with more than one tab. Plain data, shared by the host-guest protocol and every platform.

use crate::cdp::ElementRef;

/// Longest a `browser_wait` may wait, in milliseconds.
pub const MAX_WAIT_FOR_MS: u32 = 30_000;
/// Wait used when `browser_wait` names no timeout.
pub const DEFAULT_WAIT_FOR_MS: u32 = 5_000;
/// Most files one `browser_upload` may pick.
pub const MAX_UPLOAD_FILES: usize = 10;
/// Longest text a `browser_wait` may look for, in characters.
pub const MAX_WAIT_TEXT_CHARS: usize = 500;
/// Largest scroll one `browser_scroll` may ask for, in pixels on either axis.
pub const MAX_SCROLL_PX: i32 = 20_000;
/// Tallest full-page screenshot, in CSS pixels. A longer page is cut at this height.
pub const MAX_FULL_PAGE_HEIGHT: u32 = 8_000;

/// A key held down while another key is pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyModifier {
    Alt,
    Control,
    Meta,
    Shift,
}

impl KeyModifier {
    /// The bit DevTools uses for this modifier in `Input.dispatchKeyEvent`.
    #[must_use]
    pub const fn devtools_bit(self) -> u8 {
        match self {
            Self::Alt => 1,
            Self::Control => 2,
            Self::Meta => 4,
            Self::Shift => 8,
        }
    }
}

/// What `browser_wait` waits for.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitFor {
    /// Text appears in what the page shows.
    Text { text: String },
    /// Text is no longer shown.
    TextGone { text: String },
    /// An element with this role and accessible name is shown. An empty name matches any.
    Element { role: String, name: String },
    /// The page's URL contains this text (after a redirect or a client-side route change).
    UrlContains { text: String },
    /// The next page load finishes.
    Load,
    /// A fixed pause, for animations that leave no other trace.
    Time { ms: u32 },
}

/// What `browser_tabs` does.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum TabAction {
    List,
    /// Opens a tab and makes it active. With a URL, also opens that page in it.
    New {
        url: Option<String>,
    },
    Switch {
        tab_id: String,
    },
    Close {
        tab_id: String,
    },
}

/// One request to the computer's browser.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BrowserQaOp {
    /// Moves the pointer over an element once it is visible, still and not covered.
    Hover {
        element_ref: ElementRef,
        wait_ms: Option<u32>,
    },
    /// Presses one key, optionally with modifiers, optionally after focusing an element.
    Key {
        key: String,
        modifiers: Vec<KeyModifier>,
        element_ref: Option<ElementRef>,
        wait_ms: Option<u32>,
    },
    /// Scrolls an element into view, or the page by `dx`/`dy` pixels.
    Scroll {
        element_ref: Option<ElementRef>,
        dx: i32,
        dy: i32,
    },
    Wait {
        until: WaitFor,
        timeout_ms: Option<u32>,
    },
    /// Saves a PNG of the viewport, the whole page, or one element under
    /// `/workspace/screenshots`.
    Screenshot {
        full_page: bool,
        element_ref: Option<ElementRef>,
    },
    /// Puts files from the computer's `/workspace` into a file input. Nothing is submitted.
    Upload {
        element_ref: ElementRef,
        paths: Vec<String>,
    },
    Tabs {
        action: TabAction,
    },
}

/// One tab, as `browser_tabs` lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BrowserTab {
    pub tab_id: String,
    pub url: String,
    pub title: String,
    pub active: bool,
}

/// The result of a [`BrowserQaOp`].
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct BrowserQaOutput {
    pub ok: bool,
    /// What happened, or why it did not, in words a bot can act on.
    pub message: String,
    /// The active page's URL afterwards, when it may have changed (keys, tabs, waits).
    pub url: Option<String>,
    /// For a screenshot: where it was saved, under `/workspace`.
    pub saved_path: Option<String>,
    /// For `browser_tabs`: every open tab after the action.
    pub tabs: Vec<BrowserTab>,
}

impl BrowserQaOutput {
    #[must_use]
    pub fn done(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_have_a_readable_json_shape() {
        let op: BrowserQaOp = serde_json::from_value(serde_json::json!({
            "op": "wait", "until": { "kind": "text_gone", "text": "Loading" }, "timeout_ms": 2000
        }))
        .unwrap();
        assert_eq!(
            op,
            BrowserQaOp::Wait {
                until: WaitFor::TextGone {
                    text: "Loading".into()
                },
                timeout_ms: Some(2000),
            }
        );
        let tabs: BrowserQaOp = serde_json::from_value(serde_json::json!({
            "op": "tabs", "action": { "action": "switch", "tab_id": "tab-2" }
        }))
        .unwrap();
        assert_eq!(
            tabs,
            BrowserQaOp::Tabs {
                action: TabAction::Switch {
                    tab_id: "tab-2".into()
                }
            }
        );
    }

    #[test]
    fn modifier_bits_match_devtools() {
        let all = [
            KeyModifier::Alt,
            KeyModifier::Control,
            KeyModifier::Meta,
            KeyModifier::Shift,
        ];
        let bits: u8 = all.iter().map(|m| m.devtools_bit()).sum();
        assert_eq!(bits, 15);
    }
}
