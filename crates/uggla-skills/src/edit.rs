//! What an edit takes out of a skill.
//!
//! A model asked to improve a text likes to hand back a shorter one, and a rule that quietly
//! disappears is only missed when the bot breaks it. So an edit says how much it drops, and one
//! that drops a lot is refused unless that was the point of it.

use std::collections::HashMap;

/// The most of a skill an edit may drop without saying so, in percent of its words.
pub const MAX_SILENT_DROP_PERCENT: u32 = 25;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edit {
    /// How much of the old text's words are gone, in percent, rounded up.
    pub dropped_percent: u32,
    /// Lines of the old text that are not in the new one word for word.
    pub removed: Vec<String>,
    /// Lines of the new text that were not in the old one.
    pub added: Vec<String>,
}

impl Edit {
    #[must_use]
    pub fn drops_too_much(&self) -> bool {
        self.dropped_percent > MAX_SILENT_DROP_PERCENT
    }
}

fn words(text: &str) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    for word in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        *out.entry(word.to_lowercase()).or_default() += 1;
    }
    out
}

/// Lines of `from` that `other` lacks, counting repeats.
fn lines_only_in(from: &str, other: &str) -> Vec<String> {
    let clean = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut left: HashMap<String, usize> = HashMap::new();
    for line in other.lines() {
        *left.entry(clean(line)).or_default() += 1;
    }
    from.lines()
        .filter(|line| {
            let line = clean(line);
            if line.is_empty() {
                return false;
            }
            match left.get_mut(&line) {
                Some(n) if *n > 0 => {
                    *n -= 1;
                    false
                }
                _ => true,
            }
        })
        .map(str::to_string)
        .collect()
}

/// Compares two versions of a skill's instructions. Rewording a line counts only the words that
/// went; moving it counts nothing.
#[must_use]
pub fn compare(old: &str, new: &str) -> Edit {
    let (before, after) = (words(old), words(new));
    let total: usize = before.values().sum();
    let gone: usize = before
        .iter()
        .map(|(word, n)| n.saturating_sub(after.get(word).copied().unwrap_or(0)))
        .sum();
    let dropped_percent = if total == 0 {
        0
    } else {
        u32::try_from((gone * 100).div_ceil(total)).unwrap_or(100)
    };
    Edit {
        dropped_percent,
        removed: lines_only_in(old, new),
        added: lines_only_in(new, old),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const OLD: &str = "1. Open the report.\n2. Check the totals.\n3. Never send it on Fridays.\n\
                       4. Post it in the channel.";

    #[test]
    fn a_rewritten_summary_of_a_skill_is_caught() {
        let edit = compare(OLD, "Open the report and post it.");
        assert!(edit.drops_too_much(), "{edit:?}");
        assert!(edit.removed.iter().any(|l| l.contains("Fridays")));
    }

    #[test]
    fn adding_and_moving_lines_drops_nothing() {
        let edit = compare(
            OLD,
            "3. Never send it on Fridays.\n1. Open the report.\n2.  Check the totals.\n\
             4. Post it in the channel.\n5. Say who checked it.",
        );
        assert_eq!(edit.dropped_percent, 0);
        assert!(edit.removed.is_empty());
        assert_eq!(edit.added, ["5. Say who checked it."]);
    }

    #[test]
    fn a_quarter_may_go_and_a_word_more_may_not() {
        assert!(!compare("a b c d", "a b c").drops_too_much());
        assert!(compare("a b c d e f g h", "a b c d e").drops_too_much());
        assert!(!compare("", "anything").drops_too_much());
        assert!(compare("a", "").drops_too_much());
    }

    proptest! {
        #[test]
        fn never_more_than_everything_and_keeping_the_text_drops_nothing(
            old in "[a-d \n]{0,60}", extra in "[a-z \n]{0,40}",
        ) {
            prop_assert!(compare(&old, &extra).dropped_percent <= 100);
            let edit = compare(&old, &format!("{old}\n{extra}"));
            prop_assert_eq!(edit.dropped_percent, 0);
            prop_assert!(edit.removed.is_empty());
        }
    }
}
