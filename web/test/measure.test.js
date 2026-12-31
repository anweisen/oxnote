// The reporter and the trace reader of measure.js on made-up values: `node --test measure.test.js`, no browser.
const assert = require("node:assert/strict");
const test = require("node:test");
const vm = require("node:vm");

const { options } = require("./measure.js");
const { difference, parse, slots, tables } = require("./measure-report.js");
const { missedFrames, readTrace } = require("./measure-trace.js");
const { agent, timed } = require("./measure-web.js");

const build = (name) => ({ name, digest: name, size: { plain: 1, gzip: 1, brotli: 1, files: ["index.html"] } });
const manifest = (rounds, ...names) => ({
  host: "web", builds: names.map(build), rounds, groups: { "one-page": ["pen"] }, slow: [1], machine: { Processor: "x" },
});
// `of(build, round, place)` gives the values of a visit, or a whole row
function file(m, of, rounds = m.rounds) {
  const lines = [{ manifest: m }];
  for (let round = 1; round <= rounds; round++) {
    const visits = slots(m).map((name, place) => {
      const got = of(name, round, place);
      return { build: name, rows: [{ group: "pen", scenario: "a sample", unit: "ms", ...(Array.isArray(got) ? { values: got } : got) }] };
    });
    lines.push({ round, notebook: "one-page", slow: 1, load: 0, visits });
  }
  return `${lines.map((l) => JSON.stringify(l)).join("\n")}\n`;
}
const many = (n, value) => Array(n).fill(value);

test("late frames count although the median and the work are the same", () => {
  const text = file(manifest(5, "today", "late"), (name) => name === "late"
    ? { values: [...many(90, 10), ...many(10, 200)], sent: 100, work: 3, frames: [50, 100] }
    : { values: many(100, 10), sent: 100, work: 3, frames: [0, 100] });
  const report = tables(parse(text));
  assert.match(report, /late, .*: 95 % \+190/);
  assert.match(report, /late, .*: worst \+190/);
  assert.match(report, /late, .*: missed \+50/);
  assert.doesNotMatch(report, /: (median|work) [+-]/);
});

test("the values of each build are shown as they are, the difference beside them", () => {
  const text = file(manifest(5, "today", "new"), (name, round) => (name === "new" ? [round === 5 ? 120 : 20] : [10]));
  assert.match(tables(parse(text)), /\|  \|  \| new \| 20 \*\*\(\+10\)\*\* \|/);
});

test("what the equal builds differ by is no difference", () => {
  const values = { today: 10, "today again": 14, new: 13 };
  const report = tables(parse(file(manifest(5, "today", "new"), (name) => [values[name]])));
  assert.match(report, /No differences/);
  assert.doesNotMatch(report, /^- /m);
});

test("beyond the equal builds in the middle but not in every round is unclear, not the same", () => {
  for (const odd of [10, 9]) {
    const report = tables(parse(file(manifest(5, "today", "new"), (name, round) =>
      (name === "new" ? [round === 2 ? odd : 210] : [10]))));
    assert.doesNotMatch(report, /No differences/);
    assert.match(report, /^Unclear, measure again/m);
    assert.match(report, /^- new, .*: median \+200/m);
    assert.match(report, /210 \(\+200\?\)/);
    assert.doesNotMatch(report, /slower/);
  }
});

test("a difference has its direction", () => {
  const report = (value) => tables(parse(file(manifest(5, "today", "new"), (name) => (name === "new" ? [value] : [10]))));
  assert.match(report(20), /^- new, .*: median \+10, slower/m);
  assert.match(report(5), /^- new, .*: median -5.0, faster/m);
  for (const value of [20, 5]) assert.doesNotMatch(report(value), /No differences|Unclear/);
});

test("the second run of the first build has a row of its own, with as many values", () => {
  const report = tables(parse(file(manifest(5, "today", "new"), (name) => [{ today: 10, "today again": 14, new: 13 }[name]])));
  assert.match(report, /\| today \| 10 ±4\.0 \|.*\| 10 \|$/m);
  assert.match(report, /\| today again \| 14 \|.*\| 10 \|$/m);
  assert.match(report, /\| new \| 13 \(\+1\.0\) \|.*\| 10 \|$/m);
});

test("inputs that cannot be seen are named", () => {
  const stream = { sent: 120, work: 1, frames: [0, 60] };
  const some = tables(parse(file(manifest(1, "today"), () => ({ values: many(40, 10), ...stream }))));
  assert.match(some, /\| 80 of 240 \|$/m);
  const all = tables(parse(file(manifest(1, "today"), () => ({ values: many(120, 10), ...stream }))));
  assert.match(all, /\| 240 \|$/m);
});

test("few rounds judge nothing", () => {
  const report = tables(parse(file(manifest(3, "today", "new"), (name) => (name === "new" ? [1000] : [1]))));
  assert.match(report, /Not enough rounds/);
  assert.match(report, /1000 \(\+999\)/);
  assert.doesNotMatch(report, /^- /m);
});

test("five planned rounds that are not all there judge nothing", () => {
  const report = tables(parse(file(manifest(5, "today", "new"), (name) => (name === "new" ? [1000] : [1]), 4)));
  assert.match(report, /4 of 5/);
  assert.match(report, /Not enough rounds/);
  assert.doesNotMatch(report, /^- /m);
});

test("a round that an abort cut off is left out", () => {
  const whole = file(manifest(5, "today"), () => [10], 2);
  const found = parse(`${whole}{"round":3,"notebook":"one-page","vis`);
  assert.equal(found.parts.length, 2);
  assert.equal(found.end, whole.length);
});

test("half a round, a repeated one, a repeated row and a damaged line are refused", () => {
  const lines = file(manifest(5, "today"), () => [10], 2).trimEnd().split("\n");
  const changed = (change) => {
    const part = JSON.parse(lines[2]);
    change(part);
    return () => parse(`${[lines[0], lines[1], JSON.stringify(part)].join("\n")}\n`);
  };
  assert.throws(changed((p) => p.visits.splice(2)), /one visit per place/);
  assert.throws(changed((p) => p.visits[1].rows.push(p.visits[1].rows[0])), /other scenarios/);
  assert.throws(changed((p) => p.visits.forEach((v) => v.rows.push(v.rows[0]))), /twice in one visit/);
  assert.throws(changed((p) => (p.visits[1].rows[0].values = [null])), /a value is missing/);
  assert.throws(changed((p) => (p.round = 1)), /twice or not planned/);
  assert.throws(() => parse(`${lines[0]}\n{"rou\n${lines[1]}\n`), SyntaxError);
});

// a file of five rounds in which `change` was made to the rows of all visits of the second
function changed(row, change) {
  const lines = file(manifest(5, "today"), () => row).trimEnd().split("\n").map((l) => JSON.parse(l));
  for (const { rows } of lines[1].visits.concat(...lines.slice(2).map((l) => l.visits))) {
    rows.push({ group: "pen", scenario: "another", unit: "MB", values: [1] });
  }
  lines[2].visits.forEach(change);
  return () => parse(`${lines.map((l) => JSON.stringify(l)).join("\n")}\n`);
}

test("a scenario, a unit or a field that one round lacks is refused", () => {
  const plain = { values: [10], work: 1 };
  assert.doesNotThrow(changed(plain, () => {}));
  assert.throws(changed(plain, (v) => v.rows.pop()), /round 2.*not in every round: pen\|another/);
  assert.throws(changed(plain, (v) => (v.rows[1].unit = "ms")), /round 2.*not in every round: pen\|another\|MB/);
  assert.throws(changed(plain, (v) => delete v.rows[0].work), /round 2.*not in every round: pen\|a sample/);
});

test("a stream without its inputs, its work or its frames is refused, also when no round has them", () => {
  const stream = { scenario: "a sample of the pen", values: [10], sent: 1, work: 1, frames: [0, 1] };
  const all = (row) => () => parse(file(manifest(5, "today"), () => row));
  assert.doesNotThrow(all(stream));
  for (const field of ["sent", "work", "frames"]) {
    assert.throws(all({ ...stream, [field]: undefined }), /a stream without/);
    assert.throws(all({ ...stream, scenario: "a new one", [field]: undefined }), /a stream without/);
  }
  assert.throws(all({ scenario: "scrolling the list", values: [10] }), /a stream without/);
  assert.throws(all({ ...stream, frames: [0, 0] }), /a stream without/);
});

test("groups that no chosen notebook has are refused, those of one of them are not", () => {
  const of = (notebooks, groups) =>
    options(["web", "a=.", "--notebooks-in", ".", "--notebooks", notebooks, "--groups", groups]).groups;
  assert.throws(() => of("one-page", "pen,list"), /no group list on one-page/);
  assert.throws(() => of("one-page", "list"), /none of these groups/);
  assert.deepEqual(of("one-page,many-3000", "panels,pen"), { "one-page": ["panels", "pen"], "many-3000": ["panels"] });
});

test("another order of the builds is another experiment", () => {
  assert.equal(difference(manifest(5, "today", "new"), manifest(5, "today", "new")), null);
  assert.equal(difference(manifest(5, "today", "new"), manifest(5, "new", "today")), "builds");
  assert.equal(difference(manifest(5, "today"), { ...manifest(5, "today"), machine: {} }), "machine");
});

// frames of a page whose clock starts at 0: [state, begin of the main frame, commit, submit, shown], in ms
function trace(frames, tasks = []) {
  const events = [];
  const cat = "cc,benchmark,disabled-by-default-devtools.timeline.frame";
  const page = { pid: 1, tid: 1 };
  frames.forEach(([state, begin, commit, submit, shown, says = begin + 1], i) => {
    const add = (name, ph, ms, args = {}) => ms !== undefined &&
      events.push({ name, ph, cat, ts: ms * 1000, pid: 1, tid: 2, id2: { local: `0x${i}` }, args });
    add("PipelineReporter", "b", (begin ?? submit) - 0.1, { frame_reporter: { state: `STATE_${state}` } });
    add("SendBeginMainFrameToCommit", "b", begin);
    add("SendBeginMainFrameToCommit", "e", commit);
    add("SubmitCompositorFrameToPresentationCompositorFrame", "b", submit);
    add("SubmitCompositorFrameToPresentationCompositorFrame", "e", shown);
    add("PipelineReporter", "e", (shown ?? commit) + 0.1);
    if (begin !== undefined) {
      const args = { data: { navigationId: "n", startTime: says } };
      events.push({ name: "frame", ph: "I", cat: "blink.user_timing", ts: (begin + 1) * 1000, ...page, args });
    }
  });
  for (const [ts, dur] of tasks) events.push({ name: "RunTask", ph: "X", cat: "x", ts: ts * 1000, dur: dur * 1000, ...page });
  return readTrace(events);
}
const FIRST = ["PRESENTED_ALL", 0, 5, 6, 20];

test("a picture is the one with the frame in it, not the next that is presented", () => {
  assert.equal(trace([FIRST, ["PRESENTED_ALL", 16, 21, 22, 36]]).picture(17), 36);
});

test("a frame shown in part or dropped is in the next whole picture", () => {
  for (const state of ["PRESENTED_PARTIAL", "DROPPED"]) {
    assert.equal(trace([FIRST, [state, 16, 21, 22, 36], ["PRESENTED_ALL", 32, 37, 38, 52]]).picture(17), 52);
    assert.throws(() => trace([FIRST, [state, 16, 21, 22, 36]]).picture(17), /no picture/);
  }
});

test("a frame with nothing new was on the screen with the picture before", () => {
  assert.equal(trace([FIRST, ["NO_UPDATE_DESIRED", 16, 21]]).picture(17), 20);
  assert.throws(() => trace([["NO_UPDATE_DESIRED", 16, 21]]).picture(17), /no picture/);
  // the frame before is handed over, but not on the screen yet
  assert.equal(trace([FIRST, ["PRESENTED_ALL", 16, 21, 34, 50], ["NO_UPDATE_DESIRED", 32, 35]]).picture(33), 50);
  assert.equal(trace([FIRST, ["DROPPED", 16, 21], ["NO_UPDATE_DESIRED", 32, 35], ["PRESENTED_ALL", 48, 52, 53, 66]]).picture(33), 66);
});

test("a moment outside of all frames and a trace without marks are refused", () => {
  assert.throws(() => trace([FIRST]).picture(300), /a mark for this moment/);
  assert.throws(() => readTrace([]), /marks/);
});

test("a frame is found although the page's clock is rounded and its mark was written late", () => {
  assert.equal(trace([FIRST, ["PRESENTED_ALL", 16, 17.05, 22, 36, 17.1]]).picture(17.1), 36.1);
  const late = trace([FIRST, ["PRESENTED_ALL", 18.5, 21, 22, 36, 18], ["PRESENTED_ALL", 32, 37, 38, 52, 31.5]]);
  assert.deepEqual([late.picture(18), late.picture(31.5)], [36, 52]);
});

test("work is what lies between the two moments, tasks within tasks once", () => {
  assert.equal(trace([FIRST], [[0, 10], [2, 3], [15, 10], [40, 5]]).work(5, 20), 10);
});

test("a stall counts at the start, between and at the end", () => {
  const frame = 1000 / 60;
  assert.deepEqual(missedFrames(0, [1, 2, 3].map((i) => i * frame)), [0, 3]);
  assert.deepEqual(missedFrames(0, [1000]), [59, 60]);
  assert.deepEqual(missedFrames(0, [frame, 11 * frame]), [9, 11]);
  assert.throws(() => missedFrames(0, []), /pictures/);
});

test("the work of a stream is that of all inputs, however many of them can be seen", () => {
  const trace = { picture: (at) => at + 10, commit: (at) => at, work: () => 120 };
  for (const visible of [119, 40, 30]) {
    const times = Array.from({ length: visible }, (_, i) => ({ from: i, at: i + 5 }));
    const row = timed(trace, "a sample", times, 120);
    assert.equal(row.work, 1);
    assert.equal(row.values.length, visible);
  }
});

// the script of the page with a page that has nothing but a list; `frame(at)` is one frame of it
function inPage() {
  const heard = {};
  let [observe, draw] = [];
  const tree = { scrollTop: 0, getBoundingClientRect: () => ({ top: 0, bottom: 100, left: 0 }) };
  const window = { addEventListener: (type, f) => (heard[type] = f) };
  vm.runInNewContext(`(${agent})()`, {
    window,
    document: {
      documentElement: { appendChild: (el) => el }, createElement: () => ({ style: {} }), getElementById: () => tree,
      elementFromPoint: () => ({ closest: () => true }),
    },
    performance: { mark: () => ({ startTime: window.now }) },
    requestAnimationFrame: (f) => (draw = f),
    ResizeObserver: class { constructor(look) { observe = look; } observe() {} disconnect() {} },
  });
  const frame = (at) => {
    window.now = at;
    draw();
    observe();
  };
  const input = (type, event) => heard[type]({ isTrusted: true, getCoalescedEvents: () => [event], ...event });
  return { m: window.__m, frame, input, tree };
}

test("the first ink is in the frame that drew it, not in the next one", async () => {
  const { m, frame, input } = inPage();
  m.startPen();
  m.expect("pointerdown", [() => m.pen.done.length > 0]);
  input("pointerdown", { timeStamp: 90 });
  m.pen.drawn.push(95);
  frame(100);
  assert.equal(m.waits.length, 0);
  assert.equal((await m.result)[0].at, 100);
});

test("a stroke is measured when the last sample that was sent is in a picture", () => {
  const { m, frame, input } = inPage();
  m.startPen();
  input("pointermove", { timeStamp: 90, clientX: 4 });
  m.pen.drawn.push(...m.pen.open.splice(0));
  frame(100);
  assert.equal(m.penShown(8), false);
  input("pointermove", { timeStamp: 105, clientX: 8 });
  assert.equal(m.penShown(8), false);
  m.pen.drawn.push(...m.pen.open.splice(0));
  frame(116);
  assert.equal(m.penShown(8), true);
});

test("a move without a list of samples is one sample itself, as for the app", () => {
  const { m, frame, input } = inPage();
  m.startPen();
  m.pen.done.push(...Array(119).fill({ from: 1, at: 3 }));
  input("pointermove", { timeStamp: 5, clientX: 480, getCoalescedEvents: () => [] });
  assert.equal(m.penShown(480), false);
  m.pen.drawn.push(...m.pen.open.splice(0));
  frame(16);
  assert.equal(m.penShown(480), true);
  assert.deepEqual({ ...m.pen.done.at(-1) }, { from: 5, at: 16 });
});

test("the wheel is measured when all turns are in a picture, also those that came as one", () => {
  const { m, frame, input, tree } = inPage();
  m.startWheel(1, 120);
  input("wheel", { timeStamp: 90, deltaY: 40 });
  tree.scrollTop = 40;
  frame(100);
  assert.equal(m.wheelShown(), false);
  input("wheel", { timeStamp: 105, deltaY: 80 });
  tree.scrollTop = 120;
  frame(116);
  assert.equal(m.wheelShown(), true);
  assert.equal(m.wheel.done.length, 2);
});
