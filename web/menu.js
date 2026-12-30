// The app's one menu, and what asks for it: the right button, a long touch and the keyboard. The browser's own menu
// never opens.
import { icon } from "./icons.js";
import { actionOf, capsOf, keysOf } from "./keys.js";
import { modalOpen } from "./modal.js";

const LONG_PRESS_MS = 500;
const SLOP = 6;

let menu = null;
// what opens one for an element, and what the open one was opened for: {target, at}
let open = null;
let asked = null;
// its items, and whether it is made again right now
let shown = [];
let renewing = false;
// a pointer is down on it, and whether it is to be made again after that
let pressed = false;
let later = false;
let closed = null;
let renew = null;
let opener = null;
let typed = "";
let typedAt = 0;

export const menuOpen = () => !!menu;

// items: {label, icon, key, run, off, why, reason, danger, on} (`on`: chosen or not, for choices), "-", or
// {icons: [...]}; (x, y) in the window. `onClose` when it is gone, before the command runs
export function openMenu(items, { x, y, label, name, keyboard = false, onClose, renew: nextRenew }) {
  // two lines never meet, nor does one start or end the menu
  const kept = items.filter(Boolean)
    .filter((it, i, all) => it !== "-" || (i && all[i - 1] !== "-" && i < all.length - 1));
  if (renewing) {
    renewing = false;
    // looks as it did: only the commands are new
    const sameName = (menu.querySelector(".name")?.textContent ?? "") === (name ?? "");
    if (sameName && JSON.stringify(kept) === JSON.stringify(shown)) {
      const all = kept.flatMap((it) => it.icons ?? (it === "-" ? [] : it));
      menu.querySelectorAll("button").forEach((el, i) => (el.it = all[i]));
      [shown, closed, renew] = [kept, onClose, nextRenew ?? renew];
      menu.setAttribute("aria-label", label);
      return;
    }
    // what it marks stays marked
    if (kept.length) closed = null;
  }
  closeMenu(false);
  if (!kept.length) return onClose?.();
  shown = kept;
  opener = document.activeElement;
  closed = onClose;
  renew = nextRenew ?? null;
  menu = document.createElement("div");
  menu.id = "menu";
  menu.popover = "manual";
  menu.tabIndex = -1;
  menu.setAttribute("role", "menu");
  menu.setAttribute("aria-label", label);
  if (name) menu.append(Object.assign(document.createElement("div"), { className: "name", textContent: name }));
  for (const it of kept) {
    if (it === "-") menu.append(document.createElement("hr"));
    else if (it.icons) {
      const row = document.createElement("div");
      row.className = "icons";
      row.setAttribute("role", "group");
      row.append(...it.icons.map((one) => entry(one, true)));
      menu.append(row);
    } else menu.append(entry(it));
  }
  menu.onkeydown = keys;
  // inside a dialog, or it could not be reached
  const dialog = modalOpen();
  (dialog ?? document.body).append(menu);
  const mine = menu;
  dialog?.addEventListener("close", () => menu === mine && closeMenu(), { once: true });
  menu.showPopover();
  const { width, height } = menu.getBoundingClientRect();
  const [w, h] = [document.documentElement.clientWidth, document.documentElement.clientHeight];
  const left = x + width > w - 8 ? x - width : x;
  const top = y + height > h - 8 ? y - height : y;
  menu.style.left = `${Math.max(8, Math.min(left, w - width - 8))}px`;
  menu.style.top = `${Math.max(8, Math.min(top, h - height - 8))}px`;
  (keyboard ? menu.querySelector("button") : menu).focus({ preventScroll: true });
}

function entry(it, bare = false) {
  const el = document.createElement("button");
  el.type = "button";
  el.it = it;
  el.tabIndex = -1;
  el.setAttribute("role", it.on === undefined ? "menuitem" : "menuitemradio");
  if (it.on !== undefined) el.setAttribute("aria-checked", it.on);
  if (it.danger) el.className = "danger";
  if (it.off) el.setAttribute("aria-disabled", "true");
  if (it.off && it.reason) {
    el.dataset.hint = it.reason;
    el.setAttribute("aria-description", it.reason);
  }
  const keys = keysOf(it.action);
  if (keys) el.setAttribute("aria-keyshortcuts", keys.aria);
  if (bare) {
    el.dataset.hint = it.label;
    if (keys) el.dataset.action = it.action;
    el.setAttribute("aria-label", it.label);
    el.append(icon(it.icon));
  } else {
    if (it.on !== undefined && !it.on) el.append(Object.assign(document.createElement("span"), { className: "tick" }));
    else el.append(icon(it.on ? "tick" : it.icon)); // i18n-ok: icon name
    el.append(Object.assign(document.createElement("span"), { className: "text", textContent: it.label }));
    if (!el.dataset.hint) el.dataset.hintCut = it.label;
    if (it.off && it.why) el.append(Object.assign(document.createElement("span"), { className: "key", textContent: it.why }));
    else if (keys) el.append(capsOf(it.action));
  }
  el.onpointermove = () => document.activeElement !== el && el.focus({ preventScroll: true });
  el.onpointerleave = () => document.activeElement === el && menu?.focus({ preventScroll: true });
  el.onclick = () => {
    const it = current(el);
    if (!it || it.off) return;
    closeMenu();
    it.run();
  };
  return el;
}

export function closeMenu(restore = true) {
  if (!menu) return;
  const [el, done, back] = [menu, closed, opener];
  menu = closed = renew = opener = null;
  pressed = later = false;
  const inside = el.contains(document.activeElement);
  el.remove();
  if (restore && inside && back?.isConnected) back.focus({ preventScroll: true });
  done?.();
}

// the command of `el`. If something changed under the press, it is looked up again: what the menu was opened for can be
// gone, then nothing runs. One that is refused since then says why itself
function current(el) {
  if (!later) return el.it;
  const name = words(el);
  pressed = later = false;
  renewMenu();
  const now = menu && [...menu.querySelectorAll("button")].find((now) => words(now) === name)?.it;
  return now?.off ? el.it : now;
}

const words = (el) => el.getAttribute("aria-label") ?? el.querySelector(".text").textContent;

// what can be done may have changed: the open menu is made again where it looks different, or goes with its element.
// Never under a pointer: the click would be lost
export function renewMenu() {
  if (!menu) return;
  if (pressed) {
    later = true;
    return;
  }
  const { target, at } = asked;
  if (!target.isConnected) return closeMenu();
  const before = menu;
  const chosen = document.activeElement.closest("#menu button");
  const on = chosen && words(chosen);
  const back = opener;
  const check = renew;
  renewing = true;
  try {
    if (check) check();
    else open(target, at);
  } finally {
    // there is nothing to choose any more
    if (renewing) {
      renewing = false;
      closeMenu();
    }
  }
  if (menu === before) return;
  if (!menu) return back?.isConnected && back.focus({ preventScroll: true });
  opener = back;
  const same = [...menu.querySelectorAll("button")].find((el) => words(el) === on);
  (same ?? menu).focus({ preventScroll: true });
}

function keys(e) {
  const all = [...menu.querySelectorAll("button")];
  const at = all.indexOf(document.activeElement);
  const row = document.activeElement.closest(".icons");
  const step = (by) => {
    let i = at < 0 && by < 0 ? all.length : at;
    do i = (i + by + all.length) % all.length;
    // up and down leave a row of icons as a whole
    while (row && /Up|Down/.test(e.key) && all[i].closest(".icons") === row);
    return all[i];
  };
  let to = null;
  if (e.key === "Escape" || e.key === "Tab") closeMenu();
  else if (e.key === "ArrowDown" || (row && e.key === "ArrowRight")) to = step(1);
  else if (e.key === "ArrowUp" || (row && e.key === "ArrowLeft")) to = step(-1);
  else if (e.key === "Home") to = all[0];
  else if (e.key === "End") to = all.at(-1);
  else if ((e.key === "Enter" || e.key === " ") && at >= 0) {
    if (!e.repeat) all[at].click();
  } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
    typed = (e.timeStamp - typedAt < 600 ? typed : "") + e.key.toLowerCase();
    typedAt = e.timeStamp;
    const from = typed.length > 1 ? Math.max(at, 0) : at + 1;
    const text = (el) => words(el).toLowerCase();
    to = [...all.slice(from), ...all.slice(0, from)].find((el) => text(el).startsWith(typed));
  }
  to?.focus();
  e.preventDefault();
  e.stopPropagation();
}

// keeps a press from everything, with its moves, its release, its click and those of fingers that join it. It ends with
// the release, or where that may never be seen: another window, a hidden page, a pointer that is gone
export function swallow({ pointerId, pointerType }) {
  const ids = new Set([pointerId]);
  const all = new Set(ids);
  const pointers = ["pointerdown", "pointermove", "pointerup", "pointercancel", "lostpointercapture"];
  const mouse = ["mousedown", "mouseup", "click", "auxclick", "dblclick", "contextmenu"];
  const away = () => {
    for (const type of pointers) window.removeEventListener(type, keep, true);
    for (const type of mouse) window.removeEventListener(type, drop, true);
    window.removeEventListener("pointerdown", away, true);
    window.removeEventListener("blur", away);
    document.removeEventListener("visibilitychange", away);
  };
  const stop = () => {
    for (const type of pointers) window.removeEventListener(type, keep, true);
    // its click comes after the release and before the next press, on a busy page half a second later
    window.addEventListener("pointerdown", away, true);
    setTimeout(away, 1000);
  };
  const drop = (e) => {
    // the click of a key, a script or another pointer
    if (e.type === "click" && (!e.detail || (e.pointerId > 0 && !all.has(e.pointerId)))) return;
    e.stopImmediatePropagation();
    e.preventDefault();
  };
  const keep = (e) => {
    // the same pointer comes down again: its release was missed
    if (e.type === "pointerdown" && ids.has(e.pointerId)) return away();
    if (e.type === "pointerdown" && e.pointerType === pointerType) {
      ids.add(e.pointerId);
      all.add(e.pointerId);
    }
    if (!ids.has(e.pointerId)) return;
    if (e.type !== "lostpointercapture") e.stopImmediatePropagation();
    // no buttons in a move: the release happened where the page did not see it
    if (["pointerup", "pointercancel"].includes(e.type) || !e.buttons) ids.delete(e.pointerId);
    if (!ids.size) stop();
  };
  for (const type of pointers) window.addEventListener(type, keep, true);
  for (const type of mouse) window.addEventListener(type, drop, true);
  window.addEventListener("blur", away);
  document.addEventListener("visibilitychange", away);
}

// `open(target, {x, y, keyboard})` opens the menu for an element; `mayHold(e)`: whether a long touch there asks for it;
// `held(e)`: the menu took this touch
export function menuInput({ open: opens, mayHold, held }) {
  open = (target, at) => {
    asked = { target, at };
    opens(target, at);
  };
  let press = null;
  let timer = 0;
  let lastType = "mouse";
  let keyAt = -Infinity;
  const drop = () => {
    clearTimeout(timer);
    press = null;
  };
  const far = (e) => Math.hypot(e.clientX - press.x, e.clientY - press.y) > SLOP;

  window.addEventListener("pointerdown", (e) => {
    lastType = e.pointerType;
    drop();
    if (menu && !menu.contains(e.target)) {
      closeMenu();
      e.stopImmediatePropagation();
      return swallow(e);
    }
    if (menu) {
      pressed = true;
      return;
    }
    const at = { id: e.pointerId, x: e.clientX, y: e.clientY, target: e.target };
    if (e.pointerType === "touch") {
      if (!e.isPrimary || !mayHold(e)) return;
      press = { ...at, touch: true };
      const mine = press;
      // a frame later: after a busy moment the moves and the release of this touch may still be waiting
      timer = setTimeout(() => requestAnimationFrame(() => {
        if (press !== mine) return;
        const { target, x, y } = press;
        press = null;
        if (!target.isConnected) return;
        held(e);
        swallow(e);
        open(target, { x, y });
      }), LONG_PRESS_MS);
    // the side button of a pen erases
    } else if (e.button === 2 && e.pointerType !== "pen") press = at;
  }, true);
  window.addEventListener("pointermove", (e) => press?.id === e.pointerId && far(e) && drop(), true);
  window.addEventListener("pointercancel", drop, true);
  // after its click
  const lifted = () => pressed && setTimeout(() => {
    pressed = false;
    if (later) renewMenu();
    later = false;
  });
  window.addEventListener("pointerup", lifted, true);
  window.addEventListener("pointercancel", lifted, true);
  window.addEventListener("pointerup", (e) => {
    if (press?.id !== e.pointerId) return;
    const { target, x, y, touch } = press;
    drop();
    // the press is over for everybody else before the menu opens
    if (!touch) setTimeout(() => open(target, { x, y }));
  }, true);
  window.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    // the right button opens on release, touch by its own timer, a key below: left is Ctrl and click on a Mac
    const type = e.pointerType || lastType;
    if (type !== "mouse" || e.button !== 0 || !e.ctrlKey || performance.now() - keyAt < 500) return;
    press = { id: e.pointerId ?? 1, x: e.clientX, y: e.clientY, target: e.target };
  }, true);
  window.addEventListener("keydown", (e) => {
    if (menu || actionOf(e, "") !== "ContextMenu") return;
    e.preventDefault();
    e.stopImmediatePropagation();
    keyAt = performance.now();
    const el = document.activeElement;
    const r = el.getBoundingClientRect();
    open(el, { x: r.left + Math.min(24, r.width / 2), y: r.bottom, keyboard: true });
  }, true);
  window.addEventListener("wheel", (e) => menu && !menu.contains(e.target) && closeMenu(),
    { capture: true, passive: true });
  window.addEventListener("blur", () => closeMenu());
  window.addEventListener("resize", () => closeMenu());
}
