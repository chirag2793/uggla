use std::sync::Arc;

use async_trait::async_trait;
use rustls::RootCertStore;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uggla_core::{SandboxId, SubjectId};
use uuid::Uuid;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum StreamError {
    #[error("authentication failed")]
    Unauthorized,
    #[error("control lease required for input")]
    ControlLeaseRequired,
    #[error("tls configuration error: {0}")]
    TlsConfig(String),
    #[error("protocol error: {0}")]
    Protocol(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamMode {
    ViewOnly,
    Control {
        lease_id: Uuid,
        holder_subject: SubjectId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamClientMessage {
    Ping,
    Pointer {
        x: u32,
        y: u32,
        button: u8,
    },
    Key {
        key: String,
        pressed: bool,
    },
    Scroll {
        dx: i32,
        dy: i32,
    },
    TerminalInput {
        session_id: Uuid,
        data: Vec<u8>,
    },
    /// Which screen this viewer wants to watch: the desktop, the browser page, or (`null`)
    /// whichever the server picks. Choosing what to look at is not input, so a view-only viewer
    /// may send it.
    ShowScreen {
        source: Option<ScreenSource>,
    },
    Close,
}

/// Server messages sent as JSON text. Screen frames are not among them: they go as binary
/// WebSocket messages (see [`ScreenFrame`]), so an image costs its own size on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamServerMessage {
    Pong,
    StatusLine { text: String },
    TerminalOutput { session_id: Uuid, data: Vec<u8> },
    Error { message: String },
}

/// What a Live View screen frame shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenSource {
    /// The bot's browser page.
    Browser,
    /// The bot computer's whole desktop.
    Desktop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenFormat {
    Png,
    Jpeg,
}

/// One Live View screen frame, sent as a single binary WebSocket message:
///
/// | bytes | meaning |
/// |---|---|
/// | 0..4 | `USF1` |
/// | 4 | source: 0 browser, 1 desktop |
/// | 5 | format: 0 PNG, 1 JPEG |
/// | 6..8 | width in pixels, big-endian (0 when unknown) |
/// | 8..10 | height in pixels, big-endian (0 when unknown) |
/// | 10.. | the encoded image |
///
/// Frames exist only in memory on their way to the viewer: they are never stored.
#[derive(Clone, PartialEq, Eq)]
pub struct ScreenFrame {
    pub source: ScreenSource,
    pub format: ScreenFormat,
    pub width: u16,
    pub height: u16,
    pub image: Vec<u8>,
}

impl std::fmt::Debug for ScreenFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenFrame")
            .field("source", &self.source)
            .field("format", &self.format)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("image_len", &self.image.len())
            .finish()
    }
}

pub const SCREEN_FRAME_MAGIC: &[u8; 4] = b"USF1";
const SCREEN_FRAME_HEADER: usize = 10;

impl ScreenFrame {
    /// A browser screenshot. Its size is read from the PNG header when present.
    #[must_use]
    pub fn browser_png(png: Vec<u8>) -> Self {
        let (width, height) = png_size(&png).unwrap_or((0, 0));
        Self {
            source: ScreenSource::Browser,
            format: ScreenFormat::Png,
            width,
            height,
            image: png,
        }
    }

    #[must_use]
    pub fn desktop_jpeg(width: u16, height: u16, jpeg: Vec<u8>) -> Self {
        Self {
            source: ScreenSource::Desktop,
            format: ScreenFormat::Jpeg,
            width,
            height,
            image: jpeg,
        }
    }

    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(SCREEN_FRAME_HEADER + self.image.len());
        out.extend_from_slice(SCREEN_FRAME_MAGIC);
        out.push(match self.source {
            ScreenSource::Browser => 0,
            ScreenSource::Desktop => 1,
        });
        out.push(match self.format {
            ScreenFormat::Png => 0,
            ScreenFormat::Jpeg => 1,
        });
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        out.extend_from_slice(&self.image);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, StreamError> {
        if bytes.len() < SCREEN_FRAME_HEADER || &bytes[..4] != SCREEN_FRAME_MAGIC {
            return Err(StreamError::Protocol("not a screen frame".into()));
        }
        let source = match bytes[4] {
            0 => ScreenSource::Browser,
            1 => ScreenSource::Desktop,
            other => {
                return Err(StreamError::Protocol(format!(
                    "unknown screen source {other}"
                )));
            }
        };
        let format = match bytes[5] {
            0 => ScreenFormat::Png,
            1 => ScreenFormat::Jpeg,
            other => {
                return Err(StreamError::Protocol(format!(
                    "unknown image format {other}"
                )));
            }
        };
        Ok(Self {
            source,
            format,
            width: u16::from_be_bytes([bytes[6], bytes[7]]),
            height: u16::from_be_bytes([bytes[8], bytes[9]]),
            image: bytes[SCREEN_FRAME_HEADER..].to_vec(),
        })
    }
}

/// Width and height from a PNG's `IHDR` chunk.
fn png_size(png: &[u8]) -> Option<(u16, u16)> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    if png.len() < 24 || &png[..8] != SIGNATURE || &png[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(png[20..24].try_into().ok()?);
    Some((u16::try_from(w).ok()?, u16::try_from(h).ok()?))
}

#[async_trait]
pub trait LeaseAuthorizer: Send + Sync {
    async fn is_holder_active(
        &self,
        sandbox_id: SandboxId,
        lease_id: Uuid,
        holder_subject: SubjectId,
    ) -> bool;
}

/// Builds a TLS 1.3-only server configuration for stream gateway endpoints (FR-009).
pub fn build_tls13_server_config(
    cert_pem: &[u8],
    key_pem: &[u8],
) -> Result<Arc<rustls::ServerConfig>, StreamError> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| StreamError::TlsConfig(format!("invalid server certificate PEM: {e}")))?;
    if certs.is_empty() {
        return Err(StreamError::TlsConfig("no server certificate found".into()));
    }
    let key = PrivateKeyDer::from_pem_slice(key_pem)
        .map_err(|e| StreamError::TlsConfig(format!("invalid private key PEM: {e}")))?;

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| StreamError::TlsConfig(format!("tls 1.3 setup failed: {e}")))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| StreamError::TlsConfig(format!("certificate load failed: {e}")))?;
    Ok(Arc::new(cfg))
}

/// Builds a TLS 1.3-only client configuration trusting `ca_pem`.
pub fn build_tls13_client_config(ca_pem: &[u8]) -> Result<Arc<rustls::ClientConfig>, StreamError> {
    let mut roots = RootCertStore::empty();
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(ca_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| StreamError::TlsConfig(format!("invalid CA PEM: {e}")))?;
    if certs.is_empty() {
        return Err(StreamError::TlsConfig("no CA certificate found".into()));
    }
    for c in certs {
        roots
            .add(c)
            .map_err(|e| StreamError::TlsConfig(format!("add root cert failed: {e}")))?;
    }
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| StreamError::TlsConfig(format!("tls 1.3 client setup failed: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

/// Enforces View-Only vs active `ControlLease` input authorization across browser & terminal streams.
pub struct StreamGateway {
    authorizer: Arc<dyn LeaseAuthorizer>,
}

impl StreamGateway {
    #[must_use]
    pub fn new(authorizer: Arc<dyn LeaseAuthorizer>) -> Self {
        Self { authorizer }
    }

    pub async fn authorize_input(
        &self,
        sandbox_id: SandboxId,
        mode: &StreamMode,
        msg: &StreamClientMessage,
    ) -> Result<(), StreamError> {
        let is_input = matches!(
            msg,
            StreamClientMessage::Pointer { .. }
                | StreamClientMessage::Key { .. }
                | StreamClientMessage::Scroll { .. }
                | StreamClientMessage::TerminalInput { .. }
        );
        if !is_input {
            return Ok(());
        }
        match mode {
            StreamMode::ViewOnly => Err(StreamError::ControlLeaseRequired),
            StreamMode::Control {
                lease_id,
                holder_subject,
            } => {
                if self
                    .authorizer
                    .is_holder_active(sandbox_id, *lease_id, *holder_subject)
                    .await
                {
                    Ok(())
                } else {
                    Err(StreamError::ControlLeaseRequired)
                }
            }
        }
    }
}

// Desktop frames live here rather than in `host_channel`, which only builds on Unix, so the
// Windows build (and the agent on Windows) can name them too.
/// The guest's answer to a desktop screenshot request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopScreen {
    /// No desktop has been started on this computer (yet).
    NotRunning,
    /// The screen is the same as the last frame sent.
    Unchanged,
    Frame(DesktopFrame),
}

/// One frame of the bot computer's desktop, encoded as JPEG.
#[derive(Clone, PartialEq, Eq)]
pub struct DesktopFrame {
    pub width: u16,
    pub height: u16,
    pub jpeg: Vec<u8>,
}

impl std::fmt::Debug for DesktopFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("jpeg_len", &self.jpeg.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn screen_frames_round_trip_and_name_their_source() {
        let desktop = ScreenFrame::desktop_jpeg(1280, 800, vec![0xFF, 0xD8, 0xFF, 1, 2, 3]);
        let wire = desktop.encode();
        assert_eq!(wire.len(), 10 + 6);
        assert_eq!(&wire[..4], b"USF1");
        assert_eq!(ScreenFrame::decode(&wire).unwrap(), desktop);

        // A browser PNG carries its own size; the frame header repeats it.
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&1280u32.to_be_bytes());
        png.extend_from_slice(&800u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        let browser = ScreenFrame::browser_png(png);
        assert_eq!((browser.width, browser.height), (1280, 800));
        let back = ScreenFrame::decode(&browser.encode()).unwrap();
        assert_eq!(back.source, ScreenSource::Browser);
        assert_eq!(back.format, ScreenFormat::Png);

        assert!(ScreenFrame::decode(b"USF1").is_err());
        assert!(ScreenFrame::decode(b"XXXX\0\0\0\0\0\0").is_err());
        let mut bad_source = wire.clone();
        bad_source[4] = 9;
        assert!(ScreenFrame::decode(&bad_source).is_err());

        let shown = format!("{desktop:?}");
        assert!(
            shown.contains("image_len: 6") && !shown.contains("255"),
            "{shown}"
        );
    }

    struct StubAuthorizer {
        active: AtomicBool,
    }

    #[async_trait]
    impl LeaseAuthorizer for StubAuthorizer {
        async fn is_holder_active(
            &self,
            _sandbox_id: SandboxId,
            _lease_id: Uuid,
            _subject_id: SubjectId,
        ) -> bool {
            self.active.load(Ordering::SeqCst)
        }
    }

    #[tokio::test]
    async fn choosing_a_screen_is_not_input() {
        let wire = r#"{"type":"show_screen","source":"browser"}"#;
        let msg: StreamClientMessage = serde_json::from_str(wire).unwrap();
        assert_eq!(
            msg,
            StreamClientMessage::ShowScreen {
                source: Some(ScreenSource::Browser)
            }
        );
        let auto: StreamClientMessage =
            serde_json::from_str(r#"{"type":"show_screen","source":null}"#).unwrap();
        assert_eq!(auto, StreamClientMessage::ShowScreen { source: None });

        // A view-only viewer may choose what to watch, and still may not type.
        let gw = StreamGateway::new(Arc::new(StubAuthorizer {
            active: AtomicBool::new(false),
        }));
        let sbx = SandboxId::new();
        assert!(
            gw.authorize_input(sbx, &StreamMode::ViewOnly, &msg)
                .await
                .is_ok()
        );
        let key = StreamClientMessage::Key {
            key: "a".into(),
            pressed: true,
        };
        assert!(
            gw.authorize_input(sbx, &StreamMode::ViewOnly, &key)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn gateway_gates_pointer_key_scroll_and_terminal_behind_active_lease() {
        let auth = Arc::new(StubAuthorizer {
            active: AtomicBool::new(false),
        });
        let gw = StreamGateway::new(Arc::clone(&auth) as Arc<dyn LeaseAuthorizer>);
        let sbx = SandboxId::new();
        let subj = SubjectId::new();
        let lease_id = Uuid::new_v4();

        // Ping and Close always allowed even in ViewOnly.
        assert!(
            gw.authorize_input(sbx, &StreamMode::ViewOnly, &StreamClientMessage::Ping)
                .await
                .is_ok()
        );
        assert!(
            gw.authorize_input(sbx, &StreamMode::ViewOnly, &StreamClientMessage::Close)
                .await
                .is_ok()
        );

        let inputs = [
            StreamClientMessage::Pointer {
                x: 1,
                y: 2,
                button: 1,
            },
            StreamClientMessage::Key {
                key: "a".into(),
                pressed: true,
            },
            StreamClientMessage::Scroll { dx: 0, dy: 120 },
            StreamClientMessage::TerminalInput {
                session_id: Uuid::new_v4(),
                data: b"ls\n".to_vec(),
            },
        ];

        for msg in &inputs {
            assert_eq!(
                gw.authorize_input(sbx, &StreamMode::ViewOnly, msg).await,
                Err(StreamError::ControlLeaseRequired)
            );
            assert_eq!(
                gw.authorize_input(
                    sbx,
                    &StreamMode::Control {
                        lease_id,
                        holder_subject: subj,
                    },
                    msg
                )
                .await,
                Err(StreamError::ControlLeaseRequired)
            );
        }

        auth.active.store(true, Ordering::SeqCst);
        for msg in &inputs {
            assert!(
                gw.authorize_input(
                    sbx,
                    &StreamMode::Control {
                        lease_id,
                        holder_subject: subj,
                    },
                    msg
                )
                .await
                .is_ok()
            );
        }
    }

    #[test]
    fn stream_messages_roundtrip_scroll_and_status_line() {
        let scroll = StreamClientMessage::Scroll { dx: -5, dy: 40 };
        let enc = serde_json::to_string(&scroll).unwrap();
        assert_eq!(
            serde_json::from_str::<StreamClientMessage>(&enc).unwrap(),
            scroll
        );
        let status = StreamServerMessage::StatusLine {
            text: "Paused".into(),
        };
        let enc_s = serde_json::to_string(&status).unwrap();
        assert_eq!(
            serde_json::from_str::<StreamServerMessage>(&enc_s).unwrap(),
            status
        );
    }
}
