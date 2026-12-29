// The states of a pointer on the canvas (web/contacts.js) without a browser: every cell of its table, and random events
// against what it promises. Run by overlays.js, or alone: `node contacts.js [seed]`.
const assert = require("node:assert/strict");
const fs = require("fs");
const path = require("path");

const load = () => {
  const code = fs.readFileSync(path.join(__dirname, "../contacts.js"), "utf8");
  return import(`data:text/javascript,${encodeURIComponent(code)}%0A//%23 sourceURL=contacts.js`);
};

const event = (pointerId, pointerType, timeStamp, more = {}) => ({ pointerId, pointerType, timeStamp, ...more });

// one contact, brought into `state`, and what the page was told since
function reach({ contacts, DRAWS, RESTS }, state, type = "pen") {
  const told = [];
  let [refuse, moved] = [false, false];
  const all = contacts({
    stop: (c, up) => (told.push(`stop${up ? ` ${up.type}` : ""}`), "how"),
    free: () => told.push("free"),
    go: (c, at) => (told.push(`go ${c.state} ${at} ${c.how}`), refuse ? null : DRAWS),
    moved: () => moved,
    changed() {},
  });
  if (state !== "none") {
    all.press(event(1, type, 0, { isPrimary: true }));
    all.begin(event(1, type, 0), state === "rests" ? RESTS : DRAWS, type, "p0");
    if (state === "cut") all.cut();
    if (state === "silent" || state === "apart") all.hide();
    if (state === "apart") all.hover(event(1, type, 1));
  }
  told.length = 0;
  return { all, told, refuse: () => (refuse = true), moves: () => (moved = true) };
}

// what happens to contact 1, by the type it has: the state after it from DRAWS, CUT, RESTS, SILENT and SILENT apart. A
// `!` after a state: its stroke ended with it
const press = (id, type, t, more) => (a) => a.press(event(id, type, t, more));
const move = (a) => a.touch(event(1, "pen", 9), () => "first");
const TABLE = [
  ["the same one goes down", "pen", press(1, "pen", 9), "none! none none none none"],
  ["another pen goes down", "pen", press(2, "pen", 9), "silent! silent none silent apart"],
  ["a first finger goes down", "touch", press(2, "touch", 9, { isPrimary: true }), "silent! silent none silent apart"],
  ["another finger goes down", "touch", press(2, "touch", 9, { isPrimary: false }), "draws cut rests silent apart"],
  ["a finger goes down beside", "pen", press(2, "touch", 900, { isPrimary: true }), "draws cut rests silent apart"],
  ["the mouse goes down at once", "pen", press(2, "mouse", 400, { isPrimary: true }), "draws cut rests silent apart"],
  ["the mouse goes down later", "pen", press(2, "mouse", 600, { isPrimary: true }), "silent! silent none silent apart"],
  ["the pen takes the canvas from a mouse", "mouse", (a, { DRAWS }) => a.begin(event(2, "pen", 9), DRAWS, "pen", "q"),
    "none! none none none none"],
  // the router took the stroke back: nothing to end
  ["the pen takes the canvas from a finger", "touch", (a, { DRAWS }) => a.begin(event(2, "pen", 9), DRAWS, "pen", "q"),
    "none none none none none"],
  ["a second finger pinches", "touch", (a, { RESTS }) => a.begin(event(2, "touch", 9), RESTS, "touch", "q"),
    "rests rests rests silent apart"],
  ["it moves on", "pen", move, "draws draws rests draws draws"],
  ["it moves without contact", "pen", (a) => a.hover(event(1, "pen", 9)), "apart! apart none apart apart"],
  ["its button is held in the air", "pen", (a) => (a.hover(event(1, "pen", 9)), a.near(event(1, "pen", 9))),
    "apart! apart apart apart apart"],
  ["another pen hovers", "pen", (a) => a.hover(event(2, "pen", 9)), "silent! silent none silent apart"],
  ["the mouse hovers", "pen", (a) => a.hover(event(2, "mouse", 9)), "draws cut rests silent apart"],
  ["a pen hovers over a finger", "touch", (a) => (a.palm(), a.hover(event(2, "pen", 9))), "none none rests none none"],
  ["it grows into a palm", "touch", (a) => a.grown(1), "rests rests rests silent apart"],
  ["it leaves the canvas", "pen", (a) => a.leave(1), "draws cut rests silent none"],
  ["it lifts", "pen", (a) => a.up({ type: "pointerup", pointerId: 1 }), "none! none none none none"],
  ["it is cancelled", "pen", (a) => a.up({ type: "pointercancel", pointerId: 1 }), "none! none none none none"],
  ["it loses its capture", "pen", (a) => a.lost(1), "silent! silent none silent apart"],
  ["the page is hidden", "pen", (a) => a.hide(), "silent! silent none silent apart"],
  ["another page opens", "pen", (a) => a.turn(), "rests rests rests none none"],
  ["the app ends the stroke", "pen", (a) => a.cut(), "cut! cut rests silent apart"],
  ["a menu takes it", "touch", (a) => a.drop(1), "none! none none none none"],
];

async function table() {
  const module = await load();
  const starts = ["draws", "cut", "rests", "silent", "apart"];
  // apart shows where it goes on
  const stateOf = (all) => {
    const state = all.state(1);
    if (state !== "silent") return state ?? "none";
    all.leave(1);
    return all.state(1) ? "silent" : "apart";
  };
  for (const [what, type, happens, row] of TABLE) {
    const cells = row.split(" ");
    starts.forEach((start, i) => {
      const { all, told } = reach(module, start, type);
      happens(all, module);
      const ended = told.some((t) => t.startsWith("stop"));
      const down = !["none", "silent", "apart"].includes(cells[i].replace("!", ""));
      const others = all.state(2) ? 1 : 0;
      assert.equal(all.size, down + others, `${start}: ${what}, how many are down`);
      assert.equal(stateOf(all) + (ended ? "!" : ""), cells[i], `${start}: ${what}`);
    });
    const { all, told } = reach(module, "none", type);
    happens(all, module);
    assert.equal(all.state(1), what === "its button is held in the air" ? "silent" : null, `none: ${what}`);
    assert.deepEqual(told, [], `none: ${what}`);
  }
  const goes = (state, refuse = false) => {
    const it = reach(module, state);
    if (refuse) it.refuse();
    return [move(it.all), it.told.filter((t) => t !== "free"), it.all.state(1)];
  };
  assert.deepEqual(goes("draws"), [1, [], "draws"]);
  assert.deepEqual(goes("cut"), [1, ["go cut p0 how"], "draws"]);
  assert.deepEqual(goes("rests"), [0, [], "rests"]);
  assert.deepEqual(goes("silent"), [1, ["go silent p0 how"], "draws"]);
  assert.deepEqual(goes("apart"), [2, ["go silent first how"], "draws"]);
  // the view has moved since: no line from where it was
  for (const state of ["cut", "silent"]) {
    const it = reach(module, state);
    it.moves();
    assert.equal(move(it.all), 2);
    assert.deepEqual(it.told, [`go ${state} first how`]);
  }
  // a pan and a pinch end with their page for the router as well
  const pans = reach(module, "rests", "touch");
  pans.all.turn();
  assert.deepEqual(pans.told, ["free"]);
  // a stroke that ended in the air with the button held is over: the next one is a new one
  const button = reach(module, "draws");
  button.all.hover(event(1, "pen", 9));
  button.all.near(event(1, "pen", 9));
  assert.equal(move(button.all), 2);
  assert.deepEqual(button.told, ["stop", "free", "go silent first null"]);
  const near = reach(module, "none");
  near.all.near(event(1, "pen", 9));
  near.all.turn();
  assert.equal(move(near.all), 2, "a pen near the canvas draws on the page that opened meanwhile");
  assert.deepEqual(goes("cut", true), [0, ["go cut p0 how"], "rests"]);
  assert.deepEqual(goes("silent", true), [0, ["go silent p0 how"], null]);
  // the canvas goes back to the one that had it first, and the other one does not get it again
  const { all, told } = reach(module, "silent");
  all.begin(event(2, "mouse", 5), module.DRAWS, "mouse", "q0");
  assert.equal(move(all), 1);
  assert.deepEqual(told, ["stop", "free", "go silent p0 how"]);
  assert.equal(all.touch(event(2, "mouse", 9), () => "q1"), 0);
}

const TYPES = { 1: "pen", 2: "pen", 10: "touch", 11: "touch", 20: "mouse" };

// `steps` random events. What the pointers really do is known here, the page only sees some of it: no press is missed
async function random(seed, steps) {
  const module = await load();
  const { contacts, DRAWS, RESTS } = module;
  let n = seed;
  const rnd = (max) => {
    n = (Math.imul(n, 1664525) + 1013904223) >>> 0;
    return Math.floor((n / 2 ** 32) * max);
  };
  let [t, page, tool, sampled, began, view] = [0, 0, "pen", 0, 0, 0];
  // the contact each pointer really has: {id, began, drew, page, tool, over}; `over`: it may not draw any more
  const real = new Map();
  // the router: who has the canvas, and the fingers that pinch
  let primary = null;
  const fingers = new Set();
  const drawn = [];
  const draw = (at, tool, joint = false) => {
    const r = real.get(at.id);
    if (r.page !== page) fail(`${at.id} draws on another page than it began on`);
    if (r.tool !== tool) fail(`${at.id} goes on with ${tool}, but began with ${r.tool}`);
    if (!at.contact) fail(`${at.id} draws where it does not touch`);
    drawn.push({ sample: at.sample, joint });
  };
  const trace = [];
  const fail = (why) => assert.fail(`seed ${seed}: ${why}\n${trace.slice(-25).join("\n")}`);
  const free = (id) => {
    if (primary === id) primary = null;
    fingers.delete(id);
  };
  const yields = (why) => {
    for (const r of real.values()) if (why(r)) r.over = true;
  };
  let stroke = null;
  const all = contacts({
    stop(c) {
      if (stroke?.id !== c.id) fail(`the stroke of ${c.id} ends, which draws nothing`);
      const { tool } = stroke;
      stroke = null;
      return { tool, view };
    },
    moved: (c) => c.how.view !== view,
    free: (c) => free(c.id),
    go(c, at) {
      if (c.state === "silent") {
        if (primary !== null && TYPES[primary] === "touch" && c.type === "pen") {
          if (stroke?.id === primary) stroke = null;
          primary = null;
        }
        if (primary !== null) fail(`${c.id} goes on while ${primary} has the canvas`);
        primary = c.id;
        if (c.type === "pen") fingers.clear();
        const first = real.get(c.id);
        yields((r) => r !== first && (r.began > first.began || (c.type === "pen" && TYPES[r.id] !== "pen")));
      }
      if (stroke) fail(`${c.id} goes on while ${stroke.id} draws`);
      const own = real.get(c.id);
      // it landed with its button held: a new contact
      if (!c.how) Object.assign(own, { began: ++began, drew: true, page, tool, over: false });
      else if (c.how.view !== view && at.view !== view) fail(`${c.id} draws a line from where the view was`);
      stroke = { id: c.id, tool: c.how?.tool ?? tool };
      draw(at, stroke.tool, true);
      return DRAWS;
    },
    changed() {},
  });
  const point = (id, contact = true) => ({ sample: ++sampled, id, contact, view });
  const down = (id, inside) => {
    const type = TYPES[id];
    const first = ![...real.keys()].some((o) => o !== id && TYPES[o] === type);
    const e = event(id, type, t, { isPrimary: type !== "touch" || first });
    const waited = [...real.keys()].every((o) => o === id) && last + 500 < t;
    all.press(e);
    const r = { id, began: ++began, drew: false, page, tool, over: false };
    real.set(id, r);
    if (!inside) return;
    let state = null;
    if (type === "pen") {
      if (primary !== null && TYPES[primary] === "touch" && stroke?.id === primary) stroke = null;
      if (primary === null || TYPES[primary] !== "pen") [primary, state] = [id, DRAWS];
      if (state) yields((o) => TYPES[o.id] !== "pen");
      fingers.clear();
    } else if (primary === null && !fingers.size) [primary, state] = [id, DRAWS];
    else if (type === "touch" && primary !== null && TYPES[primary] === "touch" && rnd(2)) {
      if (stroke?.id === primary) stroke = null;
      fingers.add(primary).add(id);
      yields((o) => fingers.has(o.id));
      [primary, state] = [null, RESTS];
    }
    if (!state && waited && type !== "touch") fail(`the canvas is stuck: ${id} is ignored`);
    if (!state) return;
    const at = point(id);
    all.begin(e, state, type, at);
    if (state !== DRAWS) return;
    if (stroke) fail(`${id} begins while ${stroke.id} draws`);
    r.drew = true;
    stroke = { id, tool };
    draw(at, tool);
  };
  // when a real contact last did something
  let last = -1000;
  for (let i = 0; i < steps; i++) {
    t += [4, 4, 4, 30, 700][rnd(5)];
    const id = +Object.keys(TYPES)[rnd(5)];
    const type = TYPES[id];
    const r = real.get(id);
    const what = rnd(100);
    if (r) last = t;
    if (what < 45) {
      if (!r) {
        if (type !== "touch") {
          trace.push(`${t} ${id} hovers`);
          all.hover(event(id, type, t));
          if (type === "pen") yields((o) => TYPES[o.id] === "touch");
          if (type === "pen" && primary !== null && TYPES[primary] === "touch") {
            if (stroke?.id === primary) stroke = null;
            primary = null;
            all.palm();
          }
        }
        continue;
      }
      const at = [point(id), point(id)];
      trace.push(`${t} ${id} moves ${at[0].sample}`);
      const got = all.touch(event(id, type, t), () => at[0]);
      const c = all.drawing;
      if (got && c?.id !== id) fail(`${id} draws without being the one that does`);
      for (const p of got ? at.slice(got - 1) : []) {
        draw(p, stroke.tool);
        c.last = p;
      }
      const owns = r.drew && !r.over && r.page === page;
      const count = at.map((p) => drawn.filter((d) => d.sample === p.sample && !(d.joint && got !== 2)).length);
      if (owns && count.some((k) => k !== 1)) fail(`samples of ${id} drawn ${count} times`);
      if (!r.drew && got) fail(`${id} draws, but did not begin on the canvas`);
    } else if (what < 65) {
      if (r && rnd(4)) continue;
      const inside = rnd(4) > 0;
      trace.push(`${t} ${id} goes down ${inside ? "on the canvas" : "elsewhere"}`);
      down(id, inside);
    } else if (what < 78) {
      if (!r) continue;
      const told = rnd(3) > 0;
      trace.push(`${t} ${id} lifts${told ? "" : ", unseen"}`);
      real.delete(id);
      if (!told) continue;
      free(id);
      if (all.state(id) === "draws") trace.push("  its stroke ends");
      all.up({ type: "pointerup", pointerId: id });
    } else if (what < 82) {
      if (!r || type === "touch") continue;
      trace.push(`${t} ${id} has a sample without contact`);
      all.hover(event(id, type, t));
      if (type === "pen") yields((o) => TYPES[o.id] === "touch");
      if (type === "pen" && primary !== null && TYPES[primary] === "touch") {
        if (stroke?.id === primary) stroke = null;
        primary = null;
        all.palm();
      }
      if (type === "pen" && rnd(2)) {
        trace.push("  with its button held");
        all.near(event(id, type, t));
        // what it did before is over
        r.over = true;
      }
      if (rnd(3)) continue;
      trace.push("  and leaves the canvas");
      all.leave(id);
      r.over = true;
    } else if (what < 86) {
      trace.push(`${t} hidden`);
      all.hide();
    } else if (what < 89) {
      trace.push(`${t} another page`);
      page++;
      stroke = null;
      all.turn();
      if (fingers.size) fail("a finger still moves the page");
    } else if (what < 93) {
      trace.push(`${t} the app ends the stroke`);
      all.cut();
    } else if (what < 96) {
      trace.push(`${t} ${id} loses its capture`);
      all.lost(id);
    } else if (what < 98) {
      if (stroke) continue;
      trace.push(`${t} the view moves`);
      view++;
    } else tool = ["pen", "eraser", "marker"][rnd(3)];
    // a contact that rests or got refused stays so
    for (const [o, own] of real) {
      const lost = ["rests", null].includes(all.state(o));
      if (own.drew && lost && !own.over && own.page === page) fail(`${o} lost the canvas for no reason`);
    }
    if ((all.drawing?.id ?? null) !== (stroke?.id ?? null)) fail("the page and the states differ on who draws");
  }
  return drawn.filter((d) => d.joint).length;
}

async function randoms(seeds, steps) {
  let joints = 0;
  for (let seed = seeds[0]; seed < seeds[1]; seed++) joints += await random(seed, steps);
  assert.ok(joints > 100, `strokes went on ${joints} times`);
  return joints;
}

module.exports = { table, randoms };

if (require.main === module) {
  const seed = +process.argv[2] || 0;
  table().then(() => randoms(seed ? [seed, seed + 1] : [1, 4000], 300)).then((n) => console.log("ok", n));
}
