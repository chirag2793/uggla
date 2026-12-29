//! A small line diff for showing a person what a change would do to a file before they approve
//! it. Bounded on purpose: a preview is for reading, not for patching.

/// Longest side, in lines, the diff will compare. Larger files get a size summary instead.
const MAX_LINES: usize = 2_000;
/// Longest preview returned, in characters.
const MAX_CHARS: usize = 6_000;
const CONTEXT: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Keep,
    Del,
    Add,
}

/// A unified-style diff of `old` into `new`: `-` lines removed, `+` lines added, a little
/// unchanged context around each change, and `…` where unchanged lines were left out.
#[must_use]
pub fn preview_change(old: &str, new: &str) -> String {
    if old == new {
        return "No change: the new content is identical.".into();
    }
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    if a.len() > MAX_LINES || b.len() > MAX_LINES {
        return format!(
            "The file is too long to compare line by line ({} lines now, {} after the change).",
            a.len(),
            b.len()
        );
    }
    let ops = diff_lines(&a, &b);
    let mut keep = vec![false; ops.len()];
    for (i, (op, _)) in ops.iter().enumerate() {
        if *op != Op::Keep {
            for slot in keep
                .iter_mut()
                .take((i + CONTEXT + 1).min(ops.len()))
                .skip(i.saturating_sub(CONTEXT))
            {
                *slot = true;
            }
        }
    }
    let mut out = String::new();
    let mut skipped = false;
    for (i, (op, line)) in ops.iter().enumerate() {
        if !keep[i] {
            skipped = true;
            continue;
        }
        if skipped {
            out.push_str("…\n");
            skipped = false;
        }
        out.push(match op {
            Op::Keep => ' ',
            Op::Del => '-',
            Op::Add => '+',
        });
        out.push_str(line);
        out.push('\n');
    }
    if skipped {
        out.push_str("…\n");
    }
    if out.chars().count() > MAX_CHARS {
        let cut: String = out.chars().take(MAX_CHARS).collect();
        return format!("{cut}\n[preview cut]");
    }
    out
}

/// Longest-common-subsequence diff, kept straightforward because the inputs are bounded.
fn diff_lines<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(Op, &'a str)> {
    let (n, m) = (a.len(), b.len());
    // lcs[i][j]: length of the common subsequence of a[i..] and b[j..].
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::with_capacity(n + m);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push((Op::Keep, a[i]));
            i += 1;
            j += 1;
        } else if lcs[i + 1][j] >= lcs[i][j + 1] {
            out.push((Op::Del, a[i]));
            i += 1;
        } else {
            out.push((Op::Add, b[j]));
            j += 1;
        }
    }
    out.extend(a[i..].iter().map(|l| (Op::Del, *l)));
    out.extend(b[j..].iter().map(|l| (Op::Add, *l)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_removed_and_added_lines_with_context() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nb\nc\nD\ne\nf\ng\nh\n";
        assert_eq!(preview_change(old, new), "…\n b\n c\n-d\n+D\n e\n f\n…\n");
    }

    #[test]
    fn a_single_line_replacement() {
        assert_eq!(
            preview_change("hello from the person", "changed by the bot"),
            "-hello from the person\n+changed by the bot\n"
        );
    }

    #[test]
    fn insertions_and_deletions_at_the_ends() {
        assert_eq!(preview_change("b\n", "a\nb\nc\n"), "+a\n b\n+c\n");
        assert_eq!(preview_change("a\nb\n", ""), "-a\n-b\n");
    }

    #[test]
    fn identical_content_says_so() {
        assert!(preview_change("x\n", "x\n").starts_with("No change"));
    }

    #[test]
    fn huge_inputs_are_summarised_not_compared() {
        let big = "x\n".repeat(MAX_LINES + 1);
        assert!(preview_change(&big, "y").contains("too long"));
    }
}
