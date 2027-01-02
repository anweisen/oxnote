// The keys of the tools, the table of shortcuts and the tooltips. The contract files run through the page as the events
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
  // the right button on text that is typed there first; the menu that it opens is closed again
  window.pick = async () => {
    const r = stage.getBoundingClientRect();
    const at = { clientX: r.left + 806, clientY: r.top + 48, button: 2, bubbles: true, cancelable: true };
    stage.dispatchEvent(new PointerEvent("pointerdown", { ...at, pointerId: 1, pointerType: "mouse", buttons: 2 }));
    stage.dispatchEvent(new PointerEvent("pointerup", { ...at, pointerId: 1, pointerType: "mouse" }));
    await new Promise((done) => setTimeout(done, 50));
    (await import("./menu.js")).closeMenu();
  };
  window.opsNow = () => v.changed_files().filter((f) => f.endsWith("jsonl"))
    .flatMap((f) => new TextDecoder().decode(v.file_bytes(f)).trim().split("\n"))
    .map((l) => JSON.parse(l)).flatMap((s) => [s, ...(s.more ?? [])]).map((s) => s.op);
});
const tooltip = (page) => page.evaluate(() => {
  const el = document.querySelector("#tooltip:not([hidden])");
  if (!el) return null;
  return { name: el.firstElementChild.textContent, keys: [...el.querySelectorAll("kbd")].map((k) => k.textContent),
    box: el.getBoundingClientRect().toJSON() };
});
// rests on a control until its tooltip is there
const point = async (page, selector) => {
  await page.mouse.move(...(await middle(page, selector)));
  await page.waitForSelector("#tooltip:not([hidden])", { state: "attached" });
  return tooltip(page);
};
// waits until the tooltip has this name
const named = (page, name) => page.waitForFunction((name) =>
  document.querySelector("#tooltip:not([hidden])")?.firstElementChild.textContent === name, name, { timeout: 10000 });
const away = async (page) => {
  await page.mouse.move(...(await middle(page, "#canvas")));
  await page.waitForTimeout(350);
};
const language = (page, tag) => page.evaluate((tag) => window.oxLang.change(tag), tag);

exports.cases = {
  async "the keys of the tools do what the shared cases say"(page, tools) {
    await editable(page, tools);
    await events(page);
    const steps = contract("tool-keys");
    await choose(page, "text");
    await page.evaluate(() => (window.point("down", 800, 40, 0, "mouse"), window.point("up", 800, 40, 1, "mouse")));
    await page.keyboard.type("typed");
    await page.keyboard.press("Escape");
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
            if (e.text === "picked") return window.pick();
            if (e.settings === "opens") {
              key("keydown", ",", e.t, "ctrl", { code: "Comma" });
              return document.getElementById("options").focus();
            }
            if (e.text || e.settings) return key("keydown", "Escape", e.t, "", { code: "Escape" });
            if (e.selects) return point("down", 520, y, e.t), point("up", 520, y, e.t + 1);
            if (e.drag === "begins") return point("down", 520, y, e.t), point("move", 620, y, e.t + 1);
            if (e.drag) return point("up", 620, y, e.t);
            if (e.on_text) return point("down", 806, 46, e.t);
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
        if (e.text) assert.equal(typing, e.text !== "closes", said);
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
    const key = (type, key) => page.evaluate(([type, key]) => void document.body.dispatchEvent(
      new KeyboardEvent(type, { key, code: "KeyL", bubbles: true })), [type, key]);
    await key("keydown", "l");
    assert.equal(await tool(page), "lasso");
    // longer than a tap
    await page.waitForTimeout(300);
    await key("keyup", "Ł");
    assert.equal(await tool(page), "pencil");
  },

  async "the lent tool survives the change to another canvas and goes with its key"(page, tools) {
    await editable(page, tools);
    await choose(page, "pencil");
    await page.keyboard.down("e");
    await page.evaluate(() => window.oxnote.presenter.surface().getContext("webgl2")
      .getExtension("WEBGL_lose_context").loseContext());
    // on a busy machine the first tries are given up after 5, 10 and 20 seconds
    await page.waitForFunction(() => window.oxnote.presenter.stats().switches && window.oxnote.quiet(), null, { timeout: 90000 });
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
    await page.focus("#sync-button");
    await page.keyboard.press("Enter");
    await page.waitForSelector("#menu");
    await page.keyboard.press("End");
    await page.keyboard.press("Enter");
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
    await page.focus("#sync-button");
    for (const key of ["Enter", "End", "Enter"]) await page.keyboard.press(key);
    await page.waitForSelector("#sync:not([hidden])");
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

  async "the page of shortcuts has the groups of the table, and is searched in both languages"(page) {
    await page.click("#settings-button");
    await page.click('[data-category="shortcuts"]');
    const rows = () => page.$$eval("#shortcuts > :not([hidden])", (els) => els.map((el) => el.matches(".setting")
      ? [el.querySelector("h4").textContent, el.querySelector(".keys").textContent] : el.textContent));
    const all = await rows();
    assert.deepEqual(all.slice(0, 4), ["Tools", "Tap to switch, hold to use a tool briefly.", ["Pen", "P"], ["Pencil", "N"]]);
    assert.deepEqual(all.slice(8, 11), [["Hand", "Space"], "General", ["New page", "CtrlAltN"]]);
    assert.deepEqual(all.find((r) => /Bold/.test(r[0]))[1], "CtrlBorCtrlI");
    await language(page, "de");
    assert.deepEqual((await rows()).slice(0, 3),
      ["Werkzeuge", "Tippen wechselt das Werkzeug, Halten verwendet es nur kurz.", ["Stift", "P"]]);
    for (const [words, name] of [["eraser", "Radierer"], ["radierer", "Radierer"], ["ctrl z", "Rückgängig"], ["strg z", "Rückgängig"]]) {
      await page.fill("#setting-search", words);
      assert.ok((await rows()).some((r) => r[0] === name), `${words}: ${JSON.stringify(await rows())}`);
    }
    await page.fill("#setting-search", "eraser");
    assert.ok(!(await rows()).includes("Allgemein"), "no heading without a row");
  },

  async "a tooltip names the control with its keys, looks like the desktop's and is in nobody's way"(page, tools) {
    await editable(page, tools);
    await away(page);
    const started = Date.now();
    const pen = await point(page, "#t-pen");
    assert.ok(Date.now() - started >= 450, `after half a second (${Date.now() - started} ms)`);
    assert.deepEqual([pen.name, pen.keys], ["Pen", ["P"]]);
    const button = await page.locator("#t-pen").boundingBox();
    assert.ok(Math.abs(pen.box.top - (button.y + button.height + 6)) < 1, "6 px below");
    assert.ok(Math.abs(pen.box.left + pen.box.width / 2 - (button.x + button.width / 2)) < 1, "centred");
    // the next one shows at once
    await page.mouse.move(...(await middle(page, "#t-eraser")));
    assert.equal((await tooltip(page)).name, "Eraser");
    const look = (selector) => page.locator(selector).first().evaluate((el) => {
      const s = getComputedStyle(el);
      return [s.height, s.minWidth, s.paddingLeft, s.fontSize, s.borderRadius, s.borderTopColor, s.backgroundColor, s.color];
    });
    const cap = await look("#tooltip kbd");
    assert.deepEqual(cap.slice(0, 5), ["20px", "20px", "6px", "12px", "4px"]);
    assert.equal(await page.locator("#tooltip").evaluate((el) => getComputedStyle(el).pointerEvents), "none");
    // a press puts it away, it comes back only with the pointer
    await page.mouse.down();
    assert.equal(await tooltip(page), null);
    await page.mouse.up();
    await page.waitForTimeout(700);
    assert.equal(await tooltip(page), null);
    assert.equal(await tool(page), "eraser", "and the control gets it");
    // also after a key, and with a dialog that opens under the pointer and closes again
    await point(page, "#t-lasso");
    const lassoAt = await middle(page, "#t-lasso");
    await page.keyboard.press("Control+,");
    await page.waitForSelector("#settings[open]");
    // hover leaves #t-lasso while #settings is over it, then comes back under the still pointer on Escape
    await page.evaluate(([x, y]) => {
      document.getElementById("settings").dispatchEvent(new PointerEvent("pointerover", {
        pointerId: 1, pointerType: "mouse", clientX: x, clientY: y, bubbles: true,
      }));
    }, lassoAt);
    assert.equal(await tooltip(page), null);
    await page.keyboard.press("Escape");
    await page.evaluate(([x, y]) => {
      document.getElementById("t-lasso").dispatchEvent(new PointerEvent("pointerover", {
        pointerId: 1, pointerType: "mouse", clientX: x, clientY: y, bubbles: true,
      }));
      // a synthetic zero-movement pointermove must not defeat the still-pointer guard
      document.getElementById("t-lasso").dispatchEvent(new PointerEvent("pointermove", {
        pointerId: 1, pointerType: "mouse", clientX: x, clientY: y, bubbles: true,
      }));
    }, lassoAt);
    await page.waitForTimeout(700);
    assert.equal(await tooltip(page), null, "the pointer did not move");
    // skewed e.timeStamp on pointerover still shows the tooltip (uses consistent clock)
    await away(page);
    await page.evaluate(([x, y]) => {
      const e = new PointerEvent("pointerover", { pointerId: 1, pointerType: "mouse", clientX: x, clientY: y, bubbles: true });
      Object.defineProperty(e, "timeStamp", { value: performance.now() + 50 });
      document.getElementById("t-pen").dispatchEvent(e);
    }, await middle(page, "#t-pen"));
    await named(page, "Pen");
    await page.click("#canvas", { button: "right" });
    assert.deepEqual(await look("#menu kbd"), cap, "the same key cap in the menu");
    await page.keyboard.press("Escape");
    await page.keyboard.press("Control+,");
    await page.click('[data-category="shortcuts"]');
    assert.deepEqual(await look("#shortcuts kbd"), cap, "and in the settings");
    const close = await point(page, "#close-settings");
    assert.equal(close.name, "Close settings");
    assert.equal(await page.evaluate(() => document.getElementById("tooltip").matches(":not([hidden])")), true,
      "tooltip is open in top layer");
    const overlap = await page.evaluate((tip) => {
      const dlg = document.getElementById("settings").getBoundingClientRect();
      const x = Math.max(tip.left, dlg.left);
      const y = Math.max(tip.top, dlg.top);
      const right = Math.min(tip.right, dlg.right);
      const bottom = Math.min(tip.bottom, dlg.bottom);
      return { x, y, width: right - x, height: bottom - y };
    }, close.box);
    assert.ok(overlap.width > 10 && overlap.height > 10, `tooltip overlaps settings (${JSON.stringify(overlap)})`);
    const withTip = await page.screenshot({ clip: overlap });
    await page.mouse.move(4, 4);
    await page.waitForFunction(() => !document.querySelector("#tooltip:not([hidden])"));
    assert.equal(await page.evaluate(() => document.getElementById("settings").open), true, "settings still open");
    const withoutTip = await page.screenshot({ clip: overlap });
    assert.ok(!withTip.equals(withoutTip), "tooltip pixels are visible above the open settings dialog");
    assert.ok(close.box.right <= (await page.viewportSize()).width - 4, "inside the window");
  },

  async "a tooltip stays beside the toolbar at each side, and inside the window"(page, tools) {
    await editable(page, tools);
    for (const [dock, gap] of [["left", (t, b) => t.left - (b.x + b.width)], ["right", (t, b) => b.x - t.right]]) {
      await page.evaluate((dock) => (document.documentElement.dataset.dock = dock), dock);
      await away(page);
      const t = await point(page, "#t-lasso");
      assert.ok(Math.abs(gap(t.box, await page.locator("#t-lasso").boundingBox()) - 6) < 1, dock);
    }
    await page.evaluate(() => (document.documentElement.dataset.dock = "top"));
    const { width, height } = page.viewportSize();
    for (const selector of ["#navigation", "#settings-button", "#t-hand", "#fit"]) {
      await away(page);
      const { box } = await point(page, selector);
      assert.ok(box.left >= 4 && box.top >= 4 && box.right <= width - 4 && box.bottom <= height - 4, selector);
    }
  },

  async "what is cut off can be read, what is not says nothing twice"(page, tools) {
    await editable(page, tools);
    const long = "A name that is far too long for a list of this width, and longer than that";
    await list(page, [{ id: "s", label: "S", depth: 0, page: null, kind: "section" },
      { id: "a", label: "Short", depth: 1, page: 0 }, { id: "b", label: long, depth: 1, page: 1 }], { mark: 0 });
    await away(page);
    await page.mouse.move(...(await middle(page, '#tree .page:has-text("Short") .label')));
    await page.waitForTimeout(700);
    assert.equal(await tooltip(page), null);
    // child-to-child pointerover inside one row does not repeatedly force layout
    const layoutReads = await page.evaluate(() => {
      const row = [...document.querySelectorAll("#tree .page")].find((el) => el.textContent.includes("Short"));
      const origQsa = Element.prototype.querySelectorAll;
      const origStyle = window.getComputedStyle;
      let calls = 0;
      Element.prototype.querySelectorAll = function (...a) {
        calls++;
        return origQsa.apply(this, a);
      };
      window.getComputedStyle = (...a) => (calls++, origStyle(...a));
      for (const child of [row.firstElementChild, row.querySelector(".label"), row]) {
        child.dispatchEvent(new PointerEvent("pointerover", { pointerId: 1, pointerType: "mouse", bubbles: true }));
      }
      Element.prototype.querySelectorAll = origQsa;
      window.getComputedStyle = origStyle;
      return calls;
    });
    assert.equal(layoutReads, 0, "same-row child pointerover does not re-check overflow");
    // filtering shows the section / page path tooltip even when the page name is short
    await page.fill("#filter", "Short");
    await page.waitForTimeout(50);
    await away(page);
    const filtered = await point(page, '#tree .page:has-text("Short")');
    assert.equal(filtered.name, "S / Short");
    await page.fill("#filter", "");
    await page.waitForTimeout(50);
    await away(page);
    const cut = await point(page, '#tree .page:has-text("far too long") .label');
    assert.equal(cut.name, long);
    assert.ok(cut.box.width <= 320);
    // the wheel moves the list away under it
    await page.mouse.wheel(0, 10);
    await page.waitForFunction(() => !document.querySelector("#tooltip:not([hidden])"));
    assert.deepEqual(await page.$$eval("[title]", (els) => els.map((el) => el.outerHTML)), [], "the browser shows none");
    // names of controls do not depend on them
    const nameless = await page.$$eval("button, [role=button]", (els) => els.filter((el) =>
      !el.closest('dialog:not([open]), #failed') && !el.textContent.trim() && !el.getAttribute("aria-label")).map((el) => el.id || el.outerHTML));
    assert.deepEqual(nameless, []);
  },

  async "cut-off titles in list, notebook and title bar show verbatim on hover and in touch menus"(page, tools) {
    await editable(page, tools);
    const longPage = "a".repeat(200);
    const longSec = "section ".repeat(25).trim();
    const longBook = "notebook ".repeat(20).trim();
    await list(page, [
      { id: "s", label: longSec, depth: 0, page: null, kind: "section" },
      { id: "a", label: "short", depth: 1, page: 0 },
      { id: "b", label: longPage, depth: 1, page: 1 },
    ], { mark: 1, name: longBook });
    await page.setViewportSize({ width: 700, height: 800 });
    await page.waitForTimeout(50);

    // hover on cut-off page, section, notebook and title bar shows verbatim full text
    for (const [selector, want] of [
      [`#tree .page:has-text("${longPage.slice(0, 12)}") .label`, longPage],
      ["#tree .section .label", `${longSec}, section`],
      ["#notebook .label", longBook],
      ["#identity", longPage],
    ]) {
      await away(page);
      assert.equal((await point(page, selector)).name, want, selector);
    }

    // short row shows no tooltip
    await away(page);
    await page.mouse.move(...(await middle(page, '#tree .page:has-text("short") .label')));
    await page.waitForTimeout(550);
    assert.equal(await tooltip(page), null);

    // touch long press opens the menu with the full title at top and no second tooltip
    const cdp = await page.context().newCDPSession(page);
    for (const [selector, want] of [
      [`#tree .page:has-text("${longPage.slice(0, 12)}") .label`, `${longSec} / ${longPage}`],
      ["#notebook .label", longBook],
      ["#identity", longPage],
    ]) {
      const [x, y] = await middle(page, selector);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y }] });
      await page.waitForSelector("#menu .name");
      assert.equal(await page.textContent("#menu .name"), want, selector);
      assert.equal(await tooltip(page), null, "no tooltip alongside menu: " + selector);
      await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await page.keyboard.press("Escape");
      await page.waitForSelector("#menu", { state: "detached" });
    }
    await page.setViewportSize({ width: 1280, height: 800 });
  },

  async "a tooltip follows the language while it shows, with a comma in the width"(page, tools) {
    await editable(page, tools);
    await choose(page, "pen");
    await point(page, "#t-eraser");
    await language(page, "de");
    await page.waitForTimeout(50);
    assert.equal((await tooltip(page)).name, "Radierer");
    await language(page, "en");
    await away(page);
    const at = await middle(page, "#pen-row .width >> nth=1");
    assert.equal((await point(page, "#pen-row .width >> nth=1")).name, "0.35 mm");
    await language(page, "de");
    await page.waitForTimeout(50);
    // the row was built anew under the pointer, and words of another length moved it
    const under = await page.evaluate(([x, y]) => document.elementFromPoint(x, y).closest("button").ariaLabel, at);
    assert.match(under, /^0,\d+ mm$/);
    assert.equal((await tooltip(page)).name, under);
    assert.deepEqual(await page.$$eval("#pen-row .width", (els) => els.map((el) => el.getAttribute("aria-label"))),
      ["0,25 mm", "0,35 mm", "0,5 mm", "0,7 mm", "1 mm"]);
    assert.match(await page.textContent(".sample"), /^\d(,\d+)? mm$/);
    // names of colours begin like sentences
    assert.match((await point(page, "#pen-row .color")).name, /^\p{Lu}/u);
    // #insert keeps its accessible description in both languages
    assert.equal(await page.getAttribute("#insert", "aria-description"), "Bilder oder PDF-Dateien einfügen");
    await language(page, "en");
    assert.equal(await page.getAttribute("#insert", "aria-description"), "Insert images or PDFs");
  },

  async "a finger shows no tooltip, and the events of a pen on the page ask nothing"(page, tools) {
    await editable(page, tools);
    await choose(page, "pen");
    await away(page);
    const cdp = await page.context().newCDPSession(page);
    const [x, y] = await middle(page, "#t-lasso");
    await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y }] });
    await page.waitForTimeout(700);
    assert.equal(await tooltip(page), null);
    await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await events(page);
    const calls = await page.evaluate(async () => {
      const { Tooltips } = await import("./pkg/oxnote_web.js");
      let calls = 0;
      const undo = ["over", "left", "due", "dismiss"].map((name) => {
        const f = Tooltips.prototype[name];
        Tooltips.prototype[name] = function (...a) {
          calls++;
          return f.apply(this, a);
        };
        return () => (Tooltips.prototype[name] = f);
      });
      window.point("down", 300, 300, 1);
      for (let i = 0; i < 50; i++) window.point("move", 300 + i, 300, 2 + i);
      window.point("up", 350, 300, 60);
      undo.forEach((f) => f());
      return calls;
    });
    assert.equal(calls, 0);
    // some browsers tell of the finger before it counts as pressed; a pen in the air is like a mouse
    const over = async (pointerType) => {
      await page.evaluate((pointerType) => {
        const e = (type, to) => to.dispatchEvent(new PointerEvent(type, { pointerId: 9, pointerType, bubbles: true }));
        e("pointerover", document.getElementById("canvas"));
        e("pointermove", document.getElementById("canvas"));
        e("pointerover", document.getElementById("t-lasso"));
      }, pointerType);
    };
    await over("touch");
    await page.waitForTimeout(700);
    assert.equal(await tooltip(page), null);
    await over("pen");
    await named(page, "Lasso");
  },

  async "sync icon and touch switch show our tooltip in both languages"(page, tools) {
    await editable(page, tools);
    await away(page);
    assert.equal((await point(page, "#sync-button")).name, "Sync: Up to date");
    assert.equal((await point(page, "#touch")).name, "Finger draws (auto)");
    // Switch to German
    await language(page, "de");
    await away(page);
    assert.equal((await point(page, "#sync-button")).name, "Synchronisierung: Alles aktuell");
    assert.equal((await point(page, "#touch")).name, "Finger zeichnet (Auto)");
    await language(page, "en");
  },
};
