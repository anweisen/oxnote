// The settings: a modal with categories, a search across them as the first entry of their column, and changes that
// apply at once.
import { icon } from "./icons.js";
import { modal, showModal } from "./modal.js";

const $ = (id) => document.getElementById(id);
const dialog = $("settings");
const field = $("setting-search");
// kept while the app runs
let category = "appearance";
let app;

const mac = /Mac|iP(hone|ad)/.test(navigator.platform);
const ctrl = mac ? "⌘" : "Ctrl";
const alt = mac ? "⌥" : "Alt";
const shift = mac ? "⇧" : "Shift";
export const keyText = (...keys) => keys.map((k) => ({ ctrl, alt, shift })[k] ?? k).join(mac ? " " : "+");

const shortcuts = [
  ["New page", ["ctrl", "alt", "N"], "add create"],
  ["New subpage", ["ctrl", "alt", "shift", "N"], "add create child"],
  ["Rename in the page list", ["F2"], "title name"],
  ["Delete in the page list", ["Del"], "remove"],
  ["Save", ["ctrl", "S"], "write"],
  ["Undo", ["ctrl", "Z"], "back"],
  ["Redo", ["ctrl", "shift", "Z"], "again repeat"],
  ["Delete selection", ["Del"], "remove erase"],
  ["Bold, italic", ["ctrl", "B"], "text format style", ["ctrl", "I"]],
  ["Fit width", ["ctrl", "0"], "zoom view"],
  ["Zoom", ["ctrl", "Wheel"], "scale view"],
  ["Pan", ["ctrl", "Drag"], "move scroll hand", ["Middle button"]],
  ["Scroll sideways", ["shift", "Wheel"], "horizontal"],
  ["Context menu", ["shift", "F10"], "right click"],
  ["Settings", ["ctrl", ","], "preferences options"],
  ["Search the settings", ["/"], "find"],
];

function keys(combo) {
  return combo.map((k) => Object.assign(document.createElement("kbd"), { textContent: keyText(k) }));
}

function listShortcuts() {
  for (const [name, combo, words, other] of shortcuts) {
    const row = document.createElement("div");
    row.className = "setting";
    row.dataset.words = `${words} keyboard shortcut key`;
    const side = document.createElement("div");
    side.className = "keys";
    side.append(...keys(combo));
    if (other) side.append("or", ...keys(other));
    row.append(Object.assign(document.createElement("h3"), { textContent: name }), side);
    $("shortcuts").append(row);
  }
}

const plain = (text) => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();

function show() {
  const words = plain(field.value).split(/[^\p{L}\p{N}]+/u).filter(Boolean);
  $("clear-search").hidden = !field.value;
  let any = false;
  for (const section of dialog.querySelectorAll("section")) {
    const mine = section.dataset.category === category;
    let first = true;
    for (const row of section.querySelectorAll(".setting")) {
      const parts = [...row.querySelectorAll("h3, legend, p, span, kbd, button")].map((el) => el.textContent);
      const text = `${parts.join(" ")} ${row.dataset.words} ${section.firstElementChild.textContent}`;
      row.text = ` ${plain(text).split(/[^\p{L}\p{N}]+/u).join(" ")}`;
      row.hidden = words.length ? !words.every((word) => row.text.includes(` ${word}`)) : false;
      row.classList.toggle("first", first && !row.hidden);
      first &&= row.hidden;
    }
    section.hidden = words.length ? first : !mine;
    any ||= !section.hidden;
  }
  $("options").classList.toggle("finding", words.length > 0);
  $("settings-place").textContent = words.length ? "Search results"
    : dialog.querySelector(`section[data-category="${category}"] h2`).textContent;
  $("no-setting").hidden = any;
  $("no-setting").textContent = any ? "" : `No setting matches "${field.value.trim()}".`;
  for (const button of $("categories").children) {
    const on = !words.length && button.dataset.category === category;
    if (on) button.setAttribute("aria-current", "true");
    else button.removeAttribute("aria-current");
  }
  $("options").scrollTop = 0;
}

function clearSearch() {
  if (!field.value) return false;
  field.value = "";
  show();
  return true;
}

export function openSettings(to) {
  if (dialog.open) return;
  if (to) category = to;
  field.value = "";
  renderPressure();
  renderTouch();
  renderAbout();
  show();
  showModal(dialog);
  // a keyboard on the screen would cover half of what was opened
  if (matchMedia("(pointer: coarse)").matches) $("options").focus();
  else field.focus();
}

export const closeSettings = () => dialog.close();
export const settingsOpen = () => dialog.open;

export function renderTouch() {
  const mode = app.touchMode();
  for (const choice of document.getElementsByName("touch")) choice.checked = choice.value === mode;
}

function renderAbout() {
  const { renderer, facts } = app.about();
  $("renderer").textContent = renderer;
  $("facts").textContent = facts;
}

export function renderPressure() {
  const options = app.pressureOptions();
  const container = $("pressure-options");
  const items = options.map((o, i) => {
    const el = document.createElement("button");
    el.type = "button";
    el.className = "setting-option";
    el.setAttribute("role", "radio");
    el.setAttribute("aria-checked", String(o.on));
    el.tabIndex = o.on ? 0 : -1;
    el.dataset.choice = o.name;
    el.classList.toggle("on", o.on);
    const dot = document.createElement("span");
    dot.className = "opt-dot";
    dot.setAttribute("aria-hidden", "true");
    const label = document.createElement("span");
    label.textContent = o.label;
    const desc = document.createElement("span");
    desc.className = "opt-desc";
    desc.textContent = o.description;
    el.append(dot, label, desc);
    const pick = (name) => {
      app.choosePressure(name);
      renderPressure();
      container.querySelector(`[data-choice="${name}"]`)?.focus();
    };
    el.onclick = () => pick(o.name);
    el.onkeydown = (e) => {
      let next = null;
      if (e.key === "ArrowDown" || e.key === "ArrowRight") next = (i + 1) % options.length;
      else if (e.key === "ArrowUp" || e.key === "ArrowLeft") next = (i + options.length - 1) % options.length;
      else if (e.key === "Home") next = 0;
      else if (e.key === "End") next = options.length - 1;
      else if (e.key === "Enter" || e.key === " ") next = i;
      if (next === null) return;
      e.preventDefault();
      pick(options[next].name);
    };
    return el;
  });
  container.replaceChildren(...items);
}

export function settingsInput(actions) {
  app = actions;
  listShortcuts();
  modal(dialog, () => {
    if (!clearSearch()) return false;
    field.focus();
    return true;
  });
  field.oninput = show;
  dialog.addEventListener("keydown", (e) => {
    if (e.key !== "/" || e.ctrlKey || e.metaKey || e.defaultPrevented || e.isComposing) return;
    if (e.target.closest("#menu")) return;
    if (e.target === field && field.value) return;
    if (e.target !== field && e.target.closest("input[type=text]")) return;
    e.preventDefault();
    field.focus();
  });
  $("clear-search").onclick = () => {
    clearSearch();
    field.focus();
  };
  $("close-settings").onclick = closeSettings;
  $("settings-button").onclick = () => app.openSettings();
  const list = $("categories");
  list.onclick = (e) => {
    const button = e.target.closest("button");
    if (!button) return;
    category = button.dataset.category;
    field.value = "";
    show();
  };
  list.onkeydown = (e) => {
    const by = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key];
    if (!by) return;
    e.preventDefault();
    const all = [...list.children];
    const to = all[(all.indexOf(e.target) + by + all.length) % all.length];
    to.focus();
    to.click();
  };
  const root = document.documentElement;
  const readTheme = () => {
    try {
      const saved = localStorage.getItem("oxnote-theme");
      return ["auto", "dark", "light"].includes(saved) ? saved : "auto";
    } catch {
      return "auto";
    }
  };
  const syncTheme = (value = readTheme()) => {
    for (const choice of document.getElementsByName("theme")) choice.checked = choice.value === value;
  };
  syncTheme();
  for (const choice of document.getElementsByName("theme")) {
    choice.onchange = () => {
      try {
        localStorage.setItem("oxnote-theme", choice.value);
      } catch {}
      window.dispatchEvent(new CustomEvent("oxnote-theme", { detail: choice.value }));
    };
  }
  window.addEventListener("storage", (e) => {
    if (e.key === "oxnote-theme" || e.key === null) syncTheme();
  });
  for (const choice of document.getElementsByName("dock")) {
    choice.checked = choice.value === root.dataset.dock;
    choice.onchange = () => {
      root.dataset.dock = choice.value;
      try {
        localStorage.setItem("oxnote-dock", choice.value);
      } catch {}
    };
  }
  for (const choice of document.getElementsByName("touch")) choice.onchange = () => app.setTouchMode(choice.value);
  $("copy-details").onclick = () => {
    const { renderer, facts } = app.about();
    app.copy([$("build").textContent, renderer, facts, navigator.userAgent].join("\n"), "Details copied");
  };
}

export function chooseDock(value) {
  const choice = dialog.querySelector(`[name="dock"][value="${value}"]`);
  choice.checked = true;
  choice.onchange();
}
