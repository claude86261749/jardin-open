//! Reading pages as text: the numbered interactive elements and the visible text the model
//! gets after every step (`[12] button "Search"`).

use serde_json::Value;

use crate::pyfmt;

/// Numbers the page's interactive elements (`data-asref`) and describes them.
pub const SNAPSHOT_JS: &str = r#"
(max) => {
  const sel = 'a[href], button, input, select, textarea, summary, [role=button], [role=link], [role=checkbox], ' +
    '[role=radio], [role=tab], [role=menuitem], [role=option], [role=switch], [role=combobox], [role=textbox], ' +
    '[role=searchbox], [role=slider], [contenteditable=""], [contenteditable=true], [onclick], [tabindex]:not([tabindex="-1"])';
  for (const e of document.querySelectorAll('[data-asref]')) e.removeAttribute('data-asref');
  const shown = (e) => {
    const r = e.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) return false;
    const s = getComputedStyle(e);
    return s.visibility !== 'hidden' && s.display !== 'none' && Number(s.opacity) > 0.05;
  };
  const clean = (t) => (t || '').replace(/\s+/g, ' ').trim();
  const items = [];
  let n = 0;
  for (const e of document.querySelectorAll(sel)) {
    if (!shown(e) || e.closest('[aria-hidden=true]') || (e.parentElement && e.parentElement.closest('[data-asref]') && !e.matches('input, select, textarea, button'))) continue;
    n++;
    e.setAttribute('data-asref', String(n));
    const r = e.getBoundingClientRect();
    const tag = e.tagName;
    const type = (e.getAttribute('type') || '').toLowerCase();
    let role = e.getAttribute('role') || ({A: 'link', BUTTON: 'button', SELECT: 'select', TEXTAREA: 'textbox', SUMMARY: 'summary'})[tag];
    if (!role && tag === 'INPUT') role = ({checkbox: 'checkbox', radio: 'radio', submit: 'button', button: 'button', reset: 'button', range: 'slider', file: 'file input', search: 'searchbox'})[type] || 'textbox';
    if (!role) role = e.isContentEditable ? 'textbox' : 'clickable';
    const label = e.labels && e.labels[0] ? e.labels[0].innerText : '';
    const name = clean(e.getAttribute('aria-label') || label || (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' ? '' : e.innerText) ||
      e.getAttribute('placeholder') || e.getAttribute('title') || e.getAttribute('alt') || (e.querySelector('img[alt]') || {}).alt || e.getAttribute('name') || '').slice(0, 100);
    const it = { ref: n, role, name, inView: r.bottom > 0 && r.top < innerHeight && r.right > 0 && r.left < innerWidth };
    if (tag === 'INPUT' || tag === 'TEXTAREA') {
      if (type === 'checkbox' || type === 'radio') it.checked = e.checked;
      else if (type !== 'submit' && type !== 'button') { it.value = clean(e.value).slice(0, 100); if (e.placeholder && name !== e.placeholder) it.placeholder = e.placeholder; }
    }
    if (tag === 'SELECT') it.value = clean((e.selectedOptions[0] || {}).text || '') , it.options = [...e.options].slice(0, 30).map(o => clean(o.text));
    if (tag === 'A') it.href = e.href;
    if (e.disabled || e.getAttribute('aria-disabled') === 'true') it.disabled = true;
    if (e.getAttribute('aria-expanded')) it.expanded = e.getAttribute('aria-expanded') === 'true';
    items.push(it);
  }
  items.sort((a, b) => (b.inView - a.inView) || (a.ref - b.ref));
  const se = document.scrollingElement || document.documentElement;
  return { items: items.slice(0, max), total: items.length, scrollY: Math.round(scrollY), scrollX: Math.round(scrollX),
    height: se.scrollHeight, viewport: innerHeight };
}
"#;

/// The text of the visible part of the page, in reading order.
pub const VISIBLE_TEXT_JS: &str = r#"
() => {
  const out = [];
  const walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
  let last = null;
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    const t = n.nodeValue.replace(/\s+/g, ' ').trim();
    if (!t) continue;
    const p = n.parentElement;
    if (!p || ['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE'].includes(p.tagName)) continue;
    const r = p.getBoundingClientRect();
    if (r.bottom <= 0 || r.top >= innerHeight || r.width < 1 || r.height < 1) continue;
    const s = getComputedStyle(p);
    if (s.visibility === 'hidden' || s.display === 'none') continue;
    const block = last && (p !== last && !last.contains(p) && !p.contains(last));
    out.push((block ? '\n' : ' ') + t);
    last = p;
  }
  return out.join('').replace(/[ ]*\n[ \n]*/g, '\n').trim();
}
"#;

/// Finds a text and scrolls to its first occurrence; returns up to 20 snippets.
pub const FIND_JS: &str = r#"
(q) => {
  q = q.toLowerCase();
  const hits = [];
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let n = walker.nextNode(); n && hits.length < 20; n = walker.nextNode()) {
    const t = n.nodeValue; const i = t.toLowerCase().indexOf(q);
    if (i < 0 || !n.parentElement || !n.parentElement.getClientRects().length) continue;
    hits.push({ el: n.parentElement, text: t.slice(Math.max(0, i - 80), i + q.length + 80).replace(/\s+/g, ' ').trim() });
  }
  if (hits.length) hits[0].el.scrollIntoView({ block: 'center' });
  return hits.map((h) => h.text);
}
"#;

/// Whether a text is shown on the page (as Playwright's `get_by_text`: case and runs of
/// spaces don't matter).
pub const HAS_TEXT_JS: &str = r#"
(q) => {
  const norm = (t) => (t || '').replace(/\s+/g, ' ').trim().toLowerCase();
  return norm((document.body || document.documentElement).innerText).includes(norm(q));
}
"#;

/// Makes `navigator.serviceWorker.register` refuse, in every new document. Requests a page
/// makes go through the guard proxy anyway; this keeps workers from outliving the page.
pub const NO_SERVICE_WORKERS_JS: &str = r#"
(() => {
  try {
    const c = navigator.serviceWorker;
    if (c) Object.defineProperty(c, 'register', { value: () => Promise.reject(new DOMException('Service workers are turned off in this browser', 'SecurityError')) });
  } catch (e) {}
})();
"#;

/// One element as a line: `[12] button "Search"`, `[3] textbox "Name" value="" placeholder="..."`.
pub fn line(it: &Value) -> String {
    let s = |k: &str| it.get(k).and_then(Value::as_str).unwrap_or("");
    let truthy = |k: &str| jardin_core::json::truthy(it.get(k));
    let mut bits = vec![format!(
        "[{}] {}",
        it.get("ref").map(pyfmt::str_of).unwrap_or_default(),
        s("role")
    )];
    if !s("name").is_empty() {
        bits.push(format!("\"{}\"", s("name")));
    }
    if let Some(v) = it.get("value") {
        bits.push(format!(
            "value=\"{}\"",
            v.as_str()
                .map(str::to_string)
                .unwrap_or_else(|| pyfmt::str_of(v))
        ));
    }
    if !s("placeholder").is_empty() {
        bits.push(format!("placeholder=\"{}\"", s("placeholder")));
    }
    if let Some(c) = it.get("checked") {
        bits.push(
            if jardin_core::json::truthy(Some(c)) {
                "checked"
            } else {
                "unchecked"
            }
            .into(),
        );
    }
    if let Some(Value::Array(o)) = it.get("options") {
        if !o.is_empty() {
            bits.push(format!(
                "options={}",
                o.iter()
                    .map(|x| x.as_str().unwrap_or(""))
                    .collect::<Vec<_>>()
                    .join("|")
            ));
        }
    }
    if let Some(e) = it.get("expanded") {
        bits.push(
            if jardin_core::json::truthy(Some(e)) {
                "expanded"
            } else {
                "collapsed"
            }
            .into(),
        );
    }
    if truthy("disabled") {
        bits.push("disabled".into());
    }
    let href = s("href");
    if !href.is_empty() && !href.starts_with("javascript:") {
        bits.push(format!("-> {}", pyfmt::take_chars(href, 150)));
    }
    if !truthy("inView") {
        bits.push("(scroll to see)".into());
    }
    bits.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lines() {
        let it = json!({"ref": 12, "role": "button", "name": "Search", "inView": true});
        assert_eq!(line(&it), "[12] button \"Search\"");
        let it = json!({"ref": 3, "role": "textbox", "name": "", "value": "", "placeholder": "Your name", "inView": false});
        assert_eq!(
            line(&it),
            "[3] textbox value=\"\" placeholder=\"Your name\" (scroll to see)"
        );
        let it = json!({"ref": 4, "role": "checkbox", "name": "Agree", "checked": false, "disabled": true, "inView": true});
        assert_eq!(line(&it), "[4] checkbox \"Agree\" unchecked disabled");
        let it = json!({"ref": 5, "role": "select", "name": "", "value": "B", "options": ["A", "B"], "inView": true});
        assert_eq!(line(&it), "[5] select value=\"B\" options=A|B");
        let it = json!({"ref": 6, "role": "link", "name": "Home", "href": "https://x.org/", "expanded": false, "inView": true});
        assert_eq!(line(&it), "[6] link \"Home\" collapsed -> https://x.org/");
        let it = json!({"ref": 7, "role": "link", "name": "Run", "href": "javascript:void(0)", "inView": true});
        assert_eq!(line(&it), "[7] link \"Run\"");
    }
}
