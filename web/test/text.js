// Selecting typed text on the page, with a mouse, a finger and the keys. Run by overlays.js.
const assert = require("node:assert/strict");
const { ops, painted } = require("./shell.js");

const TOOLS = ["hand", "pen", "pencil", "highlighter", "eraser", "lasso", "text"];
const tool = (page) => page.evaluate(() => window.oxnote.viewer().tools() >> 8 & 255).then((i) => TOOLS[i]);
const choose = (page, name) => page.evaluate((name) => window.oxnote.setTool(name), name);
const copied = (page) => page.evaluate(() => window.oxnote.viewer().text_copy() ?? null);
const typing = (page) => page.evaluate(() => window.oxnote.viewer().editing_text());
const inputMode = (page) => page.evaluate(() => document.getElementById("text-input").inputMode);
const menu = (page) => page.$$eval("#menu .text", (els) => els.map((el) => el.textContent));
const selects = async (page, text, why) => {
  await painted(page);
  assert.equal(await copied(page), text, why);
};
// longer than two presses that belong together may be apart
const apart = (page) => page.waitForTimeout(600);
const drag = async (page, from, ...to) => {
  await page.mouse.move(...from);
  await page.mouse.down();
  for (const at of to) await page.mouse.move(...at, { steps: 4 });
  await page.mouse.up();
};
const touches = async (page) => {
  const cdp = await page.context().newCDPSession(page);
  return (type, ...points) => cdp.send("Input.dispatchTouchEvent",
    { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
};
const fingersDraw = (page) => page.evaluate(() => window.oxnote.viewer().set_touch_mode("draw"));
const held = (page) => page.evaluate(() => document.activeElement?.id === "text-input");
const pressed = (page) => page.$$eval("#strip [aria-pressed=true]",
  (els) => els.map((el) => el.id).filter((id) => /^t-/.test(id)));
const passes = (page, ms) => page.evaluate((ms) => new Promise((done) => setTimeout(done, ms)), ms);

// a new page with these lines typed from (x, y) of the window on, its box still open
const typed = async (page, { pickFolder, notebook }, lines) => {
  await pickFolder(page, notebook);
  await page.click("#new-page");
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !window.oxnote.viewer().opening());
  await choose(page, "text");
  const b = await page.locator("#canvas").boundingBox();
  const [x, y] = [b.x + b.width / 2 - 100, b.y + b.height / 2 - 60];
  await page.mouse.click(x, y);
  for (const [i, line] of lines.entries()) {
    if (i) await page.keyboard.press("Enter");
    await page.keyboard.type(line);
  }
  await painted(page);
  return [x, y];
};

// where the words are: { word: { from, to, at: [x, y] } } in the window. The box is closed afterwards
const words = async (page, x, y) => {
  const found = await page.evaluate(([x, y]) => {
    const v = window.oxnote.viewer();
    const r = document.getElementById("canvas").getBoundingClientRect();
    const dpr = devicePixelRatio;
    const all = {};
    for (let dy = 2; dy < 110; dy += 4) {
      for (let dx = 1; dx < 330; dx += 2) {
        v.queue_text_key("Escape", 0, false);
        if (!v.text_pick((x + dx - r.left) * dpr, (y + dy - r.top) * dpr, false)) continue;
        const word = v.text_copy();
        if (!word?.trim()) continue;
        const w = (all[word] ??= { from: x + dx, to: x + dx, top: y + dy, bottom: y + dy });
        w.to = Math.max(w.to, x + dx);
        w.bottom = y + dy;
      }
    }
    return all;
  }, [x, y]);
  await page.keyboard.press("Escape");
  await painted(page);
  for (const w of Object.values(found)) w.at = [(w.from + w.to) / 2, (w.top + w.bottom) / 2];
  return found;
};

// this device's log cannot be written any more: another program makes a format of the folder that is not known here
const pauses = async (page) => {
  await page.evaluate(() => {
    const v = window.oxnote.viewer();
    const header = `${v.changed_files().find((f) => f.includes("/log/")).split("/log/")[0]}/oxnote.json`;
    const notebook = "00000000-0000-4000-8000-0000000000aa";
    v.news_file(header, new TextEncoder().encode(JSON.stringify({ format: 99, notebook })));
    try {
      v.follow(undefined);
    } catch {
      // that is the pause
    }
  });
  await page.waitForFunction(() => window.oxnote.viewer().paused());
};

const titlePoint = (page) => page.evaluate(() => {
  const b = document.getElementById("canvas").getBoundingClientRect();
  const v = JSON.parse(window.oxnote.viewer().view_state());
  return [b.left + (64 - v.x) * v.zoom * 4 / 3, b.top + (26 - v.y) * v.zoom * 4 / 3];
});

exports.cases = {
  async "text: Hand edits an empty page title, undo restores it and a tap opens the keyboard"(page, tools) {
    await tools.pickFolder(page, tools.notebook);
    await page.click("#new-page");
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
    await choose(page, "hand");
    const at = await titlePoint(page);
    const row = page.locator("#tree [aria-current]");
    const before = await row.textContent();
    await page.mouse.move(...at);
    assert.equal(await page.locator("#stage").evaluate((el) => el.style.cursor), "text");
    await page.mouse.click(...at);
    assert.ok(await held(page));
    await page.keyboard.type("Header test");
    await page.keyboard.press("Enter");
    await painted(page);
    assert.match(await row.textContent(), /Header test/);
    await page.keyboard.press("Control+z");
    await painted(page);
    assert.equal(await row.textContent(), before);
    const touch = await touches(page);
    await touch("touchStart", at);
    await touch("touchEnd");
    await painted(page);
    assert.ok(await held(page));
    assert.notEqual(await inputMode(page), "none");
    await page.keyboard.type("discard");
    await page.keyboard.press("Escape");
    await painted(page);
    assert.equal(await row.textContent(), before);
  },

  async "text: Hand cannot edit a read-only title"(page, { open }) {
    await open(page, "testdata/onenote-rs/New Section Group");
    await choose(page, "hand");
    await page.mouse.click(...await titlePoint(page));
    assert.equal(await typing(page), false);
    assert.notEqual(await page.locator("#stage").evaluate((el) => el.style.cursor), "text");
  },

  async "text: a press that leaves picked text puts the page right, whatever else it does"(page, tools) {
    const [x, y] = await typed(page, tools, ["one two three"]);
    const at = await words(page, x, y);
    await choose(page, "hand");
    const beside = [x + 60, y + 200];
    const ways = {
      left: () => page.mouse.click(...beside),
      middle: () => page.mouse.click(...beside, { button: "middle" }),
      right: () => page.mouse.click(...beside, { button: "right" }),
      ctrl: async () => {
        await page.keyboard.down("Control");
        await page.mouse.click(...beside);
        await page.keyboard.up("Control");
      },
    };
    for (const [name, leave] of Object.entries(ways)) {
      await page.mouse.click(...at.two.at, { button: "right" });
      await page.waitForSelector("#menu");
      await page.keyboard.press("Escape");
      await painted(page);
      assert.deepEqual([await pressed(page), await held(page)], [["t-text"], true], name);
      await leave();
      await painted(page);
      assert.deepEqual([await typing(page), await pressed(page), await held(page)], [false, ["t-hand"], false], name);
      await page.keyboard.press("Escape");
    }
  },

  async "text: where a finger draws, holding it on typed text opens the menu with Copy"(page, tools) {
    const [x, y] = await typed(page, tools, ["one two three"]);
    await fingersDraw(page);
    const at = await words(page, x, y);
    const touch = await touches(page);
    const count = await ops(page);
    const hold = async (where) => {
      await touch("touchStart", where);
      await passes(page, 750);
      await touch("touchEnd");
      await passes(page, 100);
    };
    await hold(at.two.at);
    await page.waitForSelector("#menu");
    assert.deepEqual(await menu(page), ["Cut", "Copy", "Paste", "Select all"]);
    await selects(page, "two");
    assert.equal(await tool(page), "text");
    await page.locator("#menu button", { hasText: "Select all" }).click();
    await selects(page, "one two three");
    await hold(at.two.at);
    await page.waitForSelector("#menu");
    await selects(page, "one two three", "what is selected stays");
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");
    // beside text it is a press of the tool, with a pen it draws
    await hold([x + 60, y + 200]);
    assert.deepEqual([await page.locator("#menu").count(), await typing(page)], [0, true]);
    await page.keyboard.press("Escape");
    // Escape: nothing comes of it
    await apart(page);
    await touch("touchStart", at.one.at);
    await page.keyboard.press("Escape");
    await touch("touchEnd");
    await painted(page);
    assert.equal(await typing(page), false);
    assert.equal(await ops(page), count);
  },

  async "text: while edits are paused, two fingers move the page and one is told why it cannot draw"(page, tools) {
    const [x, y] = await typed(page, tools, ["one two three"]);
    await fingersDraw(page);
    await page.keyboard.press("Escape");
    await pauses(page);
    const panel = () => page.isVisible("#sync");
    const shut = () => page.evaluate(() => (document.getElementById("sync").hidden ||
      document.getElementById("sync-button").click()));
    await shut();
    const touch = await touches(page);
    const from = [x + 60, y + 150];
    for (const name of ["text", "pen"]) {
      await choose(page, name);
      const zoom = await page.evaluate(() => window.oxnote.viewer().zoom());
      const beside = [from[0] + 100, from[1]];
      await touch("touchStart", from);
      await passes(page, 50);
      assert.equal(await panel(), false, `${name}: the first finger`);
      await touch("touchStart", from, beside);
      for (let i = 1; i <= 5; i++) await touch("touchMove", from, [beside[0] + i * 12, beside[1]]);
      await touch("touchEnd");
      await painted(page);
      assert.equal(await panel(), false, name);
      assert.notEqual(await page.evaluate(() => window.oxnote.viewer().zoom()), zoom, name);
      await touch("touchStart", from);
      await touch("touchEnd");
      await painted(page);
      assert.equal(await panel(), true, `${name}: one finger`);
      await shut();
      // a pen comes: it was a palm
      await touch("touchStart", from);
      await page.evaluate(([x, y]) => document.getElementById("stage").dispatchEvent(new PointerEvent("pointermove",
        { pointerId: 77, pointerType: "pen", bubbles: true, clientX: x, clientY: y })), beside);
      await touch("touchEnd");
      await painted(page);
      assert.equal(await panel(), false, `${name}: a palm`);
      // the pen has to be away for a while before a finger counts again
      await page.evaluate(() => window.oxnote.viewer().pen_leave());
      await passes(page, 1200);
    }
  },

  async "text: a finger that is held while its text goes away leaves no box behind"(page, tools) {
    const [x, y] = await typed(page, tools, ["one two three"]);
    await fingersDraw(page);
    const at = await words(page, x, y);
    await page.keyboard.press("Escape");
    await choose(page, "text");
    await apart(page);
    const touch = await touches(page);
    await touch("touchStart", at.two.at);
    await page.evaluate(() => window.oxnote.viewer().pan(0, -300));
    await passes(page, 750);
    await touch("touchEnd");
    await painted(page);
    assert.equal(await typing(page), false);
  },

  async "text: a press on another page is a first one"(page, tools) {
    const [x, y] = await typed(page, tools, ["one two three"]);
    const at = await words(page, x, y);
    await apart(page);
    await page.evaluate(([x, y]) => {
      const stage = document.getElementById("stage");
      stage.setPointerCapture = () => {};
      window.tap = (ms) => {
        for (const type of ["pointerdown", "pointerup"]) {
          const e = new PointerEvent(type, { pointerId: 9, pointerType: "mouse", isPrimary: true, bubbles: true,
            cancelable: true, clientX: x, clientY: y, buttons: type === "pointerdown" ? 1 : 0 });
          Object.defineProperty(e, "timeStamp", { value: ms });
          stage.dispatchEvent(e);
        }
      };
      window.tap(100000);
    }, at.two.at);
    await page.keyboard.press("Escape");
    const open = (i) => page.evaluate((i) => window.oxnote.viewer().show_page(i), i);
    const here = await page.evaluate(() => Number(document.querySelector("#tree [aria-current]").dataset.page));
    await open(here ? 0 : 1);
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
    await open(here);
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
    await page.evaluate(() => window.tap(100300));
    await painted(page);
    assert.deepEqual([await typing(page), await copied(page)], [true, null]);
    await page.evaluate(() => window.tap(100500));
    await selects(page, "two");
  },

  async "text: a drag of the mouse selects"(page, tools) {
    const [x, y] = await typed(page, tools, ["one two three"]);
    await drag(page, [x + 1, y + 8], [x + 400, y + 8]);
    await selects(page, "one two three", "to the right");
    await apart(page);
    await drag(page, [x + 50, y + 8], [x + 1, y + 8]);
    await painted(page);
    assert.match(await copied(page), /^one t/, "to the left");
    await page.keyboard.press("End");
    await selects(page, null);
  },

  async "text: Ctrl+A takes the whole text box"(page, tools) {
    await typed(page, tools, ["one two three", "more"]);
    await page.keyboard.press("Control+a");
    await selects(page, "one two three\nmore");
    await page.keyboard.type("x");
    await page.keyboard.press("Control+a");
    await selects(page, "x", "what is typed takes its place");
  },

  async "text: two presses take a word, three the paragraph, Shift goes on"(page, tools) {
    const [x, y] = await typed(page, tools, ["one two three four", "Grüße aus Köln"]);
    const at = await words(page, x, y);
    assert.equal(await tool(page), "text");
    await page.mouse.dblclick(...at.two.at);
    await selects(page, "two");
    await apart(page);
    await page.mouse.click(...at["Grüße"].at, { clickCount: 3 });
    await selects(page, "Grüße aus Köln");
    await apart(page);
    // on by words, in both directions, and the first one stays
    await page.mouse.move(...at.two.at);
    await page.mouse.down();
    await page.mouse.up();
    await page.mouse.down();
    await page.mouse.move(...at.three.at, { steps: 4 });
    await selects(page, "two three");
    await page.mouse.move(...at.one.at, { steps: 4 });
    await selects(page, "one two");
    await page.mouse.up();
    await apart(page);
    await page.mouse.click(at.two.from, at.two.at[1]);
    await selects(page, null, "one press");
    await page.keyboard.down("Shift");
    await page.mouse.click(at.three.to + 30, at.three.at[1]);
    const more = await copied(page);
    await page.keyboard.up("Shift");
    assert.match(more, /^t?wo three/);
    // a press that only comes late
    await apart(page);
    await page.mouse.click(...at.two.at);
    await apart(page);
    await page.mouse.click(...at.two.at);
    await selects(page, null);
  },

  async "text: a finger that draws selects as well, and a second one leaves nothing"(page, tools) {
    const [x, y] = await typed(page, tools, ["one two three"]);
    await fingersDraw(page);
    const at = await words(page, x, y);
    const touch = await touches(page);
    const count = await ops(page);
    const right = [at.three.to + 20, at.three.at[1]];
    await touch("touchStart", [at.one.from, at.one.at[1]]);
    await passes(page, 350);
    for (let i = 1; i <= 5; i++) {
      await touch("touchMove", [at.one.from + (right[0] - at.one.from) * i / 5, right[1]]);
    }
    await touch("touchEnd");
    await selects(page, "one two three");
    assert.equal(await inputMode(page), "", "the screen keyboard is there to type");
    await page.keyboard.press("Escape");
    // two fingers, on the text and beside it
    for (const from of [at.two.at, [x, y + 200]]) {
      const zoom = await page.evaluate(() => window.oxnote.viewer().zoom());
      const beside = [from[0] + 100, from[1]];
      await touch("touchStart", from);
      await touch("touchStart", from, beside);
      for (let i = 1; i <= 5; i++) await touch("touchMove", from, [beside[0] + i * 12, beside[1]]);
      await touch("touchEnd");
      await painted(page);
      assert.equal(await typing(page), false, "no caret and no box");
      assert.notEqual(await page.evaluate(() => window.oxnote.viewer().zoom()), zoom);
    }
    assert.equal(await ops(page), count);
  },

  async "text: the right button takes the word with any tool, which comes back"(page, tools) {
    const [x, y] = await typed(page, tools, ["one two three"]);
    const at = await words(page, x, y);
    await choose(page, "pen");
    const count = await ops(page);
    await page.mouse.click(...at.two.at, { button: "right" });
    await page.waitForSelector("#menu");
    assert.deepEqual(await menu(page), ["Cut", "Copy", "Paste", "Select all"]);
    await selects(page, "two");
    await page.locator("#menu button", { hasText: "Select all" }).click();
    await selects(page, "one two three");
    // in what is selected it stays
    await page.mouse.click(...at.two.at, { button: "right" });
    await page.waitForSelector("#menu");
    await selects(page, "one two three");
    await page.keyboard.press("Escape");
    assert.equal(await tool(page), "text");
    await page.keyboard.press("Escape");
    await painted(page);
    assert.deepEqual([await typing(page), await tool(page), await ops(page)], [false, "pen", count]);
    // beside the text it is the page's
    await page.mouse.click(x + 60, y + 200, { button: "right" });
    await page.waitForSelector("#menu");
    assert.ok(!(await menu(page)).includes("Cut"));
    assert.equal(await typing(page), false);
    await page.keyboard.press("Escape");
    // a press beside picked text draws
    await page.mouse.click(...at.two.at, { button: "right" });
    await page.waitForSelector("#menu");
    await page.keyboard.press("Escape");
    await drag(page, [x + 60, y + 200], [x + 120, y + 220]);
    await painted(page);
    assert.deepEqual([await typing(page), await tool(page)], [false, "pen"]);
    await page.waitForFunction((count) => window.oxnote.viewer().op_count() > count, count);
  },

  async "text: a finger held on a word takes it and more, and the menu waits for its lift"(page, tools) {
    const [x, y] = await typed(page, tools, ["one two three"]);
    const at = await words(page, x, y);
    await choose(page, "hand");
    const touch = await touches(page);
    await touch("touchStart", at.two.at);
    await page.waitForFunction(() => window.oxnote.viewer().text_copy() === "two");
    assert.equal(await page.locator("#menu").count(), 0);
    assert.equal(await inputMode(page), "none", "no screen keyboard");
    for (let i = 1; i <= 4; i++) {
      await touch("touchMove", [at.two.at[0] + (at.three.at[0] - at.two.at[0]) * i / 4, at.two.at[1]]);
    }
    await selects(page, "two three");
    await touch("touchEnd");
    await page.waitForSelector("#menu");
    assert.deepEqual(await menu(page), ["Cut", "Copy", "Paste", "Select all"]);
    await selects(page, "two three");
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");
    await painted(page);
    assert.deepEqual([await typing(page), await tool(page)], [false, "hand"]);
    // a tap with the text tool asks for it
    await choose(page, "text");
    await touch("touchStart", at.one.at);
    await touch("touchEnd");
    await painted(page);
    assert.deepEqual([await typing(page), await inputMode(page)], [true, ""]);
  },

  async "text: where edits are refused it is selected and copied all the same"(page, tools) {
    const [x, y] = await typed(page, tools, ["one two three"]);
    const at = await words(page, x, y);
    const saved = () => page.evaluate(() => {
      window.oxnote.viewer().text_select_all();
      return window.oxnote.viewer().text_copy();
    });
    await pauses(page);
    await page.mouse.dblclick(...at.two.at);
    await selects(page, "two");
    await page.keyboard.type("x");
    await painted(page);
    assert.equal(await saved(), "one two three");
    await page.keyboard.press("Escape");
    await page.mouse.click(x, y + 200);
    assert.equal(await typing(page), false, "no new box");
    // a notebook that can only be read
    await tools.open(page, "testdata/onenote-rs/New Section Group");
    await choose(page, "hand");
    const word = await page.evaluate(() => {
      const v = window.oxnote.viewer();
      const r = document.getElementById("canvas").getBoundingClientRect();
      for (let y = 4; y < r.height; y += 8) {
        for (let x = 4; x < r.width; x += 8) {
          if (!v.text_pick(x * devicePixelRatio, y * devicePixelRatio, false)) continue;
          const text = v.text_copy();
          if (text?.trim()) return { text, at: [r.left + x, r.top + y] };
        }
      }
      return null;
    });
    const empty = await page.evaluate(() => {
      const v = window.oxnote.viewer();
      const r = document.getElementById("canvas").getBoundingClientRect();
      v.queue_text_key("Escape", 0, false);
      window.oxnote.setTool("text");
      for (let y = r.height - 30; y > 0; y -= 10) {
        for (let x = r.width - 30; x > 0; x -= 10) {
          const free = document.elementFromPoint(r.left + x, r.top + y)?.closest("#stage");
          if (free && !v.selects_at(x * devicePixelRatio, y * devicePixelRatio)) return [r.left + x, r.top + y];
        }
      }
      return null;
    });
    assert.ok(word, "there is typed text");
    await page.keyboard.press("Escape");
    await page.mouse.click(...word.at, { button: "right" });
    await page.waitForSelector("#menu");
    await selects(page, word.text);
    const off = await page.$$eval("#menu button", (els) => els.filter((el) => el.ariaDisabled === "true" || el.disabled)
      .map((el) => el.querySelector(".text").textContent));
    assert.deepEqual(off, ["Cut", "Paste"]);
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");
    // with the text tool: a press beside the text closes it, and a finger that is held there has the menu of the page
    await choose(page, "text");
    await apart(page);
    await page.mouse.click(...word.at);
    assert.equal(await typing(page), true);
    await page.mouse.click(...empty);
    await painted(page);
    assert.deepEqual([await typing(page), await held(page)], [false, false]);
    await fingersDraw(page);
    const touch = await touches(page);
    await touch("touchStart", empty);
    await page.waitForSelector("#menu", { timeout: 3000 });
    await touch("touchEnd");
    assert.ok(!(await menu(page)).includes("Cut"));
  },
};
