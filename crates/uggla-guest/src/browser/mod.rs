pub mod actionability;
pub mod chromium;
pub mod devtools;
pub mod files;
pub mod input;
pub mod keys;
pub mod launch;
pub mod logs;
pub mod qa;
pub mod screencast;
pub mod snapshot;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use uggla_sandbox::browser_logs::{BrowserLogLevel, BrowserLogsOutput};
use uggla_sandbox::cdp::{AxSnapshot, CdpActionKind, CdpBridge, CdpError, ElementRef};

use self::chromium::{ChromiumSession, DevtoolsLink, downloads_dir};
use self::launch::ChromiumLaunchConfig;
use self::logs::LogBuffer;

/// Which browser backs a guest.
#[derive(Debug, Clone)]
pub enum BrowserEngine {
    /// A real Chromium over the DevTools protocol. The production engine.
    Chromium(ChromiumSettings),
    /// An HTTP-only stand-in used by in-process tests: it fetches a page's HTML and derives a
    /// rough accessibility tree from it. It does not run scripts, render, or load subresources,
    /// and its screen is a constant placeholder image. Never selected by the `sandboxd` binary
    /// unless explicitly requested.
    TestDouble,
    /// No browser in this image: every browser request is refused with a clear error.
    Disabled,
}

/// Where the browser binary is and how it reaches the network.
#[derive(Debug, Clone)]
pub struct ChromiumSettings {
    pub bin: PathBuf,
    /// The in-guest loopback proxy (`host:port`) that tunnels over the host channel.
    pub proxy_addr: String,
    /// DevTools port for the local browser on the user's own machine only. A computer's
    /// browser never listens on a port; it is driven over a private pipe.
    pub devtools_port: u16,
    /// `Some` runs the browser on the user's own machine instead of inside a computer.
    pub local: Option<LocalBrowserSettings>,
    /// Shows the computer's browser on its desktop (`DISPLAY=:99`) instead of running it
    /// headless. Off unless the server turns it on. If the desktop or a shown browser cannot
    /// start, the browser runs headless as before, so the bot's tools keep working.
    pub on_desktop: bool,
}

/// Where and how the local (visible) browser runs.
#[derive(Debug, Clone)]
pub struct LocalBrowserSettings {
    pub profile_dir: PathBuf,
    pub headless: bool,
    /// Title-bar label for the window, naming the bot that uses it.
    pub window_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BrowserPageState {
    pub page_id: String,
    pub frame_id: String,
    pub url: String,
    pub title: String,
    pub html: String,
}

/// Manages guest browser state, filtered DevTools snapshots/actions, history navigation,
/// live screencast frames (memory-only), and proxy-confined HTTP fetches.
pub struct GuestBrowserRuntime {
    pub cdp: CdpBridge,
    pub workspace_root: PathBuf,
    pub proxy_listen_addr: String,
    pub max_tabs: u32,
    pub current_page: Option<BrowserPageState>,
    pub history: VecDeque<BrowserPageState>,
    pub input_state: input::BrowserInputState,
    pub latest_frame_png: Vec<u8>,
    engine: BrowserEngine,
    chromium: Option<ChromiumSession>,
    page_seq: u64,
    /// The running browser is shown on the desktop.
    shown_on_desktop: bool,
    /// A shown browser failed to start once; this guest runs it headless from then on.
    desktop_failed: bool,
    /// Console problems, uncaught exceptions and failed requests, for `browser_logs`. Kept
    /// here rather than in the session so a reader's cursor survives a browser restart.
    logs: Arc<Mutex<LogBuffer>>,
}

/// The browser's own home, when it runs in a container apart from the bot's commands. They share
/// the workspace, so nothing private may be put there.
fn own_home() -> Option<PathBuf> {
    std::env::var_os("UGGLA_BROWSER_HOME").map(PathBuf::from)
}

/// Where the browser keeps what a person signed in to.
#[must_use]
pub fn profile_dir(workspace_root: &Path) -> PathBuf {
    own_home().map_or_else(
        || workspace_root.join(".chrome-profile"),
        |home| home.join("profile"),
    )
}

impl GuestBrowserRuntime {
    /// A runtime backed by the HTTP-only [`BrowserEngine::TestDouble`].
    #[must_use]
    pub fn new(workspace_root: PathBuf, proxy_listen_addr: impl Into<String>) -> Self {
        Self::with_engine(workspace_root, proxy_listen_addr, BrowserEngine::TestDouble)
    }

    #[must_use]
    pub fn with_engine(
        workspace_root: PathBuf,
        proxy_listen_addr: impl Into<String>,
        engine: BrowserEngine,
    ) -> Self {
        Self {
            engine,
            chromium: None,
            page_seq: 0,
            shown_on_desktop: false,
            desktop_failed: false,
            logs: Arc::new(Mutex::new(LogBuffer::new())),
            cdp: CdpBridge::new(),
            workspace_root,
            proxy_listen_addr: proxy_listen_addr.into(),
            max_tabs: 8,
            current_page: None,
            history: VecDeque::new(),
            input_state: input::BrowserInputState::default(),
            latest_frame_png: screencast::blank_png_frame(),
        }
    }

    /// Starts (or restarts, after a crash) the real browser.
    async fn chromium_session(&mut self) -> Result<&mut ChromiumSession, String> {
        let settings = match &self.engine {
            BrowserEngine::Chromium(s) => s.clone(),
            BrowserEngine::Disabled => return Err("no browser is available in this image".into()),
            BrowserEngine::TestDouble => return Err("not a Chromium engine".into()),
        };
        if let Some(s) = self.chromium.as_mut()
            && !s.is_alive()
        {
            self.chromium = None;
        }
        if self.chromium.is_none() {
            let session = if let Some(local) = &settings.local {
                let profile_dir = local.profile_dir.display().to_string();
                let args = launch::build_local_chromium_args(&launch::LocalLaunchConfig {
                    profile_dir: profile_dir.clone(),
                    devtools_port: settings.devtools_port,
                    headless: local.headless,
                    window_name: local.window_name.clone(),
                });
                self.launch_chromium(
                    &settings,
                    args,
                    &profile_dir,
                    DevtoolsLink::Port(settings.devtools_port),
                    None,
                )
                .await?
            } else {
                self.launch_guest_chromium(&settings).await?
            };
            self.chromium = Some(session);
        }
        self.chromium
            .as_mut()
            .ok_or_else(|| "browser unavailable".to_string())
    }

    /// Starts the computer's browser: on the desktop when that is turned on and works,
    /// otherwise headless. A shown browser that fails to start is not retried in this guest,
    /// so one broken desktop costs one slow start, not one per page.
    async fn launch_guest_chromium(
        &mut self,
        settings: &ChromiumSettings,
    ) -> Result<ChromiumSession, String> {
        let profile_dir = profile_dir(&self.workspace_root).display().to_string();
        if let Some(home) = own_home() {
            // Left from the last browser, which no longer needs them.
            let _ = std::fs::remove_dir_all(home.join(qa::UPLOADS));
        }
        let config = |on_desktop| ChromiumLaunchConfig {
            proxy_url: format!("http://{}", settings.proxy_addr),
            profile_dir: profile_dir.clone(),
            on_desktop,
        };
        if settings.on_desktop && !self.desktop_failed {
            let shown = match crate::desktop::ensure_desktop_running().await {
                Ok(()) => {
                    let args = launch::build_chromium_args(&config(true));
                    self.launch_chromium(
                        settings,
                        args,
                        &profile_dir,
                        DevtoolsLink::Pipe,
                        Some(crate::desktop::DESKTOP_DISPLAY),
                    )
                    .await
                }
                Err(e) => Err(e),
            };
            match shown {
                Ok(session) => {
                    self.shown_on_desktop = true;
                    return Ok(session);
                }
                Err(_) => {
                    // The reason can quote the browser's own log, which can name a page, so it
                    // stays out of the log line.
                    tracing::warn!(
                        "the browser could not be shown on the desktop; running it headless"
                    );
                    self.desktop_failed = true;
                }
            }
        }
        self.shown_on_desktop = false;
        let args = launch::build_chromium_args(&config(false));
        self.launch_chromium(settings, args, &profile_dir, DevtoolsLink::Pipe, None)
            .await
    }

    async fn launch_chromium(
        &self,
        settings: &ChromiumSettings,
        args: Vec<String>,
        profile_dir: &str,
        link: DevtoolsLink,
        display: Option<&str>,
    ) -> Result<ChromiumSession, String> {
        ChromiumSession::launch(
            &settings.bin,
            args,
            profile_dir,
            link,
            &downloads_dir(&self.workspace_root),
            display,
            Arc::clone(&self.logs),
        )
        .await
    }

    /// The running browser is shown on the computer's desktop rather than headless.
    #[must_use]
    pub fn shown_on_desktop(&self) -> bool {
        self.chromium.is_some() && self.shown_on_desktop
    }

    /// Shuts the real browser down cleanly, if one is running. It is started again on demand by
    /// the next navigation. Used around profile seal/restore so the profile directory is not
    /// copied from, or written under, a live browser.
    pub async fn close_browser(&mut self) {
        if let Some(session) = self.chromium.take() {
            session.shutdown().await;
            self.current_page = None;
        }
    }

    /// Raises the browser window above the user's other windows. Returns `false` when no
    /// window is open yet (it opens on the bot's first navigation).
    pub async fn bring_to_front(&mut self) -> Result<bool, String> {
        let Some(session) = self.chromium.as_mut() else {
            return Ok(false);
        };
        if !session.is_alive() {
            self.chromium = None;
            return Ok(false);
        }
        session
            .call("Page.bringToFront", serde_json::json!({}))
            .await?;
        Ok(true)
    }

    fn require_available(&self) -> Result<(), String> {
        match self.engine {
            BrowserEngine::Disabled => Err("no browser is available in this image".into()),
            _ => Ok(()),
        }
    }

    /// Re-reads URL/title from the browser and records the origin the host will enforce for
    /// origin-bound fills. The origin comes from the browser's navigation history, not from
    /// anything the page can set, and is refreshed so redirects and link clicks are reflected.
    pub async fn sync_chromium_page(&mut self) -> Result<BrowserPageState, String> {
        let (info, frame) = {
            let s = self.chromium_session().await?;
            (s.current_page().await?, s.main_frame_id().to_string())
        };
        let page_id = match &self.current_page {
            Some(p) => p.page_id.clone(),
            None => {
                self.page_seq += 1;
                format!("page-{}", self.page_seq)
            }
        };
        self.cdp
            .set_page_origin(page_id.clone(), origin_of(&info.url));
        let state = BrowserPageState {
            page_id,
            frame_id: frame,
            url: info.url,
            title: info.title,
            html: String::new(),
        };
        self.current_page = Some(state.clone());
        Ok(state)
    }

    async fn ingest_chromium_snapshot(&mut self) -> Result<AxSnapshot, String> {
        let page = self.sync_chromium_page().await?;
        let raw = self.chromium_session().await?.ax_tree_json().await?;
        self.cdp
            .ingest_snapshot(&page.page_id, std::slice::from_ref(&page.frame_id), &raw)
            .map_err(|e| e.to_string())
    }

    /// The live screen as a PNG: from the real browser, or the placeholder for the test double.
    pub async fn screenshot_png(&mut self) -> Result<Vec<u8>, String> {
        match self.engine {
            BrowserEngine::Chromium(_) => {
                // Nothing to show before the first page is opened.
                if self.chromium.is_none() {
                    return Ok(self.latest_frame_png.clone());
                }
                let png = self.chromium_session().await?.screenshot_png().await?;
                self.latest_frame_png.clone_from(&png);
                Ok(png)
            }
            BrowserEngine::TestDouble => Ok(self.latest_frame_png.clone()),
            BrowserEngine::Disabled => Err("no browser is available in this image".into()),
        }
    }

    /// Applies a take-control pointer click to the page.
    pub async fn input_pointer(&mut self, x: u32, y: u32, button: u8) -> Result<(), String> {
        self.input_state.record_pointer(x, y, button);
        if matches!(self.engine, BrowserEngine::Chromium(_)) && self.chromium.is_some() {
            self.chromium_session()
                .await?
                .click_at(f64::from(x), f64::from(y), button)
                .await?;
        } else if let Some(ref page) = self.current_page {
            self.latest_frame_png = screencast::render_state_png(page, &self.input_state);
        }
        Ok(())
    }

    pub async fn input_key(&mut self, key: &str, pressed: bool) -> Result<(), String> {
        self.input_state.record_key(key, pressed);
        if matches!(self.engine, BrowserEngine::Chromium(_)) && self.chromium.is_some() {
            self.chromium_session().await?.key(key, pressed).await?;
        }
        Ok(())
    }

    pub async fn input_scroll(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        self.input_state.record_scroll(dx, dy);
        if matches!(self.engine, BrowserEngine::Chromium(_)) && self.chromium.is_some() {
            self.chromium_session().await?.scroll(dx, dy).await?;
        }
        Ok(())
    }

    /// Types a secret into a validated element. The host-side bridge checks the element
    /// reference and that the *live* page origin matches the origin the secret is bound to.
    pub async fn fill_secret(
        &mut self,
        element_ref: &ElementRef,
        bound_origin: &str,
        secret_utf8: &[u8],
        any_field: bool,
    ) -> Result<(), CdpError> {
        if matches!(self.engine, BrowserEngine::Chromium(_)) {
            // Refresh the origin from the browser first so a redirect cannot leave a stale
            // (matching) origin recorded for a page that is now elsewhere.
            self.sync_chromium_page().await.map_err(CdpError::Browser)?;
        }
        self.cdp
            .fill_secret(element_ref, bound_origin, secret_utf8)?;
        if matches!(self.engine, BrowserEngine::Chromium(_)) {
            let text = std::str::from_utf8(secret_utf8)
                .map_err(|_| CdpError::InvalidPayload("secret is not valid UTF-8".into()))?;
            let node = element_ref.backend_node_id;
            let session = self.chromium_session().await.map_err(CdpError::Browser)?;
            // Register the secret before it reaches the page, so a page that echoes it into
            // the console or a request URL has it scrubbed from `browser_logs`.
            session.remember_secret(text);
            session
                .wait_actionable(
                    node,
                    actionability::ActionCheck::Type,
                    actionability::DEFAULT_WAIT_MS,
                    &element_ref.role,
                    &element_ref.name,
                )
                .await
                .map_err(CdpError::NotActionable)?;
            // Asked last, so the field cannot turn into a readable one while it was waited for.
            if !any_field
                && !session
                    .is_password_field(node)
                    .await
                    .map_err(CdpError::Browser)?
            {
                return Err(CdpError::NotActionable(
                    "this is not a password field, so the secret would be readable on the page. \
                     Use the password field, or ask the person to allow this secret in any field \
                     on the Vault page"
                        .into(),
                ));
            }
            session
                .type_into_node(node, text)
                .await
                .map_err(CdpError::Browser)?;
        }
        Ok(())
    }

    pub async fn open_url(&mut self, url: &str, max_tabs: u32) -> Result<BrowserPageState, String> {
        self.require_available()?;
        if matches!(self.engine, BrowserEngine::Chromium(_)) {
            self.max_tabs = max_tabs.clamp(1, 32);
            self.chromium_session().await?.navigate(url).await?;
            self.current_page = None; // a fresh navigation is a fresh page id
            let state = self.sync_chromium_page().await?;
            self.ingest_chromium_snapshot().await?;
            return Ok(state);
        }
        let cap = max_tabs.clamp(1, 32);
        self.max_tabs = cap;
        if let Some(prev) = self.current_page.take() {
            while self.history.len() >= cap as usize {
                self.history.pop_front();
            }
            self.history.push_back(prev);
        }

        let html = devtools::fetch_html_via_http(url, &self.proxy_listen_addr).await?;
        let title = devtools::extract_html_title(&html).unwrap_or_else(|| url.to_string());
        let page_id = format!("page-{}", self.history.len() + 1);
        let frame_id = "main-frame".to_string();

        self.cdp.set_page_origin(page_id.clone(), origin_of(url));
        let raw_ax = devtools::build_cdp_ax_json(&html, &frame_id);
        self.cdp
            .ingest_snapshot(&page_id, std::slice::from_ref(&frame_id), &raw_ax)
            .map_err(|e| e.to_string())?;

        let state = BrowserPageState {
            page_id,
            frame_id,
            url: url.to_string(),
            title,
            html,
        };
        self.latest_frame_png = screencast::render_state_png(&state, &self.input_state);
        self.current_page = Some(state.clone());
        Ok(state)
    }

    pub async fn back(&mut self) -> Result<BrowserPageState, String> {
        self.require_available()?;
        if matches!(self.engine, BrowserEngine::Chromium(_)) {
            self.chromium_session().await?.back().await?;
            let state = self.sync_chromium_page().await?;
            self.ingest_chromium_snapshot().await?;
            return Ok(state);
        }
        let Some(prev) = self.history.pop_back() else {
            return Err("no previous page in browser history".into());
        };
        let raw_ax = devtools::build_cdp_ax_json(&prev.html, &prev.frame_id);
        self.cdp
            .set_page_origin(prev.page_id.clone(), origin_of(&prev.url));
        self.cdp
            .ingest_snapshot(&prev.page_id, std::slice::from_ref(&prev.frame_id), &raw_ax)
            .map_err(|e| e.to_string())?;
        self.latest_frame_png = screencast::render_state_png(&prev, &self.input_state);
        self.current_page = Some(prev.clone());
        Ok(prev)
    }

    /// One window of the current page's full text, for pages longer than a snapshot.
    pub async fn read_text(
        &mut self,
        offset: usize,
        limit: usize,
    ) -> Result<PageTextWindow, String> {
        self.require_available()?;
        let full = if matches!(self.engine, BrowserEngine::Chromium(_)) {
            self.chromium_session().await?.page_text().await?
        } else {
            let page = self.current_page.as_ref().ok_or("no page is open")?;
            html_to_text(&page.html)
        };
        Ok(page_text_window(&full, offset, limit))
    }

    pub async fn snapshot(&mut self, page_id: &str) -> Result<AxSnapshot, CdpError> {
        if matches!(self.engine, BrowserEngine::Chromium(_)) {
            if self.chromium.is_none() {
                return Err(CdpError::NoSnapshot);
            }
            let snap = self
                .ingest_chromium_snapshot()
                .await
                .map_err(CdpError::Browser)?;
            if !page_id.is_empty() && page_id != snap.page_id {
                return Err(CdpError::NoSnapshot);
            }
            return Ok(snap);
        }
        let Some(ref page) = self.current_page else {
            return Err(CdpError::NoSnapshot);
        };
        let target_page = if page_id.is_empty() {
            page.page_id.as_str()
        } else {
            page_id
        };
        if target_page != page.page_id {
            return Err(CdpError::NoSnapshot);
        }
        let raw_ax = devtools::build_cdp_ax_json(&page.html, &page.frame_id);
        self.cdp
            .ingest_snapshot(&page.page_id, std::slice::from_ref(&page.frame_id), &raw_ax)
    }

    /// Acts on an element after waiting up to the default time for it to be ready.
    pub async fn act(
        &mut self,
        el: &ElementRef,
        action: &CdpActionKind,
    ) -> Result<String, CdpError> {
        self.act_with_wait(el, action, None).await
    }

    /// Acts on an element once it is ready: attached, visible, enabled, not moving and, for a
    /// click, not covered by another element. `wait_ms` caps the wait (default
    /// [`actionability::DEFAULT_WAIT_MS`], at most [`actionability::MAX_WAIT_MS`]; `Some(0)`
    /// checks once). A timeout fails with [`CdpError::NotActionable`] saying why.
    pub async fn act_with_wait(
        &mut self,
        el: &ElementRef,
        action: &CdpActionKind,
        wait_ms: Option<u64>,
    ) -> Result<String, CdpError> {
        // The bridge validates the reference (page, frame, snapshot version, interactive)
        // before anything reaches the browser.
        let out = self.cdp.act(el, action)?;
        if matches!(self.engine, BrowserEngine::Chromium(_)) {
            let node = el.backend_node_id;
            let wait = actionability::clamp_wait_ms(wait_ms);
            let session = self.chromium_session().await.map_err(CdpError::Browser)?;
            let (role, name) = (el.role.as_str(), el.name.as_str());
            match action {
                CdpActionKind::Click => session.click_node_when_ready(node, wait, role, name).await,
                CdpActionKind::Focus => session.focus_node_when_ready(node, wait, role, name).await,
                CdpActionKind::Type { text } => {
                    session
                        .type_into_node_when_ready(node, text, wait, role, name)
                        .await
                }
            }
            .map_err(|e| {
                if e.starts_with("could not ") {
                    CdpError::NotActionable(e)
                } else {
                    CdpError::Browser(e)
                }
            })?;
            return Ok(out);
        }
        if let Some(ref page) = self.current_page {
            self.latest_frame_png = screencast::render_state_png(page, &self.input_state);
        }
        Ok(out)
    }
}

impl GuestBrowserRuntime {
    /// Warnings and errors the page produced after `since`: console problems, uncaught
    /// exceptions and failed requests. Text is capped and secrets typed by secret fill are
    /// scrubbed. Works whether or not a browser is running (an empty read if none ever ran).
    #[must_use]
    pub fn read_logs(&self, since: u64, max: u32, min_level: BrowserLogLevel) -> BrowserLogsOutput {
        let max = max.clamp(1, uggla_sandbox::browser_logs::MAX_BROWSER_LOGS_PER_READ);
        match self.logs.lock() {
            Ok(logs) => logs.read(since, max, min_level),
            Err(_) => BrowserLogsOutput::default(),
        }
    }
}

fn origin_of(url: &str) -> String {
    if let Some((scheme, rest)) = url.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        return format!("{scheme}://{authority}");
    }
    url.to_string()
}

/// One window of a page's text. `offset` and `limit` count characters, not bytes, so a window
/// never splits a character. `next_offset` is `None` once the end has been reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageTextWindow {
    pub text: String,
    pub total_chars: usize,
    pub next_offset: Option<usize>,
}

/// Longest window one read returns.
pub const MAX_READ_CHARS: usize = 16_000;

#[must_use]
pub fn page_text_window(full: &str, offset: usize, limit: usize) -> PageTextWindow {
    let limit = limit.clamp(1, MAX_READ_CHARS);
    let total_chars = full.chars().count();
    let text: String = full.chars().skip(offset).take(limit).collect();
    let end = offset.saturating_add(limit);
    PageTextWindow {
        text,
        total_chars,
        next_offset: (end < total_chars).then_some(end),
    }
}

/// The visible text of an HTML document, for the HTTP-only test engine.
#[must_use]
pub fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod read_window_tests {
    use super::*;

    #[test]
    fn a_page_is_read_in_windows_until_the_end() {
        let text = "abcdefghij";
        let first = page_text_window(text, 0, 4);
        assert_eq!(
            (first.text.as_str(), first.next_offset, first.total_chars),
            ("abcd", Some(4), 10)
        );
        let second = page_text_window(text, 4, 4);
        assert_eq!(
            (second.text.as_str(), second.next_offset),
            ("efgh", Some(8))
        );
        let last = page_text_window(text, 8, 4);
        assert_eq!((last.text.as_str(), last.next_offset), ("ij", None));
    }

    #[test]
    fn reading_past_the_end_is_empty_not_an_error() {
        let w = page_text_window("short", 500, 100);
        assert_eq!(
            (w.text.as_str(), w.next_offset, w.total_chars),
            ("", None, 5)
        );
    }

    #[test]
    fn windows_count_characters_so_they_never_split_one() {
        let text = "日本語のテキスト";
        let w = page_text_window(text, 1, 3);
        assert_eq!(w.text, "本語の");
        assert_eq!(w.next_offset, Some(4));
    }

    #[test]
    fn the_window_size_is_capped() {
        let big = "x".repeat(MAX_READ_CHARS * 2);
        let w = page_text_window(&big, 0, usize::MAX);
        assert_eq!(w.text.chars().count(), MAX_READ_CHARS);
        assert_eq!(w.next_offset, Some(MAX_READ_CHARS));
    }

    #[test]
    fn html_becomes_plain_text() {
        assert_eq!(html_to_text("<h1>Hi</h1><p>one  two</p>"), "Hi one two");
    }
}
