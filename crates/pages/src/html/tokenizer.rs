//! The tokenizer of Python's `html.parser.HTMLParser` (Python 3.13, `convert_charrefs=True`),
//! ported step by step: start and end tags with their attributes, text with its character
//! references read, comments, declarations and processing instructions skipped, and the raw
//! text of `<script>`, `<style>` (and the other raw-text elements) up to their end tag.
//!
//! It is deliberately not an HTML5 tokenizer: the pages were read with this one, and what it
//! makes of odd markup (an unclosed tag at the end swallows the rest, a `<` that starts no tag
//! is text, a tag it can't read is text) is what the readers were written against. It only
//! splits at ASCII characters, so it works on the bytes of the UTF-8 text.

use super::unescape::{unescape, unescape_attr};
use crate::py;

/// What the tokenizer finds, in order.
pub(crate) trait Sink {
    /// A start tag (`self_closing`: written `<tag ... />`). Names are lowercased; attribute
    /// values have their references read (None: an attribute without a value).
    fn start(&mut self, tag: String, attrs: Vec<(String, Option<String>)>, self_closing: bool);
    fn end(&mut self, tag: String);
    fn text(&mut self, text: String);
}

/// Elements whose content is raw text up to their end tag (Python's CDATA_CONTENT_ELEMENTS
/// and "plaintext", which never ends).
const RAW_TEXT: [&str; 6] = ["script", "style", "xmp", "iframe", "noembed", "noframes"];
/// Elements whose content is text with references, up to their end tag.
const ESCAPABLE_RAW_TEXT: [&str; 2] = ["textarea", "title"];

/// Where tag names and attributes end (`[\t\n\r\f />]`) and the white space between them.
fn tag_space(c: u8) -> bool {
    matches!(c, b'\t' | b'\n' | b'\r' | b'\x0c' | b' ')
}

fn find_from(b: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from > b.len() {
        return None;
    }
    b[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn find_byte(b: &[u8], from: usize, c: u8) -> Option<usize> {
    b.get(from..)?
        .iter()
        .position(|&x| x == c)
        .map(|p| p + from)
}

/// Feeds the whole of `html` to `sink`, as `feed()` then `close()` do.
pub(crate) fn tokenize(html: &str, sink: &mut impl Sink) {
    Tokenizer {
        s: html,
        b: html.as_bytes(),
        raw: None,
        sink,
    }
    .run();
}

struct Tokenizer<'a, S: Sink> {
    s: &'a str,
    b: &'a [u8],
    /// The raw-text element we're in, and whether its text has references read.
    raw: Option<(String, bool)>,
    sink: &'a mut S,
}

impl<S: Sink> Tokenizer<'_, S> {
    fn run(&mut self) {
        let n = self.b.len();
        let mut i = 0;
        while i < n {
            let j = match &self.raw {
                None => find_byte(self.b, i, b'<').unwrap_or(n),
                Some((elem, _)) => match self.raw_end(i, elem) {
                    Some(j) => j,
                    None => break,
                },
            };
            if i < j {
                self.data(i, j);
            }
            i = j;
            if i == n {
                break;
            }
            // Here b[i] is '<'.
            let k = self.markup(i).unwrap_or_else(|| {
                self.incomplete_at_end(i);
                n
            });
            i = k;
        }
        if i < n {
            self.data(i, n);
        }
    }

    /// Text from i to j, its references read unless in a raw-text element.
    fn data(&mut self, i: usize, j: usize) {
        let t = &self.s[i..j];
        let escapable = self.raw.as_ref().is_none_or(|(_, e)| *e);
        self.sink.text(if escapable {
            unescape(t)
        } else {
            t.to_string()
        });
    }

    /// Where `</elem` followed by `[\t\n\r\f />]` starts, from i (ASCII case ignored).
    fn raw_end(&self, i: usize, elem: &str) -> Option<usize> {
        let b = self.b;
        let e = elem.as_bytes();
        let mut p = i;
        while let Some(at) = find_from(b, p, b"</") {
            let name_end = at + 2 + e.len();
            if name_end < b.len()
                && b[at + 2..name_end].eq_ignore_ascii_case(e)
                && (tag_space(b[name_end]) || matches!(b[name_end], b'/' | b'>'))
            {
                return Some(at);
            }
            p = at + 1;
        }
        None
    }

    /// The markup starting at i (a '<'): where it ends, or None when it isn't complete.
    fn markup(&mut self, i: usize) -> Option<usize> {
        let b = self.b;
        let at = |k: usize| b.get(k).copied();
        if at(i + 1).is_some_and(|c| c.is_ascii_alphabetic()) {
            self.start_tag(i)
        } else if at(i + 1) == Some(b'/') {
            self.end_tag(i)
        } else if b[i..].starts_with(b"<!--") {
            comment_end(b, i)
        } else if at(i + 1) == Some(b'?') {
            find_byte(b, i + 2, b'>').map(|p| p + 1)
        } else if at(i + 1) == Some(b'!') {
            declaration_end(b, i)
        } else {
            self.sink.text("<".into());
            Some(i + 1)
        }
    }

    /// Markup still open at the end of the text: `</` alone is text, the rest goes (a start or
    /// end tag that never closes swallows what follows; comments and the like are skipped).
    fn incomplete_at_end(&mut self, i: usize) {
        if self.b[i..] == *b"</" {
            self.sink.text("</".into());
        }
    }

    fn start_tag(&mut self, i: usize) -> Option<usize> {
        let b = self.b;
        let endpos = locate_tag_end(b, i + 1);
        if b[endpos - 1] != b'>' {
            return None;
        }
        let (name_end, mut k) = tag_find(b, i + 1);
        let tag = self.s[i + 1..name_end].to_lowercase();
        let mut attrs = Vec::new();
        while k < endpos {
            let Some(a) = attr_find(b, k) else { break };
            let name = self.s[a.name.0..a.name.1].to_lowercase();
            let value = a.value.map(|(v0, v1)| {
                let mut v = &self.s[v0..v1];
                // A quoted value always has both quotes (one that never closes is no value).
                if v.len() >= 2
                    && (v.starts_with('\'') && v.ends_with('\'')
                        || v.starts_with('"') && v.ends_with('"'))
                {
                    v = &v[1..v.len() - 1];
                }
                if v.is_empty() {
                    String::new()
                } else {
                    unescape_attr(v)
                }
            });
            attrs.push((name, value));
            k = a.end;
        }
        let end = py::strip(self.s.get(k..endpos).unwrap_or(""));
        if end != ">" && end != "/>" {
            // A tag it can't read is text, as it is.
            self.sink.text(self.s[i..endpos].to_string());
            return Some(endpos);
        }
        let self_closing = end.ends_with("/>");
        let raw_mode = if self_closing {
            None
        } else if RAW_TEXT.contains(&tag.as_str()) || tag == "plaintext" {
            Some(false)
        } else if ESCAPABLE_RAW_TEXT.contains(&tag.as_str()) {
            Some(true)
        } else {
            None
        };
        if let Some(escapable) = raw_mode {
            self.raw = Some((tag.clone(), escapable));
        }
        self.sink.start(tag, attrs, self_closing);
        Some(endpos)
    }

    fn end_tag(&mut self, i: usize) -> Option<usize> {
        let b = self.b;
        find_byte(b, i + 2, b'>')?;
        if !b.get(i + 2).is_some_and(|c| c.is_ascii_alphabetic()) {
            if b.get(i + 2) == Some(&b'>') {
                return Some(i + 3); // "</>" is ignored
            }
            return find_byte(b, i + 2, b'>').map(|p| p + 1); // a bogus comment
        }
        let j = locate_tag_end(b, i + 2);
        if b[j - 1] != b'>' {
            return None;
        }
        let (name_end, _) = tag_find(b, i + 2);
        let tag = self.s[i + 2..name_end].to_lowercase();
        self.sink.end(tag);
        self.raw = None;
        Some(j)
    }
}

/// `<!--` ... : an empty comment closed abruptly by `>` or `->`, else up to `-->` or `--!>`.
fn comment_end(b: &[u8], i: usize) -> Option<usize> {
    match (b.get(i + 4), b.get(i + 5)) {
        (Some(b'>'), _) => return Some(i + 5),
        (Some(b'-'), Some(b'>')) => return Some(i + 6),
        _ => {}
    }
    let mut p = i + 4;
    while let Some(at) = find_from(b, p, b"--") {
        if b.get(at + 2) == Some(&b'>') {
            return Some(at + 3);
        }
        if b.get(at + 2) == Some(&b'!') && b.get(at + 3) == Some(&b'>') {
            return Some(at + 4);
        }
        p = at + 1;
    }
    None
}

/// `<![CDATA[` ... `]]>`, `<!doctype ...>`, or a bogus comment up to the next `>`.
fn declaration_end(b: &[u8], i: usize) -> Option<usize> {
    if b[i..].starts_with(b"<![CDATA[") {
        return find_from(b, i + 9, b"]]>").map(|j| j + 3);
    }
    if b.len() >= i + 9 && b[i..i + 9].eq_ignore_ascii_case(b"<!doctype") {
        return find_byte(b, i + 9, b'>').map(|j| j + 1);
    }
    find_byte(b, i + 2, b'>').map(|j| j + 1)
}

/// Python's `locatetagend` from p (a letter): the tag name, attributes as they go, and a `>` if
/// there is one; where that ends. The tag is complete when it ends after a `>`.
fn locate_tag_end(b: &[u8], p: usize) -> usize {
    let n = b.len();
    let mut q = p + 1;
    while q < n && !(tag_space(b[q]) || matches!(b[q], b'/' | b'>')) {
        q += 1;
    }
    while q < n && (tag_space(b[q]) || b[q] == b'/') {
        q += 1;
    }
    while let Some(a) = attribute(b, q) {
        q = a.value_end.unwrap_or(a.name.1);
        while q < n && (tag_space(b[q]) || b[q] == b'/') {
            q += 1;
        }
    }
    if q < n && b[q] == b'>' {
        q += 1;
    }
    q
}

/// Python's `tagfind_tolerant` from p: where the name ends, and where what follows it (white
/// space, and slashes not before `>`) ends.
fn tag_find(b: &[u8], p: usize) -> (usize, usize) {
    let n = b.len();
    let mut q = p + 1;
    while q < n && !(tag_space(b[q]) || matches!(b[q], b'/' | b'>')) {
        q += 1;
    }
    (q, skip_attr_gap(b, q))
}

/// `(?:[\t\n\r\f ]|/(?!>))*`
fn skip_attr_gap(b: &[u8], mut q: usize) -> usize {
    while q < b.len() && (tag_space(b[q]) || (b[q] == b'/' && b.get(q + 1) != Some(&b'>'))) {
        q += 1;
    }
    q
}

/// One attribute at q: its name, and its value with the quotes (if it has one).
struct Attribute {
    name: (usize, usize),
    value: Option<(usize, usize)>,
    /// Where the value ends (None: no value).
    value_end: Option<usize>,
}

/// An attribute at q, as `(?<=['"\t\n\r\f /])[^\t\n\r\f />][^\t\n\r\f /=>]*` and an optional
/// `[\t\n\r\f ]*=[\t\n\r\f ]*('...'|"..."|bare)` read it. A quote that never closes is no value.
fn attribute(b: &[u8], q: usize) -> Option<Attribute> {
    let n = b.len();
    let prev = *b.get(q.checked_sub(1)?)?;
    if !(matches!(prev, b'\'' | b'"' | b'/') || tag_space(prev)) {
        return None;
    }
    let first = *b.get(q)?;
    if tag_space(first) || matches!(first, b'/' | b'>') {
        return None;
    }
    let mut e = q + 1;
    while e < n && !(tag_space(b[e]) || matches!(b[e], b'/' | b'=' | b'>')) {
        e += 1;
    }
    let mut r = e;
    while r < n && tag_space(b[r]) {
        r += 1;
    }
    let mut value = None;
    if r < n && b[r] == b'=' {
        r += 1;
        while r < n && tag_space(b[r]) {
            r += 1;
        }
        value = match b.get(r) {
            Some(&quote @ (b'\'' | b'"')) => find_byte(b, r + 1, quote).map(|close| (r, close + 1)),
            _ => {
                let mut v = r;
                while v < n && !(tag_space(b[v]) || b[v] == b'>') {
                    v += 1;
                }
                Some((r, v))
            }
        };
    }
    Some(Attribute {
        name: (q, e),
        value,
        value_end: value.map(|v| v.1),
    })
}

/// Python's `attrfind_tolerant` at k: the attribute and where it and the gap after it end.
struct FoundAttr {
    name: (usize, usize),
    value: Option<(usize, usize)>,
    end: usize,
}

fn attr_find(b: &[u8], k: usize) -> Option<FoundAttr> {
    let a = attribute(b, k)?;
    let end = skip_attr_gap(b, a.value_end.unwrap_or(a.name.1));
    Some(FoundAttr {
        name: a.name,
        value: a.value,
        end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log(Vec<String>);

    impl Sink for Log {
        fn start(&mut self, tag: String, attrs: Vec<(String, Option<String>)>, sc: bool) {
            self.0
                .push(format!("<{tag} {attrs:?}{}>", if sc { "/" } else { "" }));
        }
        fn end(&mut self, tag: String) {
            self.0.push(format!("</{tag}>"));
        }
        fn text(&mut self, text: String) {
            self.0.push(format!("{text:?}"));
        }
    }

    fn log(html: &str) -> Vec<String> {
        let mut l = Log::default();
        tokenize(html, &mut l);
        l.0
    }

    #[test]
    fn tags_and_attributes() {
        assert_eq!(
            log(r#"<DIV Class="a b" data-x='1 &amp; 2' hidden v=bare>t&lt;</div>"#),
            vec![
                r#"<div [("class", Some("a b")), ("data-x", Some("1 & 2")), ("hidden", None), ("v", Some("bare"))]>"#,
                r#""t<""#,
                "</div>",
            ]
        );
        assert_eq!(
            log("<br/><img src=x />"),
            vec!["<br []/>", r#"<img [("src", Some("x"))]/>"#]
        );
    }

    #[test]
    fn odd_markup() {
        assert_eq!(
            log("a < b <!-- c --> d"),
            vec![r#""a ""#, r#""<""#, r#"" b ""#, r#"" d""#]
        );
        assert_eq!(log("x<div class=\"open"), vec![r#""x""#]);
        assert_eq!(log("x</"), vec![r#""x""#, r#""</""#]);
        assert_eq!(
            log("<p>a</>b</ x>c"),
            vec!["<p []>", r#""a""#, r#""b""#, r#""c""#]
        );
        assert_eq!(log("<!DOCTYPE html><?pi?><![CDATA[x]]>y"), vec![r#""y""#]);
    }

    #[test]
    fn raw_text() {
        assert_eq!(
            log("<script>if (a<b) &amp;</script ><title>&amp;</title>"),
            vec![
                "<script []>",
                r#""if (a<b) &amp;""#,
                "</script>",
                "<title []>",
                r#""&""#,
                "</title>"
            ]
        );
        assert_eq!(
            log("<style>never closed</styl"),
            vec!["<style []>", r#""never closed</styl""#]
        );
    }
}
