// The layout of the page, read at every size of `oxnote-editor/contracts/layout.json`. The rules are those of the
// desktop (`oxnote-desktop/tests/automation/layout.rs`), in the same words.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");
const contract = require("../../crates/oxnote-editor/contracts/layout.json");

// runs in the page: opens every state in turn and answers which controls were found and which rules they break
async function read({ controls, states, profile, width, height }) {
  const { currentItem, rename } = await import("./tree.js");
  const $ = (selector) => document.querySelector(selector);
  const touch = matchMedia("(pointer: coarse)").matches;
  const viewer = window.oxnote.viewer();
  const lost = profile === "de";
  if (touch !== (profile === "touch") || innerWidth !== width || innerHeight !== height) throw Error("wrong viewport");
  const found = new Set();
  const issues = new Set();
  let state;
  // what is observed (sizes, rows in view) has been told by then
  const drawn = async () => {
    for (let i = 0; i < 2; i++) await new Promise((done) => requestAnimationFrame(done));
  };
  function fail(rule, id) {
    issues.add([profile, width, height, state, rule, id].join("/"));
  }
  function page() {
    if (document.documentElement.scrollWidth > width) fail("sideways", "page");
    const canvas = $("#canvas").getBoundingClientRect();
    for (const id of ["pane", "sync"]) {
      const panel = $("#" + id);
      const beside = !panel.hidden && getComputedStyle(panel).position !== "absolute";
      if (beside && Math.min(canvas.width, canvas.height) < 200) fail("canvas", id);
    }
  }
  function scan() {
    const boxes = [];
    for (const { id, web, state: inState, always, region, sync } of controls) {
      if (!web || inState !== state) continue;
      if (sync && (sync === "seen") !== lost) continue;
      const elements = [...document.querySelectorAll(web)].filter((el) => el.getClientRects().length);
      if (always && !elements.length) throw Error([profile, width, height, state].join("/") + ": missing " + id);
      for (const el of elements) {
        found.add(id);
        const row = id === "row" || id === "expand" || id === "add";
        const scroll = el.closest("#strip,#options,#menu,#tree,#sync");
        if (scroll) el.scrollIntoView({ block: "nearest", inline: "nearest", behavior: "instant" });
        // a link that wraps has a box per line
        const [r] = el.getClientRects();
        const hit = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
        if (r.left < -0.5 || r.top < -0.5 || r.right > width + 0.5 || r.bottom > height + 0.5) fail("outside", id);
        if (region) continue;
        if (!hit || !el.contains(hit)) fail("covered", id);
        if (row ? r.height < (touch ? 34 : 26) : Math.min(r.width, r.height) < (touch ? 44 : 32)) fail("small", id);
        for (const node of [el, ...el.querySelectorAll("*")]) {
          if (!node.clientWidth || node.closest("[data-hint],[data-hint-cut],[title]")) continue;
          if (node.textContent.trim() && (node.scrollWidth > node.clientWidth + 1 ||
            node.scrollHeight > node.clientHeight + 1)) fail("cut", id);
        }
        // where it lies in what scrolls, as each may have been read at another scroll position
        const x = r.x + (scroll?.scrollLeft ?? 0);
        const y = r.y + (scroll?.scrollTop ?? 0);
        for (const b of boxes) {
          if (scroll !== b.scroll || el.contains(b.el) || b.el.contains(el)) continue;
          if (Math.min(x + r.width, b.right) - Math.max(x, b.x) > 0.5 &&
              Math.min(y + r.height, b.bottom) - Math.max(y, b.y) > 0.5) fail("overlap", [b.id, id].sort().join("+"));
        }
        boxes.push({ el, scroll, id, x, y, right: x + r.width, bottom: y + r.height });
      }
    }
    page();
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
  for (state of states) {
    const before = found.size;
    switch (state) {
      case "plain":
        await pane(false);
        scan();
        break;
      case "list":
        await pane(true);
        if (!$(".entry.page")) throw Error("no page row");
        scan();
        if ($("#tree").scrollWidth > $("#tree").clientWidth + 1) fail("sideways", "tree");
        await search("#filter", "a");
        scan();
        $("#clear-filter").click();
        await pane(false);
        break;
      case "settings":
        $("#settings-button").click();
        await drawn();
        for (const category of document.querySelectorAll("#categories button")) {
          category.click();
          await drawn();
          scan();
        }
        await search("#setting-search", "a");
        scan();
        $("#clear-search").click();
        $("#close-settings").click();
        break;
      case "menu": {
        const { t } = window.oxLang;
        const sample = JSON.parse(viewer.sync_status(window.oxLang.lang(), false));
        sample.actions.unshift(lost ? { id: "mark_seen", icon: "tick", label: t.sync_mark_seen }
          : { id: "retry", icon: "sync", label: t.sync_retry_now });
        viewer.sync_status = () => JSON.stringify(sample);
        $("#sync-button").click();
        await drawn();
        scan();
        break;
      }
      case "sync":
        $("#menu button:last-child").click();
        await drawn();
        if ($("#sync").hidden) throw Error("no sync panel");
        scan();
        $("#close-sync").click();
        delete viewer.sync_status;
        break;
      case "rename":
        await pane(true);
        rename(currentItem().id);
        await drawn();
        scan();
        $(".entry.editing input").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
        await pane(false);
        break;
    }
    if (found.size === before) throw Error("no reading for " + state);
  }
  return { found: [...found], issues: [...issues] };
}

module.exports = async ({ start, pickFolder, check }) => {
  const root = path.resolve(__dirname, "../..");
  const dir = "target/webtest/hard";
  if (!fs.existsSync(path.join(root, dir))) {
    execFileSync("cargo", ["run", "--locked", "-q", "-p", "oxnote-store", "--example", "hard_notebooks", "--", dir],
      { cwd: root });
  }
  const { sizes, breakpoints, controls, states } = contract;
  const few = [[320, 568], [768, 1024], [1280, 800]];
  assert(few.every((size) => sizes.some((s) => String(s) === String(size))));
  const edges = breakpoints.web.flatMap((w) => [-1, 0, 1].map((d) => [w + d, 800]));
  const found = new Set();
  const issues = new Set();
  const cases = new Set();
  for (const touch of [false, true]) {
    const page = await start(touch);
    const cdp = await page.context().newCDPSession(page);
    try {
      await page.emulateMedia({ reducedMotion: "reduce" });
      for (const profile of touch ? ["touch"] : ["mouse", "de", "pseudo", "double", "long-titles", "scripts", "deep"]) {
        const hard = ["long-titles", "scripts", "deep"].includes(profile);
        if (hard || profile === "mouse" || touch) {
          await page.setViewportSize({ width: 1280, height: 800 });
          await pickFolder(page, dir + "/" + (hard ? profile : "one-page") + ".oxnote", { layout: true });
        }
        // the text size of the browser, which the widths in rem of the style sheet follow too
        await cdp.send("Page.setFontSizes", { fontSizes: { standard: profile === "double" ? 32 : 16 } });
        await page.evaluate((profile) => {
          window.oxLang.change(["de", "pseudo"].includes(profile) ? profile : "en");
          document.querySelector("#t-pen").click();
          return document.fonts.ready.then(() => true);
        }, profile);
        const wanted = profile === "mouse" ? [...sizes, ...edges] : hard ? [few[0], few[2]] : few;
        for (const [width, height] of wanted) {
          cases.add([profile, width, height].join("/"));
          await page.setViewportSize({ width, height });
          await page.waitForFunction(([w, h]) => innerWidth === w && innerHeight === h &&
            document.querySelector("#pen-row .color") && window.oxnote.quiet(), [width, height]);
          const result = await page.evaluate(read, { controls, states, profile, width, height });
          result.found.forEach((id) => found.add(id));
          result.issues.forEach((key) => issues.add(key));
        }
      }
    } finally {
      await page.close();
    }
  }
  for (const { id, web, missing } of controls) assert(web ? found.has(id) : missing, "missing " + id);
  // `profile/width/height` with `*` for any: every case it names must have the problem
  const named = (pattern) => {
    const parts = pattern.split("/");
    const some = [...cases].filter((c) => c.split("/").every((part, i) => parts[i] === "*" || parts[i] === part));
    assert(some.length, "no case " + pattern);
    return some;
  };
  const known = contract.known.filter((k) => k.host === "web").flatMap((k) => {
    assert(k.why && k.ids.length, "no reason: " + JSON.stringify(k));
    const except = (k.except ?? []).flatMap(named);
    const all = k.cases.flatMap(named).filter((c) => !except.includes(c));
    return k.ids.flatMap((id) => all.map((c) => [c, k.state, k.rule, id].join("/")));
  });
  const lines = (keys) => keys.sort().map((key) => "\n  " + key).join("");
  const fresh = lines([...issues].filter((key) => !known.includes(key)));
  const gone = lines(known.filter((key) => !issues.has(key)));
  assert(!fresh && !gone, `not known:${fresh}\nno longer there:${gone}\n`);
  check(true, "web layout at every size");
};
