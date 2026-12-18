//! AI Studio's answer turns: the answer, the model's reasoning ("thoughts"), errors, function
//! calls, and whether a turn is queued, finished, or not drawn yet.
//!
//! What the live page looks like (checked December 2026) is noted where it matters. A turn is
//! an `ms-chat-turn`; its text is in `ms-prompt-chunk`s, `ms-text-chunk`s or `ms-cmark-node`s;
//! reasoning is in `ms-thought-chunk`s or `ms-agent-activity-steps`; function calls are
//! `ms-function-call`-like elements (or elements whose class says so).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::PageError;
use crate::html::{Doc, Node, Selector, parse};
use crate::markdown::{Rules, markdown};
use crate::py;
use crate::reading::{Answer, FunctionCall, Reading};
use crate::text::{fence, norm, tidy};

/// Never part of an answer: buttons and icons, the "Model" label and time, the run-time pill,
/// the footer (with the feedback buttons), the action strip under a turn (its buttons and time),
/// and the "Thinking" shimmer of a waiting turn.
const CHROME: &str = "button, mat-icon, .mat-icon, .material-symbols-outlined, .material-icons, svg, style, script, \
    .model-run-time-pill, .turn-footer, .actions, ms-chat-turn-options, .turn-options, .author-label, \
    .timestamp, ms-chat-loading-indicator, .thinking-shimmer, .turn-action-strip, .initial-working-label";
const TURN_ERRORS: &str =
    "[class*=error], [class*=Error], ms-callout, [role=alert], .warning, .model-error";
const FN_ATTR: &str = "[class*=function-call], [class*=functionCall], [data-test-id*=function-call], \
    [class*=function-response], [class*=functionResponse], [data-test-id*=function-response]";
/// Words around a function call that are never its name.
const FN_WORDS: [&str; 25] = [
    "function",
    "functions",
    "function_call",
    "call",
    "calls",
    "called",
    "calling",
    "arguments",
    "args",
    "argument",
    "parameters",
    "response",
    "code",
    "json",
    "data_object",
    "build",
    "expand_more",
    "expand_less",
    "content_copy",
    "send",
    "edit",
    "tool",
    "tools",
    "result",
    "input",
];

static THOUGHT_HEADER: LazyLock<Regex> = LazyLock::new(|| py::regex(r"(?i)^\s*(thought|thinking)"));
static RESPONSE: LazyLock<Regex> = LazyLock::new(|| py::regex(r"(?i)response"));
/// The lines a reasoning block's header leaves in its text.
static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    py::regex(
        r"(?i)^(\[image\]\s*)*(thoughts?( \(experimental\))?|thought|thinking|expand to view model thoughts|collapse to hide model thoughts|auto)?$",
    )
});
static ERROR_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    py::regex(r"(?i)error|fail|unavailable|quota|limit|try again|blocked|overloaded")
});
static ERROR_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    py::regex(r"(?i)(an? (internal )?error|failed to|unavailable|try again later|quota|rate limit)")
});
static NAME: LazyLock<Regex> = LazyLock::new(|| py::regex(r"^[A-Za-z_][\w.-]{0,63}$"));
static WORD: LazyLock<Regex> = LazyLock::new(|| py::regex(r"[A-Za-z_][\w.-]{0,63}"));
static FENCED: LazyLock<Regex> = LazyLock::new(|| py::regex(r"```[\s\S]*?```"));
static NOT_WORD: LazyLock<Regex> = LazyLock::new(|| py::regex(r"[^\w]"));
static BRACE_OR_COLON: LazyLock<Regex> = LazyLock::new(|| py::regex(r"[{:]"));

/// AI Studio's reader, its selectors compiled once.
pub(crate) struct AiStudio {
    chrome: Selector,
    turn_errors: Selector,
    fn_attr: Selector,
    prompt_chunk: Selector,
    text_chunk: Selector,
    cmark_node: Selector,
    loading: Selector,
    working: Selector,
    run_time: Selector,
    action_strip: Selector,
    live_timer: Selector,
    drawn: Selector,
    turn_content: Selector,
    virtual_scroll: Selector,
    header_title: Selector,
    thought_detail: Selector,
    fn_or_tool_call: Selector,
    tool_primary: Selector,
    pre: Selector,
    preview: Selector,
    pre_or_code: Selector,
    title_text: Selector,
    named: Selector,
}

/// What the Markdown of a turn leaves out besides the chrome.
#[derive(Clone, Copy)]
enum LeaveOut {
    Nothing,
    /// The answer's own text: no reasoning, no function calls.
    ThoughtsAndCalls,
    /// The turn's size: no function calls.
    Calls,
}

struct AiRules<'a> {
    site: &'a AiStudio,
    leave_out: LeaveOut,
}

impl Rules for AiRules<'_> {
    fn special(&self, el: Node<'_>) -> Option<String> {
        self.site.code_block(el)
    }

    fn skip(&self, el: Node<'_>) -> bool {
        el.matches(&self.site.chrome)
            || match self.leave_out {
                LeaveOut::Nothing => false,
                LeaveOut::ThoughtsAndCalls => self.site.is_thought(el) || self.site.is_fn(el),
                LeaveOut::Calls => self.site.is_fn(el),
            }
    }
}

impl AiStudio {
    pub(crate) fn new() -> Self {
        let s = Selector::new;
        Self {
            chrome: s(CHROME),
            turn_errors: s(TURN_ERRORS),
            fn_attr: s(FN_ATTR),
            prompt_chunk: s("ms-prompt-chunk"),
            text_chunk: s("ms-text-chunk"),
            cmark_node: s("ms-cmark-node"),
            loading: s("ms-chat-loading-indicator"),
            working: s(".initial-working-label"),
            run_time: s(".model-run-time-pill"),
            action_strip: s(".turn-action-strip"),
            live_timer: s("button.turn-action-strip-meta"),
            drawn: s(".toggle-edit-button"),
            turn_content: s(".turn-content"),
            virtual_scroll: s(".virtual-scroll-container"),
            header_title: s(".header-title"),
            thought_detail: s(".thought-detail-text"),
            fn_or_tool_call: s("[class*=function], [class*=tool-call]"),
            tool_primary: s(".tool-primary"),
            pre: s("pre"),
            preview: s(".preview"),
            pre_or_code: s("pre, code"),
            title_text: s(".title-text"),
            named: s("[class*=function-name], [class*=name], [data-test-id*=name], [class*=title]"),
        }
    }

    fn md(&self, el: Node<'_>, leave_out: LeaveOut) -> Result<String, PageError> {
        markdown(
            &AiRules {
                site: self,
                leave_out,
            },
            el,
        )
    }

    /// AI Studio's own elements: reasoning steps' titles, and code blocks.
    fn code_block(&self, el: Node<'_>) -> Option<String> {
        // Reasoning as steps (Dec 2026): ms-agent-activity-steps with a "Thought" header button
        // and per step a button.tool-summary-row (its title in .tool-primary) over the step's
        // text. Keep the titles as headings; the header and icons go.
        if el.tag() == "button" && el.has_class("tool-summary-row") {
            let title = el
                .find(&self.tool_primary)
                .map(|t| norm(&t.text()))
                .unwrap_or_default();
            return Some(if title.is_empty() {
                String::new()
            } else {
                format!("\n\n**{title}**\n\n")
            });
        }
        if el.tag() != "ms-code-block" {
            return None;
        }
        Some(match el.find(&self.pre) {
            Some(pre) => fence(el.attr("data-test-language").unwrap_or(""), &pre.text()),
            // An HTML block still behind AI Studio's preview warning (the extension presses its
            // Cancel; an older extension doesn't): the code isn't in the page.
            None if el.find(&self.preview).is_some() => {
                "\n\n> [AI Studio hid this HTML code behind its preview warning; it isn't part of this text.]\n\n".into()
            }
            None => String::new(),
        })
    }

    fn is_thought(&self, e: Node<'_>) -> bool {
        if e.tag() == "ms-agent-activity-steps" {
            // Reasoning steps (their header says "Thought"; a collapsed step has no text on the
            // page yet), not tool steps.
            let head = e.find(&self.header_title);
            let thought = e.find(&self.thought_detail).is_some()
                || head.is_some_and(|h| THOUGHT_HEADER.is_match(&h.text()));
            return thought && e.find(&self.fn_or_tool_call).is_none();
        }
        e.tag() == "ms-thought-chunk"
            || e.classes()
                .iter()
                .any(|c| c.to_lowercase().contains("thought"))
    }

    fn in_thought(&self, el: Node<'_>, turn: Node<'_>) -> bool {
        self.is_thought(el) || el.ancestors(Some(turn)).any(|a| self.is_thought(a))
    }

    fn is_fn(&self, e: Node<'_>) -> bool {
        let tag = e.tag();
        let named = [
            "ms-function-call",
            "ms-function-response",
            "ms-tool-call",
            "ms-tool-response",
        ];
        if named.iter().any(|p| tag.starts_with(p)) {
            return true;
        }
        e.matches(&self.fn_attr) && e.find(&self.text_chunk).is_none()
    }

    fn is_fn_response(e: Node<'_>) -> bool {
        RESPONSE.is_match(e.tag())
            || RESPONSE.is_match(e.attr("class").unwrap_or(""))
            || RESPONSE.is_match(e.attr("data-test-id").unwrap_or(""))
    }

    fn in_fn(&self, el: Node<'_>, turn: Node<'_>) -> bool {
        self.is_fn(el) || el.ancestors(Some(turn)).any(|a| self.is_fn(a))
    }

    /// A turn AI Studio hasn't drawn (it draws only those near the view): an empty content area.
    fn unrendered(&self, turn: Node<'_>) -> bool {
        turn.find(&self.turn_content)
            .is_some_and(|c| !c.has_element_child())
            && turn.find(&self.virtual_scroll).is_some()
    }

    // -- answer, reasoning, errors

    /// The elements matching `sel` that are neither reasoning nor a function call.
    fn outside<'d>(&self, turn: Node<'d>, sel: &Selector) -> Vec<Node<'d>> {
        turn.find_all(sel)
            .into_iter()
            .filter(|c| !self.in_thought(*c, turn) && !self.in_fn(*c, turn))
            .collect()
    }

    fn answer(&self, turn: Node<'_>) -> Result<Answer, PageError> {
        for (via, sel) in [
            ("chunks", &self.prompt_chunk),
            ("text-chunks", &self.text_chunk),
            ("markdown", &self.cmark_node),
        ] {
            // The outermost of them: a chunk inside another is read with it.
            let parts: Vec<Node<'_>> = self
                .outside(turn, sel)
                .into_iter()
                .filter(|p| !p.ancestors(Some(turn)).any(|a| a.matches(sel)))
                .collect();
            let texts = parts
                .iter()
                .map(|p| self.md(*p, LeaveOut::ThoughtsAndCalls))
                .collect::<Result<Vec<_>, _>>()?;
            let text = tidy(&texts.join("\n\n"));
            if !text.is_empty() {
                return Ok(Answer::new(text, via));
            }
        }
        let mut chunks = self.outside(turn, &self.text_chunk);
        chunks.extend(self.outside(turn, &self.cmark_node));
        if let Some(last) = chunks.last() {
            let text = tidy(&self.md(*last, LeaveOut::ThoughtsAndCalls)?);
            if !text.is_empty() {
                return Ok(Answer::new(text, "last-chunk"));
            }
        }
        if self.thought_roots(turn).is_empty() && self.calls(turn).is_empty() {
            for area in self.outside(turn, &self.turn_content) {
                let text = tidy(&self.md(area, LeaveOut::ThoughtsAndCalls)?);
                if !text.is_empty() {
                    return Ok(Answer::new(text, "turn-content"));
                }
            }
        }
        Ok(Answer::none())
    }

    fn thought_roots<'d>(&self, turn: Node<'d>) -> Vec<Node<'d>> {
        turn.elements()
            .filter(|e| self.is_thought(*e) && !e.ancestors(Some(turn)).any(|a| self.is_thought(a)))
            .collect()
    }

    fn thoughts(&self, turn: Node<'_>) -> Result<String, PageError> {
        let parts = self
            .thought_roots(turn)
            .into_iter()
            .map(|r| self.md(r, LeaveOut::Nothing))
            .collect::<Result<Vec<_>, _>>()?;
        let text = tidy(&parts.join("\n\n"));
        let lines: Vec<&str> = text
            .split('\n')
            .filter(|l| py::strip(l).is_empty() || !HEADER.is_match(py::strip(l)))
            .collect();
        Ok(tidy(&lines.join("\n").replace("[image]", "")))
    }

    fn turn_error(&self, turn: Node<'_>) -> Result<Option<String>, PageError> {
        for el in turn.find_all(&self.turn_errors) {
            if self.in_thought(el, turn)
                || el.ancestors(Some(turn)).any(|a| a.tag() == "ms-text-chunk")
                || self.in_fn(el, turn)
            {
                continue;
            }
            let mut t = norm(&if el.tag() != "ms-callout" {
                self.md(el, LeaveOut::Nothing)?
            } else {
                el.text()
            });
            if t.is_empty() {
                t = norm(&el.text());
            }
            if !t.is_empty() && ERROR_WORDS.is_match(&t) {
                return Ok(Some(py::prefix(&t, 400).to_string()));
            }
        }
        if turn.find(&self.text_chunk).is_none() && self.calls(turn).is_empty() {
            // The turn's own text, without its reasoning or buttons: a thought titled "Assessed
            // Rate Limits" is no rate limit.
            let t = norm(&self.md(turn, LeaveOut::ThoughtsAndCalls)?);
            if ERROR_TEXT.is_match(&t) {
                return Ok(Some(py::prefix(&t, 400).to_string()));
            }
        }
        Ok(None)
    }

    fn chars(&self, turn: Node<'_>) -> Result<usize, PageError> {
        Ok(norm(&self.md(turn, LeaveOut::Calls)?).chars().count())
    }

    /// AI Studio's "Thinking" before anything else shows: ms-chat-loading-indicator, or (Dec
    /// 2026) a shimmering .initial-working-label.
    fn waiting(&self, turn: Node<'_>) -> bool {
        turn.find(&self.loading).is_some() || turn.find(&self.working).is_some()
    }

    fn queued(&self, turn: Node<'_>) -> Result<bool, PageError> {
        Ok(self.waiting(turn)
            && self.thought_roots(turn).is_empty()
            && self.calls(turn).is_empty()
            && self.answer(turn)?.text.is_empty())
    }

    /// A turn AI Studio is done with, text drawn. Dec 2026 (probe): the action strip under a turn
    /// holds a counting timer (a button) while it runs; once the run ends it gets Rerun and the
    /// feedback buttons and the time as plain text, and Edit last, when the text is drawn. The
    /// run-time pill now counts while the turn runs, so it only says so where there's no strip.
    fn finished(&self, turn: Node<'_>) -> bool {
        if self.waiting(turn) {
            return false;
        }
        if let Some(strip) = turn.find(&self.action_strip) {
            return strip.find(&self.live_timer).is_none() && strip.find(&self.drawn).is_some();
        }
        turn.find(&self.run_time)
            .is_some_and(|pill| !norm(&pill.text()).is_empty())
    }

    // -- function calls

    fn calls<'d>(&self, turn: Node<'d>) -> Vec<Node<'d>> {
        turn.elements()
            .filter(|e| {
                self.is_fn(*e)
                    && !Self::is_fn_response(*e)
                    && !self.in_thought(*e, turn)
                    && !e.ancestors(Some(turn)).any(|a| self.is_fn(a))
            })
            .collect()
    }

    fn in_response(&self, x: Node<'_>, call: Node<'_>) -> bool {
        std::iter::once(x)
            .chain(x.ancestors(Some(call)))
            .any(|a| self.is_fn(a) && Self::is_fn_response(a))
    }

    /// A function call (the poll's `index`-th, in turn `turn`): its name, arguments (a JSON
    /// object), and what it says otherwise when the arguments can't be read.
    fn read_call(
        &self,
        el: Node<'_>,
        index: usize,
        turn: usize,
    ) -> Result<FunctionCall, PageError> {
        let md = self.md(el, LeaveOut::Nothing)?;
        let mut args = None;
        for c in el.find_all(&self.pre_or_code) {
            if self.in_response(c, el) {
                continue;
            }
            args = json_object(py::strip(&c.text()));
            if args.is_some() {
                break;
            }
        }
        let prose = FENCED.replace_all(&md, "\n").into_owned();
        if args.is_none() {
            // The first "{" to the last "}" of the Markdown. (The Python server also took a code
            // fence off its ends, which can't be there: the text starts with "{" and ends with "}".)
            if let (Some(i), Some(j)) = (md.find('{'), md.rfind('}')) {
                if i < j {
                    args = json_object(&md[i..=j]);
                }
            }
        }
        let mut name = None;
        let mut named = el.find_all(&self.title_text);
        named.extend(el.find_all(&self.named));
        for n in named {
            let t = norm(&self.md(n, LeaveOut::Nothing)?);
            if NAME.is_match(&t) && !is_fn_word(&t.to_lowercase()) {
                name = Some(t);
                break;
            }
        }
        if name.is_none() {
            name = WORD
                .find_iter(&prose)
                .map(|m| m.as_str())
                .find(|w| !is_fn_word(&w.to_lowercase()))
                .map(String::from);
        }
        let without_name = |s: &str| match &name {
            Some(n) => s.replace(n.as_str(), ""),
            None => s.replace('\0', ""),
        };
        let prose_rest = without_name(&prose);
        let kept: Vec<&str> = py::split_words(&prose_rest)
            .filter(|w| !is_fn_word(&NOT_WORD.replace_all(&w.to_lowercase(), "")))
            .collect();
        let rest = norm(&kept.join(" "));
        if args.is_none() && !BRACE_OR_COLON.is_match(&without_name(&md)) {
            args = Some(Map::new());
        }
        let raw = if args.is_some() {
            String::new()
        } else {
            py::prefix(&norm(if rest.is_empty() { &md } else { &rest }), 2000).to_string()
        };
        Ok(FunctionCall {
            index,
            turn,
            name,
            args,
            raw,
        })
    }

    // -- one poll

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
        let mut calls = Vec::new();
        for (ti, t) in turns.iter().enumerate() {
            for el in self.calls(*t) {
                calls.push(self.read_call(el, calls.len(), ti)?);
            }
        }
        let mut turn_error = None;
        for t in &turns {
            if let Some(e) = self.turn_error(*t)? {
                turn_error = Some(e);
                break;
            }
        }
        let mut turn_chars = 0;
        let mut thought_chars = 0;
        let mut thoughts = Vec::new();
        for t in &turns {
            turn_chars += self.chars(*t)?;
            let th = self.thoughts(*t)?;
            thought_chars += th.chars().count();
            if !th.is_empty() {
                thoughts.push(th);
            }
        }
        let last = turns.last().copied();
        let mut r = Reading::from_answers(&answers);
        r.turn_error = turn_error;
        r.calls = calls;
        r.turn_chars = turn_chars;
        r.thought_chars = thought_chars;
        r.thoughts = tidy(&thoughts.join("\n\n"));
        r.finished = last.is_some_and(|l| self.finished(l));
        r.queued_turn = match last {
            Some(l) => self.queued(l)?,
            None => false,
        };
        r.unrendered_turns = Some(turns.iter().filter(|t| self.unrendered(**t)).count());
        Ok(r)
    }
}

fn is_fn_word(w: &str) -> bool {
    FN_WORDS.contains(&w)
}

/// The text as a JSON object, if it is one.
fn json_object(text: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str(text) {
        Ok(Value::Object(m)) => Some(m),
        _ => None,
    }
}
