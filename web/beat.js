// Browsers that save battery (iOS) halve the page's animation frames, but not those of a worker. This tells such a
// halving from slow frames and slow displays, and only then has beat-switch.js move the canvas over to a worker's
// frames and back. Else the page draws as without it.
//
// Only a halving to 30 frames a second counts. 120 to 60 is not worth another canvas: 60 is smooth.
//
// beat-switch.js is there from the start: a canvas that is lost needs it, and the network may be gone by then.
import { createSwitch } from "./beat-switch.js";

// two frames at 60 Hz, with some room; anything slower is not a halving
const HALVED_MS = [27, 52];
const NORMAL_MS = 23;
const PROBE_FRAMES = 8;
// of a probe, the first intervals are off
const PROBE_SETTLES = 2;
// a frame that takes this long says nothing about the display
const HEAVY_MS = 8;
// a load of beat-worker.js that takes longer has failed
const LOAD_MS = 10000;
// so many frames in a row that are 33 ms apart make a probe worth it
const STREAK = 8;
const STREAK_GAP_MS = 5000;
// after a switch, and after a probe that found nothing
const COOLDOWN_MS = 3000;
const REJECTED_MS = 8000;
// heavy frames hid that the page has all its frames again
const AGAIN_MS = 500;
// how often the worker's side looks whether the page has all its frames again, while something is drawn
const BACK_MS = 4000;

const middle = (sorted) => (sorted[(sorted.length - 1) >> 1] + sorted[sorted.length >> 1]) / 2;

// what the time between animation frames says: `halved` may also be a display with 30 Hz
export function classify(intervals) {
  const sorted = [...intervals].sort((a, b) => a - b);
  if (sorted.length < 4) return { median: 0, halved: false, normal: false };
  const median = middle(sorted);
  const share = (from, to) => sorted.filter((ms) => ms >= from && ms <= to).length / sorted.length;
  const steady = sorted.at(-2) - sorted[1] <= 12;
  const [from, to] = HALVED_MS;
  return {
    median,
    halved: median >= from && median <= to && steady && share(from, to) >= 0.65,
    normal: median <= NORMAL_MS && share(0, NORMAL_MS) >= 0.65,
  };
}

// when a probe is worth it, told by the frames the page draws anyway
export function createMonitor() {
  let streak = 0;
  let halvedAt = 0;
  let quietUntil = 0;
  let backAt = 0;
  return {
    heavyAt: -Infinity,
    heavy(now) {
      this.heavyAt = now;
      streak = 0;
    },
    switched(now) {
      quietUntil = now + COOLDOWN_MS;
      backAt = now + BACK_MS;
      streak = 0;
    },
    rejected(now) {
      quietUntil = now + REJECTED_MS;
      streak = 0;
    },
    may: (now) => now >= quietUntil,
    // `dt`: since the frame before, 0 unless both were asked for by it. Whether to probe now
    frame(now, dt, drawMs, inWorker) {
      if (drawMs >= HEAVY_MS) this.heavy(now);
      if (inWorker) {
        if (now < backAt) return false;
        backAt = now + BACK_MS;
        return true;
      }
      if (dt > 0 && dt < HALVED_MS[0]) streak = 0;
      else if (dt > 0 && dt <= HALVED_MS[1] && drawMs < HEAVY_MS) {
        if (now - halvedAt > STREAK_GAP_MS) streak = 0;
        halvedAt = now;
        streak++;
      }
      if (streak < STREAK || now < quietUntil) return false;
      streak = 0;
      return true;
    },
  };
}

// the times between empty animation frames of the page; none once `stop` says so
export function pageFrames(stop, frames = PROBE_FRAMES) {
  return new Promise((done) => {
    const intervals = [];
    let last = 0;
    const step = () => {
      const now = performance.now();
      if (document.hidden || stop() || (last && now - last > 200)) return done([]);
      if (last) intervals.push(now - last);
      last = now;
      if (intervals.length < frames) requestAnimationFrame(step);
      else done(intervals.slice(PROBE_SETTLES));
    };
    requestAnimationFrame(step);
  });
}

// app: see main.js. `?beat=worker` and `?beat=direct` force a side, `?beattimes` shows what a switch took
/** @param {PresenterApp} app */
export function createPresenter(app) {
  const params = new URLSearchParams(location.search);
  const policy = params.get("beat") ?? "auto";
  const able =
    policy !== "direct" &&
    typeof Worker === "function" &&
    typeof OffscreenCanvas === "function" &&
    "transferControlToOffscreen" in HTMLCanvasElement.prototype &&
    "transferToImageBitmap" in OffscreenCanvas.prototype;
  const monitor = createMonitor();
  // made once it is needed
  let far = null;
  let loading = null;
  let probing = false;
  let frameId = 0;
  let drawnAt = 0;
  let looksTimer = 0;

  /** @returns {[number, number, number]} */
  const size = () => {
    const dpr = window.devicePixelRatio || 1;
    const r = app.stage.getBoundingClientRect();
    return [Math.max(1, Math.round(r.width * dpr)), Math.max(1, Math.round(r.height * dpr)), dpr];
  };

  const switcher = () =>
    (far ??= createSwitch(app, { size, monitor, times: params.has("beattimes"), pageFrame, cancelFrame }));

  // only a switch to the worker needs this
  function load() {
    if (loading) return loading;
    // like index.html does for the scripts of the start
    /** @type {RequestInit} */
    const fresh = { cache: "no-cache", signal: AbortSignal.timeout(LOAD_MS) };
    loading = fetch(new URL("beat-worker.js", import.meta.url), fresh)
      .then((r) => r.arrayBuffer())
      .then(switcher);
    // a load that failed is tried again at the next need
    loading.catch(() => (loading = null));
    return loading;
  }

  function pageFrame(frame) {
    frameId = requestAnimationFrame(frame);
  }

  function cancelFrame() {
    cancelAnimationFrame(frameId);
  }

  function soon(ms) {
    if (document.hidden) return;
    clearTimeout(looksTimer);
    looksTimer = setTimeout(look, ms);
  }

  // looks whether the canvas is on the right side; `first`: what is known of the page's frames already
  async function look(first = null) {
    if (!able || policy !== "auto" || probing || far?.broken() || document.hidden) return;
    if (!monitor.may(performance.now())) return;
    probing = true;
    try {
      const since = performance.now();
      const back = far?.target() === "worker";
      // heavy frames can only make the page look slower than it is
      const found = classify((await first) ?? (await pageFrames(() => !back && monitor.heavyAt >= since)));
      if (back ? found.normal : found.halved) {
        if (back) await far.go("direct", since);
        else if (!(await (await load()).confirmed(found.median, since))) monitor.rejected(performance.now());
      } else if (back && monitor.heavyAt >= since) soon(AGAIN_MS);
    } catch (e) {
      console.warn("the canvas stays with the page's frames", e);
      monitor.rejected(performance.now());
    } finally {
      probing = false;
    }
  }

  // the canvas on the page may be lost: then there has to be another one, whatever it takes
  function lost() {
    if (app.viewer().lost()) switcher().lost();
  }

  return {
    lost,
    // on the worker's side
    far: () => far?.on() ?? false,
    busy: () => far?.busy() ?? !!loading,
    size,
    look,
    // while wasm loads the page draws nothing: a good time to look
    early: () => (able && policy === "auto" && !document.hidden ? pageFrames(() => false) : null),

    // once the viewer is there
    ready(early) {
      // a context lost while the viewer was made: nobody listened yet
      if (app.canvas().getContext("webgl2")?.isContextLost()) app.contextLost();
      else lost();
      if (!able) return;
      if (params.has("beattimes")) load();
      if (policy === "worker") load().then((f) => f.go("worker"));
      if (policy !== "auto") return;
      early?.then((intervals) => intervals.length && look(intervals));
      document.addEventListener("visibilitychange", () => soon(100));
      window.addEventListener("focus", () => soon(100));
    },

    schedule(frame) {
      if (far?.on()) far.schedule();
      else pageFrame(frame);
    },

    // the page is there again: a frame that was asked for before may never come
    again(frame) {
      if (far?.on()) return;
      cancelFrame();
      pageFrame(frame);
    },

    // the page's own work besides frames
    worked(ms) {
      far?.worked(ms);
      if (ms >= HEAVY_MS) monitor.heavy(performance.now());
    },

    // after a frame that began at `start` and was asked for `waited` ms before
    drawn(start, waited) {
      const now = performance.now();
      far?.drawn(now - start);
      const dt = waited > 0 ? start - drawnAt : 0;
      drawnAt = start;
      if (monitor.frame(now, dt, now - start, far?.on())) look();
    },

    // after a frame in the canvas
    present: () => far?.present(),

    // for tests
    surface: () => far?.surface() ?? app.canvas(),
    go: (to) => load().then((f) => f.go(to)),
    stats: () => far?.stats() ?? { mode: "direct", loaded: false, switches: 0, switching: false, worker: false },
    times: () => far?.times() ?? null,
  };
}
