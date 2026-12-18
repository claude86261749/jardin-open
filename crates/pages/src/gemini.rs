//! The Gemini app's answer turns: the answer, errors, the sources it cites, its own widgets
//! and the images it made, and whether it is still working.
//!
//! What the live page looks like (checked December 2026) is noted where it matters. The answer
//! is the `.markdown` element in the turn's `message-content` (or `.markdown-main-panel`).

use std::sync::LazyLock;

use regex::Regex;

use crate::PageError;
use crate::html::{Doc, Node, Selector, parse};
use crate::markdown::{Rules, markdown};
use crate::py;
use crate::reading::{Answer, GeminiExtras, Reading, Source, Widget};
use crate::text::{fence, norm, tidy};

/// Never part of an answer: buttons and icons, source chips and footnotes (kept apart as
/// links), the action bar, code block headers, screen-reader-only labels.
const SKIP: &str = "button, mat-icon, gem-icon, svg, style, script, source-footnote, sources-carousel-inline, \
    source-inline-chip, sources-list, .hide-from-message-actions, message-actions, .code-block-decoration, \
    .cdk-visually-hidden, .table-block-footer, .export-button";

/// An answer that is the app saying something went wrong.
static ERROR_ANSWER: LazyLock<Regex> = LazyLock::new(|| {
    py::regex(
        r"(?i)^(something went wrong|i'm having a hard time|there was a problem|an error occurred|you've reached your|you have reached your|i couldn't complete|sorry, something went wrong|we're experiencing|gemini is (?:currently )?(?:unavailable|at capacity))",
    )
});

/// The Gemini app's reader, its selectors compiled once.
pub(crate) struct Gemini {
    skip: Selector,
    card_title: Selector,
    anchor_text: Selector,
    pre: Selector,
    decoration: Selector,
    errors: Selector,
    a: Selector,
    chip: Selector,
    retry: Selector,
    waiting: Selector,
    generated_image: Selector,
    img: Selector,
    footer: Selector,
}

impl Rules for Gemini {
    fn special(&self, el: Node<'_>) -> Option<String> {
        self.code_block(el)
    }

    fn skip(&self, el: Node<'_>) -> bool {
        el.matches(&self.skip)
    }
}

impl Gemini {
    pub(crate) fn new() -> Self {
        let s = Selector::new;
        Self {
            skip: s(SKIP),
            card_title: s(".card-title"),
            anchor_text: s(".ec-anchor-text"),
            pre: s("pre"),
            decoration: s(".code-block-decoration"),
            errors: s(".error-message, [class*=error-container], [class*=errorMessage]"),
            a: s("a"),
            chip: s("immersive-entry-chip"),
            retry: s("[data-test-id=retry-without-tool-button]"),
            waiting: s("thinking-dots-animation, image-gen-wait-time-starter"),
            generated_image: s("generated-image"),
            img: s("img"),
            footer: s(".response-footer.complete, message-actions"),
        }
    }

    fn code_block(&self, el: Node<'_>) -> Option<String> {
        // Images the model made (image generation, Dec 2026): generated-image > single-image >
        // button > img (a blob: address). The runner saves them as files of the answer.
        if el.tag() == "generated-image" {
            return Some("\n\n[Generated image]\n\n".into());
        }
        // The app's own widgets (an interactive quiz, Canvas, ...; Dec 2026): an
        // immersive-entry-chip with a title card, opened in a side panel, and often a "Try
        // again without ..." button. Their content isn't in the answer: say so.
        if el.tag() == "immersive-entry-chip" {
            let title = el
                .find(&self.card_title)
                .map(|t| norm(&t.text()))
                .unwrap_or_default();
            let named = if title.is_empty() {
                String::new()
            } else {
                format!(": {title}")
            };
            return Some(format!(
                "\n\n> [A Gemini app widget{named}. Its content opens in the app's side panel and isn't part of this text.]\n\n"
            ));
        }
        // Terms the app links to an explanation ("SMILES?", Dec 2026): expansion-link around a
        // button.ec-anchor with the term in .ec-anchor-text and a "?" cue. Keep the term.
        if el.tag() == "expansion-link" || (el.tag() == "button" && el.has_class("ec-anchor")) {
            return Some(match el.find(&self.anchor_text) {
                Some(term) => norm(&term.text()),
                None => {
                    let parts: Vec<String> = el
                        .elements()
                        .filter(|c| !c.has_class("ec-cue") && c.tag() != "sup")
                        .map(|c| c.text())
                        .collect();
                    norm(&parts.join(" "))
                }
            });
        }
        if el.tag() != "code-block" {
            return None;
        }
        let Some(pre) = el.find(&self.pre) else {
            return Some(String::new());
        };
        let lang = el
            .find(&self.decoration)
            .and_then(|head| head.elements().find(|c| c.tag() == "span"))
            .map(|span| norm(&span.text()))
            .unwrap_or_default()
            .to_lowercase();
        // The app labels a block without a language "Code snippet".
        let lang = if lang == "code snippet" || lang == "code" {
            ""
        } else {
            lang.as_str()
        };
        Some(fence(lang, &pre.text()))
    }

    /// The answer's Markdown element.
    fn markdown_el<'d>(&self, turn: Node<'d>) -> Option<Node<'d>> {
        turn.find_by(|e| {
            e.has_class("markdown")
                && (e.has_class("markdown-main-panel")
                    || e.ancestors(Some(turn))
                        .any(|a| a.tag() == "message-content"))
        })
    }

    fn answer(&self, turn: Node<'_>) -> Result<Answer, PageError> {
        let Some(md) = self.markdown_el(turn) else {
            return Ok(Answer::none());
        };
        Ok(Answer::new(tidy(&markdown(self, md)?), "markdown"))
    }

    fn turn_error(&self, turn: Node<'_>) -> Option<String> {
        for el in turn.find_all(&self.errors) {
            let t = norm(&el.text());
            if !t.is_empty() {
                return Some(py::prefix(&t, 400).to_string());
            }
        }
        let t = self
            .markdown_el(turn)
            .map(|md| norm(&md.text()))
            .unwrap_or_default();
        (!t.is_empty() && t.chars().count() < 400 && ERROR_ANSWER.is_match(&t)).then_some(t)
    }

    fn sources(&self, turn: Node<'_>) -> Vec<Source> {
        let mut out: Vec<Source> = Vec::new();
        for a in turn.find_all(&self.a) {
            let in_sources = a.ancestors(Some(turn)).any(|x| {
                matches!(
                    x.tag(),
                    "sources-list" | "source-inline-chip" | "sources-carousel-inline"
                )
            });
            if !in_sources {
                continue;
            }
            let href = a.attr("href").unwrap_or("");
            if (href.starts_with("http:") || href.starts_with("https:"))
                && !out.iter().any(|s| s.url == href)
            {
                out.push(Source {
                    url: href.to_string(),
                    title: py::prefix(&norm(&a.text()), 120).to_string(),
                });
            }
        }
        out
    }

    fn widgets(&self, turn: Node<'_>) -> Vec<Widget> {
        turn.find_all(&self.chip)
            .into_iter()
            .map(|chip| Widget {
                title: chip
                    .find(&self.card_title)
                    .map(|t| norm(&t.text()))
                    .unwrap_or_default(),
                retry: chip.find(&self.retry).map(|r| norm(&r.text())),
            })
            .collect()
    }

    fn busy(&self, turn: Node<'_>) -> bool {
        // While an image is made the turn has no text, only these (Dec 2026).
        self.markdown_el(turn)
            .is_some_and(|md| md.attr("aria-busy") == Some("true"))
            || turn.find(&self.waiting).is_some()
            || turn
                .find_all(&self.generated_image)
                .iter()
                .any(|g| g.find(&self.img).is_none())
    }

    pub(crate) fn read(&self, turns_html: &[String]) -> Result<Reading, PageError> {
        let docs: Vec<Doc> = turns_html.iter().map(|h| parse(h)).collect();
        let turns: Vec<Node<'_>> = docs.iter().map(Doc::root).collect();
        let answers: Vec<Answer> = turns
            .iter()
            .map(|t| self.answer(*t))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|a| !a.text.is_empty())
            .collect();
        let mut r = Reading::from_answers(&answers);
        let err = turns.iter().find_map(|t| self.turn_error(*t));
        // An answer that is only the error isn't an answer.
        if let (Some(e), [one]) = (&err, answers.as_slice()) {
            if norm(&one.text) == norm(e) {
                r.text = String::new();
            }
        }
        if answers.len() != 1 {
            r.plain = r.text.clone();
        }
        r.turn_error = err;
        r.turn_chars = turns
            .iter()
            .map(|t| {
                self.markdown_el(*t)
                    .map_or(0, |md| norm(&md.text()).chars().count())
            })
            .sum();
        let last = turns.last().copied();
        r.finished = last.is_some_and(|l| !self.busy(l) && l.find(&self.footer).is_some());
        r.gemini = Some(match last {
            Some(l) => GeminiExtras {
                sources: self.sources(l),
                widgets: self.widgets(l),
                images: l.find_all(&self.generated_image).len(),
                busy: self.busy(l),
            },
            None => GeminiExtras::default(),
        });
        Ok(r)
    }
}
