//! Python's text rules, where the readers depend on them: what counts as whitespace
//! (`str.isspace`, `str.strip`) and where lines end (`str.splitlines`). The Python server
//! these readers were ported from used them, and the titles and target lines the chat view
//! shows must come out the same.

use regex::Regex;
use serde_json::Value;

/// A regex written as Python's `re` reads it: `\s` and `\S` also take the four information
/// separators (U+001C..U+001F) that Python counts as white space. Patterns are constants of
/// this crate, so a bad one is a bug: it panics at first use, in the tests.
pub fn regex(pattern: &str) -> Regex {
    Regex::new(&python_classes(pattern)).unwrap_or_else(|e| panic!("bad pattern {pattern:?}: {e}"))
}

/// `\s` as `[\s\x1c-\x1f]` and `\S` as `[^\s\x1c-\x1f]` (nested classes work inside `[...]` too).
pub fn python_classes(pattern: &str) -> String {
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

/// Python's `str.isspace()` for one character: Unicode white space plus the four information
/// separators (U+001C..U+001F), which Python counts and Rust's `char::is_whitespace` doesn't.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `s.strip()`.
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// Python's `s.splitlines()`: lines without their ends, split at every line boundary Python
/// knows (\n, \r, \r\n, \v, \f, \x1c, \x1d, \x1e, \x85, \u2028, \u2029); no last empty line.
pub fn splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let end = match c {
            '\r' => {
                if let Some(&(_, '\n')) = it.peek() {
                    it.next();
                    i + 2
                } else {
                    i + 1
                }
            }
            '\n' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}'
            | '\u{2029}' => i + c.len_utf8(),
            _ => continue,
        };
        out.push(&s[start..i]);
        start = end;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// A JSON value as Python's `str(v or "")` would read a text field: the string, or "".
pub fn str_or_empty(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or("").to_string()
}

/// Python's truthiness of a JSON value.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_like_python() {
        assert_eq!(
            splitlines("a\nb\r\nc\rd\u{2028}e\n"),
            vec!["a", "b", "c", "d", "e"]
        );
        assert_eq!(splitlines(""), Vec::<&str>::new());
        assert_eq!(splitlines("\n\n"), vec!["", ""]);
        assert_eq!(strip("\u{1f} x \t"), "x");
    }
}

/// Python's `round(x, 1)`: the decimal nearest to the exact value (ties to even), as Rust's
/// formatting rounds.
pub fn round1(x: f64) -> f64 {
    format!("{x:.1}").parse().unwrap_or(x)
}

/// Python's `repr()` of a float: the shortest text that reads back as it, in exponent form
/// below 1e-4 and from 1e16 on ("1e+16", "1.5e-05").
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if x.is_sign_negative() { "-" } else { "" };
    let n = digits.len() as i32;
    if (-4..16).contains(&exp) {
        let point = exp + 1;
        let body = if point <= 0 {
            format!("0.{}{digits}", "0".repeat((-point) as usize))
        } else if point >= n {
            format!("{digits}{}.0", "0".repeat((point - n) as usize))
        } else {
            format!(
                "{}.{}",
                &digits[..point as usize],
                &digits[point as usize..]
            )
        };
        format!("{sign}{body}")
    } else {
        let frac = if n > 1 {
            format!(".{}", &digits[1..])
        } else {
            String::new()
        };
        let esign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{}{frac}e{esign}{:02}", &digits[..1], exp.abs())
    }
}

/// Python's `json.dumps(v)`: `", "` and `": "` between items, everything outside ASCII escaped,
/// floats as Python writes them.
pub fn json_dumps(v: &Value) -> String {
    let mut out = String::new();
    dump(v, &mut out);
    out
}

fn dump(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => out.push_str(&i.to_string()),
            (_, Some(u), _) => out.push_str(&u.to_string()),
            (_, _, Some(f)) if f.is_nan() => out.push_str("NaN"),
            (_, _, Some(f)) if f.is_infinite() => {
                out.push_str(if f > 0.0 { "Infinity" } else { "-Infinity" })
            }
            (_, _, Some(f)) => out.push_str(&float_repr(f)),
            _ => out.push_str(&n.to_string()),
        },
        Value::String(s) => dump_str(s, out),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dump(x, out);
            }
            out.push(']');
        }
        Value::Object(m) => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dump_str(k, out);
                out.push_str(": ");
                dump(x, out);
            }
            out.push('}');
        }
    }
}

fn dump_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            c => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
        }
    }
    out.push('"');
}

/// Python's `str(v)` of a JSON value, where a reader puts one into a text: a string as it is,
/// None as "None", numbers and booleans as Python writes them.
pub fn py_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "True" } else { "False" }.into(),
        Some(Value::Number(n)) if n.is_f64() => n.as_f64().map(float_repr).unwrap_or_default(),
        Some(other) => json_dumps(other),
    }
}

#[cfg(test)]
mod python_tests {
    use super::*;

    #[test]
    fn floats_and_json_as_python_writes_them() {
        for (x, want) in [
            (1e16, "1e+16"),
            (1.5e-5, "1.5e-05"),
            (0.1, "0.1"),
            (123.456, "123.456"),
            (1.0, "1.0"),
            (-2.5e-7, "-2.5e-07"),
            (1e15, "1000000000000000.0"),
            (0.0001, "0.0001"),
        ] {
            assert_eq!(float_repr(x), want);
        }
        assert_eq!(round1(0.25), 0.2);
        assert_eq!(round1(2.5), 2.5);
        let v: Value =
            serde_json::from_str(r#"{"a": [1, 2.5, "é😀\n"], "b": {"c": null, "d": true}}"#)
                .unwrap();
        assert_eq!(
            json_dumps(&v),
            r#"{"a": [1, 2.5, "\u00e9\ud83d\ude00\n"], "b": {"c": null, "d": true}}"#
        );
    }
}
