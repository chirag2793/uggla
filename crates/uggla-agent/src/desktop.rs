//! A graphical desktop inside the bot's computer: a virtual screen, a window manager and the
//! tools to open apps, see windows, click, type and take screenshots.
//!
//! Every tool is a short shell script run in the guest, so nothing here needs a new host
//! protocol and nothing runs outside the container's existing limits (no root, no network
//! except the filtered proxy). The screen starts the first time a tool needs it.

use serde_json::{Value, json};
use uggla_llm::ToolDefinition;

pub const DISPLAY: &str = ":99";
const SCREEN: &str = "1280x800x24";
/// Where screenshots are written, under the bot's workspace.
pub const SHOT_DIR: &str = "/workspace/screenshots";
const MAX_TYPED_CHARS: usize = 4_000;
const MAX_COMMAND_CHARS: usize = 2_000;

pub const RUN: &str = "desktop_run";
pub const WINDOWS: &str = "desktop_windows";
pub const SCREENSHOT: &str = "desktop_screenshot";
pub const CLICK: &str = "desktop_click";
pub const TYPE: &str = "desktop_type";
pub const KEY: &str = "desktop_key";
pub const FOCUS: &str = "desktop_focus";

/// Largest screenshot passed on to the model, in bytes. A 1280x800 PNG is usually well under this.
pub const MAX_SCREENSHOT_BYTES: usize = 4 * 1024 * 1024;

/// Finds the file a successful screenshot saved, as a path relative to the workspace, from the
/// tool's own output. Returns nothing for anything that isn't a plain `screenshots/shot-*.png`.
pub fn saved_screenshot_path(output: &str) -> Option<&str> {
    let prefix = "saved /workspace/";
    let line = output.lines().find(|l| l.starts_with(prefix))?;
    let rel = line[prefix.len()..].trim();
    let name = rel.strip_prefix("screenshots/shot-")?;
    let ok = name.ends_with(".png")
        && name.len() > 4
        && name[..name.len() - 4].chars().all(|c| c.is_ascii_digit());
    ok.then_some(rel)
}

#[must_use]
pub fn is_desktop_tool(name: &str) -> bool {
    matches!(
        name,
        RUN | WINDOWS | SCREENSHOT | CLICK | TYPE | KEY | FOCUS
    )
}

/// Looking does not change anything, so a repeated look is safe.
#[must_use]
pub fn is_idempotent(name: &str) -> bool {
    matches!(name, WINDOWS | SCREENSHOT)
}

/// Single-quotes `text` for the shell.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Starts the screen and window manager if they are not already running.
fn ensure_screen() -> String {
    format!(
        r#"export DISPLAY={DISPLAY}
mkdir -p /workspace/.tmp {SHOT_DIR}
if ! xdotool getmouselocation >/dev/null 2>&1; then
  setsid Xvfb {DISPLAY} -screen 0 {SCREEN} -nolisten tcp >/workspace/.tmp/xvfb.log 2>&1 </dev/null &
  i=0; while [ $i -lt 40 ]; do xdotool getmouselocation >/dev/null 2>&1 && break; i=$((i+1)); sleep 0.2; done
  setsid openbox >/workspace/.tmp/openbox.log 2>&1 </dev/null &
  sleep 0.5
fi
"#
    )
}

/// Lists the windows that have a title, one per line, with where they are on the screen.
const LIST_WINDOWS: &str = r#"for w in $(xdotool search --onlyvisible --name '.' 2>/dev/null); do
  n=$(xdotool getwindowname "$w" 2>/dev/null)
  [ -z "$n" ] && continue
  g=$(xdotool getwindowgeometry --shell "$w" 2>/dev/null | tr '\n' ' ')
  echo "window $w: \"$n\" $g"
done"#;

fn int(args: &Value, key: &str) -> Result<i64, String> {
    args.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("missing whole number `{key}`"))
}

fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| format!("missing string argument `{key}`"))
}

/// The shell script that carries out one desktop tool call.
pub fn script_for(name: &str, args: &Value) -> Result<String, String> {
    let body = match name {
        RUN => {
            let command = text(args, "command")?;
            if command.chars().count() > MAX_COMMAND_CHARS {
                return Err("command is too long".into());
            }
            format!(
                "setsid sh -c {} >/workspace/.tmp/desktop-app.log 2>&1 </dev/null &\nsleep 2\n{LIST_WINDOWS}",
                quote(command)
            )
        }
        WINDOWS => LIST_WINDOWS.to_string(),
        SCREENSHOT => format!(
            "f={SHOT_DIR}/shot-$(date +%s).png\nscrot -o \"$f\" && echo \"saved $f\"\n{LIST_WINDOWS}"
        ),
        CLICK => {
            let (x, y) = (int(args, "x")?, int(args, "y")?);
            if !(0..=1279).contains(&x) || !(0..=799).contains(&y) {
                return Err("x must be 0-1279 and y 0-799 (the screen is 1280x800)".into());
            }
            let button = args.get("button").and_then(Value::as_i64).unwrap_or(1);
            if !(1..=3).contains(&button) {
                return Err("button must be 1 (left), 2 (middle) or 3 (right)".into());
            }
            let repeat = if args.get("double").and_then(Value::as_bool) == Some(true) {
                2
            } else {
                1
            };
            format!(
                "xdotool mousemove {x} {y} click --repeat {repeat} --delay 80 {button} && echo clicked"
            )
        }
        TYPE => {
            let typed = text(args, "text")?;
            if typed.chars().count() > MAX_TYPED_CHARS {
                return Err("text is too long".into());
            }
            format!("xdotool type --delay 12 -- {} && echo typed", quote(typed))
        }
        KEY => {
            let key = text(args, "key")?;
            if !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '_' | '-'))
            {
                return Err("key names use letters, digits, + _ -, like ctrl+s or Return".into());
            }
            format!("xdotool key -- {} && echo pressed", quote(key))
        }
        FOCUS => {
            let title = text(args, "window")?;
            format!(
                "w=$(xdotool search --name {} | head -n 1)\n[ -z \"$w\" ] && echo 'no window with that title' && exit 1\nxdotool windowactivate \"$w\" 2>/dev/null || xdotool windowfocus \"$w\"\necho \"focused $w\"",
                quote(title)
            )
        }
        other => return Err(format!("`{other}` is not a desktop tool")),
    };
    Ok(format!("{}{body}\n", ensure_screen()))
}

#[must_use]
pub fn definitions() -> Vec<ToolDefinition> {
    let tool =
        |name: &str, description: &str, properties: Value, required: &[&str]| ToolDefinition {
            name: name.into(),
            description: description.into(),
            input_schema: json!({
                "type": "object",
                "properties": properties,
                "required": required,
            }),
        };
    vec![
        tool(
            RUN,
            "Open a graphical program on your desktop (for example `xterm`), then list the open \
             windows. The desktop is a 1280x800 screen with a window manager; it starts the \
             first time you use it. Use shell_exec for anything that has no window.",
            json!({ "command": { "type": "string" } }),
            &["command"],
        ),
        tool(
            WINDOWS,
            "List the windows open on your desktop with their titles and positions.",
            json!({}),
            &[],
        ),
        tool(
            SCREENSHOT,
            "Take a screenshot of your desktop. It is saved as a PNG under screenshots/ in your \
             workspace and the open windows are listed. When this bot is set up to show \
             screenshots to the model, the picture comes back with the result; otherwise use the \
             window list and the windows' titles to find your way.",
            json!({}),
            &[],
        ),
        tool(
            CLICK,
            "Click at a point on the desktop screen (x 0-1279, y 0-799).",
            json!({
                "x": { "type": "integer" },
                "y": { "type": "integer" },
                "button": { "type": "integer", "minimum": 1, "maximum": 3 },
                "double": { "type": "boolean" }
            }),
            &["x", "y"],
        ),
        tool(
            TYPE,
            "Type text into the focused desktop window.",
            json!({ "text": { "type": "string" } }),
            &["text"],
        ),
        tool(
            KEY,
            "Press a key or shortcut in the focused desktop window, such as Return, Tab or ctrl+s.",
            json!({ "key": { "type": "string" } }),
            &["key"],
        ),
        tool(
            FOCUS,
            "Bring the desktop window whose title contains this text to the front.",
            json!({ "window": { "type": "string" } }),
            &["window"],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_starts_the_screen_first() {
        let script = script_for(WINDOWS, &json!({})).unwrap();
        assert!(script.starts_with("export DISPLAY=:99"));
        assert!(script.contains("Xvfb :99"));
    }

    #[test]
    fn typed_text_cannot_break_out_of_its_quotes() {
        let script = script_for(TYPE, &json!({"text": "it's $(rm -rf /) `x`"})).unwrap();
        assert!(script.contains(r"'it'\''s $(rm -rf /) `x`'"));
    }

    #[test]
    fn clicks_stay_on_the_screen() {
        assert!(script_for(CLICK, &json!({"x": 1280, "y": 0})).is_err());
        assert!(script_for(CLICK, &json!({"x": 10, "y": -1})).is_err());
        assert!(script_for(CLICK, &json!({"x": 10, "y": 10, "button": 9})).is_err());
        let ok = script_for(CLICK, &json!({"x": 10, "y": 20, "double": true})).unwrap();
        assert!(ok.contains("mousemove 10 20 click --repeat 2"));
    }

    #[test]
    fn key_names_are_checked() {
        assert!(script_for(KEY, &json!({"key": "ctrl+s"})).is_ok());
        assert!(script_for(KEY, &json!({"key": "a; reboot"})).is_err());
    }

    #[test]
    fn missing_arguments_are_named() {
        assert!(script_for(RUN, &json!({})).unwrap_err().contains("command"));
        assert!(script_for("shell_exec", &json!({})).is_err());
    }

    #[test]
    fn only_looking_is_repeatable() {
        assert!(is_idempotent(WINDOWS) && is_idempotent(SCREENSHOT));
        assert!(!is_idempotent(CLICK) && !is_idempotent(RUN));
        assert!(definitions().iter().all(|d| is_desktop_tool(&d.name)));
    }

    #[test]
    fn only_a_plain_saved_screenshot_is_picked_up() {
        let out = "saved /workspace/screenshots/shot-1765700000.png\n0x01 xterm";
        assert_eq!(
            saved_screenshot_path(out),
            Some("screenshots/shot-1765700000.png")
        );
        assert_eq!(saved_screenshot_path("scrot: failed"), None);
        assert_eq!(
            saved_screenshot_path("saved /workspace/screenshots/shot-1/../../etc/passwd.png"),
            None
        );
        assert_eq!(saved_screenshot_path("saved /workspace/notes.png"), None);
    }
}
