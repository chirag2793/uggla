//! What a bot did on its computer, kept as terminal text for the Live View Terminal tab.
//!
//! A bot's commands run as one-off `exec` calls, not in the interactive terminal a person opens,
//! so without this the Terminal tab only ever showed an empty prompt. Each bot gets a bounded
//! byte log (memory only, never written to disk) that the terminal socket replays on connect
//! and then follows.

use std::collections::{HashMap, VecDeque};

use tokio::sync::Mutex;
use uuid::Uuid;

/// Most bytes kept per bot. Older output is dropped from the front.
pub(crate) const MAX_LOG_BYTES: usize = 64 * 1024;
/// Most output bytes kept from one command, so a single noisy command cannot push out the rest.
pub(crate) const MAX_ENTRY_OUTPUT: usize = 8 * 1024;

#[derive(Default)]
struct Log {
    buf: VecDeque<u8>,
    /// Total bytes ever appended; a reader's cursor is a position in this stream.
    end: u64,
}

/// Per-bot activity logs.
#[derive(Default)]
pub struct ActivityLog {
    logs: Mutex<HashMap<Uuid, Log>>,
}

impl ActivityLog {
    /// Appends `bytes` to the bot's log, dropping the oldest bytes past [`MAX_LOG_BYTES`].
    pub async fn append(&self, bot_id: Uuid, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut logs = self.logs.lock().await;
        let log = logs.entry(bot_id).or_default();
        log.buf.extend(bytes.iter().copied());
        log.end += bytes.len() as u64;
        while log.buf.len() > MAX_LOG_BYTES {
            log.buf.pop_front();
        }
    }

    /// What was appended after `cursor` (everything still kept when `cursor` is `None` or older
    /// than the kept window), and the cursor to pass next time.
    pub async fn since(&self, bot_id: Uuid, cursor: Option<u64>) -> (Vec<u8>, u64) {
        let logs = self.logs.lock().await;
        let Some(log) = logs.get(&bot_id) else {
            return (Vec::new(), cursor.unwrap_or(0));
        };
        let start = log.end - log.buf.len() as u64;
        let from = cursor.unwrap_or(start).clamp(start, log.end);
        let skip = usize::try_from(from - start).unwrap_or(usize::MAX);
        (log.buf.iter().skip(skip).copied().collect(), log.end)
    }
}

/// Turns bare `\n` into `\r\n` so the text lays out the way a terminal would show it.
fn crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

fn clip(bytes: &[u8]) -> (String, bool) {
    if bytes.len() <= MAX_ENTRY_OUTPUT {
        return (String::from_utf8_lossy(bytes).into_owned(), false);
    }
    (
        String::from_utf8_lossy(&bytes[..MAX_ENTRY_OUTPUT]).into_owned(),
        true,
    )
}

/// One command the bot ran and what it printed, as a terminal would show it.
#[must_use]
pub fn command_entry(command: &str, exit_code: i64, stdout: &[u8], stderr: &[u8]) -> Vec<u8> {
    let mut out = String::new();
    out.push_str("\u{1b}[1;32m$\u{1b}[0m ");
    out.push_str(&crlf(command.trim_end()));
    out.push_str("\r\n");
    let mut combined = stdout.to_vec();
    combined.extend_from_slice(stderr);
    let (text, clipped) = clip(&combined);
    let text = crlf(&text);
    out.push_str(&text);
    if !text.is_empty() && !text.ends_with("\r\n") {
        out.push_str("\r\n");
    }
    if clipped {
        out.push_str("\u{1b}[33m… output truncated\u{1b}[0m\r\n");
    }
    if exit_code != 0 {
        out.push_str(&format!("\u{1b}[31m[exit {exit_code}]\u{1b}[0m\r\n"));
    }
    out.into_bytes()
}

/// A note about something the bot did outside the shell, such as opening a page.
#[must_use]
pub fn note_entry(tag: &str, text: &str) -> Vec<u8> {
    format!(
        "\u{1b}[36m[{tag}]\u{1b}[0m {}\r\n",
        crlf(text.trim_end()).replace("\r\n", " ")
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_reader_gets_history_then_only_new_bytes() {
        let log = ActivityLog::default();
        let bot = Uuid::new_v4();
        log.append(bot, b"one ").await;
        log.append(bot, b"two ").await;
        let (all, cur) = log.since(bot, None).await;
        assert_eq!(all, b"one two ");
        log.append(bot, b"three").await;
        let (next, cur2) = log.since(bot, Some(cur)).await;
        assert_eq!(next, b"three");
        let (none, _) = log.since(bot, Some(cur2)).await;
        assert!(none.is_empty());
    }

    #[tokio::test]
    async fn logs_are_per_bot_and_bounded() {
        let log = ActivityLog::default();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        log.append(a, &vec![b'x'; MAX_LOG_BYTES + 100]).await;
        log.append(a, b"END").await;
        let (kept, cur) = log.since(a, None).await;
        assert_eq!(kept.len(), MAX_LOG_BYTES);
        assert!(kept.ends_with(b"END"));
        assert_eq!(cur, (MAX_LOG_BYTES + 103) as u64);
        // A stale cursor from before the kept window gets what is still kept.
        let (stale, _) = log.since(a, Some(0)).await;
        assert_eq!(stale.len(), MAX_LOG_BYTES);
        let (other, _) = log.since(b, None).await;
        assert!(other.is_empty());
    }

    #[test]
    fn a_command_entry_shows_prompt_output_and_failure() {
        let text = String::from_utf8(command_entry("ls\n", 2, b"a\nb\n", b"oops")).unwrap();
        assert!(text.starts_with("\u{1b}[1;32m$\u{1b}[0m ls\r\n"));
        assert!(text.contains("a\r\nb\r\noops\r\n"));
        assert!(text.ends_with("[exit 2]\u{1b}[0m\r\n"));
        let ok = String::from_utf8(command_entry("true", 0, b"", b"")).unwrap();
        assert!(!ok.contains("exit"));
    }

    #[test]
    fn long_output_is_clipped() {
        let big = vec![b'y'; MAX_ENTRY_OUTPUT * 2];
        let text = String::from_utf8(command_entry("yes", 0, &big, b"")).unwrap();
        assert!(text.contains("output truncated"));
        assert!(text.len() < MAX_ENTRY_OUTPUT + 200);
    }

    #[test]
    fn a_note_stays_on_one_line() {
        let text = String::from_utf8(note_entry("browser", "opened x\ny")).unwrap();
        assert_eq!(text, "\u{1b}[36m[browser]\u{1b}[0m opened x y\r\n");
    }
}
