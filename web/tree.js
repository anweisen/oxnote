// The list of groups, sections and pages: a virtualized tree with a filter, names edited in place and what is expanded
// remembered for each notebook.
import { maskOf } from "./icons.js";
import { actionOf, focusedByKey, focusOn, keyFocused, moveFocus } from "./keys.js";
import { row_has_room, row_indent } from "./pkg/oxnote_web.js";

/** @returns {any} */
const $ = (id) => document.getElementById(id);
const { t } = window.oxLang;
const say = (text) => (typeof text === "function" ? text() : text);
const tree = $("tree");
const list = tree.querySelector(".rows");
const here = $("here");
const filter = $("filter");

// the rows of the open notebook: all, those not in a collapsed branch, those with an element, and the pages by index
let items = [];
let visible = [];
let mounted = [];
let pages = [];
// the row Tab enters the tree at, which has the focus while the tree has it
let tab;
let selected;
let choose;
let rowHeight = 26;
let digitWidth = 7.2;
let viewHeight = 0;
let treeWidth = 0;
// how far the list was scrolled when it was hidden
let offset = 0;
let first;
let query = "";
// The name that is being edited: {id, item, input, typed, busy} (`typed`: somebody changed it, `busy`: it is handed
// over right now). It ends with the name in the notebook, with Escape or with what it names; until then its row stays
// in the list. Before anything is typed it is the title the notebook has, and nothing is written; after that it is the
// user's. `item.away`: the notebook does not have the row now, it is only there for the draft.
//
//          name taken  name refused     Escape          row missing  row back  deleted     title changed
//   here   ends        here, told why   ends            away, told   -         ends, told  in the field until typed in
//   away   -           away, told why   ends, row goes  away         here      ends, told  -
//
// Leaving the field and Save are Enter. The filter, folding and scrolling change nothing. Another notebook ends it.
let draft = null;
// the rows as they came last, without the one that is only there for the draft
let given = [];
// what the page does: {rename(id, name), add(item), chosen(), show(), ended(to), lost(name, typed), missing(name),
// found()}: `show` the list if it is closed, `ended`: a name is not edited any more and the focus goes to `to`, `lost`:
// what it names was deleted, `missing`: it is not in the notebook now, until `found`
/** @type {TreeActs} */
let act;

const scrolled = () => ($("pane").hidden ? offset : tree.scrollTop);
const isPage = (item) => item.kind === "page";
const heading = (item) => {
  while (isPage(item) && item.parent.parent) item = item.parent;
  return item;
};
const above = (item) => {
  const out = [];
  for (let p = item.parent; p.parent; p = p.parent) out.unshift(p);
  return out;
};
// a page without a title comes with an empty label
const titleOf = (item) => item.label;
export const nameOf = (item) => item.label || t.untitled;
export const pathOf = (item) => above(item).map((p) => p.name).join(" / ");
export const itemOf = (id) => items.find((item) => item.id === id);
export const currentItem = () => selected;
export const sections = () => items.filter((item) => item.kind === "section");

const template = (kind) => {
  const el = document.createElement("div");
  el.className = kind === "page" ? "entry page" : `entry heading ${kind}`; // i18n-ok: CSS classes
  el.setAttribute("role", "treeitem");
  el.tabIndex = -1;
  const part = (name) => {
    const span = document.createElement("span");
    span.className = name;
    el.append(span);
    return span;
  };
  part("arrow");
  // a page has none: a mark is what contains others
  if (kind !== "page") part("kind");
  part("label");
  if (kind !== "page") part("count").setAttribute("aria-hidden", "true");
  if (kind !== "group") {
    const add = part("add");
    add.setAttribute("aria-hidden", "true");
  }
  return el;
};
const templates = { page: template("page"), section: template("section"), group: template("group") };

// the words of a row's button, which its copies take along
function words(el, kind) {
  const add = el.querySelector(".add");
  if (add) add.dataset.hint = kind === "page" ? t.new_subpage : t.new_page; // i18n-ok: item kind
}
for (const kind in templates) words(templates[kind], kind);

function mark(item) {
  const on = item === selected;
  item.el.classList.toggle("selected", on);
  if (on) item.el.setAttribute("aria-current", "page");
  else item.el.removeAttribute("aria-current");
}

// `away`: the page that is open is not in the list for the moment, no row looks open and its title stays
// the page whose title is beside the app's name
let titled = null;

function writeTitle() {
  $("identity").textContent = $("identity").dataset.hintCut = titled ? titled.name : "oxnote";
}

export function markPage(index, away = false) {
  const before = selected;
  selected = pages[index];
  if (before?.el) mark(before);
  if (selected?.el) mark(selected);
  if (selected?.shown && !tree.contains(document.activeElement)) enterAt(selected);
  if (away) return;
  titled = selected;
  writeTitle();
}

// what is expanded in the notebooks opened last on this device
const STORE = "oxnote-tree";
const NOTEBOOKS = 30;
let notebook = null;
let storeTimer = 0;

function stored() {
  try {
    const all = JSON.parse(localStorage.getItem(STORE) ?? "[]");
    return Array.isArray(all) ? all.filter((n) => typeof n?.id === "string" && Array.isArray(n.open)) : [];
  } catch {
    return [];
  }
}

function remember() {
  storeTimer ||= setTimeout(writeOpen, 200);
}

export function writeOpen() {
  if (!storeTimer) return;
  clearTimeout(storeTimer);
  storeTimer = 0;
  if (!notebook) return;
  const open = items.filter((item) => item.size && !item.folded).map((item) => item.id);
  try {
    const others = stored().filter((n) => n.id !== notebook);
    localStorage.setItem(STORE, JSON.stringify([{ id: notebook, open }, ...others].slice(0, NOTEBOOKS)));
  } catch {}
}

// what a heading is called with its kind, and `place` if it is shown apart from its groups
function described(item, name, place = "") {
  const group = item.kind === "group";
  if (place) return group ? t.tree_group_in({ name, place }) : t.tree_section_in({ name, place });
  return group ? t.tree_group(name) : t.tree_section(name);
}

// the notebook's name, a text or what gives it, see main.js
let notebookTitle = "";

function writeNotebook() {
  const name = say(notebookTitle);
  $("notebook").dataset.hintCut = $("notebook").querySelector(".label").textContent = name;
  list.setAttribute("aria-label", name || t.pages);
}

// `rows`: [{id, kind, depth, label, page, color}] in order; `select(page)` opens one. `refresh`: the same notebook,
// where rows keep what belongs to them by their id: focus, whether they are collapsed and their place on screen. Else
// the branch of page `open` is expanded and what was expanded in this `id` before, and the notebook has this `name`.
// `gone(id)`: whether a row that is
// missing was deleted, and is not only away
/** @param {{id: string, kind: string, depth: number, label: string,
 *   page: number, color: string, away?: boolean}[]} rows
 * @param {Function} select
 * @param {{refresh?: boolean, open?: number, id?: string, name?: string, gone?: (id: string) => boolean}} [options] */
export function outline(rows, select,
  { refresh = false, open = null, id = null, name = "", gone = () => false } = {}) {
  choose = select;
  given = rows;
  if (refresh && draft && !rows.some((row) => row.id === draft.id)) {
    if (gone(draft.id)) lose();
    else rows = withDraft(rows);
  }
  const keys = ["id", "kind", "depth", "label", "page", "color", "away"];
  const same = (row, item) => keys.every((key) => (row[key] ?? null) === (item[key] ?? null));
  if (refresh && rows.length === items.length && rows.every((row, i) => same(row, items[i]))) return;
  let before = null;
  if (!refresh) {
    writeOpen();
    if (draft) {
      act.found();
      end(false);
      act.ended();
    }
    clear();
    notebook = id;
    $("notebook").hidden = !name;
    notebookTitle = name;
    writeNotebook();
    before = new Set(id && stored().find((n) => n.id === id)?.open);
  }
  const focused = tree.contains(document.activeElement);
  const top = scrolled();
  const known = new Map(refresh ? items.map((item) => [item.id, item]) : []);
  /** @typedef {{depth: number, size?: number, kind?: string, under?: number, parent?: Branch, pages?: number,
   * shown?: boolean}} Branch */
  /** @type {Branch[]} */
  const branch = [{ depth: -1, size: 0, shown: true }];
  pages = [];
  items = rows.map(({ id, kind, depth, label, page, color, away }) => {
    while (branch.at(-1).depth >= depth) branch.pop();
    const parent = branch.at(-1);
    const old = known.get(id);
    const item = { id, kind, depth, label, page, color, away, parent, level: branch.length, place: ++parent.size };
    item.size = 0;
    // how many pages it is below
    item.under = kind === "page" && parent.kind === "page" ? parent.under + 1 : 0;
    item.name = nameOf(item);
    item.folded = old ? old.folded : !before?.has(id);
    item.pages = 0;
    item.el = old?.kind === kind ? old.el : undefined;
    if (old) old.heir = item;
    if (page !== null) {
      pages[page] = item;
      for (let p = parent; p.parent; p = p.parent) p.pages++;
    }
    branch.push(item);
    return item;
  });
  if (pages[open]) for (const item of [pages[open], ...above(pages[open])]) item.folded = false;
  const orphan = [];
  for (const m of mounted) {
    if (m.heir?.el !== m.el) {
      orphan.push({ kind: m.kind, el: m.el });
      m.el = null;
    }
  }
  mounted = [...mounted.flatMap(({ heir }) => (heir?.el ? heir : [])), ...orphan];
  if (draft) {
    const { item, input, typed } = draft;
    draft.item = item.heir;
    if (item.away && !draft.item.away) act.found();
    if (!typed && input.value !== titleOf(draft.item)) {
      input.value = titleOf(draft.item);
      input.select();
    }
  }
  // the row that was at `pos`, or the nearest one that is still there
  const near = (pos) => visible.slice(pos).find((r) => r.heir) ?? visible.slice(0, pos).findLast((r) => r.heir);
  // at the top, new rows are shown and move the others down
  const anchor = top > 0 ? near(Math.floor(top / rowHeight)) : null;
  selected = selected?.heir;
  tab = tab && near(tab.pos)?.heir;
  arrange();
  const kept = anchor && shownFor(anchor.heir);
  offset = kept?.shown && kept.parent ? Math.max(0, top + (kept.pos - anchor.pos) * rowHeight) : 0;
  if (offset !== top && !$("pane").hidden) tree.scrollTop = offset;
  render(true, offset);
  if (focused && !draft) focusOn(tab?.el);
}

// the rows with the one of the draft, which the notebook does not have now, where it was
function withDraft(rows) {
  const { item } = draft;
  const ids = new Map(rows.map((row, i) => [row.id, i]));
  const before = items.slice(0, items.indexOf(item)).findLast((other) => ids.has(other.id));
  let at = before ? ids.get(before.id) + 1 : 0;
  const depth = Math.min(item.depth, before ? rows[at - 1].depth + 1 : 0);
  while (rows[at]?.depth > depth) at++;
  if (!item.away) act.missing(() => nameOf(item));
  const { id, kind, label, color } = item;
  return rows.toSpliced(at, 0, { id, kind, depth, label, page: null, color, away: true });
}

// what the draft names was deleted
function lose() {
  const { item, input } = draft;
  const name = newName();
  input.onblur = null;
  if (document.activeElement === input) item.el.focus({ preventScroll: true });
  end();
  act.lost(() => nameOf(item), name);
  act.ended();
}

// the row itself or the collapsed one it is in
function shownFor(item) {
  while (!item.shown) item = item.parent;
  return item;
}

function arrange() {
  visible = [];
  let some = true;
  if (query) some = match();
  else {
    if (draft) for (const p of above(draft.item)) p.folded = false;
    for (const item of items) {
      item.shown = item.parent.shown && !item.parent.folded;
      if (item.shown) item.pos = visible.push(item) - 1;
    }
  }
  tab = tab ? shownFor(tab) : visible[0];
  if (!tab?.parent) tab = visible.find(isPage) ?? visible[0];
  list.style.height = `calc(var(--row) * ${visible.length})`;
  $("none").hidden = some;
  if (query) $("none").textContent = some ? "" : t.no_page_called(filter.value.trim());
}

const folded = (text) => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();

// pages with every word in their title below one line for their section, and sections and groups of that name; false if
// there are none
function match() {
  const words = query.split(/\s+/);
  let found = 0;
  let under = null;
  // two levels are shown: `place` in `among`, those below the same line
  const top = { size: 0 };
  const put = (item, among) => {
    item.found = { among, place: ++among.size, size: 0 };
    item.pos = visible.push(item) - 1;
  };
  for (const item of items) {
    item.search ??= folded(item.name);
    item.hit = words.every((word) => item.search.includes(word));
    item.shown = item.hit || item === draft?.item;
    if (!item.shown) continue;
    if (isPage(item)) {
      const section = heading(item);
      if (section !== under && !isPage(section)) {
        if (!section.shown) put(section, top);
        section.shown = true;
      }
      under = section;
      if (item.hit) found++;
      put(item, isPage(section) ? top : section.found);
    } else put(item, top);
  }
  $("found").textContent = found || "";
  return items.some((item) => item.hit);
}

const firstHit = () => visible.find((item) => item.hit && isPage(item)) ?? visible.find((item) => item.hit);

function search() {
  const before = query;
  query = folded(filter.value.trim());
  $("clear-filter").hidden = !filter.value;
  if (query === before) return;
  finish(true);
  if (!query) $("found").textContent = "";
  $("pane").classList.toggle("finding", !!query);
  arrange();
  render(true, 0);
  tree.scrollTop = 0;
  // back in the tree, the open page is where it was looked for
  if (!query && selected) reveal(selected);
}

export function clear() {
  if (!filter.value) return false;
  filter.value = "";
  search();
  return true;
}

function fill(item) {
  const { el, name, page, size } = item;
  el.item = item;
  const { among, place: order } = query ? item.found : { among: item.parent, place: item.place };
  const at = !query ? item.level - 1 : item.found.among.place ? 1 : 0;
  const width = treeWidth || Math.max(0, $("pane").offsetWidth - 12) || 236;
  const padRight = $("pane").classList.contains("editable") ? Math.max(6, rowHeight) : 6;
  // with the number of its pages, also while it is open and shows none: its title stays in its place
  const number = isPage(item) || query ? 0 : 6 + digitWidth * String(item.pages).length;
  const room = Math.max(0, width - (isPage(item) ? 34 : 40) - padRight);
  const counts = number > 0 && row_has_room(room - number);
  const left = row_indent(at, counts ? room - number : room);
  el.style.cssText = `top:calc(var(--row)*${item.pos});--left:${left}px` +
    (item.color ? `;--color:${item.color}` : "");
  if (el.tabIndex !== (item === tab ? 0 : -1)) el.tabIndex = item === tab ? 0 : -1;
  const label = el.children[isPage(item) ? 1 : 2];
  if (query) label.replaceChildren(...marked(name));
  else if (!label.firstElementChild && label.firstChild) {
    if (label.firstChild.nodeValue !== name) label.firstChild.nodeValue = name;
  } else label.textContent = name;
  // where it is, as the tree around it is not there
  const place = !query ? "" : isPage(item) ? (isPage(item.parent) ? t.in_place(item.parent.name) : "") : pathOf(item);
  if (place) {
    if (!el.classList.contains("placed")) {
      el.classList.add("placed");
      label.after(Object.assign(document.createElement("span"), { className: "within" }));
    }
    label.nextSibling.textContent = place;
  } else if (el.classList.contains("placed")) {
    el.classList.remove("placed");
    label.nextSibling.remove();
  }
  const path = query ? [...above(item), item].map((i) => i.name).join(" / ") : name;
  const tip = isPage(item) ? path : described(item, path);
  if (query && path !== name) {
    el.dataset.hint = tip;
    delete el.dataset.hintCut;
  } else {
    el.dataset.hintCut = tip;
    delete el.dataset.hint;
  }
  if (isPage(item)) {
    el.dataset.page = page;
    if (size) el.firstElementChild.dataset.hint = t.subpages_of(name);
    else delete el.firstElementChild.dataset.hint;
  } else {
    el.ariaLabel = described(item, name, place);
    el.children[3].dataset.pages = item.pages;
    el.children[3].hidden = !counts;
  }
  el.setAttribute("aria-level", at + 1);
  el.setAttribute("aria-posinset", order);
  el.setAttribute("aria-setsize", among.size);
  if (size && !query) el.setAttribute("aria-expanded", !item.folded);
  else el.removeAttribute("aria-expanded");
  if (item === selected || el.ariaCurrent) mark(item);
}

// `text` with what was looked for marked, where its letters are as many as those compared
function marked(text) {
  const plain = folded(text);
  if (plain.length !== text.length) return [text];
  const hits = query.split(/\s+/).map((word) => [plain.lastIndexOf(word), word.length]).filter(([at]) => at >= 0);
  const out = [];
  let end = 0;
  for (const [at, length] of hits.sort((a, b) => a[0] - b[0])) {
    if (at < end) continue;
    const el = document.createElement("mark");
    el.textContent = text.slice(at, at + length);
    out.push(text.slice(end, at), el);
    end = at + length;
  }
  return [...out, text.slice(end)];
}

// One fixed-height slot per row on screen, in order. The row Tab enters at and the one whose name is being edited stay
// mounted when they are scrolled out.
function render(refill = false, top = scrolled()) {
  stick(top);
  const count = Math.ceil(viewHeight / rowHeight) + 5;
  const start = Math.max(0, Math.min(Math.floor(top / rowHeight) - 2, visible.length - count));
  if (!refill && start === first && (!tab || tab.el)) return;
  first = start;
  const rows = visible.slice(start, start + count);
  for (const item of [tab, draft?.item]) if (item && !rows.includes(item)) rows.push(item);
  if (rows.length > count) rows.sort((a, b) => a.pos - b.pos);
  const keep = new Set(rows);
  const spare = { page: [], section: [], group: [] };
  const active = document.activeElement;
  for (const item of mounted) {
    if (keep.has(item)) continue;
    const { el } = item;
    if (!el.classList.contains("editing") && !el.classList.contains("target") && !el.contains(active)) {
      spare[item.kind].push(el);
    } else el.remove();
    item.el = null;
  }
  const take = { page: 0, section: 0, group: 0 };
  for (const item of rows) {
    const fresh = !item.el;
    if (fresh) {
      const pool = spare[item.kind];
      item.el = take[item.kind] < pool.length ? pool[take[item.kind]++] : templates[item.kind].cloneNode(true);
    }
    if (fresh || refill) fill(item);
  }
  for (const kind in spare) for (let i = take[kind]; i < spare[kind].length; i++) spare[kind][i].remove();
  // never move the row that holds the focus or a rename field: insertBefore blurs it
  const at = rows.findIndex(({ el }) => el.contains(active));
  const place = (from, to, ref) => {
    for (let i = from; i < to; i++) {
      if (rows[i].el === ref) ref = ref.nextSibling;
      else list.insertBefore(rows[i].el, ref);
    }
  };
  if (at < 0) place(0, rows.length, list.firstChild);
  else {
    place(0, at, list.firstChild);
    place(at + 1, rows.length, rows[at].el.nextSibling);
  }
  mounted = rows;
}

// the section of the first row in view, with its groups, stays at the top; the next heading pushes it out
let stuck = null;
let push = 0;
export const stuckItem = () => stuck && itemOf(stuck.id);
function stick(top) {
  const at = Math.floor(top / rowHeight);
  const row = top > 0 ? visible[at] : null;
  let item = row && (query ? visible.slice(0, at + 1).findLast((r) => !isPage(r)) : heading(row));
  if (item && (isPage(item) || top <= item.pos * rowHeight)) item = null;
  const next = visible[at + 1];
  const y = item && next && !isPage(next) ? at * rowHeight - top : 0;
  const text = item && [pathOf(item), item.name, item.color, item.folded].join("\n");
  if (item?.id !== stuck?.id || text !== stuck?.text) {
    stuck = item && { id: item.id, text };
    here.hidden = !item;
    if (item) {
      const line = here.firstElementChild;
      line.className = `${item.kind}${item.folded || !item.size ? "" : " open"}`;
      if (item.color) line.style.setProperty("--color", item.color);
      else line.style.removeProperty("--color");
      here.querySelector(".groups").textContent = pathOf(item);
      here.querySelector(".label").textContent = item.name;
      line.dataset.hintCut = [pathOf(item), item.name].filter(Boolean).join(" / ");
      here.querySelector(".add").hidden = item.kind !== "section";
    }
  }
  if (y === push) return;
  push = y;
  here.firstElementChild.style.transform = y ? `translateY(${y}px)` : "";
}

function enterAt(item) {
  if (item === tab) return;
  if (tab.el) tab.el.tabIndex = -1;
  tab = item;
  render();
  tab.el.tabIndex = 0;
}

function toggle(item) {
  item.folded = !item.folded;
  tab = item;
  arrange();
  render(true);
  item.el.focus({ preventScroll: true });
  show(item);
  remember();
}

export function foldAll(on) {
  for (const item of items) item.folded = on;
  arrange();
  render(true);
  if (!on && selected) show(selected);
  remember();
}

// scrolls just as far as needed
function show(item) {
  const top = item.pos * rowHeight;
  const now = scrolled();
  const covered = item.level > 1 ? rowHeight : 0;
  const to = top < now + covered ? top - covered : Math.max(now, top + 2 * rowHeight - viewHeight);
  if (Math.abs(to - now) < 1 || viewHeight === 0) return;
  offset = Math.max(0, to);
  tree.scrollTop = offset;
  render(false, scrolled());
}

// expands what the row is in and scrolls to it
export function reveal(item, expand = false) {
  let changed = false;
  for (const p of expand ? [item, ...above(item)] : above(item)) {
    changed ||= p.folded && p.size > 0;
    p.folded = false;
  }
  if (changed) {
    arrange();
    render(true);
    remember();
  }
  if (item.shown) show(item);
}

function nameField(input, item) {
  input.placeholder = isPage(item) ? t.untitled : t.name_field;
  input.setAttribute("aria-label", isPage(item) ? t.page_title : t.name_field);
}

// the language changed: names of untitled rows, what was built into the rows and what is beside them
export function relabelTree() {
  for (const kind in templates) words(templates[kind], kind);
  for (const item of items) {
    item.name = nameOf(item);
    item.search = undefined;
  }
  for (const item of mounted) words(item.el, item.kind);
  if (draft) nameField(draft.input, draft.item);
  writeNotebook();
  if (titled) titled = itemOf(titled.id) ?? titled;
  writeTitle();
  if (items.length === 0) return;
  // untitled rows may match or not match another word now
  if (query) arrange();
  stuck = null;
  here.hidden = true;
  render(true);
}

// edits a name in its row. `fresh`: it was just created, Escape leaves it as it is and an empty name says nothing
export function rename(id, fresh = false) {
  if (finish(true) === false) return draft.input.focus();
  if (query && fresh) clear();
  const item = itemOf(id);
  if (!item) return;
  act.show();
  reveal(item);
  enterAt(item);
  render();
  const input = document.createElement("input");
  input.type = "text";
  input.value = titleOf(item);
  nameField(input, item);
  input.autocomplete = "off";
  input.spellcheck = false;
  draft = { id, item, input, typed: false, busy: false };
  input.oninput = () => (draft.typed = true);
  item.el.classList.add("editing");
  item.el.append(input);
  show(item);
  input.focus({ preventScroll: true });
  input.select();
  input.onkeydown = (e) => {
    if (e.isComposing) return;
    if (e.key === "Enter" || e.key === "Escape") {
      e.preventDefault();
      const done = finish(e.key === "Enter");
      if (done === false) return;
      const el = done?.el ?? tab?.el;
      el?.focus({ preventScroll: true });
      if (fresh && e.key === "Enter" && el) act.chosen();
      act.ended();
    }
    // the keys of the tree and of the page are not for a name
    if (!e.ctrlKey && !e.metaKey) e.stopPropagation();
  };
  // the window may only be away for a moment, and the menu of the field gives the focus back
  input.onblur = (e) => {
    if (!document.hasFocus() || draft?.input !== input || e.relatedTarget?.closest("#menu")) return;
    if (finish(true) !== false && e.relatedTarget) act.ended(e.relatedTarget);
  };
}

// the new name that is typed and not in the notebook yet, null without one
export function newName() {
  if (!draft?.typed) return null;
  const name = draft.input.value.trim();
  return name !== titleOf(draft.item) && (name || isPage(draft.item)) ? name : null;
}

// ends the edit of a name; false if the new one was refused: the field stays, with it
function finish(keep) {
  if (!draft || draft.busy) return;
  const { id } = draft;
  const name = keep ? newName() : null;
  if (name !== null) {
    draft.busy = true;
    const { item } = draft;
    const done = item.away ? act.missing(() => nameOf(item)) : act.rename(id, name);
    if (draft) draft.busy = false;
    if (!done && draft) return false;
  }
  if (draft?.item.away) act.found();
  if (draft) end();
  return itemOf(id);
}

// takes the field away, and the row if that was only there for it; `tidy`: unless all rows go now
function end(tidy = true) {
  const { item, input } = draft;
  item.el?.classList.remove("editing");
  draft = null;
  input.remove();
  if (!tidy) return;
  if (item.away) outline(given, choose, { refresh: true });
  else if (query && !item.hit) {
    arrange();
    render(true);
  }
}

// a new name goes into the notebook now, as with Enter; false if it was refused
export function settleName() {
  if (newName() === null) return true;
  const focused = document.activeElement === draft.input;
  const item = finish(true);
  if (item === false) return false;
  if (focused) item?.el?.focus({ preventScroll: true });
  act.ended();
  return true;
}

// follows the size of the window, the pane and the text
function measure() {
  const [row, view, wide] = [$("row-size").getBoundingClientRect().height, tree.clientHeight, list.clientWidth];
  if (!row) return;
  const changed = row !== rowHeight || view !== viewHeight || (wide > 0 && wide !== treeWidth);
  rowHeight = row;
  viewHeight = view;
  // of .count
  digitWidth = parseFloat(getComputedStyle(document.documentElement).fontSize) * .75 * .6;
  if (wide > 0) treeWidth = wide;
  render(changed);
}

export function reindentTree() {
  if (items.length) render(true);
}

export function paneShown(open) {
  if (!open) offset = tree.scrollTop;
  $("pane").hidden = !open;
  if (!open) return;
  tree.scrollTop = offset;
  measure();
}

export const focusTree = () => tab?.el.focus();

// the row of the open page, else the one Tab comes to
export function openRow() {
  if (selected?.shown) {
    enterAt(selected);
    show(selected);
  }
  return tab?.el;
}


function activate(item, arrow = false) {
  if (query && !isPage(item)) {
    clear();
    reveal(item, true);
    enterAt(item);
    tab.el.focus({ preventScroll: true });
  } else if (!isPage(item) || arrow) {
    if (item.size) toggle(item);
  } else if (!item.away) {
    choose(item.page);
    act.chosen();
  }
}

// the row a key moves to: https://www.w3.org/WAI/ARIA/apg/patterns/treeview/
function target(key) {
  if (key === "ArrowUp") return visible[tab.pos - 1];
  if (key === "ArrowDown") return visible[tab.pos + 1];
  if (key === "Home") return visible[0];
  if (key === "End") return visible.at(-1);
  if (key === "ArrowLeft") return !query && tab.parent.parent && tab.parent;
  if (key === "ArrowRight") return !query && tab.size ? visible[tab.pos + 1] : null;
  const starts = (item) => item.name.toLowerCase().startsWith(key.toLowerCase());
  return visible.slice(tab.pos + 1).find(starts) ?? visible.find(starts);
}

/** @param {TreeActs} actions */
export function treeInput(actions) {
  act = actions;
  const observer = new ResizeObserver(measure);
  observer.observe(tree);
  observer.observe($("row-size"));
  for (const name of ["group", "folder", "section"]) $("pane").style.setProperty(`--${name}`, maskOf(name));
  $("pane").style.setProperty("--section-fill", maskOf("section", true));
  tree.onscroll = () => render();
  tree.addEventListener("focusin", (e) => e.target.item && enterAt(e.target.item));
  tree.onclick = (e) => {
    if (e.target.closest("input")) return;
    const add = e.target.closest(".add");
    if (e.target.closest("#here")) {
      const item = itemOf(stuck.id);
      if (add) return act.add(item);
      reveal(item);
      tree.scrollTop = item.pos * rowHeight;
      enterAt(item);
      return moveFocus("listPressed", { inside: () => tab.el });
    }
    const el = e.target.closest(".entry");
    if (!el) return;
    if (add) act.add(el.item);
    else activate(el.item, !!e.target.closest(".arrow"));
  };
  tree.onkeydown = (e) => {
    if (!tab || e.target.closest("input") || e.altKey || e.ctrlKey || e.metaKey || e.isComposing) return;
    // after a click on a page, letters and Space are for the tools
    if (e.key.length === 1 && !focusedByKey()) return;
    const does = { RenameEntry: "edit", DeleteEntry: "remove" }[actionOf(e, "list")];
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      if (!e.repeat) activate(tab);
    } else if (e.key === "Escape" && clear()) {
      e.preventDefault();
      e.stopPropagation();
      tab?.el.focus({ preventScroll: true });
    } else if (does) {
      e.preventDefault();
      if (!e.repeat) act[does](tab);
    } else if (/^(Arrow.*|Home|End|.)$/u.test(e.key)) {
      e.preventDefault();
      if (e.key.length > 1) keyFocused();
      if (tab.size && !query && e.key === (tab.folded ? "ArrowRight" : "ArrowLeft")) return toggle(tab);
      const to = target(e.key);
      if (!to) return;
      enterAt(to);
      to.el.focus({ preventScroll: true });
      show(to);
    }
  };
  filter.oninput = search;
  filter.onkeydown = (e) => {
    if (e.isComposing) return;
    if (e.key === "Escape" && clear()) {
      e.preventDefault();
      e.stopPropagation();
    } else if (e.key === "ArrowDown" && visible.length) {
      e.preventDefault();
      enterAt((query && firstHit()) || tab);
      tab.el.focus();
    } else if (e.key === "Enter" && query) {
      e.preventDefault();
      const item = firstHit();
      if (item && !e.repeat) activate(item);
    }
  };
  $("clear-filter").onclick = () => {
    clear();
    filter.focus();
  };
}
