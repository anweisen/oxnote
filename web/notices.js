// Short messages over the lower edge of the page. Results leave by themselves, problems stay until they are dismissed
// or solved. Nothing new appears while a pointer is down on the page.
import { icon } from "./icons.js";

const STAY_MS = 4000;
const box = document.getElementById("notices");
const waiting = [];
// by what they are about: {el, text}
const shown = new Map();
const dismissed = new Map();
let held = false;

// `about`: a later notice about the same thing takes its place. `again`: nobody asked, it was only tried once more, so
// it does not come back after it was dismissed. `action`: {label, run}, a button that also takes the notice away
export function notice(text, { problem = false, about = text, again = false, action = null } = {}) {
  if (again && dismissed.get(about) === text) return;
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
  const same = old?.text === text && old.problem === problem && old.action?.label === action?.label;
  if (same) return problem || old.stay();
  clearTimeout(old?.timer);
  const el = document.createElement("div");
  el.className = problem ? "notice" : "notice info";
  const words = document.createElement("span");
  words.textContent = text[0].toUpperCase() + text.slice(1);
  el.append(icon(problem ? "warning" : "tick"), words);
  const entry = { el, text, problem, action };
  entry.stay = () => {
    clearTimeout(entry.timer);
    entry.timer = setTimeout(() => leave(about), STAY_MS);
  };
  if (action) {
    const button = document.createElement("button");
    button.className = "action";
    button.textContent = action.label;
    button.onclick = () => {
      leave(about);
      action.run();
    };
    el.append(button);
  }
  if (problem) {
    const close = document.createElement("button");
    close.title = "Dismiss";
    close.setAttribute("aria-label", "Dismiss");
    close.append(icon("close"));
    close.onclick = () => {
      dismissed.set(about, text);
      leave(about);
    };
    el.append(close);
  } else {
    entry.stay();
    el.onpointerenter = () => clearTimeout(entry.timer);
    el.onpointerleave = entry.stay;
  }
  shown.set(about, entry);
  if (old) old.el.replaceWith(el);
  else box.append(el);
}

function leave(about) {
  const { el, timer } = shown.get(about);
  clearTimeout(timer);
  shown.delete(about);
  el.classList.add("leaving");
  setTimeout(() => el.remove(), 200);
}
