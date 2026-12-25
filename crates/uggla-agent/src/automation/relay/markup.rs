//! A bot writes Markdown. Telegram and Slack each have a notation of their own, so without this
//! the person reads `**` and `##`.
//!
//! Only what both can show is translated; the rest stays as it was written. A link keeps its
//! address in sight, because the text may come from a page the bot read.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Notation {
    /// Telegram's HTML.
    Html,
    /// Slack's mrkdwn.
    Slack,
}

/// What is already on around the text, so that nothing is opened twice.
#[derive(Clone, Copy, Default)]
struct Within {
    bold: bool,
    italic: bool,
    strike: bool,
}

#[derive(Clone, Copy)]
enum Style {
    Bold,
    Italic,
    Strike,
    Code,
}

/// Both read these three as the start of something of their own.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl Notation {
    fn wrap(self, style: Style, inner: &str) -> String {
        let (html, slack) = match style {
            Style::Bold => ("b", "*"),
            Style::Italic => ("i", "_"),
            Style::Strike => ("s", "~"),
            Style::Code => ("code", "`"),
        };
        match self {
            Self::Html => format!("<{html}>{inner}</{html}>"),
            Self::Slack => format!("{slack}{inner}{slack}"),
        }
    }

    fn block(self, lines: &[&str]) -> String {
        let inner = escape(&lines.join("\n"));
        match self {
            Self::Html => format!("<pre>{inner}</pre>"),
            Self::Slack => format!("```\n{inner}\n```"),
        }
    }
}

/// Translates the parts of one message. A code block that was split over two parts is closed in
/// the first and opened again in the second.
pub(super) fn translate(parts: &[String], to: Notation) -> Vec<String> {
    let mut in_code = false;
    parts
        .iter()
        .map(|part| one_part(part, to, &mut in_code))
        .collect()
}

fn one_part(part: &str, to: Notation, in_code: &mut bool) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut held: Vec<&str> = Vec::new();
    let mut table = false;
    for line in part.lines() {
        let bare = line.trim_start();
        if bare.starts_with("```") {
            if !held.is_empty() {
                out.push(to.block(&std::mem::take(&mut held)));
            }
            table = false;
            *in_code = !*in_code;
            continue;
        }
        if *in_code {
            held.push(line);
            continue;
        }
        // The columns of a table only line up in fixed-width letters.
        if bare.starts_with('|') {
            table = true;
            held.push(line);
            continue;
        }
        if table {
            table = false;
            out.push(to.block(&std::mem::take(&mut held)));
        }
        out.push(one_line(line, to));
    }
    if !held.is_empty() {
        out.push(to.block(&held));
    }
    out.join("\n")
}

fn one_line(line: &str, to: Notation) -> String {
    let bare = line.trim_start();
    let indent = &line[..line.len() - bare.len()];
    let level = bare.bytes().take_while(|b| *b == b'#').count();
    if (1..=6).contains(&level)
        && let Some(title) = bare[level..].strip_prefix(' ')
    {
        let within = Within {
            bold: true,
            ..Within::default()
        };
        let title = inline(title.trim(), to, within);
        return if title.is_empty() {
            title
        } else {
            to.wrap(Style::Bold, &title)
        };
    }
    let item = ["- ", "* ", "+ "].iter().find_map(|m| bare.strip_prefix(m));
    if let Some(item) = item {
        return format!("{indent}• {}", inline(item, to, Within::default()));
    }
    format!("{indent}{}", inline(bare, to, Within::default()))
}

fn is_word(c: Option<char>) -> bool {
    c.is_some_and(char::is_alphanumeric)
}

/// The text between `mark` at the start of `rest` and the next one, if that is emphasis.
fn between<'a>(before: Option<char>, rest: &'a str, mark: &str) -> Option<&'a str> {
    let inner = rest.strip_prefix(mark)?;
    if inner.starts_with(char::is_whitespace) || is_word(before) {
        return None;
    }
    let sign = mark.chars().next()?;
    let end = inner.match_indices(mark).map(|(at, _)| at).find(|at| {
        let after = inner[at + mark.len()..].chars().next();
        let last = inner[..*at].chars().next_back();
        // `**` is not the end of `*`.
        last.is_some_and(|c| !c.is_whitespace() && c != sign)
            && after != Some(sign)
            && !is_word(after)
    })?;
    // Emphasis around half of a code span is not emphasis.
    let inner = &inner[..end];
    inner
        .matches('`')
        .count()
        .is_multiple_of(2)
        .then_some(inner)
}

/// `[text](address)` at the start of `rest`: both, and how long it is.
fn link(rest: &str) -> Option<(&str, &str, usize)> {
    let (text, tail) = rest.strip_prefix('[')?.split_once("](")?;
    let (address, _) = tail.split_once(')')?;
    let plain = !text.contains(['[', ']']) && !address.contains(char::is_whitespace);
    plain.then(|| (text, address, text.len() + address.len() + 4))
}

fn inline(text: &str, to: Notation, within: Within) -> String {
    let mut out = String::new();
    let mut before: Option<char> = None;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let mut took = c.len_utf8();
        match c {
            '\\' if rest[1..].starts_with(|n: char| n.is_ascii_punctuation()) => {
                out.push_str(&escape(&rest[1..2]));
                took = 2;
            }
            '`' => {
                let ticks = rest.bytes().take_while(|b| *b == b'`').count();
                let mark = &rest[..ticks];
                if let Some((code, _)) = rest[ticks..].split_once(mark)
                    && !code.is_empty()
                {
                    out.push_str(&to.wrap(Style::Code, &escape(code)));
                    took = ticks * 2 + code.len();
                } else {
                    out.push_str(mark);
                    took = ticks;
                }
            }
            '*' if between(before, rest, "***").is_some() => {
                let inner = between(before, rest, "***").unwrap_or_default();
                let both = Within {
                    bold: true,
                    italic: true,
                    ..within
                };
                let mut shown = inline(inner, to, both);
                if !within.italic {
                    shown = to.wrap(Style::Italic, &shown);
                }
                if !within.bold {
                    shown = to.wrap(Style::Bold, &shown);
                }
                out.push_str(&shown);
                took = inner.len() + 6;
            }
            '*' | '_' | '~' => {
                let double = &format!("{c}{c}");
                let (mark, style) = if rest.starts_with(double.as_str()) {
                    let style = if c == '~' { Style::Strike } else { Style::Bold };
                    (double.as_str(), Some(style))
                } else {
                    (&rest[..1], (c != '~').then_some(Style::Italic))
                };
                let found = style.and_then(|s| Some((s, between(before, rest, mark)?)));
                if let Some((style, inner)) = found {
                    let mut deeper = within;
                    let on = match style {
                        Style::Bold => &mut deeper.bold,
                        Style::Italic => &mut deeper.italic,
                        Style::Strike | Style::Code => &mut deeper.strike,
                    };
                    let already = std::mem::replace(on, true);
                    let shown = inline(inner, to, deeper);
                    out.push_str(&if already {
                        shown
                    } else {
                        to.wrap(style, &shown)
                    });
                    took = inner.len() + mark.len() * 2;
                } else {
                    out.push_str(mark);
                    took = mark.len();
                }
            }
            '[' if link(rest).is_some() => {
                if let Some((label, address, len)) = link(rest) {
                    let shown = inline(label, to, within);
                    if label == address || label.is_empty() {
                        out.push_str(&escape(address));
                    } else {
                        out.push_str(&format!("{shown} ({})", escape(address)));
                    }
                    took = len;
                }
            }
            _ => out.push_str(&escape(&rest[..took])),
        }
        before = rest[..took].chars().next_back();
        rest = &rest[took..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(text: &str) -> String {
        translate(&[text.to_string()], Notation::Html).remove(0)
    }

    fn slack(text: &str) -> String {
        translate(&[text.to_string()], Notation::Slack).remove(0)
    }

    #[test]
    fn what_a_bot_writes_reads_well_in_both() {
        let said = "## What the **PR** is\n\n**#94** by _me_, base `main`:\n- 15 commits & more\n  - ~~old~~\n1. one";
        assert_eq!(
            html(said),
            "<b>What the PR is</b>\n\n<b>#94</b> by <i>me</i>, base <code>main</code>:\n• 15 commits &amp; more\n  • <s>old</s>\n1. one"
        );
        assert_eq!(
            slack(said),
            "*What the PR is*\n\n*#94* by _me_, base `main`:\n• 15 commits &amp; more\n  • ~old~\n1. one"
        );
    }

    #[test]
    fn what_is_not_markdown_stays() {
        for text in [
            "snake_case_name and 2 * 3 * 4",
            "#94 is open",
            "a ** b",
            "**open",
            "`half",
            "~5 minutes",
        ] {
            assert_eq!(html(text), text);
            assert_eq!(slack(text), text);
        }
        assert_eq!(html("***both***"), "<b><i>both</i></b>");
        assert_eq!(html(r"\*not bold\*"), "*not bold*");
        assert_eq!(html("`a **b** <c>`"), "<code>a **b** &lt;c&gt;</code>");
    }

    #[test]
    fn a_link_shows_where_it_goes_and_nothing_can_be_slipped_in() {
        let trick = "[your bank](https://evil.example) <a href='x'>y</a> <!channel>";
        let safe =
            "your bank (https://evil.example) &lt;a href='x'&gt;y&lt;/a&gt; &lt;!channel&gt;";
        assert_eq!(html(trick), safe);
        assert_eq!(slack(trick), safe);
    }

    #[test]
    fn code_and_tables_keep_their_shape_also_over_two_parts() {
        let parts = [
            "Run:\n```sh\na < b".to_string(),
            "**c**\n```\nDone".to_string(),
        ];
        assert_eq!(
            translate(&parts, Notation::Html),
            ["Run:\n<pre>a &lt; b</pre>", "<pre>**c**</pre>\nDone"]
        );
        assert_eq!(
            html("| a | b |\n|---|---|\nend"),
            "<pre>| a | b |\n|---|---|</pre>\nend"
        );
    }

    proptest::proptest! {
        /// Telegram refuses a message whose tags do not match, and then the answer is lost.
        #[test]
        fn tags_always_match(text in r"[*_~`\[\]()#|<>&\\ a-cé\n-]{0,80}", cut in 0usize..80) {
            let at = text.char_indices().map(|(i, _)| i).nth(cut).unwrap_or(text.len());
            let parts = [text[..at].to_string(), text[at..].to_string()];
            for part in translate(&parts, Notation::Html) {
                let mut open: Vec<&str> = Vec::new();
                for piece in part.split('<').skip(1) {
                    let (tag, _) = piece.split_once('>').expect("a whole tag");
                    if let Some(end) = tag.strip_prefix('/') {
                        proptest::prop_assert_eq!(open.pop(), Some(end));
                    } else {
                        proptest::prop_assert!(["b", "i", "s", "code", "pre"].contains(&tag));
                        open.push(tag);
                    }
                }
                proptest::prop_assert!(open.is_empty());
            }
        }
    }
}
