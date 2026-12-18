// Runs inside the AI Studio tab. It is a driver with a fixed set of actions
// and keeps no data: the local server decides what to do and stores everything.
//
// Errors thrown from here start with a kind in brackets, which the server uses
// to decide whether to retry:
//   [page]    the page isn't in the expected state (usually transient)
//   [config]  the requested setting can't be applied (retrying won't help)
//   [busy]    AI Studio is already running something
"use strict";

// Identifies this page load, so the server notices reloads.
const PAGE_ID = Math.random().toString(36).slice(2) + Date.now().toString(36);
const SLOT_KEY = "aistudio-bridge-slot";

function slotMark() {
  try { return sessionStorage.getItem(SLOT_KEY); } catch { return null; }
}

const S = {
  prompt: "textarea[formcontrolname=promptText], ms-prompt-box textarea",
  run: "ms-run-button button",
  fileInput: "ms-add-media-button input[type=file], input[type=file][data-test-upload-file-input]",
  attached: "ms-prompt-box .prompt-media-item-container, .composer-attachments-shelf .prompt-media-item-container",
  newChat: 'button[aria-label="New chat"]',
  confirmClear: "ms-confirm-clear-dialog",
  modelCard: "ms-model-selector button.model-selector-card, ms-model-selector button",
  modelRowPrefix: "model-carousel-row-models/",
  modelPicker: "ms-model-carousel",
  settings: "ms-run-settings",
  systemCard: "button[data-test-system-instructions-card]",
  systemText: 'textarea[aria-label="System instructions"]',
  dialog: "mat-dialog-container, .mat-mdc-dialog-container",
  option: "mat-option, .mat-mdc-option",
  backdrop: ".cdk-overlay-backdrop",
  turn: "ms-chat-turn",
  modelTurn: ".chat-turn-container.model",
  userTurn: ".chat-turn-container.user",
  chunk: "ms-prompt-chunk",
  textChunk: "ms-text-chunk",
  thought: "ms-thought-chunk, [class*=thought], [class*=Thought]",
  editSchema: "button[data-test-id=editJsonSchemaButton]",
  errors: [
    "mat-snack-bar-container", ".mat-mdc-snack-bar-container", "simple-snack-bar",
    "[role=alert]", "ms-callout", ".error-message", ".error-banner",
    // Empty until AI Studio has something to say, like a usage limit and when it resets (Dec 2026).
    "ms-paid-api-key-callout", "ms-global-banner",
  ].join(", "),
  turnErrors: "[class*=error], [class*=Error], ms-callout, [role=alert], .warning, .model-error",
  runTime: ".model-run-time-pill",
  loading: "ms-chat-loading-indicator",
  // "Thinking" before anything else shows, in place of ms-chat-loading-indicator (Dec 2026).
  working: ".initial-working-label",
  // The strip under a model turn (Dec 2026): a counting timer button while the turn runs; Rerun,
  // feedback and the time as plain text once the run ends; Edit last, when the text is drawn.
  actionStrip: ".turn-action-strip",
  liveTimer: "button.turn-action-strip-meta",
  drawn: ".toggle-edit-button",
  chrome: "button, mat-icon, .mat-icon, .material-symbols-outlined, .material-icons, svg, style, script, .model-run-time-pill, .turn-footer, .actions, ms-chat-turn-options, .turn-options, .author-label, .timestamp, ms-chat-loading-indicator, .thinking-shimmer, .turn-action-strip, .initial-working-label",
  tempIndicator: "ms-incognito-mode-indicator, .incognito-container",
  tempToggle: "[data-test-incognito-toggle]",
  tempCheck: "[data-test-incognito-checkmark]",
  // The reasoning's own toggles (Dec 2026: a separate "Thought" turn with an expandable header
  // and one row per step); a step's text is only on the page once it's expanded.
  // The conversation's token count above the chat; hovering it shows input/output tokens (Dec 2026).
  tokenCount: "ms-token-count .v3-token-count-value",
  // AI Studio hides an HTML code block behind "Previewing generated HTML could leak ...
  // [Show preview] [Cancel]" (Dec 2026); Cancel shows the code. Show preview is never pressed.
  codePreviewWarning: "ms-code-block .preview.warning",
  thoughtToggles: '.steps-header[aria-expanded="false"], .tool-summary-row[aria-expanded="false"]',
};

// While a turn waits or works AI Studio shows a "Thinking" shimmer: <ms-chat-loading-indicator>,
// or (Dec 2026) .initial-working-label. Without any thoughts or text yet, the request is queued
// at Google, not running (AI Studio shows the same word for both).
const turnWaiting = (turn) => !!$(S.loading, turn) || !!$(S.working, turn);

// A turn AI Studio is done with, its text drawn (probe, Dec 2026): its action strip has no
// counting timer and has Edit, which comes last, about when the text stops changing (Rerun and
// the feedback buttons come a second or two before). The run-time pill now counts while the
// turn runs, so only a page without the strip goes by it.
function turnFinished(turn) {
  if (!turn || turnWaiting(turn)) return false;
  const strip = $(S.actionStrip, turn);
  if (strip) return !$(S.liveTimer, strip) && !!$(S.drawn, strip);
  return !!norm($(S.runTime, turn)?.innerText);
}

function turnQueued(turn) {
  return !!turn && turnWaiting(turn) && !thoughtRoots(turn).length && !callsIn(turn).length &&
    !answerOf(turn).text;
}

// Text in these is never part of an answer.
// The "Model" label and time above each turn too (probe, Dec 2026).
// The "Thinking" shimmer of a turn that waits or works is AI Studio's, not the model's (Dec 2026).

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const $ = (sel, root = document) => root.querySelector(sel);
const $$ = (sel, root = document) => [...root.querySelectorAll(sel)];
const norm = (s) => (s || "").replace(/\s+/g, " ").trim();
const lower = (s) => norm(s).toLowerCase();

class DriverError extends Error {
  constructor(kind, message) { super(`[${kind}] ${message}`); }
}
const pageError = (m) => new DriverError("page", m);
const configError = (m) => new DriverError("config", m);

async function until(fn, ms, onTimeout) {
  const end = Date.now() + ms;
  for (;;) {
    let v;
    try { v = await fn(); } catch { v = null; }
    if (v) return v;
    if (Date.now() > end) {
      if (onTimeout) throw onTimeout();
      return null;
    }
    await sleep(100);
  }
}

function need(sel, what, root = document) {
  const el = $(sel, root);
  if (!el) throw pageError(`${what} isn't on the page`);
  return el;
}

function visible(el) {
  return !!el && el.getClientRects().length > 0;
}

function disabled(el) {
  return el.disabled || el.getAttribute("aria-disabled") === "true";
}

function setValue(el, text) {
  el.focus();
  el.value = text;
  el.dispatchEvent(new Event("input", { bubbles: true }));
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

function blur(el) {
  el.dispatchEvent(new FocusEvent("blur"));
  el.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
}

function key(el, name, code) {
  const init = { key: name, code: name, keyCode: code, which: code, bubbles: true, cancelable: true };
  el.dispatchEvent(new KeyboardEvent("keydown", init));
  el.dispatchEvent(new KeyboardEvent("keyup", init));
}

function textOfButton(b) {
  return lower(`${b.getAttribute("aria-label") || ""} ${b.innerText || ""}`);
}

// ------------------------------------------------------------------ overlays

async function closeOverlay() {
  const backdrop = $$(S.backdrop).pop();
  if (backdrop) backdrop.click();
  else key(document.body, "Escape", 27);
  await until(() => !$$(S.option).some(visible), 2000);
}

function topDialog() {
  return $$(S.dialog).filter(visible).pop() || null;
}

async function closeDialog(dialog = topDialog()) {
  if (!dialog) return;
  const close = $$("button", dialog).find((b) =>
    b.matches("[data-test-close-button], .close-button") ||
    /^close( panel)?$/.test(lower(b.getAttribute("aria-label"))) ||
    /^close$/.test(lower(b.innerText)));
  if (close) close.click();
  else key(document.body, "Escape", 27);
  const gone = await until(() => !dialog.isConnected || !visible(dialog), 4000);
  if (!gone) {
    key(document.body, "Escape", 27);
    if (!await until(() => !dialog.isConnected || !visible(dialog), 2000)) {
      throw pageError("an AI Studio dialog did not close");
    }
  }
}

async function closeStrayDialogs() {
  for (let i = 0; i < 3 && topDialog(); i++) {
    try { await closeDialog(); } catch { break; }
  }
  if ($$(S.option).some(visible)) await closeOverlay();
}

// ------------------------------------------------------------------ page state

const running = () => /\bstop\b/i.test($(S.run)?.innerText || "");
const turns = () => $$(S.turn);
const modelTurns = () => turns().filter((t) => $(S.modelTurn, t));

function visibleErrors() {
  const seen = new Set();
  for (const el of $$(S.errors)) {
    if (!visible(el) || el.closest(S.turn)) continue;
    const t = norm(el.innerText).slice(0, 400);
    if (t) seen.add(t);
  }
  return [...seen];
}

function turnError(turn) {
  if (!turn) return null;
  for (const el of $$(S.turnErrors, turn)) {
    if (inThought(el, turn) || el.closest(S.textChunk) || inFn(el, turn)) continue;
    const t = norm(el.innerText);
    if (t && /error|fail|unavailable|quota|limit|try again|blocked|overloaded/i.test(t)) return t.slice(0, 400);
  }
  if (!$(S.textChunk, turn) && !callsIn(turn).length) {
    // The turn's own text, without its reasoning or buttons: a thought titled "Assessed
    // Rate Limits" is no rate limit.
    const t = norm(toMarkdown(turn));
    if (/(an? (internal )?error|failed to|unavailable|try again later|quota|rate limit)/i.test(t)) return t.slice(0, 400);
  }
  return null;
}

// Angular Material keeps a tooltip's text in a hidden element named by aria-describedby.
function describedBy(el) {
  return (el.getAttribute("aria-describedby") || "").split(/\s+/).filter(Boolean)
    .map((id) => document.getElementById(id)?.textContent || "").join(" ");
}

// Everything that names a control: labels, tooltips, test ids, short visible text.
function namesOf(el, withText = true) {
  const names = [el.getAttribute("aria-label"), el.getAttribute("title"), el.getAttribute("mattooltip"),
    el.getAttribute("ng-reflect-message"), describedBy(el)];
  for (const a of el.getAttributeNames()) if (a.startsWith("data-test")) names.push(a, el.getAttribute(a));
  if (withText && (el.innerText || "").length < 40) names.push(el.innerText);
  return lower(names.filter(Boolean).join(" "));
}

// In a Temporary chat AI Studio shows <ms-incognito-mode-indicator> ("Temporary chat") in the
// toolbar, and an "incognito" banner while the chat is empty (seen in a probe, Nov 2026).

function temporaryState() {
  const indicator = $$(S.tempIndicator).find(visible);
  if (indicator) {
    return { state: "on", found: true, label: norm(indicator.innerText).slice(0, 60), el: null, by: "indicator" };
  }
  // No indicator: look for a control that turns it on (its name may only be in a tooltip).
  const candidates = $$("button, [role=switch], [role=checkbox], [role=button], [role=menuitem], mat-slide-toggle, a, .mat-mdc-tooltip-trigger")
    .filter((el) => /temporary|incognito/.test(namesOf(el)) && !el.closest(S.tempIndicator));
  const el = candidates.find(visible) || candidates[0];
  if (!el) return { state: "unknown", found: false };
  // Without the indicator the chat isn't temporary, unless the control itself says it's on.
  const flag = el.getAttribute("aria-pressed") ?? el.getAttribute("aria-checked");
  const state = flag === "true" ? "on" : "off";
  return { state, found: true, label: norm(el.getAttribute("aria-label") || namesOf(el)).slice(0, 60), el, by: "control" };
}

// The live page (Dec 2026) keeps Temporary chat in the toolbar's "View more actions" menu:
// a "Toggle temporary chat" item that shows a checkmark while it's on. Clicking it flips it,
// so it is only ever clicked after reading that checkmark.

async function openMoreMenu() {
  const more = $$("button").find((b) => /view more actions/.test(namesOf(b, false)) && visible(b));
  if (!more) return null;
  more.click();
  return until(() => {
    const i = $$("[role=menuitem], [role=menuitemcheckbox], .mat-mdc-menu-item").filter(visible);
    return i.length && i;
  }, 3000);
}

function tempMenuItem(items) {
  return items.find((i) => i.matches(S.tempToggle)) || items.find((i) => /temporary|incognito/.test(namesOf(i)));
}

function tempItemOn(item) {
  if (item.querySelector(S.tempCheck)) return true;
  const flag = item.getAttribute("aria-checked") ?? item.getAttribute("aria-pressed");
  if (flag != null) return flag === "true";
  // A checkmark icon at the end of the item, if the test attribute is gone.
  return $$(".material-symbols-outlined, mat-icon", item).some((i) => norm(i.textContent) === "check");
}

// {found, on}: what the menu says, leaving the menu closed.
async function temporaryMenuState() {
  const items = await openMoreMenu();
  if (!items) return { found: false, on: false };
  const item = tempMenuItem(items);
  const r = { found: !!item, on: !!item && tempItemOn(item) };
  await closeOverlay();
  await until(() => !$(S.tempToggle), 1500);
  return r;
}

// Turns Temporary chat on from the menu; never clicks when the menu says it's on already.
async function temporaryFromMenu() {
  const items = await openMoreMenu();
  if (!items) return null;
  const item = tempMenuItem(items);
  if (!item) { await closeOverlay(); return null; }
  if (tempItemOn(item)) { await closeOverlay(); return item; }
  item.click();
  await until(() => !$(S.tempToggle), 1500);
  await until(() => $$(S.tempIndicator).some(visible), 3000);
  return item;
}

function currentModel() {
  const card = $(S.modelCard);
  const text = card?.innerText || "";
  // Ids are lowercase and hyphenated ("gemini-4-hydrogen"); display names aren't.
  const id = text.match(/\b(?:gemini|gemma|learnlm|imagen|veo|lyria)-[a-z0-9.-]+/) ||
             text.match(/\b[a-z][a-z0-9]*(?:-[a-z0-9.]+)+\b/);
  return { id: id ? id[0] : null, name: norm(text.split("\n")[0]) };
}

function systemCardText() {
  const card = $(S.systemCard);
  if (!card) return null;
  return norm(card.innerText).replace(/^system instructions\s*/i, "");
}

// ------------------------------------------------------------------ settings panel

async function settingsRoot() {
  let root = $(S.settings);
  if (!root || !visible(root)) {
    const opener = $$("button").find((b) => /run settings/i.test(b.getAttribute("aria-label") || "") &&
      !/close/i.test(b.getAttribute("aria-label") || ""));
    if (opener) {
      opener.click();
      root = await until(() => { const r = $(S.settings); return visible(r) && r; }, 3000);
    }
  }
  if (!root) throw pageError("the Run settings panel isn't on the page");
  return root;
}

// "Expand or collapse tools / advanced settings" carry no aria-expanded. On the live page
// (Dec 2026) their header (.settings-group-header) has the class "expanded" while open.
function sectionButtons(root) {
  return $$("button", root).filter((b) => /expand or collapse/.test(namesOf(b, false)));
}

// true / false, or null when the page doesn't say.
function sectionOpen(b) {
  const header = b.closest(".settings-group-header");
  if (header) return header.classList.contains("expanded");
  const e = b.getAttribute("aria-expanded");
  return e == null ? null : e === "true";
}

// Opens every collapsed section whose state can be read (Advanced settings holds the safety
// settings, stop sequences and output length).
async function openSections(root) {
  let opened = 0;
  for (const b of sectionButtons(root)) {
    if (sectionOpen(b) === false) { b.click(); opened++; await sleep(250); }
  }
  return opened;
}

// For sections whose state can't be read: toggle each once, only when a control is missing.
// Shows the code of HTML blocks AI Studio replaced with its preview warning, by pressing the
// warning's "Cancel" (only that button: "Show preview" would run the page's HTML).
async function showHiddenCode(turns) {
  let n = 0;
  for (const turn of turns) {
    for (const w of $$(S.codePreviewWarning, turn)) {
      const cancel = $$("button", w).find((b) => /^\s*cancel\s*$/i.test(b.textContent) && !/preview/i.test(b.textContent));
      if (cancel) { cancel.click(); n++; }
    }
  }
  if (n) await sleep(300);
  return n;
}

let sectionsToggled = false;
async function toggleSections(root) {
  if (sectionsToggled) return false;
  sectionsToggled = true;
  const buttons = sectionButtons(root).filter((b) => sectionOpen(b) === null);
  for (const b of buttons) { b.click(); await sleep(200); }
  return buttons.length > 0;
}

async function expandSections(root) {
  for (const b of $$('button[aria-expanded="false"]', root)) {
    if (b.getAttribute("role") === "combobox" || b.closest("mat-select") || b.matches(S.modelCard)) continue;
    b.click();
    await sleep(150);
  }
}

function labelOf(el) {
  const aria = el.getAttribute("aria-label");
  if (aria) return norm(aria);
  const by = el.getAttribute("aria-labelledby");
  if (by) {
    const t = by.split(/\s+/).map((id) => document.getElementById(id)?.innerText || "").join(" ");
    if (norm(t)) return norm(t);
  }
  if (el.id) {
    const l = document.querySelector(`label[for="${CSS.escape(el.id)}"]`);
    if (l && norm(l.innerText)) return norm(l.innerText);
  }
  let p = el.parentElement;
  for (let i = 0; p && i < 4; i++, p = p.parentElement) {
    const line = (p.innerText || "").split("\n").map(norm)
      .find((s) => s && !/^[-\d.,\s]+$/.test(s) && s.length < 60);
    if (line) return line;
  }
  return el.getAttribute("name") || el.getAttribute("placeholder") || "";
}

function selectValue(sel) {
  const v = $(".mat-mdc-select-value-text, .mat-select-value-text, .mat-mdc-select-min-line", sel);
  return norm((v || sel).innerText);
}

async function openSelect(sel) {
  ($(".mat-mdc-select-trigger, .mat-select-trigger", sel) || sel).click();
  return until(() => { const o = $$(S.option).filter(visible); return o.length && o; }, 3000);
}

function selectsIn(root) {
  return $$("mat-select, .mat-mdc-select", root).filter((s, i, all) => all.indexOf(s) === i && !s.parentElement.closest("mat-select"));
}

function switchesIn(root) {
  return $$('button[role=switch], [role=switch]', root).filter((s) => !s.parentElement?.closest("[role=switch]"));
}

function editButtonFor(sw, label) {
  if (label === "Structured outputs" && $(S.editSchema)) return $(S.editSchema);
  // The live page names its Edit buttons (Dec 2026).
  const named = { "Function calling": "edit function declarations", "Structured outputs": "edit json schema" }[label];
  const byName = named && $$("button").find((b) => lower(b.getAttribute("aria-label")) === named);
  if (byName) return byName;
  let p = sw.parentElement;
  for (let i = 0; p && i < 4; i++, p = p.parentElement) {
    if ($$("[role=switch]", p).length > 1) break; // walked into a group of switches
    const b = $$("button", p).find((x) => x !== sw && /\bedit\b/.test(textOfButton(x)) && !x.closest("[role=switch]"));
    if (b) return b;
  }
  return null;
}

function chipInput(root) {
  return $("input#chip-input, input[aria-label*='stop sequence' i], input[placeholder*='stop sequence' i]", root);
}

function chipContainer(input) {
  return input.closest("mat-chip-grid, mat-chip-list, .mat-mdc-chip-grid, .mat-chip-list") ||
         input.parentElement?.parentElement || input.parentElement;
}

function chipsOf(input) {
  return $$("mat-chip-row, mat-chip, .mat-mdc-chip", chipContainer(input))
    .map((c) => norm(c.innerText).replace(/\s*(cancel|close)$/i, ""))
    .filter(Boolean);
}

async function scanControls(root, { options = true } = {}) {
  const controls = [];
  await openSections(root);
  await expandSections(root);

  for (const sel of selectsIn(root)) {
    const label = labelOf(sel);
    if (!label) continue;
    const c = { key: `select:${label}`, kind: "select", label, value: selectValue(sel), options: [] };
    if (options && !disabled(sel)) {
      const opts = await openSelect(sel);
      c.options = (opts || []).map((o) => norm(o.innerText)).filter(Boolean);
      await closeOverlay();
    }
    c.disabled = disabled(sel);
    controls.push(c);
  }

  for (const sw of switchesIn(root)) {
    const label = labelOf(sw);
    if (!label) continue;
    const edit = editButtonFor(sw, label);
    controls.push({ key: `switch:${label}`, kind: "switch", label,
      value: sw.getAttribute("aria-checked") === "true", disabled: disabled(sw),
      editable: !!edit });
  }

  const numberLabels = new Set();
  for (const input of $$("input[type=number]", root)) {
    const label = labelOf(input);
    const id = input.getAttribute("name") || label;
    if (!id) continue;
    numberLabels.add(lower(label));
    controls.push({ key: `number:${id}`, kind: "number", label, value: input.value === "" ? null : Number(input.value),
      min: input.min === "" ? null : Number(input.min), max: input.max === "" ? null : Number(input.max),
      step: input.step === "" ? null : Number(input.step), disabled: disabled(input) });
  }

  for (const input of $$("input[type=range]", root)) {
    const label = labelOf(input);
    if (!label || numberLabels.has(lower(label))) continue;
    controls.push({ key: `range:${label}`, kind: "range", label, value: Number(input.value),
      min: Number(input.min || 0), max: Number(input.max || 100), step: Number(input.step || 1),
      valueText: input.getAttribute("aria-valuetext") || null, disabled: disabled(input) });
  }

  const chips = chipInput(root);
  if (chips) {
    controls.push({ key: "chips:Stop sequences", kind: "chips", label: "Stop sequences", value: chipsOf(chips) });
  }
  return dedupe(controls);
}

function dedupe(controls) {
  const seen = new Set();
  return controls.filter((c) => !seen.has(c.key) && seen.add(c.key));
}

function safetyButton(root) {
  return $$("button", root).find((b) => /safety/.test(textOfButton(b)));
}

async function scanSafety(root) {
  const b = safetyButton(root);
  if (!b) return [];
  b.click();
  const d = await until(() => topDialog(), 4000, () => pageError("the safety settings dialog didn't open"));
  await sleep(200);
  const out = [];
  for (const input of $$("input[type=range]", d)) {
    const label = labelOf(input);
    out.push({ key: `safety:${label}`, kind: "safety", label, value: Number(input.value),
      min: Number(input.min || 0), max: Number(input.max || 4), step: Number(input.step || 1),
      valueText: input.getAttribute("aria-valuetext") || null });
  }
  for (const sel of selectsIn(d)) {
    const label = labelOf(sel);
    const opts = await openSelect(sel);
    const options = (opts || []).map((o) => norm(o.innerText));
    await closeOverlay();
    out.push({ key: `safety:${label}`, kind: "safety-select", label, value: selectValue(sel), options });
  }
  await closeDialog(d);
  return out;
}

// ------------------------------------------------------------------ setters

async function setModel(id) {
  if (currentModel().id === id) return false;
  need(S.modelCard, "The model selector").click();
  const picker = await until(() => $(S.modelPicker) || topDialog(), 6000,
    () => pageError("the model picker didn't open"));
  const row = await until(() => document.getElementById(S.modelRowPrefix + id), 6000);
  if (!row) {
    await closeDialog().catch(() => {});
    throw configError(`AI Studio has no model ${id}`);
  }
  row.click();
  if (!await until(() => !picker.isConnected || !visible(picker), 4000)) await closeDialog();
  await until(() => currentModel().id === id, 5000, () => pageError(`the model didn't change to ${id}`));
  return true;
}

async function listModels() {
  need(S.modelCard, "The model selector").click();
  await until(() => $(S.modelPicker) || topDialog(), 6000, () => pageError("the model picker didn't open"));
  await until(() => $$(`[id^="${S.modelRowPrefix}"]`).length, 4000);
  const rows = $$(`[id^="${S.modelRowPrefix}"]`).map((b) => ({
    id: b.id.slice(S.modelRowPrefix.length),
    // Rows start with an icon ligature ("spark"); the name is the first real line.
    name: (b.innerText || "").split("\n").map(norm)
      .find((l) => l && !/^[a-z0-9_]+$/.test(l) && l !== b.id.slice(S.modelRowPrefix.length)) || "",
  }));
  await closeDialog();
  return rows;
}

function findControl(root, kind, label) {
  const l = lower(label);
  if (kind === "select") return selectsIn(root).find((s) => lower(labelOf(s)) === l);
  if (kind === "switch") return switchesIn(root).find((s) => lower(labelOf(s)) === l);
  if (kind === "number") {
    return $$("input[type=number]", root).find((i) => i.getAttribute("name") === label || lower(labelOf(i)) === l);
  }
  if (kind === "range") return $$("input[type=range]", root).find((i) => lower(labelOf(i)) === l);
  return null;
}

async function setSelect(sel, label, value) {
  if (lower(selectValue(sel)) === lower(value)) return false;
  if (disabled(sel)) throw configError(`"${label}" can't be changed for this model`);
  const opts = await openSelect(sel);
  const opt = (opts || []).find((o) => lower(o.innerText) === lower(value));
  if (!opt) {
    await closeOverlay();
    throw configError(`"${label}" has no option "${value}"`);
  }
  opt.click();
  await until(() => lower(selectValue(sel)) === lower(value), 3000,
    () => pageError(`"${label}" didn't change to "${value}"`));
  await until(() => !$$(S.option).some(visible), 1500);
  return true;
}

async function setSwitch(sw, label, on) {
  if ((sw.getAttribute("aria-checked") === "true") === on) return false;
  if (disabled(sw)) throw configError(`"${label}" can't be turned ${on ? "on" : "off"} with the current model and tools`);
  sw.click();
  await until(() => (sw.getAttribute("aria-checked") === "true") === on, 3000,
    () => pageError(`"${label}" didn't turn ${on ? "on" : "off"}`));
  return true;
}

async function setNumber(input, label, value) {
  if (input.value !== "" && Number(input.value) === Number(value)) return false;
  setValue(input, String(value));
  blur(input);
  await sleep(150);
  if (Number(input.value) !== Number(value)) throw configError(`"${label}" didn't accept ${value} (it shows ${input.value})`);
  return true;
}

async function setRange(input, label, value) {
  if (Number(input.value) === Number(value)) return false;
  setValue(input, String(value));
  await sleep(150);
  if (Number(input.value) !== Number(value)) throw configError(`"${label}" didn't accept ${value}`);
  return true;
}

async function setChips(root, values) {
  const input = chipInput(root);
  if (!input) throw pageError("the stop sequences box isn't on the page");
  const want = values.map(String).filter(Boolean);
  if (JSON.stringify(chipsOf(input)) === JSON.stringify(want)) return false;
  for (let i = 0; i < 50 && chipsOf(input).length; i++) {
    const container = chipContainer(input);
    const remove = $("[matchipremove], .mat-mdc-chip-remove, button[aria-label^='Remove' i], .mat-chip-remove", container);
    if (!remove) break;
    remove.click();
    await sleep(100);
  }
  for (const v of want) {
    setValue(input, v);
    key(input, "Enter", 13);
    await sleep(120);
  }
  if (input.value) { blur(input); await sleep(100); }
  const now = chipsOf(input);
  if (JSON.stringify(now) !== JSON.stringify(want)) {
    throw configError(`stop sequences are ${JSON.stringify(now)} instead of ${JSON.stringify(want)}`);
  }
  return true;
}

async function setSwitchText(root, label, text) {
  const sw = findControl(root, "switch", label);
  if (!sw) throw pageError(`the "${label}" switch isn't on the page`);
  const edit = editButtonFor(sw, label);
  if (!edit) throw configError(`"${label}" has no Edit button`);
  await until(() => !disabled(edit), 3000, () => configError(`"${label}" Edit stays disabled`));
  const d = await openTextEditor(edit, label);
  const ta = await codeBox(d, label);
  if (sameCode(ta.value, text)) { await closeDialog(d); return false; }
  setValue(ta, text);
  await sleep(400);
  if (ta.value !== text) { setValue(ta, text); await sleep(400); }
  if (ta.value !== text) throw pageError(`the "${label}" editor didn't keep the text`);
  const save = $$("button", d).find((b) => /^save\b/.test(lower(b.innerText)) || /save/.test(lower(b.getAttribute("aria-label"))));
  if (!save) throw pageError(`the "${label}" editor has no Save button`);
  if (disabled(save)) {
    const why = norm($("mat-error, .mat-mdc-form-field-error, [class*=error]", d)?.innerText);
    await closeDialog(d).catch(() => {});
    throw configError(`AI Studio rejected the ${label} text${why ? `: ${why}` : ""}`);
  }
  save.click();
  if (!await until(() => !d.isConnected || !visible(d), 4000)) {
    const why = norm($("mat-error, .mat-mdc-form-field-error, [class*=error]", d)?.innerText);
    await closeDialog(d).catch(() => {});
    throw configError(`AI Studio didn't accept the ${label} text${why ? `: ${why}` : ""}`);
  }
  // Check it took: open the editor again and read the code back.
  await sleep(300);
  const again = await openTextEditor(edit, label);
  const box = await codeBox(again, label);
  await until(() => sameCode(box.value, text), 3000);
  const got = box.value;
  await closeDialog(again);
  if (!sameCode(got, text)) throw pageError(`the ${label} text didn't stick in AI Studio (it shows ${got.trim() ? "something else" : "nothing"})`);
  return true;
}

// Whether AI Studio holds what we sent. It adds fields of its own to what it keeps (Dec 2026:
// "propertyOrdering" in every declaration), so everything we sent must be there, not only that.
function covers(theirs, ours) {
  if (Array.isArray(ours)) return Array.isArray(theirs) && theirs.length === ours.length && ours.every((x, i) => covers(theirs[i], x));
  if (ours && typeof ours === "object") return !!theirs && typeof theirs === "object" && Object.keys(ours).every((k) => covers(theirs[k], ours[k]));
  return theirs === ours;
}

function sameCode(theirs, ours) {
  try { return covers(JSON.parse(theirs), JSON.parse(ours)); } catch { return theirs.trim() === ours.trim(); }
}

async function openTextEditor(edit, label) {
  await closeStrayDialogs();
  edit.click();
  return until(() => topDialog(), 5000, () => pageError(`the "${label}" editor didn't open`));
}

// The editors open on a "Visual Editor" tab (Dec 2026), which has text boxes of its own: switch to
// "Code Editor" and take the text box inside that tab's own panel, once it is selected.
async function codeBox(d, label) {
  const codeTab = $$("[role=tab]", d).find((t) => /code/i.test(t.innerText));
  if (codeTab && codeTab.getAttribute("aria-selected") !== "true") {
    codeTab.click();
    await until(() => codeTab.getAttribute("aria-selected") === "true", 3000);
    await sleep(200);
  }
  const panel = codeTab && document.getElementById(codeTab.getAttribute("aria-controls") || "");
  const scope = panel && visible(panel) ? panel : d;
  const ta = await until(() => $$('textarea[aria-label*="schema" i], textarea[aria-label*="function" i], textarea', scope).find(visible), 4000,
    () => pageError(`the "${label}" editor has no text box`));
  // AI Studio fills the box a moment after the dialog opens; text typed before that is
  // overwritten. Wait until its content has stayed the same for half a second.
  let last = ta.value, since = Date.now();
  await until(() => {
    if (ta.value !== last) { last = ta.value; since = Date.now(); }
    return Date.now() - since > 500;
  }, 4000);
  return ta;
}

// Puts every safety category at its least restrictive level ("Off").
async function setSafetyOff(root) {
  const b = safetyButton(root);
  if (!b) throw pageError("the safety settings button isn't on the page");
  b.click();
  const d = await until(() => topDialog(), 4000, () => pageError("the safety settings dialog didn't open"));
  await sleep(200);
  const problems = [];
  const ranges = $$("input[type=range]", d);
  const selects = selectsIn(d);
  for (const range of ranges) {
    try { await setRange(range, labelOf(range), Number(range.min || 0)); }
    catch (e) { problems.push(e.message.replace(/^\[\w+\]\s*/, "")); }
  }
  for (const sel of selects) {
    const label = labelOf(sel);
    try {
      const names = ((await openSelect(sel)) || []).map((o) => norm(o.innerText));
      await closeOverlay();
      const want = names.find((n) => /^off$/i.test(n)) || names.find((n) => /block none/i.test(n)) || names[0];
      if (want) await setSelect(sel, label, want);
    } catch (e) { problems.push(e.message.replace(/^\[\w+\]\s*/, "")); }
  }
  if (!ranges.length && !selects.length) problems.push("the safety dialog has no settings in it");
  const save = $$("button", d).find((x) => /^(save|done|apply)\b/.test(lower(x.innerText)));
  if (save) save.click();
  await closeDialog(d).catch(() => {});
  if (problems.length) throw configError(`couldn't turn every safety filter off: ${problems.join("; ")}`);
  return true;
}

async function openSystem() {
  need(S.systemCard, "The System instructions card").click();
  return until(() => $(S.systemText), 5000, () => pageError("System instructions didn't open"));
}

async function setSystem(text) {
  let ta = await openSystem();
  if (ta.value === text) { await closeDialog(); return null; }
  setValue(ta, text);
  blur(ta);
  await sleep(400);
  await closeDialog();
  if (text !== "") return null;

  // Emptying the box doesn't always clear it, so check and try the delete button.
  ta = await openSystem();
  if (ta.value === "") { await closeDialog(); return null; }
  const d = topDialog();
  const del = $$("button", d).find((b) => /delete/.test(textOfButton(b)));
  if (del && !disabled(del)) {
    del.click();
    await sleep(300);
    const confirm = topDialog();
    if (confirm && confirm !== d) {
      const yes = $$("button", confirm).find((b) => /\b(?:delete|confirm|yes|continue|discard)\b/.test(textOfButton(b)));
      if (yes) yes.click();
      await sleep(300);
    }
  }
  await closeStrayDialogs();
  ta = await openSystem();
  const left = ta.value;
  await closeDialog();
  return left === "" ? null : `System instructions could not be cleared; AI Studio still has "${left.slice(0, 80)}"`;
}

// ------------------------------------------------------------------ composer

async function clearComposer() {
  for (let i = 0; i < 30; i++) {
    const item = $(S.attached);
    if (!item) break;
    const x = $$("button", item).find((b) => /close|remove|delete/.test(textOfButton(b)));
    if (!x) throw pageError("an old attachment in the message box can't be removed");
    x.click();
    await sleep(200);
  }
  const ta = $(S.prompt);
  if (ta && ta.value) setValue(ta, "");
}

function b64ToFile({ name, type, b64 }) {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return new File([bytes], name, { type: type || "application/octet-stream" });
}

async function attach(files) {
  if (!files.length) return;
  const input = need(S.fileInput, "The file upload input");
  const before = $$(S.attached).length;
  const dt = new DataTransfer();
  for (const f of files) dt.items.add(b64ToFile(f));
  input.files = dt.files;
  input.dispatchEvent(new Event("change", { bubbles: true }));
  await until(() => $$(S.attached).length >= before + files.length, 60000,
    () => pageError(`AI Studio took only ${$$(S.attached).length - before} of ${files.length} files`));
  await until(() => $$(S.attached).slice(before).every((a) => /token/i.test(a.innerText)), 180000,
    () => pageError("files were still uploading after 3 minutes"));
  const failed = $$(S.attached).slice(before).find((a) => /error|fail/i.test(a.innerText));
  if (failed) throw pageError(`an upload failed: ${norm(failed.innerText).slice(0, 120)}`);
}

// ------------------------------------------------------------------ answers

function isBlock(el) {
  const d = getComputedStyle(el).display;
  return d === "block" || d === "flex" || d === "grid" || d === "list-item" || d === "table";
}

// Reasoning ("thoughts") is an ms-thought-chunk or an element with "thought" in a class name.
// Only elements inside the answer turn count: classes further up the page say nothing.
function isThought(e) {
  return !!e && e.nodeType === Node.ELEMENT_NODE &&
    (e.tagName === "MS-THOUGHT-CHUNK" || [...e.classList].some((c) => /thought/i.test(c)));
}

function inThought(el, turn) {
  for (let e = el; e && e !== turn; e = e.parentElement) if (isThought(e)) return true;
  return false;
}

// keepThoughts keeps reasoning; keepFn keeps function calls and their responses.
function toMarkdown(node, inPre = false, keepThoughts = false, keepFn = keepThoughts) {
  if (node.nodeType === Node.TEXT_NODE) return inPre ? node.nodeValue : node.nodeValue.replace(/\s+/g, " ");
  if (node.nodeType !== Node.ELEMENT_NODE) return "";
  const el = node;
  if (el.matches(S.chrome) || (!keepThoughts && isThought(el)) || (!keepFn && isFn(el))) return "";
  if (tag0(el) === "textarea" || tag0(el) === "input") return "";
  const math = mathOf(el);
  if (math !== null) return math;
  const kids = () => [...el.childNodes].map((c) => toMarkdown(c, inPre, keepThoughts, keepFn)).join("");
  const tag = el.tagName.toLowerCase();
  // AI Studio's code blocks (structured outputs too): a header with an icon, the
  // language and buttons, then the code in a <pre>. Keep only language and code.
  if (tag === "ms-code-block") {
    const pre = $("pre", el);
    if (!pre) return "";
    return `\n\n\`\`\`${el.getAttribute("data-test-language") || ""}\n${pre.textContent.replace(/\n$/, "")}\n\`\`\`\n\n`;
  }
  if (tag === "pre") {
    const lang = (el.querySelector("code")?.className.match(/language-([\w+-]+)/) || [])[1] || "";
    return `\n\n\`\`\`${lang}\n${el.innerText.replace(/\n$/, "")}\n\`\`\`\n\n`;
  }
  if (tag === "code") return inPre ? el.innerText : "`" + el.innerText + "`";
  // Emphasis stays on its line, whatever wraps the text inside (ms-cmark-node elements).
  // The markers go around the words, a space next to them outside ("**a** b", not "** a **b");
  // line breaks from a wrapping element are dropped, not turned into spaces.
  const emphasis = (mark) => {
    const [, lead, t, trail] = kids().match(/^(\s*)([\s\S]*?)(\s*)$/);
    const space = (w) => (w && !w.includes("\n") ? " " : "");
    return t ? `${space(lead)}${mark}${t.replace(/\s*\n\s*/g, " ")}${mark}${space(trail)}` : space(lead + trail);
  };
  // AI Studio marks inline code and italics with spans, not <code> and <em> (probe, Dec 2026).
  if (tag === "span" && !inPre && el.classList.contains("inline-code")) return "`" + el.innerText + "`";
  if (tag === "span" && /font-style:\s*italic/.test(el.getAttribute("style") || "")) return emphasis("*");
  if (/^h[1-6]$/.test(tag)) return `\n\n${"#".repeat(Number(tag[1]))} ${norm(kids())}\n\n`;
  if (tag === "strong" || tag === "b") return emphasis("**");
  if (tag === "em" || tag === "i") return emphasis("*");
  if (tag === "a") { const t = kids(); const h = el.getAttribute("href"); return h && /^https?:/.test(h) ? `[${t}](${h})` : t; }
  if (tag === "br") return "\n";
  if (tag === "hr") return "\n\n---\n\n";
  if (tag === "img") return "[image]";
  if (tag === "ul" || tag === "ol") {
    // Items wherever they sit under the list (AI Studio's renderer may wrap each in an element
    // of its own, which made whole lists vanish), but not those of a list nested in an item.
    const items = $$("li", el).filter((li) => li.parentElement.closest("ul, ol") === el);
    const start = Number(el.getAttribute("start") || 1);
    return "\n\n" + items.map((li, i) => {
      const body = toMarkdown(li).trim().replace(/\n{3,}/g, "\n\n").replace(/\n/g, "\n   ");
      return (tag === "ol" ? `${start + i}. ` : "- ") + body;
    }).join("\n") + "\n\n";
  }
  if (tag === "li") return [...el.childNodes].map((c) => toMarkdown(c)).join("");
  if (tag === "blockquote") return "\n\n" + kids().trim().split("\n").map((l) => "> " + l).join("\n") + "\n\n";
  if (tag === "table") {
    // The live page wraps rows and cells in ms-cmark-node elements (Dec 2026), so rows and
    // cells are found wherever they sit, but not those of a table nested in a cell.
    const trs = $$("tr", el).filter((tr) => tr.closest("table") === el);
    const cellsOf = (tr) => $$("td, th", tr).filter((c) => c.closest("tr") === tr);
    const rows = trs.map((tr) => "| " + cellsOf(tr).map((td) => norm(toMarkdown(td)).replace(/\|/g, "\\|")).join(" | ") + " |");
    if (!rows.length) return "";
    const cols = Math.max(1, ...trs.map((tr) => cellsOf(tr).length));
    rows.splice(1, 0, "|" + " --- |".repeat(cols));
    return "\n\n" + rows.join("\n") + "\n\n";
  }
  const inner = kids();
  return isBlock(el) ? `\n\n${inner}\n\n` : inner;
}

const tag0 = (el) => el.tagName.toLowerCase();

// Formulas rendered with KaTeX exist three times in the page (hidden MathML with the TeX source
// as an annotation, and the visible boxes): read each once, as TeX, $...$ or $$...$$.
function mathOf(el) {
  // AI Studio: <ms-katex class="inline"> (no "inline" for a display formula) around
  // <pre><code class="rendered"><span class="katex"> (Dec 2026); never a code block.
  if (el.tagName === "MS-KATEX" || ((el.tagName === "PRE" || el.tagName === "CODE") && el.querySelector(".katex"))) {
    const t = el.querySelector('annotation[encoding="application/x-tex"]')?.textContent;
    if (t == null) return null;
    const host = el.tagName === "MS-KATEX" ? el : (el.closest("ms-katex") || el);
    const block = (host.tagName === "MS-KATEX" && !host.classList.contains("inline")) || !!el.querySelector(".katex-display");
    return block ? `\n\n$$${t.trim()}$$\n\n` : `$${t.trim()}$`;
  }
  const tex = el.getAttribute("data-math");
  if (tex != null && el.querySelector(".katex")) {
    return el.querySelector(".katex-display") || /block|display/.test(el.className) ? `\n\n$$${tex.trim()}$$\n\n` : `$${tex.trim()}$`;
  }
  if (el.classList.contains("katex") || el.classList.contains("katex-display")) {
    const t = el.querySelector('annotation[encoding="application/x-tex"]')?.textContent;
    if (t == null) return null;
    return el.closest(".katex-display") || el.classList.contains("katex-display") ? `\n\n$$${t.trim()}$$\n\n` : `$${t.trim()}$`;
  }
  return null;
}

const tidy = (s) => s.replace(/[ \t]+\n/g, "\n").replace(/\n{3,}/g, "\n\n").trim();

// Outermost reasoning elements in a turn.
function thoughtRoots(turn) {
  return $$("*", turn).filter((e) => isThought(e) && !inThought(e.parentElement, turn));
}

// The reasoning text, without its panel's header (icon, "Thoughts", expand hints).
const THOUGHT_HEADER = /^(\[image\]\s*)*(thoughts?( \(experimental\))?|thinking|expand to view model thoughts|collapse to hide model thoughts|auto)?$/i;

function thoughtsOf(turn) {
  if (!turn) return "";
  const text = tidy(thoughtRoots(turn).map((r) => toMarkdown(r, false, true)).join("\n\n"));
  return tidy(text.split("\n").filter((line) => !THOUGHT_HEADER.test(line.trim()) || !line.trim())
    .join("\n").replace(/\[image\]/g, ""));
}

// The answer, without reasoning. Tried in order: answer chunks, text chunks, rendered
// markdown nodes; if all of those sit inside reasoning-marked elements, the last text
// chunk is taken, since the answer comes after the thoughts.
function answerOf(turn) {
  if (!turn) return { text: "", plain: "", via: null };
  const outside = (sel) => $$(sel, turn).filter((c) => !inThought(c, turn) && !inFn(c, turn));
  const render = (parts) => tidy(parts.map((p) => toMarkdown(p)).join("\n\n"));
  for (const [via, sel] of [["chunks", S.chunk], ["text-chunks", S.textChunk], ["markdown", "ms-cmark-node"]]) {
    const parts = outside(sel).filter((p) => !p.parentElement.closest(sel) || p.parentElement.closest(sel) === p);
    const text = parts.length ? render(parts) : "";
    if (text) return { text, plain: plainOf(text), via };
  }
  // Last resorts. Neither may ever take reasoning for the answer.
  const last = [...outside(S.textChunk), ...outside("ms-cmark-node")].pop();
  if (last) {
    const text = tidy(toMarkdown(last));
    if (text) return { text, plain: plainOf(text), via: "last-chunk" };
  }
  // A turn that holds only function calls has no answer text; never read its frame instead.
  if (!thoughtRoots(turn).length && !callsIn(turn).length) {
    for (const area of outside(".turn-content")) {
      const text = tidy(toMarkdown(area));
      if (text) return { text, plain: plainOf(text), via: "turn-content" };
    }
  }
  return { text: "", plain: "", via: null };
}

// The answer for parsing: the code of an answer that is one code block (structured
// outputs come as one ```json block), otherwise the markdown text.
function plainOf(text) {
  const m = text.match(/^```[\w+-]*\n([\s\S]*?)\n```$/);
  return m ? m[1] : text;
}

// ------------------------------------------------------------------ virtual scrolling

// AI Studio only renders the turns near the viewport (Dec 2026): a turn further away keeps a
// spacer and an empty .turn-content, so there is nothing to read in it. Such a turn is scrolled
// into view and read while it is rendered; each reading is also kept by the turn's id, for a
// turn that won't render again.
function unrendered(turn) {
  const c = $(".turn-content", turn);
  return !!c && !c.children.length && !!$(".virtual-scroll-container", turn);
}

const turnCache = new Map();

// A turn's reading, kept until the page changes the turn: while a long answer streams, the
// server asks often, and reading a turn copies all of it (its HTML, its Markdown).
const readings = new WeakMap();
function cachedRead(turn, read) {
  let e = readings.get(turn);
  if (!e) {
    e = { dirty: true, value: null, obs: new MutationObserver(() => { e.dirty = true; }) };
    e.obs.observe(turn, { subtree: true, childList: true, characterData: true, attributes: true });
    readings.set(turn, e);
  }
  if (e.obs.takeRecords().length) e.dirty = true;  // changes not yet handed to the observer
  if (e.dirty) { e.dirty = false; e.value = read(turn); }
  return e.value;
}

// A turn's HTML for the server, which reads the answer from it (server/pages.py): the page's
// own markup, without drawings, styles, scripts, comments and Angular's bookkeeping attributes.
function turnHtml(el) {
  // From the HTML text, not a copy of the elements: a copy of a huge answer is much bigger.
  return el.outerHTML.replace(/<!--[\s\S]*?-->/g, "").replace(/<(svg|style|script)\b[\s\S]*?<\/\1\s*>/gi, "")
    .replace(/ _ngcontent-[\w-]+=""/g, "").replace(/ _nghost-[\w-]+=""/g, "").replace(/ jslog="[^"]*"/g, "");
}

function readTurn(t) {
  const r = { answer: answerOf(t), error: turnError(t), chars: turnTextLength(t), thoughts: thoughtsOf(t).length, html: turnHtml(t) };
  if (t.id) turnCache.set(t.id, r);
  return r;
}

async function showTurn(t) {
  if (!unrendered(t)) return true;
  t.scrollIntoView({ block: "center" });
  return !!await until(() => !unrendered(t), 2500);
}

// Each turn's reading, every turn rendered in turn; the newest stays in view afterwards, as
// AI Studio itself keeps it while it runs.
async function readTurns(list) {
  const out = [];
  for (const t of list) {
    const shown = await showTurn(t);
    out.push(!shown && t.id && turnCache.has(t.id) ? turnCache.get(t.id) : cachedRead(t, readTurn));
  }
  const last = list.at(-1);
  if (last && (unrendered(last) || last.getBoundingClientRect().bottom > window.innerHeight * 1.5)) {
    last.scrollIntoView({ block: "end" });
    await until(() => !unrendered(last), 1500);
  }
  return out;
}

// A run can add more than one model turn: AI Studio puts the reasoning in its own
// turn before the answer (seen in a probe, Nov 2026). Read them all together.
function answerOfTurns(list) {
  const answers = list.map(answerOf).filter((a) => a.text);
  return {
    text: answers.map((a) => a.text).join("\n\n"),
    plain: answers.length === 1 ? answers[0].plain : answers.map((a) => a.plain).join("\n\n"),
    via: answers.map((a) => a.via).join("+") || null,
  };
}

// ------------------------------------------------------------------ function calls

// With "Function calling" on, the model may answer with calls instead of text: AI Studio
// shows each call (the function's name and its arguments as JSON) with a box for the
// function's response, and goes on once the responses are sent. These elements aren't
// answer text. Tags are matched by name; class and test-id matches only count when the
// element holds no answer text, so a stray class name can't hide an answer.
const FN_TAG = /^MS-(FUNCTION|TOOL)-(CALL|RESPONSE)/;
const FN_ATTR = "[class*=function-call], [class*=functionCall], [data-test-id*=function-call], " +
  "[class*=function-response], [class*=functionResponse], [data-test-id*=function-response]";
const FN_RESPONSE = /RESPONSE|response/;

function isFn(e) {
  if (!e || e.nodeType !== Node.ELEMENT_NODE) return false;
  if (FN_TAG.test(e.tagName)) return true;
  return e.matches(FN_ATTR) && !e.querySelector(S.textChunk);
}

function isFnResponse(e) {
  return FN_RESPONSE.test(e.tagName) || FN_RESPONSE.test(String(e.className)) ||
    FN_RESPONSE.test(e.getAttribute("data-test-id") || "");
}

function inFn(el, turn) {
  for (let e = el; e && e !== turn; e = e.parentElement) if (isFn(e)) return true;
  return false;
}

// A function response shown inside a call element (an echo of what was sent).
function inResponse(x, call) {
  for (let e = x; e && e !== call; e = e.parentElement) if (isFn(e) && isFnResponse(e)) return true;
  return false;
}

// The outermost function call elements in a turn, in page order.
function callsIn(turn) {
  return $$("*", turn).filter((e) => isFn(e) && !isFnResponse(e) && !inThought(e, turn) &&
    !inFn(e.parentElement, turn));
}

// Icon names and labels that can sit next to a function's name.
const FN_WORDS = new Set(["function", "functions", "function_call", "call", "calls", "called", "calling",
  "arguments", "args", "argument", "parameters", "response", "code", "json", "data_object", "build",
  "expand_more", "expand_less", "content_copy", "send", "edit", "tool", "tools", "result", "input"]);

function asObject(text) {
  try {
    const v = JSON.parse(text);
    return v && typeof v === "object" && !Array.isArray(v) ? v : null;
  } catch { return null; }
}

// One call: {name, args, raw}. args is {} for a call with no arguments, and null when
// there was something that looked like arguments but couldn't be read.
function readCall(el) {
  const md = toMarkdown(el, false, true);
  let args = null;
  for (const c of $$("pre, code", el)) {
    if (inResponse(c, el)) continue;
    args = asObject(c.textContent.trim());
    if (args) break;
  }
  const prose = md.replace(/```[\s\S]*?```/g, "\n");
  if (!args) {
    const i = md.indexOf("{"), j = md.lastIndexOf("}");
    if (i >= 0 && j > i) args = asObject(md.slice(i, j + 1).replace(/^```\w*\n|\n```$/g, ""));
  }
  let name = null;
  // The real page titles the call's code block with the name, after an icon (probe, Dec 2026).
  // Icons are left out of the text, or their names would stick to the function's.
  const named = [...$$(".title-text", el), ...$$("[class*=function-name], [class*=name], [data-test-id*=name], [class*=title]", el)];
  for (const n of named) {
    const t = norm(toMarkdown(n, false, true));
    if (/^[A-Za-z_][\w.-]{0,63}$/.test(t) && !FN_WORDS.has(t.toLowerCase())) { name = t; break; }
  }
  if (!name) {
    for (const m of prose.matchAll(/[A-Za-z_][\w.-]{0,63}/g)) {
      if (!FN_WORDS.has(m[0].toLowerCase())) { name = m[0]; break; }
    }
  }
  const rest = norm(prose.replace(name || "\u0000", "").split(/\s+/).filter((w) => !FN_WORDS.has(lower(w).replace(/[^\w]/g, ""))).join(" "));
  if (!args && !/[{:]/.test(md.replace(name || "\u0000", ""))) args = {};
  return { name, args, raw: args ? "" : norm(rest || md).slice(0, 2000), box: !!responseBoxIn(el) };
}

// This run's calls, numbered in page order across its model turns.
function callsOf(list) {
  const out = [];
  list.forEach((turn, t) => {
    for (const el of callsIn(turn)) out.push({ el, turn: t, index: out.length });
  });
  return out;
}

const EDITABLE = "textarea, input[type=text], input:not([type]), [contenteditable=true], [contenteditable='']";

function editableOk(x) {
  return visible(x) && !disabled(x) && !x.readOnly && !x.matches(S.prompt) && !x.closest(S.settings);
}

function responseBoxIn(el) {
  return $$(EDITABLE, el).find(editableOk) || null;
}

function boxNames(x) {
  return `${namesOf(x, false)} ${lower(x.getAttribute("placeholder"))}`;
}

// Where to type the response to a call: a box in the call itself, else an unused box on
// the page that names itself a function response, else the message box if it asks for one.
function responseBox(el, used) {
  const own = $$(EDITABLE, el).find((x) => editableOk(x) && !used.has(x));
  if (own) return { box: own, via: "in the call" };
  const named = $$(EDITABLE).find((x) => editableOk(x) && !used.has(x) && /function|response/.test(boxNames(x)));
  if (named) return { box: named, via: `a box named "${boxNames(named).trim().slice(0, 60)}"` };
  const p = $(S.prompt);
  if (p && !used.has(p) && /function|response/.test(boxNames(p))) return { box: p, via: "the message box" };
  return null;
}

function submitFor(box) {
  if (box.matches(S.prompt)) return $(S.run);
  let p = box.parentElement;
  for (let i = 0; p && i < 5; i++, p = p.parentElement) {
    const b = $$("button", p).find((x) => {
      const n = `${textOfButton(x)} ${namesOf(x, false)}`;
      return visible(x) && /\b(?:send|submit|respond|reply|save|done|ok|run)\b/.test(n) &&
        !/cancel|close|delete|remove|clear|copy|edit|expand|collapse/.test(n);
    });
    if (b) return b;
    if (p.matches(S.turn)) break;
  }
  return null;
}

function typeInto(box, text) {
  if (box.isContentEditable) {
    box.focus();
    box.textContent = text;
    box.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText", data: text }));
    return box.textContent === text;
  }
  setValue(box, text);
  return box.value === text;
}

// How much visible text a turn has outside buttons and icons; tells "no answer"
// apart from "an answer Jardin couldn't read". Function calls and their
// responses (a browser page's text, say) aren't an answer, so they don't count.
function turnTextLength(turn) {
  return turn ? norm(toMarkdown(turn, false, true, false)).length : 0;
}

// ------------------------------------------------------------------ actions

const actions = {
  status() {
    const ta = $(S.prompt);
    const temp = temporaryState();
    return {
      pageId: PAGE_ID, url: location.href, title: document.title,
      ready: !!ta && !!$(S.run), running: running(),
      turns: turns().length, modelTurns: modelTurns().length,
      attachments: $$(S.attached).length, hidden: document.hidden,
      temporary: temp.state, errors: visibleErrors(), model: currentModel().id,
      slot: slotMark(),
    };
  },

  // Tags this tab as one of the server's pool tabs. sessionStorage belongs to
  // the tab, so the tag survives the server restarting but not the tab closing.
  mark({ slot }) {
    try { sessionStorage.setItem(SLOT_KEY, slot); } catch { /* storage blocked */ }
    return true;
  },

  async scan({ deep = true } = {}) {
    await closeStrayDialogs();
    const root = await settingsRoot();
    const controls = await scanControls(root);
    let safety = [];
    const warnings = [];
    if (deep) {
      try { safety = await scanSafety(root); } catch (e) { warnings.push(e.message); }
    }
    let system = null;
    try { const ta = await openSystem(); system = ta.value; await closeDialog(); } catch (e) { warnings.push(e.message); }
    return { model: currentModel(), system, controls: [...controls, ...safety],
      temporary: temporaryState().state, warnings };
  },

  async models() {
    await closeStrayDialogs();
    return listModels();
  },

  // settings: {model, system, controls: {key: value}, texts: {switchLabel: text}, safetyOff: bool}
  async apply(settings) {
    await closeStrayDialogs();
    if (running()) throw new DriverError("busy", "AI Studio is running; can't change settings now");
    const warnings = [];
    const changed = [];
    if (settings.model && await setModel(settings.model)) changed.push("model");
    const root = await settingsRoot();
    await openSections(root);
    await expandSections(root);

    const entries = Object.entries(settings.controls || {}).filter(([, v]) => v !== null && v !== undefined);
    const order = { switch: 0, select: 1, number: 2, range: 3, chips: 4, safety: 5 };
    entries.sort(([a], [b]) => (order[a.split(":")[0]] ?? 9) - (order[b.split(":")[0]] ?? 9));
    for (const [k, value] of entries) {
      const i = k.indexOf(":");
      const kind = k.slice(0, i), label = k.slice(i + 1);
      try {
        if (kind === "safety") continue; // always Off, below
        if (kind === "chips") { if (await setChips(root, value)) changed.push(label); continue; }
        let el = findControl(root, kind, label);
        if (!el && await toggleSections(root)) el = findControl(root, kind, label);
        if (!el) { warnings.push(`"${label}" isn't in AI Studio's settings for this model`); continue; }
        let did = false;
        if (kind === "select") did = await setSelect(el, label, value);
        else if (kind === "switch") did = await setSwitch(el, label, !!value);
        else if (kind === "number") did = await setNumber(el, label, value);
        else if (kind === "range") did = await setRange(el, label, value);
        if (did) changed.push(label);
      } catch (e) {
        warnings.push(e.message.replace(/^\[\w+\]\s*/, ""));
      }
    }

    for (const [label, text] of Object.entries(settings.texts || {})) {
      if (text == null || text === "") continue;
      const sw = findControl(root, "switch", label);
      if (!sw || sw.getAttribute("aria-checked") !== "true") continue;
      // A schema AI Studio refuses is a real problem with this chat's settings.
      if (await setSwitchText(root, label, text)) changed.push(`${label} text`);
    }

    if (settings.safetyOff) {
      try { await setSafetyOff(root); }
      catch (e) { warnings.push(e.message.replace(/^\[\w+\]\s*/, "")); }
    }

    if (settings.system !== null && settings.system !== undefined) {
      const w = await setSystem(settings.system);
      if (w) warnings.push(w);
    }
    await closeStrayDialogs();
    return { warnings, changed, model: currentModel().id };
  },

  async ensureTemporary({ click = true } = {}) {
    // Right after New chat the toolbar is redrawn: wait for the indicator or the menu button.
    const moreButton = () => $$("button").find((b) => /view more actions/.test(namesOf(b, false)) && visible(b));
    await until(() => temporaryState().state === "on" || moreButton(), 6000);
    let t = temporaryState();
    if (t.state !== "on") {
      // No indicator in sight: the menu says for sure (a checkmark while it's on).
      let m = await temporaryMenuState();
      if (!m.found) { await sleep(800); m = await temporaryMenuState(); }
      if (m.found) {
        if (!m.on && click) await temporaryFromMenu();
        const again = m.on ? m : await temporaryMenuState();
        return { state: again.on ? "on" : "off", found: true, label: "Temporary chat (menu)" };
      }
    }
    if (t.state === "off" && click && t.el) {
      t.el.click();
      await sleep(500);
      const confirm = topDialog();
      if (confirm) {
        const yes = $$("button", confirm).find((b) => /\b(?:continue|discard|yes|ok|start)\b/.test(textOfButton(b)));
        if (yes) yes.click();
        await sleep(400);
      }
      t = temporaryState();
    }
    return { state: t.state, found: t.found, label: t.label || null };
  },

  async newChat() {
    await closeStrayDialogs();
    if (running()) {
      $(S.run).click();
      await until(() => !running(), 10000, () => pageError("a run in AI Studio didn't stop"));
    }
    if (!turns().length && !$(S.attached)) { await clearComposer(); return false; }
    const b = need(S.newChat, "The New chat button");
    if (disabled(b)) {
      if (turns().length) throw pageError("New chat is disabled although the chat has turns");
      await clearComposer();
      return false;
    }
    b.click();
    const confirm = await until(() => $(S.confirmClear), 2500);
    if (confirm) {
      // The dialog animates in: its buttons ("Go back", "Discard and continue") come a moment later.
      const scope = () => confirm.closest(S.dialog) || confirm;
      const go = await until(() => $$("button", scope()).find((x) => /\b(?:discard|continue)\b/.test(textOfButton(x)) && visible(x)), 3000);
      if (!go) throw pageError("the New chat confirmation has no Discard button");
      go.click();
    }
    await until(() => !turns().length, 8000, () => pageError("New chat didn't empty the conversation"));
    await until(() => !topDialog(), 3000);
    await clearComposer();
    return true;
  },

  async startRun({ text, files = [] }) {
    await closeStrayDialogs();
    if (running()) throw new DriverError("busy", "AI Studio is already running");
    await clearComposer();
    await attach(files);
    const ta = need(S.prompt, "The message box");
    setValue(ta, text);
    await sleep(100);
    if (ta.value !== text) throw pageError("the message box didn't take the text");
    const button = need(S.run, "The Run button");
    const preErrors = visibleErrors();
    await until(() => !disabled(button), 15000, () => {
      const tokens = norm($("ms-token-count")?.innerText);
      return pageError(`Run stays disabled${tokens ? ` (${tokens})` : ""}`);
    });
    const before = modelTurns().length;
    const userBefore = turns().length;
    button.click();
    const started = await until(() =>
      running() || modelTurns().length > before || turns().length > userBefore ||
      visibleErrors().some((e) => !preErrors.includes(e)), 20000);
    const errors = visibleErrors().filter((e) => !preErrors.includes(e));
    if (!started) throw pageError("the run didn't start within 20 seconds");
    return { pageId: PAGE_ID, before, preErrors, started: running() || modelTurns().length > before, errors };
  },

  // `before` is the number of model turns before the run; every turn after it is this run's.
  async poll({ before }) {
    const list = modelTurns().slice(before);
    await showHiddenCode(list);
    const reads = await readTurns(list);
    const answers = reads.map((r) => r.answer).filter((a) => a.text);
    const text = answers.map((a) => a.text).join("\n\n");
    const plain = answers.length === 1 ? answers[0].plain : answers.map((a) => a.plain).join("\n\n");
    const via = answers.map((a) => a.via).join("+") || null;
    const sum = (k) => reads.reduce((n, r) => n + r[k], 0);
    return {
      pageId: PAGE_ID, running: running(), modelTurns: modelTurns().length,
      hasTurn: list.length > 0, newTurns: list.length, text, plain, via,
      turnError: reads.map((r) => r.error).find(Boolean) || null,
      calls: callsOf(list).map(({ el, turn, index }) => ({ index, turn, ...readCall(el) })),
      awaitingResponse: callsOf(list).some(({ el }) => {
        const box = responseBoxIn(el);
        return !!box && !(box.value ?? box.textContent);
      }),
      turnChars: sum("chars"), thoughtChars: sum("thoughts"),
      errors: visibleErrors(), hidden: document.hidden, unrendered: list.filter(unrendered).length,
      // The server reads the answer from these (server/pages.py); the fields above are a fallback.
      turns: reads.map((r) => r.html),
      // Whether the last turn is complete, its text drawn: the text may still be drawing after
      // the Run button says the run has ended. runTimes: the page marks finished turns at all.
      finished: list.length > 0 && turnFinished(list[list.length - 1]),
      runTimes: !!$(S.runTime) || !!$(S.actionStrip),
      // Waiting in Google's queue: nothing produced yet, only the "Thinking" shimmer.
      queued: running() && list.length > 0 && turnQueued(list[list.length - 1]),
    };
  },

  // The reasoning of a finished answer. A collapsed "Thoughts" panel may not have its
  // text in the page until it is opened, so open it first (it stays open).
  // Shows a hover dialog the server names (AI Studio's token count) and returns its text,
  // then closes it again; the server reads the numbers. Scripted hover events, not the mouse.
  async peek({ selector, wait = 1500 } = {}) {
    const el = $$(selector || S.tokenCount).find(visible) || $(selector || S.tokenCount);
    if (!el) return { found: false, texts: [] };
    const overlay = () => $$(".cdk-overlay-container *").filter((e) => !e.children.length && norm(e.textContent)).map((e) => norm(e.textContent));
    for (const t of ["pointerenter", "mouseenter", "mouseover"]) el.dispatchEvent(new MouseEvent(t, { bubbles: t === "mouseover", view: window }));
    let texts = [];
    const end = Date.now() + wait;
    while (Date.now() < end) {
      await sleep(100);
      texts = overlay();
      if (texts.length) { await sleep(150); texts = overlay(); break; }
    }
    for (const t of ["pointerleave", "mouseleave", "mouseout"]) el.dispatchEvent(new MouseEvent(t, { bubbles: t === "mouseout", view: window }));
    return { found: true, label: norm(el.textContent), texts };
  },

  async thoughts({ before }) {
    const list = modelTurns().slice(before);
    let expanded = 0, found = false;
    const parts = [], htmls = [];
    for (const turn of list) {
      await showTurn(turn);
      // Twice: a step's own toggle shows up once the header is open.
      for (let pass = 0; pass < 2; pass++) {
        const toggles = $$('[aria-expanded="false"]', turn).filter((e) =>
          inThought(e, turn) || /thought|reasoning|thinking/.test(namesOf(e)) || e.matches(S.thoughtToggles));
        for (const t of toggles) { t.click(); expanded++; await sleep(150); }
        if (!toggles.length) break;
        await sleep(400);
      }
      found = found || thoughtRoots(turn).length > 0;
      parts.push(thoughtsOf(turn));
      htmls.push(turnHtml(turn));
    }
    await readTurns(list.slice(-1));
    return { text: tidy(parts.filter(Boolean).join("\n\n")), expanded, found, turns: htmls };
  },

  // Sends function responses: responses is [{index, text}], index as in poll's calls.
  // Fills every box first, then submits, then waits for the run to go on.
  async respond({ before, responses }) {
    await closeStrayDialogs();
    await readTurns(modelTurns().slice(before));
    const calls = callsOf(modelTurns().slice(before));
    const used = new Set();
    const filled = [];
    for (const r of responses) {
      const call = calls[r.index];
      if (!call) throw pageError(`function call ${r.index + 1} isn't on the page any more`);
      const found = responseBox(call.el, used);
      const name = readCall(call.el).name || `call ${r.index + 1}`;
      if (!found) throw pageError(`there is no box to enter the response to ${name} in`);
      used.add(found.box);
      if (!typeInto(found.box, r.text)) throw pageError(`the response box for ${name} didn't take the text`);
      filled.push({ ...found, name });
    }
    await sleep(200);
    const preErrors = visibleErrors();
    const model0 = modelTurns().length, turns0 = turns().length;
    const went = () => running() || modelTurns().length > model0;
    const via = [];
    const clicked = new Set();
    for (const f of filled) {
      // One Send can submit every response (and turn the other boxes off): stop once the run goes on.
      if (went() || f.box.disabled) break;
      const b = submitFor(f.box);
      if (!b || clicked.has(b) || !b.isConnected) continue;
      await until(() => !disabled(b) || went(), 5000);
      if (went()) break;
      if (disabled(b)) continue;
      b.click();
      clicked.add(b);
      via.push(`clicked "${textOfButton(b).slice(0, 40)}"`);
      await sleep(150);
    }
    let ok = await until(went, clicked.size ? 8000 : 500);
    if (!ok && !clicked.size) {
      for (const f of filled) if (f.box.isConnected) key(f.box, "Enter", 13);
      via.push("pressed Enter");
      ok = await until(went, 5000);
    }
    // The responses were taken (a turn appeared or the boxes went away) but nothing runs: press Run.
    if (!ok) {
      const run = $(S.run);
      if (run && !disabled(run)) {
        run.click();
        via.push("clicked Run");
        ok = await until(went, 10000);
      }
    }
    const errors = visibleErrors().filter((e) => !preErrors.includes(e));
    return { started: !!ok, boxes: filled.map((f) => `${f.name}: ${f.via}`), via, errors,
      turnsAdded: turns().length - turns0, modelTurns: modelTurns().length };
  },

  // Everything about this run's turns, for working out why an answer couldn't be read.
  // Stays on this computer: the server saves it to its own data folder.
  async dump({ before }) {
    const all = turns();
    const lastUser = all.map((t) => !!$(S.userTurn, t)).lastIndexOf(true);
    const out = [];
    for (const t of modelTurns().slice(before)) {
      const shown = await showTurn(t);
      out.push({ rendered: shown, read: answerOf(t), thoughts: thoughtsOf(t).length, chars: turnTextLength(t),
        turnError: turnError(t), calls: callsIn(t).map(readCall), html: t.outerHTML.slice(0, 300000) });
    }
    return {
      url: location.href, at: new Date().toISOString(), running: running(), errors: visibleErrors(),
      modelTurnsFromRun: out, turnsAfterLastUserTurn: all.slice(lastUser + 1).length,
    };
  },

  async stop() {
    if (!running()) return false;
    $(S.run).click();
    await until(() => !running(), 10000, () => pageError("the run didn't stop"));
    return true;
  },

  // A structural dump for fixing selectors when AI Studio changes.
  probe() {
    const describe = (el) => {
      const attrs = {};
      for (const a of ["id", "name", "role", "type", "aria-label", "aria-checked", "aria-pressed",
        "aria-expanded", "aria-disabled", "formcontrolname", "class"]) {
        const v = el.getAttribute(a);
        if (v) attrs[a] = v.slice(0, 80);
      }
      for (const a of el.getAttributeNames()) if (a.startsWith("data-test")) attrs[a] = el.getAttribute(a).slice(0, 80);
      const tip = norm(describedBy(el) || el.getAttribute("mattooltip") || el.getAttribute("ng-reflect-message"));
      if (tip) attrs.tooltip = tip.slice(0, 80);
      return { tag: el.tagName.toLowerCase(), ...attrs, text: norm(el.innerText).slice(0, 80) };
    };
    const interactive = "button, input, textarea, mat-select, [role=switch], [role=tab], mat-slide-toggle, a[href]";
    const root = $(S.settings);
    const lastTurn = turns().pop();
    return {
      url: location.href, pageId: PAGE_ID,
      counts: Object.fromEntries(Object.entries(S).filter(([, v]) => typeof v === "string")
        .map(([k, v]) => [k, (() => { try { return $$(v).length; } catch { return -1; } })()])),
      temporary: (({ el, ...rest }) => rest)(temporaryState()),
      model: currentModel(), system: systemCardText(), errors: visibleErrors(),
      header: $$(interactive).filter((e) => !e.closest(S.settings) && !e.closest(S.turn) && visible(e)).slice(0, 80).map(describe),
      // The smallest elements that mention "temporary" anywhere, to find the Temporary chat control.
      temporaryMentions: $$("body *").filter((e) => {
        const own = `${namesOf(e, false)} ${[...e.childNodes].filter((n) => n.nodeType === Node.TEXT_NODE).map((n) => n.nodeValue).join(" ")}`;
        return /temporary|incognito/i.test(own);
      }).slice(0, 30).map((e) => ({ ...describe(e), outer: e.outerHTML.slice(0, 300),
        parent: e.parentElement ? describe(e.parentElement) : null })),
      settings: root ? $$(interactive, root).slice(0, 150).map(describe) : null,
      customElements: [...new Set($$("*").map((e) => e.tagName.toLowerCase()).filter((t) => t.startsWith("ms-")))],
      lastTurnHTML: lastTurn ? lastTurn.outerHTML.slice(0, 6000) : null,
      functionCalls: callsOf(modelTurns()).slice(-5).map(({ el, index }) => {
        const box = responseBox(el, new Set());
        return { index, read: readCall(el), html: el.outerHTML.slice(0, 3000),
          box: box ? { via: box.via, el: describe(box.box) } : null,
          submit: box && submitFor(box.box) ? describe(submitFor(box.box)) : null };
      }),
      functionMentions: $$("body *").filter((e) => /^ms-(function|tool)/i.test(e.tagName) ||
        /function.?(call|response)/i.test(`${e.className} ${namesOf(e, false)} ${e.getAttribute("placeholder") || ""}`))
        .slice(0, 30).map(describe),
    };
  },
};

// ---- extension wiring: everything above also runs as the console probe (probe/) ----

// The server can override any entry of S (page-config.json), so a renamed element on the page
// needs no new extension: only that file changes.
const BUILT_IN = { ...S };
function configure(cfg) {
  Object.assign(S, BUILT_IN);  // an override that's gone takes the built-in value again
  for (const [k, v] of Object.entries(cfg?.aistudio?.selectors || {})) if (typeof v === "string") S[k] = v;
  return true;
}
browser.runtime.sendMessage({ type: "get-config" }).then(configure).catch(() => {});
actions.configure = configure;

browser.runtime.onMessage.addListener((msg) => {
  const fn = actions[msg?.action];
  if (!fn) return Promise.reject(new Error(`[config] unknown action: ${msg?.action}`));
  return Promise.resolve()
    .then(() => fn(msg.args ?? {}))
    .catch((e) => {
      const m = String(e?.message ?? e);
      throw new Error(/^\[\w+\]/.test(m) ? m : `[page] ${m}`);
    });
});

browser.runtime.sendMessage({
  type: "event", event: "page_loaded",
  data: { pageId: PAGE_ID, url: location.href, title: document.title },
}).catch(() => {});
