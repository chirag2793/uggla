use std::collections::BTreeMap;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
#[cfg(unix)]
use tokio::net::UnixListener;
use tokio::sync::{Mutex, mpsc};
use uggla_core::SandboxId;

use crate::driver::DriverError;
use crate::egress::{self, DnsResolver, EgressPolicyConfig};
use crate::protocol::{
    ExecResult, Frame, HealthResult, MAX_FRAME_BYTES, Message, PROTO_VERSION, ProtocolErrorCode,
    TelemetrySpan, decode_frame_bytes, encode_frame, read_frame, verify_hello_mac, write_frame,
};
use crate::telemetry::{TelemetryConfig, TelemetryScrubber};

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

                Ok(HostChannelSession {
                    stream,
                    sandbox_id,
                    next_id: AtomicU64::new(1),
                    scrubber: TelemetryScrubber::new(TelemetryConfig::default()),
                    accepted_telemetry: Vec::new(),
                    inbox: Vec::new(),
                    unanswered: None,
                    broken: false,
                })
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
/// How long the next call waits for the answer to one that was given up on, such as a command
/// whose run was stopped. After that the computer counts as gone, and is started again.
const LEFTOVER_LIMIT: Duration = Duration::from_secs(30);

/// The most recent spans kept from one guest, which may send any number.
const MAX_TELEMETRY: usize = 256;

/// Authenticated host↔guest session. Never retries non-idempotent commands after disconnect.
///
/// A call may be dropped at any point. The next one first reads the answer the dropped one left
/// behind. Once a message was sent in part or the guest stopped answering, the session is broken
/// and every call says [`DriverError::Disconnected`].
pub struct HostChannelSession {
    stream: BoxedChannel,
    sandbox_id: SandboxId,
    next_id: AtomicU64,
    scrubber: TelemetryScrubber,
    accepted_telemetry: Vec<TelemetrySpan>,
    /// Bytes read that do not make a whole frame yet.
    inbox: Vec<u8>,
    /// The call the guest still has to answer.
    unanswered: Option<u64>,
    broken: bool,
}

impl HostChannelSession {
    async fn round_trip(&mut self, message: Message) -> Result<Message, DriverError> {
        let limit = match &message {
            Message::Exec { timeout_ms, .. } => {
                Duration::from_millis(*timeout_ms).saturating_add(EXEC_GRACE)
            }
            _ => CALL_LIMIT,
        };
        if self.broken {
            return Err(DriverError::Disconnected);
        }
        if let Some(id) = self.unanswered {
            self.answer_within(id, LEFTOVER_LIMIT).await?;
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let bytes = encode_frame(&Frame { id, message })
            .map_err(|e| DriverError::Runtime(e.to_string()))?;
        // Until the whole message is out. Dropped before that, the guest has half a message.
        self.broken = true;
        let sent = tokio::time::timeout(CALL_LIMIT, async {
            self.stream.write_all(&bytes).await?;
            self.stream.flush().await
        })
        .await;
        if !matches!(sent, Ok(Ok(()))) {
            return Err(DriverError::Disconnected);
        }
        self.broken = false;
        self.unanswered = Some(id);

        match self.answer_within(id, limit).await? {
            Message::Error { code, message } => Err(DriverError::Protocol { code, message }),
            answer => Ok(answer),
        }
    }

    /// The guest's answer to call `id`. Without one in time the session is broken.
    async fn answer_within(&mut self, id: u64, limit: Duration) -> Result<Message, DriverError> {
        let answer = tokio::time::timeout(limit, self.answer(id))
            .await
            .unwrap_or_else(|_| {
                tracing::warn!(sandbox_id = %self.sandbox_id, "the bot computer stopped answering");
                Err(DriverError::Disconnected)
            });
        self.broken = answer.is_err();
        self.unanswered = None;
        answer
    }

    async fn answer(&mut self, id: u64) -> Result<Message, DriverError> {
        loop {
            let frame = self.next_frame().await?;
            if let Message::Telemetry { spans } = frame.message {
                let kept = self.scrubber.ingest(self.sandbox_id, spans, Utc::now());
                self.accepted_telemetry.extend(kept);
                let extra = self.accepted_telemetry.len().saturating_sub(MAX_TELEMETRY);
                self.accepted_telemetry.drain(..extra);
                continue;
            }
            if frame.id != id {
                return Err(DriverError::Protocol {
                    code: ProtocolErrorCode::ProtocolMismatch,
                    message: format!("mismatched response id {} (expected {id})", frame.id),
                });
            }
            return Ok(frame.message);
        }
    }

    /// Reads one frame. Dropped half way, what was read stays in `inbox` for the next call.
    async fn next_frame(&mut self) -> Result<Frame, DriverError> {
        loop {
            if let Some(len) = self.inbox.first_chunk::<4>() {
                let end = 4 + u32::from_be_bytes(*len) as usize;
                if end > 4 + MAX_FRAME_BYTES {
                    return Err(DriverError::Disconnected);
                }
                if self.inbox.len() >= end {
                    let frame = decode_frame_bytes(&self.inbox[..end]);
                    self.inbox.drain(..end);
                    return frame.map_err(|_| DriverError::Disconnected);
                }
                self.inbox.reserve(end - self.inbox.len());
            } else {
                self.inbox.reserve(8 * 1024);
            }
            match self.stream.read_buf(&mut self.inbox).await {
                Ok(n) if n > 0 => {}
                _ => return Err(DriverError::Disconnected),
            }
        }
    }

    pub async fn pty_open(
        &mut self,
        session_id: uuid::Uuid,
        cols: u16,
        rows: u16,
    ) -> Result<(), DriverError> {
        match self
            .round_trip(Message::PtyOpen {
                session_id,
                cols,
                rows,
            })
            .await?
        {
            Message::PtyOpened { .. } => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    /// Writes terminal input and returns whatever output it produced straight away.
    pub async fn pty_input(
        &mut self,
        session_id: uuid::Uuid,
        data: Vec<u8>,
    ) -> Result<Vec<u8>, DriverError> {
        match self
            .round_trip(Message::PtyInput { session_id, data })
            .await?
        {
            Message::PtyOutput { data, .. } => Ok(data),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn pty_read(&mut self, session_id: uuid::Uuid) -> Result<Vec<u8>, DriverError> {
        match self.round_trip(Message::PtyRead { session_id }).await? {
            Message::PtyOutput { data, .. } => Ok(data),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn pty_close(&mut self, session_id: uuid::Uuid) -> Result<(), DriverError> {
        self.round_trip(Message::PtyClose { session_id })
            .await
            .map(|_| ())
    }

    pub async fn exec(
        &mut self,
        cmd: &str,
        args: &[String],
        env: BTreeMap<String, String>,
        cwd: Option<String>,
        timeout_ms: u64,
        stdin: Option<Vec<u8>>,
    ) -> Result<ExecResult, DriverError> {
        match self
            .round_trip(Message::Exec {
                cmd: cmd.to_string(),
                args: args.to_vec(),
                env,
                cwd,
                timeout_ms,
                stdin,
            })
            .await?
        {
            Message::ExecResult(res) => Ok(res),
            other => Err(DriverError::Protocol {
                code: ProtocolErrorCode::ProtocolMismatch,
                message: format!("unexpected Exec response: {other:?}"),
            }),
        }
    }

    pub async fn put_file(&mut self, rel_path: &str, data: &[u8]) -> Result<(), DriverError> {
        let mut offset = 0usize;
        loop {
            let end = (offset + crate::protocol::FILE_CHUNK_SIZE).min(data.len());
            let eof = end == data.len();
            let resp = self
                .round_trip(Message::PutFile {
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

    pub async fn get_file(&mut self, rel_path: &str) -> Result<Vec<u8>, DriverError> {
        let mut out = Vec::new();
        let mut offset = 0u64;
        loop {
            let resp = self
                .round_trip(Message::GetFile {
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

    pub async fn screenshot(&mut self) -> Result<Vec<u8>, DriverError> {
        match self.round_trip(Message::Screenshot).await? {
            Message::ScreenshotResult { png } => Ok(png),
            _ => Err(DriverError::Protocol {
                code: ProtocolErrorCode::ProtocolMismatch,
                message: "unexpected Screenshot response".into(),
            }),
        }
    }

    /// The whole virtual desktop as a JPEG. Frames stay in memory: they are never written to
    /// disk. With `force` false an unchanged screen comes back as [`DesktopScreen::Unchanged`].
    pub async fn desktop_screenshot(&mut self, force: bool) -> Result<DesktopScreen, DriverError> {
        match self
            .round_trip(Message::DesktopScreenshot { force })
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

    pub async fn health(&mut self) -> Result<HealthResult, DriverError> {
        match self.round_trip(Message::Health).await? {
            Message::HealthResult(h) => Ok(h),
            _ => Err(DriverError::Protocol {
                code: ProtocolErrorCode::ProtocolMismatch,
                message: "unexpected Health response".into(),
            }),
        }
    }

    #[must_use]
    pub fn accepted_telemetry(&self) -> &[TelemetrySpan] {
        &self.accepted_telemetry
    }

    pub async fn browser_open(
        &mut self,
        url: &str,
        max_tabs: u32,
    ) -> Result<BrowserOpenOutput, DriverError> {
        match self
            .round_trip(Message::BrowserOpen {
                url: url.to_string(),
                max_tabs,
            })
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

    pub async fn browser_back(&mut self) -> Result<BrowserOpenOutput, DriverError> {
        match self.round_trip(Message::BrowserBack).await? {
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
        &mut self,
        offset: u64,
        limit: u64,
    ) -> Result<BrowserReadOutput, DriverError> {
        match self
            .round_trip(Message::BrowserRead { offset, limit })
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
        &mut self,
        page_id: &str,
    ) -> Result<crate::cdp::AxSnapshot, DriverError> {
        match self
            .round_trip(Message::CdpSnapshot {
                page_id: page_id.to_string(),
                raw_cdp_ax_json: Vec::new(),
            })
            .await?
        {
            Message::CdpSnapshotResult(snap) => Ok(snap),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn browser_act(
        &mut self,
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
        &mut self,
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
        &mut self,
        since: u64,
        max: u32,
        min_level: crate::browser_logs::BrowserLogLevel,
    ) -> Result<crate::browser_logs::BrowserLogsOutput, DriverError> {
        match self
            .round_trip(Message::BrowserLogs {
                since,
                max,
                min_level,
            })
            .await?
        {
            Message::BrowserLogsResult(out) => Ok(out),
            other => Err(unexpected(&other)),
        }
    }

    /// Runs one QA browser tool. See [`Message::BrowserQa`].
    pub async fn browser_qa(
        &mut self,
        op: crate::browser_qa::BrowserQaOp,
    ) -> Result<crate::browser_qa::BrowserQaOutput, DriverError> {
        match self.round_trip(Message::BrowserQa { op }).await? {
            Message::BrowserQaResult(out) => Ok(out),
            other => Err(unexpected(&other)),
        }
    }

    async fn act_reply(&mut self, request: Message) -> Result<String, DriverError> {
        match self.round_trip(request).await? {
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
        &mut self,
        x: u32,
        y: u32,
        button: u8,
    ) -> Result<(), DriverError> {
        self.desktop_input(Message::DesktopInputPointer { x, y, button })
            .await
    }

    pub async fn desktop_input_key(&mut self, key: &str, pressed: bool) -> Result<(), DriverError> {
        self.desktop_input(Message::DesktopInputKey {
            key: key.to_string(),
            pressed,
        })
        .await
    }

    pub async fn desktop_input_scroll(&mut self, dx: i32, dy: i32) -> Result<(), DriverError> {
        self.desktop_input(Message::DesktopInputScroll { dx, dy })
            .await
    }

    /// Lets go of every key and button still held on the desktop.
    pub async fn desktop_input_release(&mut self) -> Result<(), DriverError> {
        self.desktop_input(Message::DesktopInputRelease).await
    }

    async fn desktop_input(&mut self, msg: Message) -> Result<(), DriverError> {
        match self.round_trip(msg).await? {
            Message::DesktopInputAck => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn browser_input_pointer(
        &mut self,
        x: u32,
        y: u32,
        button: u8,
    ) -> Result<(), DriverError> {
        match self
            .round_trip(Message::BrowserInputPointer { x, y, button })
            .await?
        {
            Message::BrowserInputAck => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn browser_input_key(&mut self, key: &str, pressed: bool) -> Result<(), DriverError> {
        match self
            .round_trip(Message::BrowserInputKey {
                key: key.to_string(),
                pressed,
            })
            .await?
        {
            Message::BrowserInputAck => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn browser_input_scroll(&mut self, dx: i32, dy: i32) -> Result<(), DriverError> {
        match self
            .round_trip(Message::BrowserInputScroll { dx, dy })
            .await?
        {
            Message::BrowserInputAck => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn profile_seal(&mut self) -> Result<Vec<u8>, DriverError> {
        match self.round_trip(Message::ProfileSeal).await? {
            Message::ProfileSealedResult { archive_bytes } => Ok(archive_bytes),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn profile_restore(&mut self, archive_bytes: Vec<u8>) -> Result<(), DriverError> {
        match self
            .round_trip(Message::ProfileRestore { archive_bytes })
            .await?
        {
            Message::ProfileRestoreAck => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn fill_secret(
        &mut self,
        element_ref: crate::cdp::ElementRef,
        bound_origin: String,
        nonce: [u8; 16],
        secret_bytes: Vec<u8>,
        any_field: bool,
    ) -> Result<(bool, String), DriverError> {
        match self
            .round_trip(Message::FillSecret {
                element_ref,
                bound_origin,
                nonce,
                secret_utf8: crate::protocol::RedactedFillBytes::from_vec(secret_bytes),
                any_field,
            })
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

        let mut sess = listener.accept_authenticated().await.unwrap();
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
        let mut s2 = listener.accept_authenticated().await.unwrap();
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

#[cfg(test)]
mod dropped_call_tests {
    use super::*;

    fn session(stream: DuplexStream) -> HostChannelSession {
        HostChannelSession {
            stream: Box::new(stream),
            sandbox_id: SandboxId::new(),
            next_id: AtomicU64::new(1),
            scrubber: TelemetryScrubber::new(TelemetryConfig::default()),
            accepted_telemetry: Vec::new(),
            inbox: Vec::new(),
            unanswered: None,
            broken: false,
        }
    }

    fn healthy(id: u64) -> Vec<u8> {
        encode_frame(&Frame {
            id,
            message: Message::HealthResult(HealthResult {
                uptime_secs: id,
                load_avg_1m: 0.0,
                disk_free_bytes: 0,
            }),
        })
        .unwrap()
    }

    async fn dropped<T>(call: impl Future<Output = T>) {
        assert!(
            tokio::time::timeout(Duration::from_millis(10), call)
                .await
                .is_err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_answer_to_a_dropped_call_is_not_given_to_the_next() {
        let (host, mut guest) = tokio::io::duplex(64 * 1024);
        let mut host = session(host);
        // Dropped before any answer, then dropped again with half of the answer read.
        dropped(host.exec("sleep", &[], BTreeMap::new(), None, 60_000, None)).await;
        let late = healthy(1);
        guest.write_all(&late[..7]).await.unwrap();
        dropped(host.health()).await;
        guest.write_all(&late[7..]).await.unwrap();
        guest.write_all(&healthy(2)).await.unwrap();
        assert_eq!(host.health().await.unwrap().uptime_secs, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_guest_that_stops_answering_counts_as_gone() {
        let (host, _guest) = tokio::io::duplex(64 * 1024);
        let mut host = session(host);
        let began = tokio::time::Instant::now();
        let ran = host
            .exec("x", &[], BTreeMap::new(), None, 5_000, None)
            .await;
        assert!(matches!(ran, Err(DriverError::Disconnected)));
        assert_eq!(began.elapsed().as_secs(), 35);
        assert!(matches!(
            host.health().await,
            Err(DriverError::Disconnected)
        ));
        assert_eq!(began.elapsed().as_secs(), 35, "no second wait");
    }

    #[tokio::test(start_paused = true)]
    async fn a_command_nobody_waits_for_does_not_hold_up_the_computer() {
        let (host, _guest) = tokio::io::duplex(64 * 1024);
        let mut host = session(host);
        dropped(host.exec("sleep", &[], BTreeMap::new(), None, 600_000, None)).await;
        let began = tokio::time::Instant::now();
        assert!(matches!(
            host.health().await,
            Err(DriverError::Disconnected)
        ));
        assert_eq!(began.elapsed().as_secs(), 30);
    }

    #[tokio::test(start_paused = true)]
    async fn half_a_message_breaks_the_session() {
        let (host, _guest) = tokio::io::duplex(16);
        let mut host = session(host);
        dropped(host.put_file("a", &[0; 1024])).await;
        assert!(matches!(
            host.health().await,
            Err(DriverError::Disconnected)
        ));
    }
}
