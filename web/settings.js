// The settings: a modal with categories, a search across them as the first entry of their column, and changes that
// apply at once.
import { icon } from "./icons.js";
import { actionOf } from "./keys.js";
import { modal, showModal } from "./modal.js";

const $ = (id) => document.getElementById(id);
const { t, live, lang, choice, languages, english, apply } = window.oxLang;
const dialog = $("settings");
const field = $("setting-search");
// kept while the app runs
let category = "appearance";
let app;

const mac = /Mac|iP(hone|ad)/.test(navigator.platform);
// keys with a name of their own in the language
const named = {
  ctrl: (t) => (mac ? t.key_command : t.key_ctrl),
  alt: (t) => (mac ? t.key_mac_alt : t.key_alt),
  shift: (t) => (mac ? t.key_mac_shift : t.key_shift),
  del: (t) => t.key_delete,
  wheel: (t) => t.key_wheel,
  drag: (t) => t.key_drag,
  middle: (t) => t.key_middle,
};
export const keyText = (...keys) => keys.map((k) => named[k]?.(t) ?? k).join(mac ? " " : "+");

// name and search words of each, out of one language's texts
const shortcuts = [
  [(t) => [t.new_page, t.words_add], ["ctrl", "alt", "N"]],
  [(t) => [t.new_subpage, t.words_add_child], ["ctrl", "alt", "shift", "N"]],
  [(t) => [t.shortcut_rename, t.words_rename], ["F2"]],
  [(t) => [t.shortcut_delete, t.words_delete], ["del"]],
  [(t) => [t.save, t.words_save], ["ctrl", "S"]],
  [(t) => [t.cmd_undo, t.words_undo], ["ctrl", "Z"]],
  [(t) => [t.cmd_redo, t.words_redo], ["ctrl", "shift", "Z"]],
  [(t) => [t.delete_selection, t.words_delete_selection], ["del"]],
  [(t) => [t.bold_italic, t.words_format], ["ctrl", "B"], ["ctrl", "I"]],
  [(t) => [t.cmd_fit_width, t.words_fit], ["ctrl", "0"]],
  [(t) => [t.zoom, t.words_zoom], ["ctrl", "wheel"]],
  [(t) => [t.pan, t.words_pan], ["ctrl", "drag"], ["middle"]],
  [(t) => [t.scroll_sideways, t.words_sideways], ["shift", "wheel"]],
  [(t) => [t.context_menu, t.words_context], ["shift", "F10"]],
  [(t) => [t.settings, t.words_settings], ["ctrl", ","]],
  [(t) => [t.search_the_settings, t.words_find], ["/"]],
];

function keys(combo) {
  return combo.map((k) => Object.assign(document.createElement("kbd"), { textContent: keyText(k) }));
}

function listShortcuts() {
  $("shortcuts").replaceChildren(...shortcuts.map(([texts, combo, other]) => {
    const row = document.createElement("div");
    row.className = "setting";
    const also = english();
    const [name, words] = texts(t);
    // the keys under their English names too
    const english_keys = [...combo, ...(other ?? [])].map((k) => named[k]?.(also) ?? k);
    row.dataset.words = [name, words, t.words_shortcut, ...texts(also), also.words_shortcut, ...english_keys].join(" ");
    const side = document.createElement("div");
    side.className = "keys";
    side.append(...keys(combo));
    if (other) side.append(t.keys_or, ...keys(other));
    row.append(Object.assign(document.createElement("h3"), { textContent: name }), side);
    return row;
  }));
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
      const heading = section.firstElementChild;
      // the English words are found in every language
      const also = [heading, ...row.querySelectorAll("[data-i18n]")].map((el) => english()[el.dataset.i18n]);
      const text = `${parts.join(" ")} ${row.dataset.words} ${heading.textContent} ${also.join(" ")}`;
      row.text = ` ${plain(text).split(/[^\p{L}\p{N}]+/u).join(" ")}`;
      row.hidden = words.length ? !words.every((word) => row.text.includes(` ${word}`)) : false;
      row.classList.toggle("first", first && !row.hidden);
      first &&= row.hidden;
    }
    section.hidden = words.length ? first : !mine;
    any ||= !section.hidden;
  }
  $("options").classList.toggle("finding", words.length > 0);
  $("settings-place").textContent = words.length ? t.search_results
    : dialog.querySelector(`section[data-category="${category}"] h2`).textContent;
  $("no-setting").hidden = any;
  $("no-setting").textContent = any ? "" : t.no_setting(field.value.trim());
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
  renderLanguage();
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

const renderLanguage = () => {
  for (const radio of document.getElementsByName("language")) radio.checked = radio.value === choice();
};

// the language changed: what this file wrote is written again, the open dialog stays where it is
export function relabelSettings() {
  listShortcuts();
  renderLanguage();
  if (!dialog.open) return;
  const top = $("options").scrollTop;
  const focused = $("options").contains(document.activeElement) ? document.activeElement.dataset.choice : null;
  // after a crash of the viewer, what it says stays as it was
  try {
    renderPressure();
    renderAbout();
  } catch (e) {
    console.warn("not said again in the new language", e);
  }
  show();
  $("options").scrollTop = top;
  if (focused) $("pressure-options").querySelector(`[data-choice="${focused}"]`)?.focus();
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
    // named for the search, which finds the English words too
    label.dataset.i18n = `pressure_${o.name}`;
    label.textContent = t[label.dataset.i18n];
    const desc = document.createElement("span");
    desc.className = "opt-desc";
    desc.dataset.i18n = `pressure_${o.name}_description`;
    desc.textContent = t[desc.dataset.i18n];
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
  // each language by its own name
  for (const [tag, name] of languages()) {
    const radio = Object.assign(document.createElement("input"), { type: "radio", name: "language", value: tag });
    const text = Object.assign(document.createElement("span"), { textContent: name, lang: tag });
    const label = document.createElement("label");
    label.append(radio, text);
    $("languages").append(label);
  }
  renderLanguage();
  for (const radio of document.getElementsByName("language")) radio.onchange = () => app.setLanguage(radio.value);
  modal(dialog, () => {
    if (!clearSearch()) return false;
    field.focus();
    return true;
  });
  field.oninput = show;
  dialog.addEventListener("keydown", (e) => {
    if (e.defaultPrevented || actionOf(e, "settings") !== "SearchSettings") return;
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
    app.copy([$("build").textContent, renderer, facts, navigator.userAgent].join("\n"), () => t.details_copied);
  };
}

export function chooseDock(value) {
  const choice = dialog.querySelector(`[name="dock"][value="${value}"]`);
  choice.checked = true;
  choice.onchange();
}
