// The Markdown renderer (server/static/md.js) on what models write.
//
//     node tests/test_md.js
"use strict";
const fs = require("fs");
const path = require("path");
global.window = {};
const MD = new Function(fs.readFileSync(path.join(__dirname, "../ui/md.js"), "utf8") + "\nreturn MD;")();

let failed = 0;
function check(input, want, not) {
  const got = MD.render(input);
  const ok = got.includes(want) && !(not && got.includes(not));
  console.log(`${ok ? "PASS" : "FAIL"} ${JSON.stringify(input)}${ok ? "" : `\n     got ${got}\n     want ${want}`}`);
  failed += !ok;
}

check("protocol profiles **3,500–5,000 combinatorial\nconditions** here", "<strong>3,500–5,000 combinatorial<br>conditions</strong>");
check("**3,500–5,000 *combinatorial* conditions**", "<strong>3,500–5,000 <em>combinatorial</em> conditions</strong>");
check("a **b** c **d**", "a <strong>b</strong> c <strong>d</strong>");
check("***x***", "<strong><em>x</em></strong>");
check("2 ** 3 ** 4", "2 ** 3 ** 4");
check("- **a\n  b** c", "<li><strong>a<br>b</strong> c</li>");
check("line1\nline2", "<p>line1<br>line2</p>");
check("`a\nb` x", "<code>a\nb</code>", "<br>");
check("Green$^+$ beads", 'Green<span class="math" data-tex="^+">');
check("GFP$^{+}$ and $x$", 'data-tex="x"');
check("costs $5 and $10", "costs $5 and $10");
check("US$5 and US$10", "US$5 and US$10");
check("echo $HOME and $PATH", "$HOME and $PATH");
check("x \\(a\nb\\) y", 'data-tex="a\nb"', "<br>");
check("see ![plot](out/a.png)", "![plot](out/a.png)", "<img");

// Local file links go to the caller's link() hook, while web links stay normal links.
const linked = MD.render("[blue-kiln-fixed.zip](blue-kiln-fixed.zip)", {
  link: (text, src) => `<a class="local" href="${src}" download>${text}</a>`,
});
if (linked.includes('<a class="local" href="blue-kiln-fixed.zip" download>blue-kiln-fixed.zip</a>')) {
  console.log("PASS local file link hook");
} else {
  console.log(`FAIL local file link hook: ${linked}`);
  failed++;
}
const web = MD.render("[site](https://example.test/a.zip)", { link: () => '<a class="local">bad</a>' });
if (web.includes('href="https://example.test/a.zip"') && !web.includes('class="local"')) {
  console.log("PASS web link stays a web link");
} else {
  console.log(`FAIL web link stays a web link: ${web}`);
  failed++;
}

process.exit(failed ? 1 : 0);
