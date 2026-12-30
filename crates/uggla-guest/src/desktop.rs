//! The whole virtual desktop (`Xvfb :99`) as a JPEG, for Live View.
//!
//! A frame is read straight from the X server into memory, compared with the last one sent and
//! encoded only when the screen changed. Nothing here touches the disk: no screenshot tool, no
//! temp file. The desktop is started by the bot's `desktop_*` tools; until then there is no X
//! server, and the host shows the browser instead.

use std::fmt;

/// Display the bot computer's desktop runs on (see `uggla-agent`'s `desktop.rs`).
pub const DESKTOP_DISPLAY: &str = ":99";

/// JPEG quality for Live View: text stays readable, a full 1280x800 screen is about 110-150 KB.
pub const JPEG_QUALITY: u8 = 80;

/// Pixels as the X server returns them for a 24-bit TrueColor screen: 4 bytes per pixel, in
/// blue, green, red, unused order.
#[derive(Clone, PartialEq, Eq)]
pub struct RawScreen {
    pub width: u16,
    pub height: u16,
    pub bgrx: Vec<u8>,
}

impl fmt::Debug for RawScreen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawScreen")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("len", &self.bgrx.len())
            .finish_non_exhaustive()
    }
}

/// Reads the desktop's pixels. `Ok(None)` means no desktop is running.
pub trait DesktopCapture: Send {
    fn capture(&mut self) -> Result<Option<RawScreen>, String>;
}

/// What the guest answers to a `DesktopScreenshot` request.
#[derive(Clone, PartialEq, Eq)]
pub enum DesktopShot {
    NotRunning,
    Unchanged {
        width: u16,
        height: u16,
    },
    Frame {
        width: u16,
        height: u16,
        jpeg: Vec<u8>,
    },
}

impl fmt::Debug for DesktopShot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => f.write_str("NotRunning"),
            Self::Unchanged { width, height } => write!(f, "Unchanged({width}x{height})"),
            Self::Frame {
                width,
                height,
                jpeg,
            } => write!(f, "Frame({width}x{height}, {} bytes)", jpeg.len()),
        }
    }
}

/// The whole desktop as Live View sees it: its frames, and the person's mouse and keyboard on it
/// during take control.
pub struct Desktop {
    pub frames: DesktopFrames,
    pub input: crate::desktop_input::DesktopInput,
}

impl Desktop {
    #[must_use]
    pub fn new(frames: DesktopFrames, input: crate::desktop_input::DesktopInput) -> Self {
        Self { frames, input }
    }

    /// The real desktop on [`DESKTOP_DISPLAY`].
    #[must_use]
    pub fn x11() -> Self {
        Self::new(
            DesktopFrames::x11(),
            crate::desktop_input::DesktopInput::x11(),
        )
    }

    /// No desktop: no frames, and input is refused.
    #[must_use]
    pub fn none() -> Self {
        Self::new(
            DesktopFrames::none(),
            crate::desktop_input::DesktopInput::none(),
        )
    }
}

/// One desktop source plus the last screen sent, so an unchanged screen costs no encoding.
pub struct DesktopFrames {
    capture: Box<dyn DesktopCapture>,
    last: Option<RawScreen>,
}

impl DesktopFrames {
    #[must_use]
    pub fn new(capture: Box<dyn DesktopCapture>) -> Self {
        Self {
            capture,
            last: None,
        }
    }

    /// A frame of the X server on [`DESKTOP_DISPLAY`].
    #[must_use]
    pub fn x11() -> Self {
        Self::new(Box::new(X11Capture::new(DESKTOP_DISPLAY)))
    }

    /// A guest with no desktop at all (tests, and images built without one).
    #[must_use]
    pub fn none() -> Self {
        Self::new(Box::new(NoDesktop))
    }

    /// With `force` the current screen is always encoded, even when it has not changed.
    pub fn next(&mut self, force: bool) -> Result<DesktopShot, String> {
        let Some(screen) = self.capture.capture()? else {
            self.last = None;
            return Ok(DesktopShot::NotRunning);
        };
        if !force && self.last.as_ref() == Some(&screen) {
            return Ok(DesktopShot::Unchanged {
                width: screen.width,
                height: screen.height,
            });
        }
        let jpeg = encode_jpeg(&screen)?;
        let (width, height) = (screen.width, screen.height);
        self.last = Some(screen);
        Ok(DesktopShot::Frame {
            width,
            height,
            jpeg,
        })
    }
}

/// Encodes BGRX pixels as a baseline JPEG, in memory.
pub fn encode_jpeg(screen: &RawScreen) -> Result<Vec<u8>, String> {
    let expected = usize::from(screen.width) * usize::from(screen.height) * 4;
    if screen.width == 0 || screen.height == 0 || screen.bgrx.len() != expected {
        return Err(format!(
            "desktop capture returned {} bytes for {}x{}",
            screen.bgrx.len(),
            screen.width,
            screen.height
        ));
    }
    let mut out = Vec::with_capacity(expected / 16);
    jpeg_encoder::Encoder::new(&mut out, JPEG_QUALITY)
        .encode(
            &screen.bgrx,
            screen.width,
            screen.height,
            jpeg_encoder::ColorType::Bgra,
        )
        .map_err(|e| format!("encode desktop frame: {e}"))?;
    Ok(out)
}

struct NoDesktop;

impl DesktopCapture for NoDesktop {
    fn capture(&mut self) -> Result<Option<RawScreen>, String> {
        Ok(None)
    }
}

/// Reads the root window of a local X server over its Unix socket. The connection is opened on
/// the first frame after the server appears and dropped when it goes away, so a desktop started
/// or restarted later is picked up without restarting `sandboxd`.
pub struct X11Capture {
    display: String,
    conn: Option<(x11rb::rust_connection::RustConnection, usize)>,
}

impl X11Capture {
    #[must_use]
    pub fn new(display: &str) -> Self {
        Self {
            display: display.to_string(),
            conn: None,
        }
    }

    fn socket_path(&self) -> Option<std::path::PathBuf> {
        local_display_socket(&self.display)
    }
}

/// The desktop's screen, the same size the bot's desktop tools start it with.
pub const DESKTOP_SCREEN: &str = "1280x800x24";

/// How long a new X server gets to start answering.
const DESKTOP_START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// Starts the desktop (Xvfb and openbox on [`DESKTOP_DISPLAY`]) if no X server answers there
/// yet, the same way the bot's desktop tools do: local Unix socket only (`-nolisten tcp`), no
/// log files. Used before the browser is shown on the desktop.
pub async fn ensure_desktop_running() -> Result<(), String> {
    ensure_display(DESKTOP_DISPLAY, "Xvfb", "openbox", DESKTOP_START_TIMEOUT).await
}

/// Starts `xvfb` on `display` and then `window_manager` on it, unless an X server already
/// answers there. Fails if the server does not answer within `timeout`. A window manager that
/// will not start is not an error: windows still show, just without frames.
pub(crate) async fn ensure_display(
    display: &str,
    xvfb: &str,
    window_manager: &str,
    timeout: std::time::Duration,
) -> Result<(), String> {
    if local_display_socket(display).is_none() {
        return Err("the desktop display must be a local display such as :99".into());
    }
    if display_answers(display) {
        return Ok(());
    }
    spawn_and_reap(
        xvfb,
        &[display, "-screen", "0", DESKTOP_SCREEN, "-nolisten", "tcp"],
        None,
    )
    .map_err(|e| format!("could not start the desktop: {e}"))?;
    let deadline = tokio::time::Instant::now() + timeout;
    while !display_answers(display) {
        if tokio::time::Instant::now() >= deadline {
            return Err("the desktop did not start in time".into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    if let Err(e) = spawn_and_reap(window_manager, &[], Some(display)) {
        tracing::warn!(error = %e, "desktop started without a window manager");
    }
    Ok(())
}

/// True when an X server accepts a connection on `display`'s local socket.
fn display_answers(display: &str) -> bool {
    match local_display_socket(display) {
        Some(path) if path.exists() => x11rb::connect(Some(display)).is_ok(),
        _ => false,
    }
}

/// Starts a long-running desktop process with no input or output and reaps it when it exits,
/// so a desktop that is closed or crashes leaves no zombie behind.
fn spawn_and_reap(bin: &str, args: &[&str], display: Option<&str>) -> std::io::Result<()> {
    let mut cmd = tokio::process::Command::new(bin);
    for name in uggla_sandbox::child_env::private_names() {
        cmd.env_remove(name);
    }
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(false);
    if let Some(display) = display {
        cmd.env("DISPLAY", display);
    }
    let mut child = cmd.spawn()?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(())
}

/// `/tmp/.X11-unix/X99` for `:99`, or `None` for anything but a local display name. Checked
/// before connecting so a missing desktop costs one `stat`, and so a display name with a host
/// part (which would mean TCP) is never used.
pub(crate) fn local_display_socket(display: &str) -> Option<std::path::PathBuf> {
    let number = display.strip_prefix(':')?.split('.').next()?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(std::path::PathBuf::from(format!(
        "/tmp/.X11-unix/X{number}"
    )))
}

impl DesktopCapture for X11Capture {
    fn capture(&mut self) -> Result<Option<RawScreen>, String> {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};

        if self.conn.is_none() {
            match self.socket_path() {
                Some(path) if path.exists() => {}
                _ => return Ok(None),
            }
            // Only the local Unix socket: Xvfb runs with `-nolisten tcp`, and a display name with
            // a host part never reaches this point.
            match x11rb::connect(Some(&self.display)) {
                Ok(pair) => self.conn = Some(pair),
                Err(_) => return Ok(None),
            }
        }
        let Some((conn, screen_num)) = &self.conn else {
            return Ok(None);
        };
        let screen = &conn.setup().roots[*screen_num];
        let (root, width, height, depth) = (
            screen.root,
            screen.width_in_pixels,
            screen.height_in_pixels,
            screen.root_depth,
        );
        let reply = conn
            .get_image(ImageFormat::Z_PIXMAP, root, 0, 0, width, height, !0)
            .map_err(|e| e.to_string())
            .and_then(|cookie| cookie.reply().map_err(|e| e.to_string()));
        let image = match reply {
            Ok(image) => image,
            Err(_) => {
                // The X server stopped (or was restarted); reconnect on the next frame.
                self.conn = None;
                return Ok(None);
            }
        };
        if depth != 24 && depth != 32 {
            return Err(format!("desktop colour depth {depth} is not supported"));
        }
        Ok(Some(RawScreen {
            width,
            height,
            bgrx: image.data,
        }))
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::{DesktopCapture, RawScreen};

    /// Serves a fixed list of screens, then repeats the last.
    pub(crate) struct FakeCapture(pub Vec<Option<RawScreen>>);

    impl DesktopCapture for FakeCapture {
        fn capture(&mut self) -> Result<Option<RawScreen>, String> {
            Ok(if self.0.len() > 1 {
                self.0.remove(0)
            } else {
                self.0.first().cloned().flatten()
            })
        }
    }

    pub(crate) fn screen(fill: u8) -> RawScreen {
        RawScreen {
            width: 64,
            height: 40,
            bgrx: vec![fill; 64 * 40 * 4],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeCapture, screen};
    use super::*;

    #[test]
    fn sends_a_jpeg_only_when_the_screen_changes() {
        let mut frames = DesktopFrames::new(Box::new(FakeCapture(vec![
            Some(screen(10)),
            Some(screen(10)),
            Some(screen(200)),
        ])));
        match frames.next(false).unwrap() {
            DesktopShot::Frame {
                width,
                height,
                jpeg,
            } => {
                assert_eq!((width, height), (64, 40));
                assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF], "not a JPEG");
            }
            other => panic!("expected a frame, got {other:?}"),
        }
        assert_eq!(
            frames.next(false).unwrap(),
            DesktopShot::Unchanged {
                width: 64,
                height: 40
            }
        );
        assert!(matches!(
            frames.next(false).unwrap(),
            DesktopShot::Frame { .. }
        ));
        // Forced: the same screen is encoded again, for a viewer that just joined.
        assert!(matches!(
            frames.next(true).unwrap(),
            DesktopShot::Frame { .. }
        ));
    }

    #[test]
    fn a_desktop_that_stops_is_reported_and_its_return_is_sent_in_full() {
        let mut frames = DesktopFrames::new(Box::new(FakeCapture(vec![
            Some(screen(10)),
            None,
            Some(screen(10)),
        ])));
        assert!(matches!(
            frames.next(false).unwrap(),
            DesktopShot::Frame { .. }
        ));
        assert_eq!(frames.next(false).unwrap(), DesktopShot::NotRunning);
        assert!(matches!(
            frames.next(false).unwrap(),
            DesktopShot::Frame { .. }
        ));
    }

    #[test]
    fn a_guest_without_a_desktop_says_so() {
        assert_eq!(
            DesktopFrames::none().next(true).unwrap(),
            DesktopShot::NotRunning
        );
        let mut absent = X11Capture::new(":7391");
        assert_eq!(absent.capture().unwrap(), None);
        assert_eq!(X11Capture::new("evil.example:0").socket_path(), None);
    }

    #[test]
    fn a_short_capture_is_an_error_not_a_bad_image() {
        let bad = RawScreen {
            width: 64,
            height: 40,
            bgrx: vec![0; 10],
        };
        assert!(encode_jpeg(&bad).is_err());
    }

    #[test]
    fn debug_never_prints_pixels() {
        let shown = format!("{:?}", screen(77));
        assert!(!shown.contains("77, 77"), "{shown}");
        let shot = DesktopShot::Frame {
            width: 1,
            height: 1,
            jpeg: vec![42; 9],
        };
        assert_eq!(format!("{shot:?}"), "Frame(1x1, 9 bytes)");
    }

    /// Against a real X server: `Xvfb :99 -screen 0 1280x800x24 -nolisten tcp &` then
    /// `cargo test -p uggla-guest -- --ignored real_xvfb`.
    #[test]
    #[ignore = "needs Xvfb running on :99"]
    fn captures_a_real_xvfb_screen_in_memory() {
        let mut frames = DesktopFrames::x11();
        match frames.next(true).unwrap() {
            DesktopShot::Frame {
                width,
                height,
                jpeg,
            } => {
                assert_eq!((width, height), (1280, 800));
                assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
                assert!(jpeg.len() < 512 * 1024, "{} bytes", jpeg.len());
            }
            other => panic!("expected a frame from :99, got {other:?}"),
        }
        assert!(matches!(
            frames.next(false).unwrap(),
            DesktopShot::Unchanged { .. }
        ));
    }

    #[tokio::test]
    async fn only_a_local_display_is_ever_started() {
        for display in ["localhost:99", "10.0.0.1:0", "99", ":", ":9x"] {
            let err = ensure_display(display, "Xvfb", "openbox", std::time::Duration::ZERO)
                .await
                .unwrap_err();
            assert!(err.contains("local display"), "{display}: {err}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_desktop_that_cannot_start_is_a_plain_error() {
        let missing = ensure_display(
            ":187",
            "/nonexistent/Xvfb",
            "true",
            std::time::Duration::from_millis(200),
        )
        .await
        .unwrap_err();
        assert!(
            missing.starts_with("could not start the desktop"),
            "{missing}"
        );

        // A server that exits without ever answering.
        let silent = ensure_display(
            ":188",
            "true",
            "true",
            std::time::Duration::from_millis(300),
        )
        .await
        .unwrap_err();
        assert_eq!(silent, "the desktop did not start in time");
    }

    /// Starts a real desktop on `:96`, as the guest does before showing the browser there.
    /// `cargo test -p uggla-guest -- --ignored starts_a_real_desktop`.
    #[tokio::test]
    #[ignore = "needs Xvfb and openbox installed"]
    async fn starts_a_real_desktop_when_none_is_running() {
        let timeout = std::time::Duration::from_secs(8);
        ensure_display(":96", "Xvfb", "openbox", timeout)
            .await
            .unwrap();
        assert!(display_answers(":96"));
        // A second call finds it running and starts nothing.
        ensure_display(":96", "/nonexistent/Xvfb", "openbox", timeout)
            .await
            .unwrap();
        let mut capture = X11Capture::new(":96");
        let shot = capture.capture().unwrap().expect("a frame");
        assert_eq!((shot.width, shot.height), (1280, 800));
        let _ = std::process::Command::new("pkill")
            .args(["-f", "Xvfb :96"])
            .status();
    }
}
