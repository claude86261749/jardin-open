//! HTML to Markdown, with a site's own rules for what to leave out and for its special blocks
//! ([`Rules`]). Formulas (KaTeX) come out as TeX between `$`s, code blocks in fences that hold
//! them, lists and tables wherever their items and rows sit (AI Studio wraps them in elements of
//! its own).
//!
//! Text is read with its white space folded; the text of a `<pre>` is taken as it is, in a fence.
//! (The Python server passed an "inside a pre" flag down that nothing ever set, so it is gone.)
//!
//! The conversion recurses over the tree, so it stops at [`MAX_DEPTH`] levels with an error
//! instead of running out of stack: the Python server failed there too (its recursion limit),
//! and the runner then falls back to the extension's own reading of the page.

use std::sync::LazyLock;

use regex::Regex;

use crate::PageError;
use crate::html::{Child, Node, Selector};
use crate::py;
use crate::text::{fence, fold_spaces, norm, tidy};

/// How deep the HTML may nest for the conversion (the pages nest a few dozen levels).
pub(crate) const MAX_DEPTH: usize = 300;

/// Elements that stand on their own lines.
const BLOCK: [&str; 32] = [
    "p",
    "div",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "aside",
    "nav",
    "figure",
    "figcaption",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "li",
    "table",
    "pre",
    "blockquote",
    "dl",
    "dt",
    "dd",
    "details",
    "summary",
    "form",
    "fieldset",
    "hr",
    "address",
];

static KATEX: LazyLock<Selector> = LazyLock::new(|| Selector::new(".katex"));
static KATEX_DISPLAY: LazyLock<Selector> = LazyLock::new(|| Selector::new(".katex-display"));
static TEX: LazyLock<Selector> =
    LazyLock::new(|| Selector::new(r#"annotation[encoding="application/x-tex"]"#));
static CODE: LazyLock<Selector> = LazyLock::new(|| Selector::new("code"));
static LI: LazyLock<Selector> = LazyLock::new(|| Selector::new("li"));
static TR: LazyLock<Selector> = LazyLock::new(|| Selector::new("tr"));
static CELL: LazyLock<Selector> = LazyLock::new(|| Selector::new("td, th"));
static LANGUAGE: LazyLock<Regex> = LazyLock::new(|| py::regex(r"language-([\w+-]+)"));
static ITALIC: LazyLock<Regex> = LazyLock::new(|| py::regex(r"font-style:\s*italic"));
static LINE_BREAK: LazyLock<Regex> = LazyLock::new(|| py::regex(r"\s*\n\s*"));

/// A site's own rules for its pages.
pub(crate) trait Rules {
    /// The site's own elements, drawn its way (a link drawn as a button, a code block with its
    /// header): Some(text) for one, None for an ordinary element. Asked before [`Rules::skip`].
    fn special(&self, el: Node<'_>) -> Option<String>;
    /// Whether an element (and all inside it) is never part of the text: buttons, icons, ...
    fn skip(&self, el: Node<'_>) -> bool;
}

/// The Markdown of an element.
pub(crate) fn markdown(rules: &dyn Rules, el: Node<'_>) -> Result<String, PageError> {
    Converter { rules }.element(el, 0)
}

/// A formula, read once as TeX (`$...$` inline, `$$...$$` as a block), or None when it isn't
/// one. KaTeX puts three copies in the page: hidden MathML with the TeX source as an
/// annotation, and the visible boxes.
pub(crate) fn math_of(el: Node<'_>) -> Option<String> {
    let is = |c: &str| el.has_class(c);
    if let Some(tex) = el.attr("data-math") {
        if is("math-inline") || is("math-block") || el.find(&KATEX).is_some() {
            let block = is("math-block") || el.find(&KATEX_DISPLAY).is_some() || el.tag() == "div";
            return Some(formula(py::strip(tex), block));
        }
    }
    // AI Studio (Dec 2026): <ms-katex class="inline"> (or without "inline" for a display
    // formula) around <pre><code class="rendered"><span class="katex">; never a code block.
    if el.tag() == "ms-katex" || (matches!(el.tag(), "pre" | "code") && el.find(&KATEX).is_some()) {
        let ann = el.find(&TEX)?;
        let host = if el.tag() == "ms-katex" {
            el
        } else {
            el.ancestors(None)
                .find(|a| a.tag() == "ms-katex")
                .unwrap_or(el)
        };
        let block = (host.tag() == "ms-katex" && !host.has_class("inline"))
            || el.find(&KATEX_DISPLAY).is_some();
        return Some(formula(py::strip(&ann.text()), block));
    }
    if is("katex") || is("katex-display") {
        let ann = el.find(&TEX)?;
        let block = is("katex-display") || el.ancestors(None).any(|a| a.has_class("katex-display"));
        return Some(formula(py::strip(&ann.text()), block));
    }
    None
}

fn formula(tex: &str, block: bool) -> String {
    if block {
        format!("\n\n$${tex}$$\n\n")
    } else {
        format!("${tex}$")
    }
}

struct Converter<'r> {
    rules: &'r dyn Rules,
}

impl Converter<'_> {
    fn child(&self, c: Child<'_>, depth: usize) -> Result<String, PageError> {
        match c {
            Child::Text(t) => Ok(fold_spaces(t)),
            Child::Element(e) => self.element(e, depth),
        }
    }

    fn kids(&self, el: Node<'_>, depth: usize) -> Result<String, PageError> {
        el.children().map(|c| self.child(c, depth + 1)).collect()
    }

    fn element(&self, el: Node<'_>, depth: usize) -> Result<String, PageError> {
        if depth > MAX_DEPTH {
            return Err(PageError::new(format!(
                "the answer's HTML nests deeper than {MAX_DEPTH} levels"
            )));
        }
        if let Some(special) = self.rules.special(el) {
            return Ok(special);
        }
        if self.rules.skip(el) || matches!(el.tag(), "textarea" | "input") {
            return Ok(String::new());
        }
        if let Some(m) = math_of(el) {
            return Ok(m);
        }
        let tag = el.tag();
        Ok(match tag {
            "pre" => {
                let class = el.find(&CODE).and_then(|c| c.attr("class")).unwrap_or("");
                let lang = LANGUAGE
                    .captures(class)
                    .map_or("", |m| m.get(1).map_or("", |g| g.as_str()));
                fence(lang, &el.text())
            }
            "code" => format!("`{}`", el.text()),
            "span" if el.has_class("inline-code") => format!("`{}`", el.text()),
            "span" if ITALIC.is_match(el.attr("style").unwrap_or("")) => {
                emphasis(&self.kids(el, depth)?, "*")
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = usize::from(tag.as_bytes()[1] - b'0');
                format!(
                    "\n\n{} {}\n\n",
                    "#".repeat(level),
                    norm(&self.kids(el, depth)?)
                )
            }
            "strong" | "b" => emphasis(&self.kids(el, depth)?, "**"),
            "em" | "i" => emphasis(&self.kids(el, depth)?, "*"),
            "a" => {
                let t = self.kids(el, depth)?;
                let href = el.attr("href").unwrap_or("");
                if href.starts_with("http:") || href.starts_with("https:") {
                    format!("[{t}]({href})")
                } else {
                    t
                }
            }
            "br" => "\n".into(),
            "hr" => "\n\n---\n\n".into(),
            "img" => match el.attr("alt").filter(|a| !a.is_empty()) {
                Some(alt) => format!("[image: {alt}]"),
                None => "[image]".into(),
            },
            "ul" | "ol" => self.list(el, depth)?,
            "blockquote" => {
                let inner = tidy(&self.kids(el, depth)?);
                let quoted: Vec<String> = inner.split('\n').map(|l| format!("> {l}")).collect();
                format!("\n\n{}\n\n", quoted.join("\n"))
            }
            "table" => self.table(el, depth)?,
            _ => {
                let inner = self.kids(el, depth)?;
                if BLOCK.contains(&tag) {
                    format!("\n\n{inner}\n\n")
                } else {
                    inner
                }
            }
        })
    }

    /// Items wherever they sit (wrapped in other elements), but not those of a nested list.
    fn list(&self, el: Node<'_>, depth: usize) -> Result<String, PageError> {
        let ordered = el.tag() == "ol";
        let items = el
            .find_all(&LI)
            .into_iter()
            .filter(|li| li.ancestors(None).find(|a| matches!(a.tag(), "ul" | "ol")) == Some(el));
        let start = el.attr("start").filter(|s| !s.is_empty()).unwrap_or("1");
        let mut lines = Vec::new();
        for (i, li) in items.enumerate() {
            let body: String = li
                .children()
                .map(|c| self.child(c, depth + 1))
                .collect::<Result<_, _>>()?;
            let body = tidy(&body).replace('\n', "\n   ");
            let marker = if ordered {
                format!("{}. ", list_number(start, i))
            } else {
                "- ".to_string()
            };
            lines.push(marker + &body);
        }
        Ok(format!("\n\n{}\n\n", lines.join("\n")))
    }

    /// Rows and cells wherever they sit (AI Studio wraps them in ms-cmark-node), not a nested
    /// table's.
    fn table(&self, el: Node<'_>, depth: usize) -> Result<String, PageError> {
        let trs: Vec<Node<'_>> = el
            .find_all(&TR)
            .into_iter()
            .filter(|tr| tr.ancestors(None).find(|a| a.tag() == "table") == Some(el))
            .collect();
        let mut rows = Vec::with_capacity(trs.len() + 1);
        let mut cols = 1;
        for &tr in &trs {
            let row = cells(tr);
            cols = cols.max(row.len());
            let texts: Vec<String> = row
                .into_iter()
                .map(|td| Ok(norm(&self.element(td, depth + 1)?).replace('|', "\\|")))
                .collect::<Result<_, PageError>>()?;
            rows.push(format!("| {} |", texts.join(" | ")));
        }
        if rows.is_empty() {
            return Ok(String::new());
        }
        rows.insert(1, format!("|{}", " --- |".repeat(cols)));
        Ok(format!("\n\n{}\n\n", rows.join("\n")))
    }
}

/// A row's cells wherever they sit, not a nested row's.
fn cells(tr: Node<'_>) -> Vec<Node<'_>> {
    tr.find_all(&CELL)
        .into_iter()
        .filter(|c| c.ancestors(None).find(|a| a.tag() == "tr") == Some(tr))
        .collect()
}

/// `mark` around the text, with its spaces outside (a space is kept only where there was one
/// without a line break) and its line breaks as spaces.
fn emphasis(kids: &str, mark: &str) -> String {
    let rest = kids.trim_start_matches(py::is_space);
    let lead = &kids[..kids.len() - rest.len()];
    let t = rest.trim_end_matches(py::is_space);
    let trail = &rest[t.len()..];
    let space = |w: &str| {
        if !w.is_empty() && !w.contains('\n') {
            " "
        } else {
            ""
        }
    };
    if t.is_empty() {
        return space(&format!("{lead}{trail}")).to_string();
    }
    format!(
        "{}{mark}{}{mark}{}",
        space(lead),
        LINE_BREAK.replace_all(t, " "),
        space(trail)
    )
}

/// The number of an ordered list's item `i`: `start` (its attribute, when it is a number) plus i.
/// Any number of digits, as Python's integers have.
fn list_number(start: &str, i: usize) -> String {
    if !start.bytes().all(|b| b.is_ascii_digit()) {
        return (1 + i).to_string();
    }
    let digits = start.trim_start_matches('0');
    if digits.len() < 19 {
        let n: u64 = digits.parse().unwrap_or(0);
        return (n + i as u64).to_string();
    }
    // Longer than u64 holds: add i to the decimal digits.
    let mut out: Vec<u8> = digits.bytes().rev().map(|b| b - b'0').collect();
    let mut carry = i as u64;
    for d in out.iter_mut() {
        if carry == 0 {
            break;
        }
        let v = u64::from(*d) + carry;
        *d = (v % 10) as u8;
        carry = v / 10;
    }
    while carry > 0 {
        out.push((carry % 10) as u8);
        carry /= 10;
    }
    out.iter().rev().map(|d| char::from(b'0' + d)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::parse;

    struct Plain;

    impl Rules for Plain {
        fn special(&self, _: Node<'_>) -> Option<String> {
            None
        }
        fn skip(&self, el: Node<'_>) -> bool {
            el.tag() == "button"
        }
    }

    fn md(html: &str) -> String {
        let doc = parse(html);
        tidy(&markdown(&Plain, doc.root()).unwrap())
    }

    #[test]
    fn inline_and_blocks() {
        assert_eq!(
            md("<div><p>a <b> bold </b>and<i>\nit</i></p><button>x</button></div>"),
            "a  **bold** and *it*"
        );
        assert_eq!(
            md(r#"<div><a href="https://x.dev">x</a> <a href="/rel">rel</a></div>"#),
            "[x](https://x.dev) rel"
        );
        assert_eq!(
            md("<div><h2>  Title\n here </h2><hr><img alt='pic'><img></div>"),
            "## Title here\n\n---\n\n[image: pic][image]"
        );
        assert_eq!(
            md(r#"<pre><code class="language-rust">fn x() {}</code></pre>"#),
            "```rust\nfn x() {}\n```"
        );
        assert_eq!(
            md("<blockquote><p>a</p><p>b</p></blockquote>"),
            "> a\n>\n> b"
        );
    }

    #[test]
    fn lists_and_tables() {
        assert_eq!(
            md(r#"<ol start="3"><x><li>a</li></x><li>b<ul><li>c</li></ul></li></ol>"#),
            "3. a\n4. b\n\n   - c"
        );
        assert_eq!(
            md(
                "<table><ms-cmark-node><tr><th>a|b</th><th>c</th></tr></ms-cmark-node><tr><td>1</td></tr></table>"
            ),
            "| a\\|b | c |\n| --- | --- |\n| 1 |"
        );
        assert_eq!(
            list_number("99999999999999999999", 3),
            "100000000000000000002"
        );
        assert_eq!(list_number("007", 1), "8");
    }

    #[test]
    fn formulas() {
        assert_eq!(
            md(r#"<p>so <span class="math-inline" data-math=" x^2 ">..</span></p>"#),
            "so $x^2$"
        );
        let ann = r#"<annotation encoding="application/x-tex">a &lt; b</annotation>"#;
        assert_eq!(
            md(&format!(
                r#"<ms-katex class="inline"><span class="katex">{ann}</span></ms-katex>"#
            )),
            "$a < b$"
        );
        assert_eq!(
            md(&format!(
                r#"<ms-katex><span class="katex">{ann}</span></ms-katex>"#
            )),
            "$$a < b$$"
        );
    }

    #[test]
    fn too_deep_is_an_error() {
        let html = "<div>".repeat(MAX_DEPTH + 5);
        let doc = parse(&html);
        assert!(markdown(&Plain, doc.root()).is_err());
        let ok = "<div>".repeat(MAX_DEPTH - 5);
        let doc = parse(&ok);
        assert!(markdown(&Plain, doc.root()).is_ok());
    }
}
