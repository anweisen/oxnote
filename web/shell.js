// Everything around the canvas: the bars, the page list, the menus and what they do. `main.js` has the notebook.
import { icon } from "./icons.js";
import { closeMenu, menuInput, openMenu, renewMenu, swallow } from "./menu.js";
import { ask, askButtons, modalOpen } from "./modal.js";
import { notice, solved } from "./notices.js";
import { chooseDock, keyText, settingsInput } from "./settings.js";
import {
  currentItem, focusTree, foldAll, itemOf, paneShown, rename, reveal, sections, stuckItem, treeInput, writeOpen,
} from "./tree.js";

const $ = (id) => document.getElementById(id);
const pane = $("pane");
// what the page can do, see `shell`
let app;

export function preview(row) {
  const el = document.createElement("span");
  el.className = "sample";
  const color = row.colors.find((c) => c.on);
  const width = row.widths.find((w) => w.on);
  const stroke = document.createElement("span");
  stroke.append(icon("sample", color.css, width.mm > 1 ? width.mm + 3 : width.mm * 4));
  el.append(stroke, width.mm + " mm");
  return el;
}

const narrow = matchMedia("(max-width: 42rem)");
const overlay = matchMedia("(max-width: 60rem)");

// the list is open for a title alone: what had the focus before
let visit = null;

function navigation(open) {
  visit = null;
  pane.classList.remove("over");
  if (open === !pane.hidden) return;
  if (!open && pane.contains(document.activeElement)) $("navigation").focus();
  paneShown(open);
  $("navigation").setAttribute("aria-expanded", open);
}

function visitPane() {
  if (!pane.hidden) return;
  const from = document.activeElement;
  navigation(true);
  pane.classList.add("over");
  visit = { from };
}

// `to`: what gets the focus
function leavePane(to = null) {
  if (!visit || to?.closest("#pane, #navigation, #menu, dialog")) return;
  const { from } = visit;
  visit = null;
  if (pane.contains(document.activeElement)) {
    document.activeElement.blur();
    if (!to && from.isConnected) from.focus({ preventScroll: true });
  }
  navigation(false);
}

export function panelOpened() {
  if (narrow.matches) navigation(false);
}

// whether the open notebook takes edits, and why it does not now
let shownEditable = null;
export function showEditable(on, refusal = null) {
  const now = `${on} ${refusal}`;
  if (now === shownEditable) return;
  shownEditable = now;
  pane.classList.toggle("editable", on && !refusal);
  $("new-page").hidden = !on;
  $("new-page").setAttribute("aria-disabled", !!refusal);
  $("new-page").title = refusal ?? "New page";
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

const addPage = (command) => {
  const done = app.treeEdit(command);
  return edited(done, { open: done?.id, edit: true });
};

// next to the open page, so that nobody has to look for a place; without one at the end of the first section
export function newPage() {
  const at = currentItem();
  if (at) return addPage({ do: "new_page", after: at.id });
  const section = sections()[0]?.id
    ?? app.treeEdit({ do: "new_section", parent: null, after: null, name: "New section" })?.id;
  return section && addPage({ do: "new_page", section });
}

export function newSubpage() {
  const at = currentItem();
  return at ? addPage({ do: "new_subpage", of: at.id }) : newPage();
}

const add = (item) =>
  addPage(item.kind === "page" ? { do: "new_subpage", of: item.id } : { do: "new_page", section: item.id });
const newSection = (parent, after = null) =>
  edited(app.treeEdit({ do: "new_section", parent, after, name: "New section" }), { edit: true });
const newGroup = (parent) =>
  edited(app.treeEdit({ do: "new_group", parent, name: "New group" }), { edit: true });

const count = (n, one) => `${n.toLocaleString()} ${one}${n === 1 ? "" : "s"}`;

async function remove(item, changed = false) {
  if (!app.editable() || app.refused()) return;
  const facts = app.treeFacts(item.id);
  if (!facts) return;
  // the page itself is one of them
  const pages = item.kind === "page" ? facts.pages - 1 : facts.pages;
  const what = [
    facts.sections - (item.kind === "section") > 0 && count(facts.sections - (item.kind === "section"), "section"),
    pages > 0 && count(pages, item.kind === "page" ? "subpage" : "page"),
    facts.strokes > 0 && count(facts.strokes, "stroke"),
  ].filter(Boolean);
  const list = what.length > 1 ? `${what.slice(0, -1).join(", ")} and ${what.at(-1)}` : what[0];
  const goes = list ? `${list[0].toUpperCase()}${list.slice(1)} will be deleted with it. ` : "";
  const mine = { id: item.id };
  const news = changed ? "It was changed meanwhile. " : "";
  const { name } = itemOf(item.id) ?? item;
  const answer = ask(`Delete "${name}"?`, `${news}${goes}This cannot be undone.`, "Delete",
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
  { label: "Expand all", icon: "expand", run: () => foldAll(false) },
  { label: "Collapse all", icon: "collapse", run: () => foldAll(true) },
];

// a command that waits for the right to write
const paused = (item) => ({ ...item, off: true, why: "Edits paused", reason: app.refusal() });
const adding = (item) => (app.refusal() ? paused(item) : item);

const edit = (item) => app.editable() && !app.refused() && rename(item.id);

function rowMenu(item) {
  const page = item.kind === "page";
  // its place among the pages may be another one by then
  const show = () => {
    const page = itemOf(item.id)?.page ?? null;
    if (page !== null) app.openPage(page);
  };
  const open = { label: "Open", icon: "file", off: item.away, run: show };
  if (!app.editable()) return [page && open, "-", ...folds()];
  if (app.refusal()) {
    return [
      page && open,
      "-",
      paused({ label: page ? "New page below" : item.kind === "section" ? "New page" : "New section", icon: "plus" }),
      paused({ label: "Rename", icon: "rename" }),
      paused({ label: "Delete…", icon: "trash" }),
      "-",
      ...folds(),
    ];
  }
  const del = [
    "-",
    { label: "Rename", icon: "rename", key: "F2", run: () => edit(item) },
    ...(page ? [
      { label: "Indent", icon: "indent", off: item.place === 1, why: "First page here",
        run: () => edited(app.treeEdit({ do: "indent", id: item.id })) },
      { label: "Outdent", icon: "outdent", off: item.parent.kind !== "page", why: "Top level",
        run: () => edited(app.treeEdit({ do: "outdent", id: item.id })) },
    ] : []),
    "-",
    { label: "Delete…", icon: "trash", key: "Del", danger: true, run: () => remove(item) },
  ];
  if (page) {
    return [
      { label: "New page below", icon: "plus", run: () => addPage({ do: "new_page", after: item.id }) },
      { label: "New subpage", icon: "subpage", run: () => add(item) },
      ...del,
    ];
  }
  if (item.kind === "section") {
    const parent = item.parent.id ?? null;
    return [
      { label: "New page", icon: "plus", run: () => add(item) },
      { label: "New section below", icon: "section", run: () => newSection(parent, item.id) },
      ...del,
    ];
  }
  return [
    { label: "New section", icon: "section", run: () => newSection(item.id) },
    { label: "New group", icon: "group", run: () => newGroup(item.id) },
    ...del,
  ];
}

const newPageItem = () => ({ label: "New page", icon: "plus", key: keyText("ctrl", "alt", "N"), run: newPage });

const treeMenu = () => [
  ...(app.editable() ? [
    adding(newPageItem()),
    adding({ label: "New section", icon: "section", run: () => newSection(null) }),
    adding({ label: "New group", icon: "group", run: () => newGroup(null) }),
    "-",
  ] : []),
  ...folds(),
];

const tools = [["hand", "Hand"], ["pen", "Pen"], ["pencil", "Pencil"], ["marker", "Marker"], ["eraser", "Eraser"],
  ["lasso", "Lasso"], ["text", "Text"]];

function pageMenu() {
  if (!app.open()) return [];
  if (!app.page()) return app.editable() ? [adding(newPageItem())] : [];
  const { editable, selection, undo, redo } = app.canvas();
  return [
    { icons: tools.map(([name, label]) =>
      ({ label, icon: name, on: app.tool() === name, run: () => app.setTool(name) })) },
    "-",
    ...(editable ? [
      { label: "Undo", icon: "undo", key: keyText("ctrl", "Z"), off: !undo, run: () => $("undo").click() },
      { label: "Redo", icon: "redo", key: keyText("ctrl", "shift", "Z"), off: !redo, run: () => $("redo").click() },
      "-",
      adding(newPageItem()),
      { label: "Insert image or PDF…", icon: "insert", run: () => $("insert-file").click() },
    ] : []),
    { label: "Fit width", icon: "fit", key: keyText("ctrl", "0"), run: () => $("fit").click() },
    "-",
    selection && { label: "Delete selection", icon: "trash", key: "Del", danger: true, run: app.deleteSelection },
  ];
}

const pasteRefused = () => notice(`The browser did not allow pasting from here. Press ${keyText("ctrl", "V")} instead.`,
  { about: "clipboard" });

// what is in the clipboard as text, null (and says so) if the browser does not give it
async function clipboard() {
  try {
    return await navigator.clipboard.readText();
  } catch {
    pasteRefused();
    return null;
  }
}

const dropped = (what) => notice(`${what}: the text was changed or closed meanwhile.`, { about: "clipboard" });

const textItems = ({ selected, any = true, cut, copy, paste, all }) => [
  { label: "Cut", icon: "cut", key: keyText("ctrl", "X"), off: !selected, run: cut },
  { label: "Copy", icon: "copy", key: keyText("ctrl", "C"), off: !selected, run: copy },
  { label: "Paste", icon: "paste", key: keyText("ctrl", "V"), run: paste },
  "-",
  { label: "Select all", icon: "all", off: !any, run: all },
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
    cut: () => back("Not cut") && document.execCommand("cut"),
    copy: () => back("Not copied") && document.execCommand("copy"),
    paste: async () => {
      const paste = await clipboard();
      if (paste === null || !back("Not pasted")) return;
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
    cut: async () => {
      const at = target ?? app.boxTarget();
      if (at && (await app.copy(app.boxText())) && !app.boxCut(at)) dropped("Not cut");
    },
    copy: () => app.copy(app.boxText()),
    paste: async () => {
      const at = target ?? app.boxTarget();
      const text = at && (await clipboard());
      if (text && !app.boxPaste(text, at)) dropped("Not pasted");
    },
    all: app.boxSelectAll,
  });
}

const dockMenu = () => [
  ...["top", "left", "right"].map((side) => ({
    label: `Tools ${side === "top" ? "at the top" : `on the ${side}`}`,
    on: document.documentElement.dataset.dock === side,
    run: () => chooseDock(side),
  })),
  "-",
  { label: "Writing settings…", icon: "gear", run: () => app.openSettings("writing") },
];

function barMenu() {
  const at = currentItem();
  return [
    ...(at && app.editable() ? [
      adding(newPageItem()),
      adding({ label: "Rename page", icon: "rename", run: () => edit(at) }),
      "-",
    ] : []),
    { label: pane.hidden ? "Show page list" : "Hide page list", icon: "rail", run: () => navigation(pane.hidden) },
    { label: "Settings…", icon: "gear", key: keyText("ctrl", ","), run: () => app.openSettings() },
  ];
}

function menuFor(target, at) {
  const nb = app.notebook();
  const field = target.closest("input:is([type=text]), #text-input");
  const show = (label, items, { onClose, renew } = {}) => openMenu(items, { ...at, label, onClose, renew });
  const keep = (label, itemsOf, onClose) => {
    const go = () => {
      const items = itemsOf();
      if (items) show(label, items, { onClose, renew: go });
    };
    go();
  };
  if (field?.id === "text-input" || (target.closest("#stage") && app.typing())) {
    const bt = app.boxTarget();
    return keep("Text", () => (app.notebook() === nb && app.typing() && app.boxTarget() === bt ? boxMenu() : null));
  }
  if (field) return keep("Text", () => (field.isConnected ? fieldMenu(field) : null));
  const text = String(getSelection());
  if (text && getSelection().containsNode(target, true)) {
    const copyItem = [{ label: "Copy", icon: "copy", key: keyText("ctrl", "C"), run: () => app.copy(text) }];
    return keep("Text", () => (app.notebook() === nb && String(getSelection()) === text ? copyItem : null));
  }
  if (modalOpen()) return;
  const row = target.closest(".entry");
  if (row) {
    const { id, name } = row.item;
    row.classList.add("target");
    return keep(name, () => {
      const item = app.notebook() === nb && row.isConnected && row.item?.id === id ? itemOf(id) : null;
      return item && rowMenu(item);
    }, () => row.classList.remove("target"));
  }
  const nbRow = target.closest("#notebook");
  if (nbRow) {
    nbRow.classList.add("target");
    return keep("Notebook", () => (app.notebook() === nb && !nbRow.hidden ? treeMenu() : null),
      () => nbRow.classList.remove("target"));
  }
  if (target.closest("#here")) {
    const item = stuckItem();
    if (!item) return;
    const { id } = item;
    return keep("Section", () => {
      const now = app.notebook() === nb && stuckItem()?.id === id ? itemOf(id) : null;
      return now && rowMenu(now);
    });
  }
  if (target.closest("#pane")) return keep("Page list", () => (app.notebook() === nb ? treeMenu() : null));
  if (target.closest("#dock")) return keep("Tools", dockMenu);
  if (target.closest("header")) {
    const pid = currentItem()?.id ?? null;
    return keep("Window", () => (app.notebook() === nb && (currentItem()?.id ?? null) === pid ? barMenu() : null));
  }
  if (target.closest("#stage") || target === document.body) {
    const pid = app.pageId();
    return keep("Page", () => (app.notebook() === nb && app.pageId() === pid ? pageMenu() : null));
  }
}

function resizePane() {
  const handle = $("resize");
  const root = document.documentElement;
  const limit = (px) => Math.round(Math.max(180, Math.min(px, 560, innerWidth / 2)));
  const set = (px) => {
    if (px) root.style.setProperty("--pane", `${limit(px)}px`);
    else root.style.removeProperty("--pane");
    handle.setAttribute("aria-valuenow", px ? limit(px) : 248);
  };
  const store = () => {
    try {
      const px = parseFloat(root.style.getPropertyValue("--pane"));
      if (px) localStorage.setItem("oxnote-pane", px);
      else localStorage.removeItem("oxnote-pane");
    } catch {}
  };
  handle.setAttribute("aria-valuemin", 180);
  handle.setAttribute("aria-valuemax", 560);
  set(parseFloat(root.style.getPropertyValue("--pane")));
  let from = null;
  handle.onpointerdown = (e) => {
    if (e.button !== 0) return;
    from = { x: e.clientX, width: pane.offsetWidth };
    handle.setPointerCapture(e.pointerId);
    handle.classList.add("held");
    e.preventDefault();
  };
  handle.onpointermove = (e) => from && e.clientX !== from.x && set(from.width + e.clientX - from.x);
  handle.onlostpointercapture = () => {
    from = null;
    handle.classList.remove("held");
    store();
  };
  handle.ondblclick = () => {
    set(null);
    store();
  };
  handle.onkeydown = (e) => {
    const by = { ArrowLeft: -16, ArrowRight: 16 }[e.key];
    if (!by) return;
    e.preventDefault();
    set(pane.offsetWidth + by);
    store();
  };
}

// `actions`: what the page does with the notebook, see main.js
export function shell(actions) {
  app = actions;
  for (const el of document.querySelectorAll("[data-icon]")) {
    el.prepend(icon(el.dataset.icon));
    if (el.title && !el.textContent.trim()) el.setAttribute("aria-label", el.title);
  }
  for (const label of document.querySelectorAll("header label")) {
    label.onkeydown = (e) => {
      if (e.key !== "Enter" && e.key !== " ") return;
      e.preventDefault();
      if (!e.repeat && !label.querySelector("input").disabled) label.click();
    };
  }
  menuInput({
    open: menuFor,
    mayHold: (e) => !e.target.closest("#stage") || app.fingerPans(),
    held: (e) => e.target.closest("#stage") && app.letGo(e.pointerId),
  });
  askButtons();
  settingsInput(app);
  treeInput({
    rename: (id, name) => app.treeEdit({ do: "rename", id, name }),
    edit,
    remove,
    add,
    chosen: () => (visit ? leavePane() : narrow.matches && navigation(false)),
    show: visitPane,
    ended: (to) => {
      leavePane(to);
      app.named();
    },
    lost: (name, typed) => notice(`"${name}" was deleted.${typed === null ? "" : ` The new name "${typed}" is lost.`}`,
      { problem: true, about: "rename" }),
    missing: (name) => void notice(`"${name}" is not in the notebook at the moment. It can be renamed when it is back.`,
      { problem: true, about: "rename" }),
    found: () => solved("rename"),
  });
  window.addEventListener("input", () => inputs++, true);
  pane.addEventListener("focusout", (e) => {
    // to nothing: the row is being replaced, or the window is only away for a moment
    if (e.relatedTarget && e.target.isConnected && !e.target.closest(".editing")) leavePane(e.relatedTarget);
  });
  $("new-page").onclick = newPage;
  resizePane();
  navigation(!narrow.matches);
  narrow.onchange = () => navigation(!narrow.matches);
  $("navigation").onclick = () => {
    if (overlay.matches && pane.hidden) app.closePanels();
    navigation(pane.hidden);
    if (!pane.hidden) focusTree();
  };
  window.addEventListener("pointerdown", (e) => {
    const drawer = narrow.matches && !pane.hidden && !modalOpen();
    // the page takes this press: no focus moves for it
    if (visit && !narrow.matches && !e.target.closest("#navigation, #pane, #menu, dialog")) {
      if (pane.contains(document.activeElement)) document.activeElement.blur();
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
    if (e.key === "Tab" && overlay.matches && !e.defaultPrevented) {
      const panel = document.querySelector("aside:not([hidden])");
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
    if (e.key === "Escape" && narrow.matches && e.target.closest("#pane, #navigation") && !pane.hidden) {
      navigation(false);
      e.preventDefault();
    }
  });
  window.addEventListener("pagehide", writeOpen);
  const root = document.documentElement;
  const strip = $("strip");
  const horizontal = () => root.dataset.dock === "top";
  const resize = new ResizeObserver(() => {
    const [dock, style] = [$("dock"), getComputedStyle($("dock"))];
    const fits = horizontal()
      ? strip.scrollWidth <= dock.clientWidth - parseFloat(style.paddingLeft) * 2
      : strip.scrollHeight <= dock.clientHeight - parseFloat(style.paddingTop) * 2;
    $("previous").hidden = $("next").hidden = fits;
  });
  for (const id of ["dock", "pen-row", "touch"]) resize.observe($(id));
  for (const [id, sign] of [["previous", -1], ["next", 1]]) {
    $(id).onclick = () => strip.scrollBy(horizontal() ? strip.clientWidth * sign : 0,
      horizontal() ? 0 : strip.clientHeight * sign);
  }
}

