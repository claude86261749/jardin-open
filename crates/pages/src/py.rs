//! Python's text rules, where the reading depends on them: what counts as white space
//! (`str.isspace`, `str.strip`, `str.split()`, `\s` in `re`). The server these readers were
//! ported from used them, and the Markdown must come out the same, character for character.

use regex::Regex;

/// Python's `str.isspace()` for one character: Unicode white space plus the four information
/// separators (U+001C..U+001F), which Python counts and Rust's `char::is_whitespace` doesn't.
pub(crate) fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `s.strip()`.
pub(crate) fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// Python's `s.split()`: the words between runs of white space.
pub(crate) fn split_words(s: &str) -> impl Iterator<Item = &str> {
    s.split(is_space).filter(|w| !w.is_empty())
}

/// Python's `s[:n]`: the first `n` characters.
pub(crate) fn prefix(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((end, _)) => &s[..end],
        None => s,
    }
}

/// A regex written as Python's `re` reads it (see [`python_classes`]). Patterns are constants
/// of this crate, so a bad one is a bug: it panics at first use, in the tests.
pub(crate) fn regex(pattern: &str) -> Regex {
    Regex::new(&python_classes(pattern)).unwrap_or_else(|e| panic!("bad pattern {pattern:?}: {e}"))
}

/// The same for fancy-regex (patterns with backreferences).
pub(crate) fn fancy(pattern: &str) -> fancy_regex::Regex {
    fancy_regex::Regex::new(&python_classes(pattern))
        .unwrap_or_else(|e| panic!("bad pattern {pattern:?}: {e}"))
}

/// `\s` as `[\s\x1c-\x1f]` and `\S` as `[^\s\x1c-\x1f]`, so they take the four information
/// separators Python counts as white space (nested classes work inside `[...]` too).
pub(crate) fn python_classes(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push_str(r"[\s\x1c-\x1f]"),
            Some('S') => out.push_str(r"[^\s\x1c-\x1f]"),
            Some(n) => {
                out.push('\\');
                out.push(n);
            }
            None => out.push('\\'),
        }
    }
    out
}
