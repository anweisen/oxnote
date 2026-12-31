// The canvas on the page is lost, or stands still (`ONLY=losses`; `CASE`: only the cases with this in their name): with
// WebGPU, in software here, and with WebGL2, where nothing was switched before and where something was. Whatever it is,
// there is a canvas again that shows what is drawn, with the page, view, tool, edits and stroke it had.
const { cpus } = require("node:os");
const { quiet, PAGE_ONLY, THROTTLE_INIT, GPU_ARGS } = require("./beat.js");
const { COUNT_WORKERS_INIT } = require("./faults.js");
const { chosen } = require("./shell.js");

// keeps the devices and contexts, the oldest first, and can have them fail. `none`: there is no other canvas for now
const LOSS_INIT = () => {
  const t = (window.losses = { devices: [], contexts: [], made: [], noTexture: 0, refused: 0, silent: false, none: false });
  const never = new Promise(() => {});
  if (window.GPUAdapter) {
    const request = GPUAdapter.prototype.requestDevice;
    GPUAdapter.prototype.requestDevice = async function (...a) {
      if (t.silent || t.noDevice) return never;
      const device = await request.apply(this, a);
      t.devices.push(device);
      return device;
    };
    const texture = GPUCanvasContext.prototype.getCurrentTexture;
    GPUCanvasContext.prototype.getCurrentTexture = function () {
      if (this.canvas !== t.good && t.noTexture-- > 0) {
        t.refused++;
        throw new DOMException("simulated", "InvalidStateError");
      }
      return texture.call(this);
    };
    const done = GPUQueue.prototype.onSubmittedWorkDone;
    GPUQueue.prototype.onSubmittedWorkDone = function () {
      t.asked = (t.asked ?? 0) + 1;
      return t.silent ? never : done.call(this);
    };
  }
  for (const { prototype } of [HTMLCanvasElement, OffscreenCanvas]) {
    const real = prototype.getContext;
    prototype.getContext = function (kind, ...a) {
      if (t.none && this.id !== "canvas") return null;
      const gl = real.call(this, kind, ...a);
      if (kind === "webgl2") t.made.push(performance.now());
      if (kind === "webgl2" && gl && !t.contexts.includes(gl)) t.contexts.push(gl);
      return gl;
    };
  }
  // the one on the page unless `which` says another one
  t.lose = (which = -1) => {
    if (/^Gl/.test(window.oxnote.viewer().backend())) t.contexts.at(which).getExtension("WEBGL_lose_context").loseContext();
    else t.devices.at(which).destroy();
  };
  // what a lost context gives in some browsers
  t.nothing = () => {
    for (const kind of ["Texture", "Sampler", "Shader", "Program", "Renderbuffer", "Buffer", "Framebuffer"]) {
      const real = WebGL2RenderingContext.prototype[`create${kind}`];
      WebGL2RenderingContext.prototype[`create${kind}`] = function (...a) {
        return this.isContextLost() ? null : real.apply(this, a);
      };
    }
  };
  // a call of the viewer stops in the middle, as after a panic: it stays locked
  t.crash = () => {
    const real = Performance.prototype.now;
    Performance.prototype.now = () => {
      throw new WebAssembly.RuntimeError("unreachable");
    };
    try {
      window.oxnote.viewer().frame(0, 0);
    } catch {
    } finally {
      Performance.prototype.now = real;
    }
  };
  t.hide = (hidden) => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => (hidden ? "hidden" : "visible") });
    document.dispatchEvent(new Event("visibilitychange", { bubbles: true }));
  };
  t.pen = (type, x, y) => {
    document.getElementById("stage").setPointerCapture = () => {};
    const canvas = document.getElementById("canvas");
    const r = canvas.getBoundingClientRect();
    const buttons = type === "pointerup" ? 0 : 1;
    const e = new PointerEvent(type, {
      ...{ pointerId: 7, pointerType: "pen", button: type === "pointermove" ? -1 : 0, buttons, pressure: 0.9 },
      ...{ clientX: r.x + x, clientY: r.y + y, bubbles: true, cancelable: true },
    });
    e.getCoalescedEvents = () => [e];
    canvas.dispatchEvent(e);
  };
};

const ways = { WebGPU: "&webgpu&beat=direct", WebGL2: "&beat=direct" };
const wait = (ms) => new Promise((done) => setTimeout(done, ms));

module.exports = async function lossChecks({ browser, start, check, pickFolder, notebook, changedPixels }) {
  const cases = {};
  const add = (name, run) => (cases[name] = run);

  const shot = (page) => page.locator("#stage").screenshot({ style: PAGE_ONLY });
  const stats = (page) => page.evaluate(() => window.oxnote.presenter.stats());
  const backend = (page) => page.evaluate(() => window.oxnote.viewer().backend());
  const lose = (page, which) => page.evaluate((which) => window.losses.lose(which), which);
  // a stroke shows, for some time at the latest
  const draws = async (page, name, ms = 15000) => {
    const y = 140 + 40 * (page.strokes = (page.strokes ?? 0) + 1);
    const before = await shot(page);
    await page.evaluate((y) => {
      window.oxnote.setTool("pen");
      window.losses.pen("pointerdown", 100, y);
      for (let i = 1; i < 30; i++) window.losses.pen("pointermove", 100 + i * 6, y + (i % 2) * 12);
      window.losses.pen("pointerup", 280, y);
    }, y);
    let px = 0;
    for (const end = Date.now() + ms; px < 50 && Date.now() < end; await wait(100))
      px = await changedPixels(page, before, await shot(page));
    check(px >= 50, `${name}: a stroke shows (${px} px)`);
    return px >= 50;
  };
  const open = async (own, errors, query, init = []) => {
    const page = await start(own, errors, query, [COUNT_WORKERS_INIT, LOSS_INIT, ...init]);
    await pickFolder(page, notebook);
    await quiet(page);
    return page;
  };

  const typeInto = async (page) => {
    await page.click("#new-page");
    await page.keyboard.press("Escape");
    await quiet(page);
    await page.click("#t-text");
    await page.mouse.click(700, 420);
  };
  const typed = (page) =>
    page.evaluate(() => {
      window.oxnote.viewer().text_select_all();
      return window.oxnote.viewer().text_copy();
    });
  const other = (page, n = 1, timeout = 20000) =>
    page.waitForFunction((n) => window.oxnote.presenter.stats().switches >= n, n, { timeout }).then(
      () => true,
      () => false,
    );
  const forget = (errors, what) => {
    for (let at; (at = errors.findIndex((e) => what.test(e))) >= 0; ) errors.splice(at, 1);
  };

  for (const [way, query] of Object.entries(ways)) {
    const is = way === "WebGPU" ? /^BrowserWebGpu/ : /^Gl/;
    add(`${way}, nothing switched yet`, async (own, errors, name) => {
      const page = await open(own, errors, query);
      check(is.test(await backend(page)), `${name}: it is that (${await backend(page)})`);
      const before = await shot(page);
      const view = await page.evaluate(() => (window.oxnote.setTool("lasso"), window.oxnote.viewer().view_state()));
      check(!(await stats(page)).loaded, `${name}: nothing was prepared for it`);
      await lose(page);
      await page.waitForFunction(() => window.oxnote.presenter.stats().switches === 1, null, { timeout: 15000 }).catch(() => {});
      await quiet(page).catch(() => {});
      const after = await page.evaluate(() => [window.oxnote.viewer().view_state(), window.oxnote.viewer().tools()]);
      check(
        after[0] === view && (after[1] & 255) === 5 && (after[1] >> 8 & 255) === 5,
        `${name}: view and tool stay (${after[1]})`,
      );
      const px = await changedPixels(page, before, await shot(page));
      check(px < 60, `${name}: the page shows as before without input (${px} px differ)`);
      if (await draws(page, name)) check(is.test(await backend(page)), `${name}: again with it (${await backend(page)})`);
      return page;
    });
    add(`${way}, under the pen`, async (own, errors, name) => {
      const page = await open(own, errors, query);
      const before = await shot(page);
      const ops = await page.evaluate(() => {
        const n = window.oxnote.viewer().op_count();
        window.oxnote.setTool("pen");
        window.losses.pen("pointerdown", 100, 400);
        for (let i = 1; i < 20; i++) window.losses.pen("pointermove", 100 + i * 3, 400 + (i % 2) * 9);
        window.losses.lose();
        return n;
      });
      let during = 0;
      for (let i = 20; i < 100 && during < 50; i++) {
        await page.evaluate((i) => window.losses.pen("pointermove", 100 + i * 3, 400 + (i % 2) * 9), i);
        await wait(50);
        if (i % 5 === 0) during = await changedPixels(page, before, await shot(page));
      }
      check(during >= 50, `${name}: the stroke shows before the lift (${during} px)`);
      await page.evaluate(() => window.losses.pen("pointerup", 400, 400));
      check((await page.evaluate(() => window.oxnote.viewer().op_count())) === ops + 1, `${name}: it is one stroke`);
      await draws(page, name);
      return page;
    });
    add(`${way}, in the background`, async (own, errors, name) => {
      const page = await open(own, errors, query);
      await page.evaluate(() => {
        window.losses.hide(true);
        window.losses.lose();
      });
      await wait(700);
      await page.evaluate(() => window.losses.hide(false));
      await draws(page, name);
      return page;
    });
    add(`${way}, during the first look at the frames`, async (own, errors, name) => {
      const halved = [THROTTLE_INIT, () => (window.__throttleMainMs = 34)];
      const page = await start(own, errors, way === "WebGPU" ? "&webgpu" : "", [COUNT_WORKERS_INIT, LOSS_INIT, ...halved]);
      await lose(page);
      await pickFolder(page, notebook);
      await quiet(page).catch(() => {});
      await draws(page, name);
      return page;
    });
    add(`${way}, time and again`, async (own, errors, name) => {
      const page = await open(own, errors, query);
      for (let i = 0; i < 4; i++) {
        await lose(page);
        if (!(await draws(page, `${name}, ${i + 1}`))) break;
      }
      return page;
    });
    add(`${way}, without a network`, async (own, errors, name) => {
      const page = await open(own, errors, query);
      const asked = [];
      await page.route("**/*", (route) => (asked.push(route.request().url()), route.abort()));
      await lose(page);
      await draws(page, name);
      check(asked.length === 0, `${name}: it needs nothing from there (${asked})`);
      forget(errors, /net::ERR_FAILED/);
      return page;
    });
    add(`${way}, a browser without workers' canvases`, async (own, errors, name) => {
      const page = await open(own, errors, query, [() => delete HTMLCanvasElement.prototype.transferControlToOffscreen]);
      await lose(page);
      await draws(page, name);
      return page;
    });
    add(`${way}, the one given up`, async (own, errors, name) => {
      const page = await open(own, errors, query);
      check(await page.evaluate(() => window.oxnote.presenter.go("worker")), `${name}: it went over`);
      const gone = await page.evaluate((gpu) => {
        const { devices, contexts } = window.losses;
        if (gpu) devices[0].destroy();
        else contexts[0].getExtension("WEBGL_lose_context").loseContext();
        return gpu ? devices.length : contexts.length;
      }, way === "WebGPU");
      check(gone > 0, `${name}: there is one (${gone})`);
      await wait(500);
      const now = await stats(page);
      check(now.mode === "worker" && now.switches === 1, `${name}: its loss changes nothing (${JSON.stringify(now)})`);
      await draws(page, name);
      return page;
    });
    add(`${way}, after there and back`, async (own, errors, name) => {
      const page = await open(own, errors, query);
      const went = await page.evaluate(async () => [
        await window.oxnote.presenter.go("worker"),
        await window.oxnote.presenter.go("direct"),
      ]);
      check(went.every(Boolean) && is.test(await backend(page)), `${name}: there and back (${went})`);
      await lose(page);
      await draws(page, name);
      return page;
    });
    add(`${way}, just after the page opened`, async (own, errors, name) => {
      // the page's clock stays within its first second
      const slow = () => {
        const real = Performance.prototype.now;
        Performance.prototype.now = function () {
          return real.call(this) / 60;
        };
      };
      const page = await open(own, errors, query, [slow]);
      await lose(page);
      check(await other(page), `${name}: there is another canvas`);
      check((await page.evaluate(() => performance.now())) < 1000, `${name}: within the first second`);
      await draws(page, name);
      return page;
    });
    add(`${way}, while a text is typed`, async (own, errors, name) => {
      const page = await open(own, errors, query);
      await typeInto(page);
      const empty = await shot(page);
      await page.keyboard.type("before ");
      await page.evaluate(() => (window.losses.none = true));
      await lose(page);
      await page.keyboard.type("while ", { delay: 60 });
      check((await stats(page)).switches === 0, `${name}: it was typed without a canvas`);
      await page.evaluate(() => (window.losses.none = false));
      check(await other(page), `${name}: there is another canvas`);
      await page.keyboard.type("after");
      await quiet(page);
      check((await typed(page)) === "before while after", `${name}: nothing typed is lost (${await typed(page)})`);
      await page.keyboard.press("Escape");
      const px = await changedPixels(page, empty, await shot(page));
      check(px > 100, `${name}: it shows (${px} px)`);
      return page;
    });
    add(`${way}, while a save runs`, async (own, errors, name) => {
      const page = await open(own, errors, query);
      await draws(page, `${name}, before`);
      const during = await page.evaluate(async () => {
        const fs = window.__oxnoteFs;
        let go;
        fs.hold = new Promise((done) => (go = done));
        window.oxnote.save();
        await new Promise((done) => setTimeout(done, 300));
        window.losses.lose();
        window.release = () => ((fs.hold = null), go());
        return window.oxnote.viewer().unsaved();
      });
      check(during, `${name}: the save was on its way`);
      check(await other(page), `${name}: there is another canvas`);
      await page.evaluate(() => window.release());
      await page.evaluate(() => window.oxnote.saves());
      await draws(page, name);
      const [left, strokes] = await page.evaluate(async () => {
        await window.oxnote.save();
        await window.oxnote.saves();
        const logs = Object.entries(window.__oxnoteFs.written).filter(([path]) => path.endsWith(".jsonl"));
        const text = logs.map(([, bytes]) => new TextDecoder().decode(bytes)).join("");
        return [window.oxnote.viewer().unsaved(), text.split('"add_strokes"').length - 1];
      });
      check(!left && strokes === 2, `${name}: both strokes are in the folder (${strokes}, unsaved ${left})`);
      return page;
    });
    // a page of PDF pages and pictures: what still has to go to the GPU goes to one that is lost
    add(`${way}, with pictures on their way`, async (own, errors, name) => {
      const page = await open(own, errors, query);
      await page.click("#fit");
      await quiet(page);
      await page.evaluate(() => {
        const v = window.oxnote.viewer();
        window.losses.lose();
        for (let i = 0; i < 12; i++) {
          v.zoom_at(i % 3 ? 1.4 : 0.5, 300, 200);
          v.pan(0, i % 2 ? 300 : -200);
          v.frame(performance.now(), 0);
        }
      });
      await draws(page, name);
      return page;
    });
  }

  add("a frame without a picture to draw into", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGPU);
    await page.evaluate(() => (window.losses.noTexture = 5));
    await draws(page, name);
    const now = await stats(page);
    check(now.switches === 0, `${name}: a few of them are waited for (${JSON.stringify(now)})`);
    await page.evaluate(() => (window.losses.noTexture = 0));
    forget(errors, /getCurrentTexture/);
    return page;
  });
  add("no picture to draw into any more", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGPU);
    await page.evaluate(() => {
      const old = document.getElementById("canvas");
      window.losses.noTexture = Infinity;
      window.losses.refused = 0;
      new MutationObserver(() => {
        const now = document.getElementById("canvas");
        if (now && now !== old) window.losses.good = now;
      }).observe(document.getElementById("stage"), { childList: true });
      // a new canvas works at once
      const make = document.createElement.bind(document);
      document.createElement = (tag, ...a) => {
        const el = make(tag, ...a);
        if (tag === "canvas") window.losses.good ??= el;
        return el;
      };
    });
    await draws(page, name);
    const refused = await page.evaluate(() => window.losses.refused);
    check(refused < 100, `${name}: it is given up after a while (${refused} tries)`);
    forget(errors, /getCurrentTexture/);
    return page;
  });
  for (const [what, fail] of Object.entries({
    "without a picture to draw into": () => (window.losses.noTexture = Infinity),
    "that is never done": () => (GPUQueue.prototype.onSubmittedWorkDone = () => new Promise(() => {})),
    "that refuses to say so": () =>
      (GPUQueue.prototype.onSubmittedWorkDone = () => Promise.reject(new DOMException("simulated", "OperationError"))),
  })) {
    add(`a new WebGPU canvas ${what}`, async (own, errors, name) => {
      const page = await open(own, errors, ways.WebGPU);
      await page.evaluate(fail);
      await lose(page);
      check(await other(page), `${name}: there is another canvas`);
      check(/^Gl/.test(await backend(page)), `${name}: not that one (${await backend(page)})`);
      await draws(page, name);
      const { switches } = await stats(page);
      check(switches === 1, `${name}: none that shows nothing came in between (${switches})`);
      forget(errors, /getCurrentTexture/);
      return page;
    });
  }
  add("a WebGPU that begins to refuse answers", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGPU);
    await page.evaluate(() => {
      const [first] = window.losses.devices;
      const real = GPUQueue.prototype.onSubmittedWorkDone;
      GPUQueue.prototype.onSubmittedWorkDone = function () {
        return this === first.queue ? Promise.reject(new DOMException("simulated", "OperationError")) : real.call(this);
      };
    });
    for (let i = 0; i < 30 && !(await stats(page)).switches; i++) {
      await page.mouse.move(400, 400);
      await page.mouse.wheel(0, i % 2 ? 60 : -60);
      await wait(100);
    }
    check((await stats(page)).switches === 1, `${name}: it is replaced`);
    await draws(page, name);
    return page;
  });
  // the budget of a try runs 5 times as fast, and a new canvas takes 25 s of it, each time anew
  for (const phase of ["layout", "warmup"]) {
    add(`a device too slow for the first try, ${phase}`, async (own, errors, name) => {
      const fast = () => {
        const real = window.setInterval;
        window.setInterval = (f, ms, ...a) => real(f, ms === 500 ? 100 : ms, ...a);
      };
      const page = await open(own, errors, ways.WebGL2, [fast]);
      await page.evaluate((phase) => {
        const { prototype } = window.oxnote.viewer().constructor;
        const { begin_switch, step_switch } = prototype;
        let left = 0;
        window.begun = 0;
        prototype.begin_switch = function (gpu) {
          left = 5000 / 8;
          window.begun++;
          return begin_switch.call(this, gpu);
        };
        prototype.step_switch = function (n) {
          if (left-- <= 0) return step_switch.call(this, n);
          for (const end = performance.now() + 8; performance.now() < end; );
          return phase;
        };
      }, phase);
      await lose(page);
      check(await other(page, 1, 45000), `${name}: there is another canvas in the end`);
      const begun = await page.evaluate(() => window.begun);
      // one with the layout is enough, a busy machine may need more; with the time of all others it takes 1 + 2 + 4 s
      check(phase === "layout" ? begun < 4 : begun >= 4, `${name}: after ${begun} tries`);
      await draws(page, name);
      return page;
    });
  }
  add("a WebGPU that hangs at the start", async (own, errors, name) => {
    const page = await start(own, errors, ways.WebGPU, [LOSS_INIT, () => (window.losses.noDevice = true)]);
    await pickFolder(page, notebook);
    check(/^Gl/.test(await backend(page)), `${name}: WebGL2 it is (${await backend(page)})`);
    await draws(page, name);
    return page;
  });
  add("a context lost before anybody listened", async (own, errors, name) => {
    const page = await start(own, errors, ways.WebGL2, [
      COUNT_WORKERS_INIT,
      LOSS_INIT,
      () => {
        const once = (e) => e.stopImmediatePropagation();
        window.addEventListener("webglcontextlost", once, { capture: true, once: true });
        const real = HTMLCanvasElement.prototype.getContext;
        HTMLCanvasElement.prototype.getContext = function (...a) {
          const gl = real.apply(this, a);
          HTMLCanvasElement.prototype.getContext = real;
          // the viewer is made in tasks right after this one
          queueMicrotask(() => gl.getExtension("WEBGL_lose_context").loseContext());
          return gl;
        };
      },
    ]);
    await pickFolder(page, notebook);
    await draws(page, name);
    return page;
  });
  // the first contexts are lost with one of the calls of the start, from the first to the last of them, and make nothing
  // any more
  const SINKING_INIT = ([at, contexts]) => {
    const { prototype } = WebGL2RenderingContext;
    const calls = new Map();
    window.sunk = 0;
    window.glCalls = () => [...calls.values()][0];
    const { getContext } = HTMLCanvasElement.prototype;
    HTMLCanvasElement.prototype.getContext = function (kind, ...a) {
      const gl = getContext.call(this, kind, ...a);
      if (kind === "webgl2" && gl && !calls.has(gl)) {
        calls.set(gl, 0);
        if (at === 0) sink(gl);
      }
      return gl;
    };
    const lose = prototype.getExtension;
    const sink = (gl) => {
      if (window.sunk >= contexts) return;
      window.sunk++;
      lose.call(gl, "WEBGL_lose_context").loseContext();
    };
    for (const [name, { value }] of Object.entries(Object.getOwnPropertyDescriptors(prototype))) {
      if (typeof value !== "function" || name === "constructor" || name === "isContextLost") continue;
      prototype[name] = function (...a) {
        const n = calls.get(this) + 1;
        calls.set(this, n);
        if (at > 0 && n === at) sink(this);
        return name.startsWith("create") && this.isContextLost() ? null : value.apply(this, a);
      };
    }
  };
  add("contexts lost during the start", async (own, errors, name) => {
    const begin = async (at, contexts) => {
      const own_errors = [];
      const init = `(${SINKING_INIT})(${JSON.stringify([at, contexts])})`;
      const page = await start(own, own_errors, ways.WebGL2, [COUNT_WORKERS_INIT, LOSS_INIT, { content: init }]);
      return { page, own_errors };
    };
    const whole = await begin(-1, 0);
    const calls = await whole.page.evaluate(() => window.glCalls());
    await whole.page.close();
    check(calls > 100, `${name}: there are calls to lose it with (${calls})`);
    const at = [0, 1, 2, 5, ...[0.02, 0.05, 0.1, 0.2, 0.3, 0.5, 0.7, 0.9, 0.99].map((s) => Math.round(s * calls))];
    const lanes = Array.from({ length: 4 }, async () => {
      for (let n; (n = at.shift()) !== undefined; ) {
        const { page, own_errors } = await begin(n, 3).catch((e) => ({ own_errors: [e.message.split("\n")[0]] }));
        const look = () => [
          window.sunk,
          document.getElementById("status").textContent,
          window.oxnote?.presenter.stats().switches,
        ];
        let seen = await page?.evaluate(look);
        const ready = /^ready/.test(seen?.[1]);
        // a start that took fewer calls than the one counted has not come to this one yet
        const early = ready && !seen[0];
        if (early) {
          await pickFolder(page, notebook);
          await draws(page, `${name}, with call ${n}`);
          seen = await page.evaluate(look);
        }
        const fine = ready && seen[0] > 0;
        // what wgpu says of shaders it could not compile is only logged
        forget(own_errors, /^Validation Error/);
        check(fine && !own_errors.length, `${name}: with call ${n} (${seen}; ${own_errors.join(" | ").slice(0, 200)})`);
        // the last calls come after the start
        if (fine && !early && (n % 2 || seen[0] < 3)) {
          await pickFolder(page, notebook);
          await draws(page, `${name}, with call ${n}`);
        }
        await page?.close();
      }
    });
    await Promise.all(lanes);
    return start(own, errors, ways.WebGL2);
  });
  add("a first context lost, then none for a while, without WebGPU", async (own, errors, name) => {
    const page = await start(own, errors, "&webgpu&beat=direct", [
      COUNT_WORKERS_INIT,
      LOSS_INIT,
      () => {
        delete Navigator.prototype.gpu;
        const { getContext } = HTMLCanvasElement.prototype;
        const canvases = [];
        const sink = (gl) => gl.getExtension("WEBGL_lose_context").loseContext();
        HTMLCanvasElement.prototype.getContext = function (kind, ...a) {
          if (kind !== "webgl2") return getContext.call(this, kind, ...a);
          if (!canvases.includes(this)) canvases.push(this);
          window.tried = canvases.length;
          if (canvases.length > 1 && canvases.length < 5) return null;
          const gl = getContext.call(this, kind, ...a);
          if (canvases.length === 1 && !gl.isContextLost()) sink(gl);
          return gl;
        };
      },
    ]);
    const [tried, says] = await page.evaluate(() => [window.tried, document.getElementById("status").textContent]);
    check(tried === 5 && /^ready/.test(says), `${name}: it goes on until there is one (${tried}: ${says})`);
    await pickFolder(page, notebook);
    await draws(page, name);
    return page;
  });
  add("a context without memory", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGL2, [
      () => {
        const { prototype } = WebGL2RenderingContext;
        for (const kind of ["createBuffer", "createShader"]) {
          const real = prototype[kind];
          prototype[kind] = function (...a) {
            return window.noMemory ? null : real.apply(this, a);
          };
        }
      },
    ]);
    const [live, lost] = await page.evaluate(() => {
      const gl = document.createElement("canvas").getContext("webgl2");
      const made = () => [gl.createBuffer(), gl.createBuffer(), gl.createShader(gl.FRAGMENT_SHADER)].map((o) => !!o);
      made();
      window.noMemory = true;
      const live = made();
      gl.getExtension("WEBGL_lose_context").loseContext();
      const lost = made();
      window.noMemory = false;
      return [live, lost];
    });
    check(!live.includes(true), `${name}: what is not made is not another object (${live})`);
    check(!lost.includes(false), `${name}: once it is lost there is one for each (${lost})`);
    await draws(page, name);
    return page;
  });
  add("a browser that cannot draw", async (own, errors, name) => {
    const page = await start(own, errors, ways.WebGL2, [() => (HTMLCanvasElement.prototype.getContext = () => null)]);
    const hint = await page.locator("#hint").textContent();
    check(/cannot draw/.test(hint), `${name}: it says so (${hint.slice(0, 40)})`);
    return page;
  });
  add("a lost context that makes nothing any more", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGL2);
    await page.evaluate(() => (window.losses.none = true));
    await lose(page);
    await wait(300);
    const ops = await page.evaluate(async () => {
      window.losses.nothing();
      const v = window.oxnote.viewer();
      const had = v.op_count();
      window.oxnote.setTool("pen");
      window.losses.pen("pointerdown", 100, 300);
      for (let i = 1; i < 30; i++) window.losses.pen("pointermove", 100 + i * 6, 300 + (i % 2) * 12);
      window.losses.pen("pointerup", 280, 300);
      return v.op_count() - had;
    });
    check(ops === 1, `${name}: a stroke is taken (${ops})`);
    await page.setViewportSize({ width: 1100, height: 760 });
    await page.click("#new-page");
    await page.keyboard.press("Escape");
    await wait(300);
    await page.locator("#tree .page").first().click();
    await wait(300);
    check((await stats(page)).switches === 0, `${name}: all without a canvas`);
    await page.evaluate(() => (window.losses.none = false));
    await draws(page, name);
    return page;
  });
  add("canvases that are all lost at once", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGL2);
    await page.evaluate(() => {
      const stage = document.getElementById("stage");
      const seen = new Set();
      window.losing = true;
      window.lostAt = [];
      new MutationObserver(() => {
        const now = document.getElementById("canvas");
        if (!window.losing || !now || seen.has(now)) return;
        seen.add(now);
        setTimeout(() => {
          now.getContext("webgl2").getExtension("WEBGL_lose_context").loseContext();
          window.lostAt.push(performance.now());
        });
      }).observe(stage, { childList: true, subtree: true, attributes: true, attributeFilter: ["id"] });
    });
    await lose(page);
    const pauses = () =>
      page.evaluate(() => {
        const next = window.lostAt.map((at) => [at, window.losses.made.find((made) => made > at + 1)]);
        return next.filter(([, made]) => made).map(([at, made]) => Math.round(made - at));
      });
    for (let i = 0; i < 200 && (await pauses()).length < 3; i++) await wait(100);
    const ms = await pauses();
    const longer = ms.length >= 3 && ms[0] >= 250 && ms[1] > ms[0] && ms[2] > ms[1];
    check(longer, `${name}: longer and longer pauses (${ms} ms)`);
    await page.evaluate(() => (window.losing = false));
    await draws(page, name, 25000);
    return page;
  });
  add("a WebGPU that never answers", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGPU);
    await page.evaluate(() => {
      window.losses.silent = true;
      // what is drawn does not show any more
      GPUCanvasContext.prototype.getCurrentTexture = function () {
        const { width, height } = this.canvas;
        const format = navigator.gpu.getPreferredCanvasFormat();
        return window.losses.devices[0].createTexture({ size: [width, height], format, usage: 17 });
      };
    });
    for (let i = 0; i < 60; i++) {
      await page.mouse.move(400, 400);
      await page.mouse.wheel(0, i % 2 ? 60 : -60);
      await wait(150);
      if ((await stats(page)).switches) break;
    }
    await draws(page, name, 25000);
    check(/^Gl/.test(await backend(page)), `${name}: WebGL2 goes on (${await backend(page)})`);
    return page;
  });
  add("no memory for mapped buffers", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGPU, [
      () => {
        const create = GPUDevice.prototype.createBuffer;
        GPUDevice.prototype.createBuffer = function (desc) {
          if (!desc.mappedAtCreation) return create.call(this, desc);
          window.losses.mapped = (window.losses.mapped ?? 0) + 1;
          throw new RangeError("simulated");
        };
      },
    ]);
    const without = await shot(page);
    const { mapped } = await page.evaluate(() => window.losses);
    check(mapped > 0, `${name}: there were some (${mapped})`);
    const [kept, size] = await page.evaluate(() => {
      const make = (size) =>
        window.losses.devices[0].createBuffer({ size, usage: GPUBufferUsage.COPY_SRC, mappedAtCreation: true });
      const [sent, given] = [make(16), make(16)];
      sent.getMappedRange();
      sent.unmap();
      given.destroy();
      let refused = false;
      try {
        make(3);
      } catch {
        refused = true;
      }
      return [[sent, given].some((b) => Object.hasOwn(b, "getMappedRange")), refused];
    });
    check(!kept, `${name}: their memory goes once it is sent or given up`);
    check(size, `${name}: a size that cannot be mapped is refused as ever`);
    const plain = await open(own, errors, ways.WebGPU);
    const px = await changedPixels(page, without, await shot(plain));
    await plain.close();
    check(px < 60, `${name}: the page shows the same (${px} px differ)`);
    await draws(page, name);
    return page;
  });
  const told = (page) => page.locator("#notices .notice", { hasText: "loaded again" });
  const ready = (page) =>
    page.waitForFunction(() => window.oxnote && /ready/.test(document.getElementById("status").textContent), null, {
      timeout: 30000,
    });
  add("a viewer that crashed", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGL2);
    await draws(page, `${name}, before`);
    await page.evaluate(() => window.losses.crash());
    await page.evaluate(() => window.oxnote.setTool("pen")).catch(() => {});
    await page.click("#fit");
    await told(page).waitFor({ timeout: 5000 });
    await told(page).locator("button[data-hint=Dismiss]").click();
    await wait(600);
    check((await told(page).count()) === 0, `${name}: it can be put away`);
    await page.click("#fit");
    await told(page).waitFor({ timeout: 5000 }).catch(() => {});
    check((await told(page).count()) === 1, `${name}: the next click that fails says it again`);
    page.asked.length = 0;
    await told(page).locator("button.action").click();
    await page.waitForFunction(() => !document.querySelector("#notices .notice"));
    await ready(page);
    check(page.asked.length === 0, `${name}: loaded again without a question (${page.asked})`);
    errors.length = 0;
    await pickFolder(page, notebook);
    await draws(page, name);
    return page;
  });
  add("a crash while a save runs", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGL2);
    await draws(page, `${name}, before`);
    await page.evaluate(async () => {
      window.sessionStorage.setItem("written", "");
      const fs = window.__oxnoteFs;
      fs.hold = new Promise((done) => (window.release = done));
      window.oxnote.save();
      await new Promise((done) => setTimeout(done, 300));
      window.addEventListener("pagehide", () => {
        const paths = Object.keys(fs.written).filter((p) => p.endsWith(".jsonl"));
        window.sessionStorage.setItem("written", paths.join());
      });
      window.losses.crash();
    });
    await page.click("#fit");
    await told(page).waitFor({ timeout: 5000 });
    await page.evaluate(() => (window.same = true));
    await told(page).locator("button.action").click();
    await wait(11000);
    const same = await page.evaluate(() => window.same).catch(() => false);
    check(same && page.asked.length === 0, `${name}: the page waits for it as long as it takes (${page.asked})`);
    const says = await page.locator("#notices .notice").allTextContents();
    check(/^Saving still goes on/.test(says), `${name}: it says so (${says})`);
    await page.click("#fit");
    await wait(300);
    check((await told(page).locator("button.action").count()) === 0, `${name}: and is not asked to load again twice`);
    await page.evaluate(() => window.release?.()).catch(() => {});
    await wait(300);
    await ready(page);
    const written = await page.evaluate(() => window.sessionStorage.getItem("written"));
    check(written !== "", `${name}: it ends before the page goes (${written || "nothing written"})`);
    check(page.asked.length === 0, `${name}: without a question (${page.asked})`);
    errors.length = 0;
    return page;
  });
  add("a crash while the folder is paused", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGL2);
    await page.evaluate(async () => {
      const header = await (await window.showDirectoryPicker()).getFileHandle("oxnote.json");
      const newer = (await (await header.getFile()).text()).replace(/"format": ?\d+/, '"format":99');
      const file = await header.createWritable();
      await file.write(newer);
      await file.close();
      await window.oxnote.save();
    });
    const paused = await page.locator("#access").textContent();
    check(paused === "Edits paused", `${name}: it is paused (${paused})`);
    const refused = await page.evaluate(async () => {
      window.losses.crash();
      return window.oxnote.save().then(() => false, () => true);
    });
    check(refused, `${name}: the next save fails for good`);
    await page.click("#fit");
    await told(page).waitFor({ timeout: 5000 });
    page.asked.length = 0;
    await page.evaluate(() => (window.same = true));
    await told(page).locator("button.action").click();
    const left = await page.waitForFunction(() => !window.same, null, { timeout: 5000 }).then(() => true, () => false);
    check(left, `${name}: the page is loaded again`);
    if (left) await ready(page);
    errors.length = 0;
    return page;
  });
  add("a crash under the pen with a save that waits for it", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGL2);
    await page.evaluate(() => {
      window.oxnote.setTool("pen");
      window.losses.pen("pointerdown", 100, 300);
      window.losses.pen("pointermove", 200, 310);
      window.oxnote.save();
      window.losses.crash();
      setTimeout(() => window.oxnote.viewer().pan(0, 1));
    });
    await told(page).waitFor({ timeout: 5000 });
    page.asked.length = 0;
    await page.evaluate(() => (window.same = true));
    await told(page).locator("button.action").click();
    const left = await page.waitForFunction(() => !window.same, null, { timeout: 5000 }).then(() => true, () => false);
    check(left && page.asked.length === 0, `${name}: nothing is written, so nothing is waited for (${page.asked})`);
    if (left) await ready(page);
    errors.length = 0;
    return page;
  });
  add("a call from within another one", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGL2);
    await page.evaluate(() => {
      const real = Performance.prototype.now;
      Performance.prototype.now = function () {
        Performance.prototype.now = real;
        try {
          window.oxnote.viewer().pan(0, 1);
        } catch (e) {
          window.said = e.message;
          setTimeout(() => {
            throw e;
          });
        }
        return real.call(this);
      };
      window.oxnote.viewer().frame(0, 0);
    });
    await wait(500);
    const said = await page.evaluate(() => window.said);
    check(/recursive use/.test(said), `${name}: it is refused (${said?.slice(0, 40)})`);
    check((await told(page).count()) === 0, `${name}: that is no crash`);
    errors.length = 0;
    await draws(page, name);
    return page;
  });
  add("an animation frame that never comes", async (own, errors, name) => {
    const page = await open(own, errors, ways.WebGL2);
    await page.evaluate(() => {
      const real = window.requestAnimationFrame;
      window.requestAnimationFrame = () => 0;
      window.losses.pen("pointerdown", 100, 300);
      window.losses.pen("pointermove", 200, 310);
      window.losses.pen("pointerup", 200, 310);
      window.oxnote.viewer().pan(0, 10);
      window.oxnote.setTool("hand");
      window.losses.hide(true);
      window.requestAnimationFrame = real;
      window.losses.hide(false);
    });
    await draws(page, name);
    return page;
  });
  const list = Object.entries(cases).filter(([name]) => chosen(name));
  const from = Date.now();
  const lane = async () => {
    const own = await browser.browserType().launch({ args: GPU_ARGS });
    for (let next; (next = list.shift()); ) {
      const [name, run] = next;
      const errors = [];
      try {
        const page = await run(own, errors, `losses, ${name}`);
        await page.close();
      } catch (e) {
        check(false, `losses, ${name}: ${e.message.split("\n")[0]}`);
      }
      check(errors.length === 0, `losses, ${name}: no page errors${errors.length ? `: ${errors.slice(0, 3).join(" | ").slice(0, 300)}` : ""}`);
    }
    await own.close();
  };
  await Promise.all(Array.from({ length: +(process.env.LANES ?? Math.min(6, cpus().length)) }, lane));
  console.log(`losses: ${Math.round((Date.now() - from) / 1000)} s`);
};
