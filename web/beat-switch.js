// The canvas on a worker's animation frames, for a page that has only half of them (beat.js says when). The page draws
// into a canvas of its own (WebGL2), the worker shows the pictures and gives the beat: an iPhone draws no other way as
// smoothly. A switch, to there or back, makes the new canvas ready beside the old one in short steps between frames and
// input, and goes over once it has a picture of all that is on screen.
import { classify } from "./beat.js";

// a worker's frames at 60 Hz
const FAST_MS = 22;
const HALF = 1.6;
const STEP_MS = 8;
// a switch that takes longer is given up, also when only a file or a PDF page does not come; time in which it has to
// stand back for input does not count
const LIMIT_MS = 20000;
// if there is no canvas: a new one that shows nothing within this time gives way to one of the other kind. Twice as long
// with each try, however slow the device is, and time in which the page is laid out does not count
const SHOW_MS = 5000;
// a canvas lost again so soon after a new one: the next try is with the other kind
const AGAIN_MS = 10000;
// so long a new canvas may wait for its pictures if the one on the page is lost
const RESCUE_MS = 1000;
// between two tries to get a canvas again, doubled each time
const PAUSE_MS = [250, 8000];
// a GPU that is not done with a frame, or with a step of a switch, after this long does not answer any more
const FRAME_LIMIT_MS = 4000;
const STEP_LIMIT_MS = 10000;
// a silent worker is given up after twice as long
const ANSWER_MS = 700;
// Beats after the last frame. Input comes in step with the frames: a beat only asked for by it would miss the frame at
// hand, and every second one with that
const SPARE_BEATS = 4;

const CANCELLED = new Error("cancelled");
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

// all the GPU was given until now. `busy` does not block, unlike the first use of a shader or taking a picture, and
// throws if that will never be done
function fenceOf(gl, limit) {
  const sync = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
  gl.flush();
  let at = performance.now();
  let waited = 0;
  return {
    busy() {
      if (gl.isContextLost()) throw new Error("the context is lost");
      if (gl.getSyncParameter(sync, gl.SYNC_STATUS) === gl.SIGNALED) return false;
      const now = performance.now();
      // a page that was frozen or hidden did not ask
      waited += Math.min(now - at, 50);
      at = now;
      if (waited > limit) throw new Error("the GPU does not answer");
      return true;
    },
    drop: () => gl.deleteSync(sync),
  };
}

// `ms`, less if the user does something
/** @returns {Promise<void>} */
function pause(ms) {
  return new Promise((done) => {
    const over = new AbortController();
    const end = () => {
      over.abort();
      clearTimeout(timer);
      done();
    };
    const timer = setTimeout(end, ms);
    for (const type of ["pointerdown", "keydown", "wheel", "resize", "focus", "visibilitychange"])
      window.addEventListener(type, end, { capture: true, passive: true, signal: over.signal });
  });
}

// `stopped`: called once with the reason when it can no longer be used
/** @returns {BeatClient} */
function startWorker(stopped) {
  /** @type {Channel<BeatMessage, BeatReply>} */
  const worker = new Worker(new URL("./beat-worker.js", import.meta.url), { type: "module" });
  const open = new Map();
  let last = 0;
  let over = false;
  const stop = (why) => {
    if (over) return;
    over = true;
    worker.terminate();
    for (const { done, timer } of open.values()) {
      clearTimeout(timer);
      done.reject(why);
    }
    open.clear();
  };
  const fail = (why) => {
    if (over) return;
    stop(why);
    stopped(why);
  };
  worker.onerror = (e) => fail(new Error(e.message ?? "the worker does not load"));
  worker.onmessageerror = worker.onerror;
  worker.onmessage = ({ data }) => {
    const { done, timer } = open.get(data.id) ?? {};
    if (!done) return;
    if (data.error) return fail(new Error(data.error));
    open.delete(data.id);
    clearTimeout(timer);
    done.resolve(data.value);
  };
  return {
    stop: () => stop(new Error("stopped")),
    waiting: () => open.size,
    /** @param {BeatMessage["type"]} type
     * @param {Omit<BeatMessage, "type" | "id">} [data]
     * @param {Transferable[]} [transfer]
     * @returns {Promise<number[] | undefined>} */
    ask(type, data = {}, transfer = []) {
      const id = ++last;
      return new Promise((resolve, reject) => {
        if (over) return reject(new Error("stopped"));
        const entry = { done: { resolve, reject }, timer: 0 };
        let left = 2;
        const wait = () => (entry.timer = setTimeout(late, ANSWER_MS));
        const late = () => {
          // a hidden page's worker has no frames, and a frozen page wakes up with this timer first
          if (document.hidden) document.addEventListener("visibilitychange", () => open.has(id) && wait(), { once: true });
          else if (--left) wait();
          else fail(new Error(`no answer to ${type}`));
        };
        open.set(id, entry);
        wait();
        worker.postMessage({ id, type, ...data }, transfer);
      });
    },
  };
}

// what a switch took, for tests and `?beattimes`
function stopwatch(from, to, since) {
  const t = { from, to, status: "running", detectToSwapMs: 0, maxBlockMs: 0, maxRafGapMs: 0, phases: {} };
  return {
    t,
    add(phase, ms, block = true) {
      const p = (t.phases[phase] ??= { totalMs: 0, maxMs: 0, steps: 0 });
      p.totalMs += ms;
      p.maxMs = Math.max(p.maxMs, ms);
      p.steps++;
      if (block) t.maxBlockMs = Math.max(t.maxBlockMs, ms);
    },
    run(phase, work) {
      const start = performance.now();
      const result = work();
      this.add(typeof phase === "string" ? phase : phase(result), performance.now() - start);
      return result;
    },
    end(status) {
      t.status = status;
      t.detectToSwapMs = performance.now() - since;
    },
  };
}

function timesOverlay() {
  const el = document.createElement("pre");
  el.id = "beattimes";
  el.style.cssText =
    "position:fixed;right:8px;bottom:8px;z-index:9999;margin:0;padding:8px 10px;border-radius:8px;" +
    "background:rgba(12,14,18,.88);color:#f3f5f8;font:600 12px/1.35 ui-monospace,Menlo,monospace;pointer-events:none";
  document.body.append(el);
  return (backend, t) => {
    const ms = (n) => `${n.toFixed(1)} ms`;
    const lines = [`beat: ${backend}`];
    if (t)
      lines.push(
        `switch: ${t.from} -> ${t.to} [${t.status}]`,
        `detect->swap: ${ms(t.detectToSwapMs)}`,
        `max block: ${ms(t.maxBlockMs)} (rAF gap ${ms(t.maxRafGapMs)})`,
      );
    for (const [name, p] of Object.entries(t?.phases ?? {}))
      lines.push(`${name}: ${ms(p.totalMs)}${p.steps > 1 ? ` (${p.steps}x, max ${ms(p.maxMs)})` : ""}`);
    el.textContent = lines.join("\n");
  };
}

/** @typedef {{element: HTMLCanvasElement, drawn: any, worker: ReturnType<typeof startWorker>, dead: boolean}} Side */
/** @typedef {{to: string, next: Side, watch: ReturnType<typeof stopwatch>, from: number, stop: unknown,
 * laid?: boolean, shows?: boolean, halt?: (why: unknown) => void, over?: Promise<boolean>}} SwitchRun */

/** @param {PresenterApp} app */
export function createSwitch(app, { size, monitor, times, pageFrame, cancelFrame }) {
  // {element, drawn, worker, dead} of the canvas on the page: `drawn` is what the viewer draws into, the element itself
  // without a worker. `dead`: nothing drawn into it shows any more (`rescue`)
  /** @type {Side} */
  let here = { element: app.canvas(), drawn: app.canvas(), worker: null, dead: false };
  // the switch that runs: {to, next, watch, from, stop, halt, over}
  let run = null;
  let broken = false;
  let lostOnce = false;
  // to get a canvas again that failed: every other one with WebGL2
  let tries = 0;
  let savedAt = -Infinity;
  let last = null;
  let wake = null;
  let drawnAt = 0;
  let drawnMs = 0;
  // a frame, and a beat of the worker
  let wanted = false;
  let asked = false;
  let spare = 0;
  let fences = [];
  // the picture the worker did not take yet, and whether there is a newer one
  let inFlight = 0;
  let again = false;
  const count = { switches: 0, beats: 0, frames: 0, maxInFlight: 0 };
  const show = times ? timesOverlay() : null;
  const tell = () => show?.(`${name()} / ${app.viewer().backend()}`, last?.t);

  const on = () => !!here.worker && !here.dead;
  const name = () => (here.worker ? "worker" : "direct");
  const task = new MessageChannel();
  const turns = [];
  task.port1.onmessage = () => turns.shift()();
  const turn = () => new Promise((done) => (turns.push(done), task.port2.postMessage(null)));
  const nap = () => Promise.race([sleep(16), new Promise((done) => (wake = done))]);

  // between frames and input; while frames follow each other right after one that left time
  function mayStep() {
    if (document.hidden) return false;
    if (here.dead) return true;
    if (app.busy()) return false;
    const since = performance.now() - drawnAt;
    return !app.due() || (since < 6 && drawnMs < STEP_MS) || since > 120;
  }

  // a try to get a canvas again may take longer than the one before
  const patience = (ms) => (here.dead ? ms * 2 ** tries : ms);

  // returns when a step may come. `gl`: of the new canvas, whose GPU work has to be done: a step would block for it
  async function rest(me, gl = null) {
    const fence = gl && fenceOf(gl, patience(STEP_LIMIT_MS));
    for (await turn(); !me.stop && fence?.busy(); ) await sleep(2);
    fence?.drop();
    for (me.stands = true; !me.stop && !mayStep(); await turn()) await nap();
    me.stands = false;
    if (me.stop) throw me.stop;
  }

  async function step(me, phase, work, gl) {
    await rest(me, gl);
    return me.watch.run(phase, work);
  }

  const isLost = (side) =>
    (side === here && app.viewer().lost()) || !!side.drawn.getContext("webgl2")?.isContextLost();

  function guard(side, me = null) {
    side.drawn.addEventListener("webglcontextlost", () => {
      const why = new Error("the context is lost");
      if (here !== side) return me?.halt(why);
      app.contextLost();
      rescue(side, why);
    });
  }

  function newWorker() {
    const worker = startWorker((why) => {
      broken = true;
      if (here.worker === worker) rescue(here, why);
      else if (run?.next.worker === worker) run.halt(why);
    });
    return worker;
  }

  // The one way back, whatever is wrong with the canvas on the page: a new one that is drawn with the page's frames.
  // Tries until there is one; until then the page's frames go on, so that what is typed and drawn is not lost.
  async function rescue(side, why) {
    if (side !== here || side.dead) return;
    console.warn("the canvas goes back to the page's frames:", why);
    // a context may be lost once without a reason to expect it again
    const lost = isLost(side) && !lostOnce;
    broken ||= !lost;
    lostOnce = true;
    side.dead = true;
    app.viewer().lose();
    tries = performance.now() - savedAt > AGAIN_MS ? 0 : tries + 1;
    side.worker?.stop();
    [asked, inFlight, again, fences] = [false, 0, false, []];
    if (wanted) pageFrame(app.frame);
    for (; here === side; tries++) {
      if (tries) {
        await sleep(PAUSE_MS[0]);
        await pause(Math.min(PAUSE_MS[0] * 2 ** (tries - 1), PAUSE_MS[1]));
      }
      if (run?.to === "worker") {
        run.halt(CANCELLED);
        await run.over;
      }
      if (await (run?.over ?? go("direct"))) return void (savedAt = performance.now());
    }
  }

  // the time between frames while a switch runs. The page has all of them again: no need to go on
  function watchFrames(me, halved) {
    let at = 0;
    let fast = 0;
    let id = 0;
    const frame = () => {
      const now = performance.now();
      if (at) {
        const gap = now - at;
        me.watch.t.maxRafGapMs = Math.max(me.watch.t.maxRafGapMs, gap);
        fast = gap <= FAST_MS ? fast + 1 : 0;
        if (halved && fast >= 6) me.halt(CANCELLED);
      }
      at = now;
      id = requestAnimationFrame(frame);
    };
    id = requestAnimationFrame(frame);
    return () => cancelAnimationFrame(id);
  }

  // `known`: a worker that showed the page's frames are halved. Whether the canvas went over
  function go(to, since = performance.now(), known = null) {
    if (run || (to === "worker" ? broken || here.dead || here.worker : !here.worker && !here.dead)) {
      if (run && run.to !== to && !here.dead) run.halt(CANCELLED);
      known?.stop();
      return Promise.resolve(false);
    }
    const next = { element: document.createElement("canvas"), drawn: null, worker: known, dead: false };
    /** @type {SwitchRun} */
    const me = (run = { to, next, watch: stopwatch(name(), to, since), from: performance.now(), stop: null });
    const halted = new Promise((_, stop) => (me.halt = (why) => stop((me.stop ??= why))));
    last = me.watch;
    if (known) last.add("probe", performance.now() - since, false);
    return (me.over = through(me, halted, watchFrames(me, !!known)));
  }

  async function through(me, halted, unwatch) {
    const { next, watch } = me;
    let spent = 0;
    const limit = setInterval(() => {
      const moves = me.laid && here.dead;
      me.laid = false;
      if (me.stands || moves || document.hidden) return;
      const most = here.dead && !me.shows ? patience(SHOW_MS) : patience(LIMIT_MS);
      if ((spent += 500) >= most) me.halt(new Error("the page does not get ready"));
    }, 500);
    try {
      await Promise.race([prepare(me), halted]);
      if (me.stop) throw me.stop;
      swap(me);
      if (me.stop) rescue(next, me.stop);
    } catch (why) {
      me.stop ??= why;
      if (here === next) rescue(next, why);
      else {
        if (why !== CANCELLED) {
          console.warn("the canvas stays where it is:", why);
          monitor.rejected(performance.now());
        }
        app.viewer().cancel_switch();
        next.element.remove();
        next.worker?.stop();
        watch.end(why === CANCELLED ? "cancelled" : "failed");
        free(watch, next);
      }
    } finally {
      clearInterval(limit);
      unwatch();
      if (run === me) run = null;
      if (last === watch) tell();
    }
    return here === next && !next.dead;
  }

  /** @param {SwitchRun} me */
  async function prepare(me) {
    const { next, watch } = me;
    const viewer = app.viewer();
    const { element } = next;
    element.style.cssText = "z-index:-1;pointer-events:none";
    [element.width, element.height] = size();
    if (me.to === "worker") {
      next.worker ??= newWorker();
      next.drawn = new OffscreenCanvas(element.width, element.height);
    } else next.drawn = element;
    guard(next, me);
    await rest(me);
    let start = performance.now();
    const part = () => watch.add("context", performance.now() - start);
    const between = async () => {
      part();
      await rest(me);
      start = performance.now();
    };
    const setup = await (next.worker
      ? app.Gpu.of_offscreen(next.drawn, between)
      : app.Gpu.of_canvas(element, app.webgl || tries % 2 > 0, between));
    part();
    // null with WebGPU, which does not block
    const gl = next.drawn.getContext("webgl2");
    await step(me, "context", () => viewer.begin_switch(setup));
    const ready = () => viewer.switch_ready(false) && fits(next) && !isLost(next);
    for (;;) {
      const phase = await step(me, (did) => did, () => viewer.step_switch(STEP_MS), gl);
      if (phase === "none") throw new Error("the new canvas cannot be drawn to");
      me.laid ||= phase === "layout";
      if (here.dead && viewer.switch_ready(true) && !isLost(next)) {
        me.shows = true;
        if (performance.now() - me.from > RESCUE_MS) return;
      }
      watch.run("asks", app.asks);
      if (phase === "wait") await nap();
      if (phase !== "ready") continue;
      // the page did not tell the viewer yet
      if (!fits(next) && !fits(here)) app.resized();
      if (!ready()) continue;
      if (!next.worker) return;
      if (!element.parentNode) {
        app.canvas().before(element);
        const canvas = element.transferControlToOffscreen();
        await next.worker.ask("canvas", { canvas }, [canvas]);
      }
      const bitmap = await step(me, "take", () => next.drawn.transferToImageBitmap(), gl);
      // the worker shows a picture with its next frame
      await Promise.all([next.worker.ask("picture", { bitmap }, [bitmap]), next.worker.ask("beat")]);
      if (!app.busy() && ready()) return;
      viewer.switch_taken();
    }
  }

  function fits({ drawn }) {
    const [width, height] = size();
    return drawn.width === width && drawn.height === height;
  }

  function swap({ next, watch }) {
    const old = here;
    watch.run("swap", () => {
      if (!app.viewer().commit_switch(old.dead)) throw new Error("the new canvas is not ready");
      cancelFrame();
      [here, run] = [next, null];
      [wanted, asked, inFlight, again, fences] = [false, false, 0, false, []];
      if (!next.element.parentNode) old.element.before(next.element);
      next.element.id = "canvas";
      next.element.style.cssText = "";
      old.element.remove();
    });
    count.switches++;
    monitor.switched(performance.now());
    watch.end("done");
    free(watch, old);
    watch.run("frame", () => app.swapped(next.element, !next.worker, fits(next)));
  }

  // the canvas and device given up, in a task of its own
  function free(watch, old) {
    old.worker?.stop();
    setTimeout(() => {
      watch.run("cleanup", () => {
        app.viewer().drop_retired();
        // a context goes with the garbage, its buffers now
        if (old.drawn) old.drawn.width = old.drawn.height = 1;
      });
      if (last === watch) tell();
    });
  }

  const worked = (ms) => run?.watch.add("page", ms);

  function ask() {
    if (asked) return;
    asked = true;
    const side = here;
    const beat = () => {
      if (here !== side || side.dead) return;
      asked = false;
      count.beats++;
      let held = inFlight > 0;
      try {
        // a slow GPU gets no more than it can do; the browser sees to that only for a canvas on the page
        held ||= fences.length > 1 && fences[0].busy();
      } catch (why) {
        return void rescue(side, why);
      }
      if (wanted && !held) {
        [wanted, spare] = [false, SPARE_BEATS];
        count.frames++;
        app.frame();
      } else if (!wanted && !spare--) return;
      ask();
    };
    side.worker.ask("beat").then(beat, () => {});
  }

  guard(here);
  const lost = () => void (isLost(here) && rescue(here, new Error("the device is lost")));
  lost();
  tell();
  return {
    on,
    target: () => run?.to ?? (on() ? "worker" : "direct"),
    broken: () => broken,
    // the viewer's device, maybe
    lost,
    busy: () => !!run || here.dead || inFlight > 0,
    // for tests: the canvas the viewer draws into
    surface: () => here.drawn,
    go,

    schedule() {
      wanted = true;
      ask();
    },

    // whether a worker has the frames the page (`median` ms apart) lacks: then the switch begins
    async confirmed(median, since) {
      const worker = newWorker();
      const { median: ms } = classify((await worker.ask("frames", { count: 8 })).slice(2));
      const halved = ms > 0 && ms < FAST_MS && median / ms >= HALF && !document.hidden;
      if (halved) go("worker", since, worker);
      else worker.stop();
      return halved;
    },

    // hands the frame to the worker, one at a time: what is drawn before it took the last one is drawn again then
    present() {
      const side = here;
      if (!on()) return;
      if (inFlight) return void (again = true);
      let bitmap;
      try {
        // of the last two frames
        if (fences.length > 1) fences.shift().drop();
        fences.push(fenceOf(side.drawn.getContext("webgl2"), FRAME_LIMIT_MS));
        bitmap = side.drawn.transferToImageBitmap();
      } catch (why) {
        return void rescue(side, why);
      }
      count.maxInFlight = Math.max(count.maxInFlight, ++inFlight);
      const taken = () => {
        if (here !== side) return;
        inFlight = 0;
        if (again) app.redraw();
        again = false;
      };
      side.worker.ask("picture", { bitmap }, [bitmap]).then(taken, () => {});
    },

    // the page's own work beside a switch
    worked,

    drawn(ms) {
      worked(ms);
      drawnAt = performance.now();
      drawnMs = ms;
      wake?.();
    },

    stats: () => ({
      mode: name(),
      loaded: true,
      switching: !!run || here.dead,
      worker: on(),
      broken,
      inFlight,
      waiting: here.worker?.waiting() ?? 0,
      ...count,
    }),
    times: () => last && structuredClone(last.t),
  };
}
