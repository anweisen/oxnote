// What is made for a page or text box that another device deletes, and what waits when a page is opened again: asked of
// the viewer itself, on a notebook that is only in its memory. Clicks and notices for the same are in tabs.js.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const NOTEBOOK = "0575dd0a-5612-d746-b82b-983f7a80b282";
const uuid = (n) => `00000000-0000-4000-8000-${String(n).padStart(12, "0")}`;
const [LARGE, SMALL] = [uuid(1), uuid(2)];
const STORE = fs.readFileSync(path.join(__dirname, "../../crates/oxnote-store/src/store.rs"), "utf8");
const FORMAT = Number(STORE.match(/FOLDER_FORMAT: u32 = (\d+)/)[1]);

// a section with a page of much ink and one with an empty page; the strokes are encoded as the store does
function logOf({ notebook }) {
  const dir = path.join(__dirname, "../..", notebook, "log");
  const lines = fs.readdirSync(dir, { recursive: true }).filter((f) => f.endsWith(".jsonl"))
    .flatMap((f) => fs.readFileSync(path.join(dir, f), "utf8").split("\n").filter(Boolean));
  const written = lines.map((l) => JSON.parse(l)).flatMap((s) => [s, ...(s.more ?? [])]).map((s) => s.op);
  const ink = written.find((op) => op.block?.content.kind === "ink").block.content;
  const ops = [];
  const push = (op) => ops.push(JSON.stringify({ seq: ops.length + 1, clock: ops.length + 1, time: 0, op }));
  push({ type: "create_section", id: LARGE, pos: "a0", name: "Large" });
  push({ type: "create_section", id: SMALL, pos: "a1", name: "Small" });
  push({ type: "create_page", id: uuid(11), section: LARGE, pos: "a0", title: "large" });
  push({ type: "create_page", id: uuid(12), section: SMALL, pos: "a0", title: "small" });
  for (let i = 0, n = 0; i < 60; i++) {
    const strokes = Array(20).fill(ink.strokes).flat().map((s) => ({ ...s, id: uuid(100000 + n++) }));
    const position = { x: 40 + (i % 4) * 150, y: 420 + 160 * Math.floor(i / 4) };
    const block = { id: uuid(1000 + i), position, content: { kind: "ink", strokes } };
    push({ type: "create_block", page: uuid(11), pos: `b${String(i).padStart(3, "0")}`, block });
  }
  return `${ops.join("\n")}\n`;
}

// `t`: what the cases do with the viewer
const prepare = (page, tools) =>
  page.evaluate(([log, notebook, device, current]) => {
    const v = window.oxnote.viewer();
    const bytes = (s) => new TextEncoder().encode(s);
    v.set_installation(undefined);
    v.set_locks(JSON.stringify({ notebook, devices: [], spare: device }), true);
    v.add_file("n/oxnote.json", bytes(JSON.stringify({ format: current, notebook })));
    v.add_file("n/log/00000000-0000-4000-8000-0000000000cc/00000000.jsonl", bytes(log));
    const rows = JSON.parse(v.open());
    const header = (format) => v.news_file("n/oxnote.json", bytes(JSON.stringify({ format, notebook })));
    const t = {
      finish() {
        while (v.preparing()) v.prepare_some(1000);
      },
      // returns whether the page is still being opened
      show(title) {
        v.show_page(rows.find((row) => row.label === title).page);
        return v.opening();
      },
      follow() {
        try {
          v.follow(undefined);
          return true;
        } catch {
          return false;
        }
      },
      pause() {
        header(99);
        return !t.follow();
      },
      resume() {
        header(current);
        return t.follow();
      },
      gone(id) {
        const line = JSON.stringify({ seq: 1, clock: 9e6, time: 0, op: { type: "delete_entry", id } });
        v.news_file("n/log/00000000-0000-4000-8000-0000000000de/00000000.jsonl", bytes(`${line}\n`));
      },
      down: (tool, y, at = performance.now()) => {
        v.set_tool(tool);
        v.pointer_down("mouse", 500, y, -1, NaN, NaN, at);
      },
      up: () => v.pointer_up(performance.now()),
      stroke(y) {
        // points keep their time: strokes that are compared have the same
        const at = performance.now();
        t.down("pen", y, at);
        v.pointer_move(600, y + 30, -1, NaN, NaN, at);
        t.up();
      },
      type(s) {
        t.down("text", 60);
        t.up();
        v.text_input(s);
      },
      // the operations of this device
      ops: () =>
        v.changed_files().filter((p) => p.endsWith(".jsonl"))
          .flatMap((p) => new TextDecoder().decode(v.file_bytes(p)).split("\n").filter(Boolean))
          .map((l) => JSON.parse(l)).flatMap((s) => [s, ...(s.more ?? [])]).map((s) => s.op).filter(Boolean),
      strokes: () => t.ops().flatMap((op) => op.strokes ?? op.block?.content?.strokes ?? []),
    };
    window.t = t;
    t.finish();
    t.show("small");
    t.finish();
  }, [logOf(tools), NOTEBOOK, uuid(43690), FORMAT]);

const run = async (page, tools, act, arg) => {
  await prepare(page, tools);
  return page.evaluate(act, arg);
};

// the page is opened, drawn on, there in a pause and then opened again: `act` is done while that lasts
const openedAgain = async (page, tools, act) => {
  await prepare(page, tools);
  await page.evaluate(() => {
    const { t } = window;
    window.steps = [t.show("large")];
    t.stroke(40);
    t.stroke(80);
    window.steps.push(t.pause());
    t.finish();
    window.steps.push(t.show("large"));
  });
  await page.evaluate(act);
  assert.deepEqual(await page.evaluate(() => {
    window.t.finish();
    return window.steps;
  }), [true, true, true], "opened, paused, opened again");
};

const cases = {
  async "a stroke for a page that opens in a pause and is deleted then is told once"(page, tools) {
    assert.deepEqual(await run(page, tools, (large) => {
      const { t } = window;
      const v = window.oxnote.viewer();
      const opening = t.show("large");
      t.stroke(40);
      const paused = t.pause();
      t.finish();
      const [waits, before] = [v.unsaved(), v.take_dropped()];
      t.gone(large);
      const followed = t.resume();
      return { opening, paused, waits, before, followed, told: v.take_dropped(), again: v.take_dropped() };
    }, LARGE), { opening: true, paused: true, waits: true, before: 0, followed: true, told: 1, again: 0 });
  },

  async "strokes for a page that is deleted before it is there are told"(page, tools) {
    assert.deepEqual(await run(page, tools, (large) => {
      const { t } = window;
      const opening = t.show("large");
      t.stroke(40);
      t.stroke(80);
      t.gone(large);
      t.follow();
      return [opening, window.oxnote.viewer().take_dropped()];
    }, LARGE), [true, 2]);
  },

  async "a cancelled stroke and an eraser on a page that is deleted are no loss"(page, tools) {
    assert.deepEqual(await run(page, tools, (large) => {
      const { t } = window;
      const v = window.oxnote.viewer();
      const opening = t.show("large");
      t.down("pen", 40);
      v.pointer_cancel();
      t.down("eraser", 40);
      t.up();
      t.gone(large);
      t.follow();
      return [opening, v.take_dropped()];
    }, LARGE), [true, 0]);
  },

  async "typed text whose page is deleted in a pause is told"(page, tools) {
    assert.deepEqual(await run(page, tools, (small) => {
      const { t } = window;
      t.type("lost words");
      const paused = t.pause();
      t.gone(small);
      t.resume();
      return [paused, window.oxnote.viewer().take_dropped()];
    }, SMALL), [true, 1]);
  },

  async "a stroke for a page that opens in a pause is stored after it, and nothing is told"(page, tools) {
    assert.deepEqual(await run(page, tools, () => {
      const { t } = window;
      const opening = t.show("large");
      t.stroke(40);
      const paused = t.pause();
      t.finish();
      return [opening, paused, t.resume(), window.oxnote.viewer().take_dropped(), t.strokes().length];
    }), [true, true, true, 0, 1]);
  },

  async "a page opened again in a pause keeps what was drawn on it"(page, tools) {
    await openedAgain(page, tools, () => {});
    assert.deepEqual(await page.evaluate(() => {
      const followed = window.t.resume();
      return [followed, window.t.strokes().length, window.oxnote.viewer().take_dropped()];
    }), [true, 2, 0]);
  },

  async "a stroke on a page opened again in a pause comes after those before"(page, tools) {
    await openedAgain(page, tools, () => window.t.stroke(120));
    const [followed, dropped, drawn] = await page.evaluate(() => {
      const { t } = window;
      const followed = t.resume();
      return [followed, window.oxnote.viewer().take_dropped(), t.strokes().map((s) => s.points)];
    });
    assert.deepEqual([followed, dropped, drawn.length], [true, 0, 3]);
    const inOrder = await run(page, tools, () => {
      const { t } = window;
      t.show("large");
      t.finish();
      for (const y of [40, 80, 120]) t.stroke(y);
      return t.strokes().map((s) => s.points);
    });
    assert.equal(new Set(inOrder).size, 3);
    assert.deepEqual(drawn, inOrder, "as without a pause");
  },

  async "an undo on a page opened again in a pause takes back the last stroke before it"(page, tools) {
    await openedAgain(page, tools, () => window.oxnote.viewer().queue_undo(false));
    assert.deepEqual(await page.evaluate(() => {
      const { t } = window;
      const v = window.oxnote.viewer();
      const followed = t.resume();
      v.frame(performance.now(), 0);
      t.finish();
      const [drawn, one] = [t.strokes().length, v.can_undo()];
      v.undo();
      return [followed, drawn, one, v.can_undo(), v.take_dropped()];
    }), [true, 2, true, false, 0], "one was left for the second undo");
  },

  async "strokes on a page opened again in a pause are told when it is deleted"(page, tools) {
    await openedAgain(page, tools, () => window.oxnote.viewer().queue_undo(false));
    assert.equal(await page.evaluate((large) => {
      window.t.gone(large);
      window.t.resume();
      return window.oxnote.viewer().take_dropped();
    }, LARGE), 2);
  },

  async "an undo in a pause takes back typed text that is due to be written"(page, tools) {
    assert.equal(await run(page, tools, () => {
      window.t.type("typed");
      return window.t.pause();
    }), true);
    await page.waitForTimeout(1600);
    assert.deepEqual(await page.evaluate(() => {
      const { t } = window;
      const v = window.oxnote.viewer();
      const can = v.can_undo();
      v.queue_undo(false);
      t.show("small");
      t.resume();
      v.tick();
      return [can, v.needs_tick(), v.can_undo(), t.ops().some((op) => op.type === "create_block")];
    }), [true, false, false, false]);
  },

  async "undo in a pause takes back typed text, and says why it does no more"(page, tools) {
    const [paused, first, second, left, stored] = await run(page, tools, () => {
      const { t } = window;
      const v = window.oxnote.viewer();
      t.type("typed");
      const paused = t.pause();
      v.undo();
      const first = v.take_error();
      v.undo();
      const second = v.take_error();
      t.resume();
      v.tick();
      return [paused, first, second, v.needs_tick(), t.ops().some((op) => op.type === "create_block")];
    });
    assert.deepEqual([paused, first, left, stored], [true, undefined, false, false]);
    assert.match(second, /format 99/);
  },

  async "opening another notebook clears uncollected dropped counts"(page, tools) {
    await prepare(page, tools);
    const left = await page.evaluate(([log, notebook, device, large, current]) => {
      const { t } = window;
      const v = window.oxnote.viewer();
      t.show("large");
      t.stroke(40);
      t.gone(large);
      t.follow();
      // Open a fresh notebook without collecting take_dropped() first
      const bytes = (s) => new TextEncoder().encode(s);
      v.set_locks(JSON.stringify({ notebook, devices: [], spare: device }), true);
      v.add_file("n/oxnote.json", bytes(JSON.stringify({ format: current, notebook })));
      v.add_file("n/log/00000000-0000-4000-8000-0000000000cc/00000000.jsonl", bytes(log));
      v.open();
      return v.take_dropped();
    }, [logOf(tools), NOTEBOOK, uuid(43690), LARGE, FORMAT]);
    assert.equal(left, 0);
  },
};

module.exports = cases;
