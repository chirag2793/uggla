use std::collections::BTreeMap;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream};
#[cfg(unix)]
use tokio::net::UnixListener;
use tokio::sync::{Mutex, mpsc};
use uggla_core::SandboxId;

use crate::calls::Calls;
use crate::driver::DriverError;
use crate::egress::{self, DnsResolver, EgressPolicyConfig};
use crate::protocol::{
    ExecResult, Frame, HealthResult, Message, PROTO_VERSION, ProtocolErrorCode, TelemetrySpan,
    read_frame, verify_hello_mac, write_frame,
};

/// A connection from the guest, whatever carries it.
pub trait ChannelIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ChannelIo for T {}

/// A guest connection, boxed.
pub type BoxedChannel = Box<dyn ChannelIo>;

/// Where guest connections come from: a Unix socket on Linux, the container's attach stream on
/// Windows. Everything after `accept` (the Hello MAC, frame limits, egress policy) is the same.
#[async_trait]
pub trait ChannelAcceptor: Send + Sync {
    async fn accept(&self) -> std::io::Result<BoxedChannel>;
}

#[cfg(unix)]
struct UnixAcceptor(UnixListener);

#[cfg(unix)]
#[async_trait]
impl ChannelAcceptor for UnixAcceptor {
    async fn accept(&self) -> std::io::Result<BoxedChannel> {
        let (stream, _) = self.0.accept().await?;
        Ok(Box::new(stream))
    }
}

/// Connections the guest opens through a [`crate::mux::Mux`] carrier.
pub struct MuxAcceptor(Mutex<mpsc::Receiver<DuplexStream>>);

impl MuxAcceptor {
    #[must_use]
    pub fn new(incoming: mpsc::Receiver<DuplexStream>) -> Self {
        Self(Mutex::new(incoming))
    }
}

#[async_trait]
impl ChannelAcceptor for MuxAcceptor {
    async fn accept(&self) -> std::io::Result<BoxedChannel> {
        match self.0.lock().await.recv().await {
            Some(stream) => Ok(Box::new(stream)),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "the channel to the bot computer closed",
            )),
        }
    }
}

/// Host-side listener that waits for a guest `sandboxd` to dial outward and present a valid
/// HMAC-authenticated `Hello`.
pub struct HostChannelListener {
    listener: Box<dyn ChannelAcceptor>,
    sandbox_id: SandboxId,
    start_token: [u8; 32],
}

impl HostChannelListener {
    /// Listens on `acceptor` instead of a Unix socket.
    #[must_use]
    pub fn from_acceptor(
        acceptor: Box<dyn ChannelAcceptor>,
        sandbox_id: SandboxId,
        start_token: [u8; 32],
    ) -> Self {
        Self {
            listener: acceptor,
            sandbox_id,
            start_token,
        }
    }

    #[cfg(unix)]
    pub async fn bind(
        socket_path: &Path,
        sandbox_id: SandboxId,
        start_token: [u8; 32],
    ) -> Result<Self, DriverError> {
        if let Some(parent) = socket_path.parent() {
            fs::create_dir_all(parent).map_err(|e| DriverError::Runtime(e.to_string()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        if socket_path.exists() {
            let _ = fs::remove_file(socket_path);
        }

        let listener =
            UnixListener::bind(socket_path).map_err(|e| DriverError::Runtime(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))
                .map_err(|e| DriverError::Runtime(e.to_string()))?;
        }

        Ok(Self {
            listener: Box::new(UnixAcceptor(listener)),
            sandbox_id,
            start_token,
        })
    }

    pub async fn accept_authenticated(&self) -> Result<HostChannelSession, DriverError> {
        let mut stream = self
            .listener
            .accept()
            .await
            .map_err(|e| DriverError::Runtime(e.to_string()))?;

        let frame = read_frame(&mut stream)
            .await
            .map_err(|_| DriverError::Disconnected)?;

        match frame.message {
            Message::Hello {
                proto_version,
                sandbox_id,
                nonce,
                mac,
            } => {
                if proto_version != PROTO_VERSION {
                    let _ = write_frame(
                        &mut stream,
                        &Frame {
                            id: frame.id,
                            message: Message::Error {
                                code: ProtocolErrorCode::ProtocolMismatch,
                                message: format!("unsupported protocol version {proto_version}"),
                            },
                        },
                    )
                    .await;
                    return Err(DriverError::Protocol {
                        code: ProtocolErrorCode::ProtocolMismatch,
                        message: format!(
                            "unsupported protocol version {proto_version}: the bot computer image \
                             is older than this server (it needs version {PROTO_VERSION}). Rebuild \
                             it with ./scripts/build-guest-image.sh"
                        ),
                    });
                }

                if sandbox_id != self.sandbox_id
                    || !verify_hello_mac(&self.start_token, sandbox_id, &nonce, &mac)
                {
                    let _ = write_frame(
                        &mut stream,
                        &Frame {
                            id: frame.id,
                            message: Message::Error {
                                code: ProtocolErrorCode::Unauthorized,
                                message: "invalid sandbox Hello MAC".into(),
                            },
                        },
                    )
                    .await;
                    return Err(DriverError::Protocol {
                        code: ProtocolErrorCode::Unauthorized,
                        message: "invalid sandbox Hello MAC".into(),
                    });
                }

                write_frame(
                    &mut stream,
                    &Frame {
                        id: frame.id,
                        message: Message::HelloAck {
                            proto_version: PROTO_VERSION,
                        },
                    },
                )
                .await
                .map_err(|_| DriverError::Disconnected)?;

                Ok(HostChannelSession::over(stream, sandbox_id))
            }
            _ => Err(DriverError::Protocol {
                code: ProtocolErrorCode::Unauthorized,
                message: "expected Hello as first guest message".into(),
            }),
        }
    }

    /// Accepts one authenticated guest proxy tunnel connection (`Message::ProxyConnect`)
    /// over the host channel UDS and bridges it exclusively through [`egress::connect_validated`].
    pub async fn accept_proxy_tunnel(
        &self,
        policy: &EgressPolicyConfig,
        resolver: &dyn DnsResolver,
    ) -> Result<(), DriverError> {
        let stream = self
            .listener
            .accept()
            .await
            .map_err(|e| DriverError::Runtime(e.to_string()))?;
        Self::handle_proxy_stream(stream, self.sandbox_id, self.start_token, policy, resolver).await
    }

    /// Serves guest proxy tunnels until the task is aborted, one task per connection.
    ///
    /// A browser opens many connections, so this accepts concurrently, bounded by
    /// `policy.max_concurrent_conns`; extra connections wait for a free slot instead of being
    /// served unbounded. Every tunnel still goes through [`egress::connect_validated`], so the
    /// allow/deny list, private-address block and rebinding checks apply to each one.
    pub async fn serve_proxy_tunnels(
        self,
        policy: std::sync::Arc<std::sync::RwLock<EgressPolicyConfig>>,
        resolver: std::sync::Arc<dyn DnsResolver>,
    ) {
        let max = policy.read().map_or(32, |p| p.max_concurrent_conns.max(1));
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(max));
        loop {
            let Ok(stream) = self.listener.accept().await else {
                break;
            };
            let Ok(permit) = slots.clone().acquire_owned().await else {
                break;
            };
            // The policy is read per connection, so a rule changed through the API applies to the
            // very next tunnel without restarting the computer.
            let current = match policy.read() {
                Ok(p) => p.clone(),
                Err(_) => break,
            };
            let resolver = resolver.clone();
            let (sandbox_id, token) = (self.sandbox_id, self.start_token);
            tokio::spawn(async move {
                let _permit = permit;
                if let Err(err) = Self::handle_proxy_stream(
                    stream,
                    sandbox_id,
                    token,
                    &current,
                    resolver.as_ref(),
                )
                .await
                {
                    tracing::debug!(%sandbox_id, error = %err, "proxy tunnel refused or ended");
                }
            });
        }
    }

    async fn handle_proxy_stream(
        mut stream: BoxedChannel,
        sandbox_id_expected: SandboxId,
        start_token: [u8; 32],
        policy: &EgressPolicyConfig,
        resolver: &dyn DnsResolver,
    ) -> Result<(), DriverError> {
        // A peer that never sends its first frame must not hold a tunnel slot.
        let frame =
            tokio::time::timeout(std::time::Duration::from_secs(10), read_frame(&mut stream))
                .await
                .map_err(|_| DriverError::Disconnected)?
                .map_err(|_| DriverError::Disconnected)?;

        let Message::ProxyConnect {
            proto_version,
            sandbox_id,
            nonce,
            mac,
            target_host,
            target_port,
        } = frame.message
        else {
            return Err(DriverError::Protocol {
                code: ProtocolErrorCode::Unauthorized,
                message: "expected ProxyConnect".into(),
            });
        };

        if proto_version != PROTO_VERSION
            || sandbox_id != sandbox_id_expected
            || !verify_hello_mac(&start_token, sandbox_id, &nonce, &mac)
        {
            let _ = write_frame(
                &mut stream,
                &Frame {
                    id: frame.id,
                    message: Message::ProxyConnectAck {
                        ok: false,
                        error: Some("unauthorized proxy tunnel".into()),
                    },
                },
            )
            .await;
            return Err(DriverError::Protocol {
                code: ProtocolErrorCode::Unauthorized,
                message: "invalid proxy tunnel MAC".into(),
            });
        }

        match egress::connect_validated(sandbox_id, &target_host, target_port, policy, resolver)
            .await
        {
            Ok(mut upstream) => {
                write_frame(
                    &mut stream,
                    &Frame {
                        id: frame.id,
                        message: Message::ProxyConnectAck {
                            ok: true,
                            error: None,
                        },
                    },
                )
                .await
                .map_err(|_| DriverError::Disconnected)?;
                let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
                Ok(())
            }
            Err(err) => {
                let _ = write_frame(
                    &mut stream,
                    &Frame {
                        id: frame.id,
                        message: Message::ProxyConnectAck {
                            ok: false,
                            error: Some(err.to_string()),
                        },
                    },
                )
                .await;
                Err(DriverError::Protocol {
                    code: ProtocolErrorCode::Unauthorized,
                    message: err.to_string(),
                })
            }
        }
    }
}

fn unexpected(message: &Message) -> DriverError {
    DriverError::Protocol {
        code: ProtocolErrorCode::ProtocolMismatch,
        message: format!("unexpected guest response: {message:?}"),
    }
}

/// How much longer than a command's own time limit the host waits for its result.
const EXEC_GRACE: Duration = Duration::from_secs(30);
/// The longest wait for anything else. The guest gives up well before this by itself.
const CALL_LIMIT: Duration = Duration::from_secs(120);

/// Authenticated host↔guest session. Never retries non-idempotent commands after disconnect.
///
/// Calls run at the same time, except that each part of the computer below does one thing after
/// another: a click waits for the page to open, but a screenshot doesn't wait for a command. A
/// call's time limit starts when it is its turn. Once the guest stopped answering, every call
/// says [`DriverError::Disconnected`].
pub struct HostChannelSession {
    calls: Calls,
    /// Held for a whole file, which travels in parts.
    files: Mutex<()>,
    terminal: Mutex<()>,
    browser: Mutex<()>,
    desktop: Mutex<()>,
}

impl HostChannelSession {
    fn over(stream: BoxedChannel, sandbox_id: SandboxId) -> Self {
        Self {
            calls: Calls::over(stream, sandbox_id),
            files: Mutex::default(),
            terminal: Mutex::default(),
            browser: Mutex::default(),
            desktop: Mutex::default(),
        }
    }

    /// False once the guest hung up or stopped answering.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.calls.is_connected()
    }

    async fn ask(&self, message: Message) -> Result<Message, DriverError> {
        self.calls.call(message, CALL_LIMIT).await
    }

    async fn ask_in_turn(
        &self,
        part: &Mutex<()>,
        message: Message,
    ) -> Result<Message, DriverError> {
        let _turn = part.lock().await;
        self.ask(message).await
    }

    pub async fn pty_open(
        &self,
        session_id: uuid::Uuid,
        cols: u16,
        rows: u16,
    ) -> Result<(), DriverError> {
        match self
            .ask_in_turn(
                &self.terminal,
                Message::PtyOpen {
                    session_id,
                    cols,
                    rows,
                },
            )
            .await?
        {
            Message::PtyOpened { .. } => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    /// Writes terminal input and returns whatever output it produced straight away.
    pub async fn pty_input(
        &self,
        session_id: uuid::Uuid,
        data: Vec<u8>,
    ) -> Result<Vec<u8>, DriverError> {
        match self
            .ask_in_turn(&self.terminal, Message::PtyInput { session_id, data })
            .await?
        {
            Message::PtyOutput { data, .. } => Ok(data),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn pty_read(&self, session_id: uuid::Uuid) -> Result<Vec<u8>, DriverError> {
        match self
            .ask_in_turn(&self.terminal, Message::PtyRead { session_id })
            .await?
        {
            Message::PtyOutput { data, .. } => Ok(data),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn pty_close(&self, session_id: uuid::Uuid) -> Result<(), DriverError> {
        self.ask_in_turn(&self.terminal, Message::PtyClose { session_id })
            .await
            .map(|_| ())
    }

    pub async fn exec(
        &self,
        cmd: &str,
        args: &[String],
        env: BTreeMap<String, String>,
        cwd: Option<String>,
        timeout_ms: u64,
        stdin: Option<Vec<u8>>,
    ) -> Result<ExecResult, DriverError> {
        let limit = Duration::from_millis(timeout_ms).saturating_add(EXEC_GRACE);
        let command = Message::Exec {
            cmd: cmd.to_string(),
            args: args.to_vec(),
            env,
            cwd,
            timeout_ms,
            stdin,
        };
        match self.calls.call(command, limit).await? {
            Message::ExecResult(res) => Ok(res),
            other => Err(DriverError::Protocol {
                code: ProtocolErrorCode::ProtocolMismatch,
                message: format!("unexpected Exec response: {other:?}"),
            }),
        }
    }

    pub async fn put_file(&self, rel_path: &str, data: &[u8]) -> Result<(), DriverError> {
        let _turn = self.files.lock().await;
        let mut offset = 0usize;
        loop {
            let end = (offset + crate::protocol::FILE_CHUNK_SIZE).min(data.len());
            let eof = end == data.len();
            let resp = self
                .ask(Message::PutFile {
                    path: rel_path.to_string(),
                    offset: offset as u64,
                    data: data[offset..end].to_vec(),
                    eof,
                })
                .await?;
            if !matches!(resp, Message::PutFileAck) {
                return Err(DriverError::Protocol {
                    code: ProtocolErrorCode::ProtocolMismatch,
                    message: "unexpected PutFileAck".into(),
                });
            }
            if eof {
                return Ok(());
            }
            offset = end;
        }
    }

    pub async fn get_file(&self, rel_path: &str) -> Result<Vec<u8>, DriverError> {
        let _turn = self.files.lock().await;
        let mut out = Vec::new();
        let mut offset = 0u64;
        loop {
            let resp = self
                .ask(Message::GetFile {
                    path: rel_path.to_string(),
                    offset,
                    max_bytes: crate::protocol::FILE_CHUNK_SIZE as u32,
                })
                .await?;
            match resp {
                Message::FileChunk { data, eof, .. } => {
                    offset += data.len() as u64;
                    out.extend_from_slice(&data);
                    if eof {
                        return Ok(out);
                    }
                }
                _ => {
                    return Err(DriverError::Protocol {
                        code: ProtocolErrorCode::ProtocolMismatch,
                        message: "unexpected GetFile response".into(),
                    });
                }
            }
        }
    }

    pub async fn screenshot(&self) -> Result<Vec<u8>, DriverError> {
        match self.ask_in_turn(&self.browser, Message::Screenshot).await? {
            Message::ScreenshotResult { png } => Ok(png),
            _ => Err(DriverError::Protocol {
                code: ProtocolErrorCode::ProtocolMismatch,
                message: "unexpected Screenshot response".into(),
            }),
        }
    }

    /// The whole virtual desktop as a JPEG. Frames stay in memory: they are never written to
    /// disk. With `force` false an unchanged screen comes back as [`DesktopScreen::Unchanged`].
    pub async fn desktop_screenshot(&self, force: bool) -> Result<DesktopScreen, DriverError> {
        match self
            .ask_in_turn(&self.desktop, Message::DesktopScreenshot { force })
            .await?
        {
            Message::DesktopScreenshotResult { running: false, .. } => {
                Ok(DesktopScreen::NotRunning)
            }
            Message::DesktopScreenshotResult { changed: false, .. } => Ok(DesktopScreen::Unchanged),
            Message::DesktopScreenshotResult {
                width,
                height,
                jpeg,
                ..
            } => Ok(DesktopScreen::Frame(DesktopFrame {
                width,
                height,
                jpeg: jpeg.into_vec(),
            })),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn health(&self) -> Result<HealthResult, DriverError> {
        match self.ask(Message::Health).await? {
            Message::HealthResult(h) => Ok(h),
            _ => Err(DriverError::Protocol {
                code: ProtocolErrorCode::ProtocolMismatch,
                message: "unexpected Health response".into(),
            }),
        }
    }

    #[must_use]
    pub fn accepted_telemetry(&self) -> Vec<TelemetrySpan> {
        self.calls.telemetry()
    }

    pub async fn browser_open(
        &self,
        url: &str,
        max_tabs: u32,
    ) -> Result<BrowserOpenOutput, DriverError> {
        match self
            .ask_in_turn(
                &self.browser,
                Message::BrowserOpen {
                    url: url.to_string(),
                    max_tabs,
                },
            )
            .await?
        {
            Message::BrowserOpenResult {
                ok,
                page_id,
                url,
                title,
                message,
            } => Ok(BrowserOpenOutput {
                ok,
                page_id,
                url,
                title,
                message,
            }),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn browser_back(&self) -> Result<BrowserOpenOutput, DriverError> {
        match self
            .ask_in_turn(&self.browser, Message::BrowserBack)
            .await?
        {
            Message::BrowserOpenResult {
                ok,
                page_id,
                url,
                title,
                message,
            } => Ok(BrowserOpenOutput {
                ok,
                page_id,
                url,
                title,
                message,
            }),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn browser_read(
        &self,
        offset: u64,
        limit: u64,
    ) -> Result<BrowserReadOutput, DriverError> {
        match self
            .ask_in_turn(&self.browser, Message::BrowserRead { offset, limit })
            .await?
        {
            Message::BrowserReadResult {
                ok,
                text,
                total_chars,
                next_offset,
                message,
            } => Ok(BrowserReadOutput {
                ok,
                text,
                total_chars,
                next_offset,
                message,
            }),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn browser_snapshot(
        &self,
        page_id: &str,
    ) -> Result<crate::cdp::AxSnapshot, DriverError> {
        match self
            .ask_in_turn(
                &self.browser,
                Message::CdpSnapshot {
                    page_id: page_id.to_string(),
                    raw_cdp_ax_json: Vec::new(),
                },
            )
            .await?
        {
            Message::CdpSnapshotResult(snap) => Ok(snap),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn browser_act(
        &self,
        element_ref: crate::cdp::ElementRef,
        action: crate::cdp::CdpActionKind,
    ) -> Result<String, DriverError> {
        self.act_reply(Message::CdpAct {
            element_ref,
            action,
        })
        .await
    }

    /// [`Self::browser_act`] with a cap on the guest's wait for the element to be ready.
    pub async fn browser_act_within(
        &self,
        element_ref: crate::cdp::ElementRef,
        action: crate::cdp::CdpActionKind,
        wait_ms: Option<u32>,
    ) -> Result<String, DriverError> {
        self.act_reply(Message::CdpActWithin {
            element_ref,
            action,
            wait_ms,
        })
        .await
    }

    /// Reads the page's problem log. See [`Message::BrowserLogs`].
    pub async fn browser_logs(
        &self,
        since: u64,
        max: u32,
        min_level: crate::browser_logs::BrowserLogLevel,
    ) -> Result<crate::browser_logs::BrowserLogsOutput, DriverError> {
        match self
            .ask_in_turn(
                &self.browser,
                Message::BrowserLogs {
                    since,
                    max,
                    min_level,
                },
            )
            .await?
        {
            Message::BrowserLogsResult(out) => Ok(out),
            other => Err(unexpected(&other)),
        }
    }

    /// Runs one QA browser tool. See [`Message::BrowserQa`].
    pub async fn browser_qa(
        &self,
        op: crate::browser_qa::BrowserQaOp,
    ) -> Result<crate::browser_qa::BrowserQaOutput, DriverError> {
        match self
            .ask_in_turn(&self.browser, Message::BrowserQa { op })
            .await?
        {
            Message::BrowserQaResult(out) => Ok(out),
            other => Err(unexpected(&other)),
        }
    }

    async fn act_reply(&self, request: Message) -> Result<String, DriverError> {
        match self.ask_in_turn(&self.browser, request).await? {
            Message::CdpActResult { ok, message } => {
                if ok {
                    Ok(message)
                } else {
                    Err(DriverError::Protocol {
                        code: ProtocolErrorCode::ProtocolMismatch,
                        message,
                    })
                }
            }
            other => Err(unexpected(&other)),
        }
    }

    /// Mouse input on the whole desktop (take control). See [`Message::DesktopInputPointer`].
    pub async fn desktop_input_pointer(
        &self,
        x: u32,
        y: u32,
        button: u8,
    ) -> Result<(), DriverError> {
        self.desktop_input(Message::DesktopInputPointer { x, y, button })
            .await
    }

    pub async fn desktop_input_key(&self, key: &str, pressed: bool) -> Result<(), DriverError> {
        self.desktop_input(Message::DesktopInputKey {
            key: key.to_string(),
            pressed,
        })
        .await
    }

    pub async fn desktop_input_scroll(&self, dx: i32, dy: i32) -> Result<(), DriverError> {
        self.desktop_input(Message::DesktopInputScroll { dx, dy })
            .await
    }

    /// Lets go of every key and button still held on the desktop.
    pub async fn desktop_input_release(&self) -> Result<(), DriverError> {
        self.desktop_input(Message::DesktopInputRelease).await
    }

    async fn desktop_input(&self, msg: Message) -> Result<(), DriverError> {
        match self.ask_in_turn(&self.desktop, msg).await? {
            Message::DesktopInputAck => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn browser_input_pointer(
        &self,
        x: u32,
        y: u32,
        button: u8,
    ) -> Result<(), DriverError> {
        match self
            .ask_in_turn(&self.browser, Message::BrowserInputPointer { x, y, button })
            .await?
        {
            Message::BrowserInputAck => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn browser_input_key(&self, key: &str, pressed: bool) -> Result<(), DriverError> {
        match self
            .ask_in_turn(
                &self.browser,
                Message::BrowserInputKey {
                    key: key.to_string(),
                    pressed,
                },
            )
            .await?
        {
            Message::BrowserInputAck => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn browser_input_scroll(&self, dx: i32, dy: i32) -> Result<(), DriverError> {
        match self
            .ask_in_turn(&self.browser, Message::BrowserInputScroll { dx, dy })
            .await?
        {
            Message::BrowserInputAck => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn profile_seal(&self) -> Result<Vec<u8>, DriverError> {
        match self
            .ask_in_turn(&self.browser, Message::ProfileSeal)
            .await?
        {
            Message::ProfileSealedResult { archive_bytes } => Ok(archive_bytes),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn profile_restore(&self, archive_bytes: Vec<u8>) -> Result<(), DriverError> {
        match self
            .ask_in_turn(&self.browser, Message::ProfileRestore { archive_bytes })
            .await?
        {
            Message::ProfileRestoreAck => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn fill_secret(
        &self,
        element_ref: crate::cdp::ElementRef,
        bound_origin: String,
        nonce: [u8; 16],
        secret_bytes: Vec<u8>,
        any_field: bool,
    ) -> Result<(bool, String), DriverError> {
        match self
            .ask_in_turn(
                &self.browser,
                Message::FillSecret {
                    element_ref,
                    bound_origin,
                    nonce,
                    secret_utf8: crate::protocol::RedactedFillBytes::from_vec(secret_bytes),
                    any_field,
                },
            )
            .await?
        {
            Message::FillSecretResult { ok, status } => Ok((ok, status)),
            other => Err(unexpected(&other)),
        }
    }
}

pub use crate::browser_output::{BrowserOpenOutput, BrowserReadOutput};

pub use crate::stream::{DesktopFrame, DesktopScreen};

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::protocol::compute_hello_mac;
    use tokio::net::UnixStream;

    #[tokio::test]
    async fn accept_rejects_bad_handshakes_and_handles_protocol_errors() {
        let dir = tempfile::TempDir::new().unwrap();
        let dir_path = dir.path().to_path_buf();
        let sock = dir_path.join("sub/host.sock");
        let sbx = SandboxId::new();
        let token = [0x44u8; 32];
        let _first_listener = HostChannelListener::bind(&sock, sbx, token).await.unwrap();

        // Rebind on existing socket cleans up stale socket file cleanly
        let listener = HostChannelListener::bind(&sock, sbx, token).await.unwrap();

        // 1. First message not Hello -> Unauthorized
        let sock_c = sock.clone();
        let cli = tokio::spawn(async move {
            let mut st = UnixStream::connect(&sock_c).await.unwrap();
            write_frame(
                &mut st,
                &Frame {
                    id: 0,
                    message: Message::Health,
                },
            )
            .await
            .unwrap();
        });
        let err = listener.accept_authenticated().await.err().unwrap();
        assert_eq!(err.code(), Some(ProtocolErrorCode::Unauthorized));
        cli.await.unwrap();

        // 2. Wrong PROTO_VERSION -> ProtocolMismatch
        let sock_c = sock.clone();
        let cli = tokio::spawn(async move {
            let mut st = UnixStream::connect(&sock_c).await.unwrap();
            write_frame(
                &mut st,
                &Frame {
                    id: 0,
                    message: Message::Hello {
                        proto_version: 999,
                        sandbox_id: sbx,
                        nonce: [0; 16],
                        mac: [0; 32],
                    },
                },
            )
            .await
            .unwrap();
            let _ = read_frame(&mut st).await;
        });
        let err = listener.accept_authenticated().await.err().unwrap();
        assert_eq!(err.code(), Some(ProtocolErrorCode::ProtocolMismatch));
        cli.await.unwrap();

        // 3. Wrong MAC -> Unauthorized
        let sock_c = sock.clone();
        let cli = tokio::spawn(async move {
            let mut st = UnixStream::connect(&sock_c).await.unwrap();
            write_frame(
                &mut st,
                &Frame {
                    id: 0,
                    message: Message::Hello {
                        proto_version: PROTO_VERSION,
                        sandbox_id: sbx,
                        nonce: [1; 16],
                        mac: [0; 32],
                    },
                },
            )
            .await
            .unwrap();
            let _ = read_frame(&mut st).await;
        });
        let err = listener.accept_authenticated().await.err().unwrap();
        assert_eq!(err.code(), Some(ProtocolErrorCode::Unauthorized));
        cli.await.unwrap();

        // 4. Valid handshake, then telemetry + mismatched id + Error + multi-chunk put/get
        let sock_c = sock.clone();
        let cli = tokio::spawn(async move {
            let mut st = UnixStream::connect(&sock_c).await.unwrap();
            let nonce = [7u8; 16];
            let mac = compute_hello_mac(&token, sbx, &nonce);
            write_frame(
                &mut st,
                &Frame {
                    id: 0,
                    message: Message::Hello {
                        proto_version: PROTO_VERSION,
                        sandbox_id: sbx,
                        nonce,
                        mac,
                    },
                },
            )
            .await
            .unwrap();
            let ack = read_frame(&mut st).await.unwrap();
            assert!(matches!(ack.message, Message::HelloAck { .. }));

            // Handle PutFile (2 chunks)
            for expected_eof in [false, true] {
                let req = read_frame(&mut st).await.unwrap();
                assert!(matches!(req.message, Message::PutFile { eof, .. } if eof == expected_eof));
                write_frame(
                    &mut st,
                    &Frame {
                        id: req.id,
                        message: Message::PutFileAck,
                    },
                )
                .await
                .unwrap();
            }

            // Handle GetFile (2 chunks)
            let req = read_frame(&mut st).await.unwrap();
            write_frame(
                &mut st,
                &Frame {
                    id: req.id,
                    message: Message::FileChunk {
                        offset: 0,
                        data: vec![1, 2],
                        eof: false,
                    },
                },
            )
            .await
            .unwrap();
            let req = read_frame(&mut st).await.unwrap();
            write_frame(
                &mut st,
                &Frame {
                    id: req.id,
                    message: Message::FileChunk {
                        offset: 2,
                        data: vec![3],
                        eof: true,
                    },
                },
            )
            .await
            .unwrap();

            // Telemetry + ExecResult
            let req = read_frame(&mut st).await.unwrap();
            let mut attrs = BTreeMap::new();
            attrs.insert("sandbox.op".into(), "exec".into());
            write_frame(
                &mut st,
                &Frame {
                    id: 0,
                    message: Message::Telemetry {
                        spans: vec![TelemetrySpan {
                            name: "sandbox.exec".into(),
                            start_unix_ms: 1,
                            end_unix_ms: 2,
                            attrs,
                        }],
                    },
                },
            )
            .await
            .unwrap();
            write_frame(
                &mut st,
                &Frame {
                    id: req.id,
                    message: Message::ExecResult(ExecResult {
                        exit_code: 0,
                        stdout: b"ok".to_vec(),
                        stderr: vec![],
                        truncated: false,
                    }),
                },
            )
            .await
            .unwrap();

            // Screenshot & Health & Error & Wrong ID
            let req = read_frame(&mut st).await.unwrap();
            write_frame(
                &mut st,
                &Frame {
                    id: req.id,
                    message: Message::ScreenshotResult { png: vec![9] },
                },
            )
            .await
            .unwrap();

            let req = read_frame(&mut st).await.unwrap();
            write_frame(
                &mut st,
                &Frame {
                    id: req.id,
                    message: Message::HealthResult(HealthResult {
                        uptime_secs: 1,
                        load_avg_1m: 0.1,
                        disk_free_bytes: 100,
                    }),
                },
            )
            .await
            .unwrap();

            let req = read_frame(&mut st).await.unwrap();
            write_frame(
                &mut st,
                &Frame {
                    id: req.id,
                    message: Message::Error {
                        code: ProtocolErrorCode::Timeout,
                        message: "timed out".into(),
                    },
                },
            )
            .await
            .unwrap();

            let req = read_frame(&mut st).await.unwrap();
            write_frame(
                &mut st,
                &Frame {
                    id: req.id + 99,
                    message: Message::HealthResult(HealthResult {
                        uptime_secs: 0,
                        load_avg_1m: 0.0,
                        disk_free_bytes: 0,
                    }),
                },
            )
            .await
            .unwrap();
        });

        let sess = listener.accept_authenticated().await.unwrap();
        let big = vec![0xAAu8; crate::protocol::FILE_CHUNK_SIZE + 10];
        sess.put_file("big.bin", &big).await.unwrap();
        assert_eq!(sess.get_file("f.bin").await.unwrap(), vec![1, 2, 3]);
        let ex = sess
            .exec("echo", &[], BTreeMap::new(), None, 1000, None)
            .await
            .unwrap();
        assert_eq!(ex.exit_code, 0);
        assert_eq!(sess.accepted_telemetry().len(), 1);
        assert_eq!(sess.screenshot().await.unwrap(), vec![9]);
        assert_eq!(sess.health().await.unwrap().uptime_secs, 1);

        let err = sess.health().await.unwrap_err();
        assert_eq!(err.code(), Some(ProtocolErrorCode::Timeout));

        let mismatch = sess.health().await.unwrap_err();
        assert_eq!(mismatch.code(), Some(ProtocolErrorCode::ProtocolMismatch));
        cli.await.unwrap();

        // 5. Disconnect before Hello & unexpected response variants on every RPC method
        let sock_c = sock.clone();
        let cli_drop = tokio::spawn(async move {
            let st = UnixStream::connect(&sock_c).await.unwrap();
            drop(st);
        });
        assert!(matches!(
            listener.accept_authenticated().await,
            Err(DriverError::Disconnected)
        ));
        cli_drop.await.unwrap();

        let sock_c = sock.clone();
        let cli_unexpected = tokio::spawn(async move {
            let mut st = UnixStream::connect(&sock_c).await.unwrap();
            let nonce = [8u8; 16];
            let mac = compute_hello_mac(&token, sbx, &nonce);
            write_frame(
                &mut st,
                &Frame {
                    id: 0,
                    message: Message::Hello {
                        proto_version: PROTO_VERSION,
                        sandbox_id: sbx,
                        nonce,
                        mac,
                    },
                },
            )
            .await
            .unwrap();
            let _ = read_frame(&mut st).await.unwrap();
            // Send wrong response kind 5 times (HealthAck / PutFileAck etc.), then drop
            for idx in 0..5 {
                let req = read_frame(&mut st).await.unwrap();
                let wrong = if idx == 1 {
                    Message::HelloAck { proto_version: 1 }
                } else {
                    Message::PutFileAck
                };
                write_frame(
                    &mut st,
                    &Frame {
                        id: req.id,
                        message: wrong,
                    },
                )
                .await
                .unwrap();
            }
            drop(st);
        });
        let s2 = listener.accept_authenticated().await.unwrap();
        assert_eq!(
            s2.exec("x", &[], BTreeMap::new(), None, 10, None)
                .await
                .unwrap_err()
                .code(),
            Some(ProtocolErrorCode::ProtocolMismatch)
        );
        assert_eq!(
            s2.put_file("a", b"b").await.unwrap_err().code(),
            Some(ProtocolErrorCode::ProtocolMismatch)
        );
        assert_eq!(
            s2.get_file("a").await.unwrap_err().code(),
            Some(ProtocolErrorCode::ProtocolMismatch)
        );
        assert_eq!(
            s2.screenshot().await.unwrap_err().code(),
            Some(ProtocolErrorCode::ProtocolMismatch)
        );
        assert_eq!(
            s2.health().await.unwrap_err().code(),
            Some(ProtocolErrorCode::ProtocolMismatch)
        );
        assert!(matches!(
            s2.health().await.unwrap_err(),
            DriverError::Disconnected
        ));
        cli_unexpected.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir_path);
    }
}
