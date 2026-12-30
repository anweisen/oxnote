// The keys of the tools, the table of shortcuts. The contract files run through the page as the events
// of a browser; what is typed and pointed at with Playwright beside them goes the whole way. Run by overlays.js.
const assert = require("node:assert/strict");
const { contract } = require("./contract.js");
const { list, painted } = require("./shell.js");

const TOOLS = ["hand", "pen", "pencil", "highlighter", "eraser", "lasso", "text"];
const NAMES = { highlighter: "marker" };
const tool = (page) => page.evaluate(() => window.oxnote.viewer().tools() >> 8 & 255).then((i) => TOOLS[i]);
const shown = (page) => page.$$eval("#strip [aria-pressed=true]", (els) => els.map((el) => el.id).filter((id) => /^t-/.test(id)));
const choose = (page, name) => page.evaluate((name) => window.oxnote.setTool(name), NAMES[name] ?? name);
const middle = async (page, selector) => {
  const b = await page.locator(selector).first().boundingBox();
  return [b.x + b.width / 2, b.y + b.height / 2];
};
const editable = async (page, { pickFolder, notebook }) => {
  await pickFolder(page, notebook);
  // a row of the list that was reached with the arrow keys takes keys of its own
  await page.waitForFunction(() => !window.oxnote.viewer().opening() && !document.activeElement.blur());
};
// the events of a browser, at the times of the cases
const events = (page) => page.evaluate(() => {
  const stage = document.getElementById("stage");
  stage.setPointerCapture = () => {};
  const at = (e, ms) => (Object.defineProperty(e, "timeStamp", { value: ms }), e);
  window.key = (type, key, ms, mods = "", more = {}) => {
    const altgr = mods === "altgr";
    const e = at(new KeyboardEvent(type, { key: altgr ? "ł" : key, code: `Key${key.toUpperCase()}`, bubbles: true,
      cancelable: true, ctrlKey: altgr || mods === "ctrl", altKey: altgr || mods === "alt", shiftKey: mods === "shift",
      modifierAltGraph: altgr, ...more }), ms);
    (document.activeElement ?? document.body).dispatchEvent(e);
    return e.defaultPrevented;
  };
  window.point = (type, x, y, ms, pointerType = "pen") => {
    const r = stage.getBoundingClientRect();
    const up = type === "up";
    stage.dispatchEvent(at(new PointerEvent(`pointer${type}`, { pointerId: 9, pointerType, isPrimary: true, bubbles: true,
      cancelable: true, clientX: r.left + x, clientY: r.top + y, buttons: up ? 0 : 1, button: type === "move" ? -1 : 0,
      pressure: up ? 0 : 0.5 }), ms));
  };
  const v = window.oxnote.viewer();
  window.opsNow = () => v.changed_files().filter((f) => f.endsWith("jsonl"))
    .flatMap((f) => new TextDecoder().decode(v.file_bytes(f)).trim().split("\n"))
    .map((l) => JSON.parse(l)).flatMap((s) => [s, ...(s.more ?? [])]).map((s) => s.op);
});
exports.cases = {
  async "the keys of the tools do what the shared cases say"(page, tools) {
    await editable(page, tools);
    await events(page);
    const steps = contract("tool-keys");
    for (const [i, { name, start, events }] of steps.entries()) {
      await choose(page, start);
      const y = 100 + 18 * i;
      for (const e of events) {
        const before = await page.evaluate(() => window.opsNow().length);
        const ignored = await page.evaluate(([e, y]) => {
          const { key, point } = window;
          const run = (e) => {
            if (e.press) return key("keydown", e.press, e.t, e.mods);
            if (e.repeat) return key("keydown", e.repeat, e.t, "", { repeat: true });
            if (e.release) return key("keyup", e.release, e.t);
            if (e.choose) return document.getElementById(`t-${e.choose}`).click();
            if (e.focus) return window.dispatchEvent(new Event("blur"));
            if (e.text === "opens") return point("down", 640, y, e.t, "mouse"), point("up", 640, y, e.t + 1, "mouse");
            if (e.settings === "opens") {
              key("keydown", ",", e.t, "ctrl", { code: "Comma" });
              return document.getElementById("options").focus();
            }
            if (e.text || e.settings) return key("keydown", "Escape", e.t, "", { code: "Escape" });
            if (e.selects) return point("down", 520, y, e.t), point("up", 520, y, e.t + 1);
            if (e.drag === "begins") return point("down", 520, y, e.t), point("move", 620, y, e.t + 1);
            if (e.drag) return point("up", 620, y, e.t);
            if (e.stroke === "begins") return point("down", 500, y, e.t);
            return point("move", 540, y, e.t), point("up", 540, y, e.t);
          };
          // both within one frame
          if (e.at_once) return (window.first = e);
          if (window.first) run(window.first);
          window.first = null;
          return run(e);
        }, [e, y]);
        if (e.repeat) assert.ok(ignored, `nothing is typed, ${name}`);
        if (e.at_once) continue;
        await painted(page);
        const said = `${name}: ${JSON.stringify(e)}`;
        assert.equal(await tool(page), e.tool, said);
        const typing = await page.evaluate(() => window.oxnote.viewer().editing_text());
        if (e.text) assert.equal(typing, e.text === "opens", said);
        const ops = (await page.evaluate(() => window.opsNow())).slice(before);
        if (e.drew) assert.deepEqual(ops.flatMap((op) => op.strokes ?? []).map((s) => s.tool), [e.drew], said);
        if (e.undone) assert.deepEqual(ops.map((op) => op.type), ["remove_strokes"], said);
      }
      assert.equal(await page.evaluate(() => window.oxnote.viewer().editing_text()), false, name);
    }
  },

  async "every combination does what the shared cases say"(page) {
    const cases = contract("shortcuts");
    const got = await page.evaluate(async (cases) => {
      const { actionOf } = await import("./keys.js");
      return cases.map(({ place, held, key, code = "", types }) => {
        const on = (name) => held.includes(name);
        return actionOf(new KeyboardEvent("keydown", { key, code, ctrlKey: on("ctrl"), altKey: on("alt"),
          shiftKey: on("shift"), metaKey: on("meta"), modifierAltGraph: !!types }), place);
      });
    }, cases);
    assert.deepEqual(got.map((action, i) => [cases[i].name, action]), cases.map((c) => [c.name, c.web]));
  },

  async "a tool key taps and lends with a real keyboard, and nothing else takes the letter"(page, tools) {
    await editable(page, tools);
    await choose(page, "pen");
    await page.keyboard.press("e");
    assert.equal(await tool(page), "eraser");
    assert.deepEqual(await shown(page), ["t-eraser"]);
    await page.keyboard.down("h");
    await page.waitForTimeout(260);
    assert.equal(await tool(page), "highlighter");
    assert.ok(await page.locator("#pen-row button").count(), "its colours show");
    await page.keyboard.up("h");
    assert.equal(await tool(page), "eraser");
    assert.equal(await page.locator("#pen-row button").count(), 0);
    // the keys of the browser stay its own
    for (const keys of ["Control+l", "Control+t", "Control+p", "Alt+e"]) await page.keyboard.press(keys);
    assert.equal(await tool(page), "eraser");
    // in a dialog, in a field and while an input method composes they are letters
    await page.keyboard.press("Control+,");
    await page.focus("#options");
    await page.keyboard.press("p");
    assert.equal(await tool(page), "eraser");
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");
    await page.focus("#filter");
    await page.keyboard.type("pen");
    assert.deepEqual([await tool(page), await page.inputValue("#filter")], ["eraser", "pen"]);
    await page.fill("#filter", "");
    await page.evaluate(() => {
      document.activeElement.blur();
      document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "p", code: "KeyP", isComposing: true, bubbles: true }));
      document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Process", code: "KeyP", bubbles: true }));
    });
    assert.equal(await tool(page), "eraser");
  },

  async "a held tool goes when its release is not seen: lost focus, hidden page, Cmd"(page, tools) {
    await editable(page, tools);
    for (const lose of [
      () => window.dispatchEvent(new Event("blur")),
      () => document.dispatchEvent(new Event("visibilitychange")),
      () => window.dispatchEvent(new Event("pagehide")),
      () => document.body.dispatchEvent(new KeyboardEvent("keyup", { key: "Meta", code: "MetaLeft", bubbles: true })),
    ]) {
      await choose(page, "pencil");
      await page.keyboard.down("l");
      assert.equal(await tool(page), "lasso");
      await page.evaluate(`(${lose})()`);
      assert.equal(await tool(page), "pencil", String(lose));
      assert.deepEqual(await shown(page), ["t-pencil"]);
      await page.keyboard.up("l");
      await page.keyboard.down("Space");
      assert.equal(await page.evaluate(() => window.oxnote.viewer().tools() >> 16), 1);
      await page.evaluate(`(${lose})()`);
      assert.equal(await page.evaluate(() => window.oxnote.viewer().tools() >> 16), 0, String(lose));
      await page.keyboard.up("Space");
    }
    // Shift made another character of it before it was let go
    await page.evaluate(() => {
      const key = (type, key) => document.body.dispatchEvent(new KeyboardEvent(type, { key, code: "KeyL", bubbles: true }));
      key("keydown", "l");
      window.dispatchEvent(new Event("nothing"));
      setTimeout(() => key("keyup", "Ł"), 300);
    });
    assert.equal(await tool(page), "lasso");
    await page.waitForTimeout(400);
    assert.equal(await tool(page), "pencil");
  },

  async "the lent tool survives the change to another canvas and goes with its key"(page, tools) {
    await editable(page, tools);
    await choose(page, "pencil");
    await page.keyboard.down("e");
    await page.evaluate(() => window.oxnote.presenter.surface().getContext("webgl2")
      .getExtension("WEBGL_lose_context").loseContext());
    await page.waitForFunction(() => window.oxnote.presenter.stats().switches && window.oxnote.quiet(), null, { timeout: 40000 });
    assert.equal(await tool(page), "eraser");
    await page.keyboard.up("e");
    assert.equal(await tool(page), "pencil");
  },

  async "Space lends the hand to mouse and pen, and still presses the button that Tab reached"(page, tools) {
    await editable(page, tools);
    await choose(page, "pen");
    const [x, y] = await middle(page, "#canvas");
    const cdp = await page.context().newCDPSession(page);
    const view = () => page.evaluate(() => JSON.parse(window.oxnote.viewer().view_state()));
    const ops = () => page.evaluate(() => window.oxnote.viewer().op_count());
    const drag = async (pointerType) => {
      const send = (type, y, buttons) => cdp.send("Input.dispatchMouseEvent", { type, x, y, buttons, pointerType,
        button: "left", clickCount: 1, force: pointerType === "pen" ? 0.5 : 0 });
      await send("mousePressed", y, 1);
      for (const by of [20, 60, 120]) await send("mouseMoved", y - by, 1);
      await send("mouseReleased", y - 120, 0);
      await page.waitForTimeout(100);
    };
    const had = await ops();
    for (const pointerType of ["mouse", "pen"]) {
      const from = (await view()).y;
      await page.keyboard.down("Space");
      assert.equal(await page.evaluate(() => document.getElementById("stage").style.cursor), "grab");
      assert.equal(await tool(page), "pen", "the tool stays selected");
      await drag(pointerType);
      await page.keyboard.up("Space");
      assert.ok((await view()).y > from + 20, `${pointerType} pans`);
      assert.equal(await ops(), had, `${pointerType} draws nothing`);
    }
    // two, so that another undo has something to do
    await drag("mouse");
    await drag("mouse");
    assert.ok(await ops() > had + 1, "and draws again");
    // clicked, the button keeps the focus but not the key
    await page.click("#undo");
    const undone = await ops();
    await page.keyboard.press("Space");
    assert.equal(await ops(), undone);
    await page.click("#t-pencil");
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Space");
    assert.equal(await tool(page), "pen", "the button before it is pressed");
    // holding Space does not rebuild #pen-row DOM (blur #t-pen first so Space lends Hand instead of clicking the focused button)
    await page.evaluate(() => document.activeElement.blur());
    const kept = await page.evaluate(() => {
      const btn = document.querySelector("#pen-row button");
      const v = window.oxnote.viewer();
      let calls = 0;
      const orig = v.pen_row.bind(v);
      v.pen_row = (...a) => (calls++, orig(...a));
      window.__penRowCheck = () => {
        delete v.pen_row;
        return { connected: btn.isConnected, calls };
      };
      return !!btn;
    });
    assert.ok(kept, "pen row has buttons");
    await page.keyboard.down("Space");
    await page.keyboard.up("Space");
    assert.deepEqual(await page.evaluate(() => window.__penRowCheck()), { connected: true, calls: 0 },
      "Space does not rebuild #pen-row");
    // clicking a header <label role="button"> still yields Space to Hand, while Tab+Space clicks it
    await page.evaluate(() => {
      window.__labelClicks = 0;
      const label = document.getElementById("pick-files").parentElement;
      label.addEventListener("click", (e) => {
        if (!e.isTrusted) window.__labelClicks++;
        e.preventDefault();
      }, true);
      label.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
      label.focus();
    });
    await page.keyboard.down("Space");
    const lentOnLabel = await page.evaluate(() => window.oxnote.viewer().tools() >> 16);
    await page.keyboard.up("Space");
    assert.deepEqual([lentOnLabel, await page.evaluate(() => window.__labelClicks)], [1, 0],
      "clicked header label yields Space to Hand");
    await page.keyboard.press("Tab");
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Space");
    assert.equal(await page.evaluate(() => window.__labelClicks), 1, "Tab-focused header label clicks on Space");
  },

  async "Undo, Redo and FitWidth work in the page list and the sync panel; Backspace keeps selection"(page, tools) {
    await editable(page, tools);
    await choose(page, "pen");
    await tools.penStroke(page, 0.4, 0.4);
    await painted(page);
    const zoomed = () => page.evaluate(() => JSON.parse(window.oxnote.viewer().view_state()).zoom);
    const zoomIn = async () => {
      await page.mouse.move(...(await middle(page, "#canvas")));
      await page.keyboard.down("Control");
      await page.mouse.wheel(0, -240);
      await page.keyboard.up("Control");
      await painted(page);
    };
    const checkPlace = async (name) => {
      await page.keyboard.press("Control+z");
      await painted(page);
      assert.equal(await page.evaluate(() => window.oxnote.viewer().can_redo()), true, `${name}: undo`);
      await page.keyboard.press("Control+Shift+Z");
      await painted(page);
      assert.equal(await page.evaluate(() => window.oxnote.viewer().can_redo()), false, `${name}: redo`);
      await zoomIn();
      const before = await zoomed();
      await page.keyboard.press("Control+0");
      await painted(page);
      assert.ok(Math.abs((await zoomed()) - before) > 0.01, `${name}: fit width`);
    };
    // sync panel (<aside id="sync">)
    await page.click("#sync-button");
    await page.waitForSelector("#sync:not([hidden])");
    assert.equal(await page.evaluate(() => document.activeElement.id), "close-sync");
    await checkPlace("sync");
    await page.keyboard.press("e");
    assert.equal(await tool(page), "eraser", "sync: tool key works");
    await page.click("#close-sync");
    // page list (<nav id="pane">) after click and after keyboard navigation
    await page.locator("#tree .page").first().click();
    await checkPlace("pane-click");
    await page.keyboard.press("ArrowDown");
    await checkPlace("pane-key");
    // Backspace in #sync or #pane does not delete a canvas selection
    await choose(page, "pen");
    await events(page);
    await page.evaluate(() => {
      window.point("down", 300, 260, 1);
      window.point("move", 360, 260, 10);
      window.point("up", 360, 260, 20);
    });
    await painted(page);
    await choose(page, "lasso");
    const selected = await page.evaluate(() => {
      window.point("down", 330, 260, 30);
      window.point("up", 330, 260, 40);
      return window.oxnote.viewer().has_selection();
    });
    assert.ok(selected, "stroke selected");
    await page.click("#sync-button");
    await page.keyboard.press("Backspace");
    await painted(page);
    assert.equal(await page.evaluate(() => window.oxnote.viewer().has_selection()), true, "sync: Backspace keeps selection");
    await page.click("#close-sync");
    await page.locator("#tree .page").first().click();
    await page.keyboard.press("Backspace");
    await painted(page);
    assert.equal(await page.evaluate(() => window.oxnote.viewer().has_selection()), true, "pane: Backspace keeps selection");
  },

  async "letters after a click on a page are for the tools, with the arrow keys they look for a page"(page, tools) {
    await editable(page, tools);
    await list(page, [{ id: "s", label: "S", depth: 0, page: null, kind: "section" },
      ...["Alpha", "Pasta", "Lemma"].map((label, i) => ({ id: label, label, depth: 1, page: i }))], { mark: 0 });
    const current = () => page.evaluate(() => document.activeElement.textContent);
    await page.locator("#tree .page", { hasText: "Alpha" }).click();
    await page.keyboard.press("l");
    assert.deepEqual([await tool(page), await current()], ["lasso", "Alpha"]);
    await page.keyboard.press("ArrowDown");
    assert.equal(await current(), "Pasta");
    await page.keyboard.press("l");
    assert.deepEqual([await tool(page), await current()], ["lasso", "Lemma"]);
    // ArrowLeft/ArrowRight fold/unfold in place without moving focus, yet still activate keyboard navigation
    await choose(page, "pen");
    await page.locator("#tree .section", { hasText: "S" }).click();
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("ArrowRight");
    await page.keyboard.press("l");
    assert.deepEqual([await tool(page), await current()], ["pen", "Lemma"], "fold/unfold activates letter search");
  },
};
