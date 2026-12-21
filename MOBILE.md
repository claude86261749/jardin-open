# Jardin on phones: plan

A hand-off plan for making Jardin's web UI work as well on a phone as on a desktop, with **feature parity**: every
action that exists on a desktop exists on a phone. It may live in a different place there (a "⋯" menu, a bottom sheet),
but it is never dropped. This is the original plan, not a current bug list. See `REVIEW.md` for implemented work,
remaining checks and `tests/test_code_ui.js` coverage. The findings come from an audit of the UI as of branch
`serve-under-a-path` (relative URLs, so the UI can be served under `/studio/`), at 390×844 with phone emulation,
compared with 1280×800.

Jardin is used from phones through nixbox's relay (`https://<domain>/studio/`), so this matters for real use, not
only for looks. The UI is plain JS (`ui/app.js`, `ui/code.js`, `ui/codechat.js`, `ui/md.js`) and one stylesheet
(`ui/app.css`, `ui/tokens.css`). There is no build step and no framework; keep it that way.

---

## 1. What already works

Don't redo these; build on them.

| Area | Where | Notes |
|---|---|---|
| Sidebar as a drawer below 780px | `app.css` "narrow screens" (`@media (max-width: 780px)`), `.menu-btn`, `#scrim`, `#app.show-side` | Opens and closes; closes on navigation (`route()` removes `show-side`). |
| Run settings / session panel as an overlay below 1180px | `app.css` `@media (max-width: 1180px)` on `#settings` | Close to full-width at 390px; usable once open. |
| Touch detection | `app.js` `TOUCH = matchMedia("(pointer: coarse)")`, adds `html.touch` | A long press on anything with a `title` shows it as a toast (a tooltip stand-in). |
| Terminal keys on touch | `.term-keys`, `.term-line` (Esc, Tab, ⇧Tab, arrows, Ctrl+C, Enter; a "Type, then Send" line) | Shown on `.touch` or ≤700px. |
| Reader on phones | `@media (max-width: 700px)` for `.reader-*` | Margins and handles adapt. |
| Code-chat on phones | `@media (max-width: 700px)` for `.code-chat`, `.cc-*` | Narrower padding. |
| Phone rules for some chips | `@media (max-width: 600px)` near the end of `app.css` | The warnings chip turns into an icon; in a code session the status pill turns into its lamp (`#topbar:has(.pane-seg) .status-pill`). |
| File cards | `@media (max-width: 600px)` for `.file-head`, `.file-actions` | Actions wrap below. |
| `100dvh` | `#app { height: 100vh; height: 100dvh }` | Already dynamic-viewport aware. |

---

## 2. Findings (what is broken or poor on a phone)

Numbers are from the audit at 390×844. The audit's "overflow" check flags any element whose right edge passes the
viewport. Ignore `#settings` / `.set-head` children while the panel is closed: they sit off-screen by design.

### P0: breaks parity or layout

1. **The chat top bar is wider than the screen** (`document.scrollWidth` = 411 on a 390 viewport, in every chat).
   - Cause: `renderTopbar()` (`app.js` ~l.502) pushes, in order: menu, title, model chip (hidden ≤600px), grow, account
     chip, status pill with full text ("Extension not connected"), show-tab, copy-as-Markdown, delete, run-settings.
     They don't fit, and `#topbar` neither wraps nor clips.
   - Consequences:
     - **The run-settings button (`tune`) is pushed off-screen, and the model chip, the other way into run settings,
       is `display: none` ≤600px. So run settings can't be opened from a chat on a phone.** This is a parity break.
     - The title shrinks to one character.
     - On a real phone the overflow widens the layout viewport. The page pans sideways, and every `position: fixed`
       layer is sized to 411px: the reader came out clipped on its right, and so would drawers and sheets.
   - The "New chat" bar fits only because it has fewer buttons; its title still truncates to "New…".
2. **The status popover opens partly off the left edge.**
   - `showStatus()` (`app.js` ~l.552) positions it with `right: mr.right - r.right`, anchored to the pill. The pill
     sits far left on a phone, and the popover is wider than the room to its left.
   - The account switcher, queue and diagnostics buttons inside it are cut off: another parity break.
3. **Code session, chat pane: the message bar overflows.** `.cc-composer .bar` holds Esc, "Terminal", "Reasoning:
   shown" and a status text ("The session is stopped"). The send button ends at x=401 (off-screen), and the status
   text is squeezed into a 40px-wide column.
4. **Code session top bar:** the title shrinks to "Fi…". Pane switch (Chat/Terminal), start/stop, run-settings and
   the status lamp take all the room. Everything is reachable, but you can't tell which session you're in.

### P1: works, but badly

5. **Run settings and the session panel come back open after a reload.**
   - `toggleSettings()` stores `settingsHidden`, and l.2801 restores it.
   - On a phone the panel covers the whole screen, so reopening Jardin lands you in a panel rather than the chat.
   - On phones, the panel should start closed on every load.
6. **The Settings dialog:**
   - the tab strip (Tools, Runner, Accounts, Code, UI) is cut off at the right ("UI" half-hidden), with no sign it
     scrolls;
   - the dialog keeps a desktop margin and a fixed `height: min(760px, 90vh)`;
   - in the UI tab, the Theme row squeezes its label into a narrow column next to the segmented control.
7. **Tables on phones:**
   - the project page's sessions table (`code.js` `sessionTable` ~l.593) is cramped and runs off the right edge;
   - the same will hold for `prTable` (~l.1430), the accounts tables (`.accounts-table`), the input log
     (`.input-log`) and the guard log;
   - they need a stacked "card" form ≤600px.
8. **The text boxes are 15px.** The composer (`.composer textarea`), `.edit-box textarea`, `.alarms textarea` and
   generic inputs are under 16px, so **iOS Safari zooms the page when you tap into them**, and it stays zoomed.
9. **Message actions are hover-only for your own messages.**
   - `.turn.user .actions { opacity: 0 }`, shown on `:hover` / `:focus-within`.
   - On touch there is no hover: they appear only after a tap focuses something inside, so copy, edit and fork of
     your own message are effectively hidden.
10. **The conversation rail** (the dashes by the scrollbar) is 28px wide on touch and sits over the text column's right
    edge at 390px. It's useful (jump between turns, which is Alt+↑/↓ on desktop), but it overlaps the content.
11. **Touch targets are small.**
    - `button.icon` has `padding: 6px` with ~18–20px icons, about 30–32px in all.
    - Chips, `.small` buttons, the mode switch (`.mode-seg button` ~26px high) and the pane switch are below the
      ~44px (Apple) / 48dp (Android) guideline.
12. **No safe-area handling.**
    - `<meta name="viewport">` lacks `viewport-fit=cover`.
    - Nothing uses `env(safe-area-inset-*)`.
    - On iPhones with a notch or home indicator, the composer and the sidebar footer sit under the home bar once the
      page is made full-bleed (and when added to the home screen).
13. **The keyboard covers the composer on iOS.**
    - `100dvh` doesn't shrink for the on-screen keyboard in iOS Safari; Chrome Android only resizes with
      `interactive-widget=resizes-content`.
    - The composer, the code-chat bar and the terminal's "Type, then Send" line can end up behind the keyboard.
14. **Popovers and the sidebar close on `mousedown`** (the "away" listeners in `showStatus`, `showAttachMenu`, and the
    `#settings` auto-close at l.2802).
    - On touch, `mousedown` is synthesized late (after `touchend`) and not at all on a scroll gesture. So a swipe
      outside doesn't close them, and a tap closes them with a delay.
    - Use `pointerdown`.
15. **The composer note** ("Runs in a Temporary chat; the history stays on this computer") takes two lines under
    the composer, every time.
16. **Keyboard shortcuts with no touch equivalent:**

    | Shortcut | Touch equivalent |
    |---|---|
    | Alt+N (new chat) | Exists: the New chat button. |
    | Ctrl+K (search) | Only through the sidebar. Fine, but the search could be reachable from the top bar. |
    | Alt+↑/↓ (jump between turns) | Only the rail (see 10). |
    | Esc (close dialogs and drawers) | Needs a visible close control everywhere, and the Android back gesture should close the topmost layer (see 4.6). |

### P2: polish

17. Landscape phones (844×390): the 60px top bar and the composer leave ~200px for the conversation.
18. Tablets (768–1180): the sidebar is a drawer below 780px and persistent above. Check 820/834/1024 widths for the
    settings overlay covering the sidebar.
19. The landscape art (`#scene`) along the bottom showed up as overflowing (`i.blue`, `i.green` at 411px) once the page
    had overflowed. It should be clipped by its container on all widths.
20. Desktop at 1280px: `document.scrollWidth` is 1312 while the settings panel is hidden (its contents overflow the
    0-width grid column). `body { overflow: hidden }` hides it on desktop, but it's the same class of bug. Clip
    `#settings` when hidden.

---

## 3. Rules for the whole job

- **Parity.** Every action available on desktop must be reachable on a phone in at most two taps from where it lives
  on desktop. The parity table (section 5) is the contract; the test in section 6 checks it.
- **Desktop does not change**, except where a fix is a bug on desktop too (items 14, 20). Every rule added for phones
  goes behind a media query or the `.touch` class, and the desktop screenshots must stay the same (section 6).
- **Breakpoints.** Use the existing ones; don't add more without a reason.

  | Width | Use |
  |---|---|
  | `≤1180px` | Settings panel floats. |
  | `≤780px` | Sidebar is a drawer. |
  | `≤700px` | Reader and code layout. |
  | `≤600px` | Phone. Most of this work goes here. |

  Add `(pointer: coarse)` / `.touch` for touch sizing, independent of width: a tablet gets big targets without the
  phone layout.
- **No hover-only controls on touch.** Anything shown on `:hover` must also be shown under `(hover: none)`.
- **Touch targets** are at least 44×44 CSS px under `(pointer: coarse)`: padding, not bigger icons.
- **Inputs are at least 16px** under `(pointer: coarse)` (stops the iOS zoom).
- **Feature code stays shared.** For a different arrangement on phones, prefer CSS. Where JS must decide (the "⋯"
  menu), use one `matchMedia("(max-width: 600px)")` listener that re-renders, never user-agent sniffing.
- **Accessibility:** new menus are `role="menu"` with `aria-haspopup` / `aria-expanded`; sheets are `role="dialog"`.
  Focus moves into them and back out. Esc and the back gesture close them.

---

## 4. Work items

In order. Each lists what to change, where, and when it is done.

### 4.1 Top bars: nothing off-screen, run settings always reachable (P0: items 1, 4)

**Change**
- Split the top bar's buttons into *primary* (always shown) and *secondary* (shown on desktop; in a "⋯" menu ≤600px).
  - `renderTopbar()` (`app.js`) and `Code.topbar` / `Code.topbarEnd` (`code.js` ~l.202–246) build two lists.
  - Add an `overflowMenu(items)` helper: an `iconButton("more", "More", …)` that opens a menu sheet (4.2) listing each
    secondary action with its icon and its `title` text as a label.
  - Primary, chat or new: menu, title, status lamp, run settings (`tune`).
  - Secondary, chat: account chip (as "Chats run as …", which opens the status sheet), show tab, copy as Markdown,
    delete chat.
  - Primary, code session: menu, title, status lamp, pane switch, start/resume or stop.
  - Secondary, code session: rename, delete, the warnings chip (its count stays as a badge on "⋯"), the inputs log,
    the guard log, and whatever `topbarEnd` adds.
  - Other views (usage, batch, repos, repo, prs, pr, colab, project): check each `topbar`/`topbarEnd` branch the same
    way.
  - Re-render the top bar when the 600px media query flips (one listener).
- The status pill: generalize the existing rule `#topbar:has(.pane-seg) .status-pill { font-size: 0 … }` to every top
  bar ≤600px. Lamp only, still a ≥44px tap target, still opens the status sheet. Keep its `title` and `aria-label` with
  the full text, so screen readers and long-press still give it.
- Titles: `#topbar .title { flex: 1 1 auto; min-width: 4ch }`, and the controls `flex: none`. The title takes what is
  left and ellipsizes. In a code session the pane switch becomes two icon buttons (chat bubble / terminal) ≤400px.
- Safety net: `#topbar { min-width: 0; overflow: hidden }`, `#app { max-width: 100vw; overflow: clip }`. This hides
  any future overflow inside the bar instead of widening the page. It only protects; it doesn't replace the split
  above.
- In landscape on phones (`(max-height: 500px) and (pointer: coarse)`), `#topbar { min-height: 48px; padding-block: 4px }`.

**Done when**
- `document.documentElement.scrollWidth <= innerWidth` on every view at 360, 390, 414 and 844 widths.
- Run settings opens in one tap from any chat.
- Every secondary action works from "⋯".
- At 1280 the top bars are pixel-identical to today's.

### 4.2 Popovers become bottom sheets on phones (P0: item 2; P1: item 14)

**Change**
- One `sheet(anchor, content, {label})` helper.
  - Above 600px: positions a `.popover` next to its anchor as today, but clamped to the viewport on both sides. That
    fixes item 2 on tablets too.
  - At or below 600px: renders the same content in a bottom sheet:
    - `position: fixed; left: 0; right: 0; bottom: 0`;
    - `max-height: 75dvh; overflow: auto`, rounded top corners, a grab bar;
    - `padding-bottom: env(safe-area-inset-bottom)`;
    - a scrim behind it that closes it on tap.
- Use it for:
  - the status popover (`showStatus`, `app.js` ~l.552), which holds the account switch, the queue and diagnostics;
  - the attach menu (`showAttachMenu`, ~l.1682): upload or pick a recent file;
  - the new "⋯" menu (4.1);
  - any other `.popover` (grep `class: "popover`).
- Replace the `mousedown` "away" listeners with `pointerdown` (here and at `app.js` ~l.2802), so a touch closes them
  at once.
- Close sheets on Esc and on the back gesture (4.6). Focus the first item when one opens; return focus when it closes.

**Done when** at 360/390 every popover is fully on screen, its last item is tappable above the home indicator, and
swiping or tapping outside closes it.

### 4.3 Dialogs on phones (P1: item 6)

**Change**
- ≤600px: `.modal-backdrop { padding: 0; align-items: stretch }`, and `.modal` becomes:
  - full-screen: `width: 100%; min-height: 100dvh; border-radius: 0; padding: 16px 16px calc(12px + env(safe-area-inset-bottom))`;
  - a sticky title at the top and a sticky `.row` of buttons at the bottom;
  - its body scrolls.
  - `.modal.prefs { height: 100dvh }`.
- `.prefs-tabs`:
  - `overflow-x: auto; scroll-snap-type: x mandatory; scrollbar-width: none`;
  - a fade mask at the edges, so it shows that it scrolls;
  - `scrollIntoView({inline: "nearest"})` on the selected tab.
- Rows that pair a label with a control (the theme row in `uiPanel()`, `app.js` ~l.2699, and similar `.set-row` /
  `.field` rows): ≤600px stack the label above the control.
- Diagnostics (`diagnostics()`): the `pre` gets `max-height: none` inside the scrolling body, and wraps long lines
  (`white-space: pre-wrap`) on phones.

**Done when** every Settings tab is reachable and fully readable at 360px, and Close and Save never scroll out of
view.

### 4.4 Panels on phones: run settings, session panel, sidebar (P1: item 5)

**Change**
- At l.2801: on `matchMedia("(max-width: 780px)")`, always start with `no-settings`. Use the stored preference only
  above 780px. When the panel is opened on a phone, don't overwrite the stored desktop preference: keep a separate
  key, or don't store at all ≤780px.
- The panel is already near full-screen ≤600px. Make it truly full-screen:
  - `inset: 0`, no border radius;
  - its close button in a sticky header;
  - `padding-bottom: env(safe-area-inset-bottom)`.
- Sidebar: `padding-bottom: env(safe-area-inset-bottom)` on `.side-foot`. Optional: a horizontal swipe closes it,
  with `touch-action: pan-y` on the drawer and a `pointermove` threshold of 60px.

### 4.5 Composer, code-chat bar and terminal line (P0: item 3; P1: items 8, 13, 15)

**Change**
- Under `(pointer: coarse)`: `textarea, input:not([type=checkbox]):not([type=radio]), select { font-size: 16px }`.
  Keep the 15px look on desktop.
- `.cc-composer .bar` (code-chat): ≤600px `flex-wrap: wrap`.
  - The status text (`.cc-status` / the "The session is stopped" span) goes on its own full-width line
    (`order: -1; flex-basis: 100%`).
  - Esc / Terminal / Reasoning become icon buttons with labels in `title` / `aria-label`.
  - The send button is `flex: none` and always last on the first line.
- The composer note (`.composer-note`): ≤600px a single short line ("Temporary chat · history stays on this computer")
  with the full sentence in `title`, or shown only on the new-chat page.
- Keyboard:
  - add `interactive-widget=resizes-content` to the viewport meta (Chrome Android then shrinks `dvh` with the
    keyboard);
  - for iOS Safari, a `visualViewport` `resize`/`scroll` listener sets `--kb: <window.innerHeight -
    visualViewport.height>px` on `<html>`;
  - `#app` uses `height: calc(100dvh - var(--kb, 0px))` while an input is focused.
  - The terminal re-fits (the `FitAddon` call in `mountTerminal`, `code.js` ~l.1117) on the same event, so xterm's rows
    shrink instead of hiding under the keyboard.
- Safe area: `.composer` and `.cc-composer` get `padding-bottom: max(14px, env(safe-area-inset-bottom))`.

**Done when**
- At 360px the code-chat send button is on screen with the session stopped, running, or asking a question.
- Tapping the composer on iOS doesn't zoom.
- With the keyboard open, the composer sits directly above it on iOS Safari and Chrome Android. Check on a real
  device; emulation doesn't show it.

### 4.6 Back gesture and Esc (P1: item 16)

**Change**
- When a layer opens (sidebar drawer, settings panel ≤780px, sheet, dialog, reader), push a history entry
  (`history.pushState({layer: id}, "")`). On `popstate`, close the topmost layer instead of navigating.
- Closing a layer by its own button calls `history.back()` if it pushed an entry. Keep this consistent with
  `route()`'s hash navigation: layers must not change `location.hash`.
- Esc already closes most layers on desktop. Route it through the same "close topmost" function, so both inputs
  behave alike.

**Done when** the Android back gesture closes, in order, a sheet, then the panel, then the sidebar, and only then
leaves the chat. Desktop Esc behaves as before.

### 4.7 Lists and tables as cards on phones (P1: item 7)

**Change**
- A CSS-only "stacked table" ≤600px for `table.list`, `.accounts-table`, `.input-log`, and the guard log table:
  - `thead` hidden;
  - each `tr` a card (`display: grid`);
  - each `td` a row, `td::before { content: attr(data-label) }` as its label.
- That needs `data-label` on each `td`. Add it where tables are built:
  - `sessionTable` (`code.js` ~l.593) and `prTable` (~l.1430);
  - `accountsPanel` (~l.397);
  - `inputLog` (~l.1040), `guardLog` (~l.1068);
  - the repos list (`viewRepos` ~l.1209, `viewRepo` ~l.1253);
  - the usage table (`app.js`; it already scrolls sideways, which is acceptable for numbers, so this one may stay).
- Row actions (`td.row-actions`) become a full-width right-aligned button row in the card.
- Whole-row click targets (`tr { onclick }` in `sessionTable` / `prTable`) keep working; the card gets `cursor:
  pointer` and a pressed state.

**Done when** the project, repositories, pull requests and accounts pages fit 360px with no sideways scrolling, and
every row action is tappable.

### 4.8 Touch details (P1: items 9, 10, 11)

**Change**
- `@media (hover: none)`: `.turn.user .actions { opacity: 1 }`. Grep `app.css` for every `:hover` that changes
  `opacity`, `visibility` or `display`, and make each visible under `(hover: none)`. `.project-item .small-icon` already
  is.
- `@media (pointer: coarse)`:
  - `button.icon { min-width: 44px; min-height: 44px }`;
  - `.mode-seg button, .seg button, .pane-seg button, .chip, button.small { min-height: 40px }`;
  - list rows (`.chat-item`, `.nav-item`, `.project-item`) `min-height: 44px`.
  - Watch the top bar's budget at 360px: with 4.1 there are at most five primary controls, 5×44 = 220px, which
    leaves 140px for the title.
- The rail ≤600px: keep it, at 20px wide, and give the message column a matching right padding (today
  `#messages { padding: 8px 28px 32px 14px }` ≤780px; make the right padding follow the rail's width). Its preview
  bubble must stay on screen: `.rail-preview { max-width: calc(100vw - 48px) }`.
- Optional: up/down "jump to turn" buttons in the "⋯" menu of a chat, as the touch equivalent of Alt+↑/↓.

### 4.9 Safe areas and viewport (P1: item 12)

**Change**
- `<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover,
  interactive-widget=resizes-content">` in `ui/index.html` and `ui/login.html`.
- Padding with `env(safe-area-inset-left/right/top/bottom)`:
  - `#topbar` (top, left, right);
  - composers (bottom);
  - the sidebar (top, bottom, left);
  - sheets and dialogs (bottom).
  - `#toasts { bottom: calc(20px + env(safe-area-inset-bottom)) }`.
- Optional, small: `<meta name="apple-mobile-web-app-capable" content="yes">` and a web manifest with the existing
  icon, so "Add to Home Screen" opens full-screen. Needs `manifest.json` served under `static/`, with relative URLs
  like everything else.

### 4.10 Landscape, tablets and the desktop bug (P2: items 17–20)

- Landscape phones: compact top bar (4.1). `.composer textarea { max-height: 30dvh }` under `(max-height: 500px)`.
  Hide `.composer-note`.
- Tablets: run the checks at 768, 820, 1024 and 1180. Fix what shows up. The likely issue is the settings overlay
  over the persistent sidebar between 781 and 1180px; it's fine to let it cover the sidebar there.
- `#scene`: `overflow: clip` on its container.
- Desktop: clip the hidden `#settings` (`#app.no-settings #settings { overflow: hidden }`, or `width: 0`), so
  `scrollWidth` equals the viewport at 1280 with the panel hidden.

---

## 5. Parity table (the contract)

"Phone" says where each action lives ≤600px after this work. Every row must hold; the test in section 6 checks the
ones marked ✓auto.

| Desktop action | Desktop place | Phone place | |
|---|---|---|---|
| New chat | sidebar button, Alt+N | sidebar (drawer) | ✓auto |
| Chat / Code mode | sidebar switch | sidebar (drawer) | ✓auto |
| Search chats/sessions | sidebar, Ctrl+K | sidebar (drawer) | ✓auto |
| Open a chat / batch / session / project | sidebar | sidebar (drawer) | ✓auto |
| Import batch, Usage, Settings, Theme, Diagnostics | sidebar footer | sidebar footer (safe-area padded) | ✓auto |
| Rename chat | click title | tap title | ✓auto |
| Run settings | model chip, `tune` | `tune` (primary) | ✓auto |
| Status, queue, pause, account switch | status pill | status lamp → sheet | ✓auto |
| Show the chat's tab | top bar | "⋯" | ✓auto |
| Copy conversation as Markdown | top bar | "⋯" | ✓auto |
| Delete chat | top bar | "⋯" | ✓auto |
| Attach (upload / recent) | composer | composer → sheet | ✓auto |
| Send / stop | composer | composer | ✓auto |
| Copy / edit / fork your message | hover actions | always-visible actions | ✓auto |
| Copy / regenerate / fork / reader / retry / cancel an answer | actions row | actions row | ✓auto |
| Jump between turns | rail, Alt+↑/↓ | rail (and "⋯" up/down, optional) | |
| Reader: margins | drag handles | n/a (fixed margins on phones by design) | |
| Settings tabs (Tools, Runner, Accounts, Code, UI) | dialog tabs | full-screen dialog, scrollable tabs | ✓auto |
| Code: pane chat/terminal, start/stop | top bar | top bar (primary) | ✓auto |
| Code: rename, delete, input log, guard log, warnings | top bar / panel | "⋯" / panel | ✓auto |
| Code: session panel (agent, account, repos, alarms, runs with) | right column | full-screen panel via `tune` | ✓auto |
| Code: terminal keys (Esc, Tab, arrows, Ctrl+C, Enter, typed line) | keyboard | key bar + typed line (exists) | |
| Code: send to agent, Esc, reasoning toggle | code-chat bar | code-chat bar (wrapped) | ✓auto |
| Projects, repos, branches, PRs, merge/decline | pages | pages (tables as cards) | ✓auto |
| Colab | page | page | |
| Close any layer | Esc / ✕ | ✕ / back gesture / scrim tap | ✓auto (Esc and ✕) |

---

## 6. How to check it

### 6.1 Seeing it

The audit setup:

1. `nix build .#serve`.
2. Populate a scratch data folder with real chats through the e2e harness, which uses the mock AI Studio and headless
   Firefox:

   ```sh
   E2E_PORT=8899 ONLY="continuation,run settings,structured,attachments,regenerate,output files,skills,usage statistics,function calls,batch import" \
     tests/run-e2e.sh        # prints "logs: /tmp/tmp.XXXX"; the data is in its data/
   ```

   The batch scenario needs `openssl` on PATH.
3. Copy that `data/`, and run `jardin-serve` on it from the checkout (so `ui/` is live):

   ```sh
   PORT=8898 JARDIN_DATA=/tmp/jm/data JARDIN_TOOLS=/tmp/jm/tools jardin-serve
   ```

4. A code session to look at: a project, a repository, and a pi account made from a folder with a fake key. pi then
   starts in its sandbox and exits; the stopped state is enough for layout.

   ```sh
   KEY=$(sed 's/.*key=//' /tmp/jm/data/signin-url)
   A() { curl -s -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" "$@"; }
   A -X POST localhost:8898/api/code/projects -d '{"name":"demo","description":"A demo project","repos":[]}'
   git init -q -b main /tmp/jm/data/projects/demo/site
   git -C /tmp/jm/data/projects/demo/site -c user.name=t -c user.email=t@e commit -q --allow-empty -m init
   git -C /tmp/jm/data/projects/demo/site remote add origin https://github.com/example/site.git
   mkdir -p /tmp/jm/pi-src
   echo '{"openai":{"type":"api_key","key":"sk-test"}}' > /tmp/jm/pi-src/auth.json
   echo '{"defaultProvider":"openai","defaultModel":"gpt-5"}' > /tmp/jm/pi-src/settings.json
   A -X POST localhost:8898/api/code/accounts/import -d '{"folder":"/tmp/jm/pi-src","kind":"pi","label":"test"}'
   A -X POST localhost:8898/api/code/sessions -d '{"title":"Fix the login page on phones","project":"demo","agent":"pi","start":true,"cols":60,"rows":30,"repos":[{"name":"site"}]}'
   ```

5. Screenshots with Playwright (Chromium, `is_mobile`, `has_touch`, DPR 2) at 360×780, 390×844, 844×390, 768×1024
   and 1280×800, of every view.
   - Views: new, sidebar open, chats (plain, file card, function calls, JSON), run settings, status, attach, reader,
     usage, each Settings tab, diagnostics, code home and sidebar, session (terminal, chat, panel), project, repos,
     repo, PRs, PR, Colab, batch.
   - Chromium in a Nix shell needs a `FONTCONFIG_FILE` (`pkgs.makeFontsConf`), or it renders blank text.

Keep the desktop (1280×800) screenshots from *before* the work and diff them against *after*. Any change there needs
a reason.

### 6.2 `tests/test_mobile.js` (new; in the style of `tests/test_scroll.js`)

Node + Playwright Chromium, as `test_scroll.js` does. It starts `jardin-serve` on a throwaway data folder with
`JARDIN_UI` pointing at this checkout's `ui/`, seeds what it needs through the API, and for each viewport (360×780,
390×844, 844×390 with `isMobile`/`hasTouch`; 1280×800 without):

1. **No sideways overflow**: `document.documentElement.scrollWidth <= innerWidth`, on every view.
2. **Parity**: for each ✓auto row of section 5, the action is either visible, inside the viewport and hit-testable
   (`document.elementFromPoint` at its centre returns it or a descendant), or found in the "⋯" menu after opening it.
   - Find actions by `aria-label`/`title`, not by CSS class, so the test describes behaviour.
   - Clicking it opens what it opens on desktop (the panel, the sheet, the dialog).
3. **Touch targets** (coarse viewports only): every visible `button, a, [role=button], input, select, textarea` is at
   least 40×40. Allowlist the exceptions with a reason.
4. **Inputs** (coarse only): computed `font-size` ≥ 16px.
5. **Layers close**: each sheet, dialog and panel closes by its ✕, by Esc, and by `history.back()` (4.6).

Hook it up next to the other UI tests in the README's test list.

### 6.3 On a device

Emulation does not show the iOS keyboard, safe areas or the zoom-on-focus behaviour. Before calling it done, check
on one iPhone (Safari) and one Android phone (Chrome):
- the composer above the keyboard;
- no zoom when tapping an input;
- the home-indicator spacing;
- the back gesture;
- a long code-session terminal with the key bar.

---

## 7. Order and size

| Step | Items | Rough size |
|---|---|---|
| 1 | 4.1 top bars, 4.9 viewport meta and safe-area variables | ½–1 day |
| 2 | 4.2 sheets, `pointerdown` | ½ day |
| 3 | 4.5 composers and keyboard | ½–1 day (device testing) |
| 4 | 4.3 dialogs, 4.4 panels | ½ day |
| 5 | 4.7 tables as cards | ½ day |
| 6 | 4.8 touch details, 4.6 back gesture | ½–1 day |
| 7 | 4.10 landscape, tablets, desktop bug | ¼ day |
| 8 | 6.2 `tests/test_mobile.js`; write it at step 1 and grow it with each step | ongoing |

Commit per step, each with its screenshots before and after at 390 and 1280.

## 8. Things to keep in mind

- **Relative URLs.** Since `serve-under-a-path`, every URL in the UI is relative to the page (`api/…`, `static/…`,
  `wsUrl("ws/…")`). New code must keep that, including `manifest.json` and any icon links. nixbox serves the UI at
  `/studio/`, behind a Content-Security-Policy:
  - only Jardin's own script files run, and its inline scripts by hash, so new inline `<script>` blocks in
    `index.html` need nothing special; the proxy hashes them;
  - inline event-handler *attributes* (`onclick="…"` in HTML strings) would be blocked. Use `addEventListener` / the
    `h()` helper's function props, as the code already does;
  - `connect-src 'self'`, `img-src 'self' data: blob:`.
- **Don't sniff the user agent.** Use media queries (`max-width`, `pointer`, `hover`).
- **`h()`** (`app.js` l.7) is the only DOM builder. Its `html` prop is used only for trusted output (`MD.render`,
  icons). Keep it that way in new menus and sheets: labels are text.
- **The terminal's input provenance.** Jardin records every input to an agent from the terminal WebSocket (crates
  `provenance`). The touch key bar and the typed line already send through that same socket. Any new touch input
  (for example, a modifier latch for Ctrl/Alt) must also go through `C.ws.send` in `code.js`. It must never call the
  HTTP API to type for the user.
