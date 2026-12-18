//! AI Studio's token count. Hovering the count above the chat (Dec 2026) shows a dialog:
//! "Token Usage: 186 / 1048576, Input tokens: 117, Output tokens: 69, Total tokens: 186", for
//! the whole conversation so far. The extension sends its text; this reads the numbers.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use crate::py;

static INPUT: LazyLock<Regex> = LazyLock::new(|| number_after("Input tokens"));
static OUTPUT: LazyLock<Regex> = LazyLock::new(|| number_after("Output tokens"));
static TOTAL: LazyLock<Regex> = LazyLock::new(|| number_after("Total tokens"));
static WINDOW: LazyLock<Regex> =
    LazyLock::new(|| py::regex(r"(?i)Token Usage\s*:?\s*[\d,. ]+/\s*([\d][\d,. ]*)"));

fn number_after(label: &str) -> Regex {
    py::regex(&format!(r"(?i){label}\s*:?\s*([\d][\d,. ]*)"))
}

/// A number written with separators ("1,048,576", "1 048 576"): its digits. Numbers too big
/// for 64 bits stop there (Python's had no limit; a token count never comes near it).
fn digits(s: &str) -> u64 {
    s.chars().filter_map(|c| c.to_digit(10)).fold(0u64, |n, d| {
        n.saturating_mul(10).saturating_add(u64::from(d))
    })
}

fn read(rx: &Regex, text: &str) -> Option<u64> {
    rx.captures(text).map(|m| digits(&m[1]))
}

/// `{"input", "output", "total", "window"}` from the dialog's texts, or None without both the
/// input and the output count. The total is input + output when the dialog doesn't say; the
/// window is null when it doesn't say.
pub fn token_usage(texts: &[String]) -> Option<Value> {
    let text = texts.join("\n");
    let input = read(&INPUT, &text)?;
    let output = read(&OUTPUT, &text)?;
    let total = read(&TOTAL, &text).unwrap_or(input.saturating_add(output));
    let window = read(&WINDOW, &text);
    Some(json!({"input": input, "output": output, "total": total, "window": window}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog() {
        let t = vec![
            "Token Usage: 186 / 1,048,576".to_string(),
            "Input tokens: 117\nOutput tokens: 69".to_string(),
        ];
        assert_eq!(
            token_usage(&t),
            Some(json!({"input": 117, "output": 69, "total": 186, "window": 1048576}))
        );
        assert_eq!(token_usage(&["Input tokens: 1".to_string()]), None);
        let t = vec!["input TOKENS 5 output tokens: 6 total tokens: 20".to_string()];
        assert_eq!(
            token_usage(&t),
            Some(json!({"input": 5, "output": 6, "total": 20, "window": null}))
        );
    }
}
