//! Character references (`&amp;`, `&#233;`, `&#x1F600;`) read as Python's HTML parser reads
//! them: in text with `html.unescape` (the HTML standard's rules, legacy names without `;`
//! included), in attribute values only when the name is exact and not followed by `=`. The
//! TeX of a formula and the code of a block come out of these, so they must match exactly.

use super::entities::ENTITIES;

fn entity(name: &str) -> Option<&'static str> {
    ENTITIES
        .binary_search_by(|(n, _)| (*n).cmp(name))
        .ok()
        .map(|i| ENTITIES[i].1)
}

/// Python's `html.unescape`.
pub(crate) fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        match charref(after) {
            Some((len, text)) => {
                out.push_str(&text);
                rest = &after[len..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The reference right after an `&` (Python's `_charref`: `#digits;?`, `#xhex;?`, or up to 32
/// characters other than `\t\n\f <&#;` and an optional `;`): its length and what it stands for.
fn charref(s: &str) -> Option<(usize, String)> {
    let b = s.as_bytes();
    if b.first() == Some(&b'#') {
        let (hex, start) = match b.get(1) {
            Some(b'x' | b'X') => (true, 2),
            _ => (false, 1),
        };
        let digits = b[start..]
            .iter()
            .take_while(|c| {
                if hex {
                    c.is_ascii_hexdigit()
                } else {
                    c.is_ascii_digit()
                }
            })
            .count();
        if digits == 0 {
            // "&#x" without digits falls to the named form, which can't start with '#'.
            return None;
        }
        let mut len = start + digits;
        if b.get(len) == Some(&b';') {
            len += 1;
        }
        let num = u32::from_str_radix(&s[start..start + digits], if hex { 16 } else { 10 }).ok();
        return Some((len, numeric(num).to_string()));
    }
    // A name: 1..=32 characters, then an optional ';'.
    let mut end = 0;
    for (n, (i, c)) in s.char_indices().enumerate() {
        if n == 32 || matches!(c, '\t' | '\n' | '\u{c}' | ' ' | '<' | '&' | '#' | ';') {
            break;
        }
        end = i + c.len_utf8();
    }
    if end == 0 {
        return None;
    }
    let len = if s.as_bytes().get(end) == Some(&b';') {
        end + 1
    } else {
        end
    };
    Some((len, named(&s[..len])))
}

/// What a numeric reference stands for (None: too big to be a character).
fn numeric(num: Option<u32>) -> String {
    let Some(num) = num else {
        return "\u{fffd}".into();
    };
    if let Some(c) = invalid_charref(num) {
        return c.to_string();
    }
    if (0xD800..=0xDFFF).contains(&num) || num > 0x10FFFF {
        return "\u{fffd}".into();
    }
    if invalid_codepoint(num) {
        return String::new();
    }
    char::from_u32(num).map(String::from).unwrap_or_default()
}

/// What a name (with its ';' if it had one) stands for: the name, else its longest prefix
/// that is one (the rest kept as it is), else itself.
fn named(s: &str) -> String {
    if let Some(t) = entity(s) {
        return t.to_string();
    }
    let ends: Vec<usize> = s.char_indices().map(|(i, _)| i).skip(2).collect();
    for &x in ends.iter().rev() {
        if let Some(t) = entity(&s[..x]) {
            return format!("{t}{}", &s[x..]);
        }
    }
    format!("&{s}")
}

/// Python's `_invalid_charrefs`: references the standard reads as another character.
fn invalid_charref(num: u32) -> Option<char> {
    Some(match num {
        0x00 => '\u{fffd}',
        0x0d => '\r',
        0x80 => '\u{20ac}',
        0x81 => '\u{81}',
        0x82 => '\u{201a}',
        0x83 => '\u{0192}',
        0x84 => '\u{201e}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02c6}',
        0x89 => '\u{2030}',
        0x8a => '\u{0160}',
        0x8b => '\u{2039}',
        0x8c => '\u{0152}',
        0x8d => '\u{8d}',
        0x8e => '\u{017d}',
        0x8f => '\u{8f}',
        0x90 => '\u{90}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201c}',
        0x94 => '\u{201d}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02dc}',
        0x99 => '\u{2122}',
        0x9a => '\u{0161}',
        0x9b => '\u{203a}',
        0x9c => '\u{0153}',
        0x9d => '\u{9d}',
        0x9e => '\u{017e}',
        0x9f => '\u{0178}',
        _ => return None,
    })
}

/// Python's `_invalid_codepoints`: references that stand for nothing.
fn invalid_codepoint(num: u32) -> bool {
    matches!(num, 0x1..=0x8 | 0xb | 0xe..=0x1f | 0x7f..=0x9f | 0xfdd0..=0xfdef)
        || (num & 0xfffe == 0xfffe && num <= 0x10ffff)
}

/// An attribute value's references (Python's `_unescape_attrvalue`): numeric ones always; a
/// name only when it is one exactly (with or without its ';') and isn't followed by '='.
pub(crate) fn unescape_attr(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let r = &rest[amp..];
        match attr_ref_len(r) {
            None => {
                out.push('&');
                rest = &r[1..];
            }
            Some(len) => {
                let whole = &r[..len];
                if whole.starts_with("&#")
                    || (!whole.ends_with('=') && entity(&whole[1..]).is_some())
                {
                    out.push_str(&unescape(whole));
                } else {
                    out.push_str(whole);
                }
                rest = &r[len..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The length of `&(#digits|#xhex|letter alnum*)[;=]?` at the start of `s`, if it is one.
fn attr_ref_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 1;
    match b.get(1) {
        Some(b'#') => {
            let hex = matches!(b.get(2), Some(b'x' | b'X'));
            i = if hex { 3 } else { 2 };
            let digits = b[i..]
                .iter()
                .take_while(|c| {
                    if hex {
                        c.is_ascii_hexdigit()
                    } else {
                        c.is_ascii_digit()
                    }
                })
                .count();
            if digits == 0 {
                return None;
            }
            i += digits;
        }
        Some(c) if c.is_ascii_alphabetic() => {
            i += 1 + b[2..]
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric())
                .count();
        }
        _ => return None,
    }
    if matches!(b.get(i), Some(b';' | b'=')) {
        i += 1;
    }
    Some(i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_references() {
        assert_eq!(unescape("a &amp; b &lt;c&gt; &quot;"), "a & b <c> \"");
        assert_eq!(unescape("&nbsp;&#233;&#x1F600;&#X41"), "\u{a0}é😀A");
        assert_eq!(unescape("&amp"), "&");
        assert_eq!(unescape("&notit;"), "¬it;");
        assert_eq!(unescape("&#; &# &x; &"), "&#; &# &x; &");
        assert_eq!(
            unescape("&#0;&#128;&#1;&#xD800;&#99999999999;"),
            "\u{fffd}€\u{fffd}\u{fffd}"
        );
        assert_eq!(unescape("&zzzz;"), "&zzzz;");
    }

    #[test]
    fn attribute_references() {
        assert_eq!(unescape_attr("x &lt; y &amp;&amp z"), "x < y && z");
        assert_eq!(
            unescape_attr("&notin &notin; &amp=1 &#65="),
            "&notin ∉ &amp=1 A="
        );
    }
}
