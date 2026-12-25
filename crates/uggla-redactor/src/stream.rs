//! Masks secrets in text that arrives in pieces.
//!
//! A model's answer is streamed, and a key can be split across two pieces so that neither looks
//! like a key. [`StreamMask`] holds back the end of what it has seen for as long as it could
//! still turn into a secret, so however the text is cut the result is the same as masking it
//! whole.

use uggla_tools::tokenize::{PiiKind, detect_pii_spans};

/// What stands in for a secret.
pub const MASK: &str = "[REDACTED]";
/// Known values shorter than this are not masked: they would match ordinary words.
const MIN_KNOWN_LEN: usize = 8;
/// How the keys `detect_pii_spans` knows begin.
const KEY_STARTS: [&str; 5] = ["sk-", "rk-", "AKIA", "ghp_", "xox"];

/// Masks API keys (by their shape) and a set of known values in streamed text.
#[derive(Default)]
pub struct StreamMask {
    known: Vec<String>,
    held: String,
    /// The character before `held`. A key's shape depends on whether it starts a word.
    before: Option<char>,
}

impl std::fmt::Debug for StreamMask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamMask")
            .field("known", &self.known.len())
            .field("held_bytes", &self.held.len())
            .finish()
    }
}

impl StreamMask {
    /// `known` are exact values that must never be shown, whatever they look like.
    #[must_use]
    pub fn new(known: impl IntoIterator<Item = String>) -> Self {
        Self {
            known: known
                .into_iter()
                .map(|k| k.trim().to_string())
                .filter(|k| k.len() >= MIN_KNOWN_LEN)
                .collect(),
            held: String::new(),
            before: None,
        }
    }

    /// Takes the next piece and returns what is safe to show now, which may be nothing.
    pub fn push(&mut self, piece: &str) -> String {
        self.held.push_str(piece);
        let spans = self.spans(&self.held);
        let mut cut = self.safe_end();
        // Never cut through a secret.
        for (start, end) in &spans {
            if *start < cut && cut < *end {
                cut = *start;
            }
        }
        let rest = self.held.split_off(cut);
        let out = masked(&self.held, &spans);
        self.before = self.held.chars().next_back().or(self.before);
        self.held = rest;
        out
    }

    /// The end of the text: returns whatever was still held back.
    pub fn finish(&mut self) -> String {
        let text = std::mem::take(&mut self.held);
        masked(&text, &self.spans(&text))
    }

    /// The secrets in `text`, in order, overlapping ones joined.
    fn spans(&self, text: &str) -> Vec<(usize, usize)> {
        let skip = self.before.map_or(0, char::len_utf8);
        let in_context: String = self.before.into_iter().chain(text.chars()).collect();
        let mut all: Vec<(usize, usize)> = detect_pii_spans(&in_context)
            .into_iter()
            .filter(|m| m.kind == PiiKind::ApiKey && m.start >= skip)
            .map(|m| (m.start - skip, m.end - skip))
            .collect();
        for known in &self.known {
            let step = known.chars().next().map_or(1, char::len_utf8);
            let mut from = 0;
            while let Some(at) = text[from..].find(known.as_str()) {
                all.push((from + at, from + at + known.len()));
                from += at + step;
            }
        }
        all.sort_unstable();
        let mut out: Vec<(usize, usize)> = Vec::with_capacity(all.len());
        for (start, end) in all {
            match out.last_mut() {
                Some(last) if start < last.1 => last.1 = last.1.max(end),
                _ => out.push((start, end)),
            }
        }
        out
    }

    /// Up to where the held text can no longer change by what comes next.
    fn safe_end(&self) -> usize {
        let text = self.held.as_str();
        // The unbroken run of key characters at the end: a key in it may still be growing.
        let run_start = text
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | '-'))
            .last()
            .map_or(text.len(), |(i, _)| i);
        let run = &text[run_start..];
        let maybe_key = KEY_STARTS
            .iter()
            .any(|k| run.contains(k) || (1..k.len()).any(|n| run.ends_with(&k[..n])));
        let mut end = if maybe_key { run_start } else { text.len() };
        for known in &self.known {
            // The longest end of the text that begins this value.
            let begins = text
                .char_indices()
                .map(|(i, _)| i)
                .skip_while(|i| text.len() - i >= known.len())
                .find(|i| known.starts_with(&text[*i..]));
            if let Some(i) = begins {
                end = end.min(i);
            }
        }
        end
    }
}

/// `text` with the spans that lie inside it masked.
fn masked(text: &str, spans: &[(usize, usize)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end) in spans.iter().filter(|(_, end)| *end <= text.len()) {
        out.push_str(&text[at..*start]);
        out.push_str(MASK);
        at = *end;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn whole(known: &[&str], text: &str) -> String {
        let mut m = StreamMask::new(known.iter().map(ToString::to_string));
        m.held.push_str(text);
        m.finish()
    }

    #[test]
    fn a_key_split_across_pieces_never_shows() {
        let mut m = StreamMask::default();
        let mut out = String::new();
        for piece in [
            "The key is s",
            "k-abcdef",
            "ghijklmnop",
            "qrst, keep it",
            " safe.",
        ] {
            let shown = m.push(piece);
            assert!(
                !shown.contains("k-abc") && !shown.contains("ghij"),
                "{shown}"
            );
            out.push_str(&shown);
        }
        out.push_str(&m.finish());
        assert_eq!(out, "The key is [REDACTED], keep it safe.");
    }

    #[test]
    fn a_known_value_of_any_shape_is_masked() {
        let mut m = StreamMask::new(["correct horse battery".to_string()]);
        let mut out = m.push("say correct hor");
        assert_eq!(out, "say ");
        out.push_str(&m.push("se battery now"));
        out.push_str(&m.finish());
        assert_eq!(out, "say [REDACTED] now");
    }

    #[test]
    fn ordinary_text_is_not_delayed() {
        let mut m = StreamMask::default();
        assert_eq!(m.push("Hello there, "), "Hello there, ");
        assert_eq!(m.push("mail me at a@b.com."), "mail me at a@b.com.");
        assert_eq!(m.finish(), "");
    }

    #[test]
    fn short_known_values_are_ignored() {
        assert_eq!(whole(&["the"], "the cat"), "the cat");
    }

    proptest! {
        #[test]
        fn however_the_text_is_cut_the_result_is_the_same(
            parts in proptest::collection::vec(
                prop_oneof![
                    "[a-z \\-_é]{0,6}",
                    Just("sk-".to_string()),
                    // In two parts, so that secret scanners do not take it for a real key.
                    Just(concat!("AKIA", "ABCDEFGHIJKLMNOP").to_string()),
                    Just("abcabcabc".to_string()),
                    Just("sk-abcdefghijklmn".to_string()),
                ], 0..8),
            cuts in proptest::collection::vec(0usize..80, 0..10),
        ) {
            let known = ["abcabcabc", "é sk-é é"];
            let text = parts.concat();
            let mut cuts: Vec<usize> = cuts.into_iter()
                .filter(|c| *c <= text.len() && text.is_char_boundary(*c)).collect();
            cuts.extend([0, text.len()]);
            cuts.sort_unstable();
            let mut m = StreamMask::new(known.iter().map(ToString::to_string));
            let mut out = String::new();
            for w in cuts.windows(2) {
                out.push_str(&m.push(&text[w[0]..w[1]]));
            }
            out.push_str(&m.finish());
            prop_assert_eq!(&out, &whole(&known, &text));
            prop_assert!(!out.contains("abcabcabc"));
        }
    }
}
