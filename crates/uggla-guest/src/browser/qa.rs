//! The QA browser tools, run against the real browser: hover, key, scroll, wait, screenshot,
//! upload and tabs (see [`uggla_sandbox::browser_qa`]). Every element is checked against the
//! latest snapshot first, exactly as for a click, so a stale or foreign reference never
//! reaches the page.

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use uggla_sandbox::browser_qa::{
    BrowserQaOp, BrowserQaOutput, BrowserTab, DEFAULT_WAIT_FOR_MS, KeyModifier,
    MAX_FULL_PAGE_HEIGHT, MAX_SCROLL_PX, MAX_UPLOAD_FILES, MAX_WAIT_FOR_MS, MAX_WAIT_TEXT_CHARS,
    TabAction, WaitFor,
};
use uggla_sandbox::cdp::ElementRef;

use super::{BrowserEngine, GuestBrowserRuntime, actionability, keys};

/// Largest file one upload may pick.
pub const MAX_UPLOAD_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// Largest screenshot kept. The host passes at most this much on to the model.
pub const MAX_SCREENSHOT_BYTES: usize = 4 * 1024 * 1024;
/// Where screenshots go, under the workspace.
pub const SCREENSHOT_DIR: &str = "screenshots";
/// How often a wait looks again.
const WAIT_POLL: Duration = Duration::from_millis(150);

impl GuestBrowserRuntime {
    /// Runs one QA tool. Failures come back as `ok: false` with a reason, never as a dropped
    /// channel.
    pub async fn qa(&mut self, op: BrowserQaOp) -> BrowserQaOutput {
        match self.engine {
            BrowserEngine::Chromium(_) => {}
            BrowserEngine::Disabled => {
                return BrowserQaOutput::failed("no browser is available in this image");
            }
            BrowserEngine::TestDouble => {
                return BrowserQaOutput::failed(
                    "this tool needs the real browser, which this computer does not run",
                );
            }
        }
        match self.run_qa(op).await {
            Ok(out) => out,
            Err(message) => BrowserQaOutput::failed(message),
        }
    }

    async fn run_qa(&mut self, op: BrowserQaOp) -> Result<BrowserQaOutput, String> {
        match op {
            BrowserQaOp::Hover {
                element_ref,
                wait_ms,
            } => {
                self.check_ref(&element_ref)?;
                let wait = actionability::clamp_wait_ms(wait_ms.map(u64::from));
                let (node, role, name) = parts(&element_ref);
                self.chromium_session()
                    .await?
                    .hover_node_when_ready(node, wait, role, name)
                    .await?;
                Ok(BrowserQaOutput::done(format!(
                    "the pointer is over {role} '{name}'"
                )))
            }
            BrowserQaOp::Key {
                key,
                modifiers,
                element_ref,
                wait_ms,
            } => {
                self.press(&key, &modifiers, element_ref.as_ref(), wait_ms)
                    .await
            }
            BrowserQaOp::Scroll {
                element_ref,
                dx,
                dy,
            } => {
                if let Some(el) = element_ref {
                    self.check_ref(&el)?;
                    let (node, role, name) = parts(&el);
                    self.chromium_session()
                        .await?
                        .show_node_when_ready(node, actionability::DEFAULT_WAIT_MS, role, name)
                        .await?;
                    return Ok(BrowserQaOutput::done(format!(
                        "scrolled {role} '{name}' into view"
                    )));
                }
                if dx == 0 && dy == 0 {
                    return Err("give an element to scroll to, or dx/dy in pixels".into());
                }
                let (dx, dy) = (
                    dx.clamp(-MAX_SCROLL_PX, MAX_SCROLL_PX),
                    dy.clamp(-MAX_SCROLL_PX, MAX_SCROLL_PX),
                );
                self.chromium_session().await?.scroll(dx, dy).await?;
                Ok(BrowserQaOutput::done(format!(
                    "scrolled by {dx}, {dy} pixels"
                )))
            }
            BrowserQaOp::Wait { until, timeout_ms } => self.wait_for(until, timeout_ms).await,
            BrowserQaOp::Screenshot {
                full_page,
                element_ref,
            } => self.screenshot(full_page, element_ref.as_ref()).await,
            BrowserQaOp::Upload { element_ref, paths } => self.upload(&element_ref, &paths).await,
            BrowserQaOp::Tabs { action } => self.tabs(action).await,
        }
    }

    /// The reference must name an element of the latest snapshot of the active tab.
    fn check_ref(&self, el: &ElementRef) -> Result<(), String> {
        self.cdp.validate(el).map_err(|e| e.to_string())
    }

    async fn press(
        &mut self,
        key: &str,
        modifiers: &[KeyModifier],
        element_ref: Option<&ElementRef>,
        wait_ms: Option<u32>,
    ) -> Result<BrowserQaOutput, String> {
        let def = keys::key_def(key, modifiers)?;
        if let Some(el) = element_ref {
            self.check_ref(el)?;
            let (node, role, name) = parts(el);
            let wait = actionability::clamp_wait_ms(wait_ms.map(u64::from));
            self.chromium_session()
                .await?
                .focus_node_when_ready(node, wait, role, name)
                .await?;
        }
        self.chromium_session()
            .await?
            .press_key(&def, modifiers)
            .await?;
        // A key can follow a link or submit a form; report where the tab is now.
        let state = self.sync_chromium_page().await?;
        let shown = shown_key(&def.key, modifiers);
        let mut out = BrowserQaOutput::done(format!("pressed {shown}"));
        out.url = Some(state.url);
        Ok(out)
    }

    async fn wait_for(
        &mut self,
        until: WaitFor,
        timeout_ms: Option<u32>,
    ) -> Result<BrowserQaOutput, String> {
        let limit_ms = timeout_ms
            .unwrap_or(DEFAULT_WAIT_FOR_MS)
            .min(MAX_WAIT_FOR_MS);
        let limit = Duration::from_millis(u64::from(limit_ms));
        if let WaitFor::Time { ms } = until {
            let ms = ms.min(MAX_WAIT_FOR_MS);
            tokio::time::sleep(Duration::from_millis(u64::from(ms))).await;
            return Ok(BrowserQaOutput::done(format!("waited {ms} ms")));
        }
        if let WaitFor::Text { text } | WaitFor::TextGone { text } | WaitFor::UrlContains { text } =
            &until
            && (text.is_empty() || text.chars().count() > MAX_WAIT_TEXT_CHARS)
        {
            return Err(format!(
                "the text to wait for must be 1 to {MAX_WAIT_TEXT_CHARS} characters"
            ));
        }
        let what = describe_wait(&until);
        let started = Instant::now();
        if matches!(until, WaitFor::Load) {
            let session = self.chromium_session().await?;
            let seen = session.load_count();
            if session.ready_state().await.ok().as_deref() != Some("complete") {
                session
                    .wait_for_next_load(seen, limit)
                    .await
                    .map_err(|_| format!("the page did not finish loading within {limit_ms} ms"))?;
            }
        } else {
            loop {
                if self.condition_met(&until).await? {
                    break;
                }
                if started.elapsed() >= limit {
                    return Err(format!("waited {limit_ms} ms, but {what} never happened"));
                }
                tokio::time::sleep(WAIT_POLL).await;
            }
        }
        let state = self.sync_chromium_page().await?;
        let mut out =
            BrowserQaOutput::done(format!("{what} after {} ms", started.elapsed().as_millis()));
        out.url = Some(state.url);
        Ok(out)
    }

    async fn condition_met(&mut self, until: &WaitFor) -> Result<bool, String> {
        let session = self.chromium_session().await?;
        // A navigation in progress briefly has no document to read; look again.
        let read = match until {
            WaitFor::Text { text } => session.page_shows_text(text).await,
            WaitFor::TextGone { text } => session.page_shows_text(text).await.map(|shown| !shown),
            WaitFor::Element { role, name } => session.shows_element(role, name).await,
            WaitFor::UrlContains { text } => session
                .current_page()
                .await
                .map(|p| p.url.contains(text.as_str())),
            WaitFor::Load | WaitFor::Time { .. } => Ok(true),
        };
        Ok(read.unwrap_or(false))
    }

    async fn screenshot(
        &mut self,
        full_page: bool,
        element_ref: Option<&ElementRef>,
    ) -> Result<BrowserQaOutput, String> {
        let (png, what) = if let Some(el) = element_ref {
            self.check_ref(el)?;
            let (node, role, name) = parts(el);
            let png = self
                .chromium_session()
                .await?
                .element_png(node, actionability::DEFAULT_WAIT_MS, role, name)
                .await?;
            (png, format!("{role} '{name}'"))
        } else if full_page {
            let png = self
                .chromium_session()
                .await?
                .full_page_png(MAX_FULL_PAGE_HEIGHT)
                .await?;
            (png, "the whole page".to_string())
        } else {
            let png = self.chromium_session().await?.screenshot_png().await?;
            (png, "the visible part of the page".to_string())
        };
        if png.len() > MAX_SCREENSHOT_BYTES {
            return Err(format!(
                "the picture of {what} is {} KiB, over the {} KiB limit; take the visible part \
                 or one element instead",
                png.len() / 1024,
                MAX_SCREENSHOT_BYTES / 1024
            ));
        }
        let rel = save_screenshot(&self.workspace_root, &png).await?;
        let mut out = BrowserQaOutput::done(format!("photographed {what}"));
        out.saved_path = Some(rel);
        Ok(out)
    }

    async fn upload(
        &mut self,
        el: &ElementRef,
        paths: &[String],
    ) -> Result<BrowserQaOutput, String> {
        self.check_ref(el)?;
        if paths.is_empty() || paths.len() > MAX_UPLOAD_FILES {
            return Err(format!("pick 1 to {MAX_UPLOAD_FILES} files"));
        }
        let files = paths
            .iter()
            .map(|p| {
                let path = upload_path(&self.workspace_root, p)?;
                match super::own_home() {
                    Some(home) => own_copy(&path, &home.join(UPLOADS)),
                    None => Ok(path),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (node, role, name) = parts(el);
        let session = self.chromium_session().await?;
        let multiple = session
            .file_input(node)
            .await?
            .ok_or_else(|| format!("{role} '{name}' is not a file input"))?;
        if files.len() > 1 && !multiple {
            return Err(format!("{role} '{name}' takes one file"));
        }
        let list: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
        session.set_input_files(node, &list).await?;
        Ok(BrowserQaOutput::done(format!(
            "chose {} file(s) in {role} '{name}'; nothing has been sent yet",
            files.len()
        )))
    }

    async fn tabs(&mut self, action: TabAction) -> Result<BrowserQaOutput, String> {
        let max = self.max_tabs.clamp(1, 32) as usize;
        let message = match action {
            TabAction::List => "the open tabs".to_string(),
            TabAction::New { url } => {
                let tab = self.chromium_session().await?.new_tab(max).await?;
                self.new_page_identity();
                if let Some(url) = url {
                    self.chromium_session().await?.navigate(&url).await?;
                }
                format!("opened {tab} and made it active")
            }
            TabAction::Switch { tab_id } => {
                self.chromium_session().await?.switch_tab(&tab_id).await?;
                self.new_page_identity();
                format!("{tab_id} is now active")
            }
            TabAction::Close { tab_id } => {
                self.chromium_session().await?.close_tab(&tab_id).await?;
                self.new_page_identity();
                format!("closed {tab_id}")
            }
        };
        // The active tab may have changed: record its origin and take a fresh snapshot, so
        // references from another tab are refused rather than acting on the wrong page.
        let state = self.sync_chromium_page().await?;
        self.ingest_chromium_snapshot().await?;
        let tabs = self
            .chromium_session()
            .await?
            .list_tabs()
            .await?
            .into_iter()
            .map(|t| BrowserTab {
                tab_id: t.tab_id,
                url: t.url,
                title: t.title,
                active: t.active,
            })
            .collect();
        let mut out = BrowserQaOutput::done(message);
        out.url = Some(state.url);
        out.tabs = tabs;
        Ok(out)
    }

    /// The active tab changed: the next sync gives it a new page id, so element references
    /// and the recorded origin of the old tab no longer apply.
    fn new_page_identity(&mut self) {
        self.current_page = None;
    }
}

fn parts(el: &ElementRef) -> (i64, &str, &str) {
    (el.backend_node_id, el.role.as_str(), el.name.as_str())
}

fn shown_key(key: &str, modifiers: &[KeyModifier]) -> String {
    let mut parts: Vec<&str> = modifiers
        .iter()
        .map(|m| match m {
            KeyModifier::Alt => "Alt",
            KeyModifier::Control => "Control",
            KeyModifier::Meta => "Meta",
            KeyModifier::Shift => "Shift",
        })
        .collect();
    let name = if key == " " { "Space" } else { key };
    parts.push(name);
    parts.join("+")
}

fn describe_wait(until: &WaitFor) -> String {
    let cut = |t: &str| t.chars().take(60).collect::<String>();
    match until {
        WaitFor::Text { text } => format!("the text '{}' appeared", cut(text)),
        WaitFor::TextGone { text } => format!("the text '{}' went away", cut(text)),
        WaitFor::Element { role, name } if name.is_empty() => format!("a {} appeared", cut(role)),
        WaitFor::Element { role, name } => format!("{} '{}' appeared", cut(role), cut(name)),
        WaitFor::UrlContains { text } => format!("the address contained '{}'", cut(text)),
        WaitFor::Load => "the page finished loading".into(),
        WaitFor::Time { ms } => format!("{ms} ms passed"),
    }
}

/// The folder in the browser's home for copies of files a page was given.
pub(super) const UPLOADS: &str = "uploads";

/// Copies a file a page is about to get to where only the browser can write. A command runs at
/// the same time and could otherwise put a link to the browser's own files in its place.
fn own_copy(path: &Path, uploads: &Path) -> Result<PathBuf, String> {
    let failed = |e: std::io::Error| format!("could not read the file to upload: {e}");
    let mut file = std::fs::File::open(path).map_err(failed)?;
    // `path` has no links left in it, so anything else was put there since it was checked.
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd as _;
        let opened = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()));
        if opened.map_err(failed)? != path {
            return Err("the file to upload was replaced meanwhile".into());
        }
    }
    let name = path.file_name().ok_or("the file has no name")?;
    let dir = uploads.join(format!("{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).map_err(failed)?;
    let copy = dir.join(name);
    let mut out = std::fs::File::create_new(&copy).map_err(failed)?;
    let limit = MAX_UPLOAD_FILE_BYTES + 1;
    let copied = std::io::copy(&mut std::io::Read::take(&mut file, limit), &mut out);
    if copied.map_err(failed)? == limit {
        return Err("the file to upload is over 50 MiB".into());
    }
    Ok(copy)
}

/// Resolves a file to upload. It must be a regular file inside the workspace, given as a path
/// under `/workspace` or relative to it, with no hidden directory or file on the way: the
/// browser profile (cookies and saved sessions) and tools' credentials live in hidden
/// directories, and none of that may leave the computer through an upload.
pub fn upload_path(workspace_root: &Path, raw: &str) -> Result<PathBuf, String> {
    let refuse = |why: &str| {
        Err(format!(
            "cannot upload `{}`: {why}",
            raw.chars().take(120).collect::<String>()
        ))
    };
    let rel = raw
        .strip_prefix("/workspace/")
        .or_else(|| (!raw.starts_with('/')).then_some(raw));
    let Some(rel) = rel.filter(|r| !r.trim().is_empty()) else {
        return refuse("only files in /workspace can be uploaded");
    };
    let mut joined = workspace_root.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => {
                if seg.to_string_lossy().starts_with('.') {
                    return refuse("hidden files and folders are never uploaded");
                }
                joined.push(seg);
            }
            Component::CurDir => {}
            _ => return refuse("the path leaves /workspace"),
        }
    }
    let root = std::fs::canonicalize(workspace_root).map_err(|e| e.to_string())?;
    let Ok(real) = std::fs::canonicalize(&joined) else {
        return refuse("no such file");
    };
    if !real.starts_with(&root) {
        return refuse("it links outside /workspace");
    }
    // A link inside the workspace may still point into a hidden folder.
    if real
        .strip_prefix(&root)
        .map(|r| {
            r.components()
                .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
        })
        .unwrap_or(true)
    {
        return refuse("hidden files and folders are never uploaded");
    }
    let meta = std::fs::metadata(&real).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return refuse("it is not a file");
    }
    if meta.len() > MAX_UPLOAD_FILE_BYTES {
        return refuse("it is over 50 MiB");
    }
    Ok(real)
}

/// Writes a screenshot to `screenshots/shot-<digits>.png` and returns that relative path.
async fn save_screenshot(workspace_root: &Path, png: &[u8]) -> Result<String, String> {
    let dir = workspace_root.join(SCREENSHOT_DIR);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("could not save the screenshot: {e}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    for n in 0..100u32 {
        let rel = format!("{SCREENSHOT_DIR}/shot-{stamp}{n:02}.png");
        let path = workspace_root.join(&rel);
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
        {
            Ok(mut f) => {
                use tokio::io::AsyncWriteExt as _;
                f.write_all(png)
                    .await
                    .map_err(|e| format!("could not save the screenshot: {e}"))?;
                return Ok(rel);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("could not save the screenshot: {e}")),
        }
    }
    Err("could not save the screenshot: too many taken at once".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("fixtures")).unwrap();
        std::fs::write(dir.path().join("fixtures/cv.pdf"), b"%PDF").unwrap();
        std::fs::create_dir_all(dir.path().join(".chrome-profile/Default")).unwrap();
        std::fs::write(
            dir.path().join(".chrome-profile/Default/Cookies"),
            b"secret",
        )
        .unwrap();
        std::fs::write(dir.path().join(".env"), b"TOKEN=x").unwrap();
        dir
    }

    #[test]
    fn workspace_files_can_be_uploaded_by_either_spelling() {
        let ws = workspace();
        let a = upload_path(ws.path(), "/workspace/fixtures/cv.pdf").unwrap();
        let b = upload_path(ws.path(), "fixtures/cv.pdf").unwrap();
        assert_eq!(a, b);
        assert!(a.ends_with("fixtures/cv.pdf"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_page_gets_a_copy_and_never_what_a_link_put_there_meanwhile_points_to() {
        let ws = workspace();
        let own = tempfile::tempdir().unwrap();
        let uploads = own.path().join(UPLOADS);
        let checked = upload_path(ws.path(), "fixtures/cv.pdf").unwrap();
        let copy = own_copy(&checked, &uploads).unwrap();
        assert!(copy.starts_with(&uploads) && copy.ends_with("cv.pdf"));
        assert_eq!(
            std::fs::read(&copy).unwrap(),
            std::fs::read(&checked).unwrap()
        );

        let cookies = own.path().join("Cookies");
        std::fs::write(&cookies, "secret").unwrap();
        std::fs::remove_file(&checked).unwrap();
        std::os::unix::fs::symlink(&cookies, &checked).unwrap();
        let refused = own_copy(&checked, &uploads).unwrap_err();
        assert!(refused.contains("replaced"), "{refused}");
    }

    #[test]
    fn nothing_outside_the_workspace_or_hidden_is_uploaded() {
        let ws = workspace();
        for bad in [
            "/etc/passwd",
            "/workspace/../etc/passwd",
            "fixtures/../../etc/passwd",
            ".chrome-profile/Default/Cookies",
            "/workspace/.chrome-profile/Default/Cookies",
            ".env",
            "",
            "/workspace/",
            "fixtures",
            "fixtures/missing.pdf",
        ] {
            assert!(upload_path(ws.path(), bad).is_err(), "{bad} was allowed");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_cannot_reach_hidden_or_outside_files() {
        let ws = workspace();
        std::os::unix::fs::symlink("/etc/passwd", ws.path().join("passwd")).unwrap();
        std::os::unix::fs::symlink(
            ws.path().join(".chrome-profile/Default/Cookies"),
            ws.path().join("cookies"),
        )
        .unwrap();
        assert!(upload_path(ws.path(), "passwd").is_err());
        assert!(upload_path(ws.path(), "cookies").is_err());
    }

    #[test]
    fn oversized_files_are_refused() {
        let ws = workspace();
        let f = std::fs::File::create(ws.path().join("big.bin")).unwrap();
        f.set_len(MAX_UPLOAD_FILE_BYTES + 1).unwrap();
        assert!(
            upload_path(ws.path(), "big.bin")
                .unwrap_err()
                .contains("50 MiB")
        );
    }

    #[tokio::test]
    async fn screenshots_are_saved_where_the_host_picks_them_up() {
        let ws = tempfile::tempdir().unwrap();
        let rel = save_screenshot(ws.path(), b"\x89PNG").await.unwrap();
        let name = rel.strip_prefix("screenshots/shot-").unwrap();
        assert!(name.ends_with(".png"));
        assert!(
            name.trim_end_matches(".png")
                .chars()
                .all(|c| c.is_ascii_digit())
        );
        let again = save_screenshot(ws.path(), b"\x89PNG").await.unwrap();
        assert_ne!(rel, again);
        assert_eq!(std::fs::read(ws.path().join(&rel)).unwrap(), b"\x89PNG");
    }

    #[test]
    fn keys_and_waits_read_plainly() {
        assert_eq!(
            shown_key("a", &[KeyModifier::Control, KeyModifier::Shift]),
            "Control+Shift+a"
        );
        assert_eq!(shown_key(" ", &[]), "Space");
        assert_eq!(
            describe_wait(&WaitFor::Element {
                role: "dialog".into(),
                name: String::new()
            }),
            "a dialog appeared"
        );
    }
}
