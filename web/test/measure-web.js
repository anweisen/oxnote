// One visit of measure.js to the web viewer, in a process of its own: `node measure-web.js <task as JSON>`. Each group of
// scenarios gets a new browser and a new copy of the notebook, so that it finds the same whether it runs alone or not.
// What starts and ends each time is written down in docs/research/interface-baseline.md; change both together.
//
// A time ends when Chromium presents the picture that shows the result, read from its own trace (measure-trace.js). An
// agent in the page only says in which frame that was: it looks in each frame whether what is waited for is there. It asks
// for every frame, as a page in use has them anyway. Nothing of the app is changed.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");
const zlib = require("node:zlib");

const { CATEGORIES, FRAME_MS, missedFrames, readTrace } = require("./measure-trace.js");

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
const WINDOW = { width: 1280, height: 800 };
const BROWSER = ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--lang=en-US"];
// the layout changes today between 1160 and 1120, 960 and 840, 680 and 640
const WIDTHS = [1280, 1160, 1120, 1080, 1040, 1000, 960, 840, 800, 680, 640, 600];
const CHANGES = [[1160, 1120], [960, 840], [680, 640]];

// how often the wheel turns while scrolling the list, and how far each goes
const [TURNS, TURN] = [60, 40];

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
  const m = (window.__m = { frame: 0, waits: [], draws: [], pen: null, wheel: null });
  let at = 0;
  const loop = () => {
    at = performance.mark("frame").startTime;
    if (probe) probe.style.width = `${m.frame % 2}px`;
    requestAnimationFrame(loop);
  };
  const shows = (samples) => samples.splice(0).map((from) => ({ from, at }));
  // Looks when the page is laid out and about to be painted: what is there now is in this frame, and nothing else is.
  // An observer runs then, if the size of something changed.
  const look = () => {
    m.frame++;
    if (m.pen) m.pen.done.push(...shows(m.pen.drawn));
    if (m.wheel?.open.length && m.listFull()) {
      const { scrollTop } = document.getElementById("tree");
      const { open, sign, done } = m.wheel;
      while (open.length && sign * (scrollTop - open[0].to) > -1) done.push({ from: open.shift().from, at });
    }
    // after the samples and turns, which some wait for
    m.waits = m.waits.filter((w) => {
      if (w.from === null || !w.there()) return true;
      w.done({ from: w.from, at });
      return false;
    });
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
  const begin = (type, from) => m.waits.forEach((w) => w.type === type && (w.from ??= from));
  for (const type of ["pointerdown", "pointermove", "pointerup", "keydown", "wheel"]) {
    window.addEventListener(type, (e) => {
      if (!e.isTrusted) return;
      begin(type, e.timeStamp);
      if (type === "pointerup") m.liftedAt = e.timeStamp;
      if (type === "pointermove" && m.pen) {
        // as the app does: without a list the event is the sample
        const all = e.getCoalescedEvents();
        m.pen.open.push(...(all.length ? all : [e]).map((one) => one.timeStamp));
        m.pen.x = e.clientX;
      }
      if (type === "wheel" && m.wheel) {
        m.wheel.to += e.deltaY;
        m.wheel.open.push({ from: e.timeStamp, to: m.wheel.to });
      }
    }, { capture: true, passive: true });
  }
  window.addEventListener("resize", () => {
    m.sizeAt = performance.now();
    begin("resize", m.sizeAt);
  }, true);
  // the first event of `type` starts the time; one result for each condition
  m.expect = (type, theres) => {
    m.result = Promise.all(theres.map((there) => new Promise((done) => m.waits.push({ type, there, done, from: null }))));
  };
  m.startPen = () => (m.pen = { open: [], given: [], drawn: [], done: [], x: null });
  // all samples up to the one at `x` are in a picture; several can come as one event
  m.penShown = (x) => {
    const { open, given, drawn, done } = m.pen;
    return Math.abs(m.pen.x - x) < 0.5 && done.length > 0 && !(open.length + given.length + drawn.length);
  };
  // `way`: how far all turns together go
  m.startWheel = (sign, way) => {
    const { scrollTop } = document.getElementById("tree");
    m.wheel = { sign, to: scrollTop, end: scrollTop + sign * way, open: [], done: [] };
  };
  m.wheelShown = () => Math.abs(m.wheel.to - m.wheel.end) < 1 && m.wheel.done.length > 0 && !m.wheel.open.length;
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
  // where everything around the page is, and whether the canvas has a picture of its new size
  m.arrangement = () => [...document.querySelectorAll("header, nav, aside, button, label, #dock, #stage, dialog[open] .window")]
    .filter((el) => !el.closest("#tree, #menu") && el.checkVisibility()).map((el) => {
      const { x, y, width, height } = el.getBoundingClientRect();
      return [el.id, ...[x, y, width, height].map(Math.round)].join(" ");
    }).join("\n");
  m.sized = (width) => {
    const stage = document.getElementById("stage").getBoundingClientRect();
    const canvas = document.getElementById("canvas");
    return innerWidth === width && Math.abs(stage.right - width) < 1 && m.drew(m.sizeAt ?? 0) &&
      Math.abs(canvas.width - stage.width * devicePixelRatio) < 2;
  };
  m.watch = async () => {
    m.last();
    const { Viewer } = await import("./pkg/oxnote_web.js");
    const wrap = (name, after) => {
      const real = Viewer.prototype[name];
      Viewer.prototype[name] = function (...a) {
        const out = real.apply(this, a);
        after();
        return out;
      };
    };
    // a sample is in a picture that the viewer drew after it was given the sample
    wrap("pointer_moves", () => m.pen?.given.push(...m.pen.open.splice(0)));
    wrap("frame", () => {
      m.pen?.drawn.push(...m.pen.given.splice(0));
      m.draws.push({ at: performance.now(), title: m.title() });
      if (m.draws.length > 400) m.draws.splice(0, 200);
    });
  };
}

// Values of a scenario, from each input to its picture. `sent`: how many inputs there were, if they came as a stream.
function timed(trace, name, times, sent) {
  const shown = times.map(({ from, at }) => {
    const picture = trace.picture(at);
    assert.ok(picture > from, `${name}: the picture comes after the input`);
    return picture;
  });
  const values = shown.map((picture, i) => picture - times[i].from);
  if (!sent) {
    const works = times.map(({ from, at }) => trace.work(from, trace.commit(at)));
    return { values, work: works.reduce((a, b) => a + b, 0) / works.length };
  }
  const [first, last] = [Math.min(...times.map((t) => t.from)), Math.max(...times.map((t) => t.at))];
  return { values, frames: missedFrames(first, shown), work: trace.work(first, trace.commit(last)) / sent, sent };
}

class Session {
  constructor(browser, page, cdp, url, slow) {
    Object.assign(this, { browser, page, cdp, url, out: [], phase: 0, patience: 20000 * slow });
  }

  // what `run` collects is timed with the trace of its frames
  async traced(run, needs = []) {
    const collected = [];
    await this.browser.startTracing(this.page, { categories: CATEGORIES });
    await run(collected);
    await this.quiet();
    // a frame is in the trace only when it has been presented, which takes several more on a busy machine
    await this.frames(20);
    const trace = readTrace(JSON.parse(await this.browser.stopTracing()).traceEvents);
    for (const category of needs) assert.ok(trace.has(category), `the trace has ${category}`);
    for (const { name, times, sent } of collected) {
      const { values, ...more } = timed(trace, name, times, sent);
      this.add(name, "ms", values, more);
    }
  }

  // values of the same scenario are put together
  add(scenario, unit, values, more = {}) {
    const known = this.out.find((r) => r.scenario === scenario);
    if (!known) return this.out.push({ scenario, unit, values, ...more, times: 1 });
    known.values.push(...values);
    if (more.frames) known.frames = known.frames.map((n, i) => n + more.frames[i]);
    if (more.sent) known.sent += more.sent;
    if (more.work !== undefined) known.work = (known.work * known.times + more.work) / (known.times + 1);
    known.times++;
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

  // in the page, but not longer than the page may take for anything
  soon(what) {
    let timer;
    const late = new Promise((_, no) => (timer = setTimeout(() => no(new Error("the page does not answer")), this.patience)));
    return Promise.race([what, late]).finally(() => clearTimeout(timer));
  }

  // from the first event of `type` that `act` causes to the frames in which each `there(arg)` holds
  async all(type, theres, arg, act) {
    await this.quiet();
    const list = theres.map((there) => `() => (${there})(${JSON.stringify(arg)})`).join(", ");
    await this.page.evaluate(`window.__m.expect(${JSON.stringify(type)}, [${list}])`);
    await act();
    return this.soon(this.page.evaluate(() => window.__m.result)).catch((e) => {
      throw new Error(`${theres.join(", ")} ${JSON.stringify(arg)}: ${e.message}`);
    });
  }

  async once(type, there, arg, act) {
    return (await this.all(type, [there], arg, act))[0];
  }

  size(width) {
    return this.cdp.send("Emulation.setDeviceMetricsOverride", {
      width, height: WINDOW.height, deviceScaleFactor: 1, mobile: false,
    });
  }

  async load() {
    await this.page.goto(`${this.url}/web/index.html?webgl`);
    await this.page.waitForFunction(() => window.oxnote?.viewer() || /ready/.test(document.getElementById("status").textContent));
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
    const time = await this.once("pointerup", there, null, () => page.click("label:has(#pick-folder)"));
    assert.equal(await page.evaluate(() => window.oxnote.presenter.far()), false, "the page draws its own canvas");
    return time;
  }

  // from the press of the pen to its first point on the page; the stroke is ended
  async point(x, y) {
    const { page } = this;
    await page.mouse.move(x, y);
    const before = await page.evaluate(() => window.oxnote.viewer().op_count());
    // a stroke is drawn from the first move on
    const there = () => {
      const { pen } = window.__m;
      return !!pen && pen.done.length > 0;
    };
    const time = await this.once("pointerdown", there, null, async () => {
      await page.evaluate(() => window.__m.startPen());
      await page.mouse.down();
      await page.mouse.move(x + 6, y + 3);
    });
    await page.evaluate(() => (window.__m.pen = null));
    await page.mouse.up();
    await page.waitForFunction((before) => window.oxnote.viewer().op_count() > before, before);
    return time;
  }

  selected() {
    return this.page.locator("#tree .page.selected, #tree [aria-current]").first();
  }
}

async function begin(playwright, url, slow, ...args) {
  const browser = await playwright.chromium.launch({ channel: "chromium", args: [...BROWSER, ...args] });
  const context = await browser.newContext({ viewport: WINDOW });
  await context.addInitScript({ path: path.join(__dirname, "fs-stub.js") });
  await context.addInitScript(agent);
  const page = await context.newPage();
  const cdp = await context.newCDPSession(page);
  if (slow > 1) await cdp.send("Emulation.setCPUThrottlingRate", { rate: slow });
  const s = new Session(browser, page, cdp, url, slow);
  page.setDefaultTimeout(s.patience);
  return s;
}

const groups = {
  // Cold: the first start of a new browser. Warm: the second one, it finds the files and the compiled code of the first.
  async start({ begin, list }) {
    const start = async (s, kind) => {
      const { page } = s;
      await s.traced(async (out) => {
        const add = (name, time) => out.push({ name: `${name}, ${kind}`, times: [time] });
        await page.goto(`${s.url}/web/index.html?webgl`);
        const [picture, control] = await s.soon(page.evaluate(() => Promise.all(window.__m.firsts)));
        add("start: first picture", picture);
        add("start: first control that answers", control);
        await page.keyboard.press("Escape");
        await page.waitForFunction(() => window.oxnote?.viewer());
        add("open the notebook: its page is there", await s.open(list));
        const { x, y } = await page.locator("#stage").boundingBox();
        add("first point of the first stroke", await s.point(x + 300, y + 300));
        add("first point of the next stroke", await s.point(x + 300, y + 340));
      });
    };
    // seen from the start of the load, the zero of the page's own clock
    const firsts = () => {
      const m = window.__m;
      const wait = (there) => new Promise((done) => m.waits.push({ there, done, from: 0 }));
      m.firsts = [wait(() => m.shown(document.getElementById("settings-button"))), wait(() => {
        const settings = document.getElementById("settings");
        // pressed in each frame until it answers; seen when it is no longer transparent
        if (settings && !settings.open) document.getElementById("settings-button")?.click();
        return !!settings?.open && m.shown(settings);
      })];
    };
    const cold = await begin();
    await cold.page.addInitScript(firsts);
    await start(cold, "cold");
    await cold.browser.close();
    const warm = await begin();
    await warm.load();
    await warm.open(list);
    await warm.quiet();
    await warm.page.addInitScript(firsts);
    await start(warm, "warm");
    return [cold, warm];
  },

  async page({ open, ink }) {
    const s = await open();
    const { page } = s;
    const selected = await page.evaluate(() => window.__m.title());
    const titles = await page.$$eval("#tree .page", (els) => els.map((el) => el.textContent));
    const at = titles.indexOf(selected);
    assert.equal(at, 0, "the first page is open");
    // there and back, so each page is met for the first time and again
    const way = ink ? [1, 0, 1, 0, 1, 0] : [1, 2, 3, 4, 5, 6, 7, 6, 5, 4, 3, 2, 1, 0];
    const met = new Set([0]);
    await s.traced(async (out) => {
      for (const n of way) {
        const row = page.locator("#tree .page").nth(n);
        const [first, whole] = await s.all("pointerup", [
          (title) => window.__m.title() === title && window.__m.drew(0, title),
          (title) => window.__m.title() === title && window.__m.drew(0, title) && window.oxnote.quiet(),
        ], titles[n], () => row.click());
        const name = !ink ? "change of page" : n ? "to the page with 20,000 strokes" : "to the empty page";
        const when = met.has(n) ? "again" : "for the first time";
        met.add(n);
        out.push({ name: `${name}, ${when}: first picture`, times: [first] });
        if (ink && n) out.push({ name: `${name}, ${when}: nothing left to do`, times: [whole] });
      }
    });
    return [s];
  },

  async type({ open, one }) {
    const s = await open();
    const { page } = s;
    await s.traced(async (out) => {
      for (const word of one ? ["pag", "pag", "pag", "pag"] : ["abc", "nor", "tie", "que"]) {
        await page.click("#filter");
        for (let i = 1; i <= word.length; i++) {
          out.push({ name: "a letter in the search", times: [await s.once("keydown", (typed) => {
            const hit = document.querySelector("#tree mark");
            return document.getElementById("filter").value === typed && hit?.textContent.toLowerCase() === typed;
          }, word.slice(0, i), () => page.keyboard.press(word[i - 1]))] });
        }
        await page.keyboard.press("Escape");
        await s.quiet();
      }
      for (let i = 0; i < 3; i++) {
        await s.selected().focus();
        out.push({ name: "F2 opens the field for a name", times: [await s.once("keydown",
          () => window.__m.shown(document.querySelector("#tree input")), null, () => page.keyboard.press("F2"))] });
        const name = `x${i}yz`;
        for (let k = 1; k <= name.length; k++) {
          out.push({ name: "a letter in a name", times: [await s.once("keydown",
            (typed) => document.querySelector("#tree input")?.value === typed, name.slice(0, k),
            () => page.keyboard.press(name[k - 1]))] });
        }
        out.push({ name: "Enter: the new name is in the list and above", times: [await s.once("keydown", (name) => {
          const row = document.querySelector("#tree .page.selected, #tree [aria-current]");
          return window.__m.title() === name && !document.querySelector("#tree input") && row?.textContent === name;
        }, name, () => page.keyboard.press("Enter"))] });
      }
    });
    return [s];
  },

  async list({ open }) {
    const s = await open();
    const { page, cdp } = s;
    // the wheel goes to the end of the list at most
    const room = await page.evaluate(() => document.getElementById("tree").scrollHeight - document.getElementById("tree").clientHeight);
    const turns = Math.min(TURNS, Math.floor(room / TURN));
    assert.ok(turns >= 10, "the list is long enough");
    await page.evaluate(() => (document.getElementById("tree").scrollTop = 0));
    const box = await page.locator("#tree").boundingBox();
    const [x, y] = [box.x + 100, box.y + 300];
    await page.mouse.move(x, y);
    await s.traced(async (out) => {
      for (const sign of [1, -1]) {
        await s.quiet();
        await page.evaluate(([sign, way]) => window.__m.startWheel(sign, way), [sign, turns * TURN]);
        await stream(turns, () => cdp.send("Input.dispatchMouseEvent", { type: "mouseWheel", x, y, deltaX: 0, deltaY: TURN * sign }));
        await page.waitForFunction(() => window.__m.wheelShown());
        const times = await page.evaluate(() => window.__m.wheel.done);
        assert.ok(times.length >= turns / 2, `${times.length} turns of the wheel came`);
        out.push({ name: "scrolling the list", times, sent: turns });
      }
      await page.evaluate(() => (window.__m.wheel = null));
      await s.selected().focus();
      for (let i = 0; i < 6; i++) out.push({ name: "jump to the end or the start of the list", times: [await jump(s, i % 2 === 0)] });
    });
    return [s];
  },

  async resize({ open, ink }) {
    const s = await open();
    const { page } = s;
    if (ink) await page.locator("#tree .page").nth(1).click();
    await s.quiet();
    assert.equal(await page.evaluate(() => window.__m.title() === "Written"), ink, "the page that is meant");
    const settled = new Map();
    const pairs = WIDTHS.slice(1).map((to, i) => [WIDTHS[i], to]);
    const ways = [["narrower", pairs], ["wider", pairs.map(([a, b]) => [b, a]).toReversed()]];
    const key = (from, to, kind) => `${from} ${to} ${kind}`;
    // how it looks in the end, walked through once before anything is timed
    const rehearse = async (kind) => {
      for (const [from, to] of ways.flatMap(([, way]) => way)) {
        await s.size(to);
        await page.waitForFunction((to) => window.__m.sized(to), to);
        let last;
        for (let same = 0; same < 4;) {
          await s.frames(2);
          const now = await page.evaluate(() => window.__m.arrangement());
          same = now === last ? same + 1 : 0;
          last = now;
        }
        settled.set(key(from, to, kind), last);
      }
    };
    const there = ([to, wanted]) => window.__m.sized(to) && !document.getElementById("menu") && window.__m.arrangement() === wanted;
    const step = (from, to, kind) => s.once("resize", there, [to, settled.get(key(from, to, kind))], () => s.size(to));
    const changes = (from, to) => CHANGES.some(([a, b]) => (a === from && b === to) || (a === to && b === from));
    const sweep = (kind, more) => s.traced(async (out) => {
      for (const [name, way] of [...ways, ...ways]) {
        for (const [from, to] of way) {
          const which = changes(from, to) ? `${from} to ${to}` : "steps without a change";
          out.push({ name: `${name}${more}: ${which}`, times: [await step(from, to, kind)] });
        }
      }
    });
    await rehearse("");
    await sweep("", "");
    // a menu closes with the first step
    await s.traced(async (out) => {
      for (const [from, to] of CHANGES.flatMap(([a, b]) => [[a, b], [b, a]])) {
        await s.size(from);
        await page.waitForFunction((from) => window.__m.sized(from), from);
        await s.quiet();
        await page.click("#touch", { button: "right" });
        await page.waitForSelector("#menu");
        const time = await step(from, to, "");
        out.push({ name: `menu open: ${from} to ${to}`, times: [time] });
      }
    });
    await s.size(WINDOW.width);
    await page.click("#settings-button");
    await rehearse("settings");
    await sweep("settings", ", settings open");
    assert.ok(await page.evaluate(() => document.getElementById("settings").open), "the settings stay open");
    return [s];
  },

  async panels({ open }) {
    const s = await open();
    const { page } = s;
    const shown = (panel) => window.__m.shown(document.querySelector(panel));
    const hidden = (panel) => page.waitForSelector(panel, { state: "hidden" });
    await s.traced(async (out) => {
      const opens = async (name, type, panel, act, close) => {
        for (let i = 0; i < 5; i++) {
          await hidden(panel);
          out.push({ name: `open: ${name}`, times: [await s.once(type, shown, panel, () => act())] });
          await close();
          await hidden(panel);
        }
      };
      const escape = () => page.keyboard.press("Escape");
      await opens("settings", "pointerup", "#settings .window", () => page.click("#settings-button"), escape);
      await opens("menu of the sync button", "pointerup", "#menu", () => page.click("#sync-button"), escape);
      await opens("menu of the touch switch", "pointerdown", "#menu", () => page.click("#touch", { button: "right" }), escape);
      for (let i = 0; i < 5; i++) {
        await page.click("#sync-button");
        const last = page.locator("#menu [role^=menuitem]").last();
        await last.waitFor();
        out.push({ name: "open: sync details, from its menu", times: [await s.once("pointerup", shown, "#sync", () => last.click())] });
        await page.click("#close-sync");
        await hidden("#sync");
      }
      const list = () => page.click("#navigation");
      await list();
      await opens("page list", "pointerup", "#pane", list, list);
    });
    return [s];
  },

  async pen({ open, ink }) {
    const s = await open();
    const { page, cdp } = s;
    if (ink) await page.locator("#tree .page").nth(1).click();
    await s.quiet();
    assert.equal(await page.evaluate(() => window.__m.title() === "Written"), ink, "the page that is meant");
    const box = await page.locator("#stage").boundingBox();
    const stroke = async (k, out) => {
      const [x, y] = [box.x + 200, box.y + 150 + 60 * k];
      const before = await page.evaluate(() => window.oxnote.viewer().op_count());
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + 4, y);
      await s.quiet();
      await page.evaluate(() => window.__m.startPen());
      const samples = 120;
      let i = 0;
      await stream(samples, () => cdp.send("Input.dispatchMouseEvent", {
        type: "mouseMoved", x: x + 4 + 4 * ++i, y: y + 12 * Math.sin(i / 5), button: "left", buttons: 1,
      }));
      await page.waitForFunction((x) => window.__m.penShown(x), x + 4 + 4 * samples);
      const times = await page.evaluate(() => window.__m.pen.done);
      await page.evaluate(() => (window.__m.pen = null));
      assert.ok(times.length >= 100, `${times.length} samples of ${samples} came`);
      out.push({ name: "a sample of the pen", times, sent: samples });
      out.push({ name: "the pen is lifted", times: [await lift(before)] });
    };
    // to the first picture with the stroke as it is stored
    const lift = (before) => s.once("pointerup", (before) =>
      window.oxnote.viewer().op_count() > before && window.__m.drew(window.__m.liftedAt), before, () => page.mouse.up());
    // the first stroke starts a layer
    await stroke(0, []);
    await s.traced(async (out) => {
      for (const k of [1, 2, 3]) await stroke(k, out);
      for (let i = 0; i < 6; i++) {
        while (await page.evaluate(() => window.oxnote.viewer().can_undo())) {
          await page.keyboard.press("Control+z");
          await s.quiet();
        }
        const before = await page.evaluate(() => window.oxnote.viewer().op_count());
        await page.mouse.move(box.x + 200, box.y + 400);
        await page.mouse.down();
        await page.mouse.move(box.x + 300, box.y + 420, { steps: 10 });
        out.push({ name: "the pen is lifted, the first stroke to undo", times: [await lift(before)] });
      }
    });
    return [s];
  },

  // The browser keeps the tree for a screen reader up to date, as it does while one runs.
  async reader({ open, one }) {
    const s = await open("--force-renderer-accessibility");
    const { page } = s;
    await s.traced(async (out) => {
      const add = (name, time) => out.push({ name: `screen reader on: ${name}`, times: [time] });
      await page.click("#filter");
      for (const typed of one ? ["p", "pa", "pag"] : ["n", "no", "nor"]) {
        add("a letter in the search", await s.once("keydown", (typed) =>
          document.querySelector("#tree mark")?.textContent.toLowerCase() === typed, typed, () => page.keyboard.press(typed.at(-1))));
      }
      await page.keyboard.press("Escape");
      for (let i = 0; i < 3; i++) {
        add("open: settings", await s.once("pointerup", () => window.__m.shown(document.querySelector("#settings .window")), null,
          () => page.click("#settings-button")));
        await page.keyboard.press("Escape");
      }
      if (one) return;
      const titles = await page.$$eval("#tree .page", (els) => els.slice(0, 5).map((el) => el.textContent));
      for (const n of [1, 2, 3, 4]) {
        add("change of page", await s.once("pointerup", (title) => window.__m.title() === title && window.__m.drew(0, title),
          titles[n], () => page.locator("#tree .page").nth(n).click()));
      }
      await s.selected().focus();
      for (let i = 0; i < 4; i++) add("jump to the end or the start of the list", await jump(s, i % 2 === 0));
    }, ["accessibility"]);
    return [s];
  },

  // The same three counters each time: what V8 holds for the page, the memory of its buffers, and that of the Rust code,
  // which only grows. At rest after a collection; during the walk as it is after each step.
  async memory({ open }) {
    const s = await open();
    const { page, cdp } = s;
    const NAMES = ["JavaScript", "JavaScript, buffers", "Rust (wasm)"];
    const read = async () => {
      const { usedSize, backingStorageSize } = await cdp.send("Runtime.getHeapUsage");
      return [usedSize, backingStorageSize, await page.evaluate(() => window.oxnote.wasmBytes())].map((n) => n / 1e6);
    };
    const add = (when, values) => values.forEach((v, i) => s.add(`${NAMES[i]}, ${when}`, "MB", [v]));
    const rest = async (when) => {
      await s.quiet();
      for (let i = 0; i < 2; i++) await cdp.send("HeapProfiler.collectGarbage");
      add(when, await read());
    };
    await rest("notebook open, at rest");
    let most = [0, 0, 0];
    const step = async (act) => {
      await act();
      for (let i = 0; i < 2; i++) {
        const now = await read();
        most = most.map((n, k) => Math.max(n, now[k]));
        if (!i) await s.quiet();
      }
    };
    await s.selected().focus();
    for (const key of ["End", "Home", "End", "Home"]) await step(() => page.keyboard.press(key));
    const rows = Math.min(await page.locator("#tree .page").count(), 10);
    for (let i = 0; i < rows; i++) await step(() => page.locator("#tree .page").nth(i).click());
    await page.click("#filter");
    await step(() => page.keyboard.press("a"));
    await page.keyboard.press("Escape");
    add("most after any step of the walk", most);
    await rest("after the walk");
    return [s];
  },
};

// 120 times a second, as a pen reports
async function stream(n, send) {
  const all = [];
  const start = performance.now();
  for (let i = 1; i <= n; i++) {
    all.push(send());
    await new Promise((go) => setTimeout(go, start + (i * 1000) / 120 - performance.now()));
  }
  await Promise.all(all);
}

function jump(s, end) {
  return s.once("keydown", (end) => {
    const tree = document.getElementById("tree");
    const at = end ? tree.scrollHeight - tree.clientHeight : 0;
    return Math.abs(tree.scrollTop - at) < 40 && window.__m.listFull();
  }, end, () => s.page.keyboard.press(end ? "End" : "Home"));
}

async function visit({ build, notebooks, notebook, slow, wanted }) {
  const playwright = require("playwright");
  const server = await serve(build, notebooks);
  const dir = path.join(notebooks, `${notebook}.oxnote`);
  const list = files(dir).map((f) => {
    const rel = path.relative(notebooks, f).split(path.sep).join("/");
    return { path: rel, url: `${server.url}/notebooks/${rel}` };
  });
  const rows = [];
  for (const name of wanted) {
    const start = (...args) => begin(playwright, server.url, slow, ...args);
    const sessions = await groups[name]({
      list, ink: notebook.startsWith("ink"), one: notebook === "one-page",
      begin: () => start(),
      async open(...args) {
        const s = await start(...args);
        await s.load();
        await s.open(list);
        await s.quiet();
        return s;
      },
    });
    for (const s of sessions) {
      rows.push(...s.out.map(({ times: _, ...row }) => ({ group: name, ...row })));
      await s.browser.close();
    }
  }
  server.close();
  return rows;
}

// What a first start loads, as a server would send it, and what the browser is and draws with. The start is over when
// nothing has been asked for during 2 s.
async function facts({ builds, notebooks }) {
  const playwright = require("playwright");
  const found = { sizes: [] };
  for (const build of builds) {
    const server = await serve(build, notebooks);
    const s = await begin(playwright, server.url, 1);
    await s.load();
    for (let n = -1; n !== server.asked.size;) {
      n = server.asked.size;
      await new Promise((go) => setTimeout(go, 2000));
    }
    const names = [...server.asked].sort();
    const loaded = names.map((file) => fs.readFileSync(path.join(build, file)));
    const sum = (size) => loaded.reduce((all, bytes) => all + size(bytes), 0) / 1e6;
    found.sizes.push({ files: names, plain: sum((b) => b.length), gzip: sum((b) => zlib.gzipSync(b, { level: 9 }).length),
      brotli: sum((b) => zlib.brotliCompressSync(b).length) });
    found.browser = s.browser.version();
    found.renderer = await s.page.evaluate(() => {
      const gl = document.createElement("canvas").getContext("webgl2");
      return gl.getParameter(gl.getExtension("WEBGL_debug_renderer_info").UNMASKED_RENDERER_WEBGL);
    });
    await s.browser.close();
    server.close();
  }
  return found;
}

// whatever fails ends the process; measure.js ends what is left of its browsers
if (require.main === module) {
  const task = JSON.parse(process.argv[2]);
  (task.builds ? facts(task) : visit(task)).then((found) => {
    fs.writeFileSync(task.out, JSON.stringify(found));
    process.exit(0);
  }, (e) => {
    console.error(e);
    process.exit(1);
  });
}

module.exports = { agent, timed };
