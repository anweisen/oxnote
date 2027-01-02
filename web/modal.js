// What the app's dialogs share: a press on the backdrop closes only if it began and ended there, Escape is asked for
// first, Tab stays inside, and no press or key gets through to the page.
import { dismissHint } from "./hints.js";
import { focusOn } from "./keys.js";
import { closeMenu } from "./menu.js";

/** @returns {any} */
const $ = (id) => document.getElementById(id);
const { t, live } = window.oxLang;

const outside = (dialog, { target, clientX: x, clientY: y }) => {
  if (target !== dialog) return false;
  const r = dialog.getBoundingClientRect();
  return x < r.left || x > r.right || y < r.top || y > r.bottom;
};

// what Tab stops at, in order: of the choices in a group only the one that is made
const stops = (dialog) =>
  [...dialog.querySelectorAll("button, input, select, textarea, a[href], [tabindex]")].filter((el) =>
    el.tabIndex >= 0 && !el.disabled && el.checkVisibility() &&
    (el.type !== "radio" || el.checked || !dialog.querySelector(`[name="${el.name}"]:checked`)));

function keepTab(dialog, e) {
  const all = stops(dialog);
  const end = e.shiftKey ? all[0] : all.at(-1);
  if (all.includes(document.activeElement) && document.activeElement !== end) return;
  e.preventDefault();
  (e.shiftKey ? all.at(-1) : all[0])?.focus();
}

// `escape`: returns true if there was something else for Escape to do than to close
export function modal(dialog, escape = () => false) {
  let began = false;
  dialog.addEventListener("pointerdown", (e) => (began = e.isPrimary && e.button === 0 && outside(dialog, e)));
  // the click of a drag from inside to the backdrop, or back, comes to the dialog as well
  dialog.addEventListener("click", (e) => {
    if (began && outside(dialog, e)) dialog.close();
    began = false;
  });
  dialog.addEventListener("keydown", (e) => {
    if (e.key === "Tab" && !e.defaultPrevented) keepTab(dialog, e);
    if (e.key !== "Escape" || e.isComposing || e.defaultPrevented) return;
    e.preventDefault();
    e.stopPropagation();
    if (!e.repeat && !escape()) dialog.close();
  });
  // the back gesture of a phone
  dialog.addEventListener("cancel", (e) => e.target === dialog && escape() && e.preventDefault());
}

// the open ones, the last one on top
let shown = [];

export function showModal(dialog) {
  closeMenu();
  dismissHint();
  shown = [...shown.filter((d) => d.open && d !== dialog), dialog];
  // the browser's own choice of what gets the focus scrolls the document in Safari
  dialog.autofocus = true;
  dialog.tabIndex = -1;
  dialog.showModal();
}

// the dialog that takes the input
export const modalOpen = () => shown.findLast((dialog) => dialog.open);

// one question at a time: `pending` is the one that is shown or waits for the one before it
let pending = null;

// ends the question that is shown
let decide = () => {};

// asks before something that cannot be taken back; resolves to "yes", "other" or "" (Cancel, Escape, the backdrop), for
// a button before any other input comes.
// `other`: a third answer. All texts are functions that give them in the language shown. `withdrawn`: gets a function that takes the question back, which is Cancel too
/** @param {Function} title
 * @param {Function} text
 * @param {Function} action
 * @param {{cancel?: () => string, other?: string | (() => string), withdrawn?: Function}} [options] */
export async function ask(title, text, action, { cancel = () => t.cancel, other = "", withdrawn } = {}) {
  let answer;
  const mine = { answered: new Promise((go) => (answer = go)), back: false, shown: false };
  const before = pending;
  pending = mine;
  const dialog = $("ask");
  withdrawn?.(() => {
    mine.back = true;
    if (mine.shown) dialog.close("");
  });
  await before?.answered;
  if (mine.back) {
    answer();
    return "";
  }
  live($("ask-title"), title);
  live($("ask-text"), text);
  const [no, third, yes] = dialog.querySelectorAll("button");
  live(no, cancel);
  live(third, other || (() => ""));
  third.hidden = !other;
  live(yes, action);
  dialog.returnValue = "";
  showModal(dialog);
  mine.shown = true;
  no.focus({ preventScroll: true });
  await new Promise(/** @param {(value?: unknown) => void} go */ (go) => {
    decide = go;
    // it comes in a task of its own, when the next question may be there already
    dialog.onclose = () => dialog.open || go();
  });
  mine.shown = false;
  // the browser gave it back to what had it, which may have been nothing
  focusOn(document.activeElement);
  answer();
  return dialog.returnValue;
}

export function askButtons() {
  const dialog = $("ask");
  modal(dialog);
  for (const button of dialog.querySelectorAll("button")) {
    button.onclick = () => {
      dialog.close(button.value);
      decide();
    };
  }
}
