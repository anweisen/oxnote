// One visit of measure.js to the web viewer: a browser of its own, one notebook, some groups of scenarios. What starts
// and ends each time is written down in docs/research/interface-baseline.md; change both together.
//
// A time ends when Chromium presents the frame that shows the result, read from its own frame trace. An agent in the
// page only says in which frame that was: it looks after each frame whether what is waited for is there. It asks for
// every frame, as a page in use has them anyway. Nothing of the app is changed.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");
const zlib = require("node:zlib");

const TYPES = {
  ".css": "text/css",
  ".html": "text/html",
  ".js": "text/javascript",
  ".json": "application/json",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".ttf": "font/ttf",
  ".wasm": "application/wasm",
};
const FRAME_MS = 1000 / 60;
const CATEGORIES = ["blink.user_timing", "disabled-by-default-devtools.timeline.frame"];
const WINDOW = { width: 1280, height: 800 };

const files = (dir) =>
  fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const at = path.join(dir, e.name);
    return e.isDirectory() ? files(at) : [at];
  });

// serves the built folder as a release server does: compressed answers do not matter on one machine, but a second start
// may ask whether its copy is still good
async function serve(dir, notebooks) {
  const asked = new Set();
  const server = http.createServer((req, res) => {
    const url = decodeURIComponent(new URL(req.url, "http://x").pathname);
    const [, top, ...rest] = url.split("/");
    const base = { web: dir, notebooks }[top];
    const file = base && path.join(base, ...rest);
    if (!file?.startsWith(base) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) return res.writeHead(404).end();
    if (top === "web") asked.add(rest.join("/"));
    const { mtimeMs, size } = fs.statSync(file);
    const etag = `"${mtimeMs}-${size}"`;
    const head = { "content-type": TYPES[path.extname(file)] ?? "application/octet-stream", "cache-control": "no-cache", etag };
    if (req.headers["if-none-match"] === etag) return res.writeHead(304, head).end();
    res.writeHead(200, head);
    fs.createReadStream(file).pipe(res);
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return { asked, url: `http://127.0.0.1:${server.address().port}`, close: () => server.close() };
}

// runs in the page before its own scripts
function agent() {
  const m = (window.__m = { frame: 0, waits: [], draws: [], streams: [], heap: 0 });
  let at = 0;
  const loop = () => {
    performance.mark("frame");
    at = performance.now();
    if (probe) probe.style.width = `${m.frame % 2}px`;
    requestAnimationFrame(loop);
  };
  // Looks when the page is laid out and about to be painted: what is there now is in this frame, and nothing else is.
  // An observer runs then, if the size of something changed.
  const look = () => {
    m.frame++;
    m.heap = Math.max(m.heap, performance.memory?.usedJSHeapSize ?? 0);
    m.waits = m.waits.filter((w) => {
      if (w.from === null || !w.there()) return true;
      w.done({ from: w.from, at });
      return false;
    });
    for (const s of m.streams) {
      if (s.open.length && s.there()) s.done.push(...s.open.splice(0).map((from) => ({ from, at })));
    }
  };
  let probe = null;
  let observer = null;
  // observers run in the order they were made: again after those of the page
  m.last = () => {
    observer?.disconnect();
    probe ??= document.documentElement.appendChild(document.createElement("i"));
    probe.style.cssText = "position: fixed; height: 1px; visibility: hidden; contain: strict";
    observer = new ResizeObserver(look);
    observer.observe(probe);
  };
  const root = () => (document.documentElement ? m.last() : setTimeout(root));
  root();
  requestAnimationFrame(loop);
  for (const type of ["pointerdown", "pointermove", "pointerup", "keydown", "wheel"]) {
    window.addEventListener(type, (e) => {
      if (!e.isTrusted) return;
      for (const w of m.waits) if (w.type === type) w.from ??= e.timeStamp;
      const samples = type === "pointermove" ? e.getCoalescedEvents() : [e];
      for (const s of m.streams) if (s.type === type) s.open.push(...samples.map((one) => one.timeStamp));
    }, { capture: true, passive: true });
  }
  // `type`: the first event of this kind starts the time, "now": this call does
  m.expect = (type, there) => {
    m.result = new Promise((done) => m.waits.push({ type, there, done, from: type === "now" ? performance.now() : null }));
  };
  m.stream = (type, there) => m.streams.push({ type, there, open: [], done: [] });
  m.streamed = () => m.streams.splice(0).flatMap((s) => {
    if (s.open.length) throw new Error(`${s.open.length} of ${s.type} are not shown`);
    return s.done;
  });
  m.shown = (el) => !!el?.checkVisibility({ opacityProperty: true, visibilityProperty: true });
  m.title = () => document.getElementById("identity").textContent;
  // the viewer drew after `since`, with this page (or any)
  m.drew = (since, title) => {
    const last = m.draws.at(-1);
    return !!last && last.at > since && (title === undefined || last.title === title);
  };
  m.listFull = () => {
    const r = document.getElementById("tree").getBoundingClientRect();
    return [r.top + 4, r.bottom - 4].every((y) => document.elementFromPoint(r.left + 60, y)?.closest(".entry, #here"));
  };
  // every size follows from the same width, and the canvas has a picture of it
  m.sized = (width) => {
    const stage = document.getElementById("stage").getBoundingClientRect();
    const canvas = document.getElementById("canvas");
    return innerWidth === width && Math.abs(stage.right - width) < 1 && m.drew(m.sizeAt ?? 0) &&
      Math.abs(canvas.width - stage.width * devicePixelRatio) < 2;
  };
  window.addEventListener("resize", () => (m.sizeAt = performance.now()), true);
  m.watch = async () => {
    m.last();
    const { Viewer } = await import("./pkg/oxnote_web.js");
    const real = Viewer.prototype.frame;
    Viewer.prototype.frame = function (...a) {
      const out = real.apply(this, a);
      m.draws.push({ at: performance.now(), title: m.title() });
      if (m.draws.length > 400) m.draws.splice(0, 200);
      return out;
    };
  };
}

// when the frame that ran at a time of the page was presented, and when any was
function presentations(trace) {
  const events = JSON.parse(trace).traceEvents.sort((a, b) => a.ts - b.ts);
  const marks = events.filter((e) => e.name === "frame" && e.cat.includes("user_timing"));
  const pid = marks[0].pid;
  const open = new Map();
  const frames = [];
  const shown = [];
  for (const e of events) {
    if (e.pid !== pid || !e.cat.includes("timeline.frame")) continue;
    const id = e.id2?.local;
    if (e.name === "PipelineReporter" && e.ph === "b") {
      open.set(id, { state: e.args.frame_reporter?.state });
    } else if (open.has(id)) {
      const f = open.get(id);
      if (e.name === "SendBeginMainFrameToCommit") f[e.ph] = e.ts;
      if (e.name === "SubmitCompositorFrameToPresentationCompositorFrame" && e.ph === "e") f.shown = e.ts;
      if (e.name === "PipelineReporter" && e.ph === "e") {
        open.delete(id);
        if (f.shown) shown.push(f.shown);
        if (f.b && f.e) frames.push(f);
      }
    }
  }
  frames.sort((a, b) => a.b - b.b);
  shown.sort((a, b) => a - b);
  // a page has a clock of its own; a trace over more than one load gives one per load
  const loads = new Map();
  for (const { ts, args } of marks) loads.set(args.data.navigationId, ts - args.data.startTime * 1000);
  return {
    loads: [...loads.values()],
    // when the picture of what was done at `at` was on screen, both in ms of the page
    of(at, load = this.loads.at(-1)) {
      const ts = load + at * 1000;
      const i = frames.findIndex((one) => one.e >= ts);
      // nothing new to show: it is there already
      if (frames[i]?.state === "STATE_NO_UPDATE_DESIRED") return at;
      const f = frames.slice(i).find((one) => one.shown);
      assert.ok(i >= 0 && f, "the frame is in the trace");
      return (f.shown - load) / 1000;
    },
    // pictures a display of 60 Hz did not get between two times, and how many it had room for
    missed(from, to, load = this.loads.at(-1)) {
      const at = [...new Set(shown)].map((ts) => (ts - load) / 1000).filter((t) => t >= from && t <= to);
      let missed = 0;
      for (let i = 1; i < at.length; i++) missed += Math.max(0, Math.round((at[i] - at[i - 1]) / FRAME_MS) - 1);
      return [missed, missed + at.length];
    },
  };
}

class Session {
  constructor(browser, context, page, cdp, server) {
    Object.assign(this, { browser, context, page, cdp, server, out: [], phase: 0 });
  }

  // what `run` collects is timed with the trace of its frames
  async traced(run) {
    const collected = [];
    await this.browser.startTracing(this.page, { categories: CATEGORIES });
    let trace;
    try {
      await run(collected);
      await this.quiet();
      // a frame is in the trace only when it has been presented, which takes several more on a busy machine
      await this.frames(20);
    } finally {
      trace = await this.browser.stopTracing();
    }
    const shown = presentations(trace);
    for (const { name, times, load, missed, work } of collected) {
      const values = times.map(({ from, at }) => shown.of(at, shown.loads[load] ?? undefined) - from);
      const first = Math.min(...times.map((t) => t.from));
      const last = Math.max(...times.map((t) => t.at));
      this.add(name, "ms", values, missed && { frames: shown.missed(first, last) }, work && { work });
    }
  }

  add(scenario, unit, values, ...more) {
    this.out.push(Object.assign({ scenario, unit, values }, ...more.filter(Boolean)));
  }

  // nothing is drawn or loaded any more; then up to one frame on, so that input meets the frames at any moment
  async quiet() {
    await this.page.waitForFunction(() => !window.oxnote || window.oxnote.quiet(), null, { polling: 5 });
    await this.frames(2);
    this.phase = (this.phase + 0.618) % 1;
    await new Promise((go) => setTimeout(go, this.phase * FRAME_MS));
  }

  async frames(n) {
    const end = n + await this.page.evaluate(() => window.__m.frame);
    await this.page.waitForFunction((end) => window.__m.frame >= end, end, { polling: 5 });
  }

  async busy() {
    const { metrics } = await this.cdp.send("Performance.getMetrics");
    return metrics.find((m) => m.name === "TaskDuration").value * 1000;
  }

  // from the first event of `type` that `act` causes to the frame in which `there(arg)` holds
  async once(type, there, arg, act) {
    await this.quiet();
    const busy = await this.busy();
    await this.page.evaluate(`window.__m.expect(${JSON.stringify(type)}, () => (${there})(${JSON.stringify(arg)}))`);
    await act?.();
    const time = await this.page.evaluate(() => Promise.race([
      window.__m.result,
      new Promise((_, no) => setTimeout(() => no(new Error("does not show")), 60000)),
    ])).catch((e) => {
      throw new Error(`${there} ${JSON.stringify(arg)}: ${e.message}`);
    });
    return { ...time, work: (await this.busy()) - busy };
  }

  size(width) {
    return this.cdp.send("Emulation.setDeviceMetricsOverride", {
      width, height: WINDOW.height, deviceScaleFactor: 1, mobile: false,
    });
  }

  async open(notebook) {
    const { page } = this;
    await page.evaluate(async (list) => {
      await window.__m.watch();
      window.__oxnoteFs.seed(await Promise.all(list.map(async ({ url, path }) =>
        ({ path, bytes: new Uint8Array(await (await fetch(url)).arrayBuffer()) }))));
      window.oxnote.setTool("pen");
    }, notebook);
    // the page that is open, its row and a picture of it
    const there = () => {
      const row = document.querySelector("#tree .page.selected, #tree [aria-current]");
      return !!row && window.__m.drew(0, window.__m.title()) && window.__m.title() !== "oxnote";
    };
    return this.once("pointerup", there, null, () => page.click("label:has(#pick-folder)"));
  }

  // from the press of the pen to its first point on the page; the stroke is ended
  async point(x, y) {
    const { page } = this;
    await page.mouse.move(x, y);
    await this.quiet();
    await page.evaluate(() => (window.__m.pressed = Infinity) && window.addEventListener("pointermove", () =>
      (window.__m.pressed = performance.now()), { capture: true, once: true }));
    const time = await this.once("pointerdown", () => window.__m.drew(window.__m.pressed), null, async () => {
      // `quiet` in `once` came between: the listener above must not have run
      await page.mouse.down();
      await page.mouse.move(x + 6, y + 3);
    });
    const before = await page.evaluate(() => window.oxnote.viewer().op_count());
    await page.mouse.up();
    assert.equal(await page.evaluate(() => window.oxnote.viewer().op_count()) > before, true, "a stroke is written");
    return time;
  }
}

async function begin(playwright, server, { slow }) {
  const browser = await playwright.chromium.launch({
    channel: "chromium",
    args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--lang=en-US", "--enable-precise-memory-info"],
  });
  const context = await browser.newContext({ viewport: WINDOW });
  await context.addInitScript({ path: path.join(__dirname, "fs-stub.js") });
  await context.addInitScript(agent);
  const page = await context.newPage();
  page.setDefaultTimeout(process.env.QUICK ? 5000 : 60000);
  const cdp = await context.newCDPSession(page);
  await cdp.send("Performance.enable");
  if (slow > 1) await cdp.send("Emulation.setCPUThrottlingRate", { rate: slow });
  return new Session(browser, context, page, cdp, server);
}

const mean = (times) => times.reduce((sum, t) => sum + t.work, 0) / times.length;

const groups = {
  // Every start has a browser of its own; its second one finds the files and the compiled code of the first.
  async start(s, notebook) {
    // seen from the start of the load, the zero of the page's own clock
    await s.page.addInitScript(() => {
      const m = window.__m;
      m.firsts = [];
      const wait = (there) => new Promise((done) => m.waits.push({ there, done, from: 0 }));
      m.firsts.push(wait(() => m.shown(document.getElementById("settings-button"))));
      m.firsts.push(wait(() => {
        const open = document.getElementById("settings")?.open;
        if (!open) document.getElementById("settings-button")?.click();
        return open;
      }));
    });
    for (const kind of ["cold", "warm"]) {
      await s.traced(async (out) => {
        const { page } = s;
        await page.goto(`${s.server.url}/web/index.html?webgl`);
        const [picture, control] = await page.evaluate(() => Promise.all(window.__m.firsts));
        const add = (name, time) => out.push({ name: `${name}, ${kind}`, times: [time] });
        add("start: first picture", picture);
        add("start: first control that answers", control);
        await page.keyboard.press("Escape");
        add("open the notebook: its page is there", await s.open(notebook));
        const { x, y } = await page.locator("#stage").boundingBox();
        add("first point of the first stroke", await s.point(x + 300, y + 300));
        add("first point of the next stroke", await s.point(x + 300, y + 340));
      });
    }
  },

  async page(s, _, { ink }) {
    const { page } = s;
    const selected = await page.evaluate(() => window.__m.title());
    const titles = await page.$$eval("#tree .page", (els) => els.map((el) => el.textContent));
    const at = titles.indexOf(selected);
    assert.ok(at >= 0, "the open page is in the list");
    const near = titles.slice(at, at + 8);
    assert.ok(near.length > 1, "more than one page");
    await s.traced(async (out) => {
      const [picture, whole] = [new Map(), new Map()];
      for (let i = 1; i <= (ink ? 6 : 10); i++) {
        const title = near[i % near.length];
        const row = page.locator("#tree .page").nth(at + (i % near.length));
        const first = await s.once("pointerup", (title) => window.__m.title() === title && window.__m.drew(0, title),
          title, () => row.click());
        const all = await s.once("now", () => window.oxnote.quiet(), null);
        const name = !ink ? "change of page" : title === "Written" ? "to the page with 20,000 strokes" : "to an empty page";
        picture.set(name, [...(picture.get(name) ?? []), first]);
        if (title === "Written") whole.set(name, [...(whole.get(name) ?? []), { ...all, from: first.from }]);
      }
      for (const [name, times] of picture) out.push({ name: `${name}: first picture`, times, work: mean(times) });
      for (const [name, times] of whole) out.push({ name: `${name}: nothing left to do`, times });
    });
  },

  async type(s, _, { one }) {
    const { page } = s;
    await s.traced(async (out) => {
      const times = [];
      for (const word of one ? ["pag", "pag", "pag", "pag"] : ["abc", "nor", "tie", "que"]) {
        await page.click("#filter");
        for (let i = 1; i <= word.length; i++) {
          times.push(await s.once("keydown", (typed) => {
            const hit = document.querySelector("#tree mark");
            return document.getElementById("filter").value === typed && hit?.textContent.toLowerCase() === typed;
          }, word.slice(0, i), () => page.keyboard.press(word[i - 1])));
        }
        await page.keyboard.press("Escape");
        await s.quiet();
      }
      out.push({ name: "a letter in the search", times, work: mean(times) });

      const [fields, letters, names] = [[], [], []];
      for (let i = 0; i < 3; i++) {
        await page.locator("#tree .page.selected, #tree [aria-current]").first().focus();
        fields.push(await s.once("keydown", () => window.__m.shown(document.querySelector("#tree input")), null,
          () => page.keyboard.press("F2")));
        const name = `x${i}yz`;
        for (let k = 1; k <= name.length; k++) {
          letters.push(await s.once("keydown", (typed) => document.querySelector("#tree input")?.value === typed,
            name.slice(0, k), () => page.keyboard.press(name[k - 1])));
        }
        names.push(await s.once("keydown", (name) => window.__m.title() === name && !document.querySelector("#tree input") &&
          document.querySelector("#tree .page.selected, #tree [aria-current]")?.textContent === name, name,
        () => page.keyboard.press("Enter")));
      }
      out.push({ name: "F2 opens the field for a name", times: fields, work: mean(fields) });
      out.push({ name: "a letter in a name", times: letters, work: mean(letters) });
      out.push({ name: "Enter: the new name is in the list and above", times: names, work: mean(names) });
    });
  },

  async list(s) {
    const { page, cdp } = s;
    const box = await page.locator("#tree").boundingBox();
    const [x, y] = [box.x + 100, box.y + 300];
    await page.mouse.move(x, y);
    await s.traced(async (out) => {
      const all = [];
      const busy = await s.busy();
      await page.evaluate(() => {
        const tree = document.getElementById("tree");
        let top = tree.scrollTop;
        let still = 0;
        // the browser may have moved the list before the page hears of the wheel
        window.__m.stream("wheel", () => {
          still = tree.scrollTop === top ? still + 1 : 0;
          top = tree.scrollTop;
          return (!still || still > 1) && window.__m.listFull();
        });
      });
      // a turn of the wheel in each frame, back not as far as down: at the top nothing would move
      for (let i = 0; i < 50; i++) {
        const sent = Date.now();
        const deltaY = i < 30 ? 78 : -78;
        all.push(cdp.send("Input.dispatchMouseEvent", { type: "mouseWheel", x, y, deltaX: 0, deltaY }));
        await new Promise((go) => setTimeout(go, FRAME_MS - (Date.now() - sent)));
      }
      await Promise.all(all);
      await s.quiet();
      const times = await page.evaluate(() => window.__m.streamed());
      out.push({ name: "scrolling the list", times, missed: true, work: ((await s.busy()) - busy) / 50 });

      const jumps = [];
      await page.locator("#tree .page.selected, #tree [aria-current]").first().focus();
      for (let i = 0; i < 6; i++) {
        jumps.push(await s.once("keydown", (end) => {
          const tree = document.getElementById("tree");
          const at = end ? tree.scrollHeight - tree.clientHeight : 0;
          return Math.abs(tree.scrollTop - at) < 40 && window.__m.listFull();
        }, i % 2 === 0, () => page.keyboard.press(i % 2 ? "Home" : "End")));
      }
      out.push({ name: "jump to the end or the start of the list", times: jumps, work: mean(jumps) });
    });
  },

  async resize(s) {
    const { page } = s;
    const sweep = async (from, to) => {
      const times = [];
      const step = Math.sign(to - from) * 20;
      for (let width = from + step; Math.sign(to - width) !== -Math.sign(step); width += step) {
        times.push(await s.once("now", (width) => window.__m.sized(width), width, () => s.size(width)));
      }
      return times;
    };
    const both = async (out, name) => {
      const narrower = await sweep(WINDOW.width, 600);
      const wider = await sweep(600, WINDOW.width);
      out.push({ name: `narrower${name}`, times: narrower, work: mean(narrower) });
      out.push({ name: `wider${name}`, times: wider, work: mean(wider) });
    };
    await s.traced((out) => both(out, ""));
    await page.click("#settings-button");
    await s.traced((out) => both(out, ", settings open"));
    assert.ok(await page.evaluate(() => document.getElementById("settings").open), "the settings stay open");
    await page.keyboard.press("Escape");
    // a menu closes with the first step
    await s.traced(async (out) => {
      const times = [];
      for (const [from, to] of [[980, 940], [940, 980], [690, 650], [650, 690], [1140, 1100], [1100, 1140]]) {
        await s.size(from);
        await s.quiet();
        await page.click("#touch", { button: "right" });
        await page.waitForSelector("#menu");
        times.push(await s.once("now", (to) => window.__m.sized(to) && !document.getElementById("menu"), to, () => s.size(to)));
      }
      out.push({ name: "over a change of the layout, menu open", times, work: mean(times) });
    });
    await s.size(WINDOW.width);
  },

  async panels(s) {
    const { page } = s;
    const panels = [
      ["settings", "#settings-button", "#settings .window"],
      ["menu of the sync button", "#sync-button", "#menu"],
      ["menu of the touch switch (right click)", "#touch", "#menu"],
      ["page list", "#navigation", "#pane"],
    ];
    await s.traced(async (out) => {
      for (const [name, button, panel] of panels) {
        const times = [];
        for (let i = 0; i < 5; i++) {
          if (panel === "#pane") {
            await page.click(button);
            await page.waitForSelector(panel, { state: "hidden" });
          }
          const right = button === "#touch";
          times.push(await s.once(right ? "pointerdown" : "pointerup",
            (panel) => window.__m.shown(document.querySelector(panel)), panel,
            () => page.click(button, { button: right ? "right" : "left" })));
          if (panel === "#pane") continue;
          await page.keyboard.press("Escape");
          await page.waitForSelector(panel, { state: "hidden" });
        }
        out.push({ name: `open: ${name}`, times, work: mean(times) });
      }
    });
  },

  async pen(s, _, { ink }) {
    const { page, cdp } = s;
    if (ink) await s.once("pointerup", () => window.__m.title() === "Written" && window.oxnote.quiet(), null,
      () => page.locator("#tree .page", { hasText: "Written" }).click());
    const box = await page.locator("#stage").boundingBox();
    await page.evaluate(() => window.oxnote.setTool("pen"));
    const strokes = async (n, collect) => {
      for (let k = 0; k < n; k++) {
        const [x, y] = [box.x + 200, box.y + 150 + 60 * k];
        await page.mouse.move(x, y);
        await page.mouse.down();
        await page.mouse.move(x + 4, y);
        await s.quiet();
        const busy = await s.busy();
        await page.evaluate(() => {
          let last = 0;
          window.__m.stream("pointermove", () => {
            const at = window.__m.draws.at(-1).at;
            if (at === last) return false;
            last = at;
            return true;
          });
        });
        // 120 samples a second, as from a pen
        const all = [];
        const start = performance.now();
        for (let i = 1; i <= 120; i++) {
          all.push(cdp.send("Input.dispatchMouseEvent", {
            type: "mouseMoved", x: x + 4 + 4 * i, y: y + 12 * Math.sin(i / 5), button: "left", buttons: 1,
          }));
          await new Promise((go) => setTimeout(go, start + (i * 1000) / 120 - performance.now()));
        }
        await Promise.all(all);
        const times = await page.evaluate(async () => {
          while (window.__m.streams[0].open.length) await new Promise(requestAnimationFrame);
          return window.__m.streamed();
        });
        collect({ times, work: ((await s.busy()) - busy) / 120 });
        const before = await page.evaluate(() => window.oxnote.viewer().op_count());
        await page.mouse.up();
        assert.ok(await page.evaluate(() => window.oxnote.viewer().op_count()) > before, "a stroke is written");
      }
    };
    await strokes(1, () => {});
    await s.traced((out) => strokes(3, (one) => out.push({ name: "a sample of the pen", missed: true, ...one })));
  },

  // at rest: after a collection; at the peak: the most that was there in any frame of the walk
  async memory(s) {
    const { page, cdp } = s;
    const rest = async (when) => {
      await s.quiet();
      for (let i = 0; i < 2; i++) await cdp.send("HeapProfiler.collectGarbage");
      const { usedSize } = await cdp.send("Runtime.getHeapUsage");
      s.add(`JavaScript, ${when}`, "MB", [usedSize / 1e6]);
      s.add(`Rust (wasm), ${when}`, "MB", [await page.evaluate(() => window.oxnote.wasmBytes() / 1e6)]);
    };
    await rest("notebook open, at rest");
    await page.evaluate(() => (window.__m.heap = 0));
    await page.locator("#tree .page.selected, #tree [aria-current]").first().focus();
    for (const key of ["End", "Home", "End", "Home"]) {
      await page.keyboard.press(key);
      await s.quiet();
    }
    const rows = await page.locator("#tree .page").count();
    for (let i = 0; i < Math.min(rows, 10); i++) {
      await page.locator("#tree .page").nth(i).click();
      await s.quiet();
    }
    await page.click("#filter");
    await page.keyboard.type("a", { delay: 0 });
    await s.quiet();
    await page.keyboard.press("Escape");
    s.add("JavaScript, at most during the walk", "MB", [await page.evaluate(() => window.__m.heap / 1e6)]);
    await rest("after the walk");
    await page.locator("#tree .page").first().click();
    await s.quiet();
  },
};

// Which groups make sense on a notebook
const GROUPS = {
  "one-page": ["start", "type", "resize", "panels", "pen", "memory"],
  "many-3000": ["start", "page", "type", "list", "resize", "panels", "memory"],
  "many-30000": ["start", "page", "type", "list", "resize", "panels", "memory"],
  "ink-20000": ["start", "page", "pen", "memory"],
};

async function visit({ build, notebooks, notebook, slow, wanted, playwright }) {
  const server = await serve(build, notebooks);
  const dir = path.join(notebooks, `${notebook}.oxnote`);
  const list = files(dir).map((f) => {
    const rel = path.relative(notebooks, f).split(path.sep).join("/");
    return { path: rel, url: `${server.url}/notebooks/${rel}` };
  });
  const kind = { ink: notebook.startsWith("ink"), one: notebook === "one-page" };
  const results = [];
  let s;
  try {
    const run = async (name, act) => {
      s.out = [];
      await act();
      results.push(...s.out.map((one) => ({ group: name, ...one })));
    };
    if (wanted.includes("start")) {
      s = await begin(playwright, server, { slow });
      results.version = s.browser.version();
      await run("start", () => groups.start(s, list, kind));
      await s.browser.close();
    }
    const rest = wanted.filter((name) => name !== "start");
    if (rest.length) {
      s = await begin(playwright, server, { slow });
      results.version = s.browser.version();
      await s.page.goto(`${server.url}/web/index.html?webgl`);
      await s.page.waitForFunction(() => window.oxnote?.viewer() || /ready/.test(document.getElementById("status").textContent));
      await s.open(list);
      assert.equal(await s.page.evaluate(() => window.oxnote.presenter.far()), false, "the page draws its own canvas");
      if (rest.includes("memory")) await run("memory", () => groups.memory(s));
      for (const name of rest.filter((one) => one !== "memory")) await run(name, () => groups[name](s, list, kind));
    }
  } finally {
    await s?.browser.close();
    server.close();
  }
  return results;
}

// what a first start loads, as a server would send it
async function download(build, notebooks, playwright) {
  const server = await serve(build, notebooks);
  const browser = await playwright.chromium.launch({ channel: "chromium", args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] });
  try {
    const page = await browser.newPage();
    await page.goto(`${server.url}/web/index.html?webgl`);
    await page.waitForFunction(() => /ready/.test(document.getElementById("status").textContent));
    const loaded = [...server.asked].map((file) => fs.readFileSync(path.join(build, file)));
    const sum = (size) => loaded.reduce((all, bytes) => all + size(bytes), 0) / 1e6;
    return { files: loaded.length, plain: sum((b) => b.length), gzip: sum((b) => zlib.gzipSync(b, { level: 9 }).length),
      brotli: sum((b) => zlib.brotliCompressSync(b).length) };
  } finally {
    await browser.close();
    server.close();
  }
}

module.exports = { GROUPS, download, visit };
