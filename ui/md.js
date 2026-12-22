// A small, safe Markdown renderer for answers: everything is escaped first,
// and only http(s) links are kept. Covers what models usually produce.
// Images (![alt](src)) are shown only where the caller says how: render(text, { image(src, alt) })
// returns the HTML for one (or null to leave it as text); without it an http(s) image is a link.
// Likewise render(text, { link(text, src) }) can turn local [text](path) links into links of its own.
"use strict";

const MD = (() => {
  const esc = (s) => s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

  // Maths is kept as TeX in an element of its own (the UI renders it with KaTeX); it never goes
  // through the Markdown rules below, so underscores and stars in formulas stay as they are.
  // Display formulas inside a paragraph are block-styled spans (a div can't sit in a <p>).
  const mathEl = (tex, display, tag = display ? "div" : "span") =>
    `<${tag} class="math${display ? " display" : ""}" data-tex="${esc(tex.trim())}">${esc(tex.trim())}</${tag}>`;

  // ![alt](src), ![alt](<src with spaces>), ![alt](src "title")
  const IMAGE = /!\[([^\]\n]*)\]\(\s*(?:<([^>\n]+)>|([^)\s]+))(?:\s+"[^"\n]*")?\s*\)/g;
  // [text](path), but not an image: local file links can be handed to the caller's link().
  const LINK = /(?<!!)\[([^\]\n]*)\]\(\s*(?:<([^>\n]+)>|([^)\s]+))(?:\s+"[^"\n]*")?\s*\)/g;
  let OPTS = {};

  // br: the text's line breaks become <br> (a paragraph's lines, formatted together so bold or
  // a link can run over a line break), but not inside code or maths.
  function inline(src, br = false) {
    const codes = [];
    let s = src.replace(/(`+)([^`]|[^`][\s\S]*?[^`])\1(?!`)/g, (_, __, code) => {
      codes.push(`<code>${esc(code.trim())}</code>`);
      return `\u0000${codes.length - 1}\u0000`;
    });
    const keep = (html) => { codes.push(html); return `\u0000${codes.length - 1}\u0000`; };
    s = s.replace(IMAGE, (all, alt, a, b) => {
      const src = (a ?? b).trim();
      const html = OPTS.image ? OPTS.image(src, alt) : /^https?:\/\//.test(src) ? `<a href="${esc(src)}" target="_blank" rel="noopener noreferrer">${esc(alt || src)}</a>` : null;
      return keep(html ?? esc(all));
    });
    s = s.replace(/\$\$([^$]+?)\$\$/g, (_, t) => keep(mathEl(t, true, "span")))
      .replace(/\\\[([\s\S]+?)\\\]/g, (_, t) => keep(mathEl(t, true, "span")))
      .replace(/\\\(([\s\S]+?)\\\)/g, (_, t) => keep(mathEl(t, false)))
      // $...$, also right after a word (Green$^+$): not a price ("$5 and $10", "US$5"): no space
      // just inside the dollars, no digit or letter right after the closing one.
      .replace(/(^|[^\\$])\$(?!\s)([^$\n]*?[^\s\\$])\$(?![\w$])/g, (_, pre, t) => pre + keep(mathEl(t, false)));
    s = s.replace(LINK, (all, text, a, b) => {
      const src = (a ?? b).trim();
      if (/^https?:\/\//i.test(src) || !OPTS.link) return all;
      const html = OPTS.link(text, src);
      return html ? keep(html) : all;
    });
    s = esc(s);
    s = s.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, (_, t, u) => `<a href="${u}" target="_blank" rel="noopener noreferrer">${t}</a>`);
    s = s.replace(/(^|[\s(])(https?:\/\/[^\s<)]+)/g, (_, pre, u) => `${pre}<a href="${u}" target="_blank" rel="noopener noreferrer">${u}</a>`);
    s = s.replace(/\*\*\*(?!\s)([\s\S]*?[^\s*])\*\*\*/g, "<strong><em>$1</em></strong>");
    // **bold**, which may hold *italics*; not "** " (a list of stars, a footnote mark).
    s = s.replace(/\*\*(?!\s)([\s\S]*?[^\s*])\*\*(?!\*)|__([^_]+?)__/g, (_, a, b) => `<strong>${a ?? b}</strong>`);
    s = s.replace(/(^|[^*\w])\*([^*\s][^*]*?)\*(?!\*)|(^|[^_\w])_([^_\s][^_]*?)_(?!\w)/g,
      (_, p1, a, p2, b) => `${p1 ?? p2}<em>${a ?? b}</em>`);
    s = s.replace(/~~([^~]+)~~/g, "<del>$1</del>");
    if (br) s = s.replace(/\n/g, "<br>");
    return s.replace(/\u0000(\d+)\u0000/g, (_, i) => codes[Number(i)]);
  }

  const LIST = /^(\s*)([-*+]|\d+[.)])\s+(.*)$/;
  const TABLE_SEP = /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/;
  const startsBlock = (l) => /^\s{0,3}(```|~~~)|^#{1,6}\s|^>\s?|^(-{3,}|\*{3,}|_{3,})\s*$|^\s*(\$\$|\\\[)/.test(l) || LIST.test(l);

  function cells(row) {
    return row.trim().replace(/^\|/, "").replace(/\|$/, "").split(/(?<!\\)\|/).map((c) => inline(c.trim().replace(/\\\|/g, "|")));
  }

  function render(src, opts) {
    if (!opts) return blocks(src);
    const prev = OPTS;
    OPTS = opts;
    try { return blocks(src); } finally { OPTS = prev; }
  }

  function blocks(src) {
    const lines = String(src ?? "").replace(/\r\n?/g, "\n").split("\n");
    let out = "";
    let i = 0;
    while (i < lines.length) {
      const line = lines[i];
      let m;
      if ((m = line.match(/^(\s{0,3})(`{3,}|~{3,})\s*([\w+.#-]*)/)) && !(m[2][0] === "`" && line.slice(m[0].length).includes("`"))) {
        // A fence ends only at a line of the same character, at least as long (CommonMark),
        // so a block fenced with ```` or ~~~~ can hold ``` blocks (a Markdown file, say).
        const ch = m[2][0], n = m[2].length;
        const close = new RegExp(`^\\s{0,3}${ch === "`" ? "`" : "~"}{${n},}\\s*$`);
        const indent = m[1].length;
        const body = [];
        i++;
        while (i < lines.length && !close.test(lines[i])) body.push(lines[i++].replace(new RegExp(`^ {0,${indent}}`), ""));
        i++;
        out += `<pre><code${m[3] ? ` class="language-${esc(m[3])}"` : ""}>${esc(body.join("\n"))}</code></pre>`;
      } else if (/^\s*(\$\$|\\\[)/.test(line)) {
        // A display formula, maybe over several lines: $$ ... $$ or \[ ... \].
        const close = /^\s*\$\$/.test(line) ? "$$" : "\\]";
        let body = line.replace(/^\s*(\$\$|\\\[)/, "");
        while (!body.includes(close) && i + 1 < lines.length) body += "\n" + lines[++i];
        const end = body.indexOf(close);
        const rest = end >= 0 ? body.slice(end + close.length).trim() : "";
        out += mathEl(end >= 0 ? body.slice(0, end) : body, true);
        if (rest) out += `<p>${inline(rest)}</p>`;
        i++;
      } else if ((m = line.match(/^(#{1,6})\s+(.*)$/))) {
        out += `<h${m[1].length}>${inline(m[2])}</h${m[1].length}>`;
        i++;
      } else if (/^(-{3,}|\*{3,}|_{3,})\s*$/.test(line)) {
        out += "<hr>";
        i++;
      } else if (/^>\s?/.test(line)) {
        const body = [];
        while (i < lines.length && /^>\s?/.test(lines[i])) body.push(lines[i++].replace(/^>\s?/, ""));
        out += `<blockquote>${blocks(body.join("\n"))}</blockquote>`;
      } else if (LIST.test(line)) {
        const base = line.match(LIST)[1].length;
        const ordered = /\d/.test(line.match(LIST)[2]);
        const items = [];
        while (i < lines.length) {
          const l = lines[i];
          const lm = l.match(LIST);
          if (lm && lm[1].length === base) { items.push([lm[3]]); i++; continue; }
          if (l.trim() === "" && i + 1 < lines.length && (lines[i + 1].match(LIST)?.[1].length === base ||
              /^\s{2,}\S/.test(lines[i + 1]))) { items.at(-1).push(""); i++; continue; }
          if (l.trim() !== "" && (/^\s/.test(l) && (!lm || lm[1].length > base))) {
            items.at(-1).push(l.replace(new RegExp(`^\\s{0,${base + 4}}`), "")); i++; continue;
          }
          break;
        }
        const start = ordered ? Number(line.match(LIST)[2].replace(/\D/g, "")) : 1;
        const tag = ordered ? "ol" : "ul";
        out += `<${tag}${ordered && start !== 1 ? ` start="${start}"` : ""}>` + items.map((it) => {
          const html = blocks(it.join("\n"));
          return `<li>${html.replace(/^<p>([\s\S]*?)<\/p>$/, "$1")}</li>`;
        }).join("") + `</${tag}>`;
      } else if (line.includes("|") && i + 1 < lines.length && TABLE_SEP.test(lines[i + 1])) {
        const head = cells(line);
        i += 2;
        const rows = [];
        while (i < lines.length && lines[i].includes("|") && lines[i].trim()) rows.push(cells(lines[i++]));
        out += `<div class="table-wrap"><table><thead><tr>${head.map((c) => `<th>${c}</th>`).join("")}</tr></thead><tbody>` +
          rows.map((r) => `<tr>${r.map((c) => `<td>${c}</td>`).join("")}</tr>`).join("") + "</tbody></table></div>";
      } else if (line.trim() === "") {
        i++;
      } else {
        const body = [];
        while (i < lines.length && lines[i].trim() !== "" && !(body.length && startsBlock(lines[i]))) body.push(lines[i++]);
        out += `<p>${inline(body.join("\n"), true)}</p>`;
      }
    }
    return out;
  }

  return { render, esc };
})();
