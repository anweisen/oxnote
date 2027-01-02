// The tooltips. `data-hint` on an element is what its tooltip says, `data-hint-cut` what it says while the text of the
// element is cut off, and `data-action` the shortcut it shows with that. When and where one shows is in `hint.rs`, as on
// the desktop. Nothing here hears of a pointer that moves over the page.
import { Tooltips, tooltip_place } from "./pkg/oxnote_web.js";
import { capsOf, keysOf } from "./keys.js";
import { modalOpen } from "./modal.js";
import { MOTION } from "./pkg/values.js";

const BY = { mouse: 0, pen: 1, touch: 2 };
const SIDE = { top: 0, left: 2, right: 3 };
const BELOW = 0;

/** @type {Tooltips | null} */
let tips = null;
let box = null;
let busy = () => false;
// the element under the pointer that has one, and the number `tips` knows it by
let on = null;
let lastRaw = null;
const ids = new WeakMap();
let lastId = 0;
let timer = 0;
let shown = false;
// where the pointer was last seen, and how often it moved. Over the page that is not counted, but once after `dismiss`
let [x, y, moves] = [NaN, NaN, 0];
let listens = true;
let overPage = false;
// what was pressed, typed or scrolled while nothing had a tooltip is told before the next one
let owed = null;
// it came under a pointer that had not moved since
let refused = false;

const idOf = (el) => {
  if (!ids.has(el)) ids.set(el, ++lastId);
  return ids.get(el);
};
const cut = (el) => [el, ...el.querySelectorAll("*")].some((part) =>
  part.scrollWidth > part.clientWidth + 1 && part.clientWidth && getComputedStyle(part).overflowX !== "visible");
const saysOf = (el) => {
  if (el.dataset.hint) return { text: el.dataset.hint, cut: false };
  if (el.dataset.hintCut && cut(el)) return { text: el.dataset.hintCut, cut: true };
  return null;
};
const hostOf = (target) => (target instanceof Element ? target.closest("[data-hint], [data-hint-cut]") : null);
const hinting = (target) => {
  const el = hostOf(target);
  return el && saysOf(el) ? el : null;
};

const watch = new MutationObserver(() => shown && draw());

function hide() {
  if (!shown) return;
  shown = false;
  watch.disconnect();
  box.hidden = true;
  box.removeAttribute("popover");
}

// names of colours stand in the middle of sentences elsewhere
const sentence = (text) => text.replace(/^./u, (c) => c.toUpperCase());

function draw(fade = false) {
  const says = on?.isConnected && saysOf(on);
  if (!says) return hide();
  const text = says.cut ? says.text : sentence(says.text);
  box.replaceChildren(Object.assign(document.createElement("span"), { textContent: text }));
  if (keysOf(on.dataset.action)) box.append(capsOf(on.dataset.action));
  const opening = !shown;
  if (opening) {
    shown = true;
    box.hidden = false;
    // above a dialog only this way; without one Safari fills the end of the screen behind its bar for a popover
    if (modalOpen()) {
      box.popover = "manual";
      box.showPopover();
    }
    watch.observe(on, { attributeFilter: ["data-hint", "data-hint-cut", "data-action"] });
  }
  box.style.left = box.style.top = "0";
  const [c, size] = [on.getBoundingClientRect(), box.getBoundingClientRect()];
  const side = on.closest("#dock") ? SIDE[document.documentElement.dataset.dock] ?? BELOW : BELOW;
  const { clientWidth, clientHeight } = document.documentElement;
  const at = tooltip_place(c.x, c.y, c.width, c.height, size.width, size.height, clientWidth, clientHeight, side);
  if (!at) return hide();
  [box.style.left, box.style.top] = [`${at[0]}px`, `${at[1]}px`];
  if (opening && fade && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
    box.animate([{ opacity: 0 }, { opacity: 1 }], { duration: MOTION.tooltipShowMs, easing: MOTION.easeOut });
  }
}

function noteMove(e) {
  if (e.clientX === x && e.clientY === y) return false;
  moves++;
  [x, y] = [e.clientX, e.clientY];
  return true;
}

function ask(e) {
  if (owed !== null) tips.dismiss(owed);
  owed = null;
  const now = performance.now();
  const wait = tips.over(idOf(on), BY[e.pointerType] ?? BY.mouse, e.buttons > 0 || busy(), moves, now);
  refused = wait < 0 && !e.buttons && e.pointerType !== "touch";
  clearTimeout(timer);
  if (wait < 0) return;
  if (!wait) {
    hide();
    return draw();
  }
  const dueAt = Math.trunc(now) + wait;
  const fire = () => {
    const t = performance.now();
    if (tips.due(t)) return draw(true);
    const left = dueAt - t;
    if (left > 0) timer = setTimeout(fire, Math.ceil(left) + 1);
  };
  timer = setTimeout(fire, wait + 1);
}

function over(e) {
  noteMove(e);
  const raw = e.pointerType === "touch" ? null : hostOf(e.target);
  if (raw === lastRaw) return;
  lastRaw = raw;
  const el = raw && saysOf(raw) ? raw : null;
  if (el === on) return;
  const before = on;
  on = el;
  if (on) ask(e);
  // told after the next one, as that shows at once then
  if (before && tips.left(idOf(before), performance.now())) hide();
  if (on) return;
  clearTimeout(timer);
  refused = false;
}

function moved(e) {
  if (!noteMove(e)) return;
  if (refused && on) ask(e);
  if (overPage) listen(false);
}
function listen(yes) {
  if (listens === yes) return;
  listens = yes;
  if (yes) window.addEventListener("pointermove", moved, { capture: true, passive: true });
  else window.removeEventListener("pointermove", moved, true);
}

// a press, a key or a scroll, or something opened over it: none shows until the pointer comes onto a control again
export function dismissHint() {
  if (!tips) return;
  owed = moves;
  if (overPage) listen(true);
  if (!on) return;
  clearTimeout(timer);
  tips.dismiss(owed);
  owed = null;
  hide();
}

// `drags`: whether something is drawn or dragged
export function hintsInput({ stage, drags }) {
  busy = drags;
  tips = new Tooltips();
  box = Object.assign(document.createElement("div"), { id: "tooltip", hidden: true });
  box.setAttribute("aria-hidden", "true");
  document.body.append(box);
  listens = false;
  listen(true);
  stage.addEventListener("pointerenter", () => {
    overPage = true;
    listen(false);
  });
  stage.addEventListener("pointerleave", () => {
    overPage = false;
    listen(true);
  });
  document.addEventListener("pointerover", over, true);
  // out of the window
  document.addEventListener("pointerout", (e) => e.relatedTarget || over({ ...at(e), target: null }), true);
  for (const type of ["pointerdown", "keydown", "wheel", "scroll", "resize", "blur"]) {
    window.addEventListener(type, dismissHint, { capture: true, passive: true });
  }
  // the attributes of the control change by themselves, one that was built anew is looked for where the pointer is
  window.addEventListener("oxnote-language", () => queueMicrotask(() => {
    lastRaw = null;
    if (!shown || on?.isConnected) return;
    on = hinting(document.elementFromPoint(x, y));
    draw();
  }));
}

const at = ({ clientX, clientY, pointerType, buttons }) =>
  ({ clientX, clientY, pointerType, buttons });
