use std::collections::BTreeMap;
use std::fmt;
use std::io;

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uggla_core::SandboxId;
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Zeroize-on-drop secret byte buffer with redacted `Debug` for `Message::FillSecret`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct RedactedFillBytes(Vec<u8>);

impl fmt::Debug for RedactedFillBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedactedFillBytes")
            .field("len", &self.0.len())
            .field("bytes", &"[REDACTED]")
            .finish()
    }
}

impl RedactedFillBytes {
    #[must_use]
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub fn expose_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// One encoded desktop frame (JPEG). Sent as a CBOR byte string, not an array of numbers, so a
/// frame costs its own size on the channel. `Debug` never prints the pixels: a screen can show
/// anything the bot or a person has open, and protocol errors format messages with `{:?}`.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ScreenBytes(Vec<u8>);

impl fmt::Debug for ScreenBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScreenBytes")
            .field("len", &self.0.len())
            .finish_non_exhaustive()
    }
}

impl ScreenBytes {
    #[must_use]
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    #[must_use]
    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }
}

impl Serialize for ScreenBytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for ScreenBytes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BytesVisitor;
        impl<'de> serde::de::Visitor<'de> for BytesVisitor {
            type Value = ScreenBytes;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a byte string")
            }
            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<ScreenBytes, E> {
                Ok(ScreenBytes(v.to_vec()))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, v: Vec<u8>) -> Result<ScreenBytes, E> {
                Ok(ScreenBytes(v))
            }
        }
        deserializer.deserialize_byte_buf(BytesVisitor)
    }
}

type HmacSha256 = Hmac<Sha256>;

/// Version 2 added the desktop frame messages; version 3 added [`Message::CdpActWithin`] and
/// [`Message::BrowserLogs`]; version 4 added [`Message::BrowserQa`]; version 5 added
/// [`Message::Cancel`] and guests that answer several calls at a time, in any order. An older guest image would
/// drop the channel on a message it cannot decode, so it is refused at `Hello` with a clear
/// error instead.
pub const PROTO_VERSION: u16 = 5;
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_EXEC_OUTPUT_BYTES: usize = 1024 * 1024;
pub const FILE_CHUNK_SIZE: usize = 256 * 1024;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("frame length {0} exceeds maximum {MAX_FRAME_BYTES}")]
    FrameTooLarge(usize),
    #[error("invalid cbor payload: {0}")]
    InvalidCbor(String),
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProtocolErrorCode {
    ProtocolMismatch,
    Unauthorized,
    Timeout,
    PathEscape,
    TooLarge,
    RateLimited,
    Io,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetrySpan {
    pub name: String,
    pub start_unix_ms: i64,
    pub end_unix_ms: i64,
    pub attrs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecResult {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthResult {
    pub uptime_secs: u64,
    pub load_avg_1m: f64,
    pub disk_free_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Message {
    Hello {
        proto_version: u16,
        sandbox_id: SandboxId,
        nonce: [u8; 16],
        mac: [u8; 32],
    },
    HelloAck {
        proto_version: u16,
    },
    /// Stop the command that call started. Nobody waits for it any more, so neither this nor the
    /// command is answered.
    Cancel {
        call: u64,
    },
    Exec {
        cmd: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        cwd: Option<String>,
        timeout_ms: u64,
        stdin: Option<Vec<u8>>,
    },
    ExecResult(ExecResult),
    PutFile {
        path: String,
        offset: u64,
        data: Vec<u8>,
        eof: bool,
    },
    PutFileAck,
    GetFile {
        path: String,
        offset: u64,
        max_bytes: u32,
    },
    FileChunk {
        offset: u64,
        data: Vec<u8>,
        eof: bool,
    },
    Screenshot,
    ScreenshotResult {
        png: Vec<u8>,
    },
    PtyOpen {
        session_id: uuid::Uuid,
        cols: u16,
        rows: u16,
    },
    PtyOpened {
        session_id: uuid::Uuid,
    },
    PtyInput {
        session_id: uuid::Uuid,
        data: Vec<u8>,
    },
    PtyResize {
        session_id: uuid::Uuid,
        cols: u16,
        rows: u16,
    },
    PtyRead {
        session_id: uuid::Uuid,
    },
    PtyOutput {
        session_id: uuid::Uuid,
        data: Vec<u8>,
    },
    PtyClose {
        session_id: uuid::Uuid,
    },
    CdpSnapshot {
        page_id: String,
        raw_cdp_ax_json: Vec<u8>,
    },
    CdpSnapshotResult(crate::cdp::AxSnapshot),
    CdpAct {
        element_ref: crate::cdp::ElementRef,
        action: crate::cdp::CdpActionKind,
    },
    CdpActResult {
        ok: bool,
        message: String,
    },
    /// [`Message::CdpAct`] with a cap on how long the guest waits for the element to be ready
    /// (attached, visible, enabled, stable and, for a click, not covered). `None` is the
    /// guest's default; the guest caps any value. Answered with [`Message::CdpActResult`].
    /// Added in version 3.
    CdpActWithin {
        element_ref: crate::cdp::ElementRef,
        action: crate::cdp::CdpActionKind,
        wait_ms: Option<u32>,
    },
    /// Reads the page's problem log (console warnings and errors, uncaught exceptions, failed
    /// requests) after sequence number `since`. Added in version 3.
    BrowserLogs {
        since: u64,
        max: u32,
        min_level: crate::browser_logs::BrowserLogLevel,
    },
    BrowserLogsResult(crate::browser_logs::BrowserLogsOutput),
    /// One of the QA browser tools: hover, key, scroll, wait, screenshot, upload or tabs.
    /// Answered with [`Message::BrowserQaResult`]. Added in version 4.
    BrowserQa {
        op: crate::browser_qa::BrowserQaOp,
    },
    BrowserQaResult(crate::browser_qa::BrowserQaOutput),
    CdpSetOrigin {
        page_id: String,
        origin: String,
    },
    CdpSetOriginAck,
    FillSecret {
        element_ref: crate::cdp::ElementRef,
        bound_origin: String,
        nonce: [u8; 16],
        secret_utf8: RedactedFillBytes,
        /// It may go into a field that shows what is typed. Otherwise only into a password field.
        #[serde(default)]
        any_field: bool,
    },
    FillSecretResult {
        ok: bool,
        status: String,
    },
    Health,
    HealthResult(HealthResult),
    ProxyConnect {
        proto_version: u16,
        sandbox_id: SandboxId,
        nonce: [u8; 16],
        mac: [u8; 32],
        target_host: String,
        target_port: u16,
    },
    ProxyConnectAck {
        ok: bool,
        error: Option<String>,
    },
    BrowserOpen {
        url: String,
        max_tabs: u32,
    },
    BrowserOpenResult {
        ok: bool,
        page_id: String,
        url: String,
        title: String,
        message: String,
    },
    BrowserBack,
    /// Reads a window of the current page's full text (additive; see PROTO_VERSION notes).
    BrowserRead {
        offset: u64,
        limit: u64,
    },
    BrowserReadResult {
        ok: bool,
        text: String,
        total_chars: u64,
        next_offset: Option<u64>,
        message: String,
    },
    BrowserInputPointer {
        x: u32,
        y: u32,
        button: u8,
    },
    BrowserInputKey {
        key: String,
        pressed: bool,
    },
    BrowserInputScroll {
        dx: i32,
        dy: i32,
    },
    BrowserInputAck,
    ProfileSeal,
    ProfileSealedResult {
        archive_bytes: Vec<u8>,
    },
    ProfileRestore {
        archive_bytes: Vec<u8>,
    },
    ProfileRestoreAck,
    /// The whole virtual desktop (`DISPLAY=:99`) as a JPEG, read in memory, for Live View. With
    /// `force` false the guest answers `changed: false` and no image when the screen is the same
    /// as the last frame it sent. `running: false` means no desktop has been started yet.
    DesktopScreenshot {
        force: bool,
    },
    DesktopScreenshotResult {
        running: bool,
        changed: bool,
        width: u16,
        height: u16,
        jpeg: ScreenBytes,
    },
    /// Take-control input for the whole desktop, applied with XTest on `DISPLAY=:99`. The host
    /// sends these only while the person holds a control lease and sees the desktop. `x` and `y`
    /// are screen pixels; the guest clamps them to the screen. `button`: 0 left, 1 middle, 2
    /// right, the same as for the browser.
    DesktopInputPointer {
        x: u32,
        y: u32,
        button: u8,
    },
    /// A DOM `KeyboardEvent.key` value, pressed or released. The key is never logged.
    DesktopInputKey {
        key: String,
        pressed: bool,
    },
    /// Wheel movement in DOM pixels, turned into wheel clicks.
    DesktopInputScroll {
        dx: i32,
        dy: i32,
    },
    /// Releases every key and button the person still holds down, at hand back, when the
    /// control socket closes or when the lease ends.
    DesktopInputRelease,
    DesktopInputAck,
    Telemetry {
        spans: Vec<TelemetrySpan>,
    },
    Error {
        code: ProtocolErrorCode,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub id: u64,
    pub message: Message,
}

/// Computes `HMAC-SHA256(start_token, sandbox_id || nonce)`.
#[must_use]
pub fn compute_hello_mac(
    start_token: &[u8; 32],
    sandbox_id: SandboxId,
    nonce: &[u8; 16],
) -> [u8; 32] {
    let mut mac =
        <HmacSha256 as Mac>::new_from_slice(start_token).expect("32-byte key valid for HMAC");
    mac.update(sandbox_id.as_uuid().as_bytes());
    mac.update(nonce);
    mac.finalize().into_bytes().into()
}

/// Constant-time verification of guest `Hello` MAC.
#[must_use]
pub fn verify_hello_mac(
    start_token: &[u8; 32],
    sandbox_id: SandboxId,
    nonce: &[u8; 16],
    presented_mac: &[u8; 32],
) -> bool {
    let expected = compute_hello_mac(start_token, sandbox_id, nonce);
    bool::from(expected.ct_eq(presented_mac))
}

/// Encodes a [`Frame`] as `u32 BE length || CBOR`.
pub fn encode_frame(frame: &Frame) -> Result<Vec<u8>, ProtocolError> {
    let mut payload = Vec::new();
    ciborium::ser::into_writer(frame, &mut payload)
        .map_err(|e| ProtocolError::InvalidCbor(e.to_string()))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge(payload.len()));
    }
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Pure decoder used by both runtime readers and the `cargo-fuzz` decoder target.
pub fn decode_frame_bytes(raw: &[u8]) -> Result<Frame, ProtocolError> {
    if raw.len() < 4 {
        return Err(ProtocolError::InvalidCbor("truncated length header".into()));
    }
    let len = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge(len));
    }
    if raw.len() < 4 + len {
        return Err(ProtocolError::InvalidCbor("truncated frame body".into()));
    }
    ciborium::de::from_reader(&raw[4..4 + len])
        .map_err(|e| ProtocolError::InvalidCbor(e.to_string()))
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &Frame,
) -> Result<(), ProtocolError> {
    let encoded = encode_frame(frame)?;
    writer.write_all(&encoded).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Frame, ProtocolError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge(len));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).await?;
    ciborium::de::from_reader(body.as_slice())
        .map_err(|e| ProtocolError::InvalidCbor(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip_and_oversize_rejection() {
        let id = SandboxId::new();
        let token = [0xAAu8; 32];
        let nonce = [0xBBu8; 16];
        let mac = compute_hello_mac(&token, id, &nonce);
        assert!(verify_hello_mac(&token, id, &nonce, &mac));
        assert!(!verify_hello_mac(&[0xCCu8; 32], id, &nonce, &mac));

        let frame = Frame {
            id: 42,
            message: Message::Hello {
                proto_version: PROTO_VERSION,
                sandbox_id: id,
                nonce,
                mac,
            },
        };
        let encoded = encode_frame(&frame).unwrap();
        let decoded = decode_frame_bytes(&encoded).unwrap();
        assert_eq!(frame, decoded);

        let too_big = (MAX_FRAME_BYTES as u32 + 1).to_be_bytes();
        assert!(matches!(
            decode_frame_bytes(&too_big),
            Err(ProtocolError::FrameTooLarge(_))
        ));
        assert!(matches!(
            decode_frame_bytes(&[0, 1]),
            Err(ProtocolError::InvalidCbor(_))
        ));
        assert!(matches!(
            decode_frame_bytes(&[0, 0, 0, 10, 1, 2]),
            Err(ProtocolError::InvalidCbor(_))
        ));
        assert!(matches!(
            decode_frame_bytes(&[0, 0, 0, 2, 0xff, 0xff]),
            Err(ProtocolError::InvalidCbor(_))
        ));
    }

    #[test]
    fn the_qa_messages_of_version_3_round_trip() {
        use crate::browser_logs::{
            BrowserLogEntry, BrowserLogKind, BrowserLogLevel, BrowserLogsOutput,
        };
        let element_ref = crate::cdp::ElementRef {
            page_id: "p".into(),
            frame_id: "f".into(),
            backend_node_id: 5,
            snapshot_version: 2,
            role: "button".into(),
            name: "Save".into(),
        };
        let messages = [
            Message::CdpActWithin {
                element_ref: element_ref.clone(),
                action: crate::cdp::CdpActionKind::Click,
                wait_ms: Some(2500),
            },
            Message::CdpActWithin {
                element_ref,
                action: crate::cdp::CdpActionKind::Focus,
                wait_ms: None,
            },
            Message::BrowserLogs {
                since: 4,
                max: 50,
                min_level: BrowserLogLevel::Error,
            },
            Message::BrowserLogsResult(BrowserLogsOutput {
                entries: vec![BrowserLogEntry {
                    seq: 5,
                    kind: BrowserLogKind::Network,
                    level: BrowserLogLevel::Error,
                    text: "GET failed".into(),
                    url: "https://a.example/x".into(),
                    line: None,
                    status: Some(503),
                }],
                next_since: 5,
                missed: 1,
            }),
        ];
        for (id, message) in messages.into_iter().enumerate() {
            let frame = Frame {
                id: id as u64,
                message,
            };
            assert_eq!(
                decode_frame_bytes(&encode_frame(&frame).unwrap()).unwrap(),
                frame
            );
        }
    }

    #[test]
    fn the_qa_tool_messages_of_version_4_round_trip() {
        use crate::browser_qa::{
            BrowserQaOp, BrowserQaOutput, BrowserTab, KeyModifier, TabAction, WaitFor,
        };
        let el = crate::cdp::ElementRef {
            page_id: "p".into(),
            frame_id: "f".into(),
            backend_node_id: 9,
            snapshot_version: 3,
            role: "textbox".into(),
            name: "Search".into(),
        };
        let ops = [
            BrowserQaOp::Hover {
                element_ref: el.clone(),
                wait_ms: Some(100),
            },
            BrowserQaOp::Key {
                key: "Enter".into(),
                modifiers: vec![KeyModifier::Control, KeyModifier::Shift],
                element_ref: Some(el.clone()),
                wait_ms: None,
            },
            BrowserQaOp::Scroll {
                element_ref: None,
                dx: 0,
                dy: -400,
            },
            BrowserQaOp::Wait {
                until: WaitFor::Element {
                    role: "button".into(),
                    name: String::new(),
                },
                timeout_ms: Some(30_000),
            },
            BrowserQaOp::Screenshot {
                full_page: true,
                element_ref: None,
            },
            BrowserQaOp::Upload {
                element_ref: el,
                paths: vec!["/workspace/a.pdf".into()],
            },
            BrowserQaOp::Tabs {
                action: TabAction::New {
                    url: Some("https://example.com".into()),
                },
            },
        ];
        let mut messages: Vec<Message> = ops
            .into_iter()
            .map(|op| Message::BrowserQa { op })
            .collect();
        messages.push(Message::BrowserQaResult(BrowserQaOutput {
            ok: true,
            message: "switched".into(),
            url: Some("https://example.com/".into()),
            saved_path: None,
            tabs: vec![BrowserTab {
                tab_id: "tab-2".into(),
                url: "https://example.com/".into(),
                title: "Example".into(),
                active: true,
            }],
        }));
        for (id, message) in messages.into_iter().enumerate() {
            let frame = Frame {
                id: id as u64,
                message,
            };
            assert_eq!(
                decode_frame_bytes(&encode_frame(&frame).unwrap()).unwrap(),
                frame
            );
        }
    }

    #[test]
    fn desktop_frames_travel_as_byte_strings_and_never_print_their_pixels() {
        let pixels: Vec<u8> = (0..=255u8).cycle().take(200_000).collect();
        let frame = Frame {
            id: 7,
            message: Message::DesktopScreenshotResult {
                running: true,
                changed: true,
                width: 1280,
                height: 800,
                jpeg: ScreenBytes::from_vec(pixels.clone()),
            },
        };
        let encoded = encode_frame(&frame).unwrap();
        // A byte string costs its own length plus a small header; an array of numbers would cost
        // nearly twice as much and break the frame limit for large screens.
        assert!(encoded.len() < pixels.len() + 128, "{}", encoded.len());
        assert_eq!(decode_frame_bytes(&encoded).unwrap(), frame);

        let shown = format!("{:?}", frame.message);
        assert!(shown.contains("200000"), "{shown}");
        assert!(!shown.contains("255"), "pixels leaked into Debug: {shown}");

        let ask = Frame {
            id: 8,
            message: Message::DesktopScreenshot { force: true },
        };
        assert_eq!(
            decode_frame_bytes(&encode_frame(&ask).unwrap()).unwrap(),
            ask
        );
    }

    #[tokio::test]
    async fn async_read_frame_rejects_oversize_and_invalid_cbor() {
        use tokio::io::AsyncWriteExt;

        let (mut w, mut r) = tokio::io::duplex(64);
        w.write_all(&(MAX_FRAME_BYTES as u32 + 1).to_be_bytes())
            .await
            .unwrap();
        assert!(matches!(
            read_frame(&mut r).await,
            Err(ProtocolError::FrameTooLarge(_))
        ));

        let (mut w2, mut r2) = tokio::io::duplex(64);
        w2.write_all(&[0, 0, 0, 2, 0xff, 0xff]).await.unwrap();
        assert!(matches!(
            read_frame(&mut r2).await,
            Err(ProtocolError::InvalidCbor(_))
        ));
    }
}
