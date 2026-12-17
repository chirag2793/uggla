//! Take-control mouse and keyboard for the whole desktop (`DISPLAY=:99`).
//!
//! The host forwards a person's clicks, keys and wheel movement here only while they hold a
//! control lease and Live View shows the desktop. Input goes to the X server with the XTest
//! extension over the local Unix socket, so no tool is spawned and no port is opened.
//!
//! Every key and button that is down is remembered, so [`DesktopInput::release_all`] can let go
//! of them when the person hands back control, closes Live View or loses the lease. Without it a
//! held Ctrl or Shift would stay down for the bot.
//!
//! Keys are never logged and never appear in an error message.

use std::fmt;

/// What the X server needs to do for one person's input. [`X11Input`] is the real one; tests
/// use a recording fake.
pub trait InputSink: Send {
    /// The screen size in pixels.
    fn screen_size(&mut self) -> Result<(u16, u16), String>;
    fn motion(&mut self, x: u16, y: u16) -> Result<(), String>;
    /// `button` is an X button number: 1 left, 2 middle, 3 right, 4 to 7 the wheel.
    fn button(&mut self, button: u8, pressed: bool) -> Result<(), String>;
    /// A keycode that types `keysym`, and whether it needs Shift for that.
    fn keycode_for(&mut self, keysym: u32) -> Result<Option<(u8, bool)>, String>;
    /// Binds `keysym` to a spare keycode, for a character the keyboard map does not have.
    fn bind_spare(&mut self, keysym: u32) -> Result<u8, String>;
    fn key(&mut self, keycode: u8, pressed: bool) -> Result<(), String>;
    fn flush(&mut self) -> Result<(), String>;
}

/// The error for a key that has no X keysym. It never names the key.
pub const UNSUPPORTED_KEY: &str = "this key is not supported on the desktop";
const NO_DESKTOP: &str = "no desktop is running";

/// DOM wheel pixels per wheel click.
const SCROLL_STEP: i32 = 100;
/// The most wheel clicks one scroll message can send, so a huge delta cannot flood the display.
const MAX_SCROLL_CLICKS: i32 = 10;

const KEYSYM_SHIFT_L: u32 = 0xffe1;

#[derive(Clone)]
struct HeldKey {
    key: String,
    keycode: u8,
    added_shift: Option<u8>,
}

/// The person's input on the desktop and what they still hold down.
pub struct DesktopInput {
    sink: Option<Box<dyn InputSink>>,
    held_keys: Vec<HeldKey>,
    held_buttons: Vec<u8>,
    scroll_x: i32,
    scroll_y: i32,
}

impl fmt::Debug for DesktopInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Counts only: which keys are down is what the person is typing.
        f.debug_struct("DesktopInput")
            .field("held_keys", &self.held_keys.len())
            .field("held_buttons", &self.held_buttons.len())
            .finish()
    }
}

impl DesktopInput {
    #[must_use]
    pub fn new(sink: Box<dyn InputSink>) -> Self {
        Self {
            sink: Some(sink),
            held_keys: Vec::new(),
            held_buttons: Vec::new(),
            scroll_x: 0,
            scroll_y: 0,
        }
    }

    /// Input for the real desktop on [`crate::desktop::DESKTOP_DISPLAY`].
    #[must_use]
    pub fn x11() -> Self {
        Self::new(Box::new(X11Input::new(crate::desktop::DESKTOP_DISPLAY)))
    }

    /// For guests without a desktop: input is refused and there is never anything to release.
    #[must_use]
    pub fn none() -> Self {
        Self {
            sink: None,
            held_keys: Vec::new(),
            held_buttons: Vec::new(),
            scroll_x: 0,
            scroll_y: 0,
        }
    }

    fn sink(&mut self) -> Result<&mut Box<dyn InputSink>, String> {
        self.sink.as_mut().ok_or_else(|| NO_DESKTOP.to_string())
    }

    /// A click at `(x, y)` in screen pixels, clamped to the screen. `button` uses the DOM
    /// numbering: 0 left, 1 middle, 2 right, 3 back, 4 forward.
    pub fn pointer(&mut self, x: u32, y: u32, button: u8) -> Result<(), String> {
        let x_button = x_button_for(button);
        let sink = self.sink()?;
        let (width, height) = sink.screen_size()?;
        let (x, y) = clamp_to_screen(x, y, width, height);
        sink.motion(x, y)?;
        sink.button(x_button, true)?;
        self.held_buttons.push(x_button);
        let sink = self.sink()?;
        sink.button(x_button, false)?;
        sink.flush()?;
        self.held_buttons.retain(|b| *b != x_button);
        Ok(())
    }

    /// Wheel movement in DOM pixels. Small movements add up until they make a whole click.
    pub fn scroll(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        self.sink()?;
        let (clicks_y, rest_y) = wheel_clicks(carry(self.scroll_y, dy));
        let (clicks_x, rest_x) = wheel_clicks(carry(self.scroll_x, dx));
        self.scroll_y = rest_y;
        self.scroll_x = rest_x;
        let sink = self.sink()?;
        for (clicks, back, forward) in [(clicks_y, 4, 5), (clicks_x, 6, 7)] {
            let button = if clicks < 0 { back } else { forward };
            for _ in 0..clicks.unsigned_abs() {
                sink.button(button, true)?;
                sink.button(button, false)?;
            }
        }
        sink.flush()
    }

    /// One DOM `KeyboardEvent.key`, pressed or released.
    pub fn key(&mut self, key: &str, pressed: bool) -> Result<(), String> {
        let keysym = keysym_for(key).ok_or_else(|| UNSUPPORTED_KEY.to_string())?;
        if pressed {
            self.press(key, keysym)
        } else {
            self.release(key, keysym)
        }
    }

    fn press(&mut self, key: &str, keysym: u32) -> Result<(), String> {
        let shift_down = self
            .held_keys
            .iter()
            .any(|k| k.key == "Shift" || k.added_shift.is_some());
        let sink = self.sink()?;
        let (keycode, shifted) = match sink.keycode_for(keysym)? {
            Some(found) => found,
            None => (sink.bind_spare(keysym)?, false),
        };
        // "A" without Shift held (Caps Lock, or a key typed by a layout we do not mirror) still
        // needs Shift on the X side to come out as "A".
        let added_shift = if shifted && !shift_down {
            match sink.keycode_for(KEYSYM_SHIFT_L)? {
                Some((shift, _)) => {
                    sink.key(shift, true)?;
                    Some(shift)
                }
                None => None,
            }
        } else {
            None
        };
        // Remembered before the press is sent, so a failed press is still let go of later.
        // A key held down repeats with more presses; it is still one held key.
        if !self.held_keys.iter().any(|k| k.keycode == keycode) {
            self.held_keys.push(HeldKey {
                key: key.to_string(),
                keycode,
                added_shift,
            });
        }
        self.sink()?.key(keycode, true)?;
        self.sink()?.flush()
    }

    fn release(&mut self, key: &str, keysym: u32) -> Result<(), String> {
        // Match by the key first, then by its keycode: Shift can be let go before the letter,
        // and then the release says "a" for a press that said "A".
        let index = match self.held_keys.iter().position(|k| k.key == key) {
            Some(i) => Some(i),
            None => {
                let keycode = match self.sink()?.keycode_for(keysym)? {
                    Some((keycode, _)) => keycode,
                    None => return Ok(()),
                };
                self.held_keys.iter().position(|k| k.keycode == keycode)
            }
        };
        let Some(index) = index else {
            // Not held (its press went elsewhere): nothing to let go of.
            return Ok(());
        };
        let held = self.held_keys.remove(index);
        let sink = self.sink()?;
        sink.key(held.keycode, false)?;
        if let Some(shift) = held.added_shift {
            sink.key(shift, false)?;
        }
        sink.flush()
    }

    /// Lets go of every key and button still down, newest first. Safe to call at any time.
    pub fn release_all(&mut self) -> Result<(), String> {
        self.scroll_x = 0;
        self.scroll_y = 0;
        if self.held_keys.is_empty() && self.held_buttons.is_empty() {
            return Ok(());
        }
        let keys = std::mem::take(&mut self.held_keys);
        let buttons = std::mem::take(&mut self.held_buttons);
        let Some(sink) = self.sink.as_mut() else {
            return Ok(());
        };
        let mut first_err = None;
        for held in keys.iter().rev() {
            // The key, then any Shift added for it.
            for keycode in std::iter::once(held.keycode).chain(held.added_shift) {
                if let Err(e) = sink.key(keycode, false) {
                    first_err.get_or_insert(e);
                }
            }
        }
        for button in buttons.iter().rev() {
            if let Err(e) = sink.button(*button, false) {
                first_err.get_or_insert(e);
            }
        }
        if let Err(e) = sink.flush() {
            first_err.get_or_insert(e);
        }
        first_err.map_or(Ok(()), Err)
    }

    /// How many keys and buttons are down, for tests and status.
    #[must_use]
    pub fn held(&self) -> usize {
        self.held_keys.len() + self.held_buttons.len()
    }
}

/// Clamps a point to the screen, so a click from a stale or resized frame still lands on it.
#[must_use]
pub fn clamp_to_screen(x: u32, y: u32, width: u16, height: u16) -> (u16, u16) {
    let max_x = u32::from(width.saturating_sub(1));
    let max_y = u32::from(height.saturating_sub(1));
    // Both fit in u16 after `min`, since they are at most `width - 1` and `height - 1`.
    (
        u16::try_from(x.min(max_x)).unwrap_or(u16::MAX),
        u16::try_from(y.min(max_y)).unwrap_or(u16::MAX),
    )
}

/// DOM mouse button to X button.
#[must_use]
pub fn x_button_for(dom_button: u8) -> u8 {
    match dom_button {
        1 => 2,
        2 => 3,
        3 => 8,
        4 => 9,
        _ => 1,
    }
}

/// Adds a new wheel movement to what was left over, dropping the leftover when the direction
/// turns, so scrolling back responds at once.
fn carry(left_over: i32, delta: i32) -> i32 {
    if left_over.signum() * delta.signum() < 0 {
        delta
    } else {
        left_over.saturating_add(delta)
    }
}

/// Whole wheel clicks in `delta` DOM pixels (negative is up or left) and what is left over.
fn wheel_clicks(delta: i32) -> (i32, i32) {
    let clicks = (delta / SCROLL_STEP).clamp(-MAX_SCROLL_CLICKS, MAX_SCROLL_CLICKS);
    let rest = if clicks.abs() == MAX_SCROLL_CLICKS {
        0
    } else {
        delta - clicks * SCROLL_STEP
    };
    (clicks, rest)
}

/// The X keysym for a DOM `KeyboardEvent.key` value, or `None` when there is none.
#[must_use]
pub fn keysym_for(key: &str) -> Option<u32> {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let code = u32::from(c);
        return match code {
            // Latin-1 keysyms are the code point itself.
            0x20..=0x7e | 0xa0..=0xff => Some(code),
            // Control characters are not keys a person types.
            0..=0x1f | 0x7f..=0x9f => None,
            _ => Some(0x0100_0000 | code),
        };
    }
    let named = match key {
        "Enter" => 0xff0d,
        "Tab" => 0xff09,
        "Backspace" => 0xff08,
        "Escape" => 0xff1b,
        "Delete" => 0xffff,
        "Insert" => 0xff63,
        "Home" => 0xff50,
        "End" => 0xff57,
        "PageUp" => 0xff55,
        "PageDown" => 0xff56,
        "ArrowLeft" => 0xff51,
        "ArrowUp" => 0xff52,
        "ArrowRight" => 0xff53,
        "ArrowDown" => 0xff54,
        "Shift" => KEYSYM_SHIFT_L,
        "Control" => 0xffe3,
        "Alt" => 0xffe9,
        "AltGraph" => 0xfe03,
        "Meta" | "OS" | "Super" => 0xffeb,
        "CapsLock" => 0xffe5,
        "NumLock" => 0xff7f,
        "ScrollLock" => 0xff14,
        "Pause" => 0xff13,
        "PrintScreen" => 0xff61,
        "ContextMenu" => 0xff67,
        "Spacebar" => 0x20,
        _ => {
            let n: u32 = key.strip_prefix('F')?.parse().ok()?;
            return (1..=24).contains(&n).then(|| 0xffbd + n);
        }
    };
    Some(named)
}

/// XTest input on a local X server. Connects on first use, and again after the server restarts.
pub struct X11Input {
    display: String,
    conn: Option<X11InputConn>,
}

struct X11InputConn {
    conn: x11rb::rust_connection::RustConnection,
    root: u32,
    width: u16,
    height: u16,
    min_keycode: u8,
    per_keycode: u8,
    keysyms: Vec<u32>,
}

impl X11Input {
    #[must_use]
    pub fn new(display: &str) -> Self {
        Self {
            display: display.to_string(),
            conn: None,
        }
    }

    fn conn(&mut self) -> Result<&mut X11InputConn, String> {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xtest::ConnectionExt as _;

        if self.conn.is_none() {
            match crate::desktop::local_display_socket(&self.display) {
                Some(path) if path.exists() => {}
                _ => return Err(NO_DESKTOP.into()),
            }
            let (conn, screen_num) =
                x11rb::connect(Some(&self.display)).map_err(|_| NO_DESKTOP.to_string())?;
            conn.xtest_get_version(2, 2)
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|_| "the desktop has no XTest extension".to_string())?;
            let screen = &conn.setup().roots[screen_num];
            let (root, width, height) =
                (screen.root, screen.width_in_pixels, screen.height_in_pixels);
            let min_keycode = conn.setup().min_keycode;
            let mut c = X11InputConn {
                conn,
                root,
                width,
                height,
                min_keycode,
                per_keycode: 0,
                keysyms: Vec::new(),
            };
            c.load_keymap()?;
            self.conn = Some(c);
        }
        self.conn.as_mut().ok_or_else(|| NO_DESKTOP.to_string())
    }

    /// Runs `f` on the connection, and drops the connection if the X server went away, so the
    /// next call reconnects.
    fn with<T>(
        &mut self,
        f: impl FnOnce(&mut X11InputConn) -> Result<T, String>,
    ) -> Result<T, String> {
        let out = f(self.conn()?);
        if out.is_err() {
            self.conn = None;
        }
        out
    }
}

impl X11InputConn {
    fn load_keymap(&mut self) -> Result<(), String> {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;
        let max = self.conn.setup().max_keycode;
        let count = max.saturating_sub(self.min_keycode).saturating_add(1);
        let reply = self
            .conn
            .get_keyboard_mapping(self.min_keycode, count)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        self.per_keycode = reply.keysyms_per_keycode;
        self.keysyms = reply.keysyms;
        Ok(())
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<(), String> {
        use x11rb::protocol::xtest::ConnectionExt as _;
        self.conn
            .xtest_fake_input(kind, detail, 0, self.root, x, y, 0)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

impl InputSink for X11Input {
    fn screen_size(&mut self) -> Result<(u16, u16), String> {
        self.with(|c| Ok((c.width, c.height)))
    }

    fn motion(&mut self, x: u16, y: u16) -> Result<(), String> {
        let x = i16::try_from(x).unwrap_or(i16::MAX);
        let y = i16::try_from(y).unwrap_or(i16::MAX);
        self.with(|c| c.fake(x11rb::protocol::xproto::MOTION_NOTIFY_EVENT, 0, x, y))
    }

    fn button(&mut self, button: u8, pressed: bool) -> Result<(), String> {
        use x11rb::protocol::xproto::{BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT};
        let kind = if pressed {
            BUTTON_PRESS_EVENT
        } else {
            BUTTON_RELEASE_EVENT
        };
        self.with(|c| c.fake(kind, button, 0, 0))
    }

    fn keycode_for(&mut self, keysym: u32) -> Result<Option<(u8, bool)>, String> {
        self.with(|c| {
            Ok(find_keycode(
                &c.keysyms,
                c.per_keycode,
                c.min_keycode,
                keysym,
            ))
        })
    }

    fn bind_spare(&mut self, keysym: u32) -> Result<u8, String> {
        use x11rb::protocol::xproto::ConnectionExt as _;
        self.with(|c| {
            let keycode = spare_keycode(&c.keysyms, c.per_keycode, c.min_keycode)
                .ok_or_else(|| UNSUPPORTED_KEY.to_string())?;
            let mut syms = vec![0u32; usize::from(c.per_keycode.max(2))];
            syms[0] = keysym;
            syms[1] = keysym;
            c.conn
                .change_keyboard_mapping(1, keycode, c.per_keycode.max(2), &syms)
                .map_err(|e| e.to_string())?;
            // A round trip, so the new mapping is in place before the key press arrives.
            c.conn
                .get_input_focus()
                .map_err(|e| e.to_string())?
                .reply()
                .map_err(|e| e.to_string())?;
            c.load_keymap()?;
            Ok(keycode)
        })
    }

    fn key(&mut self, keycode: u8, pressed: bool) -> Result<(), String> {
        use x11rb::protocol::xproto::{KEY_PRESS_EVENT, KEY_RELEASE_EVENT};
        let kind = if pressed {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        self.with(|c| c.fake(kind, keycode, 0, 0))
    }

    fn flush(&mut self) -> Result<(), String> {
        // A round trip, not just a flush: the input has been applied when this returns, so the
        // next frame shows it and a later release cannot overtake it.
        use x11rb::protocol::xproto::ConnectionExt as _;
        self.with(|c| {
            c.conn
                .get_input_focus()
                .map_err(|e| e.to_string())?
                .reply()
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
    }
}

/// The keycode that types `keysym` without Shift, or else with Shift.
fn find_keycode(keysyms: &[u32], per: u8, min_keycode: u8, keysym: u32) -> Option<(u8, bool)> {
    let per = usize::from(per);
    if per == 0 {
        return None;
    }
    for level in 0..per.min(2) {
        for (i, syms) in keysyms.chunks(per).enumerate() {
            if syms.get(level) == Some(&keysym) {
                let keycode = u8::try_from(usize::from(min_keycode) + i).ok()?;
                return Some((keycode, level == 1));
            }
        }
    }
    None
}

/// The highest keycode with no keysyms, kept for characters the keyboard map lacks.
fn spare_keycode(keysyms: &[u32], per: u8, min_keycode: u8) -> Option<u8> {
    let per = usize::from(per);
    if per == 0 {
        return None;
    }
    keysyms
        .chunks(per)
        .enumerate()
        .rev()
        .find(|(_, syms)| syms.iter().all(|s| *s == 0))
        .and_then(|(i, _)| u8::try_from(usize::from(min_keycode) + i).ok())
}

#[cfg(test)]
pub(crate) mod fake {
    use super::InputSink;
    use std::sync::{Arc, Mutex};

    /// One thing the fake X server was asked to do.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum Event {
        Motion(u16, u16),
        Button(u8, bool),
        Key(u8, bool),
    }

    /// A 1280x800 screen with a tiny US keymap: `a`/`A` on 38, `1`/`!` on 10, Shift on 50,
    /// Control on 37, Return on 36, and keycode 200 free.
    pub(crate) struct FakeInput {
        pub(crate) events: Arc<Mutex<Vec<Event>>>,
        pub(crate) spare: Option<(u8, u32)>,
    }

    impl FakeInput {
        pub(crate) fn new() -> (Self, Arc<Mutex<Vec<Event>>>) {
            let events = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    events: Arc::clone(&events),
                    spare: None,
                },
                events,
            )
        }

        fn push(&self, e: Event) {
            self.events.lock().unwrap().push(e);
        }
    }

    impl InputSink for FakeInput {
        fn screen_size(&mut self) -> Result<(u16, u16), String> {
            Ok((1280, 800))
        }
        fn motion(&mut self, x: u16, y: u16) -> Result<(), String> {
            self.push(Event::Motion(x, y));
            Ok(())
        }
        fn button(&mut self, button: u8, pressed: bool) -> Result<(), String> {
            self.push(Event::Button(button, pressed));
            Ok(())
        }
        fn keycode_for(&mut self, keysym: u32) -> Result<Option<(u8, bool)>, String> {
            Ok(match keysym {
                0x61 => Some((38, false)),
                0x41 => Some((38, true)),
                0x31 => Some((10, false)),
                0x21 => Some((10, true)),
                0xffe1 => Some((50, false)),
                0xffe3 => Some((37, false)),
                0xff0d => Some((36, false)),
                other => self
                    .spare
                    .filter(|(_, sym)| *sym == other)
                    .map(|(kc, _)| (kc, false)),
            })
        }
        fn bind_spare(&mut self, keysym: u32) -> Result<u8, String> {
            self.spare = Some((200, keysym));
            Ok(200)
        }
        fn key(&mut self, keycode: u8, pressed: bool) -> Result<(), String> {
            self.push(Event::Key(keycode, pressed));
            Ok(())
        }
        fn flush(&mut self) -> Result<(), String> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Event, FakeInput};
    use super::*;

    fn input() -> (DesktopInput, std::sync::Arc<std::sync::Mutex<Vec<Event>>>) {
        let (sink, events) = FakeInput::new();
        (DesktopInput::new(Box::new(sink)), events)
    }

    fn take(events: &std::sync::Arc<std::sync::Mutex<Vec<Event>>>) -> Vec<Event> {
        std::mem::take(&mut *events.lock().unwrap())
    }

    #[test]
    fn a_click_moves_then_presses_and_releases_the_right_button() {
        let (mut input, events) = input();
        input.pointer(640, 400, 0).unwrap();
        input.pointer(10, 20, 2).unwrap();
        assert_eq!(
            take(&events),
            vec![
                Event::Motion(640, 400),
                Event::Button(1, true),
                Event::Button(1, false),
                Event::Motion(10, 20),
                Event::Button(3, true),
                Event::Button(3, false),
            ]
        );
        assert_eq!(input.held(), 0);
    }

    #[test]
    fn clicks_outside_the_screen_land_on_its_edge() {
        assert_eq!(clamp_to_screen(5000, 5000, 1280, 800), (1279, 799));
        assert_eq!(clamp_to_screen(0, 0, 1280, 800), (0, 0));
        assert_eq!(clamp_to_screen(1279, 799, 1280, 800), (1279, 799));
        let (mut input, events) = input();
        input.pointer(99_999, 12, 0).unwrap();
        assert_eq!(take(&events)[0], Event::Motion(1279, 12));
    }

    #[test]
    fn dom_buttons_map_to_x_buttons() {
        assert_eq!(x_button_for(0), 1);
        assert_eq!(x_button_for(1), 2);
        assert_eq!(x_button_for(2), 3);
        assert_eq!(x_button_for(3), 8);
        assert_eq!(x_button_for(4), 9);
        assert_eq!(x_button_for(77), 1);
    }

    #[test]
    fn dom_keys_map_to_x_keysyms() {
        assert_eq!(keysym_for("a"), Some(0x61));
        assert_eq!(keysym_for("A"), Some(0x41));
        assert_eq!(keysym_for(" "), Some(0x20));
        assert_eq!(keysym_for("é"), Some(0xe9));
        assert_eq!(keysym_for("€"), Some(0x0100_20ac));
        assert_eq!(keysym_for("Enter"), Some(0xff0d));
        assert_eq!(keysym_for("Backspace"), Some(0xff08));
        assert_eq!(keysym_for("ArrowLeft"), Some(0xff51));
        assert_eq!(keysym_for("Shift"), Some(0xffe1));
        assert_eq!(keysym_for("Control"), Some(0xffe3));
        assert_eq!(keysym_for("Alt"), Some(0xffe9));
        assert_eq!(keysym_for("Meta"), Some(0xffeb));
        assert_eq!(keysym_for("F1"), Some(0xffbe));
        assert_eq!(keysym_for("F12"), Some(0xffc9));
        assert_eq!(keysym_for("F25"), None);
        assert_eq!(keysym_for("Dead"), None);
        assert_eq!(keysym_for("Unidentified"), None);
        assert_eq!(keysym_for("\u{7}"), None);
    }

    #[test]
    fn modifiers_stay_down_until_released() {
        let (mut input, events) = input();
        input.key("Control", true).unwrap();
        input.key("a", true).unwrap();
        input.key("a", false).unwrap();
        input.key("Control", false).unwrap();
        assert_eq!(
            take(&events),
            vec![
                Event::Key(37, true),
                Event::Key(38, true),
                Event::Key(38, false),
                Event::Key(37, false),
            ]
        );
        assert_eq!(input.held(), 0);
    }

    #[test]
    fn a_shifted_character_without_shift_held_gets_shift_added_and_removed() {
        let (mut input, events) = input();
        input.key("!", true).unwrap();
        input.key("!", false).unwrap();
        assert_eq!(
            take(&events),
            vec![
                Event::Key(50, true),
                Event::Key(10, true),
                Event::Key(10, false),
                Event::Key(50, false),
            ]
        );
    }

    #[test]
    fn with_shift_held_the_capital_uses_the_persons_shift() {
        let (mut input, events) = input();
        input.key("Shift", true).unwrap();
        input.key("A", true).unwrap();
        // Shift let go first: the release then says "a".
        input.key("Shift", false).unwrap();
        input.key("a", false).unwrap();
        assert_eq!(
            take(&events),
            vec![
                Event::Key(50, true),
                Event::Key(38, true),
                Event::Key(50, false),
                Event::Key(38, false),
            ]
        );
        assert_eq!(input.held(), 0);
    }

    #[test]
    fn a_character_missing_from_the_keymap_uses_a_spare_keycode() {
        let (mut input, events) = input();
        input.key("€", true).unwrap();
        input.key("€", false).unwrap();
        assert_eq!(
            take(&events),
            vec![Event::Key(200, true), Event::Key(200, false)]
        );
    }

    #[test]
    fn unknown_keys_are_refused_without_naming_them() {
        let (mut input, events) = input();
        let err = input.key("Unidentified", true).unwrap_err();
        assert_eq!(err, UNSUPPORTED_KEY);
        assert!(!err.contains("Unidentified"));
        assert!(take(&events).is_empty());
    }

    #[test]
    fn release_all_lets_go_of_every_held_key_newest_first() {
        let (mut input, events) = input();
        input.key("Control", true).unwrap();
        input.key("Shift", true).unwrap();
        input.key("A", true).unwrap();
        assert_eq!(input.held(), 3);
        take(&events);
        input.release_all().unwrap();
        assert_eq!(
            take(&events),
            vec![
                Event::Key(38, false),
                Event::Key(50, false),
                Event::Key(37, false),
            ]
        );
        assert_eq!(input.held(), 0);
        // A second release has nothing to do.
        input.release_all().unwrap();
        assert!(take(&events).is_empty());
    }

    #[test]
    fn release_all_also_drops_an_added_shift() {
        let (mut input, events) = input();
        input.key("A", true).unwrap();
        take(&events);
        input.release_all().unwrap();
        assert_eq!(
            take(&events),
            vec![Event::Key(38, false), Event::Key(50, false)]
        );
    }

    #[test]
    fn a_repeating_key_is_held_once() {
        let (mut input, _events) = input();
        input.key("a", true).unwrap();
        input.key("a", true).unwrap();
        input.key("a", true).unwrap();
        assert_eq!(input.held(), 1);
        input.key("a", false).unwrap();
        assert_eq!(input.held(), 0);
    }

    #[test]
    fn scroll_turns_pixels_into_wheel_clicks() {
        let (mut input, events) = input();
        input.scroll(0, 250).unwrap();
        assert_eq!(
            take(&events),
            vec![
                Event::Button(5, true),
                Event::Button(5, false),
                Event::Button(5, true),
                Event::Button(5, false),
            ]
        );
        // The 50 left over plus 60 makes one more click.
        input.scroll(0, 60).unwrap();
        assert_eq!(
            take(&events),
            vec![Event::Button(5, true), Event::Button(5, false)]
        );
        input.scroll(-100, -100).unwrap();
        assert_eq!(
            take(&events),
            vec![
                Event::Button(4, true),
                Event::Button(4, false),
                Event::Button(6, true),
                Event::Button(6, false),
            ]
        );
        input.scroll(0, i32::MAX).unwrap();
        assert_eq!(take(&events).len(), 20, "at most ten clicks a message");
    }

    #[test]
    fn a_guest_without_a_desktop_refuses_input_but_releases_cleanly() {
        let mut input = DesktopInput::none();
        assert_eq!(input.pointer(1, 1, 0).unwrap_err(), NO_DESKTOP);
        assert_eq!(input.key("a", true).unwrap_err(), NO_DESKTOP);
        assert!(input.scroll(0, 100).is_err());
        input.release_all().unwrap();
    }

    #[test]
    fn debug_never_shows_held_keys() {
        let (mut input, _events) = input();
        input.key("a", true).unwrap();
        let shown = format!("{input:?}");
        assert!(shown.contains("held_keys: 1"));
        assert!(!shown.contains("\"a\""));
    }

    #[test]
    fn keymap_lookup_prefers_the_unshifted_level_and_finds_a_spare() {
        // Keycodes 8..=11, two keysyms each: 8 = a/A, 9 = 1/!, 10 = empty, 11 = A only.
        let map = [0x61, 0x41, 0x31, 0x21, 0, 0, 0x41, 0];
        assert_eq!(find_keycode(&map, 2, 8, 0x61), Some((8, false)));
        assert_eq!(find_keycode(&map, 2, 8, 0x21), Some((9, true)));
        assert_eq!(find_keycode(&map, 2, 8, 0x41), Some((11, false)));
        assert_eq!(find_keycode(&map, 2, 8, 0xe9), None);
        assert_eq!(spare_keycode(&map, 2, 8), Some(10));
        assert_eq!(find_keycode(&map, 0, 8, 0x61), None);
    }

    /// Needs Xvfb on `:99` (see the desktop module's ignored test).
    #[test]
    #[ignore = "needs Xvfb on :99"]
    fn types_and_clicks_on_a_real_xvfb_desktop() {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;

        let (conn, screen_num) = x11rb::connect(Some(":99")).expect("Xvfb on :99");
        let root = conn.setup().roots[screen_num].root;
        let keys_down = || -> usize {
            let map = conn.query_keymap().unwrap().reply().unwrap().keys;
            map.iter().map(|b| b.count_ones() as usize).sum()
        };

        let mut input = DesktopInput::x11();
        input.pointer(123, 77, 0).unwrap();
        let at = conn.query_pointer(root).unwrap().reply().unwrap();
        assert_eq!((at.root_x, at.root_y), (123, 77));
        input.pointer(9999, 9999, 2).unwrap();
        let at = conn.query_pointer(root).unwrap().reply().unwrap();
        assert_eq!((at.root_x, at.root_y), (1279, 799));

        input.key("Shift", true).unwrap();
        input.key("A", true).unwrap();
        assert_eq!(keys_down(), 2);
        input.key("A", false).unwrap();
        input.key("Shift", false).unwrap();
        assert_eq!(keys_down(), 0);

        // A character the default keymap lacks, and a modifier, both still down...
        input.key("€", true).unwrap();
        input.key("Control", true).unwrap();
        assert_eq!(keys_down(), 2);
        // ...until hand back lets go of them.
        input.release_all().unwrap();
        assert_eq!(input.held(), 0);
        assert_eq!(keys_down(), 0);
        input.scroll(0, 300).unwrap();
    }
}
