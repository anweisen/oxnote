// Browser tests for the halved-rAF presentation worker (beat.js, beat-switch.js, beat-worker.js).
// Runs as an independent part of smoke.js (`ONLY=beat`) and checks:
// - pure detection/hysteresis rules (normal, halved, 30 Hz display, slow frames, cooldown),
// - zero worker / OffscreenCanvas on normal 60 Hz devices and with ?beat=direct,
// - ?beat=worker mode: strokes, undo/redo, Save, performance.now() frame time under frozen timeline,
//   zero worker wake-ups when idle, max 1 picture in flight under backpressure, resize without blank
//   frames, context loss on OffscreenCanvas, and fallback to direct on worker failure,
// - negative detection: slow frames, 30 Hz display (both main and worker throttled), hidden tab,
// - live switch direct -> worker -> direct on simulated battery saver toggle: keeps notebook, page,
//   view, tool, undo history, PDF tiles, scroll bars, text input, resize, cursor, page change;
//   never interrupts a stroke in progress or loses input started during a switch; no blank frame; no flapping.
const assert = require("node:assert/strict");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

// WebGPU in software; without Vulkan the device is lost with the first frame that is to be shown
const GPU_ARGS = [
  "--use-angle=swiftshader",
  "--enable-unsafe-swiftshader",
  "--enable-unsafe-webgpu",
  "--use-webgpu-adapter=swiftshader",
  "--enable-features=Vulkan",
  "--use-vulkan=swiftshader",
];
const PAGE_ONLY = "#over, #beattimes { opacity: 0 !important }";

async function quiet(page) {
  await page.waitForFunction(() => window.oxnote?.quiet?.(), null, { polling: 10, timeout: 30000 });
}

async function viewState(page) {
  return page.evaluate(() => JSON.parse(window.oxnote.viewer().view_state()));
}

async function unitTests(repo, check) {
  const beatUrl = pathToFileURL(path.join(repo, "web", "beat.js")).href;
  let mod;
  try {
    mod = await import(beatUrl);
  } catch (e) {
    check(false, `beat unit: web/beat.js exists and imports (${e.message})`);
    return;
  }
  const { classify, createMonitor } = mod;

  // normal 60 Hz & 120 Hz
  const normal60 = classify([16.7, 16.6, 16.8, 16.7, 16.6, 16.7]);
  check(normal60.normal && !normal60.halved, `beat unit: 60 Hz is normal (${JSON.stringify(normal60)})`);
  const normal120 = classify([8.3, 8.4, 8.3, 8.3, 8.4, 8.3]);
  check(normal120.normal && !normal120.halved, `beat unit: 120 Hz is normal (${JSON.stringify(normal120)})`);

  // halved 30 Hz and 25 Hz (iPhone battery saver range)
  const halved30 = classify([33.3, 33.4, 33.2, 33.3, 33.4, 33.3]);
  check(halved30.halved && !halved30.normal, `beat unit: 30 Hz is halved candidate (${JSON.stringify(halved30)})`);
  const halved25 = classify([40.0, 39.8, 40.2, 40.1, 39.9, 40.0]);
  check(halved25.halved && !halved25.normal, `beat unit: 25 Hz is halved candidate (${JSON.stringify(halved25)})`);

  // deadband (24 ms) and irregular slow frames
  const deadband = classify([24, 24.5, 24, 23.8, 24.2, 24]);
  check(!deadband.halved && !deadband.normal, `beat unit: 24 ms stays in deadband (${JSON.stringify(deadband)})`);
  const jittery = classify([17, 48, 18, 52, 20, 44]);
  check(!jittery.halved && !jittery.normal, `beat unit: jittery slow frames rejected (${JSON.stringify(jittery)})`);

  // passive monitor: a streak of cheap frames 33 ms apart, heavy frames, the pause after a switch, the look back
  const frames = (mon, n, from, drawMs) => {
    let probe = false;
    for (let i = 0; i < n; i++) probe = mon.frame(from + i * 33, 33.3, drawMs, false) || probe;
    return probe;
  };
  const mon = createMonitor();
  check(!frames(mon, 7, 100, 2) && frames(mon, 1, 331, 2), "beat unit: 8 cheap 33 ms frames ask for a probe");
  check(!frames(mon, 12, 1000, 14), "beat unit: heavy frames never do");
  mon.switched(2000);
  check(!mon.may(4900) && !frames(mon, 12, 2100, 2), "beat unit: none right after a switch");
  check(mon.may(5100) && frames(mon, 12, 5100, 2), "beat unit: again after a while");
  mon.switched(10000);
  check(
    !mon.frame(13500, 16.7, 2, true) && mon.frame(14100, 16.7, 14, true) && mon.heavyAt === 14100,
    "beat unit: the worker's side looks back now and then, also with heavy frames",
  );
}

// init script that throttles window.requestAnimationFrame when window.__throttleMainMs > 0
// and optionally patches Worker.prototype to throttle worker rAF when window.__throttleWorkerMs > 0
// until the canvas is on that side: a probe that a busy machine disturbed is not made again before the page gets the
// focus, at the earliest after 8 s
const turned = async (page, mode) => {
  const there = (ms) =>
    page
      .waitForFunction((mode) => window.oxnote.presenter.stats().mode === mode, mode, { timeout: ms })
      .then(() => true, () => false);
  for (let i = 0; i < 6; i++) {
    if (await there(9000)) return;
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  }
  throw new Error(`the canvas does not turn to ${mode}`);
};

const THROTTLE_INIT = () => {
  const realRaf = window.requestAnimationFrame.bind(window);
  const realCancel = window.cancelAnimationFrame.bind(window);
  window.__throttleMainMs = 0;
  let nextId = 1;
  const queued = new Map();
  let tickTimer = 0;
  let lastFire = performance.now();
  function scheduleTick() {
    if (tickTimer || !queued.size) return;
    const ms = window.__throttleMainMs;
    const wait = Math.max(0, lastFire + ms - performance.now());
    tickTimer = setTimeout(() => {
      tickTimer = 0;
      lastFire = performance.now();
      const batch = [...queued.values()];
      queued.clear();
      for (const cb of batch) cb(lastFire);
    }, wait);
  }
  window.requestAnimationFrame = function (cb) {
    const ms = window.__throttleMainMs;
    if (!ms) return realRaf(cb);
    const id = nextId++;
    queued.set(id, cb);
    scheduleTick();
    return id;
  };
  window.cancelAnimationFrame = function (id) {
    if (queued.delete(id)) {
      if (!queued.size && tickTimer) {
        clearTimeout(tickTimer);
        tickTimer = 0;
      }
    } else {
      realCancel(id);
    }
  };
};

// init script that captures the OffscreenCanvas passed to Viewer so context loss can be tested on it
const CAPTURE_OFFSCREEN_INIT = () => {
  const Real = window.OffscreenCanvas;
  window.__offscreens = [];
  window.OffscreenCanvas = function (w, h) {
    const c = new Real(w, h);
    window.__offscreens.push(c);
    return c;
  };
  window.OffscreenCanvas.prototype = Real.prototype;
};

module.exports = Object.assign(beatChecks, { quiet, PAGE_ONLY, THROTTLE_INIT, CAPTURE_OFFSCREEN_INIT, GPU_ARGS, turned });

async function beatChecks({
  browser,
  start,
  check,
  pickFolder,
  notebook,
  penStroke,
  inked,
  changedPixels,
  repo,
  setBeatRoute,
}) {

  const errors = [];
  const startPage = async (query = "", initScripts = []) => {
    const page = await start(browser, errors, query, initScripts);
    return page;
  };

  await unitTests(repo, check);

  // the wasm module is compiled while it loads only where the browser and the server can do that
  const without = [() => delete WebAssembly.compileStreaming];
  const refused = [
    () => {
      const refuse = () => Promise.reject(new TypeError("Incorrect response MIME type"));
      Object.assign(WebAssembly, { compileStreaming: refuse, instantiateStreaming: refuse });
    },
  ];
  for (const [name, init] of Object.entries({ "no compileStreaming": without, "a server that does not know wasm": refused })) {
    const page = await startPage("", init);
    const status = await page.evaluate(() => document.getElementById("status").textContent);
    check(/ready/.test(status), `start: ${name} (${status.slice(0, 20)})`);
    await page.close();
  }

  // 1. Normal 60 Hz device: stays direct, never spawns or fetches beat-worker.js
  {
    const beatRequests = [];
    setBeatRoute((req) => {
      beatRequests.push(req.url);
      return null;
    });
    const page = await startPage("");
    await pickFolder(page, notebook);
    await page.waitForTimeout(400);
    const wasm = await page.evaluate(() => {
      const starts = (name) => performance.getEntriesByType("resource").filter((e) => e.name.endsWith(name)).map((e) => e.startTime);
      return { fetched: starts("oxnote_web_bg.wasm"), scripts: Math.max(...starts("main.js")) };
    });
    check(
      wasm.fetched.length === 1 && wasm.fetched[0] <= wasm.scripts,
      `start: the wasm module is fetched once, along with the scripts (${JSON.stringify(wasm)})`,
    );
    const stats = await page.evaluate(() => window.oxnote?.presenter.stats() ?? null);
    check(stats !== null, "beat default: the presenter tells its state");
    if (stats) {
      check(stats.mode === "direct", `beat default: normal 60 Hz stays direct (${stats.mode})`);
      check(!stats.loaded && !stats.worker, `beat default: no worker spawned (${JSON.stringify(stats)})`);
      check(beatRequests.length === 0, `beat default: beat-worker.js never fetched (${beatRequests.length})`);
    }
    const sends = await page.evaluate(() => {
      const v = window.oxnote.viewer(), gl = WebGL2RenderingContext.prototype, was = {};
      let n = 0;
      for (const name of ["bufferSubData", "texSubImage3D"]) {
        was[name] = gl[name];
        gl[name] = function (...args) {
          n++;
          return was[name].apply(this, args);
        };
      }
      window.oxnote.setTool("pen");
      v.pointer_down(1, 1, 200, 200, 0.5, NaN, NaN, 1000);
      for (let i = 1; i <= 20; i++) window.oxnote.moveTo(200 + i * 3, 200, 0.5, 1000 + i * 4);
      v.frame(performance.now(), 0);
      v.pointer_cancel?.();
      Object.assign(gl, was);
      return { sent: n, backend: v.backend() };
    });
    check(
      /^Gl/.test(sends.backend) && sends.sent > 0 && sends.sent < 10,
      `ink of several pen events is sent once, with the frame (${JSON.stringify(sends)})`,
    );
    await page.close();
    setBeatRoute(null);
  }

  // 2. ?beat=direct ignores throttled main rAF and never spawns worker
  {
    const page = await startPage("&beat=direct", [
      THROTTLE_INIT,
      () => {
        window.__throttleMainMs = 34;
      },
    ]);
    await pickFolder(page, notebook);
    await page.waitForTimeout(400);
    const stats = await page.evaluate(() => window.oxnote?.presenter.stats() ?? null);
    check(
      stats?.mode === "direct" && !stats?.loaded,
      `beat=direct: stays direct even with 34 ms rAF (${JSON.stringify(stats)})`,
    );
    await page.close();
  }

  // 3. ?beat=worker forced mode: WebGL2, stroke, undo/redo, performance.now() frame time,
  //    zero idle wakeups, <= 1 picture in flight, resize without blank, OffscreenCanvas context loss
  {
    const page = await startPage("&beat=worker", [CAPTURE_OFFSCREEN_INIT]);
    await pickFolder(page, notebook);
    await quiet(page);
    const stats = await page.evaluate(() => window.oxnote?.presenter.stats() ?? null);
    const backend = await page.evaluate(() => window.oxnote.viewer().backend());
    check(
      stats?.mode === "worker" && stats?.worker,
      `beat=worker: starts in worker mode (${JSON.stringify(stats)})`,
    );
    check(backend.startsWith("Gl"), `beat=worker: always uses WebGL2 (${backend})`);

    // stroke renders on screen, undo removes it, redo brings it back
    const before = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    await penStroke(page, 0.25, 0.45);
    await quiet(page);
    const drawn = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    const addedPx = await changedPixels(page, before, drawn);
    check(addedPx > 50, `beat=worker: pen stroke drawn on worker canvas (${addedPx} px changed)`);

    await page.click("#undo");
    await quiet(page);
    const undone = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    const afterUndoPx = await changedPixels(page, before, undone);
    check(afterUndoPx < 30, `beat=worker: undo removes stroke (${afterUndoPx} px diff from before)`);

    await page.click("#redo");
    await quiet(page);
    const redone = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    const afterRedoPx = await changedPixels(page, drawn, redone);
    check(afterRedoPx < 30, `beat=worker: redo restores stroke (${afterRedoPx} px diff from drawn)`);

    // performance.now() used as frame time: freeze document.timeline.currentTime and verify wheel glide still moves
    const y0 = (await viewState(page)).y;
    await page.evaluate(() => {
      const frozen = document.timeline.currentTime;
      Object.defineProperty(document.timeline, "currentTime", { configurable: true, get: () => frozen });
    });
    const box = await page.locator("#canvas").boundingBox();
    await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5);
    await page.mouse.wheel(0, 240);
    await page.waitForTimeout(350);
    await quiet(page);
    const y1 = (await viewState(page)).y;
    check(
      y1 > y0 + 20,
      `beat=worker: wheel glides using performance.now() despite frozen timeline (${y0.toFixed(1)} -> ${y1.toFixed(1)})`,
    );

    // idle zero wake-ups: no beat and nothing asked of the worker across 350 ms idle
    await quiet(page);
    await page.waitForTimeout(150);
    const idle1 = await page.evaluate(() => window.oxnote.presenter.stats());
    await page.waitForTimeout(350);
    const idle2 = await page.evaluate(() => window.oxnote.presenter.stats());
    check(
      idle1.beats === idle2.beats && idle2.waiting === 0,
      `beat=worker: zero worker wake-ups when idle (${JSON.stringify(idle1)} -> ${JSON.stringify(idle2)})`,
    );

    // backpressure: maxInFlight stays <= 1 under rapid wheel + strokes
    for (let i = 0; i < 10; i++) {
      await page.mouse.wheel(0, i % 2 ? 120 : -120);
      await page.waitForTimeout(10);
    }
    await quiet(page);
    const bp = await page.evaluate(() => window.oxnote.presenter.stats());
    check(
      bp.maxInFlight <= 1 && bp.inFlight === 0,
      `beat=worker: at most one picture in flight (max=${bp.maxInFlight}, now=${bp.inFlight})`,
    );

    // input in step with the page's frames, as a held key or a finger: a frame for each, not for every second one
    const inStep = (way) => page.evaluate(async (way) => {
      const v = window.oxnote.viewer();
      const frame = v.frame.bind(v);
      let frames = 0;
      v.frame = (...a) => (frames++, frame(...a));
      const next = () => new Promise(requestAnimationFrame);
      const canvas = document.getElementById("canvas");
      const r = canvas.getBoundingClientRect();
      const pointer = (type, dy) =>
        canvas.dispatchEvent(
          new PointerEvent(type, {
            pointerId: 1,
            pointerType: "mouse",
            button: type === "pointermove" ? -1 : 0,
            buttons: type === "pointerup" ? 0 : 1,
            clientX: r.x + 100,
            clientY: r.y + 150 + dy,
            bubbles: true,
          }),
        );
      window.oxnote.setTool("hand");
      pointer("pointerdown", 0);
      for (let i = 1; i <= 60; i++) {
        pointer("pointermove", -i * way);
        await next();
      }
      pointer("pointerup", -60 * way);
      delete v.frame;
      return frames;
    }, way);
    // small, for a slow GPU gets fewer; and again on a busy machine
    const whole = page.viewportSize();
    await page.setViewportSize({ width: 420, height: 420 });
    await quiet(page);
    let [got, way] = [0, 1];
    for (const end = Date.now() + 30000; got <= 45 && Date.now() < end; ) {
      got = Math.max(got, await inStep(way));
      // back again: many rounds would leave the ink behind
      way = -way;
    }
    check(got > 45, `beat=worker: input in step with the frames gets all of them (${got} of 60)`);
    await page.setViewportSize(whole);
    await quiet(page);


    // resize without blank frame or InvalidStateError
    const origSize = page.viewportSize();
    const inkBeforeResize = await inked(page);
    for (const [w, h] of [
      [1040, 720],
      [960, 680],
      [origSize.width, origSize.height],
    ]) {
      await page.setViewportSize({ width: w, height: h });
      await page.waitForTimeout(120);
      await quiet(page);
      const share = await inked(page);
      check(share > 0.002, `beat=worker: resize to ${w}x${h} keeps page drawn (inked=${share.toFixed(4)})`);
    }
    check(inkBeforeResize > 0.002, `beat=worker: ink present before resize (${inkBeforeResize.toFixed(4)})`);

    // resize while hover pointermove arms a beat: pending must not stay stuck true after disarm
    await page.evaluate(async () => {
      window.oxnote.viewer().pace_tip(false);
      window.oxnote.setTool("pen");
      const stage = document.getElementById("stage");
      const canvas = document.getElementById("canvas");
      const r = canvas.getBoundingClientRect();
      for (let i = 1; i <= 8; i++) {
        await new Promise(requestAnimationFrame);
        canvas.dispatchEvent(
          new PointerEvent("pointermove", {
            clientX: r.left + 100 + i * 5,
            clientY: r.top + 200,
            pointerType: "pen",
            bubbles: true,
          }),
        );
        stage.style.maxWidth = `${r.width - i * 8}px`;
      }
      stage.style.maxWidth = "";
    });
    await quiet(page);
    check(
      await page.evaluate(() => !window.oxnote.framePending()),
      "beat=worker: resize beside hover settles without stuck pending",
    );

    // context loss on OffscreenCanvas restores system cursor
    await page.evaluate(() => {
      window.oxnote.viewer().pace_tip(false);
      window.oxnote.setTool("pen");
    });
    const b2 = await page.locator("#canvas").boundingBox();
    await page.mouse.move(b2.x + b2.width * 0.4, b2.y + b2.height * 0.4);
    await quiet(page);
    const cursorBeforeLoss = await page.evaluate(() => document.getElementById("stage").style.cursor);
    await page.evaluate(() => {
      // __offscreens[0] is the Viewer's drawn OffscreenCanvas (later entries may come from test helpers)
      const target = window.__offscreens[0];
      target?.dispatchEvent(new Event("webglcontextlost"));
    });
    const cursorAfterLoss = await page.evaluate(() => document.getElementById("stage").style.cursor);
    check(
      cursorBeforeLoss === "none" && cursorAfterLoss !== "none",
      `beat=worker: OffscreenCanvas webglcontextlost restores cursor (${cursorBeforeLoss} -> ${cursorAfterLoss})`,
    );
    await page.close();
  }

  // 4. Worker failure falls back cleanly to direct path
  {
    let failWorker = true;
    setBeatRoute((req, res, filePath) => {
      if (!failWorker || !filePath.endsWith("beat-worker.js")) return null;
      res.end('throw new Error("simulated beat-worker failure");');
      return true;
    });
    const page = await startPage("&beat=worker");
    await pickFolder(page, notebook);
    await quiet(page);
    const stats = await page.evaluate(() => window.oxnote?.presenter.stats() ?? null);
    check(
      stats?.mode === "direct" && !stats?.worker,
      `beat fallback: broken worker falls back to direct (${JSON.stringify(stats)})`,
    );
    const before = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    await penStroke(page, 0.3, 0.5);
    await quiet(page);
    const after = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    check((await changedPixels(page, before, after)) > 50, "beat fallback: drawing works after fallback to direct");
    await page.close();
    setBeatRoute(null);
  }

  // 5. Negative detection: slow frames on heavy page must NOT switch
  {
    const page = await startPage("");
    await pickFolder(page, notebook);
    await quiet(page);
    // inject 18 ms busy work into every viewer.frame() so frames run at ~30 fps while rAF is NOT halved
    await page.evaluate(() => {
      const v = window.oxnote.viewer();
      const orig = v.frame.bind(v);
      v.frame = (...a) => {
        const end = performance.now() + 18;
        while (performance.now() < end) {}
        return orig(...a);
      };
    });
    const box = await page.locator("#canvas").boundingBox();
    await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5);
    for (let i = 0; i < 12; i++) {
      await page.mouse.wheel(0, 60);
      await page.waitForTimeout(35);
    }
    await page.waitForTimeout(300);
    const stats = await page.evaluate(() => window.oxnote.presenter.stats());
    check(stats.mode === "direct", `beat negative (slow frames): stays direct (${JSON.stringify(stats)})`);
    await page.close();
  }

  // 6. Negative detection: 30 Hz display (both main and worker rAF at 33 ms) must NOT switch
  {
    setBeatRoute((req, res, filePath, fs) => {
      if (!filePath.endsWith("beat-worker.js")) return null;
      const src = fs.readFileSync(filePath, "utf8");
      const throttle = `
const __realRaf = self.requestAnimationFrame.bind(self);
let __last = performance.now();
self.requestAnimationFrame = (cb) => {
  const wait = Math.max(0, __last + 34 - performance.now());
  return setTimeout(() => { __last = performance.now(); cb(__last); }, wait);
};
self.cancelAnimationFrame = (id) => clearTimeout(id);
`;
      res.end(throttle + src);
      return true;
    });
    const page = await startPage("", [
      THROTTLE_INIT,
      () => {
        window.__throttleMainMs = 34;
      },
    ]);
    await pickFolder(page, notebook);
    await page.waitForTimeout(700);
    const stats = await page.evaluate(() => window.oxnote.presenter.stats());
    check(
      stats.mode === "direct" && !stats.worker,
      `beat negative (30 Hz display): stays direct and terminates probe worker (${JSON.stringify(stats)})`,
    );
    await page.close();
    setBeatRoute(null);
  }

  // 7. Negative detection: hidden tab must NOT switch
  {
    const page = await startPage("", [
      THROTTLE_INIT,
      () => {
        window.__throttleMainMs = 34;
        Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
      },
    ]);
    await pickFolder(page, notebook);
    await page.waitForTimeout(600);
    const stats = await page.evaluate(() => window.oxnote.presenter.stats());
    check(stats.mode === "direct", `beat negative (hidden tab): stays direct while hidden (${JSON.stringify(stats)})`);
    await page.close();
  }

  // 8. Live toggle ON -> OFF while running, state preservation, stroke during switch, no blank frame, no flapping
  {
    const page = await startPage("", [THROTTLE_INIT]);
    await pickFolder(page, notebook);
    await quiet(page);
    const initial = await page.evaluate(() => window.oxnote.presenter.stats());
    check(initial.mode === "direct", `beat live: starts direct (${initial.mode})`);

    // Set non-default view, tool, and draw stroke 1
    const box = await page.locator("#canvas").boundingBox();
    await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5);
    await page.mouse.wheel(0, 120);
    await page.waitForTimeout(300);
    await quiet(page);
    await penStroke(page, 0.25, 0.4);
    await quiet(page);
    const beforeView = await viewState(page);
    const beforeShot = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });

    // Watch #stage for any frame where canvas is empty/missing during switch
    await page.evaluate(() => {
      window.__canvasCounts = [];
      const stage = document.getElementById("stage");
      new MutationObserver(() => {
        window.__canvasCounts.push(stage.querySelectorAll("canvas").length);
      }).observe(stage, { childList: true });
    });

    // Turn battery saver ON (main rAF halved to 34 ms, worker stays ~16 ms) + trigger focus
    await page.evaluate(() => {
      window.__throttleMainMs = 34;
      window.dispatchEvent(new Event("focus"));
    });
    await turned(page, "worker");
    await quiet(page);

    const afterOn = await page.evaluate(() => window.oxnote.presenter.stats());
    const afterOnView = await viewState(page);
    const afterOnShot = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    const counts = await page.evaluate(() => window.__canvasCounts);
    const toolsAfter = await page.evaluate(() => window.oxnote.viewer().tools());
    const toolAfter = [toolsAfter & 255, toolsAfter >> 8 & 255];
    const canUndoAfter = await page.evaluate(() => window.oxnote.viewer().can_undo());

    check(
      afterOn.mode === "worker" && afterOn.switches === 1,
      `beat live: switched to worker (${JSON.stringify(afterOn)})`,
    );
    check(
      Math.abs(afterOnView.x - beforeView.x) < 0.5 &&
        Math.abs(afterOnView.y - beforeView.y) < 0.5 &&
        Math.abs(afterOnView.zoom - beforeView.zoom) < 0.001,
      `beat live: view preserved (${JSON.stringify(beforeView)} -> ${JSON.stringify(afterOnView)})`,
    );
    check(
      toolAfter[0] === 1 && toolAfter[1] === 1 && canUndoAfter,
      `beat live: tool (${toolAfter.join("/")}) and undo (${canUndoAfter}) preserved`,
    );
    check(
      counts.length > 0 && counts.every((n) => n >= 1),
      `beat live: canvas never absent from DOM during swap (counts=${JSON.stringify(counts)})`,
    );
    const swapDiff = await changedPixels(page, beforeShot, afterOnShot);
    check(swapDiff < 60, `beat live: same page image after switch without blank/stale frame (${swapDiff} px diff)`);

    // Check interactions on the new canvas: stroke 2, text box, scroll bar, PDF tiles, page change
    await penStroke(page, 0.35, 0.55);
    await quiet(page);
    const afterStroke2 = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    check((await changedPixels(page, afterOnShot, afterStroke2)) > 50, "beat live: new stroke draws on swapped canvas");

    // Text box on swapped canvas
    await page.evaluate(() => window.oxnote.setTool("text"));
    await page.mouse.click(box.x + box.width * 0.45, box.y + box.height * 0.35);
    await page.keyboard.type("beat");
    await page.keyboard.press("Escape");
    await quiet(page);
    const afterText = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    check((await changedPixels(page, afterStroke2, afterText)) > 10, "beat live: text box works on swapped canvas");

    // Scroll bars on swapped canvas: scroll down and check hover over scrollbar
    await page.evaluate(() => window.oxnote.setTool("hand"));
    await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5);
    // looked at from inside: it fades while a busy machine answers
    await page.evaluate(() => {
      window.__barOn = false;
      const look = () => {
        window.__barOn ||= !!document.querySelector("#over .bar.down")?.classList.contains("on");
        if (!window.__barOn) requestAnimationFrame(look);
      };
      look();
    });
    await page.mouse.wheel(0, 180);
    const barOn = await page.waitForFunction(() => window.__barOn, null, { timeout: 15000 }).then(
      () => true,
      () => false,
    );
    await quiet(page);
    check(barOn, "beat live: scroll bars respond on swapped canvas");

    // PDF tiles and page creation/change keep working on swapped canvas
    const tilesBefore = await page.evaluate(() => window.oxnote.tilesFromWorker());
    await page.click("#fit");
    await page.mouse.move(box.x + box.width * 0.78, box.y + box.height * 0.2);
    await page.keyboard.down("Control");
    await page.mouse.wheel(0, -300);
    await page.keyboard.up("Control");
    await page.waitForTimeout(500);
    await quiet(page);
    const tilesAfter = await page.evaluate(() => window.oxnote.tilesFromWorker());
    check(tilesAfter > tilesBefore, `beat live: PDF tiles render on swapped canvas (${tilesBefore} -> ${tilesAfter})`);

    // Create and switch to a new page, draw, and switch back
    await page.click("#new-page");
    await page.waitForSelector("#tree .page >> nth=1");
    await page.locator("#tree .page").nth(1).click();
    await quiet(page);
    const page2Before = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    await penStroke(page, 0.3, 0.3);
    await quiet(page);
    const page2After = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    const page2Diff = await changedPixels(page, page2Before, page2After);
    check(page2Diff > 50, `beat live: page change and drawing work on swapped canvas (${page2Diff} px changed)`);
    await page.locator("#tree .page").nth(0).click();
    await quiet(page);

    // Stroke during switch: trigger switch back to direct right as a stroke starts; stroke must complete uninterrupted
    // Wait for cooldown to expire first
    await page.waitForTimeout(3200);
    await page.evaluate(() => {
      window.__throttleMainMs = 0;
      window.oxnote.setTool("pen");
    });
    const opsBefore = await page.evaluate(() => window.oxnote.viewer().op_count());
    const [sx, sy] = [box.x + box.width * 0.25, box.y + box.height * 0.65];
    await page.mouse.move(sx, sy);
    await page.mouse.down();
    // Request switch mid-stroke via focus event
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    for (let i = 1; i <= 10; i++) {
      await page.mouse.move(sx + i * 10, sy + (i % 2) * 15);
      await page.waitForTimeout(20);
    }
    const modeMidStroke = await page.evaluate(() => window.oxnote.presenter.stats().mode);
    check(modeMidStroke === "worker", `beat live: does not flip mid-stroke (mode=${modeMidStroke})`);
    await page.mouse.up();

    // Now that the stroke lifted, the switch to direct completes
    await turned(page, "direct");
    await quiet(page);
    const opsAfter = await page.evaluate(() => window.oxnote.viewer().op_count());
    const afterOff = await page.evaluate(() => window.oxnote.presenter.stats());
    check(opsAfter > opsBefore, `beat live: stroke started during switch was kept (ops ${opsBefore} -> ${opsAfter})`);
    check(
      afterOff.mode === "direct" && !afterOff.worker && afterOff.switches === 2,
      `beat live: switched back to direct and terminated worker (${JSON.stringify(afterOff)})`,
    );

    // No flapping: rapid deadband / cooldown triggers must not flip again
    await page.evaluate(() => {
      window.__throttleMainMs = 34;
      window.dispatchEvent(new Event("focus"));
    });
    await page.waitForTimeout(450);
    const noFlap = await page.evaluate(() => window.oxnote.presenter.stats());
    check(
      noFlap.mode === "direct" && noFlap.switches === 2,
      `beat live: cooldown prevents flapping (${JSON.stringify(noFlap)})`,
    );

    // Undo still works across both switches!
    const opsBeforeUndo = await page.evaluate(() => window.oxnote.viewer().op_count());
    await page.click("#undo");
    await quiet(page);
    const opsAfterUndo = await page.evaluate(() => window.oxnote.viewer().op_count());
    check(
      opsAfterUndo > opsBeforeUndo,
      `beat live: undo history intact after round-trip switch (${opsBeforeUndo} -> ${opsAfterUndo})`,
    );

    // Context-loss listener moved to the new direct <canvas> element
    await page.evaluate(() => {
      window.oxnote.viewer().pace_tip(false);
      window.oxnote.setTool("pen");
    });
    await page.mouse.move(box.x + box.width * 0.42, box.y + box.height * 0.42);
    await quiet(page);
    const curBefore = await page.evaluate(() => document.getElementById("stage").style.cursor);
    await page.evaluate(() => window.oxnote.presenter.surface().dispatchEvent(new Event("webglcontextlost")));
    const curAfter = await page.evaluate(() => document.getElementById("stage").style.cursor);
    check(
      curBefore === "none" && curAfter !== "none",
      `beat live: webglcontextlost listener moved to new direct canvas (${curBefore} -> ${curAfter})`,
    );

    await page.close();
  }

  // 9. Mid-session worker crash falls back cleanly to direct path
  {
    setBeatRoute((req, res, filePath, fs) => {
      if (!filePath.endsWith("beat-worker.js")) return null;
      const src = fs.readFileSync(filePath, "utf8");
      const patched = src.replace(
        "self.onmessage =",
        "let pictures = 0;" +
          ' self.addEventListener("message", ({ data }) => {' +
          ' if (data.type === "picture" && ++pictures === 8) throw new Error("mid-session worker crash");' +
          " });\nself.onmessage =",
      );
      res.end(patched);
      return true;
    });
    const page = await startPage("&beat=worker");
    await pickFolder(page, notebook);
    await quiet(page);
    // Draw strokes until the 8th present crashes the worker
    for (let i = 0; i < 4; i++) {
      await penStroke(page, 0.25 + i * 0.05, 0.45);
    }
    await page.waitForFunction(() => window.oxnote.presenter.stats().mode === "direct", null, { timeout: 20000 });
    await quiet(page);
    const stats = await page.evaluate(() => window.oxnote.presenter.stats());
    check(
      stats.mode === "direct" && !stats.worker,
      `beat mid-session crash: fell back to direct (${JSON.stringify(stats)})`,
    );
    const before = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    await penStroke(page, 0.35, 0.6);
    await quiet(page);
    const after = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    check((await changedPixels(page, before, after)) > 50, "beat mid-session crash: drawing works after fallback");
    await page.close();
    setBeatRoute(null);
  }

  // 10. Passive detection without focus/visibilitychange (e.g. Control Center toggle without blur)
  //     plus stroke started right while async switchTo is in progress
  {
    const page = await startPage("", [THROTTLE_INIT]);
    await pickFolder(page, notebook);
    await quiet(page);
    // Open a clean blank page so software SwiftShader PDF-tile uploads do not spike drawMs > 8 ms during the streak.
    await page.click("#new-page");
    await page.waitForSelector("#tree .page >> nth=1");
    await page.locator("#tree .page").nth(1).click();
    await quiet(page);
    await page.evaluate(() => {
      window.__throttleMainMs = 34;
    });
    const box = await page.locator("#canvas").boundingBox();
    await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5);
    // Continuous cheap frames (wheel glide) trigger passive streak -> worker confirmation -> switch without focus event
    // on and on: a slow frame of a busy machine starts the count anew
    let i = 0;
    for (const end = Date.now() + 40000; Date.now() < end; ) {
      await page.mouse.wheel(0, i++ % 16 < 8 ? 60 : -60);
      await page.waitForTimeout(35);
      if (await page.evaluate(() => window.oxnote.presenter.stats().mode === "worker")) break;
    }
    await page.waitForFunction(() => window.oxnote.presenter.stats().mode === "worker", null, { timeout: 15000 });
    await quiet(page);
    const stats = await page.evaluate(() => window.oxnote.presenter.stats());
    check(
      stats.mode === "worker" && stats.switches === 1,
      `beat passive: switches to worker from continuous frames without focus event (${JSON.stringify(stats)})`,
    );

    // Trigger an explicit live switch back to direct and start a pen stroke synchronously while it awaits GPU init
    await page.evaluate(() => window.oxnote.setTool("pen"));
    const opsBefore = await page.evaluate(() => window.oxnote.viewer().op_count());
    const switchPromise = page.evaluate(() => window.oxnote.presenter.go("direct"));
    const [sx, sy] = [box.x + box.width * 0.3, box.y + box.height * 0.55];
    await page.mouse.move(sx, sy);
    await page.mouse.down();
    for (let i = 1; i <= 8; i++) {
      await page.mouse.move(sx + i * 10, sy + (i % 2) * 12);
      await page.waitForTimeout(10);
    }
    await page.mouse.up();
    await switchPromise;
    await quiet(page);
    const opsAfter = await page.evaluate(() => window.oxnote.viewer().op_count());
    check(
      opsAfter > opsBefore,
      `beat race: stroke started during async switch completes without error (ops ${opsBefore} -> ${opsAfter})`,
    );
    await page.close();
  }

  // 11. Stepped switch under 4x CDP CPU throttling: short blocks, strokes/page-change/resize during switch,
  //     mid-switch cancel when battery saver turns off, and ?beattimes overlay (absent by default).
  {
    // Verify ?beattimes overlay is absent without the query flag
    const plain = await startPage("");
    await pickFolder(plain, notebook);
    await quiet(plain);
    const hasPlainOverlay = await plain.evaluate(() => !!document.getElementById("beattimes"));
    check(!hasPlainOverlay, "beat3: #beattimes overlay absent by default");
    await plain.close();

    // Test with ?beattimes and 4x CPU throttling
    const page = await startPage("&beattimes", [THROTTLE_INIT]);
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Emulation.setCPUThrottlingRate", { rate: 4 });
    await pickFolder(page, notebook);
    await quiet(page);

    const hasOverlay = await page.evaluate(() => !!document.getElementById("beattimes"));
    check(hasOverlay, "beat3: #beattimes overlay created with ?beattimes");

    // 11a. No piece of a switch blocks for long, there and back; the best of three, as a busy machine adds its own pauses
    const best = {};
    let overlayText = "";
    for (let tries = 0; tries < 3 && !(best.worker?.maxBlockMs < 50 && best.direct?.maxBlockMs < 50); tries++) {
      for (const to of ["worker", "direct"]) {
        await page.evaluate((to) => window.oxnote.presenter.go(to), to);
        await quiet(page);
        await page.waitForTimeout(100);
        const t = await page.evaluate(() => window.oxnote.presenter.times());
        if (t.status === "done" && !(best[to]?.maxBlockMs <= t.maxBlockMs)) best[to] = t;
        overlayText = await page.evaluate(() => document.getElementById("beattimes")?.textContent ?? "");
      }
    }
    for (const to of ["worker", "direct"]) {
      const { maxBlockMs, phases } = best[to] ?? { phases: {} };
      const longest = Object.entries(phases).map(([name, p]) => `${name} ${p.maxMs.toFixed(1)}`);
      check(
        maxBlockMs < 50 && phases.pipelines.steps >= 10,
        `beat3 (4x CPU): every piece of a switch to ${to} is short (${maxBlockMs?.toFixed(1)} ms: ${longest.join(", ")})`,
      );
    }
    check(
      overlayText.includes("detect->swap:") && overlayText.includes("max block:") && overlayText.includes("pipelines:"),
      `beat3: ?beattimes overlay shows phases (${overlayText.replace(/\n/g, " | ")})`,
    );

    await cdp.send("Emulation.setCPUThrottlingRate", { rate: 1 });

    // 11b. Input and full stroke drawn mid-switch stay visible on swapped canvas
    await page.evaluate(() => window.oxnote.setTool("pen"));
    const beforeStrokeShot = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    const ops0 = await page.evaluate(() => window.oxnote.viewer().op_count());
    const box = await page.locator("#canvas").boundingBox();
    const swStroke = page.evaluate(() => window.oxnote.presenter.go("worker"));
    await page.waitForFunction(() => window.oxnote.presenter.stats().switching, null, { polling: 5, timeout: 5000 }).catch(() => {});
    const [sx, sy] = [box.x + box.width * 0.25, box.y + box.height * 0.5];
    await page.mouse.move(sx, sy);
    await page.mouse.down();
    for (let i = 1; i <= 10; i++) {
      await page.mouse.move(sx + i * 14, sy + (i % 2) * 18);
      await page.waitForTimeout(12);
    }
    await page.mouse.up();
    await swStroke;
    await quiet(page);
    const ops1 = await page.evaluate(() => window.oxnote.viewer().op_count());
    const afterStrokeShot = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    const strokeDiff = await changedPixels(page, beforeStrokeShot, afterStrokeShot);
    check(
      ops1 > ops0 && strokeDiff > 50,
      `beat3: stroke drawn during switch kept and rendered on new canvas (ops ${ops0}->${ops1}, ${strokeDiff} px)`,
    );

    // 11c. Resize during switch: swapped canvas matches new size with ink drawn
    const origSize = page.viewportSize();
    const swResize = page.evaluate(() => window.oxnote.presenter.go("direct"));
    await page.setViewportSize({ width: 960, height: 660 });
    await swResize;
    await quiet(page);
    const canvasDims = await page.evaluate(() => {
      const c = document.getElementById("canvas");
      const r = c.getBoundingClientRect();
      return { cw: c.width, ch: c.height, rw: Math.round(r.width), rh: Math.round(r.height) };
    });
    const shareResized = await inked(page);
    check(
      Math.abs(canvasDims.cw - canvasDims.rw) <= 2 && Math.abs(canvasDims.ch - canvasDims.rh) <= 2 && shareResized > 0.002,
      `beat3: resize during switch lands at new size without blank (${JSON.stringify(canvasDims)}, inked=${shareResized.toFixed(4)})`,
    );
    await page.setViewportSize(origSize);
    await quiet(page);

    // 11d. Page change during switch: swapped canvas shows the newly opened page
    await page.click("#new-page");
    await page.waitForSelector("#tree .page >> nth=1");
    await page.locator("#tree .page").nth(1).click();
    await quiet(page);
    // Draw a distinct stroke on page 2, then go back to page 1
    await penStroke(page, 0.35, 0.35);
    await quiet(page);
    const page2Ref = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    await page.locator("#tree .page").nth(0).click();
    await quiet(page);
    // Start switching to worker while on page 1, then immediately click page 2 mid-switch
    const swPage = page.evaluate(() => window.oxnote.presenter.go("worker"));
    await page.locator("#tree .page").nth(1).click();
    await swPage;
    await quiet(page);
    const afterPageSwitch = await page.locator("#canvas").screenshot({ style: PAGE_ONLY });
    const pageMatchDiff = await changedPixels(page, page2Ref, afterPageSwitch);
    check(
      pageMatchDiff < 80,
      `beat3: page change during switch lands on the newly chosen page (${pageMatchDiff} px diff from page 2)`,
    );
    await page.locator("#tree .page").nth(0).click();
    await quiet(page);

    // Return to direct before testing auto-cancel
    await page.evaluate(() => window.oxnote.presenter.go("direct"));
    await quiet(page);

    // 11e. Battery saver toggled off again mid-switch cancels cleanly and stays direct
    await page.waitForTimeout(3100); // wait out cooldown
    await cdp.send("Emulation.setCPUThrottlingRate", { rate: 4 });
    await page.evaluate(() => {
      window.__throttleMainMs = 34;
      window.dispatchEvent(new Event("focus"));
    });
    await page.waitForFunction(() => window.oxnote.presenter.stats().switching, null, { polling: 5, timeout: 20000 });
    // Turn battery saver OFF while switch is still stepping!
    await page.evaluate(() => {
      window.__throttleMainMs = 0;
      window.dispatchEvent(new Event("focus"));
    });
    await page.waitForFunction(() => !window.oxnote.presenter.stats().switching, null, { polling: 10, timeout: 20000 });
    await cdp.send("Emulation.setCPUThrottlingRate", { rate: 1 });
    await quiet(page);
    const cancelStats = await page.evaluate(() => window.oxnote.presenter.stats());
    const cancelTimes = await page.evaluate(() => window.oxnote.presenter.times());
    check(
      cancelStats.mode === "direct" && !cancelStats.worker && cancelTimes?.status === "cancelled",
      `beat3: battery saver off mid-switch cancels cleanly (stats=${JSON.stringify(cancelStats)}, status=${cancelTimes?.status})`,
    );

    await page.close();
  }

  check(errors.length === 0, `beat: no page errors${errors.length ? `: ${errors.join(" | ")}` : ""}`);
}
