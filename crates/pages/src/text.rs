//! The small text rules the readers share: white space folded, blank lines tidied, code put in
//! a fence that holds it, and the code of an answer that is nothing but one code block.

use std::sync::LazyLock;

use regex::Regex;

use crate::py;

static SPACES: LazyLock<Regex> = LazyLock::new(|| py::regex(r"\s+"));
static TRAILING: LazyLock<Regex> = LazyLock::new(|| py::regex(r"[ \t]+\n"));
static BLANK_LINES: LazyLock<Regex> = LazyLock::new(|| py::regex(r"\n{3,}"));
static TICKS: LazyLock<Regex> = LazyLock::new(|| py::regex(r"`+"));
static LANG: LazyLock<Regex> = LazyLock::new(|| py::regex(r"^[\w+-]*$"));

/// Runs of white space as one space, and none at the ends.
pub(crate) fn norm(s: &str) -> String {
    py::strip(&SPACES.replace_all(s, " ")).to_string()
}

/// No spaces at line ends, at most one blank line in a row, and none at the ends.
pub(crate) fn tidy(s: &str) -> String {
    let s = TRAILING.replace_all(s, "\n");
    let s = BLANK_LINES.replace_all(&s, "\n\n");
    py::strip(&s).to_string()
}

/// White space as one space (Python's `re.sub(r"\s+", " ", s)`), ends kept.
pub(crate) fn fold_spaces(s: &str) -> String {
    SPACES.replace_all(s, " ").into_owned()
}

/// A fenced code block whose fence is longer than any run of backticks inside it, so a file
/// that itself holds code blocks (Markdown, say) stays one block.
pub(crate) fn fence(lang: &str, code: &str) -> String {
    let code = code.trim_end_matches('\n');
    let longest = TICKS.find_iter(code).map(|m| m.len()).max().unwrap_or(0);
    let ticks = "`".repeat((longest + 1).max(3));
    format!("\n\n{ticks}{lang}\n{code}\n{ticks}\n\n")
}

/// The code of an answer that is one code block (structured outputs), else the text: the
/// block's fence, a language, a line break, the code, a line break and the same fence, and
/// nothing else.
pub fn plain_of(text: &str) -> String {
    one_code_block(text).map_or_else(|| text.to_string(), str::to_string)
}

fn one_code_block(text: &str) -> Option<&str> {
    // The opening fence takes every leading backtick: what follows it must be a language
    // character or the line break, never another backtick.
    let n = text.bytes().take_while(|&b| b == b'`').count();
    if n < 3 {
        return None;
    }
    let nl = n + text[n..].find('\n')?;
    if !LANG.is_match(&text[n..nl]) {
        return None;
    }
    let body_start = nl + 1;
    let close = format!("\n{}", "`".repeat(n));
    let body_end = text.len().checked_sub(close.len())?;
    (body_end >= body_start && text.ends_with(&close)).then(|| &text[body_start..body_end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain() {
        assert_eq!(plain_of("```json\n{\"a\": 1}\n```"), "{\"a\": 1}");
        assert_eq!(plain_of("````\n```x```\n````"), "```x```");
        assert_eq!(plain_of("```\n\n```"), "");
        assert_eq!(plain_of("```\n```"), "```\n```");
        assert_eq!(plain_of("```py\nx\n````"), "```py\nx\n````");
        assert_eq!(plain_of("text ```\nx\n```"), "text ```\nx\n```");
        assert_eq!(plain_of("``` py\nx\n```"), "``` py\nx\n```");
    }

    #[test]
    fn fences_hold_their_code() {
        assert_eq!(
            fence("md", "```py\nx\n```\n\n"),
            "\n\n````md\n```py\nx\n```\n````\n\n"
        );
        assert_eq!(tidy("  a \t\n\n\n\nb  "), "a\n\nb");
        assert_eq!(norm(" a \n\u{1f} b "), "a b");
    }
}
