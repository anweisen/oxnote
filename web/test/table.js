// Every fault at every step of a switch, there and back (`ONLY=table`; `SHARD=2/3`: a third of the rows; `CASE`: only the
// rows with this in their name, as "direct, picture, an edit"): at the end there is one canvas of the size of the stage
// that shows what is drawn, and a swap lacks nothing that comes later.
const { cpus } = require("node:os");
const { GPU_ARGS } = require("./beat.js");
const { COUNT_WORKERS_INIT } = require("./faults.js");
const { chosen } = require("./shell.js");

// what may happen to a switch, at any of its steps. Each one gets what `TABLE_INIT` keeps: the contexts and canvases, the
// oldest first, and the beat workers
const FAULTS = {
  "the new context is lost": (t) => t.lose(t.next()),
  "the old context is lost": (t) => t.lose(t.old),
  "no context for a while": (t) => {
    t.refuse = performance.now() + 1200;
    t.lose(t.old);
  },
  "the worker says nothing": (t) => (t.silent = true),
  "the worker fails": (t) => t.workers.at(-1)?.onerror?.(new ErrorEvent("error", { message: "simulated" })),
  "the worker answers late": (t) => (t.late = 250),
  "no picture can be taken": (t) => (t.noPicture = t.contexts.slice()),
  "the GPU hangs": (t) => (t.hangs = t.contexts.slice()),
  "the stage gets another size": () => (document.getElementById("stage").style.maxWidth = "431px"),
  "a press and a lift": (t) => {
    t.press("pointerdown");
    setTimeout(() => t.press("pointerup"), 90);
  },
  "another view": (t) => {
    t.viewer.zoom_at(1.3, 100, 100);
    window.oxnote.setTool("hand");
  },
  "an edit": (t) => t.stroke(300),
};
// with WebGPU in place of WebGL2 on the page's side
const WITH_WEBGPU = [
  "the new context is lost",
  "the old context is lost",
  "no context for a while",
  "the stage gets another size",
  "an edit",
];
const LOST = ["the old context is lost", "no context for a while"];
const STEPS = ["start", "begin", "pipelines", "warmup", "layout", "picture", "ready", "commit", "after"];
const WORKER_STEPS = ["canvas", "take", "shown"];

const TABLE_INIT = () => {
  const t = (window.table = { contexts: [], workers: [], hangs: [], noPicture: [], refuse: 0, late: 0, at: {} });
  const step = (name) => {
    const fault = t.at[name];
    delete t.at[name];
    fault?.();
  };
  for (const { prototype } of [HTMLCanvasElement, OffscreenCanvas]) {
    const real = prototype.getContext;
    prototype.getContext = function (kind, ...a) {
      if (kind !== "webgl2") return real.call(this, kind, ...a);
      const known = t.contexts.find((gl) => gl.canvas === this);
      if (!known && performance.now() < t.refuse) return null;
      const gl = real.call(this, kind, ...a);
      if (gl && !known) t.contexts.push(gl);
      return gl;
    };
  }
  // a device is lost and refused like a context
  if (window.GPUAdapter) {
    const request = GPUAdapter.prototype.requestDevice;
    GPUAdapter.prototype.requestDevice = async function (...a) {
      if (performance.now() < t.refuse) throw new Error("simulated");
      const device = await request.apply(this, a);
      t.contexts.push({ getExtension: () => ({ loseContext: () => device.destroy() }) });
      return device;
    };
  }
  const gl = WebGL2RenderingContext.prototype;
  const parameter = gl.getSyncParameter;
  gl.getSyncParameter = function (...a) {
    return t.hangs.includes(this) ? this.UNSIGNALED : parameter.apply(this, a);
  };
  const take = OffscreenCanvas.prototype.transferToImageBitmap;
  OffscreenCanvas.prototype.transferToImageBitmap = function () {
    if (t.on) step("take");
    if (t.noPicture.some((gl) => gl.canvas === this)) throw new Error("simulated");
    return take.call(this);
  };
  const post = Worker.prototype.postMessage;
  Worker.prototype.postMessage = function (m, ...a) {
    if (!["frames", "canvas", "picture", "beat"].includes(m?.type)) return post.call(this, m, ...a);
    if (!t.workers.includes(this)) t.workers.push(this);
    if (t.silent) return;
    if (t.late) setTimeout(() => post.call(this, m, ...a), t.late);
    else post.call(this, m, ...a);
    if (t.on) step({ canvas: "canvas", picture: "shown" }[m.type]);
  };
  t.next = () => t.contexts.at(-1);
  t.lose = (gl) => {
    // before there is a new one, the last one is the old one: then pictures may come after the swap
    if (gl === t.old) t.oldLost = true;
    gl?.getExtension("WEBGL_lose_context")?.loseContext();
  };
  t.press = (type) => {
    const canvas = document.getElementById("canvas");
    const r = canvas.getBoundingClientRect();
    document.getElementById("stage").setPointerCapture = () => {};
    canvas.dispatchEvent(
      new PointerEvent(type, {
        pointerId: 1,
        pointerType: "mouse",
        button: 0,
        buttons: type === "pointerdown" ? 1 : 0,
        clientX: r.x + 200,
        clientY: r.y + 200,
        bubbles: true,
      }),
    );
  };
  t.stroke = (y) => {
    window.oxnote.setTool("pen");
    const v = t.viewer;
    v.pointer_down(1, 1, 60, y, 0.9, NaN, NaN, performance.now());
    for (let i = 1; i <= 20; i++) window.oxnote.moveTo(60 + i * 8, y + (i % 2) * 9, 0.9, performance.now());
    v.pointer_up(performance.now());
    window.oxnote.setTool("hand");
  };
  t.pixels = () => {
    const from = document.getElementById("canvas");
    // what the browser has painted is gone from a canvas on the page
    if (window.oxnote.presenter.stats().mode === "direct") t.frame(performance.now(), 0);
    const c = document.createElement("canvas");
    [c.width, c.height] = [from.width, from.height];
    const g = c.getContext("2d", { willReadFrequently: true });
    g.drawImage(from, 0, 0);
    return g.getImageData(0, 0, c.width, c.height).data;
  };
  t.differ = (a, b) => {
    if (a.length !== b.length) return Infinity;
    let n = 0;
    for (let i = 0; i < a.length; i += 4) if (Math.abs(a[i] - b[i]) > 24) n++;
    return n;
  };
  t.settled = async (ms) => {
    const end = performance.now() + ms;
    // a resize and its frame come with the next rendering
    for (let calm = 0; calm < 3 && performance.now() < end; ) {
      await new Promise((done) => setTimeout(done, 20));
      calm = window.oxnote.quiet() ? calm + 1 : 0;
    }
    return window.oxnote.quiet();
  };
  // everything that is wrong once `fault` came at `when` of a switch
  t.row = async (to, when, fault, whole) => {
    const { presenter } = window.oxnote;
    const v = (t.viewer = window.oxnote.viewer());
    const wrong = [];
    if (to === "direct" && !(await presenter.go("worker"))) return ["no worker at first"];
    if (!(await t.settled(8000))) return ["not quiet at first"];
    t.old = presenter.surface().getContext("webgl2") ?? t.contexts.at(-1);
    t.frame = v.frame.bind(v);
    let frames = 0;
    v.frame = (...a) => (frames++, t.frame(...a));
    for (const name of ["begin_switch", "step_switch", "commit_switch"]) {
      const real = v[name].bind(v);
      v[name] = (...a) => {
        if (name !== "step_switch") step(name.split("_")[0]);
        const did = real(...a);
        if (name === "step_switch") step(did);
        // the canvas that goes has a frame to come yet
        if (name === "commit_switch") window.oxnote.setTool("hand");
        return did;
      };
    }
    [t.at[when], t.on] = [() => fault(t), true];
    const going = presenter.go(to);
    step("start");
    const went = await going;
    const first = went && whole ? t.pixels() : null;
    step("after");
    if (!(await t.settled(30000))) wrong.push(`never quiet ${JSON.stringify(presenter.stats())}`);
    // without a canvas that works, the rest may come later
    if (first && !t.oldLost && !presenter.stats().broken) {
      const px = t.differ(first, t.pixels());
      if (px > 60) wrong.push(`${px} px came after the swap`);
    }
    const before = t.pixels();
    t.stroke(200);
    let px = 0;
    for (const end = performance.now() + 30000; px < 50 && performance.now() < end; ) {
      await new Promise((done) => setTimeout(done, 50));
      const now = t.pixels();
      px = t.differ(before, now);
      if (px === Infinity) px = 0;
    }
    if (px < 50) wrong.push("a stroke does not show");
    await t.settled(15000);
    frames = 0;
    window.oxnote.setTool("hand");
    for (const end = performance.now() + 5000; !frames && performance.now() < end; )
      await new Promise((done) => setTimeout(done, 20));
    if (!frames) wrong.push("input does not lead to a frame");
    await t.settled(15000);
    const stats = presenter.stats();
    const stage = document.getElementById("stage").getBoundingClientRect();
    const canvas = document.getElementById("canvas");
    const sizes = [canvas.width, canvas.height, presenter.surface().width, presenter.surface().height].join();
    const size = [stage.width, stage.height].map((n) => Math.round(n * devicePixelRatio)).join();
    if (sizes !== `${size},${size}`) wrong.push(`sizes ${sizes} in a stage of ${size}`);
    if (stats.maxInFlight > 1) wrong.push(`${stats.maxInFlight} pictures at once`);
    if (document.querySelectorAll("#stage canvas:not(#over)").length !== 1) wrong.push("another canvas is left");
    if (window.__beatWorkers !== +(stats.mode === "worker")) wrong.push(`${window.__beatWorkers} workers in ${stats.mode}`);
    return wrong;
  };
};

module.exports = async function tableChecks({ browser, start, check, pickFolder, notebook }) {
  const errors = [];
  const rows = [];
  for (const to of ["worker", "direct"])
    for (const when of to === "worker" ? [...STEPS, ...WORKER_STEPS] : STEPS)
      for (const what of Object.keys(FAULTS)) {
        rows.push([to, when, what, "WebGL2"]);
        if (WITH_WEBGPU.includes(what)) rows.push([to, when, what, "WebGPU"]);
      }
  const failed = [];
  // `SHARD=2/3`: every third row from the second on, for machines side by side
  const [shard, shards] = (process.env.SHARD || "1/1").split("/").map(Number);
  if (!(shard >= 1 && shard <= shards)) throw new Error(`SHARD=${process.env.SHARD} is no part of a whole`);
  const table = rows.filter((row) => chosen(row.join(", "))).filter((_, i) => i % shards === shard - 1);
  let done = 0;
  // a browser each: its canvases share one software GPU
  const lane = async () => {
    const own = await browser.browserType().launch({ args: GPU_ARGS });
    for (let row; (row = table.shift()); done++) {
      const [to, when, what, gpu] = row;
      let wrong;
      const page = await start(own, errors, `&beat=direct${gpu === "WebGPU" ? "&webgpu" : ""}`, [COUNT_WORKERS_INIT, TABLE_INIT]);
      try {
        await pickFolder(page, notebook);
        await page.click("#fit");
        // a device lost right before the swap: nobody can know
        const late = gpu === "WebGPU" && when === "ready" && what === "the new context is lost";
        const same = !LOST.includes(what) && what !== "the stage gets another size";
        const whole = same && !late && !["commit", "after"].includes(when);
        wrong = await page.evaluate(
          ([to, when, what, code, whole]) => window.table.row(to, when, (0, eval)(code), whole),
          [to, when, what, String(FAULTS[what]), whole],
        );
      } catch (e) {
        wrong = [e.message.split("\n")[0]];
      }
      if (wrong.length) failed.push(`${row.join(", ")}: ${wrong.join("; ")}`);
      await page.close();
    }
    await own.close();
  };
  const from = Date.now();
  await Promise.all(Array.from({ length: +(process.env.LANES ?? Math.min(6, cpus().length)) }, lane));
  for (const f of failed) check(false, `beat, ${f}`);
  const seconds = Math.round((Date.now() - from) / 1000);
  check(done > failed.length, `beat, every fault at every step: ${done - failed.length} of ${done} rows in ${seconds} s`);
  check(errors.length === 0, `table: no page errors${errors.length ? `: ${errors.join(" | ")}` : ""}`);
};
