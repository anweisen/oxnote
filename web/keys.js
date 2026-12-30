// What keys do and how they are written: all of it is in the table of shortcuts of the wasm module. Only the keys that
// work the control with the focus (Enter, Escape, Tab, arrows, typing) are looked at by name in the other files.
import { shortcut, shortcuts } from "./pkg/oxnote_web.js";

const { lang } = window.oxLang;
export const mac = /Mac|iP(hone|ad)/.test(navigator.platform);
let ready = false;
const tables = new Map();

// the wasm module runs now: screen readers get the keys of what has some, and `data-keys` shows its cap
export function keysReady() {
  ready = true;
  for (const el of document.querySelectorAll("[data-action]")) {
    const keys = keysOf(el.dataset.action);
    if (keys?.aria) el.setAttribute("aria-keyshortcuts", keys.aria);
  }
  for (const el of document.querySelectorAll("[data-keys]")) el.textContent = keysOf(el.dataset.keys).text;
}

// `kbd` of every key cap, in a row
export function caps(combo) {
  const el = Object.assign(document.createElement("span"), { className: "caps" });
  el.append(...combo.map((cap) => Object.assign(document.createElement("kbd"), { textContent: cap })));
  return el;
}
export const capsOf = (action) => caps(keysOf(action).caps);

const table = (of) => {
  if (!ready) return { groups: [], keys: {} };
  if (!tables.has(of)) tables.set(of, JSON.parse(shortcuts(of, mac)));
  return tables.get(of);
};

// what is held with the key, as one number
/** @returns {number} */
export const heldWith = (e) =>
  e.ctrlKey + 2 * e.metaKey + 4 * e.altKey + 8 * e.shiftKey + 16 * e.getModifierState("AltGraph");

// the name of the action of a key at a place: "page", "text" (a text box), "list" (the page list), "settings", or "" for
// what works everywhere
export const actionOf = (e, place) =>
  (ready && !e.isComposing && shortcut(place, e.key, e.code, heldWith(e))) || null;

// the groups and rows of the list of shortcuts
export const shortcutGroups = (of = lang()) => table(of).groups;
// {caps, aria, text} of an action, undefined without a key
export const keysOf = (action) => table(lang()).keys[action];

// Where the focus came from: a click on a button or a page leaves it there, but the keys that follow are for the tools,
// not for the control.
let last = "pointer";
let from = "key";
window.addEventListener("pointerdown", () => (last = from = "pointer"), true);
window.addEventListener("keydown", () => (last = "key"), true);
window.addEventListener("focusin", () => (from = last), true);
export const focusedByKey = () => from === "key";
export const keyFocused = () => (from = "key");
