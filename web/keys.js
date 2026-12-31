// What keys do and how they are written: all of it is in the table of shortcuts of the wasm module. Only the keys that
// work the control with the focus (Enter, Escape, Tab, arrows, typing) are looked at by name in the other files.
import { shortcut, shortcuts } from "./pkg/oxnote_web.js";
import { FOCUS } from "./pkg/values.js";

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
// a screen reader works a control without a key or a pointer. Not a field: it gets a click from a press on its label
window.addEventListener("click", (e) => {
  if (e.isTrusted && !e.detail && !(e.target instanceof HTMLInputElement)) last = "key";
}, true);
window.addEventListener("focusin", () => (from = last), true);

export const focusedByKey = () => from === "key";
export const keyFocused = () => (from = "key");

const stage = document.getElementById("stage");
let typing = () => false;
// `is`: whether a text box is open on the page, which then has the keys
export const typesWhile = (is) => (typing = is);

export function focusPage() {
  const to = typing() ? document.getElementById("text-input") : stage;
  if (document.activeElement !== to) to.focus({ preventScroll: true });
}

// the page has it if `el` cannot: nobody ends on nothing
/** @param {any} el */
export function focusOn(el) {
  if (el?.isConnected && el !== document.body) {
    el.focus({ preventScroll: true });
    if (document.activeElement === el) return;
  }
  focusPage();
}

// A press on a button that is off takes the focus away and tells nobody but the element that had it. A menu and a
// dialog keep the keys as they are, and Tab may leave the page
window.addEventListener("focusout", (e) => {
  if (e.relatedTarget || last === "key") return;
  queueMicrotask(() => {
    const nothing = document.activeElement === document.body && document.hasFocus();
    if (nothing && !document.querySelector("#menu, dialog[open]")) focusPage();
  });
});

// Where the focus goes after `event`, which the last key or press did: the rule is `oxnote_ui::focus`. `inside` and
// `opener` give the element if it goes there
/** @param {keyof typeof FOCUS} event
 * @param {{inside?: () => any, opener?: () => any}} [places] */
export function moveFocus(event, places = {}) {
  focusOn(places[FOCUS[event][Number(last === "key")]]?.());
}

// turns a button on or off
/** @param {HTMLButtonElement} button
 * @param {boolean} on */
export function turnOn(button, on) {
  if (button.disabled === !on) return;
  if (!on && document.activeElement === button) moveFocus("turnsOff");
  button.disabled = !on;
}
