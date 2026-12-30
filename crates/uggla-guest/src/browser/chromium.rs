//! A real Chromium driven over the DevTools protocol (013, FR-001..FR-006).
//!
//! This is the production engine. It launches the browser with its own process sandbox
//! enabled, talks to it over DevTools, and turns what the browser
//! reports into the filtered snapshots the host-side [`uggla_sandbox::cdp::CdpBridge`]
//! validates. Page content is untrusted: names are length-capped, ignored nodes are dropped,
//! and navigation is limited to `http`/`https`.
//!
//! Network access never leaves through this process directly: Chromium is pointed at the
//! in-guest loopback proxy, which tunnels over the authenticated host channel, and loopback
//! destinations are *not* exempt from the proxy.
//!
//! In a computer, DevTools runs over a pipe ([`DevtoolsLink::Pipe`]), not a TCP port. A port on
//! loopback would be reachable from the bot's own shell, which runs in the same network
//! namespace, and DevTools has no authentication: anything that connects can read every page,
//! cookie and typed value, including a secret that secret fill just typed. A pipe is held only
//! by this process and the browser it started.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{WebSocketStream, client_async};
use zeroize::Zeroizing;

use super::actionability::{self, ActionCheck, ElementState, NotReady};
use super::logs::LogBuffer;

/// Viewport the live screen and pointer coordinates are expressed in.
pub const VIEWPORT_WIDTH: u32 = 1280;
pub const VIEWPORT_HEIGHT: u32 = 800;

const CALL_TIMEOUT: Duration = Duration::from_secs(20);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(20);
const LOAD_TIMEOUT: Duration = Duration::from_secs(25);
/// Keeps a hostile page's accessibility tree from becoming an unbounded payload.
const MAX_AX_NODES: usize = 2_500;
const MAX_AX_NAME_CHARS: usize = 200;

/// A page state the browser reports after navigation, taken from browser-side history so a
/// page's own scripts cannot choose what the host believes the origin is.
#[derive(Debug, Clone)]
pub struct PageInfo {
    pub url: String,
    pub title: String,
}

/// How much of the browser's own stderr is kept, to explain a failed start.
const STDERR_TAIL_BYTES: usize = 4096;

type WsSink = SplitSink<WebSocketStream<TcpStream>, WsMessage>;
type Reply = Result<Value, String>;

/// Largest DevTools message read from the pipe. A screenshot is the biggest thing the browser
/// sends; anything past this closes the connection rather than growing without bound.
const MAX_PIPE_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// Runs the browser with the two ends of its DevTools pipe on descriptors 3 (commands in) and
/// 4 (replies out), where `--remote-debugging-pipe` expects them. The shell moves this
/// process's stdin and stdout pipes there, points stdin and stdout at /dev/null, and replaces
/// itself with the browser (`$0` is the browser binary, `$@` its arguments). Doing it in the
/// shell keeps this crate free of `unsafe` descriptor juggling.
const PIPE_SHIM: &str = r#"exec "$0" "$@" 3<&0 4>&1 0</dev/null 1>/dev/null"#;

/// How this process reaches the browser's DevTools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevtoolsLink {
    /// A private pipe (`--remote-debugging-pipe`). Nothing else on the machine can connect.
    /// Used in every computer.
    Pipe,
    /// The loopback port (`--remote-debugging-port`). Used only for the local browser on the
    /// user's own machine, which is never given saved secrets.
    Port(u16),
}

/// The write half of the DevTools connection.
enum Outbound {
    Ws(WsSink),
    Pipe(ChildStdin),
}

impl Outbound {
    async fn send(&mut self, text: &str) -> Result<(), String> {
        match self {
            Self::Ws(sink) => sink
                .send(WsMessage::text(text))
                .await
                .map_err(|e| e.to_string()),
            Self::Pipe(pipe) => {
                pipe.write_all(text.as_bytes())
                    .await
                    .map_err(|e| e.to_string())?;
                pipe.write_all(&[0]).await.map_err(|e| e.to_string())?;
                pipe.flush().await.map_err(|e| e.to_string())
            }
        }
    }
}

/// The read half of the DevTools connection.
enum Inbound {
    Ws(SplitStream<WebSocketStream<TcpStream>>),
    Pipe(BufReader<ChildStdout>),
}

impl Inbound {
    /// The next message, or `None` once the connection is closed or misbehaves.
    async fn next(&mut self) -> Option<String> {
        match self {
            Self::Ws(stream) => loop {
                match stream.next().await {
                    Some(Ok(WsMessage::Text(t))) => return Some(t.as_str().to_string()),
                    Some(Ok(WsMessage::Close(_)) | Err(_)) | None => return None,
                    Some(Ok(_)) => {}
                }
            },
            Self::Pipe(pipe) => read_pipe_message(pipe, MAX_PIPE_MESSAGE_BYTES).await,
        }
    }
}

/// Reads one NUL-terminated DevTools message from the pipe, refusing one over `max` bytes.
async fn read_pipe_message<R>(pipe: &mut R, max: usize) -> Option<String>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut message = Vec::new();
    loop {
        let (found, used) = {
            let chunk = pipe.fill_buf().await.ok()?;
            if chunk.is_empty() {
                return None;
            }
            match chunk.iter().position(|b| *b == 0) {
                Some(end) => {
                    message.extend_from_slice(&chunk[..end]);
                    (true, end + 1)
                }
                None => {
                    message.extend_from_slice(chunk);
                    (false, chunk.len())
                }
            }
        };
        pipe.consume(used);
        if message.len() > max {
            return None;
        }
        if found {
            return String::from_utf8(message).ok();
        }
    }
}

/// The problem log shared between the browser's event reader and whoever reads it. It lives
/// in the runtime, so it survives a browser restart and the bot's cursor stays valid.
pub type SharedLogs = Arc<Mutex<LogBuffer>>;

/// State shared with the background task that reads the DevTools connection.
struct Shared {
    pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    /// Counts main-frame load events, so a navigation can wait for the next one.
    loads: watch::Sender<u64>,
    logs: SharedLogs,
    /// Over a pipe, the browser-level connection reaches the page through a session; page
    /// commands carry its id and only its load events count. `None` over a page websocket.
    page_session: Mutex<Option<String>>,
}

impl Shared {
    fn take_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::SeqCst)
    }

    fn page_session(&self) -> Option<String> {
        self.page_session.lock().ok().and_then(|s| s.clone())
    }

    /// Whether an event with this `sessionId` belongs to the page being driven.
    fn is_page_event(&self, session: Option<&str>) -> bool {
        match (self.page_session().as_deref(), session) {
            (None, _) => true,
            (Some(page), Some(s)) => page == s,
            (Some(_), None) => false,
        }
    }
}

/// A command that runs `bin` with DevTools descriptors 3 and 4 joined to this process's
/// stdin and stdout pipes (see [`PIPE_SHIM`]).
fn piped_command(bin: &Path, args: &[String]) -> Command {
    let mut c = Command::new("/bin/sh");
    c.arg("-c")
        .arg(PIPE_SHIM)
        .arg(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    c
}

/// Refuses a launch whose flags do not match how this process will reach DevTools. Over a
/// pipe the browser must not also open a port, which anything in the computer could reach.
fn check_devtools_flags(link: DevtoolsLink, args: &[String]) -> Result<(), String> {
    let has = |flag: &str| {
        args.iter()
            .any(|a| a == flag || a.starts_with(&format!("{flag}=")))
    };
    match link {
        DevtoolsLink::Pipe if has("--remote-debugging-port") => {
            Err("refusing to start: a piped browser must not open a DevTools port".into())
        }
        DevtoolsLink::Pipe if !has("--remote-debugging-pipe") => {
            Err("refusing to start: the browser flags lack --remote-debugging-pipe".into())
        }
        DevtoolsLink::Port(_) if has("--remote-debugging-pipe") => {
            Err("refusing to start: a port browser was given --remote-debugging-pipe".into())
        }
        _ => Ok(()),
    }
}

/// Browser-wide commands are sent on the connection itself, never to a page session.
fn is_browser_command(method: &str) -> bool {
    method.starts_with("Browser.") || method.starts_with("Target.")
}

/// A page this process opened and attached to.
struct Tab {
    /// The id tools use: `tab-1`, `tab-2`, ... Never reused within one browser run.
    tab_id: String,
    target_id: String,
    session_id: String,
}

/// What `browser_tabs` reports about one tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabInfo {
    pub tab_id: String,
    pub url: String,
    pub title: String,
    pub active: bool,
}

pub struct ChromiumSession {
    child: Child,
    sink: Arc<tokio::sync::Mutex<Outbound>>,
    shared: Arc<Shared>,
    reader: JoinHandle<()>,
    /// The pages this process opened and is attached to, oldest first. The active one is the
    /// page session in [`Shared`].
    tabs: Vec<Tab>,
    tabs_opened: u64,
    main_frame_id: String,
}

impl Drop for ChromiumSession {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// A function run on the target element in an isolated world, so the page's own scripts
/// cannot change what it reports. Returns the facts [`ElementState`] holds.
const ELEMENT_STATE_JS: &str = r#"function () {
  const n = this;
  if (!n || !n.isConnected) return { connected: false };
  const el = n.nodeType === 1 ? n : n.parentElement;
  if (!el) return { connected: false };
  const r = el.getBoundingClientRect();
  const st = el.ownerDocument.defaultView.getComputedStyle(el);
  let visible = r.width > 0 && r.height > 0 && st.visibility !== 'hidden' && st.visibility !== 'collapse';
  if (visible && typeof el.checkVisibility === 'function') {
    visible = el.checkVisibility({ visibilityProperty: true, contentVisibilityAuto: true });
  }
  const nativeDisabled = typeof el.matches === 'function' && el.matches(':disabled');
  const ariaDisabled = el.closest('[aria-disabled="true"]') !== null;
  let editable = false;
  if (el.isContentEditable) {
    editable = true;
  } else if (el instanceof HTMLTextAreaElement) {
    editable = !el.readOnly;
  } else if (el instanceof HTMLInputElement) {
    const t = (el.type || 'text').toLowerCase();
    editable = !el.readOnly && !['button', 'submit', 'reset', 'checkbox', 'radio', 'file',
      'image', 'range', 'color', 'hidden'].includes(t);
  }
  if (el.getAttribute('aria-readonly') === 'true') editable = false;
  return { connected: true, visible, enabled: !(nativeDisabled || ariaDisabled), editable,
           rect: [r.x, r.y, r.width, r.height] };
}"#;

/// Run on the element the browser hit, with the target as its argument: is the hit the target
/// or inside it (through shadow roots)? If not, the facts needed to name it, and nothing more.
const HIT_INSIDE_JS: &str = r#"function (target) {
  let n = this;
  while (n) {
    if (n === target) return { inside: true };
    n = n.parentNode || n.host || null;
  }
  const el = this.nodeType === 1 ? this : this.parentElement;
  if (!el) return { inside: false };
  return { inside: false, tag: el.localName || '', id: el.id || '',
           cls: typeof el.className === 'string' ? el.className : '',
           role: el.getAttribute('role') || '' };
}"#;

/// Run on the target in the isolated world just before a click. The hit test and the press are
/// separate moments, and a dialog can open between them. This listens at the window, in the
/// capture phase, so it runs before anything on the page below it: a real pointer event whose
/// path does not include the target is stopped there and noted, and nothing is pressed.
/// It removes itself with [`PRESS_GUARD_END_JS`], or after five seconds.
const PRESS_GUARD_JS: &str = r#"function () {
  const target = this;
  const win = target.ownerDocument.defaultView;
  if (globalThis.__ugglaPressGuard) globalThis.__ugglaPressGuard.remove();
  const kinds = ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click', 'auxclick'];
  const guard = { blocked: null, down: false };
  const onEvent = (e) => {
    if (!e.isTrusted) return;
    if (e.composedPath().includes(target)) {
      if (e.type === 'pointerdown') guard.down = true;
      return;
    }
    // Once the press itself landed on the target, what the page does with it (move it, open a
    // menu under the pointer) is its own business.
    if (guard.down) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    if (!guard.blocked) {
      const el = e.composedPath().find((n) => n.nodeType === 1);
      guard.blocked = el ? { tag: el.localName || '', id: el.id || '',
        cls: typeof el.className === 'string' ? el.className : '',
        role: el.getAttribute('role') || '' } : { tag: '', id: '', cls: '', role: '' };
    }
  };
  for (const k of kinds) win.addEventListener(k, onEvent, { capture: true, passive: false });
  guard.remove = () => {
    for (const k of kinds) win.removeEventListener(k, onEvent, { capture: true });
    win.clearTimeout(timer);
  };
  const timer = win.setTimeout(() => guard.remove(), 5000);
  globalThis.__ugglaPressGuard = guard;
  return true;
}"#;

/// Takes the guard away and says what it stopped, if anything.
const PRESS_GUARD_END_JS: &str = r#"(() => {
  const guard = globalThis.__ugglaPressGuard;
  if (!guard) return null;
  guard.remove();
  delete globalThis.__ugglaPressGuard;
  return guard.blocked;
})()"#;

const ISOLATED_WORLD: &str = "uggla_actionability";
const OBJECT_GROUP: &str = "uggla-actionability";

/// One probe's answer.
enum Probe {
    /// Ready. For a click, the point to click.
    Ready(Option<(f64, f64)>),
    NotReady(NotReady, Option<[f64; 4]>),
}

impl ChromiumSession {
    /// Launches Chromium and attaches to its first page target.
    pub async fn launch(
        bin: &Path,
        args: Vec<String>,
        profile_dir: &str,
        link: DevtoolsLink,
        downloads_dir: &Path,
        display: Option<&str>,
        logs: SharedLogs,
    ) -> Result<Self, String> {
        // A crash can leave profile locks behind, which would make the next start refuse the
        // profile. They are per-process files, never user data.
        for stale in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(Path::new(profile_dir).join(stale));
        }
        let _ = std::fs::create_dir_all(profile_dir);
        let _ = std::fs::create_dir_all(downloads_dir);

        check_devtools_flags(link, &args)?;
        let mut command = match link {
            DevtoolsLink::Pipe => piped_command(bin, &args),
            DevtoolsLink::Port(_) => {
                let mut c = Command::new(bin);
                c.args(&args).stdin(Stdio::null()).stdout(Stdio::null());
                c
            }
        };
        command.stderr(Stdio::piped()).kill_on_drop(true);
        for name in uggla_sandbox::child_env::private_names() {
            command.env_remove(name);
        }
        // The computer's desktop, for a browser shown there. Otherwise the rest of the
        // environment is left as it is: the local browser on the user's own machine uses their display.
        if let Some(display) = display {
            command.env("DISPLAY", display);
        }
        let mut child = command.spawn().map_err(|e| format!("spawn browser: {e}"))?;

        // Keep only the tail of the browser's own log. It is shown when the browser fails to
        // start (the usual causes are sandbox or filesystem problems) and never otherwise.
        let tail = Arc::new(Mutex::new(Vec::<u8>::new()));
        if let Some(mut err) = child.stderr.take() {
            let tail = Arc::clone(&tail);
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                while let Ok(n) = err.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut t) = tail.lock() {
                        t.extend_from_slice(&buf[..n]);
                        let over = t.len().saturating_sub(STDERR_TAIL_BYTES);
                        t.drain(..over);
                    }
                }
            });
        }
        let explain = |why: &str| {
            let log = tail
                .lock()
                .map(|t| String::from_utf8_lossy(&t).into_owned())
                .unwrap_or_default();
            format!("{why}; browser log tail: {}", log.trim())
        };

        let shared = Arc::new(Shared {
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            loads: watch::channel(0).0,
            logs,
            page_session: Mutex::new(None),
        });
        let connect = async {
            match link {
                DevtoolsLink::Pipe => {
                    let to = child.stdin.take().ok_or("browser pipe missing")?;
                    let from = child.stdout.take().ok_or("browser pipe missing")?;
                    Ok::<_, String>((Outbound::Pipe(to), Inbound::Pipe(BufReader::new(from))))
                }
                DevtoolsLink::Port(port) => {
                    let ws_url = wait_for_browser_target(port).await?;
                    let tcp = TcpStream::connect(("127.0.0.1", port))
                        .await
                        .map_err(|e| format!("connect devtools: {e}"))?;
                    let (ws, _) = client_async(ws_url, tcp)
                        .await
                        .map_err(|e| format!("devtools handshake: {e}"))?;
                    let (sink, stream) = ws.split();
                    Ok((Outbound::Ws(sink), Inbound::Ws(stream)))
                }
            }
        };
        let (outbound, inbound) = match tokio::time::timeout(LAUNCH_TIMEOUT, connect).await {
            Ok(Ok(halves)) => halves,
            Ok(Err(e)) => return Err(explain(&e)),
            Err(_) => return Err(explain("browser did not expose DevTools in time")),
        };
        let sink = Arc::new(tokio::sync::Mutex::new(outbound));
        let reader = tokio::spawn(read_loop(inbound, Arc::clone(&sink), Arc::clone(&shared)));
        let mut session = Self {
            child,
            sink,
            shared,
            reader,
            tabs: Vec::new(),
            tabs_opened: 0,
            main_frame_id: "main-frame".into(),
        };
        {
            // If the browser dies, its connection closes and the attach fails at once.
            let attached = tokio::time::timeout(LAUNCH_TIMEOUT, session.attach_first_page())
                .await
                .unwrap_or_else(|_| Err("browser did not open a page in time".into()));
            if let Err(e) = attached {
                // Let the log reader drain what the browser wrote before it stopped.
                tokio::time::sleep(Duration::from_millis(100)).await;
                return Err(explain(&e));
            }
        }
        session.prepare_page().await?;
        // Browser-wide, so tabs opened later download to the same place.
        session
            .call(
                "Browser.setDownloadBehavior",
                json!({ "behavior": "allow", "downloadPath": downloads_dir.display().to_string() }),
            )
            .await?;
        Ok(session)
    }

    /// Closes the browser and waits for it to exit, so its profile files are consistent on disk
    /// (a copy taken from a running browser can catch a database mid-write). Falls back to
    /// killing it if it does not exit in time.
    pub async fn shutdown(mut self) {
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            self.call("Browser.close", json!({})),
        )
        .await;
        if tokio::time::timeout(Duration::from_secs(6), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
    }

    /// `true` while the browser process is still running.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// The tabs this process has open, in the order they were opened. A tab the page itself
    /// closed (`window.close()`) is dropped from the list.
    pub async fn list_tabs(&mut self) -> Result<Vec<TabInfo>, String> {
        let targets = self.call("Target.getTargets", json!({})).await?;
        let infos = targets
            .get("targetInfos")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let find = |id: &str| {
            infos
                .iter()
                .find(|t| t.get("targetId").and_then(Value::as_str) == Some(id))
        };
        self.tabs.retain(|t| find(&t.target_id).is_some());
        let active = self.shared.page_session();
        Ok(self
            .tabs
            .iter()
            .map(|t| {
                let info = find(&t.target_id);
                let field = |k: &str| {
                    info.and_then(|i| i.get(k))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string()
                };
                TabInfo {
                    tab_id: t.tab_id.clone(),
                    url: field("url"),
                    title: field("title"),
                    active: active.as_deref() == Some(t.session_id.as_str()),
                }
            })
            .collect())
    }

    /// Opens a blank tab, makes it the active one and returns its id. Refuses once `max` tabs
    /// are open, so a bot cannot exhaust the computer's memory with tabs.
    pub async fn new_tab(&mut self, max: usize) -> Result<String, String> {
        let open = self.list_tabs().await?.len();
        if open >= max {
            return Err(format!(
                "{open} tabs are open, the most this browser allows; close one first"
            ));
        }
        let created = self
            .call("Target.createTarget", json!({ "url": "about:blank" }))
            .await?;
        let target = created
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or("the browser did not open a tab")?
            .to_string();
        let session = match self.attach(&target).await {
            Ok(s) => s,
            Err(e) => {
                let _ = self
                    .call("Target.closeTarget", json!({ "targetId": target }))
                    .await;
                return Err(e);
            }
        };
        let previous = self.shared.page_session();
        self.set_active(Some(session.clone()));
        if let Err(e) = self.prepare_page().await {
            self.set_active(previous);
            let _ = self
                .call("Target.closeTarget", json!({ "targetId": target }))
                .await;
            return Err(e);
        }
        self.tabs_opened += 1;
        let tab_id = format!("tab-{}", self.tabs_opened);
        self.tabs.push(Tab {
            tab_id: tab_id.clone(),
            target_id: target.clone(),
            session_id: session,
        });
        let _ = self
            .call("Target.activateTarget", json!({ "targetId": target }))
            .await;
        self.main_frame_id = self.live_main_frame().await?;
        Ok(tab_id)
    }

    /// Makes `tab_id` the tab every other tool acts on.
    pub async fn switch_tab(&mut self, tab_id: &str) -> Result<(), String> {
        self.list_tabs().await?;
        let (target, session) = self
            .tabs
            .iter()
            .find(|t| t.tab_id == tab_id)
            .map(|t| (t.target_id.clone(), t.session_id.clone()))
            .ok_or_else(|| format!("no open tab `{tab_id}`; list the tabs to see their ids"))?;
        self.set_active(Some(session));
        // Shown on the desktop, the tab also comes to the front. Headless, this is a no-op.
        let _ = self
            .call("Target.activateTarget", json!({ "targetId": target }))
            .await;
        self.main_frame_id = self.live_main_frame().await?;
        Ok(())
    }

    /// Closes `tab_id`. The last tab cannot be closed. Closing the active tab makes the most
    /// recently opened remaining tab active.
    pub async fn close_tab(&mut self, tab_id: &str) -> Result<(), String> {
        self.list_tabs().await?;
        let index = self
            .tabs
            .iter()
            .position(|t| t.tab_id == tab_id)
            .ok_or_else(|| format!("no open tab `{tab_id}`; list the tabs to see their ids"))?;
        if self.tabs.len() == 1 {
            return Err("this is the only tab; open another before closing it".into());
        }
        let closing = self.tabs.remove(index);
        let was_active = self.shared.page_session().as_deref() == Some(closing.session_id.as_str());
        self.call(
            "Target.closeTarget",
            json!({ "targetId": closing.target_id }),
        )
        .await?;
        if was_active && let Some(last) = self.tabs.last().map(|t| t.tab_id.clone()) {
            self.switch_tab(&last).await?;
        }
        Ok(())
    }

    /// Sends one command and waits for its reply. Events are handled by the background reader
    /// as they arrive, whether or not a command is waiting (see [`read_loop`]).
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.shared.take_id();
        let mut request = json!({ "id": id, "method": method, "params": params });
        if !is_browser_command(method)
            && let Some(session) = self.shared.page_session()
        {
            request["sessionId"] = Value::String(session);
        }
        self.send_and_wait(id, method, &request.to_string()).await
    }

    /// Turns on what the tools need in the active page: events for loads, the DOM and the
    /// accessibility tree, console and network problems for `browser_logs`, and the fixed
    /// viewport every page is rendered at.
    async fn prepare_page(&mut self) -> Result<(), String> {
        for domain in [
            "Page.enable",
            "DOM.enable",
            "Accessibility.enable",
            // Console messages and uncaught exceptions, for `browser_logs`.
            "Runtime.enable",
        ] {
            self.call(domain, json!({})).await?;
        }
        // Request outcomes, for `browser_logs`. Bodies are never read, so the browser keeps
        // little of them, and post data never travels to this process at all.
        self.call(
            "Network.enable",
            json!({
                "maxTotalBufferSize": 1_000_000,
                "maxResourceBufferSize": 100_000,
                "maxPostDataSize": 0,
            }),
        )
        .await?;
        self.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": VIEWPORT_WIDTH,
                "height": VIEWPORT_HEIGHT,
                "deviceScaleFactor": 1,
                "mobile": false,
            }),
        )
        .await
        .map(|_| ())
    }

    /// Attaches to a page target with a flattened session and returns the session id.
    async fn attach(&mut self, target_id: &str) -> Result<String, String> {
        let attached = self
            .call(
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await?;
        attached
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "the browser gave no page session".to_string())
    }

    fn set_active(&mut self, session_id: Option<String>) {
        if let Ok(mut s) = self.shared.page_session.lock() {
            *s = session_id;
        }
    }

    /// Finds the browser's first page and attaches to it. Retries while the browser is still
    /// creating it.
    async fn attach_first_page(&mut self) -> Result<(), String> {
        loop {
            let targets = self.call("Target.getTargets", json!({})).await?;
            let page = targets
                .get("targetInfos")
                .and_then(Value::as_array)
                .and_then(|list| {
                    list.iter()
                        .find(|t| t.get("type").and_then(Value::as_str) == Some("page"))
                })
                .and_then(|t| t.get("targetId"))
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(target) = page {
                let session = self.attach(&target).await?;
                self.set_active(Some(session.clone()));
                self.tabs_opened = 1;
                self.tabs = vec![Tab {
                    tab_id: "tab-1".into(),
                    target_id: target,
                    session_id: session,
                }];
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn send_and_wait(&self, id: u64, method: &str, text: &str) -> Result<Value, String> {
        let closed = || format!("{method}: browser connection closed");
        let (tx, rx) = oneshot::channel();
        if let Ok(mut p) = self.shared.pending.lock() {
            p.insert(id, tx);
        }
        // The reader marks the connection closed before it drops waiting replies, so a command
        // registered after that sees the mark here instead of waiting for the timeout.
        if self.shared.closed.load(Ordering::SeqCst) {
            self.forget(id);
            return Err(closed());
        }
        if let Err(e) = self.sink.lock().await.send(text).await {
            self.forget(id);
            return Err(format!("{method}: {e}"));
        }
        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(reason))) => Err(format!("{method}: {reason}")),
            Ok(Err(_)) => Err(closed()),
            Err(_) => {
                self.forget(id);
                Err(format!("{method}: timed out"))
            }
        }
    }

    fn forget(&self, id: u64) {
        if let Ok(mut p) = self.shared.pending.lock() {
            p.remove(&id);
        }
    }

    /// Waits until the main frame fires a load event counted after `seen`.
    async fn wait_for_load(&self, seen: u64, limit: Duration) -> Result<(), String> {
        let mut rx = self.shared.loads.subscribe();
        let wait = async {
            loop {
                if *rx.borrow_and_update() > seen {
                    return Ok(());
                }
                tokio::select! {
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return Err("browser connection closed".to_string());
                        }
                    }
                    () = tokio::time::sleep(Duration::from_millis(250)) => {
                        if self.shared.closed.load(Ordering::SeqCst) {
                            return Err("browser connection closed".to_string());
                        }
                    }
                }
            }
        };
        match tokio::time::timeout(limit, wait).await {
            Ok(r) => r,
            // A page that never finishes loading (long-poll, streaming) is still usable.
            Err(_) => Ok(()),
        }
    }

    fn loads_seen(&self) -> u64 {
        *self.shared.loads.borrow()
    }

    /// Remembers a secret about to be typed, so the problem log scrubs any copy of it.
    pub fn remember_secret(&self, secret: &str) {
        if let Ok(mut logs) = self.shared.logs.lock() {
            logs.remember_secret(secret);
        }
    }

    /// Like [`Self::call`] for a payload that is a secret: the request text is built outside a
    /// JSON `Value` and zeroized once sent, so the secret is not left in our own buffers.
    async fn call_with_secret_text(
        &mut self,
        method: &str,
        secret_text: &str,
    ) -> Result<Value, String> {
        let id = self.shared.take_id();
        let encoded =
            Zeroizing::new(serde_json::to_string(secret_text).map_err(|e| e.to_string())?);
        let session = match self.shared.page_session() {
            Some(s) => format!(r#","sessionId":{}"#, Value::String(s)),
            None => String::new(),
        };
        let text = Zeroizing::new(format!(
            r#"{{"id":{id},"method":"{method}","params":{{"text":{}}}{session}}}"#,
            encoded.as_str()
        ));
        // Never put the text into an error: only the method name is reported.
        self.send_and_wait(id, method, text.as_str()).await
    }

    /// Navigates and waits for the load event. Only `http`/`https` are allowed: `file:`,
    /// `chrome:`, `view-source:` and `javascript:` would expose the guest rather than the web.
    pub async fn navigate(&mut self, url: &str) -> Result<PageInfo, String> {
        let lower = url.trim().to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err("only http and https URLs can be opened".into());
        }
        let seen = self.loads_seen();
        let result = self.call("Page.navigate", json!({ "url": url })).await?;
        if let Some(err) = result.get("errorText").and_then(Value::as_str) {
            return Err(format!("navigation failed: {err}"));
        }
        if let Some(frame) = result.get("frameId").and_then(Value::as_str) {
            self.main_frame_id = frame.to_string();
        }
        self.wait_for_load(seen, LOAD_TIMEOUT).await?;
        self.current_page().await
    }

    /// URL and title as recorded by the browser's own navigation history.
    pub async fn current_page(&mut self) -> Result<PageInfo, String> {
        let hist = self.call("Page.getNavigationHistory", json!({})).await?;
        let idx = hist
            .get("currentIndex")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let entry = hist
            .get("entries")
            .and_then(Value::as_array)
            .and_then(|e| e.get(idx))
            .ok_or("no navigation entry")?;
        Ok(PageInfo {
            url: entry
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            title: entry
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    /// The page's rendered text (what a person would read), via the page itself.
    pub async fn page_text(&mut self) -> Result<String, String> {
        let r = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": "document.body ? document.body.innerText : ''",
                    "returnByValue": true,
                }),
            )
            .await?;
        Ok(r.pointer("/result/value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    /// Goes back one history entry.
    pub async fn back(&mut self) -> Result<PageInfo, String> {
        let hist = self.call("Page.getNavigationHistory", json!({})).await?;
        let idx = hist
            .get("currentIndex")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        if idx == 0 {
            return Err("no previous page in browser history".into());
        }
        let id = hist
            .get("entries")
            .and_then(Value::as_array)
            .and_then(|e| e.get(idx - 1))
            .and_then(|e| e.get("id"))
            .cloned()
            .ok_or("no previous navigation entry")?;
        let seen = self.loads_seen();
        self.call("Page.navigateToHistoryEntry", json!({ "entryId": id }))
            .await?;
        let _ = self.wait_for_load(seen, Duration::from_secs(10)).await;
        self.current_page().await
    }

    /// The main frame id, so snapshots can be tied to the frame the host considers active.
    pub fn main_frame_id(&self) -> &str {
        &self.main_frame_id
    }

    /// The page's accessibility tree, reduced to what the host needs (see [`reduce_ax_nodes`]).
    pub async fn ax_tree_json(&mut self) -> Result<Vec<u8>, String> {
        let tree = self.call("Accessibility.getFullAXTree", json!({})).await?;
        let raw = tree
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or("no accessibility nodes")?;
        reduce_ax_nodes(raw, &self.main_frame_id)
    }

    /// A PNG of the current viewport.
    pub async fn screenshot_png(&mut self) -> Result<Vec<u8>, String> {
        let shot = self
            .call("Page.captureScreenshot", json!({ "format": "png" }))
            .await?;
        let data = shot
            .get("data")
            .and_then(Value::as_str)
            .ok_or("screenshot had no data")?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| format!("screenshot decode: {e}"))
    }

    async fn node_center(&mut self, backend_node_id: i64) -> Result<(f64, f64), String> {
        let _ = self
            .call(
                "DOM.scrollIntoViewIfNeeded",
                json!({ "backendNodeId": backend_node_id }),
            )
            .await;
        let boxed = self
            .call(
                "DOM.getBoxModel",
                json!({ "backendNodeId": backend_node_id }),
            )
            .await?;
        let quad = boxed
            .pointer("/model/content")
            .and_then(Value::as_array)
            .ok_or("element has no box (not visible)")?;
        let pts: Vec<f64> = quad.iter().filter_map(Value::as_f64).collect();
        if pts.len() < 8 {
            return Err("element has no box (not visible)".into());
        }
        let x = (pts[0] + pts[2] + pts[4] + pts[6]) / 4.0;
        let y = (pts[1] + pts[3] + pts[5] + pts[7]) / 4.0;
        Ok((x, y))
    }

    /// Clicks the centre of a DOM node.
    pub async fn click_node(&mut self, backend_node_id: i64) -> Result<(), String> {
        let (x, y) = self.node_center(backend_node_id).await?;
        self.click_at(x, y, 0).await
    }

    /// Focuses a DOM node.
    pub async fn focus_node(&mut self, backend_node_id: i64) -> Result<(), String> {
        self.call("DOM.focus", json!({ "backendNodeId": backend_node_id }))
            .await
            .map(|_| ())
    }

    /// Types into a DOM node: focus, then insert text (not logged).
    pub async fn type_into_node(&mut self, backend_node_id: i64, text: &str) -> Result<(), String> {
        self.focus_node(backend_node_id).await?;
        self.call_with_secret_text("Input.insertText", text)
            .await
            .map(|_| ())
    }

    /// A click at viewport coordinates. `button` follows the DOM numbering (0 left, 1 middle,
    /// 2 right), which is what the live-view client sends.
    pub async fn click_at(&mut self, x: f64, y: f64, button: u8) -> Result<(), String> {
        let name = match button {
            1 => "middle",
            2 => "right",
            _ => "left",
        };
        for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
            self.call(
                "Input.dispatchMouseEvent",
                json!({
                    "type": kind, "x": x, "y": y, "button": name,
                    "clickCount": 1, "buttons": i32::from(kind == "mousePressed"),
                }),
            )
            .await?;
        }
        Ok(())
    }

    /// A key event. A single printable character also carries its text so it is typed.
    /// The key itself is never logged (SC-005).
    pub async fn key(&mut self, key: &str, pressed: bool) -> Result<(), String> {
        let printable = key.chars().count() == 1;
        let mut params = json!({
            "type": if pressed { if printable { "keyDown" } else { "rawKeyDown" } } else { "keyUp" },
            "key": key,
        });
        if pressed && printable {
            params["text"] = json!(key);
        }
        self.call("Input.dispatchKeyEvent", params)
            .await
            .map(|_| ())
    }

    /// The main frame's id as the browser reports it now.
    async fn live_main_frame(&mut self) -> Result<String, String> {
        let tree = self.call("Page.getFrameTree", json!({})).await?;
        tree.pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "page has no main frame".to_string())
    }

    /// An isolated JavaScript world in the main frame: it shares the page's DOM but not its
    /// globals or prototypes, so page scripts cannot change what probes there report.
    async fn isolated_context(&mut self) -> Result<i64, String> {
        let frame = self.live_main_frame().await?;
        let r = self
            .call(
                "Page.createIsolatedWorld",
                json!({ "frameId": frame, "worldName": ISOLATED_WORLD, "grantUniveralAccess": false }),
            )
            .await?;
        r.get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| "no isolated world".to_string())
    }

    /// A handle to a node in the isolated world. `Ok(None)` when the node no longer exists.
    async fn resolve_isolated(
        &mut self,
        backend_node_id: i64,
        context: i64,
    ) -> Result<Option<String>, String> {
        match self
            .call(
                "DOM.resolveNode",
                json!({
                    "backendNodeId": backend_node_id,
                    "executionContextId": context,
                    "objectGroup": OBJECT_GROUP,
                }),
            )
            .await
        {
            Ok(r) => Ok(r
                .pointer("/object/objectId")
                .and_then(Value::as_str)
                .map(str::to_string)),
            Err(e) if e.contains("No node") || e.contains("not found") => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Whether what is typed into this node is hidden. A node that is gone is not.
    pub async fn is_password_field(&mut self, backend_node_id: i64) -> Result<bool, String> {
        let context = self.isolated_context().await?;
        let Some(node) = self.resolve_isolated(backend_node_id, context).await? else {
            return Ok(false);
        };
        let hidden = self
            .call_on(
                &node,
                "function(){return this instanceof HTMLInputElement && this.type === 'password';}",
                None,
            )
            .await?;
        Ok(hidden == Value::Bool(true))
    }

    async fn call_on(
        &mut self,
        object_id: &str,
        function: &str,
        argument: Option<&str>,
    ) -> Result<Value, String> {
        let mut params = json!({
            "objectId": object_id,
            "functionDeclaration": function,
            "returnByValue": true,
            "silent": true,
        });
        if let Some(arg) = argument {
            params["arguments"] = json!([{ "objectId": arg }]);
        }
        let r = self.call("Runtime.callFunctionOn", params).await?;
        if r.get("exceptionDetails").is_some() {
            return Err("could not inspect the element".into());
        }
        Ok(r.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }

    async fn probe_once(
        &mut self,
        backend_node_id: i64,
        context: i64,
        check: ActionCheck,
        previous: Option<[f64; 4]>,
        require_stable: bool,
    ) -> Result<Probe, String> {
        if check != ActionCheck::Focus {
            // Hidden or detached elements refuse this; the state below says why.
            let _ = self
                .call(
                    "DOM.scrollIntoViewIfNeeded",
                    json!({ "backendNodeId": backend_node_id }),
                )
                .await;
        }
        let Some(target) = self.resolve_isolated(backend_node_id, context).await? else {
            return Ok(Probe::NotReady(NotReady::Detached, None));
        };
        let raw = self.call_on(&target, ELEMENT_STATE_JS, None).await?;
        let rect = raw.get("rect").and_then(Value::as_array).and_then(|a| {
            let v: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
            (v.len() == 4).then(|| [v[0], v[1], v[2], v[3]])
        });
        let flag = |k: &str| raw.get(k).and_then(Value::as_bool).unwrap_or(false);
        let state = ElementState {
            connected: flag("connected"),
            visible: flag("visible"),
            enabled: flag("enabled"),
            editable: flag("editable"),
            rect,
        };
        if let Err(reason) = actionability::state_verdict(check, &state, previous, require_stable) {
            return Ok(Probe::NotReady(reason, rect));
        }
        if !check.hit_tests() {
            return Ok(Probe::Ready(None));
        }
        // The point the click will land on, and what the browser would hit there.
        let quads = self
            .call(
                "DOM.getContentQuads",
                json!({ "backendNodeId": backend_node_id }),
            )
            .await
            .ok()
            .and_then(|q| q.get("quads").cloned())
            .and_then(|q| serde_json::from_value::<Vec<Vec<f64>>>(q).ok())
            .unwrap_or_default();
        let Some(point) = actionability::click_point(&quads) else {
            return Ok(Probe::NotReady(NotReady::Hidden, rect));
        };
        if !actionability::in_viewport(point, VIEWPORT_WIDTH, VIEWPORT_HEIGHT) {
            return Ok(Probe::NotReady(NotReady::OffScreen, rect));
        }
        let hit = self
            .call(
                "DOM.getNodeForLocation",
                json!({
                    "x": point.0.floor() as i64,
                    "y": point.1.floor() as i64,
                    "includeUserAgentShadowDOM": false,
                    "ignorePointerEventsNone": false,
                }),
            )
            .await?;
        let Some(hit_id) = hit.get("backendNodeId").and_then(Value::as_i64) else {
            return Ok(Probe::NotReady(NotReady::OffScreen, rect));
        };
        if hit_id == backend_node_id {
            return Ok(Probe::Ready(Some(point)));
        }
        let Some(hit_obj) = self.resolve_isolated(hit_id, context).await? else {
            return Ok(Probe::NotReady(NotReady::Moving, rect));
        };
        let inside = self.call_on(&hit_obj, HIT_INSIDE_JS, Some(&target)).await?;
        if inside.get("inside").and_then(Value::as_bool) == Some(true) {
            return Ok(Probe::Ready(Some(point)));
        }
        let text = |k: &str| inside.get(k).and_then(Value::as_str).unwrap_or("");
        Ok(Probe::NotReady(
            NotReady::Covered(actionability::describe_element(
                text("tag"),
                text("id"),
                text("cls"),
                text("role"),
            )),
            rect,
        ))
    }

    /// Waits until the element is ready for `check`, probing with a backoff for up to
    /// `wait_ms`. Returns the click point for a click. On timeout the error says why the
    /// element never became ready (see [`actionability::timeout_message`]).
    pub async fn wait_actionable(
        &mut self,
        backend_node_id: i64,
        check: ActionCheck,
        wait_ms: u64,
        role: &str,
        name: &str,
    ) -> Result<Option<(f64, f64)>, String> {
        let started = Instant::now();
        let limit = Duration::from_millis(wait_ms);
        let mut context = self.isolated_context().await?;
        let mut previous = None;
        let mut attempt = 0usize;
        let mut last: NotReady;
        let outcome = loop {
            let pause = actionability::backoff(attempt);
            attempt += 1;
            if !pause.is_zero() {
                tokio::time::sleep(pause).await;
            }
            let probe = match self
                .probe_once(backend_node_id, context, check, previous, wait_ms > 0)
                .await
            {
                // A navigation destroys the isolated world. Make a new one and probe again.
                Err(e) if e.contains("context") => {
                    context = self.isolated_context().await?;
                    self.probe_once(backend_node_id, context, check, previous, wait_ms > 0)
                        .await
                }
                other => other,
            };
            match probe {
                Ok(Probe::Ready(point)) => break Ok(point),
                Ok(Probe::NotReady(reason, rect)) => {
                    last = reason;
                    previous = rect;
                }
                Err(e) => break Err(e),
            }
            if started.elapsed() >= limit {
                break Err(actionability::timeout_message(
                    check, role, name, wait_ms, &last,
                ));
            }
        };
        let _ = self
            .call(
                "Runtime.releaseObjectGroup",
                json!({ "objectGroup": OBJECT_GROUP }),
            )
            .await;
        outcome
    }

    /// Waits for the element to be clickable, then clicks where it was hit-tested.
    pub async fn click_node_when_ready(
        &mut self,
        backend_node_id: i64,
        wait_ms: u64,
        role: &str,
        name: &str,
    ) -> Result<(), String> {
        let point = self
            .wait_actionable(backend_node_id, ActionCheck::Click, wait_ms, role, name)
            .await?;
        let (x, y) = match point {
            Some(p) => p,
            None => self.node_center(backend_node_id).await?,
        };
        let guard = self.arm_press_guard(backend_node_id).await?;
        let clicked = self.click_at(x, y, 0).await;
        let blocked = self.disarm_press_guard(guard).await;
        clicked?;
        match blocked {
            Some(by) => Err(actionability::timeout_message(
                ActionCheck::Click,
                role,
                name,
                wait_ms,
                &NotReady::Covered(by),
            )),
            None => Ok(()),
        }
    }

    /// Puts [`PRESS_GUARD_JS`] on the page. Returns the world it lives in. A page that cannot
    /// be guarded is not clicked, except that a target gone meanwhile says so.
    async fn arm_press_guard(&mut self, backend_node_id: i64) -> Result<i64, String> {
        let context = self.isolated_context().await?;
        let target = self
            .resolve_isolated(backend_node_id, context)
            .await?
            .ok_or_else(|| NotReady::Detached.explain())?;
        self.call_on(&target, PRESS_GUARD_JS, None).await?;
        Ok(context)
    }

    /// Takes the guard away. `Some` names what the press would have landed on. The click may
    /// have navigated, which takes the guard's world with it: then the press went through.
    async fn disarm_press_guard(&mut self, context: i64) -> Option<String> {
        let reply = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": PRESS_GUARD_END_JS,
                    "contextId": context,
                    "returnByValue": true,
                    "silent": true,
                }),
            )
            .await;
        let _ = self
            .call(
                "Runtime.releaseObjectGroup",
                json!({ "objectGroup": OBJECT_GROUP }),
            )
            .await;
        let blocked = reply.ok()?.pointer("/result/value").cloned()?;
        if blocked.is_null() {
            return None;
        }
        let text = |k: &str| blocked.get(k).and_then(Value::as_str).unwrap_or("");
        Some(actionability::describe_element(
            text("tag"),
            text("id"),
            text("cls"),
            text("role"),
        ))
    }

    /// Waits for the field to accept text, then types into it (the text is never logged).
    pub async fn type_into_node_when_ready(
        &mut self,
        backend_node_id: i64,
        text: &str,
        wait_ms: u64,
        role: &str,
        name: &str,
    ) -> Result<(), String> {
        self.wait_actionable(backend_node_id, ActionCheck::Type, wait_ms, role, name)
            .await?;
        self.type_into_node(backend_node_id, text).await
    }

    /// Waits for the element to be on the page, then focuses it.
    pub async fn focus_node_when_ready(
        &mut self,
        backend_node_id: i64,
        wait_ms: u64,
        role: &str,
        name: &str,
    ) -> Result<(), String> {
        self.wait_actionable(backend_node_id, ActionCheck::Focus, wait_ms, role, name)
            .await?;
        self.focus_node(backend_node_id).await
    }

    /// Waits for the element to be shown, still and not covered, then rests the pointer on it.
    pub async fn hover_node_when_ready(
        &mut self,
        backend_node_id: i64,
        wait_ms: u64,
        role: &str,
        name: &str,
    ) -> Result<(), String> {
        let point = self
            .wait_actionable(backend_node_id, ActionCheck::Hover, wait_ms, role, name)
            .await?;
        let (x, y) = match point {
            Some(p) => p,
            None => self.node_center(backend_node_id).await?,
        };
        self.call(
            "Input.dispatchMouseEvent",
            json!({ "type": "mouseMoved", "x": x, "y": y, "button": "none", "buttons": 0 }),
        )
        .await
        .map(|_| ())
    }

    /// Waits for the element to be shown and still, scrolling it into view.
    pub async fn show_node_when_ready(
        &mut self,
        backend_node_id: i64,
        wait_ms: u64,
        role: &str,
        name: &str,
    ) -> Result<(), String> {
        self.wait_actionable(backend_node_id, ActionCheck::Visible, wait_ms, role, name)
            .await
            .map(|_| ())
    }

    /// Presses and releases one key with modifiers held, as a keyboard would: each modifier
    /// goes down first and up last, and the key carries its code and virtual key so the page
    /// sees the same events as from a person.
    pub async fn press_key(
        &mut self,
        def: &super::keys::KeyDef,
        modifiers: &[uggla_sandbox::browser_qa::KeyModifier],
    ) -> Result<(), String> {
        let mut held = Vec::new();
        for m in modifiers {
            if held.contains(m) {
                continue;
            }
            held.push(*m);
            let k = super::keys::modifier_key(*m);
            self.key_event("rawKeyDown", &k, super::keys::modifier_bits(&held))
                .await?;
        }
        let bits = super::keys::modifier_bits(&held);
        let down = if def.text.is_some() {
            "keyDown"
        } else {
            "rawKeyDown"
        };
        let pressed = self.key_event(down, def, bits).await;
        // Release everything even if the press failed, so no modifier stays stuck down.
        let released = self.key_event("keyUp", def, bits).await;
        while let Some(m) = held.pop() {
            let k = super::keys::modifier_key(m);
            let _ = self
                .key_event("keyUp", &k, super::keys::modifier_bits(&held))
                .await;
        }
        pressed.and(released)
    }

    async fn key_event(
        &mut self,
        kind: &str,
        def: &super::keys::KeyDef,
        modifiers: u8,
    ) -> Result<(), String> {
        let mut params = json!({
            "type": kind,
            "key": def.key,
            "code": def.code,
            "windowsVirtualKeyCode": def.virtual_key,
            "nativeVirtualKeyCode": def.virtual_key,
            "modifiers": modifiers,
        });
        if kind == "keyDown"
            && let Some(text) = &def.text
        {
            params["text"] = json!(text);
            params["unmodifiedText"] = json!(text);
        }
        // The key is never put into an error: it may be part of something private.
        self.call("Input.dispatchKeyEvent", params)
            .await
            .map(|_| ())
            .map_err(|_| "the browser did not take the key press".to_string())
    }

    /// Whether the page's shown text contains `needle`. Runs in the isolated world, with the
    /// text passed as an argument, so neither page scripts nor the text can change the check.
    pub async fn page_shows_text(&mut self, needle: &str) -> Result<bool, String> {
        let context = self.isolated_context().await?;
        let r = self
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "functionDeclaration":
                        "function(t){return !!document.body && document.body.innerText.includes(t);}",
                    "executionContextId": context,
                    "arguments": [{ "value": needle }],
                    "returnByValue": true,
                }),
            )
            .await?;
        Ok(r.pointer("/result/value").and_then(Value::as_bool) == Some(true))
    }

    /// `document.readyState` of the active page, read from the isolated world.
    pub async fn ready_state(&mut self) -> Result<String, String> {
        let context = self.isolated_context().await?;
        let r = self
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "functionDeclaration": "function(){return document.readyState;}",
                    "executionContextId": context,
                    "returnByValue": true,
                }),
            )
            .await?;
        Ok(r.pointer("/result/value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    /// Whether an element with this accessibility role and name is rendered. An empty name
    /// matches any; otherwise the name must contain it, ignoring case.
    pub async fn shows_element(&mut self, role: &str, name: &str) -> Result<bool, String> {
        let tree = self.call("Accessibility.getFullAXTree", json!({})).await?;
        let wanted = name.to_lowercase();
        let candidates: Vec<i64> = tree
            .get("nodes")
            .and_then(Value::as_array)
            .map(|nodes| {
                nodes
                    .iter()
                    .filter(|n| n.get("ignored").and_then(Value::as_bool) != Some(true))
                    .filter(|n| {
                        n.pointer("/role/value")
                            .and_then(Value::as_str)
                            .is_some_and(|r| r.eq_ignore_ascii_case(role))
                    })
                    .filter(|n| {
                        wanted.is_empty()
                            || n.pointer("/name/value")
                                .and_then(Value::as_str)
                                .is_some_and(|v| v.to_lowercase().contains(&wanted))
                    })
                    .filter_map(|n| n.get("backendDOMNodeId").and_then(Value::as_i64))
                    .take(20)
                    .collect()
            })
            .unwrap_or_default();
        for node in candidates {
            // Rendered with a box: not display:none and not detached.
            if let Ok(b) = self
                .call("DOM.getBoxModel", json!({ "backendNodeId": node }))
                .await
                && b.pointer("/model/width")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    > 0.0
                && b.pointer("/model/height")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    > 0.0
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Loads finished in the active tab so far, to wait for the next one.
    #[must_use]
    pub fn load_count(&self) -> u64 {
        self.loads_seen()
    }

    /// Waits up to `limit` for a load counted after `seen`.
    pub async fn wait_for_next_load(&self, seen: u64, limit: Duration) -> Result<(), String> {
        self.wait_for_load(seen, limit).await
    }

    /// A PNG of the whole page, cut at `max_height` CSS pixels.
    pub async fn full_page_png(&mut self, max_height: u32) -> Result<Vec<u8>, String> {
        let metrics = self.call("Page.getLayoutMetrics", json!({})).await?;
        let size = metrics
            .get("cssContentSize")
            .or_else(|| metrics.get("contentSize"))
            .ok_or("the page reported no size")?;
        let dim = |k: &str| size.get(k).and_then(Value::as_f64).unwrap_or(0.0).ceil();
        let width = dim("width").clamp(1.0, f64::from(VIEWPORT_WIDTH));
        let height = dim("height").clamp(1.0, f64::from(max_height));
        self.capture(json!({ "x": 0, "y": 0, "width": width, "height": height, "scale": 1 }))
            .await
    }

    /// A PNG of one element, after scrolling it into view. Its box is clipped to the page.
    pub async fn element_png(
        &mut self,
        backend_node_id: i64,
        wait_ms: u64,
        role: &str,
        name: &str,
    ) -> Result<Vec<u8>, String> {
        self.show_node_when_ready(backend_node_id, wait_ms, role, name)
            .await?;
        let boxed = self
            .call(
                "DOM.getBoxModel",
                json!({ "backendNodeId": backend_node_id }),
            )
            .await?;
        let quad: Vec<f64> = boxed
            .pointer("/model/border")
            .and_then(Value::as_array)
            .map(|q| q.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        if quad.len() < 8 {
            return Err("the element has no box to photograph".into());
        }
        let xs = [quad[0], quad[2], quad[4], quad[6]];
        let ys = [quad[1], quad[3], quad[5], quad[7]];
        let min = |v: [f64; 4]| v.iter().copied().fold(f64::INFINITY, f64::min);
        let max = |v: [f64; 4]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        // Box coordinates are relative to the viewport; the clip is relative to the page.
        let metrics = self.call("Page.getLayoutMetrics", json!({})).await?;
        let scroll = |k: &str| {
            metrics
                .pointer(&format!("/cssLayoutViewport/{k}"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        };
        let width = (max(xs) - min(xs)).max(1.0);
        let height = (max(ys) - min(ys)).clamp(
            1.0,
            f64::from(uggla_sandbox::browser_qa::MAX_FULL_PAGE_HEIGHT),
        );
        self.capture(json!({
            "x": (min(xs) + scroll("pageX")).max(0.0),
            "y": (min(ys) + scroll("pageY")).max(0.0),
            "width": width,
            "height": height,
            "scale": 1,
        }))
        .await
    }

    async fn capture(&mut self, clip: Value) -> Result<Vec<u8>, String> {
        let shot = self
            .call(
                "Page.captureScreenshot",
                json!({ "format": "png", "clip": clip, "captureBeyondViewport": true }),
            )
            .await?;
        let data = shot
            .get("data")
            .and_then(Value::as_str)
            .ok_or("screenshot had no data")?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| format!("screenshot decode: {e}"))
    }

    /// Whether the node is an `<input type="file">`, and whether it takes several files.
    pub async fn file_input(&mut self, backend_node_id: i64) -> Result<Option<bool>, String> {
        let d = self
            .call(
                "DOM.describeNode",
                json!({ "backendNodeId": backend_node_id }),
            )
            .await?;
        let node = d.get("node").ok_or("the element could not be read")?;
        if !node
            .get("nodeName")
            .and_then(Value::as_str)
            .is_some_and(|n| n.eq_ignore_ascii_case("input"))
        {
            return Ok(None);
        }
        let attrs: Vec<&str> = node
            .get("attributes")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let attr = |name: &str| {
            attrs
                .chunks(2)
                .find(|kv| kv[0].eq_ignore_ascii_case(name))
                .map(|kv| kv.get(1).copied().unwrap_or(""))
        };
        if !attr("type").is_some_and(|t| t.eq_ignore_ascii_case("file")) {
            return Ok(None);
        }
        Ok(Some(attr("multiple").is_some()))
    }

    /// Puts files into a file input. The page sees a person's file choice; nothing is sent.
    pub async fn set_input_files(
        &mut self,
        backend_node_id: i64,
        files: &[String],
    ) -> Result<(), String> {
        self.call(
            "DOM.setFileInputFiles",
            json!({ "files": files, "backendNodeId": backend_node_id }),
        )
        .await
        .map(|_| ())
    }

    /// A wheel scroll at the viewport centre.
    pub async fn scroll(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        self.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseWheel",
                "x": VIEWPORT_WIDTH / 2, "y": VIEWPORT_HEIGHT / 2,
                "deltaX": dx, "deltaY": dy,
            }),
        )
        .await
        .map(|_| ())
    }
}

/// Reads the DevTools connection for as long as it is open: replies go to the command waiting
/// for them, events are handled at once. JavaScript dialogs are dismissed so a page cannot
/// wedge the browser; console, exception and network events go to the problem log. Nothing
/// read here is logged.
async fn read_loop(
    mut inbound: Inbound,
    sink: Arc<tokio::sync::Mutex<Outbound>>,
    shared: Arc<Shared>,
) {
    while let Some(text) = inbound.next().await {
        let Ok(msg) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if let Some(id) = msg.get("id").and_then(Value::as_u64) {
            let waiting = shared.pending.lock().ok().and_then(|mut p| p.remove(&id));
            if let Some(tx) = waiting {
                let reply = match msg.get("error") {
                    Some(err) => Err(err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("error")
                        .to_string()),
                    None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = tx.send(reply);
            }
            continue;
        }
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            continue;
        };
        let session = msg.get("sessionId").and_then(Value::as_str);
        let params = msg.get("params").unwrap_or(&Value::Null);
        match method {
            "Page.loadEventFired" => {
                if shared.is_page_event(session) {
                    shared.loads.send_modify(|n| *n += 1);
                }
            }
            "Page.javascriptDialogOpening" => {
                // Dialogs block the page until answered; refuse them (the reply is ignored).
                let mut dismiss = json!({
                    "id": shared.take_id(),
                    "method": "Page.handleJavaScriptDialog",
                    "params": { "accept": false },
                });
                if let Some(s) = session {
                    dismiss["sessionId"] = Value::String(s.to_string());
                }
                let _ = sink.lock().await.send(&dismiss.to_string()).await;
            }
            _ => {
                if let Ok(mut logs) = shared.logs.lock() {
                    logs.on_cdp_event(method, params);
                }
            }
        }
    }
    shared.closed.store(true, Ordering::SeqCst);
    // Dropping the senders fails every command still waiting, at once.
    if let Ok(mut p) = shared.pending.lock() {
        p.clear();
    }
}

/// Reduces the browser's accessibility nodes to what the host needs: nodes that have a DOM
/// handle and are not ignored, with bounded names, capped in number. The page controls these
/// strings, so nothing here trusts their size. The host parses and re-validates the result.
///
/// Everything beneath an input control is dropped. Chromium exposes a field's *current value*
/// as `StaticText` children of the control, so keeping them would hand the model whatever was
/// typed: a secret the bot filled, or what a person typed while they held control (SC-005).
pub fn reduce_ax_nodes(raw: &[Value], main_frame_id: &str) -> Result<Vec<u8>, String> {
    let hidden = descendants_of_roles(raw, VALUE_BEARING_ROLES);
    let chrome = chrome_nodes(raw);
    // Page content goes first and site chrome (header, navigation, footer) last, so a bounded
    // view of a long page shows what the page says before its menus.
    let mut nodes = Vec::new();
    let mut chrome_nodes_out = Vec::new();
    for n in raw {
        if nodes.len() + chrome_nodes_out.len() >= MAX_AX_NODES {
            break;
        }
        if n.get("ignored").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        if n.get("nodeId")
            .and_then(Value::as_str)
            .is_some_and(|id| hidden.contains(id))
        {
            continue;
        }
        let Some(backend) = n.get("backendDOMNodeId").and_then(Value::as_i64) else {
            continue;
        };
        let role = n
            .pointer("/role/value")
            .and_then(Value::as_str)
            .unwrap_or("generic");
        let name: String = n
            .pointer("/name/value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .chars()
            .take(MAX_AX_NAME_CHARS)
            .collect();
        let frame = n
            .get("frameId")
            .and_then(Value::as_str)
            .unwrap_or(main_frame_id);
        let node = json!({
            "backendDOMNodeId": backend,
            "frameId": frame,
            "role": { "value": role },
            "name": { "value": name },
        });
        let is_chrome = n
            .get("nodeId")
            .and_then(Value::as_str)
            .is_some_and(|id| chrome.contains(id));
        if is_chrome {
            chrome_nodes_out.push(node);
        } else {
            nodes.push(node);
        }
    }
    nodes.extend(chrome_nodes_out);
    serde_json::to_vec(&json!({ "nodes": nodes })).map_err(|e| e.to_string())
}

/// Roles whose accessible subtree can contain the control's current value.
const VALUE_BEARING_ROLES: &[&str] = &["textbox", "searchbox", "combobox", "spinbutton", "slider"];

/// Visit budget for the walk below, so a hostile page cannot make the reduction expensive.
const MAX_AX_WALK: usize = 20_000;

/// Landmarks that hold site chrome rather than the page's own content.
const CHROME_ROLES: &[&str] = &["banner", "navigation", "contentinfo"];

/// The ids of the chrome landmarks and everything beneath them.
fn chrome_nodes(raw: &[Value]) -> std::collections::HashSet<String> {
    let mut ids = descendants_of_roles(raw, CHROME_ROLES);
    for n in raw {
        let role = n
            .pointer("/role/value")
            .and_then(Value::as_str)
            .unwrap_or("");
        if CHROME_ROLES.contains(&role)
            && let Some(id) = n.get("nodeId").and_then(Value::as_str)
        {
            ids.insert(id.to_owned());
        }
    }
    ids
}

/// The ids of every node beneath a node whose role is in `roles`.
fn descendants_of_roles(raw: &[Value], roles: &[&str]) -> std::collections::HashSet<String> {
    let by_id: std::collections::HashMap<&str, &Value> = raw
        .iter()
        .filter_map(|n| Some((n.get("nodeId")?.as_str()?, n)))
        .collect();
    let children_of = |n: &Value| -> Vec<String> {
        n.get("childIds")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(|i| i.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut hidden = std::collections::HashSet::new();
    let mut visited = 0usize;
    for n in raw {
        let role = n
            .pointer("/role/value")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !roles.contains(&role) {
            continue;
        }
        let mut stack = children_of(n);
        while let Some(id) = stack.pop() {
            visited += 1;
            if visited > MAX_AX_WALK {
                return hidden;
            }
            if hidden.insert(id.clone())
                && let Some(child) = by_id.get(id.as_str())
            {
                stack.extend(children_of(child));
            }
        }
    }
    hidden
}

/// Polls the DevTools HTTP endpoint (loopback only) until it names the browser's own
/// websocket. The connection is to the browser, as over a pipe, so both links reach pages the
/// same way: through flattened page sessions.
async fn wait_for_browser_target(port: u16) -> Result<String, String> {
    loop {
        if let Ok(body) = http_get_local(port, "/json/version").await
            && let Ok(info) = serde_json::from_str::<Value>(&body)
            && let Some(url) = info.get("webSocketDebuggerUrl").and_then(Value::as_str)
        {
            return Ok(url.to_string());
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn http_get_local(port: u16, path: &str) -> Result<String, String> {
    // The DevTools server keeps the connection open after replying, so the body is read by its
    // declared length rather than to end-of-stream. Each attempt is bounded.
    let attempt = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|e| e.to_string())?;
        let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| e.to_string())?;

        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let header_end = loop {
            if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            if raw.len() > 64 * 1024 {
                return Err("devtools reply headers too large".to_string());
            }
            let n = stream.read(&mut buf).await.map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("devtools closed before replying".to_string());
            }
            raw.extend_from_slice(&buf[..n]);
        };
        let head = String::from_utf8_lossy(&raw[..header_end]).to_ascii_lowercase();
        let want = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .ok_or("devtools reply had no content-length")?;
        if want > 1024 * 1024 {
            return Err("devtools reply too large".to_string());
        }
        while raw.len() < header_end + want {
            let n = stream.read(&mut buf).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
        }
        let end = (header_end + want).min(raw.len());
        Ok(String::from_utf8_lossy(&raw[header_end..end]).into_owned())
    };
    tokio::time::timeout(Duration::from_secs(3), attempt)
        .await
        .map_err(|_| "devtools request timed out".to_string())?
}

/// The path of the downloads directory inside a workspace.
#[must_use]
pub fn downloads_dir(workspace_root: &Path) -> PathBuf {
    workspace_root.join("downloads")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes_of(bytes: &[u8]) -> Vec<Value> {
        serde_json::from_slice::<Value>(bytes).unwrap()["nodes"]
            .as_array()
            .unwrap()
            .clone()
    }

    #[test]
    fn ax_reduction_puts_page_content_before_navigation_chrome() {
        let raw = vec![
            json!({"nodeId": "1", "backendDOMNodeId": 1, "role": {"value": "banner"},
                   "name": {"value": ""}, "childIds": ["2"]}),
            json!({"nodeId": "2", "backendDOMNodeId": 2, "role": {"value": "link"},
                   "name": {"value": "Pricing"}}),
            json!({"nodeId": "3", "backendDOMNodeId": 3, "role": {"value": "navigation"},
                   "name": {"value": ""}, "childIds": ["4"]}),
            json!({"nodeId": "4", "backendDOMNodeId": 4, "role": {"value": "link"},
                   "name": {"value": "Docs"}}),
            json!({"nodeId": "5", "backendDOMNodeId": 5, "role": {"value": "main"},
                   "name": {"value": ""}, "childIds": ["6"]}),
            json!({"nodeId": "6", "backendDOMNodeId": 6, "role": {"value": "paragraph"},
                   "name": {"value": "The README text"}}),
        ];
        let out = nodes_of(&reduce_ax_nodes(&raw, "main").unwrap());
        let names: Vec<&str> = out
            .iter()
            .map(|n| n["name"]["value"].as_str().unwrap())
            .collect();
        let readme = names.iter().position(|n| *n == "The README text").unwrap();
        let pricing = names.iter().position(|n| *n == "Pricing").unwrap();
        let docs = names.iter().position(|n| *n == "Docs").unwrap();
        assert!(
            readme < pricing && readme < docs,
            "content first: {names:?}"
        );
        assert_eq!(out.len(), 6, "chrome is moved last, never dropped");
    }

    #[test]
    fn ax_reduction_drops_ignored_and_handleless_nodes_and_defaults_the_frame() {
        let raw = vec![
            json!({"backendDOMNodeId": 1, "role": {"value": "button"}, "name": {"value": "Go"}}),
            json!({"backendDOMNodeId": 2, "ignored": true, "role": {"value": "button"}}),
            json!({"role": {"value": "button"}, "name": {"value": "no handle"}}),
            json!({"backendDOMNodeId": 4, "frameId": "child", "role": {"value": "link"}}),
        ];
        let out = nodes_of(&reduce_ax_nodes(&raw, "main").unwrap());
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["frameId"], "main");
        assert_eq!(out[1]["frameId"], "child");
        assert_eq!(out[1]["role"]["value"], "link");
    }

    #[test]
    fn typed_values_beneath_input_controls_never_reach_the_snapshot() {
        // Chromium exposes a text field's current value as StaticText/InlineTextBox children.
        // Whatever was typed (a filled secret, or a person's input while they hold control)
        // must not come back to the model in the next snapshot (SC-005).
        let raw = vec![
            json!({"nodeId":"1","backendDOMNodeId":1,"role":{"value":"RootWebArea"},"name":{"value":"Login"},"childIds":["2","5","7"]}),
            json!({"nodeId":"2","backendDOMNodeId":2,"role":{"value":"textbox"},"name":{"value":"Password"},"childIds":["3"]}),
            json!({"nodeId":"3","backendDOMNodeId":3,"role":{"value":"StaticText"},"name":{"value":"hunter2"},"childIds":["4"]}),
            json!({"nodeId":"4","backendDOMNodeId":4,"role":{"value":"InlineTextBox"},"name":{"value":"hunter2"}}),
            json!({"nodeId":"5","backendDOMNodeId":5,"role":{"value":"paragraph"},"name":{"value":""},"childIds":["6"]}),
            json!({"nodeId":"6","backendDOMNodeId":6,"role":{"value":"StaticText"},"name":{"value":"Welcome back"}}),
            json!({"nodeId":"7","backendDOMNodeId":7,"role":{"value":"searchbox"},"name":{"value":"Search"},"childIds":["8"]}),
            json!({"nodeId":"8","backendDOMNodeId":8,"role":{"value":"StaticText"},"name":{"value":"private query"}}),
        ];
        let bytes = reduce_ax_nodes(&raw, "main").unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(!text.contains("hunter2"), "typed value leaked: {text}");
        assert!(
            !text.contains("private query"),
            "typed value leaked: {text}"
        );
        // The controls themselves, their labels, and ordinary page text remain.
        assert!(
            text.contains("Password") && text.contains("Search") && text.contains("Welcome back")
        );
        let kept: Vec<i64> = nodes_of(&bytes)
            .iter()
            .map(|n| n["backendDOMNodeId"].as_i64().unwrap())
            .collect();
        assert_eq!(kept, [1, 2, 5, 6, 7]);
    }

    #[test]
    fn ax_reduction_bounds_hostile_names_and_node_counts() {
        let long = "x".repeat(MAX_AX_NAME_CHARS * 50);
        let raw: Vec<Value> = (0..(MAX_AX_NODES as i64 + 500))
            .map(|i| json!({"backendDOMNodeId": i, "role": {"value": "button"}, "name": {"value": long}}))
            .collect();
        let bytes = reduce_ax_nodes(&raw, "main").unwrap();
        let out = nodes_of(&bytes);
        assert_eq!(out.len(), MAX_AX_NODES);
        assert!(
            out.iter()
                .all(|n| n["name"]["value"].as_str().unwrap().chars().count() == MAX_AX_NAME_CHARS)
        );
        // The reduced tree must always fit the host's payload limit, however hostile the page.
        assert!(bytes.len() < uggla_sandbox::cdp::MAX_CDP_PAYLOAD_BYTES);
    }

    #[test]
    fn ax_reduction_counts_characters_not_bytes() {
        let name = "é".repeat(MAX_AX_NAME_CHARS + 10);
        let raw = vec![json!({"backendDOMNodeId": 1, "name": {"value": name}})];
        let out = nodes_of(&reduce_ax_nodes(&raw, "m").unwrap());
        assert_eq!(
            out[0]["name"]["value"].as_str().unwrap().chars().count(),
            MAX_AX_NAME_CHARS
        );
    }

    #[tokio::test]
    async fn devtools_reply_is_read_by_length_from_a_connection_that_stays_open() {
        // Chromium's DevTools server does not close after replying. Reading to end-of-stream
        // would hang until the timeout and the browser would "never start".
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = r#"[{"type":"page","webSocketDebuggerUrl":"ws://127.0.0.1:1/x"}]"#;
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf).await;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\r\n{body}",
                body.len()
            );
            s.write_all(reply.as_bytes()).await.unwrap();
            // Hold the connection open, as the real server does.
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        let got = tokio::time::timeout(Duration::from_secs(2), http_get_local(port, "/json/list"))
            .await
            .expect("must not wait for the connection to close")
            .unwrap();
        assert_eq!(got, body);
    }

    #[tokio::test]
    async fn oversized_or_headerless_devtools_replies_are_refused() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf).await;
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\n\r\n")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let err = http_get_local(port, "/json/list").await.unwrap_err();
        assert!(err.contains("too large"), "{err}");
    }

    #[tokio::test]
    async fn pipe_messages_are_split_on_nul_even_across_reads() {
        let data: &[u8] = b"{\"id\":1}\0{\"method\":\"Page.loadEventFired\"}\0tail";
        // A tiny buffer makes every message span several reads.
        let mut pipe = BufReader::with_capacity(3, data);
        assert_eq!(
            read_pipe_message(&mut pipe, 1024).await.as_deref(),
            Some("{\"id\":1}")
        );
        assert_eq!(
            read_pipe_message(&mut pipe, 1024).await.as_deref(),
            Some("{\"method\":\"Page.loadEventFired\"}")
        );
        // An unterminated message at the end of the stream is not a message.
        assert_eq!(read_pipe_message(&mut pipe, 1024).await, None);
    }

    #[tokio::test]
    async fn an_oversized_pipe_message_closes_the_connection() {
        let mut data = vec![b'a'; 64];
        data.push(0);
        let mut pipe = BufReader::with_capacity(8, data.as_slice());
        assert_eq!(read_pipe_message(&mut pipe, 32).await, None);
        let mut pipe = BufReader::with_capacity(8, data.as_slice());
        assert_eq!(
            read_pipe_message(&mut pipe, 64).await.map(|m| m.len()),
            Some(64)
        );
    }

    #[test]
    fn only_browser_and_target_commands_skip_the_page_session() {
        for m in [
            "Browser.getVersion",
            "Target.getTargets",
            "Target.attachToTarget",
        ] {
            assert!(is_browser_command(m), "{m}");
        }
        for m in [
            "Page.navigate",
            "DOM.getDocument",
            "Runtime.evaluate",
            "Input.insertText",
        ] {
            assert!(!is_browser_command(m), "{m}");
        }
    }

    #[test]
    fn page_events_are_matched_by_session() {
        let shared = Shared {
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            loads: watch::channel(0).0,
            logs: Arc::new(Mutex::new(crate::browser::logs::LogBuffer::default())),
            page_session: Mutex::new(None),
        };
        // Over a page websocket there are no sessions: every event is the page's.
        assert!(shared.is_page_event(None));
        *shared.page_session.lock().unwrap() = Some("S1".into());
        assert!(shared.is_page_event(Some("S1")));
        assert!(!shared.is_page_event(Some("S2")));
        assert!(!shared.is_page_event(None));
    }

    #[test]
    fn launch_flags_must_match_the_devtools_link() {
        let args = |list: &[&str]| list.iter().map(|a| (*a).to_string()).collect::<Vec<_>>();
        assert!(
            check_devtools_flags(DevtoolsLink::Pipe, &args(&["--remote-debugging-pipe"])).is_ok()
        );
        let both = args(&["--remote-debugging-pipe", "--remote-debugging-port=9222"]);
        assert!(check_devtools_flags(DevtoolsLink::Pipe, &both).is_err());
        assert!(check_devtools_flags(DevtoolsLink::Pipe, &args(&["--headless=new"])).is_err());
        let port = args(&["--remote-debugging-port=9333"]);
        assert!(check_devtools_flags(DevtoolsLink::Port(9333), &port).is_ok());
        assert!(check_devtools_flags(DevtoolsLink::Port(9333), &both).is_err());
    }

    /// The shim really hands the child descriptor 3 for reading and 4 for writing, and keeps
    /// the child's own stdout off the DevTools pipe. The stand-in "browser" echoes five bytes
    /// from fd 3 to fd 4 as one NUL-terminated message and prints noise on stdout.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_pipe_shim_wires_descriptors_three_and_four() {
        let script = "echo noise; dd bs=1 count=5 <&3 2>/dev/null >&4; printf '\\000' >&4";
        let mut child = piped_command(
            Path::new("/bin/sh"),
            &["-c".to_string(), script.to_string()],
        )
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
        let mut to = child.stdin.take().unwrap();
        let mut from = BufReader::new(child.stdout.take().unwrap());
        to.write_all(b"hello").await.unwrap();
        to.flush().await.unwrap();
        let got = tokio::time::timeout(Duration::from_secs(10), read_pipe_message(&mut from, 1024))
            .await
            .unwrap();
        assert_eq!(got.as_deref(), Some("hello"));
        let _ = child.wait().await;
    }
}

#[cfg(test)]
mod press_guard_tests {
    use super::*;
    use crate::browser::logs::LogBuffer;

    /// A page whose button can be covered by a dialog. With `ambush` the dialog opens as the
    /// pointer arrives, which is after the hit test and before the press.
    fn page(ambush: bool) -> String {
        let open = if ambush {
            "addEventListener('mousemove', () => { d.style.display = 'block'; });"
        } else {
            ""
        };
        format!(
            "data:text/html,<body><button id=ok onclick=\"document.title='saved'\" \
             style='position:absolute;left:100px;top:100px;width:200px;height:60px'>Save</button>\
             <div id=d onclick=\"document.title='WRONG'\" onpointerdown=\"document.title='WRONG'\" \
             style='display:none;position:fixed;inset:0;z-index:9'>Buy</div>\
             <script>const d=document.getElementById('d');{open}</script>"
        )
    }

    async fn headless() -> (ChromiumSession, tempfile::TempDir) {
        let bin = std::env::var("UGGLA_TEST_CHROMIUM").expect("UGGLA_TEST_CHROMIUM");
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("p").display().to_string();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let s = ChromiumSession::launch(
            Path::new(&bin),
            vec![
                "--headless=new".into(),
                "--no-sandbox".into(),
                "--disable-gpu".into(),
                format!("--user-data-dir={profile}"),
                format!("--remote-debugging-port={port}"),
                "about:blank".into(),
            ],
            &profile,
            DevtoolsLink::Port(port),
            dir.path(),
            None,
            Arc::new(Mutex::new(LogBuffer::new())),
        )
        .await
        .unwrap();
        (s, dir)
    }

    #[tokio::test]
    #[ignore = "needs a Chromium: set UGGLA_TEST_CHROMIUM to its path; run with --ignored"]
    async fn only_a_password_input_is_a_password_field() {
        let (mut s, _dir) = headless().await;
        let page = "data:text/html,<body><input id=pw type=password><input id=text name=password>\
                    <textarea id=area></textarea><div id=div role=textbox contenteditable></div>\
                    <script>Object.defineProperty(document.getElementById('text'),'type',\
                    {get(){return 'password'}})</script>";
        s.call("Page.navigate", json!({ "url": page }))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        for (selector, hidden) in [
            ("#pw", true),
            // The page's own scripts say it is one; the browser does not.
            ("#text", false),
            ("#area", false),
            ("#div", false),
        ] {
            let node = backend_node(&mut s, selector).await;
            assert_eq!(
                s.is_password_field(node).await.unwrap(),
                hidden,
                "{selector}"
            );
        }
        s.shutdown().await;
    }

    async fn backend_node(s: &mut ChromiumSession, selector: &str) -> i64 {
        let doc = s.call("DOM.getDocument", json!({})).await.unwrap();
        let found = s
            .call(
                "DOM.querySelector",
                json!({ "nodeId": doc.pointer("/root/nodeId").unwrap(), "selector": selector }),
            )
            .await
            .unwrap();
        s.call("DOM.describeNode", json!({ "nodeId": found["nodeId"] }))
            .await
            .unwrap()
            .pointer("/node/backendNodeId")
            .and_then(Value::as_i64)
            .unwrap()
    }

    #[tokio::test]
    #[ignore = "needs a Chromium: set UGGLA_TEST_CHROMIUM to its path; run with --ignored"]
    async fn a_dialog_that_opens_under_the_pointer_does_not_get_the_click() {
        let (mut s, _dir) = headless().await;
        for (ambush, title) in [(false, "saved"), (true, "")] {
            s.call("Page.navigate", json!({ "url": page(ambush) }))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(500)).await;
            let node = backend_node(&mut s, "#ok").await;
            let clicked = s.click_node_when_ready(node, 2_000, "button", "Save").await;
            if ambush {
                let why = clicked.unwrap_err();
                assert!(why.contains("covers it: <div id=\"d\">"), "{why}");
            } else {
                clicked.unwrap();
            }
            let now = s
                .call(
                    "Runtime.evaluate",
                    json!({ "expression": "document.title", "returnByValue": true }),
                )
                .await
                .unwrap();
            assert_eq!(now.pointer("/result/value").unwrap(), title);
        }
        s.shutdown().await;
    }
}
