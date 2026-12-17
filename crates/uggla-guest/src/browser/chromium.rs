//! A real Chromium driven over the DevTools protocol (013, FR-001..FR-006).
//!
//! This is the production engine. It launches the browser with its own process sandbox
//! enabled, talks to it over the loopback DevTools websocket, and turns what the browser
//! reports into the filtered snapshots the host-side [`uggla_sandbox::cdp::CdpBridge`]
//! validates. Page content is untrusted: names are length-capped, ignored nodes are dropped,
//! and navigation is limited to `http`/`https`.
//!
//! Network access never leaves through this process directly: Chromium is pointed at the
//! in-guest loopback proxy, which tunnels over the authenticated host channel, and loopback
//! destinations are *not* exempt from the proxy, so a page cannot reach the DevTools port.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::{WebSocketStream, client_async};
use zeroize::Zeroizing;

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

pub struct ChromiumSession {
    child: Child,
    ws: WebSocketStream<TcpStream>,
    next_id: u64,
    main_frame_id: String,
    load_fired: bool,
}

impl ChromiumSession {
    /// Launches Chromium and attaches to its first page target.
    pub async fn launch(
        bin: &Path,
        args: Vec<String>,
        profile_dir: &str,
        devtools_port: u16,
        downloads_dir: &Path,
        display: Option<&str>,
    ) -> Result<Self, String> {
        // A crash can leave profile locks behind, which would make the next start refuse the
        // profile. They are per-process files, never user data.
        for stale in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(Path::new(profile_dir).join(stale));
        }
        let _ = std::fs::create_dir_all(profile_dir);
        let _ = std::fs::create_dir_all(downloads_dir);

        let mut command = Command::new(bin);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // The computer's desktop, for a browser shown there. Otherwise the environment is
        // left as it is: the local browser on the user's own machine uses their display.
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

        let ws_url = tokio::select! {
            found = tokio::time::timeout(LAUNCH_TIMEOUT, wait_for_page_target(devtools_port)) => {
                match found {
                    Ok(Ok(url)) => url,
                    Ok(Err(e)) => return Err(explain(&e)),
                    Err(_) => return Err(explain("browser did not expose a DevTools page in time")),
                }
            }
            status = child.wait() => {
                let why = match status {
                    Ok(st) => format!("browser exited during start ({st})"),
                    Err(e) => format!("browser failed during start: {e}"),
                };
                // Give the log reader a moment to drain what the process wrote before dying.
                tokio::time::sleep(Duration::from_millis(100)).await;
                return Err(explain(&why));
            }
        };

        let tcp = TcpStream::connect(("127.0.0.1", devtools_port))
            .await
            .map_err(|e| format!("connect devtools: {e}"))?;
        let (ws, _) = client_async(ws_url, tcp)
            .await
            .map_err(|e| format!("devtools handshake: {e}"))?;

        let mut session = Self {
            child,
            ws,
            next_id: 1,
            main_frame_id: "main-frame".into(),
            load_fired: false,
        };
        for domain in ["Page.enable", "DOM.enable", "Accessibility.enable"] {
            session.call(domain, json!({})).await?;
        }
        session
            .call(
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": VIEWPORT_WIDTH,
                    "height": VIEWPORT_HEIGHT,
                    "deviceScaleFactor": 1,
                    "mobile": false,
                }),
            )
            .await?;
        session
            .call(
                "Page.setDownloadBehavior",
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

    /// Sends one command and waits for its reply. Events that arrive meanwhile are handled
    /// (JavaScript dialogs are dismissed so a page cannot wedge the browser) or dropped.
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.take_id();
        let text = json!({ "id": id, "method": method, "params": params }).to_string();
        self.ws
            .send(WsMessage::text(text))
            .await
            .map_err(|e| format!("{method}: {e}"))?;
        self.await_reply(id, method).await
    }

    /// Like [`Self::call`] for a payload that is a secret: the request text is built outside a
    /// JSON `Value` and zeroized once sent, so the secret is not left in our own buffers.
    async fn call_with_secret_text(
        &mut self,
        method: &str,
        secret_text: &str,
    ) -> Result<Value, String> {
        let id = self.take_id();
        let encoded =
            Zeroizing::new(serde_json::to_string(secret_text).map_err(|e| e.to_string())?);
        let text = Zeroizing::new(format!(
            r#"{{"id":{id},"method":"{method}","params":{{"text":{}}}}}"#,
            encoded.as_str()
        ));
        self.ws
            .send(WsMessage::text(text.as_str()))
            .await
            .map_err(|e| format!("{method}: {e}"))?;
        // Never put the text into an error: only the method name is reported.
        self.await_reply(id, method).await
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    async fn await_reply(&mut self, id: u64, method: &str) -> Result<Value, String> {
        let wait = async {
            loop {
                let msg = self.next_json().await?;
                if msg.get("id").and_then(Value::as_u64) == Some(id) {
                    if let Some(err) = msg.get("error") {
                        let reason = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("error");
                        return Err(format!("{method}: {reason}"));
                    }
                    return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                }
                self.on_event(&msg).await;
            }
        };
        tokio::time::timeout(CALL_TIMEOUT, wait)
            .await
            .map_err(|_| format!("{method}: timed out"))?
    }

    async fn next_json(&mut self) -> Result<Value, String> {
        loop {
            match self.ws.next().await {
                Some(Ok(WsMessage::Text(t))) => {
                    return serde_json::from_str(t.as_str()).map_err(|e| e.to_string());
                }
                Some(Ok(WsMessage::Close(_))) | None => {
                    return Err("browser connection closed".into());
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(format!("browser connection: {e}")),
            }
        }
    }

    async fn on_event(&mut self, msg: &Value) {
        match msg.get("method").and_then(Value::as_str) {
            Some("Page.loadEventFired") => self.load_fired = true,
            Some("Page.javascriptDialogOpening") => {
                // Dialogs block the page until answered; refuse them (their reply is ignored).
                let id = self.take_id();
                let dismiss = json!({
                    "id": id,
                    "method": "Page.handleJavaScriptDialog",
                    "params": { "accept": false },
                })
                .to_string();
                let _ = self.ws.send(WsMessage::text(dismiss)).await;
            }
            _ => {}
        }
    }

    /// Navigates and waits for the load event. Only `http`/`https` are allowed: `file:`,
    /// `chrome:`, `view-source:` and `javascript:` would expose the guest rather than the web.
    pub async fn navigate(&mut self, url: &str) -> Result<PageInfo, String> {
        let lower = url.trim().to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err("only http and https URLs can be opened".into());
        }
        self.load_fired = false;
        let result = self.call("Page.navigate", json!({ "url": url })).await?;
        if let Some(err) = result.get("errorText").and_then(Value::as_str) {
            return Err(format!("navigation failed: {err}"));
        }
        if let Some(frame) = result.get("frameId").and_then(Value::as_str) {
            self.main_frame_id = frame.to_string();
        }
        let wait = async {
            while !self.load_fired {
                let msg = self.next_json().await?;
                self.on_event(&msg).await;
            }
            Ok::<(), String>(())
        };
        // A page that never finishes loading (long-poll, streaming) is still usable.
        if let Ok(Err(e)) = tokio::time::timeout(LOAD_TIMEOUT, wait).await {
            return Err(e);
        }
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
        self.load_fired = false;
        self.call("Page.navigateToHistoryEntry", json!({ "entryId": id }))
            .await?;
        let wait = async {
            while !self.load_fired {
                let msg = self.next_json().await?;
                self.on_event(&msg).await;
            }
            Ok::<(), String>(())
        };
        let _ = tokio::time::timeout(Duration::from_secs(10), wait).await;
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

/// Polls the DevTools HTTP endpoint (loopback only) until a page target is listed.
async fn wait_for_page_target(port: u16) -> Result<String, String> {
    loop {
        if let Ok(body) = http_get_local(port, "/json/list").await
            && let Ok(list) = serde_json::from_str::<Value>(&body)
            && let Some(url) = list.as_array().and_then(|targets| {
                targets
                    .iter()
                    .find(|t| t.get("type").and_then(Value::as_str) == Some("page"))
                    .and_then(|t| t.get("webSocketDebuggerUrl"))
                    .and_then(Value::as_str)
            })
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
}
