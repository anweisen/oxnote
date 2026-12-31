// Reads Chromium's trace of its own frames for measure-web.js: which picture showed what a script did, and how long the
// main thread was busy. Times are in ms of the page's own clock.
const assert = require("node:assert/strict");

const FRAME_MS = 1000 / 60;
// marks by the page, frames with their stages, tasks of the threads, work for a screen reader
const CATEGORIES = ["blink.user_timing", "disabled-by-default-devtools.timeline.frame", "disabled-by-default-devtools.timeline",
  "accessibility"];
const STAGE = { main: "SendBeginMainFrameToCommit", submit: "SubmitCompositorFrameToPresentationCompositorFrame" };
const WHOLE = "STATE_PRESENTED_ALL";

function readTrace(traceEvents) {
  const events = [...traceEvents].sort((a, b) => a.ts - b.ts);
  const marks = events.filter((e) => e.name === "frame" && e.cat.includes("user_timing"));
  assert.ok(marks.length, "the trace has marks of the page");
  const { pid, tid } = marks[0];
  assert.ok(marks.every((e) => e.pid === pid && e.tid === tid), "one page in one process");
  // a page has a clock of its own; a trace over more than one load has one per load
  const loads = new Map();
  for (const { ts, args: { data } } of marks) {
    // a mark can be written late, never early
    loads.set(data.navigationId, Math.min(loads.get(data.navigationId) ?? Infinity, ts - data.startTime * 1000));
  }
  const starts = [...loads.values()];

  const open = new Map();
  const frames = [];
  for (const e of events) {
    if (e.pid !== pid || !e.cat.includes("timeline.frame")) continue;
    const id = e.id2?.local;
    if (e.name === "PipelineReporter" && e.ph === "b") open.set(id, { state: e.args.frame_reporter?.state });
    const f = open.get(id);
    if (!f) continue;
    if (e.name === STAGE.main) f[e.ph === "b" ? "begin" : "commit"] = e.ts;
    if (e.name === STAGE.submit) f[e.ph === "b" ? "submit" : "shown"] = e.ts;
    if (e.name === "PipelineReporter" && e.ph === "e") {
      open.delete(id);
      frames.push(f);
    }
  }
  // frames that reached the screen with everything the main thread had given them
  const whole = frames.filter((f) => f.state === WHOLE && f.shown).sort((a, b) => a.submit - b.submit);
  const handed = frames.filter((f) => f.commit !== undefined).sort((a, b) => a.begin - b.begin);
  const nothing = (f) => f.state === "STATE_NO_UPDATE_DESIRED";
  const tasks = events.filter((e) => e.name === "RunTask" && e.pid === pid && e.tid === tid && e.ph === "X");

  const clock = (load) => starts[load ?? starts.length - 1];
  // A frame is found by its mark: that says the time the page has for it, which is rounded, and lies in the frame itself.
  const framesOf = (at, load) => {
    const id = [...loads.keys()].at(load ?? -1);
    const exact = marks.find(({ args: { data } }) => data.navigationId === id && Math.abs(data.startTime - at) < 0.001)?.ts;
    assert.ok(exact, "the trace has a mark for this moment");
    const own = frames.filter((f) => f.begin <= exact && exact <= f.commit);
    assert.ok(own.length, "a frame of the trace has this moment in it");
    return own;
  };
  return {
    // When the picture was presented that has in it what the frame with the mark at `at` found. A frame that never was,
    // or only in part, leaves its content to the next one. A frame without anything new has what the last one with
    // something new had.
    picture(at, load) {
      let own = framesOf(at, load);
      if (own.every(nothing)) own = [handed.findLast((one) => !nothing(one) && one.begin < own[0].begin)];
      assert.ok(own[0], "no picture with this frame was presented");
      const f = own.find((one) => whole.includes(one)) ??
        whole.find((one) => one.submit >= Math.max(...own.map((o) => o.commit)));
      assert.ok(f, "no picture with this frame was presented");
      return (f.shown - clock(load)) / 1000;
    },
    // time the main thread was in a task between two moments
    work(from, to, load) {
      assert.ok(tasks.length, "the trace has the tasks of the page");
      const [a, b] = [from, to].map((t) => clock(load) + t * 1000);
      // a task can run another one within
      let end = a;
      let busy = 0;
      for (const { ts, dur } of tasks) {
        const till = Math.min(ts + dur, b);
        if (till > end && ts < b) busy += till - Math.max(ts, end);
        end = Math.max(end, till);
      }
      return busy / 1000;
    },
    // when the frame at `at` was handed over by the main thread
    commit(at, load) {
      const own = framesOf(at, load);
      return (Math.min(...own.map((f) => f.commit)) - clock(load)) / 1000;
    },
    has: (category) => events.some((e) => e.pid === pid && e.cat.split(",").includes(category)),
  };
}

// The pictures a display of 60 Hz did not get from the first input on, and how many it had room for. `pictures`: those
// that showed something new; the last one shows the last input, so a stall at the end is in it. One frame of delay is none.
function missedFrames(from, pictures) {
  const at = [...new Set(pictures)].sort((a, b) => a - b);
  assert.ok(at.length && at[0] >= from, "pictures after the input");
  let missed = 0;
  let last = from;
  for (const t of at) {
    missed += Math.max(0, Math.round((t - last) / FRAME_MS) - 1);
    last = t;
  }
  return [missed, missed + at.length];
}

module.exports = { CATEGORIES, FRAME_MS, missedFrames, readTrace };
