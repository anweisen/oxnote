// The layout of the page, read at every size of `oxnote-editor/contracts/layout.json`. The rules are those of the
// desktop (`oxnote-desktop/tests/automation/layout.rs`), in the same words.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");
const contract = require("../../crates/oxnote-editor/contracts/layout.json");

// what a state is opened on top of: what is wrong there already is told once
const BEFORE = { list: "plain", settings: "plain", menu: "plain", "menu-seen": "plain", sync: "plain",
  "sync-seen": "plain", filter: "list", rename: "list", "hovered-page": "list", "hovered-section": "list", here: "list",
  search: "settings", question: "plain", notice: "plain", more: "plain" };
const STATES = ["plain", "list", "hovered-page", "hovered-section", "here", "filter", "rename", "settings", "search",
  "menu", "sync", "menu-seen", "sync-seen", "more", "question", "notice"];
// more than fit into the highest window, so that the list scrolls
const PAGES = 60;

// runs in the page: opens every state in turn and answers which controls were found and which rules they break
async function read({ controls, mayCover, hidden, states, before, profile, width, height, lang }) {
  const { currentItem, rename, reveal } = await import("./tree.js");
  const { ask } = await import("./modal.js");
  const { notice, solved } = await import("./notices.js");
  const $ = (selector) => document.querySelector(selector);
  const touch = matchMedia("(pointer: coarse)").matches;
  const hovers = matchMedia("(hover: hover)").matches;
  const viewer = window.oxnote.viewer();
  if (touch !== (profile === "touch") || innerWidth !== width || innerHeight !== height) throw Error("wrong viewport");
  if (window.oxLang.lang() !== lang) throw Error("not in " + lang + ": built without PSEUDO=1?");
  const found = new Set();
  const covered = new Set();
  const issues = new Set();
  // what is observed (sizes, rows in view) has been told by then
  const drawn = async () => {
    for (let i = 0; i < 2; i++) await new Promise((done) => requestAnimationFrame(done));
  };
  const scale = profile === "double" ? 2 : 1;
  // `over`: what lies there, which has to be what the list names
  const named = (lists, state, id, over) => lists.some((v) => v.states.includes(state) && v.ids.includes(id) &&
    width / scale <= (v.up_to ?? Infinity) && (!v.by || !!over?.closest(v.by)));
  const box = (r) => ({ left: r.left, top: r.top, right: r.right, bottom: r.bottom });
  const meet = (a, b) => ({ left: Math.max(a.left, b.left), top: Math.max(a.top, b.top),
    right: Math.min(a.right, b.right), bottom: Math.min(a.bottom, b.bottom) });
  const beyond = (r, b, by) =>
    r.left < b.left - by || r.top < b.top - by || r.right > b.right + by || r.bottom > b.bottom + by;
  const view = { left: 0, top: 0, right: width, bottom: height };
  const scroller = (el) => el.closest("#strip,#options,#menu,#tree,#sync,#notices");
  const inner = (el) => {
    const r = el.getBoundingClientRect();
    const [left, top] = [r.left + el.clientLeft, r.top + el.clientTop];
    return { left, top, right: left + el.clientWidth, bottom: top + el.clientHeight };
  };

  // whether text of the control does not fit and no hint of its own tells the rest
  function cut(el) {
    const told = (node) => {
      for (let n = node; ; n = n.parentElement) {
        if (n.dataset.hint || n.dataset.hintCut || n.title) return true;
        if (n === el) return false;
      }
    };
    // what was typed into a field scrolls with its caret
    if (el.matches("input") && !el.value && el.placeholder && !told(el)) {
      const style = getComputedStyle(el);
      const pen = new OffscreenCanvas(1, 1).getContext("2d");
      pen.font = style.font;
      // the clientWidth of a field is without its padding
      const room = el.offsetWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
      return pen.measureText(el.placeholder).width > room + 1;
    }
    const texts = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    while (texts.nextNode()) {
      const text = texts.currentNode;
      if (!text.data.trim() || !text.parentElement.getClientRects().length || told(text.parentElement)) continue;
      const range = document.createRange();
      range.selectNodeContents(text);
      for (let n = text.parentElement; ; n = n.parentElement) {
        const inline = getComputedStyle(n).display === "inline";
        if (!inline) {
          // the letters may be higher than their line
          const room = inner(n);
          for (const r of range.getClientRects()) {
            const middle = (r.top + r.bottom) / 2;
            if (r.left < room.left - 1 || r.right > room.right + 1 || middle < room.top || middle > room.bottom) return true;
          }
          if (el.contains(n) && (n.scrollWidth > n.clientWidth + 1 || n.scrollHeight > n.clientHeight + 1)) return true;
        }
        // a link has no box of its own
        if (!inline && n.contains(el)) break;
      }
    }
    return false;
  }

  // one reading of what is there now
  let shots = 0;
  function look(state) {
    const shot = ++shots;
    const areas = [];
    for (const { id, web, region, sync } of controls) {
      if (!web || (sync && (sync === "seen") !== state.endsWith("-seen"))) continue;
      const elements = [...document.querySelectorAll(web)];
      elements.forEach((el, i) => {
        const rects = [...el.getClientRects()].map(box);
        if (!rects.length || getComputedStyle(el).visibility === "hidden") return;
        const scroll = scroller(el);
        const clip = scroll && scroll !== el ? inner(scroll) : view;
        const row = el.closest("#tree .entry");
        const place = row && row.getBoundingClientRect().top - $("#tree .rows").getBoundingClientRect().top;
        const part = row ? Math.round(place / row.offsetHeight) : i;
        const clipped = meet(clip, view);
        const seen = rects.map((r) => meet(r, clipped)).filter((r) => r.right - r.left >= 2 && r.bottom - r.top >= 2);
        const over = seen.map((r) => document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2))
          .filter((at) => !at || !el.contains(at));
        areas.push({ shot, id, part, region, el, scroll, clip, rects, seen, covered: !region && over.length > 0, over,
          whole: rects.every((r) => !beyond(r, clipped, 0.5)), cut: !region && cut(el) });
      });
    }
    return areas;
  }

  // reads what scrolls from its start to its end
  async function readings(state) {
    const inside = { list: "#tree", settings: "#options", sync: "#sync", menu: "#menu", more: "#menu", notice: "#notices" }[state.replace("-seen", "")];
    // without the arrows nobody can scroll the row of tools
    const arrows = !$("#previous").hidden || !$("#next").hidden;
    const scroll = state === "plain" ? arrows && $("#strip") : inside && $(inside);
    if (!scroll) return look(state);
    const side = state === "plain" ? ["scrollLeft", "clientWidth"] : ["scrollTop", "clientHeight"];
    const areas = [];
    scroll[side[0]] = 0;
    for (;;) {
      await drawn();
      areas.push(...look(state));
      const at = scroll[side[0]];
      scroll[side[0]] = at + Math.max(1, scroll[side[1]] / 2);
      if (Math.abs(scroll[side[0]] - at) < 0.5) break;
    }
    scroll[side[0]] = 0;
    await drawn();
    return areas;
  }

  async function scan(state, look = readings) {
    const own = new Map();
    const fail = (rule, id, part = "") => {
      const key = rule + "/" + id;
      if (!own.has(key)) own.set(key, new Set());
      own.get(key).add(part);
    };
    const areas = await look(state);
    const parts = {};
    for (const a of areas) (parts[a.id] ??= new Set()).add(a.part);
    const best = new Map();
    areas.forEach((a, i) => {
      const key = a.id + "#" + a.part;
      const old = best.get(key);
      if (!old || !old.whole || old.covered) best.set(key, a);
      if (a.clip !== view && a.rects.some((r) => r.left < a.clip.left - 0.5 || r.right > a.clip.right + 0.5) &&
        a.scroll.id !== "strip") fail("sideways", a.id, a.part);
      if (a.region) return;
      for (const b of areas.slice(0, i)) {
        // of one reading, in which each is there once
        if (b.region || b.shot !== a.shot) continue;
        if (a.el === b.el || a.el.contains(b.el) || b.el.contains(a.el)) continue;
        for (const r of a.seen) for (const s of b.seen) {
          const m = meet(r, s);
          const [wide, high] = [m.right - m.left, m.bottom - m.top];
          if (Math.min(wide, high) <= 0.5) continue;
          const may = [[a, b], [b, a]].filter(([x, y]) => named(mayCover, state, x.id, y.el));
          may.forEach(([{ id }]) => covered.add(state + "/" + id));
          const [one, other] = [a, b].map((x) => (parts[x.id].size > 1 ? `${x.id}#${x.part}` : x.id)).sort();
          if (!may.length) fail(`overlap=${Math.round(wide)}x${Math.round(high)}`, `${one}+${other}`);
        }
      }
    });
    const strip = $("#strip");
    // elsewhere it is cut only where the arrows show that it scrolls
    const wider = strip.scrollWidth > strip.clientWidth + 1;
    if (wider && $("#previous").hidden && $("#next").hidden) fail("outside", "strip");
    if (strip.scrollLeft !== 0) fail("scrolled", "strip");
    for (const { id, web, state: inState, at, count, sync } of controls) {
      if (!web || (sync && (sync === "seen") !== state.endsWith("-seen"))) continue;
      const when = at?.web ?? {};
      const above = (touch ? when.touch_above ?? when.above : when.above) ?? 0;
      const upTo = (touch ? when.touch_up_to ?? when.up_to : when.up_to) ?? Infinity;
      if (width / scale <= above || width / scale > upTo) continue;
      if (when.scrolls && strip.scrollWidth <= strip.clientWidth + 1) continue;
      // the list stays in these
      const listed = ["rename", "hovered-page", "hovered-section", "here"].includes(state) && "list";
      if (!["plain", state.replace("-seen", ""), listed].includes(inState)) continue;
      if (named(hidden, state, id)) continue;
      // where Settings have the whole window, nothing else is there
      if (inState === "plain" && ["settings", "search"].includes(state) && getComputedStyle($("main")).visibility === "hidden") continue;
      const rows = $("#tree .rows");
      // all of them only where the list is scrolled to its end
      const wanted = id === "row" && state === "list" ? Math.round(rows.getBoundingClientRect().height / $("#row-size").offsetHeight)
        : count?.web ?? 1;
      const there = parts[id]?.size ?? 0;
      if (there < wanted) fail("missing=" + (wanted - there), id);
      if (there && inState === state.replace("-seen", "")) found.add(id);
    }
    for (const a of best.values()) {
      // scrolled away, and read in the state that scrolls it
      const here = { plain: "strip", list: "tree", settings: "options", sync: "sync", menu: "menu", more: "menu" };
      const away = a.scroll && a.scroll.id !== here[state.replace("-seen", "")];
      if (!a.whole && !away) fail("outside", a.id, a.part);
      if (a.region) continue;
      if (a.covered) {
        if (a.over.every((at) => named(mayCover, state, a.id, at))) covered.add(state + "/" + a.id);
        else fail("covered", a.id, a.part);
      }
      // which fonts the system has for other scripts is not known
      if (a.cut && !(profile === "scripts" && a.id === "row")) fail("cut", a.id, a.part);
      const high = Math.min(...a.rects.map((r) => r.bottom - r.top));
      const wide = Math.max(...a.rects.map((r) => r.right - r.left));
      const row = ["row", "expand", "add", "add-hovered", "add-section", "here", "here-add", "notebook", "rename"].includes(a.id);
      // the arrow is narrow on both hosts, its row counts
      const side = a.id === "expand" ? high : Math.min(high, wide);
      // what its arrow and its button leave of it
      const inside = areas.filter((b) => b.shot === a.shot && b.el !== a.el && a.el.contains(b.el));
      const free = inside.reduce((n, b) => n - (b.rects[0].right - b.rects[0].left), wide);
      if (a.id === "row" && free < (touch ? 44 : 32)) fail("narrow=" + Math.round(free), a.id, a.part);
      if (side < (row ? (touch ? 34 : 26) : touch ? 44 : 32) - 0.01) fail("small=" + Math.round(side), a.id, a.part);
    }
    if (document.documentElement.scrollWidth > width) fail("sideways", "page");
    for (const name of ["tree", "options", "menu", "sync"]) {
      const el = $("#" + name);
      if (el?.getClientRects().length && el.scrollWidth > el.clientWidth + 1) fail("sideways", name);
    }
    const canvas = $("#canvas").getBoundingClientRect();
    for (const [id, name] of [["pane", "list"], ["sync", "sync"]]) {
      const panel = $("#" + id);
      const beside = !panel.hidden && getComputedStyle(panel).position !== "absolute";
      if (beside && Math.min(canvas.width, canvas.height) < 200) fail("canvas", name);
    }
    const place = [profile, width, height];
    for (const [key, bad] of own) {
      // a part is named if not all of them have the mistake
      const all = parts[key.split("/")[1]];
      const ids = all && all.size > 1 && all.size !== bad.size && !bad.has("") ? [...bad].map((p) => key + "#" + p) : [key];
      for (const id of ids) {
        let known = false;
        for (let s = before[state]; s; s = before[s]) known ||= issues.has([...place, s, id].join("/"));
        if (!known) issues.add([...place, state, id].join("/"));
      }
    }
  }

  function pane(open) {
    if ($("#pane").hidden === open) $("#navigation").click();
    if ($("#pane").hidden === open) throw Error("pane did not toggle");
    return drawn();
  }
  function search(selector, text) {
    const el = $(selector);
    el.value = text;
    el.dispatchEvent(new Event("input", { bubbles: true }));
    return drawn();
  }
  const section = () => {
    let item = currentItem();
    while (item.kind !== "section") item = item.parent;
    return item;
  };
  // the list opens and closes with the width
  await drawn();
  for (const state of states) {
    switch (state) {
      case "plain":
        await pane(false);
        await scan(state);
        break;
      case "list":
        await pane(true);
        if (!$(".entry.page")) throw Error("no page row");
        await scan(state);
        break;
      case "hovered-page":
      case "hovered-section": {
        // without a mouse nothing shows there
        if (!hovers) break;
        const next = () => [...document.querySelectorAll("#tree .entry")].find((el) => el.item.pos === currentItem().pos + 1);
        reveal(currentItem());
        await drawn();
        const item = state === "hovered-page" ? next().item : section();
        reveal(item);
        await drawn();
        const { x, y, width: wide, height: high } = item.el.getBoundingClientRect();
        await window.pointAt(x + wide / 2, y + high / 2);
        await drawn();
        if (!item.el.matches(":hover")) throw Error("not under the pointer: " + state);
        await scan(state);
        await window.pointAt(0, 0);
        $("#tree").scrollTop = 0;
        break;
      }
      case "here":
        $("#tree").scrollTop = section().pos * $("#row-size").offsetHeight + 5;
        await drawn();
        if ($("#here").hidden || $("#here .add").hidden) throw Error("no section stays on top");
        await scan(state);
        $("#tree").scrollTop = 0;
        await drawn();
        break;
      case "filter":
        await search("#filter", "a");
        await scan(state);
        $("#clear-filter").click();
        await drawn();
        break;
      case "rename":
        rename(currentItem().id);
        await drawn();
        await scan(state);
        $(".entry.editing input").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
        await pane(false);
        break;
      case "settings":
        $("#settings-button").click();
        await scan(state, async () => {
          const areas = [];
          for (const category of document.querySelectorAll("#categories button")) {
            category.click();
            await drawn();
            areas.push(...(await readings(state)));
          }
          return areas;
        });
        break;
      case "search":
        await search("#setting-search", "a");
        await scan(state);
        $("#clear-search").click();
        $("#close-settings").click();
        break;
      case "menu":
      case "menu-seen": {
        const { t } = window.oxLang;
        const action = state === "menu" ? { id: "retry", icon: "sync", label: t.sync_retry_now }
          : { id: "mark_seen", icon: "tick", label: t.sync_mark_seen };
        const { sync_status } = Object.getPrototypeOf(viewer);
        viewer.sync_status = (...args) => {
          const status = JSON.parse(sync_status.apply(viewer, args));
          // a short answer has none
          if (!status.actions) return JSON.stringify(status);
          status.actions = [action, ...status.actions.filter((a) => a.id !== action.id)];
          return JSON.stringify(status);
        };
        $("#sync-button").click();
        await drawn();
        await scan(state);
        break;
      }
      case "sync":
      case "sync-seen":
        $("#menu button:last-child").click();
        await drawn();
        if ($("#sync").hidden) throw Error("no sync panel");
        await scan(state);
        $("#close-sync").click();
        delete viewer.sync_status;
        await drawn();
        break;
      case "more": {
        // elsewhere the commands are in the bar
        if (width / scale > controls.find((c) => c.id === "more").at.web.up_to) break;
        $("#more").click();
        await drawn();
        await scan(state);
        $("#menu").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
        await drawn();
        break;
      }
      case "question": {
        // the longest one
        const { t } = window.oxLang;
        const why = t.edits_paused;
        ask(() => t.lose_title, () => t.lose_since_opened({ name: "Notebook", why }), () => t.lose_edits,
          { cancel: () => t.stay, other: () => t.save_and_open });
        await drawn();
        await scan(state);
        $("#ask button[value='']").click();
        break;
      }
      case "notice":
        notice(window.oxLang.t.edits_paused,
          { problem: true, about: "test", action: { label: window.oxLang.t.save_and_open, run() {} } });
        await drawn();
        await scan(state);
        solved("test");
        break;
    }
  }
  return { found: [...found], covered: [...covered], issues: [...issues] };
}

// in the page: pages below the open one, which stays open
async function fill(pages) {
  const { currentItem, itemOf, reveal } = await import("./tree.js");
  const { newPage } = await import("./shell.js");
  const { id } = currentItem();
  for (let i = 0; i < pages; i++) {
    newPage();
    document.querySelector(".entry.editing input").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  }
  reveal(itemOf(id));
  itemOf(id).el.querySelector(".label").click();
  if (currentItem().id !== id) throw Error("another page is open");
}

// the mistakes that are known, each case by its name; `sets` has names for lists of them
function knownOf(cases) {
  const all = [];
  for (const k of contract.known) {
    const text = JSON.stringify(k);
    assert(["desktop", "web"].includes(k.host), "no such host: " + text);
    assert(k.why && k.ids.length && k.cases.length, "no reason: " + text);
    if (k.host !== "web") continue;
    assert(STATES.includes(k.state), "no such state: " + text);
    assert(!k.rule.startsWith("missing"), "a control that is not there is no known mistake: " + text);
    const names = k.cases.flatMap((c) => contract.sets.web[c] ?? [c]);
    assert(names.length, "known nowhere: " + text);
    for (const name of names) {
      assert(cases.has(name), `no case ${name}: ${text}`);
      all.push(...k.ids.map((id) => [name, k.state, k.rule, id].join("/")));
    }
  }
  const twice = all.filter((key, i) => all.indexOf(key) !== i);
  assert(!twice.length, "named twice: " + twice);
  return all;
}

module.exports = async ({ start, pickFolder, check }) => {
  const root = path.resolve(__dirname, "../..");
  const dir = "target/webtest/hard";
  if (!fs.existsSync(path.join(root, dir))) {
    execFileSync("cargo", ["run", "--locked", "-q", "-p", "oxnote-store", "--example", "hard_notebooks", "--", dir],
      { cwd: root });
  }
  const { sizes, breakpoints, controls } = contract;
  const web = (lists) => lists.filter((v) => v.host === "web");
  const [mayCover, hidden] = [web(contract.may_cover), web(contract.hidden)];
  assert(mayCover.every((v) => v.by), "what lies over it?");
  assert([...mayCover, ...hidden].every((v) => v.why && v.ids.length && v.states.every((s) => STATES.includes(s))));
  const few = [[320, 568], [768, 1024], [1280, 800]];
  const touchSizes = [[320, 568], [390, 844], [768, 1024], [1280, 800]];
  assert(touchSizes.every((size) => sizes.some((s) => String(s) === String(size))));
  const edges = breakpoints.web.flatMap((w) => [-1, 0, 1].map((d) => [w + d, 800]));
  const found = new Set();
  const covered = new Set();
  const issues = new Set();
  const cases = new Set();
  // a page each: the first has half of the work
  await Promise.all([["mouse"], ["de", "pseudo", "double", "long-titles", "scripts", "deep"], ["touch"]].map(async (profiles) => {
    const touch = profiles[0] === "touch";
    const page = await start(touch);
    const cdp = await page.context().newCDPSession(page);
    try {
      await page.emulateMedia({ reducedMotion: "reduce" });
      await page.exposeFunction("pointAt", (x, y) => page.mouse.move(x, y));
      for (const profile of profiles) {
        const hard = ["long-titles", "scripts", "deep"].includes(profile);
        const lang = ["de", "pseudo"].includes(profile) ? profile : "en";
        if (hard || profile === profiles[0]) {
          await page.setViewportSize({ width: 1280, height: 800 });
          await pickFolder(page, dir + "/" + (hard ? profile : "one-page") + ".oxnote");
          await page.evaluate(fill, PAGES);
        }
        // the text size of the browser, which the widths in rem of the style sheet follow too
        await cdp.send("Page.setFontSizes", { fontSizes: { standard: profile === "double" ? 32 : 16 } });
        await page.evaluate((lang) => {
          window.oxLang.change(lang);
          document.querySelector("#t-pen").click();
          return document.fonts.ready.then(() => true);
        }, lang);
        const wanted = profile === "mouse" ? [...sizes, ...edges] : profile === "touch" ? touchSizes : hard ? [few[0], few[2]] : few;
        for (const [width, height] of wanted) {
          cases.add([profile, width, height].join("/"));
          await page.setViewportSize({ width, height });
          await page.waitForFunction(([w, h]) => innerWidth === w && innerHeight === h &&
            document.querySelector("#pen-row .color") && window.oxnote.quiet(), [width, height]);
          const result = await page.evaluate(read,
            { controls, mayCover, hidden, states: STATES, before: BEFORE, profile, width, height, lang });
          result.found.forEach((id) => found.add(id));
          result.covered.forEach((key) => covered.add(key));
          result.issues.forEach((key) => issues.add(key));
        }
      }
    } finally {
      await page.close();
    }
  }));
  if (process.env.OXNOTE_LAYOUT_ISSUES) {
    fs.writeFileSync(process.env.OXNOTE_LAYOUT_ISSUES, [...issues].sort().map((v) => v + "\n").join(""));
  }
  for (const { id, web, missing } of controls) assert(web ? found.has(id) : missing, "never there: " + id);
  const idle = mayCover.flatMap((v) => v.ids.filter((id) => !v.states.some((s) => covered.has(s + "/" + id))));
  assert(!idle.length, "never covered: " + idle);
  const known = knownOf(cases);
  const lines = (keys) => keys.sort().map((key) => "\n  " + key).join("");
  const fresh = lines([...issues].filter((key) => !known.includes(key)));
  const gone = lines(known.filter((key) => !issues.has(key)));
  assert(!fresh && !gone, `not known:${fresh}\nno longer there:${gone}\n`);
  check(true, "web layout at every size");
};
