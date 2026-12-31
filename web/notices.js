// Short messages over the lower edge of the page. Results leave by themselves, problems stay until they are dismissed
// or solved. Nothing new appears while a pointer is down on the page.
import { icon } from "./icons.js";
import { moveFocus } from "./keys.js";

const STAY_MS = 4000;
const { t } = window.oxLang;
// texts are strings or what gives them in the language shown
const say = (text) => (typeof text === "function" ? text() : text);
// with a capital, but the app's name keeps its own
export const sentence = (text) => text.replace(/^(?!oxnote)./, (c) => c.toUpperCase());
const box = document.getElementById("notices");
const waiting = [];
// by what they are about: {el, text, problem, action, draw}
const shown = new Map();
const dismissed = new Map();
let held = false;

// the key of what says the same as `text` now, in whatever language it was told first
const known = (text) => {
  const found = [...shown].map(([about, entry]) => [about, entry.text])
    .concat(waiting.map((w) => [w[2], w[0]]), [...dismissed])
    .find(([, other]) => say(other) === say(text));
  return found ? found[0] : text;
};

// `about`: a later notice about the same thing takes its place. `again`: nobody asked, it was only tried once more, so
// it does not come back after it was dismissed. `action`: {label, run}, a button that also takes the notice away
export function notice(text, { problem = false, about = known(text), again = false, action = null } = {}) {
  if (again && say(dismissed.get(about)) === say(text)) return;
  dismissed.delete(about);
  if (!held) return put(text, problem, about, action);
  const at = waiting.findIndex((w) => w[2] === about);
  if (at >= 0) waiting.splice(at, 1);
  waiting.push([text, problem, about, action]);
}

export function solved(...abouts) {
  for (const about of abouts) {
    dismissed.delete(about);
    const at = waiting.findIndex((w) => w[2] === about);
    if (at >= 0) waiting.splice(at, 1);
    if (shown.has(about)) leave(about);
  }
}

// whether one about this is there, or comes when the pointer lifts
export const noticed = (about) => shown.has(about) || waiting.some((w) => w[2] === about);

export function holdNotices(on) {
  held = on;
  if (!on) for (const args of waiting.splice(0)) put(...args);
}

function put(text, problem, about, action) {
  const old = shown.get(about);
  const same = say(old?.text) === say(text) && old?.problem === problem && say(old.action?.label) === say(action?.label);
  if (same) return problem || old.stay();
  clearTimeout(old?.timer);
  const el = document.createElement("div");
  el.className = problem ? "notice" : "notice info"; // i18n-ok: CSS classes
  const words = document.createElement("span");
  el.append(icon(problem ? "warning" : "tick"), words); // i18n-ok: icon name
  // and again when the language changes
  const draws = [() => (words.textContent = sentence(say(text)))];
  const entry = { el, text, problem, action, draw: () => draws.forEach((draw) => draw()) };
  entry.stay = () => {
    clearTimeout(entry.timer);
    // the pointer also goes when the notice does
    if (shown.get(about) === entry) entry.timer = setTimeout(() => leave(about, entry), STAY_MS);
  };
  if (action) {
    const button = document.createElement("button");
    button.className = "action";
    draws.push(() => (button.textContent = say(action.label)));
    button.onclick = () => {
      if (leave(about, entry)) action.run();
    };
    el.append(button);
  }
  if (problem) {
    const close = document.createElement("button");
    draws.push(() => {
      close.dataset.hint = t.dismiss;
      close.setAttribute("aria-label", t.dismiss);
    });
    close.append(icon("close"));
    close.onclick = () => {
      if (leave(about, entry)) dismissed.set(about, text);
    };
    el.append(close);
  } else {
    el.onpointerenter = () => clearTimeout(entry.timer);
    el.onpointerleave = entry.stay;
  }
  entry.draw();
  shown.set(about, entry);
  if (!problem) entry.stay();
  if (old) {
    letGo(old.el);
    old.el.replaceWith(el);
  }
  else box.append(el);
}

window.addEventListener("oxnote-language", () => {
  for (const { draw } of shown.values()) draw();
});

const letGo = (el) => el.contains(document.activeElement) && moveFocus("turnsOff");

// false if it is `entry` no more: its buttons are there until it is gone
function leave(about, entry = shown.get(about)) {
  if (shown.get(about) !== entry) return false;
  clearTimeout(entry.timer);
  shown.delete(about);
  letGo(entry.el);
  entry.el.classList.add("leaving");
  setTimeout(() => entry.el.remove(), 200);
  return true;
}
