//! The page reader's own selectors, as small as the readers need: a tag, `.class`, `[attr]`,
//! `[attr=value]`, `[attr*=value]`, `[attr^=value]`, `[attr$=value]`, and combinations of them
//! on one element (`button.close[aria-label]`), in comma-separated lists.
//!
//! Two quirks of the Python server's selectors are kept, since what the readers find depends
//! on them:
//!
//! - there are no combinators: the parts of `a b` (or `a > b`) are all conditions on one
//!   element, so such a selector matches nothing (unless the parts agree), and anything
//!   between the parts that isn't one is skipped;
//! - `*=` always ignores case (`[class*=Error]` is `[class*=error]`); `=`, `^=` and `$=` don't.

use std::sync::LazyLock;

use regex::Regex;

use super::Node;

static PART: LazyLock<Regex> = LazyLock::new(|| {
    crate::py::regex(
        r#"([a-zA-Z][\w-]*)|\.([\w-]+)|\[([\w-]+)(?:([*^$]?=)"?([^\]"]*)"?)?(?:\s+i)?\]"#,
    )
});

#[derive(Debug, Clone, PartialEq, Eq)]
enum Cond {
    Tag(String),
    Class(String),
    Has(String),
    Equals(String, String),
    /// Contains, ignoring case (the value is kept lowercase).
    Contains(String, String),
    StartsWith(String, String),
    EndsWith(String, String),
}

/// A compiled selector list.
#[derive(Debug, Clone)]
pub(crate) struct Selector {
    /// Any of these, each all of its conditions.
    any: Vec<Vec<Cond>>,
}

impl Selector {
    pub(crate) fn new(selector: &str) -> Self {
        let any = selector
            .split(',')
            .map(|one| {
                PART.captures_iter(one.trim())
                    .filter_map(|m| cond(&m))
                    .collect::<Vec<_>>()
            })
            .filter(|conds| !conds.is_empty())
            .collect();
        Self { any }
    }

    pub(crate) fn matches(&self, n: Node<'_>) -> bool {
        self.any
            .iter()
            .any(|conds| conds.iter().all(|c| holds(c, n)))
    }
}

fn cond(m: &regex::Captures<'_>) -> Option<Cond> {
    if let Some(t) = m.get(1) {
        return Some(Cond::Tag(t.as_str().to_lowercase()));
    }
    if let Some(c) = m.get(2) {
        return Some(Cond::Class(c.as_str().to_string()));
    }
    let name = m.get(3)?.as_str().to_string();
    let val = m.get(5).map_or("", |v| v.as_str()).to_string();
    Some(match m.get(4).map(|o| o.as_str()) {
        None => Cond::Has(name),
        Some("=") => Cond::Equals(name, val),
        Some("*=") => Cond::Contains(name, val.to_lowercase()),
        Some("^=") => Cond::StartsWith(name, val),
        Some(_) => Cond::EndsWith(name, val),
    })
}

fn holds(c: &Cond, n: Node<'_>) -> bool {
    match c {
        Cond::Tag(t) => n.tag() == t,
        Cond::Class(c) => n.has_class(c),
        Cond::Has(a) => n.attr(a).is_some(),
        Cond::Equals(a, v) => n.attr(a) == Some(v.as_str()),
        Cond::Contains(a, v) => n
            .attr(a)
            .is_some_and(|x| x.to_lowercase().contains(v.as_str())),
        Cond::StartsWith(a, v) => n.attr(a).is_some_and(|x| x.starts_with(v.as_str())),
        Cond::EndsWith(a, v) => n.attr(a).is_some_and(|x| x.ends_with(v.as_str())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::parse;

    fn count(html: &str, sel: &str) -> usize {
        let doc = parse(html);
        doc.root().find_all(&Selector::new(sel)).len()
    }

    #[test]
    fn simple_selectors() {
        let html = r#"<div><button class="close x" aria-label="Close">x</button><a data-test-id="retry-button">r</a><span class="ErrorBox">e</span></div>"#;
        assert_eq!(count(html, "button.close[aria-label]"), 1);
        assert_eq!(count(html, "[data-test-id=retry-button]"), 1);
        assert_eq!(
            count(html, "[data-test-id^=retry], [data-test-id$=button]"),
            1
        );
        assert_eq!(count(html, "[class*=error]"), 1);
        assert_eq!(count(html, "a, span"), 2);
    }

    #[test]
    fn no_combinators() {
        let html = "<div><p><b>x</b></p></div>";
        assert_eq!(count(html, "p b"), 0);
        assert_eq!(count(html, "p > b"), 0);
        assert_eq!(count(html, "b b"), 1);
    }
}
