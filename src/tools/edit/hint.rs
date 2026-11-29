//! Why an anchor missed, in the words the model reads next.
//!
//! A probe names a mechanical difference the matcher deliberately did not apply,
//! and shows the lines to copy through `show`'s renderer. A miss is answered
//! with a better copy of the text, never with a guess applied.

use super::matcher;
use super::show::{MAX_CHARS, marked};

/// Two lines of context each side of a hinted line.
const AROUND: usize = 2;

/// The answer a miss returns: the difference that would have matched, or the
/// request for a fresh copy when nothing resembles the anchor.
pub(super) fn render(content: &str, old_str: &str) -> String {
    probed(content, old_str).unwrap_or_else(|| {
        "old_str matched no line. If you copied it from an earlier read, re-read \
         the file and copy the block again: an edit since that read may have \
         changed it."
            .to_string()
    })
}

/// The probe that would have carried the anchor, with the lines to copy.
fn probed(content: &str, old_str: &str) -> Option<String> {
    let probes = matcher::probes(content, old_str);
    let (_, span) = probes.first()?;
    let ignored = probes
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(" and ");
    let line = matcher::line_of(content, span.start);
    let (excerpt, cut) = around(content, line);
    let advice = if cut {
        format!("Read the file at line {line} and copy the block from there:")
    } else {
        "Copy these lines exactly:".to_string()
    };
    Some(format!(
        "The file holds this text with {ignored}. {advice}\n{excerpt}"
    ))
}

/// The lines either side of `line` (1-based), numbered, and whether one was too
/// long to show whole.
fn around(content: &str, line: usize) -> (String, bool) {
    let file = matcher::file_lines(content);
    let first = line.saturating_sub(1 + AROUND);
    let shown = file
        .iter()
        .skip(first)
        .take(AROUND * 2 + 1)
        .map(|(_, text)| text)
        .collect::<Vec<_>>();
    let cut = shown.iter().any(|text| text.chars().count() > MAX_CHARS);
    let lines = shown
        .iter()
        .enumerate()
        .map(|(offset, text)| marked(Some(first + offset + 1), '|', text))
        .collect::<Vec<_>>()
        .join("\n");
    (lines, cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_names_the_normalization_that_would_have_matched() {
        let content = "fn main() {\n    let x = 1;\n}\n";
        let answer = render(content, "  fn main() {");

        assert!(answer.contains("indentation ignored"), "{answer}");
        assert!(answer.contains("   1 | fn main() {"), "{answer}");
    }

    #[test]
    fn an_anchor_without_a_probe_asks_for_a_fresh_copy() {
        let answer = render("fn main() {}\n", "fn main() { return; }");

        assert!(answer.contains("re-read the file"), "{answer}");
    }

    /// A line cut to `MAX_CHARS` cannot be copied back, so the hint asks for the
    /// file instead of handing the model an anchor that is bound to miss.
    #[test]
    fn a_probe_over_a_cut_line_asks_for_the_file() {
        let long = format!("let x = \"{}\";", "a".repeat(MAX_CHARS + 10));
        let content = format!("    {long}\n");
        let answer = render(&content, long.as_str());

        assert!(answer.contains("Read the file at line 1"), "{answer}");
        assert!(!answer.contains("Copy these lines exactly"), "{answer}");
    }

    #[test]
    fn a_probe_names_the_line_breaks_a_rewrap_moved() {
        let content = "alpha beta\ngamma delta\n";
        let answer = render(content, "alpha beta gamma\ndelta");

        assert!(answer.contains("line breaks ignored"), "{answer}");
        assert!(answer.contains("   1 | alpha beta"), "{answer}");
        assert!(answer.contains("   2 | gamma delta"), "{answer}");
    }

    /// A CRLF file renders without its `\r`: an excerpt is for copying, and the
    /// carriage return is invisible anyway.
    #[test]
    fn an_excerpt_hides_carriage_returns() {
        assert!(!around("alpha\r\nbeta\r\n", 1).0.contains('\r'));
    }

    #[test]
    fn around_shows_the_lines_either_side() {
        assert_eq!(
            around("a\nb\nc\nd\ne\n", 3).0,
            "   1 | a\n   2 | b\n   3 | c\n   4 | d\n   5 | e"
        );
    }

    #[test]
    fn around_the_first_line_starts_at_the_first_line() {
        assert_eq!(around("a\nb\nc\n", 1).0, "   1 | a\n   2 | b\n   3 | c");
    }

    #[test]
    fn a_long_line_makes_the_excerpt_cut() {
        let long = "a".repeat(MAX_CHARS + 10);

        assert!(around(&long, 1).1);
    }

    #[test]
    fn a_short_line_does_not_make_the_excerpt_cut() {
        assert!(!around("alpha\n", 1).1);
    }
}
