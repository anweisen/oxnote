// Everything around the canvas: the bars, the page list, the menus and what they do. `main.js` has the notebook.
import { LAYOUT } from "./pkg/values.js";
import { Around, PointerTargets } from "./pkg/oxnote_web.js";
import { focusedByKey, focusOn, focusPage, keysOf, moveFocus } from "./keys.js";
import { icon } from "./icons.js";
import { closeMenu, insets, menuInput, openMenu, renewMenu, swallow } from "./menu.js";
import { ask, askButtons, modalOpen } from "./modal.js";
import { notice, solved } from "./notices.js";
import { chooseDock, relabelSettings, settingsInput } from "./settings.js";
import {
  currentItem, focusTree, foldAll, itemOf, nameOf, openRow, paneShown, reindentTree, relabelTree, rename, reveal, sections, stuckItem, treeInput,
  pathOf, writeOpen,
} from "./tree.js";

/** @returns {any} */
const $ = (id) => document.getElementById(id);
const { t, lang } = window.oxLang;
const say = (text) => (typeof text === "function" ? text() : text);
const pane = $("pane");
// what the page can do, see `shell`
/** @type {ShellApp} */
let app;

export function preview(row) {
  const el = document.createElement("span");
  el.className = "sample";
  const color = row.colors.find((c) => c.on);
  const width = row.widths.find((w) => w.on);
  const stroke = document.createElement("span");
  stroke.append(icon("sample", color.css, width.mm > 1 ? width.mm + 3 : width.mm * 4));
  el.append(stroke, width.name);
  return el;
}

const narrow = matchMedia(LAYOUT.narrow);
// whether the list is open beside the page, kept while the window is too narrow or a panel needs its place
let beside = true;

// the list is open for a title alone: what had the focus before
let visit = null;

function navigation(open) {
  if (!narrow.matches) beside = open;
  showPane(open);
}

function showPane(open) {
  visit = null;
  pane.classList.remove("over");
  if (open === !pane.hidden) return;
  if (!open && pane.contains(document.activeElement)) moveFocus("closes", { opener: () => $("navigation") });
  paneShown(open);
  $("navigation").setAttribute("aria-expanded", open);
}

function visitPane() {
  if (!pane.hidden) return;
  const from = document.activeElement;
  showPane(true);
  pane.classList.add("over");
  visit = { from };
}

// `to`: what gets the focus
function leavePane(to = null) {
  if (!visit || to?.closest("#pane, #navigation, #menu, dialog")) return;
  const { from } = visit;
  visit = null;
  if (pane.contains(document.activeElement)) {
    if (to) document.activeElement.blur();
    else focusOn(from);
  }
  showPane(false);
}

const root = document.documentElement;
let ready = false;
/** @type {PointerTargets | null} */
let targets = null;
const touchTargets = () => targets?.touch() ?? matchMedia("(pointer: coarse)").matches;
/** @type {Set<number>} */
const downPointers = new Set();
// fingers that the browser scrolls with: no pointer event tells when they lift
/** @type {Set<number>} */
const scrolling = new Set();
let fingers = false;
let lastPointerBy = matchMedia("(pointer: coarse)").matches ? 2 : 0;
let settleTimer = 0;
let waitingClick = false;
const pointerBy = (type) => (type === "touch" ? 2 : type === "pen" ? 1 : 0);
const applyTouch = () => {
  if (!targets) return;
  root.dataset.touch = String(targets.touch());
  if (!$("sync").hidden) arrange();
};
const cancelSettle = () => {
  if (settleTimer) {
    window.clearTimeout(settleTimer);
    settleTimer = 0;
  }
  waitingClick = false;
};
const flushSettle = () => {
  cancelSettle();
  if (!targets || downPointers.size || !targets.pending()) return;
  if (targets.settle(false)) applyTouch();
};
/** @param {PointerEvent} e
 * @param {boolean} pressed */
const seePointer = (e, pressed) => {
  if (!e.pointerType) return;
  const by = pointerBy(e.pointerType);
  if (!targets) {
    lastPointerBy = by;
    return;
  }
  if (by === lastPointerBy && !targets.pending()) return;
  lastPointerBy = by;
  if (targets.see(by, pressed)) applyTouch();
};
/** @param {boolean} defer
 * @param {number} waitMs */
const settlePointer = (defer = false, waitMs = 0) => {
  if (!targets || downPointers.size || !targets.pending()) return;
  if (!defer) return flushSettle();
  // wait for a tap's own click before moving controls out from under it, also of a finger that slid a little
  cancelSettle();
  waitingClick = true;
  settleTimer = window.setTimeout(flushSettle, waitMs);
};
const paneWidth = () => parseFloat(root.style.getPropertyValue("--pane")) || undefined;

// asks the shared plan about the window as it is
function around(ask) {
  const now = new Around(pane.parentElement.clientWidth, innerHeight, parseFloat(getComputedStyle(root).fontSize) / 16,
    touchTargets(), root.dataset.dock === "top" ? 0 : $("dock").offsetWidth, $("stage").getBoundingClientRect().top + insets().bottom,
    beside, paneWidth(), !$("sync").hidden);
  try {
    return ask(now);
  } finally {
    now.free();
  }
}

// after the panel opened or closed, or the window has another size
export function arrange() {
  const panel = $("sync");
  if (panel.hidden) {
    if (!narrow.matches && !visit && pane.hidden === beside) showPane(beside);
    return;
  }
  const [place, list] = around((now) => [now.panel(), now.list()]);
  panel.dataset.place = place;
  if (narrow.matches) navigation(false);
  else if (!visit && pane.hidden === list) showPane(list);
}

export function layoutReady() {
  ready = true;
  targets = new PointerTargets(matchMedia("(pointer: coarse)").matches);
  lastPointerBy = targets.touch() ? 2 : 0;
}

// whether the open notebook takes edits, and why it does not now
let shownEditable = null;
export function showEditable(on, refusal = null) {
  const now = `${on} ${say(refusal)} ${lang()}`;
  if (now === shownEditable) return;
  shownEditable = now;
  const wasEditable = pane.classList.contains("editable");
  pane.classList.toggle("editable", on && !refusal);
  if (wasEditable !== pane.classList.contains("editable")) reindentTree();
  $("new-page").hidden = !on;
  $("new-page").setAttribute("aria-disabled", !!refusal);
  $("new-page").dataset.hint = say(refusal) ?? t.new_page;
  if (refusal) $("new-page").setAttribute("aria-description", say(refusal));
  else $("new-page").removeAttribute("aria-description");
  renewMenu();
}

// the question whether to delete a row: {id, back}
let asked = null;

// after the rows changed: what offers or asks something about one that is gone goes. `all`: another notebook is open,
// or no page is left
export function rowsChanged(all) {
  if (all) closeMenu();
  else renewMenu();
  if (asked && (all || !itemOf(asked.id))) asked.back();
}

// Pages, sections and groups. Each edit gives the new rows, or null after it was refused and said why

function edited(done, { open = null, edit = false } = {}) {
  if (!done) return null;
  if (open) app.openPage(itemOf(open).page);
  const item = itemOf(done.id);
  if (item) reveal(item);
  if (edit) rename(done.id, true);
  return done;
}

/** @param {TreeCommand} command */
const addPage = (command) => {
  const done = app.treeEdit(command);
  return edited(done, { open: done?.id, edit: true });
};

// next to the open page, so that nobody has to look for a place; without one at the end of the first section
export function newPage() {
  const at = currentItem();
  if (at) return addPage({ do: "new_page", after: at.id });
  const section = sections()[0]?.id
    ?? app.treeEdit({ do: "new_section", parent: null, after: null, name: t.new_section })?.id;
  return section && addPage({ do: "new_page", section });
}

export function newSubpage() {
  const at = currentItem();
  return at ? addPage({ do: "new_subpage", of: at.id }) : newPage();
}

const add = (item) =>
  addPage(item.kind === "page" ? { do: "new_subpage", of: item.id } : { do: "new_page", section: item.id });
const newSection = (parent, after = null) =>
  edited(app.treeEdit({ do: "new_section", parent, after, name: t.new_section }), { edit: true });
const newGroup = (parent) =>
  edited(app.treeEdit({ do: "new_group", parent, name: t.new_group }), { edit: true });

async function remove(item, changed = false) {
  if (!app.editable() || app.refused()) return;
  const facts = app.treeFacts(item.id);
  if (!facts) return;
  // the page itself is one of them
  const pages = item.kind === "page" ? facts.pages - 1 : facts.pages;
  const sections = facts.sections - /** @type {any} */ (item.kind === "section");
  const { strokes } = facts;
  const goes = () => {
    const [a, b, c] = [
      sections > 0 && t.section_count(sections),
      pages > 0 && (item.kind === "page" ? t.subpage_count : t.page_count)(pages),
      strokes > 0 && t.stroke_count(strokes),
    ].filter(Boolean);
    if (!a) return "";
    const all = c ? t.delete_with_three({ a, b, c }) : b ? t.delete_with_two({ a, b }) : t.delete_with_one(a);
    return all.replace(/^./, (first) => first.toUpperCase());
  };
  const mine = { id: item.id };
  // asked each time: that of a page without a title is in the language
  const name = () => nameOf(itemOf(item.id) ?? item);
  const text = () => [changed && t.delete_changed, goes(), t.delete_forever].filter(Boolean).join(" ");
  const answer = ask(() => t.delete_title(name()), text, () => t.delete,
    { withdrawn: (back) => (mine.back = back) });
  asked = mine;
  const yes = (await answer) === "yes";
  if (asked === mine) asked = null;
  if (!yes) return;
  const done = app.treeEdit({ do: "delete", id: item.id, expect: facts.revision });
  if (done === "changed") return remove(item, true);
  edited(done);
  focusTree();
}

const folds = () => [
  { label: t.expand_all, icon: "expand", run: () => foldAll(false) },
  { label: t.collapse_all, icon: "collapse", run: () => foldAll(true) },
];

// a command that waits for the right to write
const paused = (item) => ({ ...item, off: true, why: t.edits_paused, reason: say(app.refusal()) });
const adding = (item) => (app.refusal() ? paused(item) : item);

const edit = (item) => app.editable() && !app.refused() && rename(item.id);

function rowMenu(item) {
  const page = item.kind === "page";
  // its place among the pages may be another one by then
  const show = () => {
    const page = itemOf(item.id)?.page ?? null;
    if (page !== null) app.openPage(page);
  };
  const open = { label: t.open, icon: "file", off: item.away, run: show };
  if (!app.editable()) return [page && open, "-", ...folds()];
  if (app.refusal()) {
    return [
      page && open,
      "-",
      paused({ label: page ? t.new_page_below : item.kind === "section" ? t.new_page : t.new_section, icon: "plus" }), // i18n-ok: item kind
      paused({ label: t.rename, icon: "rename" }),
      paused({ label: t.delete_more, icon: "trash" }),
      "-",
      ...folds(),
    ];
  }
  const del = [
    "-",
    { label: t.rename, icon: "rename", action: "RenameEntry", run: () => edit(item) },
    ...(page ? [
      { label: t.indent, icon: "indent", off: item.place === 1, why: t.first_page_here,
        run: () => edited(app.treeEdit({ do: "indent", id: item.id })) },
      { label: t.outdent, icon: "outdent", off: item.parent.kind !== "page", why: t.top_level,
        run: () => edited(app.treeEdit({ do: "outdent", id: item.id })) },
    ] : []),
    "-",
    { label: t.delete_more, icon: "trash", action: "DeleteEntry", danger: true, run: () => remove(item) },
  ];
  if (page) {
    return [
      { label: t.new_page_below, icon: "plus", run: () => addPage({ do: "new_page", after: item.id }) },
      { label: t.new_subpage, icon: "subpage", run: () => add(item) },
      ...del,
    ];
  }
  if (item.kind === "section") {
    const parent = item.parent.id ?? null;
    return [
      { label: t.new_page, icon: "plus", run: () => add(item) },
      { label: t.new_section_below, icon: "section", run: () => newSection(parent, item.id) },
      ...del,
    ];
  }
  return [
    { label: t.new_section, icon: "section", run: () => newSection(item.id) },
    { label: t.new_group, icon: "group", run: () => newGroup(item.id) },
    ...del,
  ];
}

const newPageItem = () => ({ label: t.new_page, icon: "plus", action: "NewPage", run: newPage });

const treeMenu = () => [
  ...(app.editable() ? [
    adding(newPageItem()),
    adding({ label: t.new_section, icon: "section", run: () => newSection(null) }),
    adding({ label: t.new_group, icon: "group", run: () => newGroup(null) }),
    "-",
  ] : []),
  ...folds(),
];

const tools = ["hand", "pen", "pencil", "marker", "eraser", "lasso", "text"];

function pageMenu() {
  if (!app.open()) return [];
  if (!app.page()) return app.editable() ? [adding(newPageItem())] : [];
  const { editable, selection, undo, redo } = app.canvas();
  return [
    { icons: tools.map((name) =>
      ({ label: t[`tool_${name}`], icon: name, on: app.tool() === name,
        action: $(`t-${name}`).dataset.action, run: () => app.setTool(name) })) },
    "-",
    ...(editable ? [
      { label: t.cmd_undo, icon: "undo", action: "Undo", off: !undo, run: () => $("undo").click() },
      { label: t.cmd_redo, icon: "redo", action: "Redo", off: !redo, run: () => $("redo").click() },
      "-",
      adding(newPageItem()),
      { label: t.insert_image, icon: "insert", run: () => $("insert-file").click() },
    ] : []),
    { label: t.cmd_fit_width, icon: "fit", action: "FitWidth", run: () => $("fit").click() },
    "-",
    selection && { label: t.delete_selection, icon: "trash", action: "DeleteSelection", danger: true, run: app.deleteSelection },
  ];
}

// What the bar has no room for: the style sheet hides it, by the widths of the shared plan
const moreMenu = () => [...document.querySelectorAll("[data-icon]")]
  .filter((el) => el.closest(".commands") && !el.getClientRects().length)
  .map((el) => ({
    label: el.textContent.trim() || el.dataset.hint,
    icon: el.dataset.icon,
    action: el.dataset.action,
    off: el.matches(':disabled, [aria-disabled="true"]'),
    run: () => el.click(),
  }));
const openMore = (keyboard) =>
  openMenu(moreMenu(), { anchor: $("more"), label: t.more, keyboard, renew: () => openMore(keyboard) });

const pasteRefused = () => notice(() => t.paste_refused(keysOf("Paste").text), { about: "clipboard" });

// what is in the clipboard as text, null (and says so) if the browser does not give it
async function clipboard() {
  try {
    return await navigator.clipboard.readText();
  } catch {
    pasteRefused();
    return null;
  }
}

const dropped = (what) => notice(what, { about: "clipboard" });

const textItems = ({ selected, any = true, edits = true, cut, copy, paste, all }) => [
  { label: t.cut, icon: "cut", action: "Cut", off: !selected || !edits, run: cut },
  { label: t.copy, icon: "copy", action: "Copy", off: !selected, run: copy },
  { label: t.paste, icon: "paste", action: "Paste", off: !edits, run: paste },
  "-",
  { label: t.select_all, icon: "all", action: "SelectAll", off: !any, run: all },
];

// how often something was typed into a field
let inputs = 0;

// commands of the browser, so that its undo knows them
function fieldMenu(field) {
  const now = () => [field.value, inputs, field.selectionStart, field.selectionEnd].join("\n");
  const [then, start, end] = [now(), field.selectionStart, field.selectionEnd];
  // false (and says so) if somebody typed or moved the caret since
  const back = (what) => {
    if (!field.isConnected || now() !== then) return dropped(what), false;
    field.focus();
    field.setSelectionRange(start, end);
    return true;
  };
  return textItems({
    selected: start !== end,
    any: field.value.length > 0,
    cut: () => back(() => t.not_cut) && document.execCommand("cut"),
    copy: () => back(() => t.not_copied) && document.execCommand("copy"),
    paste: async () => {
      const paste = await clipboard();
      if (paste === null || !back(() => t.not_pasted)) return;
      document.execCommand("insertText", false, paste.replace(/[\r\n]+/g, " "));
    },
    all: () => (field.focus(), field.select()),
  });
}

// the open text box on the page
function boxMenu() {
  const target = app.boxTarget();
  return textItems({
    selected: !!app.boxText(),
    edits: app.boxEdits(),
    cut: async () => {
      const at = target ?? app.boxTarget();
      if (at && (await app.copy(app.boxText())) && !app.boxCut(at)) dropped(() => t.not_cut);
    },
    copy: () => app.copy(app.boxText()),
    paste: async () => {
      const at = target ?? app.boxTarget();
      const text = at && (await clipboard());
      if (text && !app.boxPaste(text, at)) dropped(() => t.not_pasted);
    },
    all: app.boxSelectAll,
  });
}

const dockMenu = () => [
  ...[["top", t.tools_top], ["left", t.tools_left], ["right", t.tools_right]].map(([side, label]) => ({
    label,
    on: document.documentElement.dataset.dock === side,
    run: () => chooseDock(side),
  })),
  "-",
  { label: t.writing_settings, icon: "gear", run: () => app.openSettings("writing") },
];

function barMenu() {
  const at = currentItem();
  return [
    ...(at && app.editable() ? [
      adding(newPageItem()),
      adding({ label: t.rename_page, icon: "rename", run: () => edit(at) }),
      "-",
    ] : []),
    { label: pane.hidden ? t.show_page_list : t.hide_page_list, icon: "rail", run: () => navigation(pane.hidden) },
    { label: t.settings_more, icon: "gear", action: "Settings", run: () => app.openSettings() },
  ];
}

function menuFor(target, at) {
  const nb = app.notebook();
  // the word under a right button; a finger that is held has picked it already
  if (target.closest("#stage") && !at.keyboard && !at.picked) app.pickText(at.x, at.y, false);
  const field = target.closest("input:is([type=text]), #text-input");
  const fullName = (item) => [pathOf(item), item.name].filter(Boolean).join(" / ");
  /** @param {Function} label
   * @param {Function} itemsOf
   * @param {{onClose?: Function, name?: () => string}} [options] */
  const keep = (label, itemsOf, { onClose, name } = {}) => {
    const go = () => {
      const items = itemsOf();
      if (items) openMenu(items, { ...at, label: label(), name: name?.(), onClose, renew: go });
    };
    go();
  };
  if (field?.id === "text-input" || (target.closest("#stage") && app.typing())) {
    const bt = app.boxTarget();
    return keep(() => t.text_box, () => (app.notebook() === nb && app.typing() && app.boxTarget() === bt ? boxMenu() : null));
  }
  if (field) return keep(() => t.tool_text, () => (field.isConnected ? fieldMenu(field) : null));
  const text = String(getSelection());
  if (text && getSelection().containsNode(target, true)) {
    const copyItems = () => [{ label: t.copy, icon: "copy", action: "Copy", run: () => app.copy(text) }];
    return keep(() => t.tool_text, () => (app.notebook() === nb && String(getSelection()) === text ? copyItems() : null));
  }
  if (modalOpen()) return;
  const row = target.closest(".entry");
  if (row) {
    const { id } = row.item;
    row.classList.add("target");
    return keep(() => (itemOf(id) ?? row.item)?.name, () => {
      const item = app.notebook() === nb && row.isConnected && row.item?.id === id ? itemOf(id) : null;
      return item && rowMenu(item);
    }, { onClose: () => row.classList.remove("target"), name: () => fullName(row.item) });
  }
  const nbRow = target.closest("#notebook");
  if (nbRow) {
    nbRow.classList.add("target");
    return keep(() => t.notebook, () => (app.notebook() === nb && !nbRow.hidden ? treeMenu() : null),
      { onClose: () => nbRow.classList.remove("target"), name: () => nbRow.querySelector(".label").textContent });
  }
  if (target.closest("#here")) {
    const item = stuckItem();
    if (!item) return;
    const { id } = item;
    return keep(() => t.section, () => {
      const now = app.notebook() === nb && stuckItem()?.id === id ? itemOf(id) : null;
      return now && rowMenu(now);
    }, { name: () => fullName(stuckItem()) });
  }
  if (target.closest("#pane")) return keep(() => t.page_list, () => (app.notebook() === nb ? treeMenu() : null));
  if (target.closest("#sync-button")) return app.syncCard?.(at);
  if (target.closest("#touch")) return app.touchCard?.(at);
  if (target.closest("#dock")) return keep(() => t.tools, dockMenu);
  if (target.closest("header")) {
    const pid = currentItem()?.id ?? null;
    const title = () => currentItem()?.name ?? ($("identity").textContent !== "oxnote" ? $("identity").textContent : undefined);
    return keep(() => t.window, () => (app.notebook() === nb && (currentItem()?.id ?? null) === pid ? barMenu() : null),
      { name: title });
  }
  if (target.closest("#stage") || target === document.body) {
    const pid = app.pageId();
    return keep(() => t.page, () => (app.notebook() === nb && app.pageId() === pid ? pageMenu() : null));
  }
}

function resizePane() {
  const handle = $("resize");
  const set = (px) => {
    if (px) root.style.setProperty("--pane", `${px}px`);
    else root.style.removeProperty("--pane");
    handle.setAttribute("aria-valuenow", px ?? LAYOUT.listWidth);
  };
  const drag = (px) => ready && set(around((now) => now.dragged(px)));
  const store = () => {
    try {
      const px = paneWidth();
      if (px) localStorage.setItem("oxnote-pane", px);
      else localStorage.removeItem("oxnote-pane");
    } catch {}
  };
  handle.setAttribute("aria-valuemin", LAYOUT.listMin);
  handle.setAttribute("aria-valuemax", LAYOUT.listMax);
  set(paneWidth());
  let from = null;
  handle.onpointerdown = (e) => {
    if (e.button !== 0) return;
    from = { x: e.clientX, width: pane.offsetWidth };
    handle.setPointerCapture(e.pointerId);
    handle.classList.add("held");
    e.preventDefault();
  };
  handle.onpointermove = (e) => from && e.clientX !== from.x && drag(from.width + e.clientX - from.x);
  handle.onlostpointercapture = () => {
    from = null;
    handle.classList.remove("held");
    store();
  };
  handle.ondblclick = () => {
    set(undefined);
    store();
  };
  handle.onkeydown = (e) => {
    const by = { ArrowLeft: -16, ArrowRight: 16 }[e.key];
    if (!by) return;
    e.preventDefault();
    drag(pane.offsetWidth + by);
    store();
  };
}

// `actions`: what the page does with the notebook, see main.js
/** @param {ShellApp} actions */
export function shell(actions) {
  app = actions;
  /** @param {PointerEvent} e */
  const endPointer = (e) => {
    if (e.type === "pointercancel" && e.pointerType === "touch" && fingers) return void scrolling.add(e.pointerId);
    downPointers.delete(e.pointerId);
    settlePointer(e.type === "pointerup" && e.isTrusted, e.pointerType === "touch" ? 500 : 0);
  };
  /** @param {TouchEvent} e */
  const fingersUp = (e) => {
    if (e.touches.length) return;
    fingers = false;
    if (!scrolling.size) return;
    for (const id of scrolling) downPointers.delete(id);
    scrolling.clear();
    settlePointer();
  };
  window.addEventListener("pointerdown", (e) => {
    cancelSettle();
    downPointers.add(e.pointerId);
    seePointer(e, true);
  }, true);
  window.addEventListener("touchstart", (e) => {
    fingers = true;
    // on what was touched: a row that scrolled out of the list is in no window any more
    for (const type of ["touchend", "touchcancel"]) e.target.addEventListener(type, fingersUp, { passive: true });
  }, { capture: true, passive: true });
  window.addEventListener("pointerup", endPointer, true);
  window.addEventListener("pointercancel", endPointer, true);
  window.addEventListener("click", () => {
    if (waitingClick) queueMicrotask(flushSettle);
  }, true);
  window.addEventListener("blur", () => {
    if (downPointers.size || waitingClick) {
      downPointers.clear();
      scrolling.clear();
      flushSettle();
    }
  });
  for (const el of document.querySelectorAll("[data-icon]")) {
    el.prepend(icon(el.dataset.icon));
    if (el.dataset.hint && !el.textContent.trim()) el.setAttribute("aria-label", el.dataset.hint);
  }
  for (const label of document.querySelectorAll("header label")) {
    label.onkeydown = (e) => {
      if (e.ctrlKey || e.metaKey || e.altKey || e.isComposing) return;
      if (e.key !== "Enter" && !(e.key === " " && focusedByKey())) return;
      e.preventDefault();
      if (!e.repeat && !label.querySelector("input").disabled) label.click();
    };
  }
  menuInput({
    open: menuFor,
    mayHold: (e) => !e.target.closest("#stage") || app.mayHold(e.clientX, e.clientY),
    held: (e) => {
      if (!e.target.closest("#stage")) return null;
      // before its lift is told, which would be a tap of the text tool
      const picked = app.pickText(e.clientX, e.clientY, true);
      app.letGo(e.pointerId);
      return picked ? (e) => app.pickOn(e.clientX, e.clientY) : null;
    },
  });
  askButtons();
  settingsInput(app);
  treeInput({
    rename: (id, name) => app.treeEdit({ do: "rename", id, name }),
    edit,
    remove,
    add,
    chosen: () => {
      if (visit) return leavePane();
      if (!narrow.matches || pane.hidden) return;
      // first: a list that closes without a choice gives the focus to its button
      moveFocus("pageChosen");
      navigation(false);
    },
    show: visitPane,
    ended: (to) => {
      leavePane(to);
      app.named();
    },
    // `name` gives it: that of a page without a title is in the language
    lost: (name, typed) => notice(
      () => (typed === null ? t.name_deleted(name()) : t.name_deleted_lost({ name: name(), typed })),
      { problem: true, about: "rename" },
    ),
    missing: (name) => void notice(() => t.name_away(name()), { problem: true, about: "rename" }),
    found: () => solved("rename"),
  });
  window.addEventListener("input", () => inputs++, true);
  pane.addEventListener("focusout", (e) => {
    // to nothing: the row is being replaced, or the window is only away for a moment
    if (e.relatedTarget && e.target.isConnected && !e.target.closest(".editing")) leavePane(e.relatedTarget);
  });
  $("new-page").onclick = newPage;
  $("more").onclick = (e) => openMore(!e.detail);
  // beside the controls the browser would take the focus away from everything
  for (const bar of [document.querySelector("header"), $("dock")]) {
    bar.addEventListener("mousedown", (e) => {
      if (e.target.closest("button:enabled, label")) return;
      e.preventDefault();
      focusPage();
    });
  }
  // In Safari the page past the end of the window makes the document longer: what gets the focus or the keyboard scrolls
  // it. Set back while it still moves it stays where it is on the screen and says 0, and a 0 after that changes nothing.
  let back = 0;
  document.addEventListener("scroll", () => {
    clearTimeout(back);
    if (!scrollX && !scrollY) return;
    back = setTimeout(() => {
      scrollTo(0, scrollY === 1 ? 2 : 1);
      requestAnimationFrame(() => scrollTo(0, 0));
    }, 100);
  });
  // On iOS the keyboard shrinks only the visual viewport. Keep the paper still while the controls move up.
  const viewport = window.visualViewport;
  if (viewport && CSS.supports("-webkit-touch-callout", "none")) {
    const keyboard = () => {
      // zoomed in, the offset is where the user looks, and the height is rounded: a few pixels are no keyboard
      const zoomed = Math.abs(viewport.scale - 1) > 0.01;
      const seen = viewport.height * viewport.scale + (zoomed ? 0 : viewport.offsetTop);
      const hidden = Math.round(document.body.clientHeight - seen);
      const above = zoomed ? 0 : Math.round(viewport.offsetTop);
      for (const [name, value] of [["--keyboard", hidden > 8 && hidden + "px"], ["--view-top", above > 0 && above + "px"],
        // no address bar lies over the page then
        ["--bar", hidden > 8 && "0"]]) {
        if (value) root.style.setProperty(name, value);
        else root.style.removeProperty(name);
      }
    };
    // Upright on a phone Safari draws the page to the end of the screen. Its window begins below the clock and does not
    // say how high that is, 20 px at least: the rest (up to 42) is page past the end, which nobody sees
    const screenEnd = () => {
      const phone = innerWidth < innerHeight && innerWidth === screen.width && innerWidth < 500;
      const safari = phone && !parseFloat(getComputedStyle(root).getPropertyValue("--safe-top"));
      // measured: the floating bar ends 24 px below 100lvh, the line for going home begins at 45
      for (const [name, value] of [["--screen", phone && screen.height - (safari ? 20 : 0) + "px"],
        ["--below-bar", safari && "calc(100lvh - 100dvh + 40px)"], // i18n-ok: CSS
        ["--corner", phone && "18px"]]) {
        if (value) root.style.setProperty(name, value);
        else root.style.removeProperty(name);
      }
    };
    window.addEventListener("resize", screenEnd);
    screenEnd();
    viewport.addEventListener("resize", keyboard);
    viewport.addEventListener("scroll", keyboard);
    keyboard();
  }
  resizePane();
  navigation(!narrow.matches);
  narrow.onchange = () => {
    showPane(!narrow.matches && beside);
    arrange();
  };
  window.addEventListener("resize", arrange);
  $("navigation").onclick = () => {
    const opens = pane.hidden;
    if (opens && !$("sync").hidden && !around((now) => now.stays())) app.closePanels();
    navigation(opens);
    moveFocus(opens ? "listOpens" : "closes", { inside: openRow, opener: () => $("navigation") });
  };
  window.addEventListener("pointerdown", (e) => {
    const drawer = narrow.matches && !pane.hidden && !modalOpen();
    // the page takes this press: no focus moves for it
    if (visit && !narrow.matches && !e.target.closest("#navigation, #pane, #menu, dialog")) {
      if (pane.contains(document.activeElement)) focusPage();
      return leavePane(e.target);
    }
    if (!drawer || e.target.closest("#navigation, #pane, #menu")) return;
    if ($("stage").contains(e.target)) {
      e.stopPropagation();
      swallow(e);
    }
    navigation(false);
  }, true);
  window.addEventListener("keydown", (e) => {
    if (modalOpen()) return;
    if (e.key === "Tab" && !e.defaultPrevented) {
      // the window may have another size already, and tells it only with the next frame
      if (!$("sync").hidden) arrange();
      const panel = document.querySelector('aside:not([hidden], [data-place="beside"])');
      const layer = panel ?? (narrow.matches && !pane.hidden ? pane : null);
      const focusable = [...(layer?.querySelectorAll(
        'button:not([disabled], [tabindex="-1"], [hidden]), input, .entry[tabindex="0"]') ?? [])];
      if (focusable.length) {
        const [first, last] = [focusable[0], focusable.at(-1)];
        if (!layer.contains(e.target) || e.target === (e.shiftKey ? first : last)) {
          e.preventDefault();
          (e.shiftKey ? last : first).focus();
        }
      }
    }
    if (e.key === "Escape" && narrow.matches && !pane.hidden && e.target.closest("#pane, #navigation, #stage:focus")) {
      navigation(false);
      moveFocus("closes", { opener: () => $("navigation") });
      e.preventDefault();
    }
  });
  window.addEventListener("pagehide", writeOpen);
  // the tree first: an open menu is made again from its rows
  window.addEventListener("oxnote-language", () => {
    relabelTree();
    showEditable(app.editable(), app.refusal());
    relabelSettings();
    renewMenu();
  });
  const strip = $("strip");
  const horizontal = () => root.dataset.dock === "top";
  const resize = new ResizeObserver(() => {
    const [dock, style] = [$("dock"), getComputedStyle($("dock"))];
    const fits = horizontal()
      ? strip.scrollWidth <= dock.clientWidth - parseFloat(style.paddingLeft) * 2
      : strip.scrollHeight <= dock.clientHeight - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom);
    $("previous").hidden = $("next").hidden = fits;
    // another side for the tools leaves the panel another width
    if (!$("sync").hidden) arrange();
  });
  // the names of the tools are as long as the language makes them
  for (const el of [$("dock"), ...strip.children]) resize.observe(el);
  for (const [id, sign] of [["previous", -1], ["next", 1]]) {
    /** @ts-expect-error The second column is always a number. */
    $(id).onclick = () => strip.scrollBy(horizontal() ? strip.clientWidth * sign : 0,
      /** @ts-expect-error The same column for the vertical strip. */
      horizontal() ? 0 : strip.clientHeight * sign);
  }
}

