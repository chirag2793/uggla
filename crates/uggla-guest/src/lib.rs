//! Guest sandbox daemon (`sandboxd`) library surface.
//!
//! Connects strictly outward to the host over a Unix domain socket (container driver)
//! or vsock (microVM drivers), authenticates via HMAC-bound `Hello`, and executes
//! host commands without opening any listening network ports.

pub mod browser;
pub mod desktop;
pub mod desktop_input;
pub mod profile_archive;
// The guest daemon reaches the host over a Unix socket. It only ever runs inside a Linux
// guest; the host side (`uggla-agent`) uses just `browser`, which stays portable.
#[cfg(unix)]
pub mod proxy_bridge;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::StreamExt;
use futures_util::future::{AbortHandle, abortable};
use futures_util::stream::FuturesUnordered;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncSeekExt, AsyncWrite, AsyncWriteExt};
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use uggla_core::SandboxId;
use uggla_sandbox::cdp::extract_frame_ids;
use uggla_sandbox::protocol::{
    ExecResult, Frame, HealthResult, MAX_EXEC_OUTPUT_BYTES, Message, PROTO_VERSION,
    ProtocolErrorCode, TelemetrySpan, compute_hello_mac, read_frame, write_frame,
};
use uggla_sandbox::term::{PtyError, PtyManager};

/// Host-to-guest runtime config.

#[derive(Clone)]
pub struct GuestConfig {
    pub sandbox_id: SandboxId,
    pub start_token: [u8; 32],
    pub channel_socket: PathBuf,
    pub workspace_root: PathBuf,
}

impl std::fmt::Debug for GuestConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuestConfig")
            .field("sandbox_id", &self.sandbox_id)
            .field("start_token", &"[REDACTED]")
            .field("channel_socket", &self.channel_socket)
            .field("workspace_root", &self.workspace_root)
            .finish()
    }
}

#[derive(Debug, Error)]
pub enum GuestError {
    #[error("channel i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol error: {0}")]
    Protocol(String),
}

#[cfg(unix)]
pub mod relay;

/// Runs the guest with the HTTP-only test-double browser (see [`browser::BrowserEngine`]).
#[cfg(unix)]
pub async fn run_guest(cfg: GuestConfig) -> Result<(), GuestError> {
    run_guest_with(cfg, browser::BrowserEngine::TestDouble).await
}

/// Runs the guest with an explicit browser engine. With a real Chromium engine the in-guest
/// loopback proxy is started first, so the browser's only route out is the host channel.
#[cfg(unix)]
pub async fn run_guest_with(
    cfg: GuestConfig,
    engine: browser::BrowserEngine,
) -> Result<(), GuestError> {
    let endpoint = ChannelEndpoint::Unix(cfg.channel_socket.clone());
    run_guest_on(cfg, engine, endpoint).await
}

/// Where the guest reaches the host: a Unix socket in a container, vsock in a microVM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelEndpoint {
    Unix(PathBuf),
    /// Host context id (normally 2) and port.
    Vsock {
        cid: u32,
        port: u32,
    },
}

impl From<PathBuf> for ChannelEndpoint {
    fn from(path: PathBuf) -> Self {
        Self::Unix(path)
    }
}

/// A connected channel, whichever transport it runs over.
pub trait ChannelIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ChannelIo for T {}

/// Dials the host. The guest only ever connects outward; it never listens.
#[cfg(unix)]
pub async fn connect_channel(endpoint: &ChannelEndpoint) -> std::io::Result<Box<dyn ChannelIo>> {
    match endpoint {
        ChannelEndpoint::Unix(path) => Ok(Box::new(UnixStream::connect(path).await?)),
        #[cfg(target_os = "linux")]
        ChannelEndpoint::Vsock { cid, port } => Ok(Box::new(
            tokio_vsock::VsockStream::connect(tokio_vsock::VsockAddr::new(*cid, *port)).await?,
        )),
        #[cfg(not(target_os = "linux"))]
        ChannelEndpoint::Vsock { .. } => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "vsock needs a Linux guest",
        )),
    }
}

/// Like [`run_guest_with`], over an explicit endpoint (vsock for microVM guests). The browser's
/// loopback proxy tunnels over the same endpoint.
#[cfg(unix)]
pub async fn run_guest_on(
    cfg: GuestConfig,
    engine: browser::BrowserEngine,
    endpoint: ChannelEndpoint,
) -> Result<(), GuestError> {
    fs::create_dir_all(&cfg.workspace_root)?;
    if let browser::BrowserEngine::Chromium(ref settings) = engine {
        proxy_bridge::serve_loopback_proxy_bridge(
            &settings.proxy_addr,
            endpoint.clone(),
            cfg.sandbox_id,
            cfg.start_token,
        )
        .await?;
    }
    let stream = connect_channel(&endpoint).await?;
    serve_channel_with(stream, cfg, engine).await
}

pub async fn serve_channel<S>(stream: S, cfg: GuestConfig) -> Result<(), GuestError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    serve_channel_with_desktop(
        stream,
        cfg,
        browser::BrowserEngine::TestDouble,
        desktop::Desktop::none(),
    )
    .await
}

/// Serves the channel with the real desktop on `DISPLAY=:99` (see [`desktop`]).
pub async fn serve_channel_with<S>(
    stream: S,
    cfg: GuestConfig,
    engine: browser::BrowserEngine,
) -> Result<(), GuestError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    serve_channel_with_desktop(stream, cfg, engine, desktop::Desktop::x11()).await
}

pub async fn serve_channel_with_desktop<S>(
    mut stream: S,
    cfg: GuestConfig,
    engine: browser::BrowserEngine,
    mut desktop: desktop::Desktop,
) -> Result<(), GuestError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let started = Instant::now();
    let nonce: [u8; 16] = rand::random();
    let mac = compute_hello_mac(&cfg.start_token, cfg.sandbox_id, &nonce);

    write_frame(
        &mut stream,
        &Frame {
            id: 0,
            message: Message::Hello {
                proto_version: PROTO_VERSION,
                sandbox_id: cfg.sandbox_id,
                nonce,
                mac,
            },
        },
    )
    .await
    .map_err(|e| GuestError::Protocol(e.to_string()))?;

    let ack = read_frame(&mut stream)
        .await
        .map_err(|e| GuestError::Protocol(e.to_string()))?;
    match ack.message {
        Message::HelloAck { proto_version } if proto_version == PROTO_VERSION => {}
        other => {
            return Err(GuestError::Protocol(format!(
                "unexpected handshake response: {other:?}"
            )));
        }
    }

    let mut ptys = PtyManager::new();
    let proxy_listen = std::env::var("UGGLA_PROXY_LISTEN").unwrap_or_default();
    let mut browser =
        browser::GuestBrowserRuntime::with_engine(cfg.workspace_root.clone(), proxy_listen, engine);

    // Commands and files are served side by side. The terminals, the browser and the desktop
    // each do one thing after another, but don't wait for one another.
    let (mut from_host, mut to_host) = tokio::io::split(stream);
    let (answers, mut outbox) = mpsc::unbounded_channel::<Frame>();
    let (free, mut free_calls) = mpsc::unbounded_channel::<Frame>();
    let (terminal, mut terminal_calls) = mpsc::unbounded_channel::<Frame>();
    let (web, mut web_calls) = mpsc::unbounded_channel::<Frame>();
    let (screen, mut screen_calls) = mpsc::unbounded_channel::<Frame>();

    let read = async {
        loop {
            let frame = match read_frame(&mut from_host).await {
                Ok(f) => f,
                Err(uggla_sandbox::protocol::ProtocolError::Io(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(());
                }
                Err(e) => return Err(GuestError::Protocol(e.to_string())),
            };
            let queue = match part_for(&frame.message) {
                Part::Free => &free,
                Part::Terminal => &terminal,
                Part::Browser => &web,
                Part::Desktop => &screen,
            };
            let _ = queue.send(frame);
        }
    };
    let write = async {
        while let Some(frame) = outbox.recv().await {
            write_frame(&mut to_host, &frame)
                .await
                .map_err(|e| GuestError::Protocol(e.to_string()))?;
        }
        Ok(())
    };
    let side_by_side = async {
        let mut running = FuturesUnordered::new();
        let mut stops: HashMap<u64, AbortHandle> = HashMap::new();
        loop {
            tokio::select! {
                Some(Frame { id, message }) = free_calls.recv() => {
                    if let Message::Cancel { call } = message {
                        // Dropping a command stops it.
                        if let Some(stop) = stops.remove(&call) {
                            stop.abort();
                        }
                        continue;
                    }
                    let (work, stop) = abortable(handle_free(&cfg, started, message));
                    stops.insert(id, stop);
                    running.push(async move { (id, work.await) });
                }
                Some((id, done)) = running.next() => {
                    stops.remove(&id);
                    let Ok((message, span)) = done else { continue };
                    if let Some(span) = span {
                        let message = Message::Telemetry { spans: vec![span] };
                        let _ = answers.send(Frame { id: 0, message });
                    }
                    let _ = answers.send(Frame { id, message });
                }
                else => break,
            }
        }
    };
    let in_terminals = async {
        while let Some(Frame { id, message }) = terminal_calls.recv().await {
            let message = handle_terminal(&mut ptys, message);
            let _ = answers.send(Frame { id, message });
        }
    };
    let in_browser = async {
        while let Some(Frame { id, message }) = web_calls.recv().await {
            let message = handle_browser(&cfg, &mut browser, message).await;
            let _ = answers.send(Frame { id, message });
        }
    };
    let on_desktop = async {
        while let Some(Frame { id, message }) = screen_calls.recv().await {
            let message = handle_desktop(&mut desktop, message);
            let _ = answers.send(Frame { id, message });
        }
    };
    // The host hanging up ends everything, running commands too.
    tokio::select! {
        ended = read => ended,
        ended = write => ended,
        _ = async { tokio::join!(side_by_side, in_terminals, in_browser, on_desktop) } => Ok(()),
    }
}

/// The part of the computer a call is for.
enum Part {
    Free,
    Terminal,
    Browser,
    Desktop,
}

const fn part_for(message: &Message) -> Part {
    match message {
        Message::PtyOpen { .. }
        | Message::PtyInput { .. }
        | Message::PtyResize { .. }
        | Message::PtyRead { .. }
        | Message::PtyClose { .. } => Part::Terminal,
        Message::DesktopScreenshot { .. }
        | Message::DesktopInputPointer { .. }
        | Message::DesktopInputKey { .. }
        | Message::DesktopInputScroll { .. }
        | Message::DesktopInputRelease => Part::Desktop,
        Message::Screenshot
        | Message::CdpSnapshot { .. }
        | Message::CdpAct { .. }
        | Message::CdpActWithin { .. }
        | Message::BrowserLogs { .. }
        | Message::BrowserQa { .. }
        | Message::CdpSetOrigin { .. }
        | Message::FillSecret { .. }
        | Message::BrowserOpen { .. }
        | Message::BrowserRead { .. }
        | Message::BrowserBack
        | Message::BrowserInputPointer { .. }
        | Message::BrowserInputKey { .. }
        | Message::BrowserInputScroll { .. }
        | Message::ProfileSeal
        | Message::ProfileRestore { .. } => Part::Browser,
        _ => Part::Free,
    }
}

fn unexpected(other: &Message) -> Message {
    Message::Error {
        code: ProtocolErrorCode::ProtocolMismatch,
        message: format!("unexpected guest request: {other:?}"),
    }
}

async fn handle_free(
    cfg: &GuestConfig,
    started: Instant,
    message: Message,
) -> (Message, Option<TelemetrySpan>) {
    match message {
        Message::Exec {
            cmd,
            args,
            env,
            cwd,
            timeout_ms,
            stdin,
        } => {
            let t0 = Utc::now();
            let res = run_exec(
                &cfg.workspace_root,
                &cmd,
                &args,
                &env,
                cwd.as_deref(),
                timeout_ms,
                stdin,
            )
            .await;
            let t1 = Utc::now();
            let mut attrs = BTreeMap::new();
            attrs.insert("sandbox.op".into(), "exec".into());
            let resp = match res {
                Ok(er) => {
                    attrs.insert("exec.exit_code".into(), er.exit_code.to_string());
                    Message::ExecResult(er)
                }
                Err((code, message)) => {
                    attrs.insert("error.kind".into(), format!("{code:?}"));
                    Message::Error { code, message }
                }
            };
            let span = TelemetrySpan {
                name: "sandbox.exec".into(),
                start_unix_ms: t0.timestamp_millis(),
                end_unix_ms: t1.timestamp_millis().max(t0.timestamp_millis()),
                attrs,
            };
            (resp, Some(span))
        }
        Message::PutFile {
            path, offset, data, ..
        } => match put_file_confined(&cfg.workspace_root, &path, offset, &data).await {
            Ok(()) => (Message::PutFileAck, None),
            Err((code, message)) => (Message::Error { code, message }, None),
        },
        Message::GetFile {
            path,
            offset,
            max_bytes,
        } => match get_file_confined(&cfg.workspace_root, &path, offset, max_bytes).await {
            Ok((data, eof)) => (Message::FileChunk { offset, data, eof }, None),
            Err((code, message)) => (Message::Error { code, message }, None),
        },
        Message::Health => (
            Message::HealthResult(HealthResult {
                uptime_secs: started.elapsed().as_secs(),
                load_avg_1m: read_loadavg(),
                disk_free_bytes: 1024 * 1024 * 1024,
            }),
            None,
        ),
        other => (unexpected(&other), None),
    }
}

fn handle_terminal(ptys: &mut PtyManager, message: Message) -> Message {
    match message {
        Message::PtyOpen {
            session_id,
            cols,
            rows,
        } => match ptys.open(session_id, cols, rows) {
            Ok(()) => Message::PtyOpened { session_id },
            Err(e) => pty_err_msg(e),
        },
        Message::PtyInput { session_id, data } => {
            match ptys
                .write_input(session_id, &data)
                .and_then(|()| ptys.read_output(session_id, Duration::from_millis(30)))
            {
                Ok(out) => Message::PtyOutput {
                    session_id,
                    data: out,
                },
                Err(e) => pty_err_msg(e),
            }
        }
        Message::PtyResize {
            session_id,
            cols,
            rows,
        } => match ptys
            .resize(session_id, cols, rows)
            .and_then(|()| ptys.read_output(session_id, Duration::from_millis(10)))
        {
            Ok(out) => Message::PtyOutput {
                session_id,
                data: out,
            },
            Err(e) => pty_err_msg(e),
        },
        Message::PtyRead { session_id } => {
            match ptys.read_output(session_id, Duration::from_millis(30)) {
                Ok(out) => Message::PtyOutput {
                    session_id,
                    data: out,
                },
                Err(e) => pty_err_msg(e),
            }
        }
        Message::PtyClose { session_id } => match ptys.close(session_id) {
            Ok(()) => Message::PtyOutput {
                session_id,
                data: Vec::new(),
            },
            Err(e) => pty_err_msg(e),
        },
        other => unexpected(&other),
    }
}

async fn handle_browser(
    cfg: &GuestConfig,
    browser: &mut browser::GuestBrowserRuntime,
    message: Message,
) -> Message {
    match message {
        Message::Screenshot => match browser.screenshot_png().await {
            Ok(png) => Message::ScreenshotResult { png },
            Err(message) => Message::Error {
                code: ProtocolErrorCode::Io,
                message,
            },
        },
        Message::CdpSnapshot {
            page_id,
            raw_cdp_ax_json,
        } => {
            if raw_cdp_ax_json.is_empty() {
                match browser.snapshot(&page_id).await {
                    Ok(snap) => Message::CdpSnapshotResult(snap),
                    Err(e) => Message::Error {
                        code: ProtocolErrorCode::ProtocolMismatch,
                        message: e.to_string(),
                    },
                }
            } else {
                let frames = extract_frame_ids(&raw_cdp_ax_json);
                match browser
                    .cdp
                    .ingest_snapshot(&page_id, &frames, &raw_cdp_ax_json)
                {
                    Ok(snap) => Message::CdpSnapshotResult(snap),
                    Err(e) => Message::Error {
                        code: ProtocolErrorCode::ProtocolMismatch,
                        message: e.to_string(),
                    },
                }
            }
        }
        Message::CdpAct {
            element_ref,
            action,
        } => match browser.act(&element_ref, &action).await {
            Ok(msg) => Message::CdpActResult {
                ok: true,
                message: msg,
            },
            Err(e) => Message::CdpActResult {
                ok: false,
                message: e.to_string(),
            },
        },
        Message::CdpActWithin {
            element_ref,
            action,
            wait_ms,
        } => match browser
            .act_with_wait(&element_ref, &action, wait_ms.map(u64::from))
            .await
        {
            Ok(msg) => Message::CdpActResult {
                ok: true,
                message: msg,
            },
            Err(e) => Message::CdpActResult {
                ok: false,
                message: e.to_string(),
            },
        },
        Message::BrowserLogs {
            since,
            max,
            min_level,
        } => Message::BrowserLogsResult(browser.read_logs(since, max, min_level)),
        Message::BrowserQa { op } => Message::BrowserQaResult(browser.qa(op).await),
        Message::CdpSetOrigin { page_id, origin } => {
            browser.cdp.set_page_origin(page_id, origin);
            Message::CdpSetOriginAck
        }
        Message::FillSecret {
            element_ref,
            bound_origin,
            nonce: _,
            mut secret_utf8,
            any_field,
        } => {
            let res = browser
                .fill_secret(
                    &element_ref,
                    &bound_origin,
                    secret_utf8.expose_bytes(),
                    any_field,
                )
                .await;
            zeroize::Zeroize::zeroize(&mut secret_utf8);
            match res {
                Ok(()) => Message::FillSecretResult {
                    ok: true,
                    status: "filled".into(),
                },
                Err(uggla_sandbox::cdp::CdpError::OriginMismatch { expected, actual }) => {
                    Message::Error {
                        code: ProtocolErrorCode::Unauthorized,
                        message: format!(
                            "origin mismatch on fill: expected {expected}, actual {actual}"
                        ),
                    }
                }
                // Refused, for example because it is not a password field. The channel is fine, so
                // this is an answer and not a protocol error.
                Err(e) => Message::FillSecretResult {
                    ok: false,
                    status: e.to_string(),
                },
            }
        }
        Message::BrowserOpen { url, max_tabs } => match browser.open_url(&url, max_tabs).await {
            Ok(page) => Message::BrowserOpenResult {
                ok: true,
                page_id: page.page_id,
                url: page.url,
                title: page.title,
                message: "opened".into(),
            },
            Err(err) => Message::BrowserOpenResult {
                ok: false,
                page_id: String::new(),
                url,
                title: String::new(),
                message: err,
            },
        },
        Message::BrowserRead { offset, limit } => {
            let to_usize = |v: u64| usize::try_from(v).unwrap_or(usize::MAX);
            match browser.read_text(to_usize(offset), to_usize(limit)).await {
                Ok(w) => Message::BrowserReadResult {
                    ok: true,
                    text: w.text,
                    total_chars: w.total_chars as u64,
                    next_offset: w.next_offset.map(|n| n as u64),
                    message: String::new(),
                },
                Err(err) => Message::BrowserReadResult {
                    ok: false,
                    text: String::new(),
                    total_chars: 0,
                    next_offset: None,
                    message: err,
                },
            }
        }
        Message::BrowserBack => match browser.back().await {
            Ok(page) => Message::BrowserOpenResult {
                ok: true,
                page_id: page.page_id,
                url: page.url,
                title: page.title,
                message: "navigated back".into(),
            },
            Err(err) => Message::BrowserOpenResult {
                ok: false,
                page_id: String::new(),
                url: String::new(),
                title: String::new(),
                message: err,
            },
        },
        Message::BrowserInputPointer { x, y, button } => {
            input_ack(browser.input_pointer(x, y, button).await)
        }
        Message::BrowserInputKey { key, pressed } => {
            input_ack(browser.input_key(&key, pressed).await)
        }
        Message::BrowserInputScroll { dx, dy } => input_ack(browser.input_scroll(dx, dy).await),
        Message::ProfileSeal => {
            browser.close_browser().await;
            let prof_dir = browser::profile_dir(&cfg.workspace_root);
            match profile_archive::pack(&prof_dir) {
                Ok(blob) => Message::ProfileSealedResult {
                    archive_bytes: blob,
                },
                Err(message) => Message::Error {
                    code: ProtocolErrorCode::Io,
                    message,
                },
            }
        }
        Message::ProfileRestore { archive_bytes } => {
            browser.close_browser().await;
            let prof_dir = browser::profile_dir(&cfg.workspace_root);
            match profile_archive::unpack(&prof_dir, &archive_bytes) {
                Ok(()) => Message::ProfileRestoreAck,
                Err(message) => Message::Error {
                    code: ProtocolErrorCode::Io,
                    message,
                },
            }
        }
        other => unexpected(&other),
    }
}

fn handle_desktop(desktop: &mut desktop::Desktop, message: Message) -> Message {
    match message {
        Message::DesktopScreenshot { force } => desktop_reply(desktop.frames.next(force)),
        Message::DesktopInputPointer { x, y, button } => {
            desktop_input_ack(desktop.input.pointer(x, y, button))
        }
        Message::DesktopInputKey { key, pressed } => {
            desktop_input_ack(desktop.input.key(&key, pressed))
        }
        Message::DesktopInputScroll { dx, dy } => desktop_input_ack(desktop.input.scroll(dx, dy)),
        Message::DesktopInputRelease => desktop_input_ack(desktop.input.release_all()),
        other => unexpected(&other),
    }
}

fn desktop_reply(shot: Result<desktop::DesktopShot, String>) -> Message {
    use uggla_sandbox::protocol::ScreenBytes;
    match shot {
        Ok(desktop::DesktopShot::NotRunning) => Message::DesktopScreenshotResult {
            running: false,
            changed: false,
            width: 0,
            height: 0,
            jpeg: ScreenBytes::default(),
        },
        Ok(desktop::DesktopShot::Unchanged { width, height }) => Message::DesktopScreenshotResult {
            running: true,
            changed: false,
            width,
            height,
            jpeg: ScreenBytes::default(),
        },
        Ok(desktop::DesktopShot::Frame {
            width,
            height,
            jpeg,
        }) => Message::DesktopScreenshotResult {
            running: true,
            changed: true,
            width,
            height,
            jpeg: ScreenBytes::from_vec(jpeg),
        },
        Err(message) => Message::Error {
            code: ProtocolErrorCode::Io,
            message,
        },
    }
}

fn desktop_input_ack(res: Result<(), String>) -> Message {
    match res {
        Ok(()) => Message::DesktopInputAck,
        // Never what was typed: the errors name the problem only.
        Err(message) => Message::Error {
            code: ProtocolErrorCode::Io,
            message,
        },
    }
}

fn input_ack(res: Result<(), String>) -> Message {
    match res {
        Ok(()) => Message::BrowserInputAck,
        // The message never includes what was typed; input errors name the failed command only.
        Err(message) => Message::Error {
            code: ProtocolErrorCode::Io,
            message,
        },
    }
}

fn pty_err_msg(err: PtyError) -> Message {
    Message::Error {
        code: ProtocolErrorCode::Io,
        message: err.to_string(),
    }
}

/// How long a stopped command and what it started get to end by themselves.
#[cfg(unix)]
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Stops a command and everything it started, unless it ended by itself: asks the whole process
/// group to end, and kills what is left of it after [`STOP_GRACE`].
#[cfg(unix)]
struct StopWithChildren(Option<u32>);

/// Kills a process group when dropped, so also when the guest itself ends during the grace.
#[cfg(unix)]
struct KillGroup(nix::unistd::Pid);

#[cfg(unix)]
impl Drop for KillGroup {
    fn drop(&mut self) {
        let _ = nix::sys::signal::killpg(self.0, nix::sys::signal::Signal::SIGKILL);
    }
}

#[cfg(unix)]
impl StopWithChildren {
    fn done(mut self) {
        self.0 = None;
    }
}

#[cfg(unix)]
impl Drop for StopWithChildren {
    fn drop(&mut self) {
        if let Some(group) = self.0.and_then(|pid| i32::try_from(pid).ok()) {
            use nix::sys::signal::{Signal, killpg};
            let rest = KillGroup(nix::unistd::Pid::from_raw(group));
            let _ = killpg(rest.0, Signal::SIGTERM);
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                return;
            };
            runtime.spawn(async move {
                let started = std::time::Instant::now();
                while started.elapsed() < STOP_GRACE {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    if killpg(rest.0, None).is_err() {
                        // Nobody is left, and the number may be given to somebody else.
                        std::mem::forget(rest);
                        return;
                    }
                }
            });
        }
    }
}

async fn run_exec(
    workspace_root: &Path,
    cmd: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: Option<&str>,
    timeout_ms: u64,
    stdin_bytes: Option<Vec<u8>>,
) -> Result<ExecResult, (ProtocolErrorCode, String)> {
    let work_dir = match cwd {
        Some(rel) => confine_path(workspace_root, rel)?,
        None => workspace_root.to_path_buf(),
    };

    let mut command = tokio::process::Command::new(cmd);
    for name in uggla_sandbox::child_env::private_names() {
        command.env_remove(name);
    }
    command
        .args(args)
        .current_dir(&work_dir)
        .envs(env)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        // On Unix `StopWithChildren` ends the whole group, politely first.
        .kill_on_drop(cfg!(not(unix)));
    #[cfg(unix)]
    command.process_group(0);

    let mut child = command
        .spawn()
        .map_err(|e| (ProtocolErrorCode::Io, format!("spawn {cmd}: {e}")))?;
    #[cfg(unix)]
    let started = StopWithChildren(child.id());

    let stdin_pipe = child.stdin.take();
    // At the same time: a command may print more than a pipe holds before it reads its input.
    let give_input = async move {
        if let (Some(input), Some(mut pipe)) = (stdin_bytes, stdin_pipe) {
            let _ = pipe.write_all(&input).await;
        }
    };
    let timeout = Duration::from_millis(timeout_ms.max(1));
    let output = tokio::time::timeout(timeout, async {
        tokio::join!(child.wait_with_output(), give_input).0
    })
    .await
    .map_err(|_| {
        (
            ProtocolErrorCode::Timeout,
            format!("exec `{cmd}` timed out"),
        )
    })?
    .map_err(|e| (ProtocolErrorCode::Io, format!("wait {cmd}: {e}")))?;
    // It ended by itself, so what it left running on purpose may go on.
    #[cfg(unix)]
    started.done();

    let mut stdout = output.stdout;
    let mut stderr = output.stderr;
    let mut truncated = false;
    if stdout.len() > MAX_EXEC_OUTPUT_BYTES {
        stdout.truncate(MAX_EXEC_OUTPUT_BYTES);
        truncated = true;
    }
    if stderr.len() > MAX_EXEC_OUTPUT_BYTES {
        stderr.truncate(MAX_EXEC_OUTPUT_BYTES);
        truncated = true;
    }

    Ok(ExecResult {
        exit_code: output.status.code().unwrap_or(-1),
        stdout,
        stderr,
        truncated,
    })
}

async fn put_file_confined(
    workspace_root: &Path,
    rel: &str,
    offset: u64,
    data: &[u8],
) -> Result<(), (ProtocolErrorCode, String)> {
    let target = confine_path(workspace_root, rel)?;
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| (ProtocolErrorCode::Io, e.to_string()))?;
        let canon_root =
            fs::canonicalize(workspace_root).map_err(|e| (ProtocolErrorCode::Io, e.to_string()))?;
        let canon_parent =
            fs::canonicalize(parent).map_err(|e| (ProtocolErrorCode::Io, e.to_string()))?;
        if !canon_parent.starts_with(&canon_root) {
            return Err((
                ProtocolErrorCode::PathEscape,
                "parent symlink escapes workspace root".into(),
            ));
        }
    }

    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(offset == 0)
        .open(&target)
        .await
        .map_err(|e| (ProtocolErrorCode::Io, e.to_string()))?;
    file.seek(std::io::SeekFrom::Start(offset))
        .await
        .map_err(|e| (ProtocolErrorCode::Io, e.to_string()))?;
    file.write_all(data)
        .await
        .map_err(|e| (ProtocolErrorCode::Io, e.to_string()))?;
    file.flush()
        .await
        .map_err(|e| (ProtocolErrorCode::Io, e.to_string()))?;
    Ok(())
}

async fn get_file_confined(
    workspace_root: &Path,
    rel: &str,
    offset: u64,
    max_bytes: u32,
) -> Result<(Vec<u8>, bool), (ProtocolErrorCode, String)> {
    let target = confine_path(workspace_root, rel)?;
    let canon_root =
        fs::canonicalize(workspace_root).map_err(|e| (ProtocolErrorCode::Io, e.to_string()))?;
    let canon_target =
        fs::canonicalize(&target).map_err(|e| (ProtocolErrorCode::Io, e.to_string()))?;
    if !canon_target.starts_with(&canon_root) {
        return Err((
            ProtocolErrorCode::PathEscape,
            "target escapes workspace root".into(),
        ));
    }

    let bytes = tokio::fs::read(&canon_target)
        .await
        .map_err(|e| (ProtocolErrorCode::Io, e.to_string()))?;
    let start = (offset as usize).min(bytes.len());
    let limit = (max_bytes as usize).min(uggla_sandbox::protocol::FILE_CHUNK_SIZE);
    let end = (start + limit).min(bytes.len());
    let eof = end >= bytes.len();
    Ok((bytes[start..end].to_vec(), eof))
}

pub fn confine_path(
    workspace_root: &Path,
    rel: &str,
) -> Result<PathBuf, (ProtocolErrorCode, String)> {
    if rel.is_empty() {
        return Err((ProtocolErrorCode::PathEscape, "empty path".into()));
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return Err((
            ProtocolErrorCode::PathEscape,
            "absolute paths are forbidden".into(),
        ));
    }
    let mut joined = workspace_root.to_path_buf();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => joined.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err((
                    ProtocolErrorCode::PathEscape,
                    format!("path `{rel}` escapes workspace root"),
                ));
            }
        }
    }
    Ok(joined)
}

fn read_loadavg() -> f64 {
    fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use tokio::net::UnixListener;

    #[test]
    fn guest_config_debug_redacts_token_and_confine_path_guards() {
        let dir = tempfile::TempDir::new().unwrap();
        let dir_path = dir.path().to_path_buf();
        let cfg = GuestConfig {
            sandbox_id: SandboxId::new(),
            start_token: [0xAB; 32],
            channel_socket: dir_path.join("host.sock"),
            workspace_root: dir_path.clone(),
        };
        assert!(format!("{cfg:?}").contains("[REDACTED]"));

        assert_eq!(
            confine_path(&dir_path, "").unwrap_err().0,
            ProtocolErrorCode::PathEscape
        );
        assert_eq!(
            confine_path(&dir_path, "/etc/passwd").unwrap_err().0,
            ProtocolErrorCode::PathEscape
        );
        assert_eq!(
            confine_path(&dir_path, "../escape").unwrap_err().0,
            ProtocolErrorCode::PathEscape
        );
        assert!(confine_path(&dir_path, "./sub/file.txt").is_ok());
        let _ = std::fs::remove_dir_all(&dir_path);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn serve_channel_and_run_guest_cover_commands_and_error_paths() {
        let dir = tempfile::TempDir::new().unwrap();
        let dir_path = dir.path().to_path_buf();
        let sock = dir_path.join("guest.sock");
        let ws = dir_path.join("ws");
        let listener = UnixListener::bind(&sock).unwrap();

        let sbx = SandboxId::new();
        let token = [0x33u8; 32];
        let cfg = GuestConfig {
            sandbox_id: sbx,
            start_token: token,
            channel_socket: sock.clone(),
            workspace_root: ws.clone(),
        };

        let guest_task = tokio::spawn(async move { run_guest(cfg).await });

        let (mut host, _) = listener.accept().await.unwrap();
        let hello = read_frame(&mut host).await.unwrap();
        assert!(matches!(hello.message, Message::Hello { .. }));
        write_frame(
            &mut host,
            &Frame {
                id: hello.id,
                message: Message::HelloAck {
                    proto_version: PROTO_VERSION,
                },
            },
        )
        .await
        .unwrap();

        // Health
        write_frame(
            &mut host,
            &Frame {
                id: 1,
                message: Message::Health,
            },
        )
        .await
        .unwrap();
        let r1 = read_frame(&mut host).await.unwrap();
        assert!(matches!(r1.message, Message::HealthResult(_)));

        // Screenshot
        write_frame(
            &mut host,
            &Frame {
                id: 2,
                message: Message::Screenshot,
            },
        )
        .await
        .unwrap();
        let r2 = read_frame(&mut host).await.unwrap();
        assert!(matches!(r2.message, Message::ScreenshotResult { .. }));

        // PutFile + GetFile chunking
        write_frame(
            &mut host,
            &Frame {
                id: 3,
                message: Message::PutFile {
                    path: "nested/a.txt".into(),
                    offset: 0,
                    data: b"hello-world".to_vec(),
                    eof: true,
                },
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            read_frame(&mut host).await.unwrap().message,
            Message::PutFileAck
        ));

        write_frame(
            &mut host,
            &Frame {
                id: 4,
                message: Message::GetFile {
                    path: "nested/a.txt".into(),
                    offset: 6,
                    max_bytes: 2,
                },
            },
        )
        .await
        .unwrap();
        let r4 = read_frame(&mut host).await.unwrap();
        assert!(matches!(r4.message, Message::FileChunk { data, eof: false, .. } if data == b"wo"));

        // Exec with cwd & stdin
        write_frame(
            &mut host,
            &Frame {
                id: 5,
                message: Message::Exec {
                    cmd: "cat".into(),
                    args: vec![],
                    env: BTreeMap::new(),
                    cwd: Some("nested".into()),
                    timeout_ms: 2000,
                    stdin: Some(b"from-stdin".to_vec()),
                },
            },
        )
        .await
        .unwrap();
        let telem = read_frame(&mut host).await.unwrap();
        assert!(matches!(telem.message, Message::Telemetry { .. }));
        let r5 = read_frame(&mut host).await.unwrap();
        assert!(matches!(r5.message, Message::ExecResult(er) if er.stdout == b"from-stdin"));

        // Exec spawn error + Exec timeout
        write_frame(
            &mut host,
            &Frame {
                id: 6,
                message: Message::Exec {
                    cmd: "/nonexistent/uggla/binary".into(),
                    args: vec![],
                    env: BTreeMap::new(),
                    cwd: None,
                    timeout_ms: 500,
                    stdin: None,
                },
            },
        )
        .await
        .unwrap();
        let _ = read_frame(&mut host).await.unwrap(); // telemetry
        let r6 = read_frame(&mut host).await.unwrap();
        assert!(matches!(
            r6.message,
            Message::Error {
                code: ProtocolErrorCode::Io,
                ..
            }
        ));

        write_frame(
            &mut host,
            &Frame {
                id: 7,
                message: Message::Exec {
                    cmd: "sleep".into(),
                    args: vec!["1".into()],
                    env: BTreeMap::new(),
                    cwd: None,
                    timeout_ms: 20,
                    stdin: None,
                },
            },
        )
        .await
        .unwrap();
        let _ = read_frame(&mut host).await.unwrap(); // telemetry
        let r7 = read_frame(&mut host).await.unwrap();
        assert!(matches!(
            r7.message,
            Message::Error {
                code: ProtocolErrorCode::Timeout,
                ..
            }
        ));

        // Unexpected message -> ProtocolMismatch
        write_frame(
            &mut host,
            &Frame {
                id: 8,
                message: Message::HelloAck { proto_version: 1 },
            },
        )
        .await
        .unwrap();
        let r8 = read_frame(&mut host).await.unwrap();
        assert!(matches!(
            r8.message,
            Message::Error {
                code: ProtocolErrorCode::ProtocolMismatch,
                ..
            }
        ));

        // Put/Get error paths
        write_frame(
            &mut host,
            &Frame {
                id: 9,
                message: Message::GetFile {
                    path: "missing.txt".into(),
                    offset: 0,
                    max_bytes: 10,
                },
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            read_frame(&mut host).await.unwrap().message,
            Message::Error {
                code: ProtocolErrorCode::Io,
                ..
            }
        ));

        // PutFile bad path error + symlink escape check
        write_frame(
            &mut host,
            &Frame {
                id: 10,
                message: Message::PutFile {
                    path: "../escape.txt".into(),
                    offset: 0,
                    data: b"x".to_vec(),
                    eof: true,
                },
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            read_frame(&mut host).await.unwrap().message,
            Message::Error {
                code: ProtocolErrorCode::PathEscape,
                ..
            }
        ));

        #[cfg(unix)]
        {
            let outside = dir_path.join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            let link_in_ws = ws.join("escape_dir");
            std::os::unix::fs::symlink(&outside, &link_in_ws).unwrap();
            write_frame(
                &mut host,
                &Frame {
                    id: 11,
                    message: Message::PutFile {
                        path: "escape_dir/pwn.txt".into(),
                        offset: 0,
                        data: b"x".to_vec(),
                        eof: true,
                    },
                },
            )
            .await
            .unwrap();
            assert!(matches!(
                read_frame(&mut host).await.unwrap().message,
                Message::Error {
                    code: ProtocolErrorCode::PathEscape,
                    ..
                }
            ));
        }

        // Stdout & stderr truncation (> MAX_EXEC_OUTPUT_BYTES = 1 MiB)
        write_frame(
            &mut host,
            &Frame {
                id: 12,
                message: Message::Exec {
                    cmd: "sh".into(),
                    args: vec![
                        "-c".into(),
                        "head -c 1048600 /dev/zero; head -c 1048600 /dev/zero >&2".into(),
                    ],
                    env: BTreeMap::new(),
                    cwd: None,
                    timeout_ms: 5000,
                    stdin: None,
                },
            },
        )
        .await
        .unwrap();
        let _ = read_frame(&mut host).await.unwrap(); // telemetry
        let r12 = read_frame(&mut host).await.unwrap();
        assert!(matches!(
            r12.message,
            Message::ExecResult(ref er)
                if er.truncated
                    && er.stdout.len() == MAX_EXEC_OUTPUT_BYTES
                    && er.stderr.len() == MAX_EXEC_OUTPUT_BYTES
        ));

        // Clean EOF closes guest cleanly
        drop(host);
        guest_task.await.unwrap().unwrap();

        // Bad HelloAck version rejected
        let (g_side, mut h_side) = tokio::io::duplex(4096);
        let cfg2 = GuestConfig {
            sandbox_id: SandboxId::new(),
            start_token: [0x11; 32],
            channel_socket: dir_path.join("unused"),
            workspace_root: ws,
        };
        let t = tokio::spawn(async move { serve_channel(g_side, cfg2).await });
        let h2 = read_frame(&mut h_side).await.unwrap();
        write_frame(
            &mut h_side,
            &Frame {
                id: h2.id,
                message: Message::HelloAck { proto_version: 99 },
            },
        )
        .await
        .unwrap();
        assert!(matches!(t.await.unwrap(), Err(GuestError::Protocol(_))));
        let _ = std::fs::remove_dir_all(&dir_path);
    }
}

#[cfg(test)]
mod desktop_channel_tests {
    use super::*;
    use crate::desktop::fake::{FakeCapture, screen};

    async fn handshake(host: &mut tokio::io::DuplexStream) {
        let hello = read_frame(host).await.unwrap();
        write_frame(
            host,
            &Frame {
                id: hello.id,
                message: Message::HelloAck {
                    proto_version: PROTO_VERSION,
                },
            },
        )
        .await
        .unwrap();
    }

    async fn ask(host: &mut tokio::io::DuplexStream, id: u64, force: bool) -> Message {
        write_frame(
            host,
            &Frame {
                id,
                message: Message::DesktopScreenshot { force },
            },
        )
        .await
        .unwrap();
        let reply = read_frame(host).await.unwrap();
        assert_eq!(reply.id, id);
        reply.message
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_long_command_holds_nothing_up_and_stops_with_its_children() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = GuestConfig {
            sandbox_id: SandboxId::new(),
            start_token: [3; 32],
            channel_socket: dir.path().join("unused.sock"),
            workspace_root: dir.path().to_path_buf(),
        };
        let (mut host, guest) = tokio::io::duplex(1 << 20);
        tokio::spawn(serve_channel_with_desktop(
            guest,
            cfg,
            browser::BrowserEngine::TestDouble,
            desktop::Desktop::none(),
        ));
        handshake(&mut host).await;
        let script = "echo up > up; sh -c 'sleep 2; echo late > late' & wait";
        let ask = |id, message| Frame { id, message };
        let exec = Message::Exec {
            cmd: "sh".into(),
            args: vec!["-c".into(), script.into()],
            env: BTreeMap::new(),
            cwd: None,
            timeout_ms: 60_000,
            stdin: None,
        };
        write_frame(&mut host, &ask(1, exec)).await.unwrap();
        while !dir.path().join("up").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        write_frame(&mut host, &ask(2, Message::Health))
            .await
            .unwrap();
        assert_eq!(read_frame(&mut host).await.unwrap().id, 2);

        write_frame(&mut host, &ask(3, Message::Cancel { call: 1 }))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(2_500)).await;
        assert!(!dir.path().join("late").exists(), "its child went on");
        // Neither the command nor the cancel is answered.
        write_frame(&mut host, &ask(4, Message::Health))
            .await
            .unwrap();
        assert_eq!(read_frame(&mut host).await.unwrap().id, 4);
    }

    /// A program that does not stop when asked is stopped anyway.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_cancelled_command_is_asked_to_end_and_then_made_to() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = GuestConfig {
            sandbox_id: SandboxId::new(),
            start_token: [3; 32],
            channel_socket: dir.path().join("unused.sock"),
            workspace_root: dir.path().to_path_buf(),
        };
        let (mut host, guest) = tokio::io::duplex(1 << 20);
        tokio::spawn(serve_channel_with_desktop(
            guest,
            cfg,
            browser::BrowserEngine::TestDouble,
            desktop::Desktop::none(),
        ));
        handshake(&mut host).await;
        // One child cleans up when it is asked to end (away from the output, which nobody reads
        // any more). The other ignores that and ticks on.
        let script = "sh -c 'trap \"echo bye > bye; exit\" TERM; echo > a; while :; do sleep 0.05; done' > /dev/null 2>&1 &\n\
                      sh -c 'trap \"\" TERM; echo > b; while :; do echo x >> ticks; sleep 0.05; done' &\n\
                      wait";
        let exec = Message::Exec {
            cmd: "sh".into(),
            args: vec!["-c".into(), script.into()],
            env: BTreeMap::new(),
            cwd: None,
            timeout_ms: 60_000,
            stdin: None,
        };
        let at = |name: &str| dir.path().join(name);
        write_frame(
            &mut host,
            &Frame {
                id: 1,
                message: exec,
            },
        )
        .await
        .unwrap();
        while !(at("a").exists() && at("ticks").exists()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let cancel = Message::Cancel { call: 1 };
        write_frame(
            &mut host,
            &Frame {
                id: 2,
                message: cancel,
            },
        )
        .await
        .unwrap();
        tokio::time::sleep(STOP_GRACE + Duration::from_secs(1)).await;
        assert!(at("bye").exists(), "it was not asked first");
        let ticks = || std::fs::metadata(at("ticks")).unwrap().len();
        let before = ticks();
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(ticks(), before, "the stubborn one went on");
    }

    #[tokio::test]
    async fn a_refused_secret_is_an_answer_and_the_page_stays() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = GuestConfig {
            sandbox_id: SandboxId::new(),
            start_token: [3; 32],
            channel_socket: dir.path().join("unused.sock"),
            workspace_root: dir.path().to_path_buf(),
        };
        let (mut host, guest) = tokio::io::duplex(1 << 20);
        tokio::spawn(serve_channel_with_desktop(
            guest,
            cfg,
            browser::BrowserEngine::TestDouble,
            desktop::Desktop::none(),
        ));
        handshake(&mut host).await;
        let origin = Message::CdpSetOrigin {
            page_id: "page-1".into(),
            origin: "https://login.test".into(),
        };
        send(&mut host, 1, origin).await;
        // No such field was ever shown.
        let fill = Message::FillSecret {
            element_ref: uggla_sandbox::cdp::ElementRef {
                page_id: "page-1".into(),
                frame_id: "main-frame".into(),
                backend_node_id: 7,
                snapshot_version: 1,
                role: "textbox".into(),
                name: "Username".into(),
            },
            bound_origin: "https://login.test".into(),
            nonce: [1; 16],
            secret_utf8: uggla_sandbox::protocol::RedactedFillBytes::from_vec(b"hunter2".to_vec()),
            any_field: false,
        };
        match send(&mut host, 2, fill).await {
            Message::FillSecretResult { ok: false, status } => {
                assert!(
                    !status.is_empty() && !status.contains("hunter2"),
                    "{status}"
                );
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(matches!(
            send(&mut host, 3, Message::Health).await,
            Message::HealthResult(_)
        ));
    }

    #[tokio::test]
    async fn the_guest_answers_desktop_screenshots_from_memory() {
        let ws = tempfile::tempdir().unwrap();
        let cfg = GuestConfig {
            sandbox_id: SandboxId::new(),
            start_token: [0x22; 32],
            channel_socket: ws.path().join("unused.sock"),
            workspace_root: ws.path().join("workspace"),
        };
        let workspace = cfg.workspace_root.clone();
        std::fs::create_dir_all(&workspace).unwrap();
        let (guest, mut host) = tokio::io::duplex(1 << 20);
        let desktop = desktop::Desktop::new(
            desktop::DesktopFrames::new(Box::new(FakeCapture(vec![
                None,
                Some(screen(5)),
                Some(screen(5)),
            ]))),
            crate::desktop_input::DesktopInput::none(),
        );
        let task = tokio::spawn(serve_channel_with_desktop(
            guest,
            cfg,
            browser::BrowserEngine::TestDouble,
            desktop,
        ));
        handshake(&mut host).await;

        assert!(matches!(
            ask(&mut host, 1, false).await,
            Message::DesktopScreenshotResult {
                running: false,
                changed: false,
                ..
            }
        ));
        match ask(&mut host, 2, false).await {
            Message::DesktopScreenshotResult {
                running: true,
                changed: true,
                width: 64,
                height: 40,
                jpeg,
            } => assert_eq!(&jpeg.as_slice()[..2], &[0xFF, 0xD8]),
            other => panic!("expected a JPEG frame, got {other:?}"),
        }
        match ask(&mut host, 3, false).await {
            Message::DesktopScreenshotResult {
                running: true,
                changed: false,
                jpeg,
                ..
            } => assert!(jpeg.as_slice().is_empty()),
            other => panic!("expected an unchanged screen, got {other:?}"),
        }
        assert!(matches!(
            ask(&mut host, 4, true).await,
            Message::DesktopScreenshotResult { changed: true, .. }
        ));

        // Frames are never written anywhere the bot or a later run could find them.
        let left: Vec<_> = std::fs::read_dir(&workspace).unwrap().collect();
        assert!(left.is_empty(), "frames reached the workspace: {left:?}");

        drop(host);
        task.await.unwrap().unwrap();
    }

    async fn send(host: &mut tokio::io::DuplexStream, id: u64, message: Message) -> Message {
        write_frame(host, &Frame { id, message }).await.unwrap();
        let reply = read_frame(host).await.unwrap();
        assert_eq!(reply.id, id);
        reply.message
    }

    #[tokio::test]
    async fn the_guest_applies_desktop_input_and_releases_held_keys() {
        use crate::desktop_input::fake::{Event, FakeInput};
        let ws = tempfile::tempdir().unwrap();
        let cfg = GuestConfig {
            sandbox_id: SandboxId::new(),
            start_token: [0x23; 32],
            channel_socket: ws.path().join("unused.sock"),
            workspace_root: ws.path().join("workspace"),
        };
        let (guest, mut host) = tokio::io::duplex(1 << 20);
        let (sink, events) = FakeInput::new();
        let desktop = desktop::Desktop::new(
            desktop::DesktopFrames::none(),
            crate::desktop_input::DesktopInput::new(Box::new(sink)),
        );
        let task = tokio::spawn(serve_channel_with_desktop(
            guest,
            cfg,
            browser::BrowserEngine::TestDouble,
            desktop,
        ));
        handshake(&mut host).await;

        let steps = [
            Message::DesktopInputPointer {
                x: 4000,
                y: 300,
                button: 2,
            },
            Message::DesktopInputKey {
                key: "Control".into(),
                pressed: true,
            },
            Message::DesktopInputScroll { dx: 0, dy: -100 },
            Message::DesktopInputRelease,
        ];
        for (i, step) in steps.into_iter().enumerate() {
            let reply = send(&mut host, 10 + i as u64, step).await;
            assert_eq!(reply, Message::DesktopInputAck);
        }
        assert_eq!(
            *events.lock().unwrap(),
            vec![
                Event::Motion(1279, 300),
                Event::Button(3, true),
                Event::Button(3, false),
                Event::Key(37, true),
                Event::Button(4, true),
                Event::Button(4, false),
                Event::Key(37, false),
            ]
        );

        // An unknown key is an error that does not repeat the key.
        match send(
            &mut host,
            20,
            Message::DesktopInputKey {
                key: "Unidentified".into(),
                pressed: true,
            },
        )
        .await
        {
            Message::Error { message, .. } => assert!(!message.contains("Unidentified")),
            other => panic!("expected an error, got {other:?}"),
        }

        drop(host);
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_guest_without_a_desktop_refuses_desktop_input() {
        let ws = tempfile::tempdir().unwrap();
        let cfg = GuestConfig {
            sandbox_id: SandboxId::new(),
            start_token: [0x24; 32],
            channel_socket: ws.path().join("unused.sock"),
            workspace_root: ws.path().join("workspace"),
        };
        let (guest, mut host) = tokio::io::duplex(1 << 20);
        let task = tokio::spawn(serve_channel(guest, cfg));
        handshake(&mut host).await;
        assert!(matches!(
            send(
                &mut host,
                1,
                Message::DesktopInputPointer {
                    x: 1,
                    y: 1,
                    button: 0
                }
            )
            .await,
            Message::Error { .. }
        ));
        // Releasing with nothing held is fine, so hand back never fails on a guest like this.
        assert_eq!(
            send(&mut host, 2, Message::DesktopInputRelease).await,
            Message::DesktopInputAck
        );
        drop(host);
        task.await.unwrap().unwrap();
    }
}

#[cfg(all(test, unix))]
mod channel_endpoint_tests {
    use super::*;
    use tokio::io::AsyncReadExt as _;

    #[test]
    fn a_path_is_a_unix_endpoint() {
        let ep: ChannelEndpoint = PathBuf::from("/run/x.sock").into();
        assert_eq!(ep, ChannelEndpoint::Unix(PathBuf::from("/run/x.sock")));
    }

    #[tokio::test]
    async fn connect_channel_dials_a_unix_socket() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("c.sock");
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut b = [0u8; 2];
            s.read_exact(&mut b).await.unwrap();
            b
        });
        let mut c = connect_channel(&ChannelEndpoint::Unix(sock)).await.unwrap();
        c.write_all(b"hi").await.unwrap();
        assert_eq!(&server.await.unwrap(), b"hi");
    }
}
