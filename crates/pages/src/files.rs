//! Files in answers. The app asks the models to write a file as a line "File: name" right
//! before a fenced code block with its whole content (the house rules); [`files_in`] finds
//! them, and the runner saves them with the chat. Bold, backticks and a list marker around the
//! line are allowed, since models add them; a longer fence (or a tilde one) holds code blocks
//! of its own.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::py;

/// A file an answer wrote: `{"name", "lang", "content"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutputFile {
    /// A relative path, cleaned ([`safe_name`]).
    pub name: String,
    /// The fence's language ("" for none).
    pub lang: String,
    /// The whole content, ending in a line break.
    pub content: String,
}

// The fence that closes the block must be the one that opened it: a backreference, so this
// one is fancy-regex's (a backtracking engine, as Python's).
static FILE_BLOCK: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    py::fancy(concat!(
        r"(?mi)^[ \t>*_-]*(?:\*\*|__)?(?:file|filename)(?:\*\*|__)?\s*:\s*(?:\*\*|__)?\s*`?(?P<name>[^`\n*]+?)`?\s*(?:\*\*|__)?[ \t]*\n",
        r"(?:[ \t]*\n)?(?P<fence>`{3,}|~{3,})(?P<lang>[\w+.#-]*)[^\n]*\n(?P<body>(?s:.)*?)\n(?P=fence)[ \t]*$",
    ))
});
static UNSAFE: LazyLock<Regex> = LazyLock::new(|| py::regex(r"[\x00-\x1f<>|]"));

/// A file name as a safe relative path: quotes and white space around it gone, `\` as `/`,
/// no empty, `.` or `..` parts; None when nothing is left, it is longer than 160 characters,
/// or it has control characters or `<`, `>`, `|`.
pub fn safe_name(name: &str) -> Option<String> {
    let name = py::strip(name)
        .trim_matches(|c| c == '"' || c == '\'')
        .replace('\\', "/");
    let name = name
        .split('/')
        .filter(|p| !matches!(*p, "" | "." | ".."))
        .collect::<Vec<_>>()
        .join("/");
    (!name.is_empty() && name.chars().count() <= 160 && !UNSAFE.is_match(&name)).then_some(name)
}

/// The files an answer wrote, in the order first named, the last one winning for a name.
pub fn files_in(text: &str) -> Vec<OutputFile> {
    let mut out: Vec<OutputFile> = Vec::new();
    // A match that the backtracking engine gives up on (too much backtracking) ends the search,
    // keeping what was found.
    for m in FILE_BLOCK.captures_iter(text).map_while(Result::ok) {
        let group = |g: &str| m.name(g).map_or("", |x| x.as_str());
        let Some(name) = safe_name(group("name")) else {
            continue;
        };
        let file = OutputFile {
            name,
            lang: group("lang").to_string(),
            content: format!("{}\n", group("body")),
        };
        match out.iter_mut().find(|f| f.name == file.name) {
            Some(slot) => *slot = file,
            None => out.push(file),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(safe_name(" '../a\\b/./c' ").as_deref(), Some("a/b/c"));
        assert_eq!(safe_name("a<b"), None);
        assert_eq!(safe_name("/../"), None);
        assert_eq!(safe_name(&"x".repeat(161)), None);
    }
}
