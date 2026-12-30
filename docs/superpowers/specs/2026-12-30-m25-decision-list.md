# Decisions that desktop and web make separately

Belongs to `2026-12-30-m25-one-interface-design.md` and M11-8. Read at `ab943399` (2026-12-30); line numbers are of that
commit. A row goes when its decision is made once, in the commit that does it. Rows 20 to 40 are mostly input and session
(M11-8), the rest interface (M25, M26). The last column is a proposal.

Here D means crates/oxnote-desktop/src, W means crates/oxnote-web/src, J means web.
A = D/app.rs, V = W/viewer.rs, M = J/main.js. Other Rust names omit .rs. A193 means line 193 of A.
Each row names a decision family with its call sites. Count a decision once even if three files express it.
This is a static audit of the interactive app, excluding CLI, automation and tests as implementations.
Rows describe independent choices, including cases with different answers. The destination column is a proposal.
In mixed rows leave system observations and effects in the host and move the rule acting on them.

| # | Repeated decision | Desktop | Browser | Single owner |
|---|---|---|---|---|
| 1 | Command order, grouping, button visibility, action, hint and keyboard association | A4319, D/app/chrome:519 | J/index.html:99, M570,1919,2807 | UI command registry |
| 2 | Seven tools, order, ids, representation of Hand, temporary and selected state | A193,1981,4275,4510 | V75,1382, M1775,1855, J/index.html:119 | UI tool descriptors and generated numeric codes |
| 3 | Which pen controls appear, swatch selection, width sample geometry (3.78×clamped vs piecewise 4× or +3) | A4378, D/app/chrome:349 | V1646, M1788, J/shell.js:20 | UI pen strip |
| 4 | Pressure options, checked item, response change and focus | A3145,3265,3435 | V1664,1688, J/settings.js:139 | UI settings model |
| 5 | Theme and dock schema, defaults, validation, switching (desktop light bool vs browser system choice) | D/settings:14, D/app/chrome:750 | J/index.html:19–39, J/settings.js:247,275 | Shared preferences, generate pre-wasm defaults |
| 6 | Palette, spacing, control dimensions, selected, hover, pressed, disabled states | D/app/chrome:195,296,359 | J/shell.css:6,50,117 | One typed theme and state table |
| 7 | Static path data and icon mapping for tools, navigation and commands | D/app/chrome:257 | J/icons.js:1, J/index.html:99 | One icon manifest |
| 8 | Motion numbers copied from editor/motion, transition phases, interruption, suppression during input | D/app/glyph:81,184, D/app/card:98 | J/icons.js:52,125, J/menu.js:134, J/shell.css:923 | Generate keyframes and motion constants, retain native clocks |
| 9 | Tooltip targets, capitalization, shortcut chips, busy suppression, dismissal | D/app/hints:115,153,180 | J/hints.js:35,54,108,138, J/keys.js:21 | UI hint descriptors, keep host truncation probe |
| 10 | Narrow layout and overflow policy (820/1140 desktop vs 42/60/70 rem web), dock adaptation | A4286,4500,4584,4914, D/app/chrome:214 | J/shell.css:869–923, J/shell.js:37,421 | UI layout |
| 11 | Pane exclusivity, reopening, overlay anchors, outside press/release, Escape and focus return | A3092–3255, D/app/card:75,191 | J/shell.js:37–72, J/modal.js:21–54, J/menu.js:33,207,306, M786 | UI overlay stack |
| 12 | Sync and touch card presentation, enablement inputs, activation and action dispatch | D/app/card:293,380, A3047 | W/said:157,258, V1214,1299, M707,797,827,2504 | UI card, keep shared editor/menus ordering |
| 13 | Language preference lookup and fallback, relabeling on change | i18n/lib:31, D/language:4, A3357,3413 | J/lang.js:13,45,67, M2460,2526 | i18n resolution, generated bootstrap lookup before wasm |
| 14 | Notices, deduplication, retention, dismissal and ordering (newest plus count vs per-topic and 4 s results) | D/app/messages:89,113, A3277 | J/notices.js:5,19,28,49,54, M37 | UI notice queue keyed by event and object, independent of translation |
| 15 | Flatten index to rows, hierarchy, page order, fallback title | D/tree:23,38 | W/notebook:1037,1052,1066, J/tree.js:59 | Shared outline indexed by stable id |
| 16 | Collapse, rebuild, keeping cursor and selection through refresh, reveal | D/tree:122,138,144, A3841 | J/tree.js:112,175,288,518,549, M918 | Outline state |
| 17 | Parent, child, arrows, Space, Enter, click vs disclosure, focus after activation | A4717,4788 | J/tree.js:701,716,735 | Outline actions |
| 18 | Visible row data, depth indent, selected style, disclosure, clipping and reveal | A4768,4788, D/app/chrome:656 | J/tree.js:364,433,537 | UI row and visible range, retain optimized scrolling |
| 19 | Focus scope, key priority, default control handling and repeats during modal, list and text editing | A4994–5115 | J/keys.js:52, M2835–2908 | UI focus path and command dispatch |
| 20 | Temporary tool activation, capture, return timing relative to active box or drag and blur | A1785–1845,2133 | V1322–1371,2603–2639, M2557 | Editor tool session over ToolKeys |
| 21 | Mouse, pen and finger press context, Space override, takeover, release, cancellation, palm retraction effects | A2025–2159,2450,2650, D/pen:444,630 | V1781,1810–1910,2535, M2633–2721 | Editor input session over InputRouter |
| 22 | Pen with Text, finger tap vs gesture, selection drag, erase exception | A2254–2339,2467–2499 | V2669,2729,3439 | Editor pointer-to-text dispatch |
| 23 | Hover eligibility for tool, mouse modifiers, busy state, focus loss and fallback | D/hover:31,243, A2008,2650 | V1744,2497, M2585–2630 | Editor eligibility, canvas pacing, host cursor API |
| 24 | Ctrl zoom, Shift horizontal scroll, 40 px lines, wheel vs pinch and interruption, touch release | A2159–2247, D/app/gestures:36 | V1863–1935,2444, M2737 | Navigator on normalized wheel events, keep source-specific inference |
| 25 | Fit width, margin, cap and empty-page behavior | D/view:8–21, A908 | V58,2364, canvas/view:73 | One Navigator operation |
| 26 | Text Enter, delete, arrows, Shift extension, Escape, formatting, repeat policy | A2677 | W/keys:25, V2085, M1947 | Editor text commands |
| 27 | Click opens then hits text, vertical caret uses +1.5 or −0.5 line heights | A2254,2749 | V3439,3450 | Shared editor and canvas coordinator |
| 28 | Clipboard ordering, flushing, selection target, blur and text idle tick | A2677,2771 | V2227–2302, M1960 | Coordinator with platform clipboard and composition effects |
| 29 | Queue repeats, cancellation, when to flush, undo/redo, layout barriers and mapping command results | A1521,1550,4994,5628–5741 | V2054,2145,3296,3807–3923 | Common CommandHost implementation over editor/queue |
| 30 | Gesture start, tool settings, sample conversion to page, hold wakeup and PDF line requests | D/rest:37, A1327,2333–2411,2792 | V1501,2526,2660–2777, M1907 | Editor session, hosts schedule wake and supply samples |
| 31 | Wet stroke, lasso, selection with 3 pt outset and drag, dark 1.2 pt caret | A5571,5602 | V3469,3509 | Shared overlay builder beside canvas |
| 32 | Text relayout, lifting and dropping selection, applying editor deltas or preparing again | A1683,1720 | V3327,3367 | Coordinator with host-specific jobs |
| 33 | File insert destination, stale results, PDF signature vs image, 24 pt offset, 80% width | A2817–2911 | M1661, V2187, W/notebook:799 | Coordinator with destination generation and shared sizing |
| 34 | Open/load supersession, first page, page switch, settling edits, blank or deleted page | D/load:106,169, A625–815,3830 | M545,918,1395, V1010–1105,3035 | Session lifecycle, retain filesystem and async executors |
| 35 | Edit refusal, paused writes, dropped work, retry and when feedback clears | A1358,1641–1676,3819 | M1033–1165, V2515 | Shared session effects using store status |
| 36 | Dirty and inking signals to write tracker, polling, panel summary, seen conflicts and retry | A2913–3055, D/sync_panel:13 | V1185–1299, M590–786 | Shared sync presentation, host persists acknowledgements |
| 37 | Unsaved work at risk on replace or close, save again, discard consent | A3860–3974, D/consent | M1326–1395,2189, V2316 | Shared consent state, allow browser unload restrictions |
| 38 | Applying settings, change detection, first pen and touch persistence, reread and merge | A1854,2631,3365, D/settings:55 | V1595–1737, W/settings:14, M2421–2504 | Shared preferences transaction with storage effects |
| 39 | Work priority while interacting, readiness, idle hit and placement work and redraw triggers | A941,1100,1874–1966 | M212–277,355, V1132–1176,2393 | Shared eligibility, leave measured budgets and scheduling local |
| 40 | Missing image and PDF work, request retirement, held bytes and result delivery | A1163–1323, D/pdf_tiles:190 | V3190–3287,3678, W/tiles:118,182, M397–532 | Share request identity, stale-result and accounting invariants, keep transport separate |
| 41 | Context activation, 500 ms deadline, movement and cancellation, suppressing the ordinary click, menu key traversal | D/app/card:175–245 | J/menu.js:7,273,351–432 | UI menu input state, keep OS context events |
| 42 | Roles, selected vs pressed, accessible names, expanded state, alert and focus identity | A4299,4396,4531,4855, D/app/chrome:404,681 | J/index.html:99,119,152, M1795,1865,2516, J/tree.js:69,409 | UI semantics, translate to correct native state |
| 43 | Header date locale, time zone and fallback (Linux and macOS UTC fallback) | D/header_date:9,73 | V129 | One requested format and fallback, host formats |
| 44 | Error to localized message mapping, retry context and identity across language changes | A564,1358, D/load:83, D/app/messages:72 | W/said:28,73,107, M25–37,1064 | Typed failures, i18n plus UI notice model |
| 45 | Page identity in the header, title retained while the selected page is temporarily absent | A96, D/app/chrome:433 | J/tree.js:108–120, M560 | UI header model, leave OS window title binding local |
| 46 | Whether a manual save may animate after pending work, activity or failure | A3061, D/app/glyph:315 | M2311, J/icons.js:259 | Shared completion predicate using store allows_save_confirm |
