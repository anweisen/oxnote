// What lies over the page: the settings, the menus, the notices and the scroll bars, and what they keep from the page.
const assert = require("node:assert/strict");
const pointers = require("./contacts.js");
const { contract } = require("./contract.js");
const keys = require("./keys.js");
const { focused, list, ops, painted, runCases } = require("./shell.js");
const text = require("./text.js");

const box = (page, selector) => page.locator(selector).boundingBox();
const middle = async (page, selector) => {
  const b = await box(page, selector);
  return [b.x + b.width / 2, b.y + b.height / 2];
};
const settingsOpen = (page) => page.evaluate(() => document.getElementById("settings").open);
const labels = (page) => page.$$eval("#menu .text", (els) => els.map((el) => el.textContent));
const say = (page, text, options) => page.evaluate(async ([text, options]) => {
  (await import("./notices.js")).notice(text, options);
}, [text, options]);
const drag = async (page, from, to) => {
  await page.mouse.move(...from);
  await page.mouse.down();
  await page.mouse.move(...to, { steps: 5 });
  await page.mouse.up();
};
// one after the other: the browser has one clipboard for all
let clipboard = Promise.resolve();
const withClipboard = (body) => (page, tools) => {
  const run = clipboard.then(async () => {
    await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
    await body(page, tools);
  });
  clipboard = run.catch(() => {});
  return run;
};
const view = (page) => page.evaluate(() => JSON.parse(window.oxnote.viewer().view_extent()).view);
// the scroll bars that are seen
const bars = (page) => page.$$eval("#over .bar.on", (els) => els.map((el) => el.className.match(/down|across/)[0]));
const touches = async (page) => {
  const cdp = await page.context().newCDPSession(page);
  return (type, ...points) => cdp.send("Input.dispatchTouchEvent",
    { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
};
// time as the page has it: a timer of its own that began before is through, however slow the machine is
const passes = (page, ms) => page.evaluate((ms) => new Promise((done) => setTimeout(done, ms)), ms);
// a notebook whose page is longer than the window, with a stroke far down
const long = async (page, { pickFolder, notebook }) => {
  await pickFolder(page, notebook);
  await page.evaluate(() => window.oxnote.setTool("pen"));
};
// `send` for events on the page, `strokes` for how many were written, `begun` for where strokes began
const pointer = (page) => page.evaluate(() => {
  const [stage, v] = [document.getElementById("stage"), window.oxnote.viewer()];
  stage.setPointerCapture = () => {};
  const r = stage.getBoundingClientRect();
  // `at`: the time of the event
  window.send = (type, id, pointerType, x, y, { at, ...extra } = {}) => {
    const e = new PointerEvent(`pointer${type}`, { pointerId: id, pointerType, clientX: r.left + x, clientY: r.top + y,
      isPrimary: true, buttons: type === "up" ? 0 : 1, button: type === "move" ? -1 : 0, bubbles: true,
      pressure: type === "up" ? 0 : 0.5, cancelable: true, ...extra });
    e.getCoalescedEvents = () => [e];
    if (at !== undefined) Object.defineProperty(e, "timeStamp", { value: at });
    stage.dispatchEvent(e);
  };
  window.strokes = () => v.changed_files().filter((f) => f.endsWith("jsonl"))
    .flatMap((f) => new TextDecoder().decode(v.file_bytes(f)).trim().split("\n"))
    .map((l) => JSON.parse(l)).flatMap((s) => [s, ...(s.more ?? [])]).map((s) => s.op)
    .filter((op) => op.type === "add_strokes").flatMap((op) => op.strokes).length;
  window.begun = [];
  for (const [name, x] of [["pointer_down", 2], ["pointer_on", 3]]) {
    const f = v[name].bind(v);
    v[name] = (...a) => (window.begun.push(Math.round(a[x] / devicePixelRatio)), f(...a));
  }
});
const wheel = async (page, by = 200) => {
  await page.mouse.move(...(await middle(page, "#canvas")));
  await page.mouse.wheel(0, by);
};

const cases = {
  async "Settings closes on a press on the backdrop, only if it began and ended there"(page) {
    await page.click("#settings-button");
    const { x, y, width } = await box(page, "#settings");
    const [inside, out] = [[x + width / 2, y + 20], [x - 20, y + 60]];
    await drag(page, inside, out);
    assert.ok(await settingsOpen(page), "from inside to the backdrop");
    await drag(page, out, inside);
    assert.ok(await settingsOpen(page), "from the backdrop to inside");
    await page.mouse.move(...out);
    await page.mouse.down({ button: "right" });
    await page.mouse.up({ button: "right" });
    assert.ok(await settingsOpen(page), "the right button");
    await page.locator("#setting-search").fill("theme");
    const text = await box(page, "#setting-search");
    await drag(page, [text.x + 60, text.y + 10], [x - 30, text.y + 10]);
    assert.ok(await settingsOpen(page), "selecting text past the edge");
    await page.mouse.click(...out);
    assert.equal(await settingsOpen(page), false);
  },

  async "the press that closes Settings does not reach the page"(page, tools) {
    await long(page, tools);
    const before = await ops(page);
    await page.click("#settings-button");
    const b = await box(page, "#settings");
    const beside = b.x + b.width + 40;
    await drag(page, [beside, 400], [beside + 40, 440]);
    assert.equal(await settingsOpen(page), false);
    await page.waitForTimeout(200);
    assert.equal(await ops(page), before);
    await drag(page, [beside, 400], [beside + 40, 440]);
    await page.waitForTimeout(200);
    assert.ok((await ops(page)) > before, "the next one writes");
  },

  async "Escape clears the search of Settings, then closes it; the focus goes back"(page) {
    await page.locator("#settings-button").focus();
    await page.keyboard.press("Enter");
    assert.equal((await focused(page)).id, "setting-search");
    await page.keyboard.type("pressure");
    await page.keyboard.press("Escape");
    assert.ok(await settingsOpen(page));
    assert.equal(await page.inputValue("#setting-search"), "");
    await page.keyboard.press("Escape");
    assert.equal(await settingsOpen(page), false);
    assert.equal((await focused(page)).id, "settings-button");
    // from within a control too, and by its shortcut from anywhere
    await page.locator("#filter").focus();
    await page.keyboard.press("Control+,");
    await page.click('[data-category="writing"]');
    await page.locator('[name="dock"]:checked').focus();
    await page.keyboard.press("Escape");
    assert.equal(await settingsOpen(page), false);
    assert.equal((await focused(page)).id, "filter");
  },

  async "Tab stays inside Settings, and keys do not reach the page"(page, tools) {
    await long(page, tools);
    await tools.penStroke(page, 0.4, 0.4);
    const before = await ops(page);
    await page.click("#settings-button");
    for (let i = 0; i < 14; i++) {
      await page.keyboard.press("Tab");
      const inside = await page.evaluate(() => document.querySelector("#settings :focus") !== null);
      assert.ok(inside, `Tab ${i + 1}`);
    }
    const names = [];
    for (let i = 0; i < 14; i++) {
      await page.keyboard.press("Shift+Tab");
      names.push(await page.evaluate(() => document.querySelector("#settings :focus")?.outerHTML.slice(0, 60)));
    }
    assert.ok(names.every(Boolean) && new Set(names).size > 4, `backwards: ${names}`);
    await page.locator("#close-settings").focus();
    await page.keyboard.press("Control+Alt+n");
    await page.keyboard.press("p");
    await page.keyboard.press("Delete");
    assert.equal(await ops(page), before);
    // undo is a key of the window, from a choice as well, but not from a field with an undo of its own
    await page.locator("#setting-search").focus();
    await page.keyboard.press("Control+z");
    assert.equal(await ops(page), before);
    await page.locator('#options input[type="radio"]:checked').first().focus();
    await page.keyboard.press("Control+z");
    await page.waitForFunction((n) => window.oxnote.viewer().op_count() === n, before + 1);
    assert.ok(await settingsOpen(page));
  },

  async "the search finds settings in every category, and the last category is kept"(page) {
    await page.click("#settings-button");
    await page.click('[data-category="writing"]');
    const rows = () => page.$$eval("#options .setting", (els) => els.filter((el) => el.checkVisibility())
      .map((el) => el.querySelector("h3, h4").textContent));
    assert.deepEqual(await rows(), ["Tool bar position", "Touch", "Pen pressure"]);
    await page.fill("#setting-search", "colour");
    assert.deepEqual(await rows(), ["Theme"]);
    await page.fill("#setting-search", "left-handed");
    assert.deepEqual(await rows(), ["Tool bar position"]);
    await page.fill("#setting-search", "ctrl undo");
    assert.deepEqual(await rows(), ["Undo"]);
    await page.fill("#setting-search", "xyz");
    assert.equal(await page.textContent("#no-setting"), 'No setting matches "xyz".');
    await page.keyboard.press("Escape");
    assert.equal((await rows()).length, 3);
    await page.click("#close-settings");
    await page.click("#settings-button");
    assert.equal(await page.locator('#categories [aria-current="true"]').textContent(), "Writing");
    assert.equal((await rows()).length, 3);
  },

  async "the search of Settings is the first entry of the categories"(page) {
    await page.click("#settings-button");
    // however slow the machine is: opened, and nothing on its way to another place or colour
    const still = () => page.waitForFunction(() => document.getElementById("settings").open &&
      document.getAnimations().every((a) => a.playState !== "running" || a.effect.getComputedTiming().endTime === Infinity));
    await still();
    const look = () => page.evaluate(() => {
      const at = (el) => el.getBoundingClientRect();
      const text = (el) => {
        const style = getComputedStyle(el);
        const left = at(el).left + parseFloat(style.paddingLeft);
        return el.matches("input") ? left : at(el.querySelector("svg")).right + parseFloat(style.columnGap);
      };
      const facts = (el, icon) => ({ left: at(el).left, height: at(el).height, right: at(el).right,
        icon: [at(icon).left, at(icon).width], text: text(el), font: getComputedStyle(el).font,
        back: getComputedStyle(el).backgroundColor, line: getComputedStyle(el).boxShadow });
      const input = document.getElementById("setting-search");
      const button = document.querySelector('[data-category="writing"]');
      return [facts(input, input.parentElement.querySelector("svg")), facts(button, button.querySelector("svg"))];
    });
    const [search, category] = await look();
    assert.deepEqual(search, category);
    await page.hover("#setting-search");
    await page.evaluate(() => document.getElementById("setting-search").getAnimations().forEach((a) => a.finish()));
    const [{ back }] = await look();
    await page.hover('[data-category="writing"]');
    await page.evaluate(() => document.querySelector('[data-category="writing"]').getAnimations().forEach((a) => a.finish()));
    assert.equal(back, (await look())[1].back, "hovered alike");
    assert.notEqual(back, category.back);
    const [field, close, path, first, options] = await Promise.all(["#setting-search", "#close-settings",
      "#settings-path", "#categories > :first-child", "#options"].map((s) => box(page, s)));
    const mid = (b) => b.y + b.height / 2;
    assert.ok(Math.abs(mid(field) - mid(close)) < 1 && Math.abs(mid(field) - mid(path)) < 1, "one line");
    assert.ok(first.y >= field.y + field.height && path.x > field.x + field.width && options.y > close.y);
    const where = () => page.innerText("#settings-path").then((s) => s.replace(/\s+/g, " ").trim());
    assert.equal(await where(), "Settings / Appearance");
    await page.click('[data-category="about"]');
    assert.equal(await where(), "Settings / About");
    const hint = page.locator("#settings .field kbd");
    assert.ok(await hint.isVisible() && await page.isHidden("#clear-search"));
    await page.fill("#setting-search", "theme");
    assert.equal(await where(), "Settings / Search results");
    assert.ok(await hint.isHidden() && await page.isVisible("#clear-search"));
    await page.click("#clear-search");
    assert.equal(await where(), "Settings / About");
    assert.equal((await focused(page)).id, "setting-search");
  },

  async "/ goes to the search from anywhere in Settings, and is a letter in it"(page) {
    await page.click("#settings-button");
    assert.equal((await focused(page)).id, "setting-search");
    await page.keyboard.press("/");
    assert.equal(await page.inputValue("#setting-search"), "", "/ in empty search does nothing");
    await page.click('[data-category="writing"]');
    for (const from of ['[name="dock"]:checked', "#close-settings", 'button[data-category="about"]', "#options"]) {
      await page.locator(from).focus();
      await page.keyboard.press("/");
      assert.equal((await focused(page)).id, "setting-search", from);
      assert.equal(await page.inputValue("#setting-search"), "", from);
    }
    await page.keyboard.type("a/b");
    assert.equal(await page.inputValue("#setting-search"), "a/b");
    await page.keyboard.press("Escape");
    await page.keyboard.press("/");
    assert.equal(await page.inputValue("#setting-search"), "", "empty again after Escape");
    await page.locator("#close-settings").focus();
    await page.keyboard.press("Control+/");
    assert.equal((await focused(page)).id, "close-settings", "not with another key");
  },

  async "on a phone Settings has the search on top, then the categories, and always a way out"(page) {
    await page.setViewportSize({ width: 390, height: 700 });
    await page.click("#settings-button");
    // while it opens the scale leaves edges that touch 0.000004 px apart
    await page.locator("#settings").evaluate((el) => Promise.all(el.getAnimations().map((a) => a.finished)));
    const order = async () => {
      // one look at all of them: a font can still come between two
      const [field, close, list, options] = await page.evaluate(
        (all) => all.map((s) => document.querySelector(s).getBoundingClientRect().toJSON()),
        ["#setting-search", "#close-settings", "#categories", "#options"]);
      assert.ok(close.x >= field.x + field.width && close.x + close.width <= 390 && close.y < list.y);
      assert.ok(field.width > 300 && field.y + field.height <= list.y && list.y + list.height <= options.y);
    };
    await order();
    await page.click('[data-category="shortcuts"]');
    await page.locator("#options").evaluate((el) => (el.scrollTop = 1e4));
    await order();
    await page.fill("#setting-search", "theme");
    await order();
    await page.click("#close-settings");
    assert.equal(await settingsOpen(page), false);
  },

  async "Settings waits for the end of a stroke"(page, tools) {
    await long(page, tools);
    const [x, y] = await middle(page, "#canvas");
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + 30, y + 30, { steps: 3 });
    await page.keyboard.press("Control+,");
    await page.waitForTimeout(100);
    assert.equal(await settingsOpen(page), false);
    const before = await ops(page);
    await page.mouse.up();
    await page.waitForFunction(() => document.getElementById("settings").open);
    assert.ok((await ops(page)) > before, "the stroke is there");
  },

  "About tells the version, the renderer and the notebook, and copies them": withClipboard(async (page, tools) => {
    await long(page, tools);
    await page.click("#settings-button");
    await page.click('[data-category="about"]');
    assert.match(await page.textContent("#facts"), /\d+ page.*Saved in the folder/);
    assert.match(await page.textContent("#renderer"), /\w/);
    assert.match(await page.textContent("#build"), /\d/);
    await page.click("#copy-details");
    const text = await page.evaluate(() => navigator.clipboard.readText());
    assert.ok(text.includes(await page.textContent("#build")) && text.includes(await page.textContent("#facts")));
  }),

  async "the browser's own menu never opens"(page, tools) {
    await long(page, tools);
    await page.evaluate(() => {
      window.__menus = [];
      window.addEventListener("contextmenu", (e) => setTimeout(() => window.__menus.push(e.defaultPrevented)));
    });
    const places = ["#title", "#navigation", "#filter", "#new-page", "#tree .page", "#tree", "#dock", "#t-pen",
      "#undo", "#canvas"];
    // a menu opens in a task after the release: closed too early, it is still there for the next press, which it takes
    const told = () => page.evaluate(() => new Promise((go) => setTimeout(go)));
    for (const place of places) {
      await page.mouse.click(...(await middle(page, place)), { button: "right" });
      await told();
      await page.keyboard.press("Escape");
    }
    await page.click("#settings-button");
    for (const place of ["#settings h2", "#setting-search", "#categories button"]) {
      await page.locator(place).first().click({ button: "right" });
      await told();
      if (await page.locator("#menu").count()) await page.keyboard.press("Escape");
    }
    const all = await page.evaluate(() => window.__menus);
    assert.equal(all.length, places.length + 3);
    assert.ok(all.every(Boolean), `${all}`);
    assert.ok(await settingsOpen(page), "Escape closed the menus alone");
  },

  async "the press that closes a menu does nothing else"(page, tools) {
    await long(page, tools);
    const [x, y] = await middle(page, "#canvas");
    const before = await ops(page);
    const open = async () => {
      await page.mouse.click(x, y, { button: "right" });
      await page.waitForSelector("#menu");
    };
    await open();
    await drag(page, [x - 200, y], [x - 160, y + 40]);
    assert.equal(await page.locator("#menu").count(), 0);
    assert.equal(await ops(page), before, "no stroke");
    await open();
    await page.mouse.click(...(await middle(page, "#t-text")));
    assert.ok(await page.locator("#t-text[aria-pressed=true], #t-text.on").count() === 0, "no tool");
    await page.waitForTimeout(100);
    await open();
    await page.click("#menu [data-hint=Highlighter]");
    assert.equal(await page.getAttribute("#t-marker", "aria-pressed"), "true");
    await open();
    await page.mouse.click(x + 300, y, { button: "right" });
    await page.waitForTimeout(100);
    assert.equal(await page.locator("#menu").count(), 0, "the right button closes it as well");
  },

  async "what is done on a menu does not reach the page"(page, tools) {
    await long(page, tools);
    await page.click("#t-pen");
    const cdp = await page.context().newCDPSession(page);
    const now = () => page.evaluate(() => {
      const viewer = window.oxnote.viewer();
      const { view } = JSON.parse(viewer.view_extent());
      // not its width: the sync panel takes a part of it
      return [viewer.op_count(), view.x, view.y, viewer.zoom()].join();
    });
    const settled = () => page.waitForFunction(() => window.oxnote.quiet());
    const before = await now();
    for (const button of ["#sync-button", "#touch"]) {
      const open = async () => {
        await page.click(button, { button: "right" });
        await page.waitForSelector("#menu");
      };
      await open();
      const n = await page.locator("#menu button").count();
      const [x, y] = await middle(page, "#menu");
      await page.mouse.move(x, y);
      for (const key of [null, "Control"]) {
        if (key) await page.keyboard.down(key);
        await page.mouse.wheel(0, 240);
        await painted(page);
        if (key) await page.keyboard.up(key);
        await settled();
        assert.equal(await now(), before, `${button}: the wheel, ${key}`);
      }
      await page.keyboard.press("Escape");
      // a press on each entry that moves and is released there or on the page
      for (const pointerType of ["mouse", "pen"]) for (let i = 0; i < n; i++) for (const dx of [10, -400]) {
        await open();
        const box = await page.locator("#menu button").nth(i).boundingBox();
        const [left, top] = [box.x + box.width / 2, box.y + box.height / 2];
        const send = (type, x, buttons) => cdp.send("Input.dispatchMouseEvent",
          { type, x, y: top, button: "left", buttons, clickCount: 1, pointerType });
        await send("mousePressed", left, 1);
        for (const part of [0.5, 1]) await send("mouseMoved", left + dx * part, 1);
        await send("mouseReleased", left + dx, 0);
        await painted(page);
        await page.keyboard.press("Escape");
        if (await page.isVisible("#sync")) await page.click("#close-sync");
        await page.evaluate(() => document.querySelector("#settings").close());
        await settled();
        assert.equal(await now(), before, `${button}: ${pointerType} on entry ${i}, ${dx}`);
      }
    }
  },

  async "the page's menu has undo, zoom and tools; the keyboard walks it and returns the focus"(page, tools) {
    await long(page, tools);
    await tools.penStroke(page, 0.4, 0.4);
    const before = await ops(page);
    await page.mouse.click(...(await middle(page, "#canvas")), { button: "right" });
    await page.waitForSelector("#menu");
    assert.deepEqual(await labels(page), ["Undo", "Redo", "New page", "Insert image or PDF…", "Fit width"]);
    assert.equal(await page.locator("#menu button", { hasText: "Redo" }).getAttribute("aria-disabled"), "true");
    await page.locator("#menu button", { hasText: "Undo" }).click();
    assert.notEqual(await ops(page), before);
    await page.locator("#tree .page").first().click();
    await page.keyboard.press("Shift+F10");
    await page.waitForSelector("#menu");
    assert.equal(await page.evaluate(() => document.activeElement.textContent), "New page below");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("End");
    assert.match(await page.evaluate(() => document.activeElement.textContent), /^Delete/);
    await page.keyboard.type("ren");
    assert.match(await page.evaluate(() => document.activeElement.textContent), /^Rename/);
    await page.keyboard.press("Escape");
    assert.equal(await page.locator("#menu").count(), 0);
    assert.ok(await page.evaluate(() => document.activeElement.matches(".entry.page")), "back on the row");
    await page.keyboard.press("ContextMenu");
    assert.equal(await page.locator("#menu").count(), 1, "the Menu key");
  },

  async "a menu stays inside the window"(page, tools) {
    await long(page, tools);
    const { x, y, width, height } = await box(page, "#canvas");
    await page.mouse.click(x + width - 3, y + height - 3, { button: "right" });
    await page.waitForSelector("#menu");
    const m = await box(page, "#menu");
    assert.ok(m.x >= 0 && m.y >= 0 && m.x + m.width <= 1200 && m.y + m.height <= 800, JSON.stringify(m));
  },

  "a field has cut, copy, paste and select all, and its own undo knows them": withClipboard(async (page) => {
    await page.evaluate(() => navigator.clipboard.writeText("two\nlines"));
    await page.fill("#filter", "");
    await page.locator("#filter").pressSequentially("abc");
    const pick = async (name) => {
      await page.locator("#filter").click({ button: "right" });
      await page.waitForSelector("#menu");
      await page.locator("#menu button", { hasText: name }).click();
    };
    await pick("Select all");
    await pick("Paste");
    await page.waitForFunction(() => document.getElementById("filter").value === "two lines");
    await page.keyboard.press("Control+z");
    assert.equal(await page.inputValue("#filter"), "abc");
    await page.keyboard.press("Control+a");
    await pick("Cut");
    assert.equal(await page.inputValue("#filter"), "");
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), "abc");
  }),

  "a name being edited has the menu of a text and goes on after it": withClipboard(async (page, tools) => {
    await long(page, tools);
    await page.evaluate(() => navigator.clipboard.writeText("pasted"));
    const input = page.locator(".entry.editing input");
    await page.locator("#tree [aria-current]").focus();
    await page.keyboard.press("F2");
    await page.keyboard.type("one two three");
    const select = () => input.evaluate((el) => el.setSelectionRange(4, 7));
    const open = async () => {
      await select();
      await input.dispatchEvent("contextmenu");
      await input.press("Shift+F10");
      await page.waitForSelector("#menu");
      assert.equal(await input.count(), 1, "the menu does not end the rename");
    };
    const selection = () => input.evaluate((el) =>
      [document.activeElement === el, el.selectionStart, el.selectionEnd]);
    await open();
    await page.keyboard.press("Escape");
    assert.deepEqual(await selection(), [true, 4, 7], "Escape closes the menu alone");
    await open();
    await page.mouse.click(...(await middle(page, "#canvas")));
    assert.deepEqual(await selection(), [true, 4, 7], "so does a press beside it");
    await page.waitForTimeout(100);
    await open();
    await page.locator("#menu button", { hasText: "Paste" }).click();
    await page.waitForFunction(() => document.querySelector(".editing input")?.value === "one pasted three");
    // the right button itself
    await input.click({ button: "right" });
    await page.waitForSelector("#menu");
    await page.locator("#menu button", { hasText: "Select all" }).click();
    assert.deepEqual(await selection(), [true, 0, 16]);
    await page.mouse.click(...(await middle(page, "#canvas")));
    assert.equal(await input.count(), 0, "leaving it ends the rename");
    assert.equal(await page.textContent("#identity"), "one pasted three");
  }),

  "a paste into a field that comes too late changes nothing and says so": withClipboard(async (page, tools) => {
    await long(page, tools);
    await page.evaluate(() => {
      navigator.clipboard.readText = () => new Promise((go) => (window.__go = () => go("STALE")));
    });
    const late = async (field, text, ...keys) => {
      await field.press("Shift+F10");
      await page.locator("#menu button", { hasText: "Paste" }).click();
      await page.waitForFunction(() => window.__go);
      for (const key of keys) await page.keyboard.press(key);
      await page.evaluate(() => {
        window.__go();
        window.__go = null;
      });
      await page.waitForFunction(() => /^Not pasted/.test(document.querySelector(".notice:not(.leaving)")?.textContent));
      assert.equal(await field.inputValue(), text);
      await page.evaluate(async () => (await import("./notices.js")).solved("clipboard"));
      await page.waitForSelector(".notice", { state: "detached" });
    };
    await page.locator("#tree [aria-current]").focus();
    await page.keyboard.press("F2");
    await page.keyboard.type("old");
    await page.keyboard.press("Control+a");
    const name = page.locator(".entry.editing input");
    await late(name, "new", "n", "e", "w");
    await page.keyboard.press("Control+a");
    await late(name, "new", "n", "e", "w");
    await late(name, "new", "Home");
    await late(name, "new", "Shift+End");
    await page.keyboard.press("Escape");
    await page.fill("#filter", "a");
    const filter = page.locator("#filter");
    await late(filter, "ab", "b");
    await late(filter, "ab", "Backspace", "b");
    await late(filter, "ab", "ArrowLeft");
  }),

  async "an open menu is only made again where it looks different, and never under a pointer"(page, tools) {
    await long(page, tools);
    const changed = (refusal = null) => page.evaluate(async (refusal) => {
      const { rowsChanged, showEditable } = await import("./shell.js");
      if (refusal !== null) showEditable(true, refusal);
      rowsChanged(false);
      return document.getElementById("menu")?.isSameNode(window.__menu) ?? null;
    }, refusal);
    const open = async () => {
      await page.locator("#tree [aria-current]").click({ button: "right" });
      await page.waitForSelector("#menu");
      await page.evaluate(() => (window.__menu = document.getElementById("menu")));
      return middle(page, '#menu button:has-text("Rename")');
    };
    const editing = () => page.locator(".entry.editing").count();
    let at = await open();
    assert.equal(await changed(), true, "nothing it shows is new");
    await page.mouse.move(...at);
    await page.mouse.down();
    assert.equal(await changed(), true);
    await page.mouse.up();
    assert.equal(await editing(), 1, "the click arrives");
    await page.keyboard.press("Escape");
    // the right to write goes while the button is down
    const pause = (on) => page.evaluate((on) => {
      const viewer = window.oxnote.viewer();
      if (!on) return delete viewer.paused, delete viewer.tree_writable;
      viewer.paused = () => JSON.stringify({ en: "somebody else writes" });
      viewer.tree_writable = () => false;
    }, on);
    at = await open();
    await page.mouse.move(...at);
    await page.mouse.down();
    await pause(true);
    assert.equal(await changed("somebody else writes"), true);
    await page.mouse.up();
    assert.equal(await editing(), 0, "nothing is edited then");
    assert.equal(await page.locator("#menu").count(), 0);
    await pause(false);
    await changed("");
    // let go beside it: made again after that
    await open();
    await page.mouse.move(...at);
    await page.mouse.down();
    await pause(true);
    assert.equal(await changed("x"), true);
    await page.mouse.move(...(await middle(page, '#menu button:has-text("New subpage")')));
    await page.mouse.up();
    await page.waitForFunction(() => document.getElementById("menu") !== window.__menu);
    assert.equal(await page.locator("#menu button", { hasText: "Rename" }).getAttribute("aria-disabled"), "true");
  },

  async "a menu opens in the dialog on top"(page) {
    await page.click("#settings-button");
    await page.evaluate(async () => {
      const { ask } = await import("./modal.js");
      ask("Sure?", "Some words that can be copied.", "Yes");
    });
    await page.waitForSelector("#ask[open]");
    await page.evaluate(() => getSelection().selectAllChildren(document.getElementById("ask-text")));
    await page.locator("#ask-text").click({ button: "right" });
    await page.waitForSelector("#menu");
    assert.ok(await page.evaluate(() => document.getElementById("menu").parentElement.id === "ask"));
    const [x, y] = await middle(page, "#menu button");
    assert.ok(await page.evaluate(([x, y]) => !!document.elementFromPoint(x, y).closest("#menu"), [x, y]), "in reach");
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");
    await page.waitForSelector("#ask", { state: "hidden" });
    assert.ok(await settingsOpen(page), "the question alone is closed");
    await page.locator("#setting-search").click({ button: "right" });
    await page.waitForSelector("#menu");
    assert.ok(await page.evaluate(() => document.getElementById("menu").parentElement.id === "settings"));
    // what opens over a menu closes it
    await page.evaluate(async () => {
      const { ask } = await import("./modal.js");
      ask("Again?", "", "Yes", { withdrawn: (back) => (window.__back = back) });
    });
    await page.waitForSelector("#ask[open]");
    assert.equal(await page.locator("#menu").count(), 0);
    await page.evaluate(() => getSelection().selectAllChildren(document.getElementById("ask-title")));
    await page.locator("#ask-title").click({ button: "right" });
    await page.waitForSelector("#menu");
    await page.evaluate(() => window.__back());
    await page.waitForSelector("#menu", { state: "detached" });
  },

  async "a dismissed press whose release is never seen blocks nothing after it"(page, tools) {
    await long(page, tools);
    const [x, y] = await middle(page, "#canvas");
    const ends = {
      blur: () => window.dispatchEvent(new Event("blur")),
      hidden: () => document.dispatchEvent(new Event("visibilitychange")),
      "lost capture": () => document.dispatchEvent(
        new PointerEvent("lostpointercapture", { pointerId: 55, pointerType: "pen", bubbles: true })),
    };
    for (const [name, end] of Object.entries(ends)) {
      await page.mouse.click(x, y, { button: "right" });
      await page.waitForSelector("#menu");
      const out = await page.evaluate(async (end) => {
        const press = { pointerId: 55, pointerType: "pen", buttons: 1, bubbles: true, cancelable: true };
        document.getElementById("canvas").dispatchEvent(new PointerEvent("pointerdown", press));
        const during = [];
        const seen = (e) => during.push(e.type);
        document.body.addEventListener("pointermove", seen);
        document.body.dispatchEvent(new PointerEvent("pointermove", press));
        (0, eval)(`(${end})`)();
        await new Promise((go) => setTimeout(go, 100));
        const held = during.length;
        document.body.dispatchEvent(new PointerEvent("pointermove", press));
        document.getElementById("t-lasso").dispatchEvent(
          new PointerEvent("click", { pointerId: 1, pointerType: "mouse", detail: 1, bubbles: true }));
        document.body.removeEventListener("pointermove", seen);
        return [held, during.length, document.getElementById("t-lasso").getAttribute("aria-pressed")];
      }, end.toString());
      assert.deepEqual(out, [0, 1, "true"], name);
      await page.evaluate(() => window.oxnote.setTool("pen"));
    }
  },

  async "a dismissed press keeps its own click only"(page, tools) {
    await long(page, tools);
    const [x, y] = await middle(page, "#canvas");
    const open = async () => {
      await page.mouse.click(x, y, { button: "right" });
      await page.waitForSelector("#menu");
    };
    await open();
    const out = await page.evaluate(() => {
      const at = document.getElementById("t-lasso");
      const send = (type, id, more) => at.dispatchEvent(new PointerEvent(type,
        { pointerId: id, pointerType: "touch", detail: 1, bubbles: true, cancelable: true, ...more }));
      const chosen = () => at.getAttribute("aria-pressed") === "true";
      send("pointerdown", 60, { buttons: 1 });
      send("pointerup", 60);
      send("click", 60);
      const own = chosen();
      send("click", 61);
      const other = chosen();
      window.oxnote.setTool("pen");
      at.click();
      return [own, other, chosen()];
    });
    assert.deepEqual(out, [false, true, true], "its own, another finger's, the keyboard's");
  },

  async "a refused paste says how it works"(page) {
    await page.evaluate(() => (navigator.clipboard.readText = () =>
      Promise.reject(new DOMException("no", "NotAllowedError"))));
    await page.fill("#filter", "kept");
    await page.locator("#filter").click({ button: "right" });
    await page.locator("#menu button", { hasText: "Paste" }).click();
    await page.waitForSelector(".notice");
    assert.equal(await page.textContent(".notice"),
      "The browser did not allow pasting from here. Press Ctrl+V instead.");
    assert.equal(await page.inputValue("#filter"), "kept");
  },

  "a text box on the page has the menu of a text": withClipboard(async (page, tools) => {
    await long(page, tools);
    await page.evaluate(() => navigator.clipboard.writeText("pasted "));
    await page.click("#new-page");
    await page.keyboard.press("Escape");
    await page.click("#t-text");
    const [x, y] = await middle(page, "#canvas");
    await page.mouse.click(x, y);
    await page.keyboard.type("hello");
    const pick = async (name) => {
      await page.mouse.click(x + 5, y + 3, { button: "right" });
      await page.waitForSelector("#menu");
      assert.deepEqual(await labels(page), ["Cut", "Copy", "Paste", "Select all"]);
      await page.locator("#menu button", { hasText: name }).click();
      await page.waitForTimeout(100);
    };
    await pick("Select all");
    await pick("Cut");
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), "hello");
    await pick("Paste");
    await page.keyboard.type("on");
    await pick("Select all");
    await pick("Copy");
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), "helloon");
  }),

  "a cut or paste that comes too late changes nothing and says so": withClipboard(async (page, tools) => {
    await long(page, tools);
    await page.evaluate(() => navigator.clipboard.writeText("late"));
    await page.click("#new-page");
    await page.keyboard.press("Escape");
    await page.click("#t-text");
    const [x, y] = await middle(page, "#canvas");
    const text = () => page.evaluate(() => {
      window.oxnote.viewer().text_select_all();
      return window.oxnote.viewer().text_copy();
    });
    const slowly = () => page.evaluate(() => {
      for (const name of ["readText", "writeText"]) {
        delete navigator.clipboard[name];
        const now = navigator.clipboard[name].bind(navigator.clipboard);
        navigator.clipboard[name] = (...a) => new Promise((go) => (window.__go = go)).then(() => now(...a));
      }
      window.__go = null;
    });
    const pick = async (name) => {
      await page.mouse.click(x + 5, y + 3, { button: "right" });
      await page.waitForSelector("#menu");
      await page.locator("#menu button", { hasText: name }).click();
      await page.waitForFunction(() => window.__go);
    };
    const over = () => page.evaluate(async () => {
      window.__go();
      await new Promise((go) => setTimeout(go, 100));
    });
    await page.mouse.click(x, y);
    await page.keyboard.type("hello");
    await slowly();
    await pick("Paste");
    await page.keyboard.press("End");
    await page.keyboard.type(" you");
    await over();
    assert.equal(await page.textContent(".notice"), "Not pasted: the text was changed or closed meanwhile.");
    assert.equal(await text(), "hello you");
    await slowly();
    await pick("Cut");
    await page.keyboard.press("End");
    await page.keyboard.type("!");
    await over();
    await page.waitForFunction(() => /^Not cut/.test(document.querySelector(".notice")?.textContent));
    assert.equal(await text(), "hello you!");
    // another page is open by then
    await slowly();
    await pick("Paste");
    await page.locator("#tree .page").first().click();
    await over();
    await page.waitForFunction(() => /^Not pasted/.test(document.querySelector(".notice")?.textContent));
    assert.equal(await page.evaluate(() => window.oxnote.viewer().editing_text()), false);
    await page.locator("#tree .page", { hasText: /^Untitled$/ }).click();
    await page.click("#t-text");
    await page.mouse.click(x + 5, y + 3);
    assert.equal(await text(), "hello you!");
    // nothing in between: as ever
    await page.click("#new-page");
    await page.keyboard.press("Escape");
    await page.mouse.click(x, y);
    await page.keyboard.type("ab");
    await page.evaluate(() => ["readText", "writeText"].forEach((name) => delete navigator.clipboard[name]));
    await page.mouse.click(x + 5, y + 3, { button: "right" });
    await page.locator("#menu button", { hasText: "Paste" }).click();
    await page.waitForTimeout(100);
    assert.equal(await text(), "hello you", "what the cut had copied, for the word that the menu was for");
  }),

  async "a long touch opens the menu of a row; on the page only the hand does, never a tool"(page, tools) {
    await long(page, tools);
    await page.click("#new-page");
    await page.keyboard.press("Enter");
    const touch = await touches(page);
    const hold = async (at) => {
      await touch("touchStart", at);
      await passes(page, 700);
      await painted(page);
      const open = await page.locator("#menu").count();
      await touch("touchEnd");
      await page.waitForTimeout(100);
      assert.equal(await page.locator("#menu").count(), open, "the release leaves it as it is");
      if (open) await page.keyboard.press("Escape");
      return open === 1;
    };
    const [x, y] = await middle(page, "#canvas");
    const current = await page.locator("#tree [aria-current]").getAttribute("data-page");
    const other = page.locator("#tree .page:not([aria-current])").first();
    const b = await other.boundingBox();
    assert.ok(await hold([b.x + 80, b.y + 10]), "a row");
    assert.equal(await page.locator("#tree [aria-current]").getAttribute("data-page"), current, "and does not open it");
    await page.evaluate(() => localStorage.setItem("oxnote-touch", "draw"));
    assert.equal(await hold([x, y]), false, "a pen that stands still");
    await page.click("#t-hand");
    assert.ok(await hold([x, y]), "the hand");
    // a finger that moves scrolls. On a busy machine the page may see the move only after the time of a long touch:
    // then another go
    for (let go = 0, seen = Infinity; seen > 400; go++) {
      assert.ok(go < 10, "the page sees a move in time");
      await page.evaluate(() => {
        let [down, from] = [];
        window.__seen = Infinity;
        window.addEventListener("pointerdown", (e) => ([down, from] = [performance.now(), e.clientY]),
          { capture: true, once: true });
        window.addEventListener("pointermove", (e) => {
          if (Math.abs(e.clientY - from) > 10) window.__seen = Math.min(window.__seen, performance.now() - down);
        }, true);
      });
      await touch("touchStart", [x, y]);
      for (let i = 1; i < 8; i++) await touch("touchMove", [x, y - i * 6]);
      await passes(page, 700);
      seen = await page.evaluate(() => window.__seen);
      if (seen <= 400) assert.equal(await page.locator("#menu").count(), 0, "a finger that moves");
      await touch("touchEnd");
      await page.keyboard.press("Escape");
    }
  },

  async "the click of a long touch does not open the row, however late it comes"(page, tools) {
    await long(page, tools);
    await page.click("#new-page");
    await page.keyboard.press("Enter");
    const current = () => page.locator("#tree [aria-current]").getAttribute("data-page");
    const before = await current();
    const row = await page.locator("#tree .page:not([aria-current])").first().elementHandle();
    await row.evaluate((el) => {
      const r = el.getBoundingClientRect();
      const at = { bubbles: true, cancelable: true, clientX: r.left + 80, clientY: r.top + 10, pointerId: 9,
        pointerType: "touch", isPrimary: true, detail: 1 };
      window.__late = (type, buttons) => el.dispatchEvent(new PointerEvent(type, { ...at, buttons }));
      window.__late("pointerdown", 1);
    });
    await page.waitForSelector("#menu");
    // in one go: the page takes such a click for a second, a step of its own can come later than that
    await page.evaluate(() => {
      window.__late("pointerup", 0);
      return new Promise((done) => setTimeout(() => done(void window.__late("click", 0)), 400));
    });
    assert.equal(await current(), before);
    assert.equal(await page.locator("#menu").count(), 1, "and the menu stays");
    // the next tap is one again
    await page.keyboard.press("Escape");
    await page.evaluate(() => {
      window.__late("pointerdown", 1);
      window.__late("pointerup", 0);
      window.__late("click", 0);
    });
    await page.waitForFunction((before) =>
      document.querySelector("#tree [aria-current]")?.dataset.page !== before, before);
  },

  async "notices never resize the page, wait for the end of a stroke and leave or stay"(page, tools) {
    await long(page, tools);
    await page.evaluate(() => {
      window.__sizes = 0;
      new ResizeObserver(() => window.__sizes++).observe(document.getElementById("canvas"));
    });
    await painted(page);
    const sizes = await page.evaluate(() => window.__sizes);
    const [x, y] = await middle(page, "#canvas");
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + 20, y + 20, { steps: 3 });
    await say(page, "saved 3 files");
    await say(page, "something failed", { problem: true });
    await page.waitForTimeout(100);
    assert.equal(await page.locator(".notice").count(), 0, "during the stroke");
    await page.mouse.up();
    await page.waitForFunction(() => document.querySelectorAll(".notice").length === 2);
    await painted(page);
    assert.equal(await page.evaluate(() => window.__sizes), sizes);
    // beside them the page takes the pen
    const n = await page.locator(".notice").first().boundingBox();
    const before = await ops(page);
    await drag(page, [n.x - 30, n.y + 5], [n.x - 60, n.y + 20]);
    await page.waitForTimeout(200);
    assert.ok((await ops(page)) > before);
    await page.waitForFunction(() => document.querySelectorAll(".notice").length === 1, null, { timeout: 6000 });
    assert.equal(await page.textContent(".notice"), "Something failed", "a problem stays");
    await page.click(".notice button");
    await page.waitForFunction(() => !document.querySelector(".notice"));
    await say(page, "something failed", { problem: true, again: true });
    assert.equal(await page.locator(".notice").count(), 0, "tried again, it does not come back");
    await say(page, "something failed", { problem: true });
    assert.equal(await page.locator(".notice").count(), 1);
  },

  async "a button of a notice works once, also while the notice leaves"(page) {
    await page.evaluate(async () => {
      const { notice } = await import("./notices.js");
      window.__errors = [];
      window.addEventListener("error", (e) => window.__errors.push(e.message));
      window.__runs = 0;
      const action = { label: "Again", run: () => window.__runs++ };
      window.__problem = (text, more) => notice(text, { problem: true, about: "test", ...more });
      window.__problem("first", { action });
    });
    const press = async (selector) => {
      await page.focus(selector);
      await page.evaluate((selector) => {
        window.__button = document.querySelector(selector);
        window.__button.click();
        window.__button.click();
      }, selector);
    };
    await press(".notice .action");
    assert.deepEqual(await page.evaluate(() => [window.__runs, window.__errors]), [1, []]);
    await page.evaluate(() => window.__problem("second"));
    await press(".notice:not(.leaving) button");
    assert.deepEqual(await page.evaluate(() => window.__errors), []);
    // what comes about the same meanwhile is another one
    await page.evaluate(() => {
      window.__problem("third");
      window.__button.click();
    });
    await page.waitForFunction(() => !document.querySelector(".notice.leaving"));
    assert.deepEqual(await page.locator(".notice").allTextContents(), ["Third"]);
    // with the keys, as the focus stays on the button until it is gone
    await page.focus(".notice button");
    await page.keyboard.press("Enter");
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => !document.querySelector(".notice"));
    assert.deepEqual(await page.evaluate(() => window.__errors), []);
    assert.equal((await focused(page)).id, "stage", "the page has the focus of a notice that is gone");
  },

  async "the notice of a crash can be pressed, though each call of the viewer fails"(page, tools) {
    await long(page, tools);
    await page.evaluate(async () => {
      window.oxnote.viewer().editing_text = () => {
        throw Error("recursive use of an object");
      };
      const { notice } = await import("./notices.js");
      window.__runs = 0;
      window.__tell = () => notice("crashed", { problem: true, about: "test",
        action: { label: "Load it again", run: () => window.__runs++ } });
    });
    for (const button of [".action", "[data-hint]"]) {
      await page.evaluate(() => window.__tell());
      await page.locator(".notice:not(.leaving)", { hasText: "Crashed" }).locator(button).click();
      await page.waitForFunction(() => !document.querySelector(".notice"));
      assert.equal((await focused(page)).id, "stage", button);
    }
    assert.equal(await page.evaluate(() => window.__runs), 1, "the action ran");
  },

  async "the timer of a notice that is gone takes no other one away"(page) {
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    // the timers of the notices, to end them here
    await page.evaluate(async () => {
      const { notice, solved } = await import("./notices.js");
      const [set, clear] = [window.setTimeout, window.clearTimeout];
      const stays = (window.__stays = new Map());
      window.setTimeout = (run, ms, ...more) => {
        const id = set(ms === 4000 ? () => {} : run, ms, ...more);
        if (ms === 4000) stays.set(id, run);
        return id;
      };
      window.clearTimeout = (id) => (stays.delete(id), clear(id));
      window.__notice = notice;
      window.__solved = solved;
      notice("done", { about: "test" });
    });
    await page.hover(".notice");
    await page.waitForFunction(() => !window.__stays.size);
    // solved under the pointer, which leaves it as it takes no pointer any more. On a busy machine it is gone before the
    // browser tells of that, so the test does
    await page.evaluate(() => {
      window.__solved("test");
      document.querySelector(".notice").dispatchEvent(new PointerEvent("pointerleave"));
    });
    await page.mouse.move(1, 1);
    assert.equal(await page.evaluate(() => window.__stays.size), 0, "no timer for what is gone");
    await page.evaluate(() => {
      window.__notice("not done", { problem: true, about: "test" });
      for (const run of window.__stays.values()) run();
    });
    await page.waitForFunction(() => !document.querySelector(".notice.leaving"));
    assert.deepEqual(await page.locator(".notice").allTextContents(), ["Not done"]);
    // one that is still there leaves by itself
    await page.evaluate(() => {
      window.__solved("test");
      window.__notice("done", { about: "test" });
      for (const run of window.__stays.values()) run();
    });
    await page.waitForFunction(() => !document.querySelector(".notice"));
    assert.deepEqual(errors, []);
  },

  async "an error is seen and read out"(page) {
    await page.evaluate(() => {
      const status = document.getElementById("status");
      window.__said = [];
      new MutationObserver(() => window.__said.push(status.textContent)).observe(status, { childList: true });
    });
    await page.setInputFiles("#pick-files", { name: "broken.one", mimeType: "", buffer: Buffer.from("nothing") });
    await page.waitForSelector(".notice:not(.info)");
    const text = await page.textContent(".notice");
    const said = await page.evaluate(() => window.__said);
    assert.ok(said.some((s) => s.toLowerCase() === text.toLowerCase()), `${text} | ${said}`);
  },

  async "scroll bars show while the page moves, fade after it and are gone when a stroke starts"(page, tools) {
    await long(page, tools);
    assert.deepEqual(await bars(page), [], "opening a page shows none");
    await wheel(page);
    await page.waitForSelector("#over .bar.down.on");
    await page.waitForFunction(() => !document.querySelector("#over .bar.on"), null, { timeout: 8000 });
    await wheel(page, -100);
    await page.waitForSelector("#over .bar.down.on");
    const [x, y] = await middle(page, "#canvas");
    await page.mouse.move(x, y);
    await page.mouse.down();
    const at = await page.$$eval("#over .bar", (els) => els.map((el) => [el.classList.contains("on"),
      getComputedStyle(el).opacity, getComputedStyle(el).transitionDuration]));
    assert.ok(at.every(([on, opacity, time]) => !on && opacity === "0" && time === "0s"), JSON.stringify(at));
    await page.mouse.move(x + 30, y + 30, { steps: 5 });
    await page.waitForTimeout(100);
    assert.deepEqual(await bars(page), [], "nor while it goes on");
    await page.mouse.up();
  },

  async "scroll bars cost nothing while the view rests"(page, tools) {
    await long(page, tools);
    await page.evaluate(() => {
      const v = window.oxnote.viewer();
      window.__calls = {};
      const count = (on, name) => {
        const was = on[name];
        on[name] = function (...a) {
          window.__calls[name] = (window.__calls[name] ?? 0) + 1;
          return was.apply(this, a);
        };
      };
      for (const name of ["frame", "view_state", "view_extent"]) count(v, name);
      count(document.getElementById("over"), "getBoundingClientRect");
      count(document.getElementById("canvas"), "getBoundingClientRect");
    });
    const cost = async (what) => {
      await page.evaluate(() => (window.__calls = {}));
      await what();
      await painted(page);
      return page.evaluate(() => window.__calls);
    };
    const [x, y] = await middle(page, "#canvas");
    await page.mouse.move(x, y);
    await page.waitForTimeout(300);
    // the pen's tip makes a frame for each move
    const still = await cost(async () => {
      for (let i = 0; i < 20; i++) {
        await page.mouse.move(x + i * 5, y);
        if (i % 5 === 0) await painted(page);
      }
    });
    assert.ok(still.frame >= 3, JSON.stringify(still));
    assert.deepEqual(Object.keys(still), ["frame"], JSON.stringify(still));
    const moving = await cost(async () => {
      await wheel(page);
      await page.waitForTimeout(500);
    });
    assert.equal(moving.getBoundingClientRect, undefined, "no layout in the events");
    const { frame, view_extent: extents, view_state: states } = moving;
    assert.ok(extents > 1 && extents <= frame && !states, JSON.stringify(moving));
    await wheel(page);
    await page.waitForSelector("#over .bar.down.on");
    // at the edge, wherever the page is now
    const near = async () => {
      const b = await box(page, "#canvas");
      await page.mouse.move(x, y);
      await page.mouse.move(b.x + b.width - 5, b.y + b.height / 2);
      return (await bars(page)).includes("down");
    };
    assert.ok(await near());
    await page.click("#navigation");
    assert.ok(await near(), "the list is closed");
    await page.evaluate(() => (document.documentElement.dataset.dock = "left"));
    assert.ok(await near(), "the tools at the left");
    await page.evaluate(() => (document.documentElement.dataset.dock = "right"));
    assert.ok(await near(), "and at the right");
    // the point below the pointer stays there, wherever the page is by then
    const { width } = await box(page, "#canvas");
    await page.mouse.move(x, y);
    await page.evaluate(() => (document.documentElement.dataset.dock = "left"));
    const under = async () => {
      const b = await box(page, "#canvas");
      const v = await view(page);
      return v.x + ((x - b.x) / b.width) * v.w;
    };
    const before = await under();
    await page.keyboard.down("Control");
    await page.mouse.wheel(0, -300);
    await page.keyboard.up("Control");
    await page.waitForTimeout(500);
    assert.equal((await box(page, "#canvas")).width, width, "the size is the same on both sides");
    assert.ok(Math.abs((await under()) - before) < 1, `${before} -> ${await under()}`);
  },

  async "the thumb of a scroll bar keeps its length and goes from one end of the track to the other"(page, tools) {
    await long(page, tools);
    await page.click("#new-page");
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
    const b = await box(page, "#canvas");
    // nearly empty: one short stroke
    await drag(page, [b.x + 80, b.y + 200], [b.x + 140, b.y + 230]);
    const thumb = (name) => page.evaluate((name) => {
      const [track, from, to] = ["", " b", " i"].map((el) =>
        document.querySelector(`#over .${name}${el}`).getBoundingClientRect());
      const [a, z] = name === "down" ? ["top", "bottom"] : ["left", "right"];
      return { from: from[a] - track[a], length: to[z] - from[a], left: track[z] - to[z] };
    }, name);
    const near = (a, z, what) => assert.ok(Math.abs(a - z) < 0.6, `${what}: ${a} and ${z}`);
    const go = async (share) => {
      await page.evaluate((share) => {
        const v = window.oxnote.viewer();
        v.scroll_to(1e6, 1e6);
        const end = JSON.parse(v.view_extent()).view;
        v.scroll_to(-1e6, -1e6);
        const start = JSON.parse(v.view_extent()).view;
        v.scroll_to(start.x + (end.x - start.x) * share, start.y + (end.y - start.y) * share);
      }, share);
      // the page asks for the view with its next frame
      await wheel(page, 0);
      await page.mouse.move(b.x + 200 + share, b.y + b.height - 5);
      await page.mouse.move(b.x + b.width - 5, b.y + 300 + share);
      await painted(page);
      return { down: await thumb("down"), across: await thumb("across") };
    };
    const [start, half, end] = [await go(0), await go(0.5), await go(1)];
    for (const name of ["down", "across"]) {
      const all = JSON.stringify([start[name], half[name], end[name]]);
      near(half[name].length, start[name].length, `the length half way ${all}`);
      near(end[name].length, start[name].length, `the length at the end ${all}`);
      near(start[name].from, 0, `the start ${all}`);
      near(end[name].left, 0, `the end ${all}`);
      near(half[name].from, half[name].left, `the middle ${all}`);
    }
    // the way of the thumb is the range, with the pointer on the same place of it
    await go(0);
    const grip = b.y + 3 + start.down.length / 2;
    await page.mouse.move(b.x + b.width - 5, grip);
    await page.mouse.down();
    const top = (await view(page)).y;
    await page.mouse.move(b.x + b.width - 5, grip + start.down.left / 2, { steps: 4 });
    await painted(page);
    await page.waitForTimeout(50);
    near((await thumb("down")).from, start.down.left / 2, "under the pointer");
    const middle = (await view(page)).y;
    await page.mouse.move(b.x + b.width - 5, grip + start.down.left, { steps: 4 });
    const bottom = (await view(page)).y;
    near(bottom - middle, middle - top, "evenly");
    await page.evaluate(() => window.oxnote.viewer().scroll_to(0, 1e6));
    near(bottom, (await view(page)).y, "to the end");
    await page.mouse.up();
  },

  async "a scroll bar shows for its own direction alone"(page, tools) {
    await long(page, tools);
    const seen = async (what) => {
      await page.evaluate(() => {
        window.__seen = new Set();
        window.__watch = new MutationObserver(() => document.querySelectorAll("#over .bar.on")
          .forEach((el) => window.__seen.add(el.classList.contains("down") ? "down" : "across")));
        window.__watch.observe(document.getElementById("over"), { subtree: true, attributes: true });
      });
      await what();
      await page.waitForFunction(() => window.__seen.size);
      await page.waitForTimeout(300);
      const all = await page.evaluate(() => (window.__watch.disconnect(), [...window.__seen].sort()));
      await page.mouse.move(...(await middle(page, "#canvas")));
      await page.waitForFunction(() => !document.querySelector("#over .bar.on"), null, { timeout: 8000 });
      return all;
    };
    const b = await box(page, "#canvas");
    // to a place from where both can go on
    assert.deepEqual(await seen(() => wheel(page, 150)), ["down"]);
    assert.deepEqual(await seen(async () => {
      await page.mouse.move(...(await middle(page, "#canvas")));
      await page.mouse.wheel(90, 0);
    }), ["across"]);
    assert.deepEqual(await seen(() => page.mouse.move(b.x + b.width - 5, b.y + 200)), ["down"], "near the right edge");
    assert.deepEqual(await seen(() => page.mouse.move(b.x + 200, b.y + b.height - 5)), ["across"], "the lower edge");
    assert.deepEqual(await seen(async () => {
      await page.keyboard.down("Control");
      await page.mouse.wheel(0, -200);
      await page.keyboard.up("Control");
    }), ["across", "down"], "a zoom changes both");
  },

  async "ink that makes the page longer does not show the scroll bars"(page, tools) {
    await long(page, tools);
    await page.click("#new-page");
    await page.keyboard.press("Escape");
    const b = await box(page, "#canvas");
    // wider than the view once it is zoomed in
    await drag(page, [b.x + 60, b.y + 40], [b.x + b.width - 40, b.y + 60]);
    // the first view of a page that is drawn is no movement
    await painted(page);
    await page.keyboard.down("Control");
    await page.mouse.wheel(0, -500);
    await page.keyboard.up("Control");
    await page.waitForSelector("#over .bar.across.on");
    const content = () => page.evaluate(() => JSON.parse(window.oxnote.viewer().view_extent()).range);
    await page.waitForTimeout(1500);
    const before = await content();
    await page.evaluate(() => {
      window.__shown = 0;
      new MutationObserver(() => (window.__shown += !!document.querySelector("#over .bar.on")))
        .observe(document.getElementById("over"), { subtree: true, attributes: true });
    });
    await drag(page, [b.x + 200, b.y + 500], [b.x + 260, b.y + 600]);
    await page.waitForTimeout(300);
    const after = await content();
    assert.ok(after.h > before.h, `the stroke is outside: ${JSON.stringify([before, after])}`);
    assert.equal(await page.evaluate(() => window.__shown), 0);
  },

  async "a visible scroll bar updates its thumb on resize instead of going off track"(page, tools) {
    await long(page, tools);
    await page.evaluate(() => window.oxnote.viewer().scroll_to(0, 5000));
    await painted(page);
    const b = await box(page, "#canvas");
    await page.mouse.move(b.x + b.width - 5, b.y + 80);
    await page.waitForSelector("#over .bar.down.on");
    await page.setViewportSize({ width: 1200, height: 350 });
    await painted(page);
    await page.waitForTimeout(80);
    const got = await page.evaluate(() => {
      const [tr, win, end] = ["", " b", " i"].map((s) =>
        document.querySelector(`#over .down${s}`).getBoundingClientRect());
      return {
        on: document.querySelector("#over .down").classList.contains("on"),
        trackH: tr.height, from: win.top - tr.top, len: end.bottom - win.top, bottom: end.bottom - tr.top,
      };
    });
    assert.ok(got.on && got.from >= -0.5 && got.bottom <= got.trackH + 0.5 && got.len >= 35.5, JSON.stringify(got));
  },

  async "a scroll bar drag follows content that grows while dragging"(page, tools) {
    await long(page, tools);
    await page.click("#new-page");
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
    await page.evaluate(() => window.oxnote.viewer().scroll_to(0, -1e6));
    await painted(page);
    const b = await box(page, "#canvas");
    await page.mouse.move(b.x + b.width - 5, b.y + 50);
    await page.waitForSelector("#over .bar.down.on");
    const tr = await box(page, "#over .down");
    await page.mouse.move(b.x + b.width - 5, tr.y + 10);
    await page.mouse.down();
    await page.evaluate(async () => {
      const c = new OffscreenCanvas(100, 4000);
      c.getContext("2d").fillRect(0, 0, 100, 4000);
      const bytes = new Uint8Array(await (await c.convertToBlob({ type: "image/png" })).arrayBuffer());
      const v = window.oxnote.viewer();
      v.insert_file("tall.png", bytes);
      v.frame(performance.now(), 0);
    });
    await painted(page);
    await page.mouse.move(b.x + b.width - 5, tr.y + tr.height, { steps: 5 });
    await painted(page);
    const end = await page.evaluate(() => JSON.parse(window.oxnote.viewer().view_extent()));
    await page.mouse.up();
    const maxY = end.range.y + end.range.h - end.view.h;
    assert.ok(maxY > 2000 && Math.abs(end.view.y - maxY) < 2, `reached ${end.view.y} of ${maxY}`);
  },

  async "writing right after a scroll does not hide the scroll bar of the next scroll"(page, tools) {
    await page.emulateMedia({ reducedMotion: "reduce" });
    await long(page, tools);
    await page.waitForTimeout(1300);
    const shown = await page.evaluate(async () => {
      const stage = document.getElementById("stage");
      stage.setPointerCapture = () => {};
      window.oxnote.setTool("pen");
      const r = stage.getBoundingClientRect();
      const wheelEvt = () => stage.dispatchEvent(new WheelEvent("wheel", {
        deltaY: 120, clientX: r.left + 200, clientY: r.top + 200, bubbles: true, cancelable: true,
      }));
      wheelEvt();
      await new Promise((go) => requestAnimationFrame(() => {
        const down = new PointerEvent("pointerdown", {
          pointerId: 9, pointerType: "pen", clientX: r.left + 200, clientY: r.top + 200,
          isPrimary: true, buttons: 1, button: 0, pressure: 0.5, bubbles: true, cancelable: true,
        });
        down.getCoalescedEvents = () => [down];
        stage.dispatchEvent(down);
        stage.dispatchEvent(new PointerEvent("pointercancel", {
          pointerId: 9, pointerType: "pen", clientX: r.left + 200, clientY: r.top + 200,
          isPrimary: true, buttons: 0, bubbles: true, cancelable: true,
        }));
        go();
      }));
      await new Promise((go) => setTimeout(go, 50));
      wheelEvt();
      await new Promise((go) => requestAnimationFrame(() => setTimeout(go, 50)));
      return document.querySelector("#over .bar.down").classList.contains("on");
    });
    assert.equal(shown, true);
  },

  async "hiding the tab during a scroll bar drag lets go of it"(page, tools) {
    await long(page, tools);
    const b = await box(page, "#canvas");
    await page.mouse.move(b.x + b.width - 5, b.y + 40);
    await page.waitForSelector("#over .bar.down.on");
    await page.mouse.down();
    assert.equal(await page.locator("#over .bar.down.held").count(), 1);
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    assert.equal(await page.locator("#over .bar.down.held").count(), 0);
    await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2);
    await page.waitForFunction(() => !document.querySelector("#over .bar.down.on"), null, { timeout: 3000 });
    await page.mouse.up();
  },

  async "a pen taking over from a lost lift leaves no pointer stuck, nor does hovering with a pen button"(page, tools) {
    await long(page, tools);
    const got = await page.evaluate(async () => {
      const stage = document.getElementById("stage");
      stage.setPointerCapture = () => {};
      const r = stage.getBoundingClientRect();
      window.oxnote.setTool("pen");
      const send = (type, id, pointerType, x, y, extra = {}) => {
        const e = new PointerEvent(type, {
          pointerId: id, pointerType, clientX: r.left + x, clientY: r.top + y,
          isPrimary: true, buttons: type === "pointerup" ? 0 : 1, button: type === "pointermove" ? -1 : 0,
          pressure: type === "pointerup" ? 0 : 0.5, bubbles: true, cancelable: true, ...extra,
        });
        e.getCoalescedEvents = () => [e];
        stage.dispatchEvent(e);
      };
      const { notice } = await import("./notices.js");
      // Mouse stroke loses lift, then pen draws and lifts
      send("pointerdown", 101, "mouse", 100, 200);
      send("pointermove", 101, "mouse", 140, 220);
      send("pointerdown", 102, "pen", 200, 200);
      send("pointermove", 102, "pen", 250, 230);
      send("pointerup", 102, "pen", 250, 230);
      notice("after mouse lost", { about: "probeA" });
      await new Promise((go) => setTimeout(go, 30));
      const shownA = [...document.querySelectorAll(".notice")].some((el) => el.textContent.includes("mouse lost"));
      // Pen stroke loses lift, then pen hovers with side/eraser button pressed (pressure 0)
      const opsBefore = window.oxnote.viewer().op_count();
      send("pointerdown", 201, "pen", 300, 200);
      send("pointermove", 201, "pen", 350, 220);
      send("pointermove", 201, "pen", 360, 220, { buttons: 32, pressure: 0 });
      await new Promise((go) => setTimeout(go, 30));
      const opsAfter = window.oxnote.viewer().op_count();
      notice("after pen hover", { about: "probeB" });
      await new Promise((go) => setTimeout(go, 30));
      const shownB = [...document.querySelectorAll(".notice")].some((el) => el.textContent.includes("pen hover"));
      return { shownA, endedB: opsAfter > opsBefore, shownB };
    });
    assert.deepEqual(got, { shownA: true, endedB: true, shownB: true });
  },

  async "a stroke ended by a lost-lift guess resumes from its last point when the same pointer moves on"(page, tools) {
    await long(page, tools);
    const got = await page.evaluate(async () => {
      const stage = document.getElementById("stage");
      stage.setPointerCapture = () => {};
      window.oxnote.setTool("pen");
      const v = window.oxnote.viewer();
      const r = stage.getBoundingClientRect();
      const { notice } = await import("./notices.js");
      const moves = [];
      const origMove = v.pointer_moves.bind(v);
      v.pointer_moves = (n, ...a) => (moves.push(...window.oxnote.movesX(n)), origMove(n, ...a));
      const send = (type, id, pointerType, x, extra = {}) => {
        const e = new PointerEvent(type, {
          pointerId: id, pointerType, clientX: r.left + x, clientY: r.top + 200,
          isPrimary: true, buttons: type === "pointerup" ? 0 : 1, button: type === "pointermove" ? -1 : 0,
          pressure: type === "pointerup" ? 0 : 0.5, bubbles: true, cancelable: true, ...extra,
        });
        e.getCoalescedEvents = () => [e];
        stage.dispatchEvent(e);
      };
      // Case 1: silent pen > 500 ms, mouse click elsewhere, then pen continues moving without lifting
      send("pointerdown", 12, "pen", 100);
      send("pointermove", 12, "pen", 150);
      await new Promise((go) => setTimeout(go, 650));
      document.getElementById("t-hand").dispatchEvent(
        new PointerEvent("pointerdown", { pointerId: 1, pointerType: "mouse", isPrimary: true, buttons: 1, button: 0, bubbles: true }),
      );
      const opsAfterGuess = v.op_count();
      send("pointermove", 12, "pen", 250);
      notice("held while resumed", { about: "resume1" });
      await new Promise((go) => setTimeout(go, 30));
      const shownDuringResume = [...document.querySelectorAll(".notice")].some((el) => el.textContent.includes("resumed"));
      send("pointermove", 12, "pen", 350);
      send("pointerup", 12, "pen", 350);
      await new Promise((go) => setTimeout(go, 30));
      const shownAfterLift = [...document.querySelectorAll(".notice")].some((el) => el.textContent.includes("resumed"));
      const opsAfterResume = v.op_count();
      // Case 2: visibilitychange guess while pen is down, then pen continues moving
      send("pointerdown", 14, "pen", 120);
      send("pointermove", 14, "pen", 160);
      document.dispatchEvent(new Event("visibilitychange"));
      const opsAfterVis = v.op_count();
      send("pointermove", 14, "pen", 260);
      send("pointerup", 14, "pen", 260);
      const opsAfterVisResume = v.op_count();
      v.pointer_moves = origMove;
      return {
        resumedMoves: moves.length,
        grew1: opsAfterResume > opsAfterGuess,
        shownDuringResume,
        shownAfterLift,
        grew2: opsAfterVisResume > opsAfterVis,
      };
    });
    assert.deepEqual(got, { resumedMoves: 5, grew1: true, shownDuringResume: false, shownAfterLift: true, grew2: true });
  },

  "a pointer on the canvas: every state and every event": () => pointers.table(),

  "a pointer on the canvas: random events lose no contact and draw nothing else": () => pointers.randoms([1, 3000], 300),

  async "a stroke that goes on after a wrong guess keeps its tool and loses nothing, whatever came in between"(page, tools) {
    await long(page, tools);
    const got = await page.evaluate(async () => {
      const [stage, v] = [document.getElementById("stage"), window.oxnote.viewer()];
      stage.setPointerCapture = () => {};
      const r = stage.getBoundingClientRect();
      const at = (target, type, id, pointerType, x, extra = {}, samples = null) => {
        const event = (x) => new PointerEvent(`pointer${type}`, {
          pointerId: id, pointerType, clientX: r.left + x, clientY: r.top + 200, isPrimary: true,
          buttons: type === "up" ? 0 : 1, button: type === "move" ? -1 : 0, pressure: type === "up" ? 0 : 0.5,
          bubbles: true, cancelable: true, ...extra,
        });
        const e = event(x);
        e.getCoalescedEvents = () => samples?.map(event) ?? [e];
        target.dispatchEvent(e);
      };
      const send = (...a) => at(stage, ...a);
      const away = () => document.dispatchEvent(new Event("visibilitychange"));
      const log = () => v.changed_files().filter((f) => f.endsWith("jsonl"))
        .flatMap((f) => new TextDecoder().decode(v.file_bytes(f)).trim().split("\n"))
        .map((l) => JSON.parse(l)).flatMap((s) => [s, ...(s.more ?? [])]).map((s) => s.op);
      const moves = [];
      const move = v.pointer_moves.bind(v);
      v.pointer_moves = (n, ...a) => {
        moves.push(...window.oxnote.movesX(n).map((x) => Math.round(x / devicePixelRatio)));
        move(n, ...a);
      };
      const other = (id, type, x, extra) => (send("down", id, type, x, extra), send("up", id, type, x));
      const between = {
        nothing: away,
        eraser: () => (away(), window.oxnote.setTool("eraser")),
        hand: () => (away(), window.oxnote.setTool("hand")),
        colour: () => (away(), v.choose_color("red")),
        palm: () => (away(), send("down", 13, "touch", 310, { width: 90, height: 90 })),
        mouse: () => (away(), other(1, "mouse", 440)),
        hover: () => send("move", 12, "pen", 151, { buttons: 0, pressure: 0 }),
        capture: () => send("lost", 12, "pen", 150),
      };
      const out = {};
      for (const [name, comes] of Object.entries(between)) {
        for (const type of name === "eraser" || name === "hand" ? ["pen", "mouse"] : ["pen"]) {
          window.oxnote.setTool("pen");
          v.choose_color("blue");
          const had = log().length;
          moves.length = 0;
          send("down", 12, type, 100);
          send("move", 12, type, 150);
          if (name === "capture") {
            const e = new PointerEvent("lostpointercapture", { pointerId: 12, pointerType: type, bubbles: true });
            stage.dispatchEvent(e);
          } else comes();
          send("move", 12, type, 250, {}, [200, 220, 250]);
          send("move", 12, type, 350, {}, []);
          send("up", 12, type, 350);
          if (name === "palm") send("up", 13, "touch", 310);
          const ops = log().slice(had);
          const strokes = ops.filter((op) => op.type === "add_strokes").flatMap((op) => op.strokes);
          out[`${name} ${type}`] = [moves.join(" "), ops.filter((op) => op.type === "remove_strokes").length,
            strokes.length, new Set(strokes.map((s) => s.tool + JSON.stringify(s.color))).size];
        }
      }
      // the same id for a contact that began beside the canvas, and a page that changed
      window.oxnote.setTool("pen");
      const none = (comes) => {
        send("down", 12, "pen", 100);
        away();
        comes();
        moves.length = 0;
        send("move", 12, "pen", 250);
        send("up", 12, "pen", 250);
        return moves.length;
      };
      out.reused = none(() => at(document.querySelector("header"), "down", 12, "pen", 0));
      return out;
    });
    const whole = ["150 200 220 250 350", 0, 2, 1];
    assert.deepEqual(got, {
      "nothing pen": whole, "eraser pen": whole, "eraser mouse": whole, "hand pen": whole, "hand mouse": whole,
      "colour pen": whole, "palm pen": whole,
      // the click drew a dot of its own
      "mouse pen": ["150 200 220 250 350", 0, 3, 1],
      // from where it touched again
      "hover pen": ["150 220 250 350", 0, 2, 1],
      "capture pen": whole, reused: 0,
    });
  },

  async "the buttons of the pen do what the shared cases say"(page, tools) {
    await long(page, tools);
    await pointer(page);
    for (const { name, strokes, events } of contract("pen-buttons")) {
      const got = await page.evaluate((events) => {
        const had = window.strokes();
        let down = false;
        const shown = events.map((e, i) => {
          // W3C Pointer Events: an inverted eraser end reports buttons=32, button=5 without bit 0
          const buttons = (e.tip !== "air" && !e.eraser) + 2 * !!e.barrel + 32 * !!e.eraser;
          // one that goes on without landing never lifted: a move without contact only looked like it
          const guess = events[i + 1]?.tip === "on";
          const type = e.lost ? "cancel" : e.tip === "lands" ? "down"
            : e.tip === "air" && down && !buttons && !guess ? "up" : "move";
          down = e.tip !== "air";
          const button = type === "move" ? -1 : e.eraser && !e.barrel ? 5 : 0;
          const more = { buttons, pressure: down ? 0.5 : 0, button, at: e.t };
          window.send(type, 12, "pen", 100 + 40 * i, 200, more);
          return document.getElementById("t-eraser").classList.contains("on");
        });
        return { strokes: window.strokes() - had, shown };
      }, events);
      assert.deepEqual(got, { strokes, shown: events.map((e) => !!e.shows) }, name);
    }
  },

  async "a pen whose side button is told as the right button erases, one pressed in the air does nothing"(page, tools) {
    await long(page, tools);
    await pointer(page);
    const got = await page.evaluate(() => {
      const [air, tip, both, barrel] = [{ buttons: 2, pressure: 0 }, {}, { buttons: 3 }, { buttons: 2 }];
      const runs = {
        air: [["down", { ...air, button: 2 }], ["move", air], ["move", air]],
        "button, tip": [["down", { ...air, button: 2 }], ["move", air], ["move", both], ["move", both], ["move", air]],
        "tip, button": [["down", tip], ["move", both], ["move", both], ["move", air]],
        "both at once": [["down", { ...barrel, button: 2 }], ["move", barrel], ["move", barrel], ["move", barrel]],
        twice: [["down", { ...air, button: 2 }], ["move", both], ["move", both], ["move", air], ["move", both],
          ["move", both]],
        "with Ctrl": [["down", { ...tip, ctrlKey: true }], ["move", { ...tip, ctrlKey: true }]],
        eraser: [["down", { buttons: 32, pressure: 0, button: 5 }], ["move", { buttons: 32, pressure: 0 }]],
      };
      let at = 0;
      return Object.fromEntries(Object.entries(runs).map(([name, events]) => {
        const had = window.strokes();
        window.begun.length = 0;
        const erases = [];
        events.forEach(([type, extra], i) => {
          window.send(type, 12, "pen", 100 + 50 * i, 200, { at: (at += 100), ...extra });
          erases.push(+document.getElementById("t-eraser").classList.contains("on"));
        });
        window.send("up", 12, "pen", 100 + 50 * events.length, 200, { at: (at += 100) });
        erases.push(+document.getElementById("t-eraser").classList.contains("on"));
        return [name, [window.strokes() - had, window.begun.join(" "), erases.join("")]];
      }));
    });
    assert.deepEqual(got, { air: [0, "", "1110"], "button, tip": [0, "200", "111110"],
      "tip, button": [1, "100", "01110"], "both at once": [0, "100", "11110"], twice: [0, "150 300", "1111110"],
      "with Ctrl": [1, "100", "000"], eraser: [0, "", "110"] });
  },

  async "the temporary eraser clears on blur, hidden page, lost capture, non-pen press and read-only open"(page, tools) {
    await long(page, tools);
    await pointer(page);
    const stuck = await page.evaluate(() => {
      const on = () => document.getElementById("t-eraser").classList.contains("on");
      const hoverEraser = () => window.send("move", 12, "pen", 200, 200, { buttons: 2, pressure: 0, at: 10 });
      const out = {};
      for (const [name, fire] of [
        ["blur", () => window.dispatchEvent(new Event("blur"))],
        ["hidden", () => document.dispatchEvent(new Event("visibilitychange"))],
        ["pagehide", () => window.dispatchEvent(new Event("pagehide"))],
      ]) {
        hoverEraser();
        const before = on();
        fire();
        out[name] = [before, on()];
      }
      // lost capture mid-stroke without pointerup
      window.send("down", 12, "pen", 200, 200, { buttons: 3, pressure: 0.5, at: 20 });
      const beforeLost = on();
      document.getElementById("stage").dispatchEvent(new PointerEvent("lostpointercapture",
        { pointerId: 12, pointerType: "pen", bubbles: true }));
      out.lostCapture = [beforeLost, on()];
      // mouse press after stuck hover clears temporary eraser
      hoverEraser();
      const beforeMouse = on();
      window.send("down", 2, "mouse", 220, 200, { buttons: 1, pressure: 0.5, at: 30 });
      window.send("up", 2, "mouse", 220, 200, { buttons: 0, pressure: 0, at: 40 });
      out.mouseDown = [beforeMouse, on()];
      // hover again before opening read-only notebook
      hoverEraser();
      out.beforeReadOnly = on();
      return out;
    });
    assert.deepEqual(stuck, {
      blur: [true, false], hidden: [true, false], pagehide: [true, false],
      lostCapture: [true, false], mouseDown: [true, false], beforeReadOnly: true,
    });
    const path = require("node:path");
    await page.setInputFiles("#pick-files", path.resolve(__dirname, "../../testdata/onenote-rs/New Section 1.one"));
    await page.waitForFunction(() => !window.oxnote.viewer().editable() && !window.oxnote.viewer().opening());
    assert.equal(await page.evaluate(() => document.getElementById("t-eraser").classList.contains("on")), false,
      "read-only open clears temporary eraser");
  },

  async "in-air lost capture and hidden page clear hover and temporary eraser, keeping resumed strokes"(page, tools) {
    await long(page, tools);
    await pointer(page);
    await page.evaluate(() => window.oxnote.viewer().pace_tip(false));
    const state = () => page.evaluate(() => [
      document.getElementById("t-eraser").classList.contains("on"),
      window.oxnote.viewer().previewing(),
    ]);
    // 1. In-air barrel press enters SILENT via near(); lostpointercapture must clear both toolbar and canvas hover
    await page.evaluate(() => window.send("down", 12, "pen", 200, 200, { button: 2, buttons: 2, pressure: 0, at: 10 }));
    await painted(page);
    assert.deepEqual(await state(), [true, true], "in-air barrel shows eraser and hover");
    await page.evaluate(() => document.getElementById("stage").dispatchEvent(
      new PointerEvent("lostpointercapture", { pointerId: 12, pointerType: "pen", bubbles: true }),
    ));
    await painted(page);
    assert.deepEqual(await state(), [false, false], "in-air lost capture clears eraser and hover");
    // hover works again afterwards
    await page.evaluate(() => window.send("move", 12, "pen", 210, 200, { buttons: 0, pressure: 0, at: 20 }));
    await painted(page);
    assert.deepEqual(await state(), [false, true], "hover resumes after in-air lost capture");

    // 2. Hidden page (visibilitychange without blur) clears both toolbar and canvas hover
    await page.evaluate(() => window.send("move", 12, "pen", 220, 200, { buttons: 2, pressure: 0, at: 30 }));
    await painted(page);
    assert.deepEqual(await state(), [true, true], "barrel hover before visibilitychange");
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await painted(page);
    assert.deepEqual(await state(), [false, false], "visibilitychange clears eraser and hover without blur");
    // hover works again afterwards
    await page.evaluate(() => window.send("move", 12, "pen", 230, 200, { buttons: 0, pressure: 0, at: 40 }));
    await painted(page);
    assert.deepEqual(await state(), [false, true], "hover resumes after visibilitychange");

    // 3. Lost capture during a stroke keeps the resumable contact and button history
    const resumed = await page.evaluate(() => {
      const had = window.strokes();
      const lost = () => document.getElementById("stage").dispatchEvent(
        new PointerEvent("lostpointercapture", { pointerId: 12, pointerType: "pen", bubbles: true }),
      );
      window.send("down", 12, "pen", 100, 260, { at: 100 });
      window.send("move", 12, "pen", 150, 260, { at: 200 });
      lost();
      window.send("move", 12, "pen", 200, 260, { at: 300 });
      const same = document.getElementById("t-eraser").classList.contains("on");
      lost();
      window.send("move", 12, "pen", 250, 260, { at: 400, buttons: 3 });
      const erases = document.getElementById("t-eraser").classList.contains("on");
      window.send("up", 12, "pen", 250, 260, { at: 500 });
      return [same, erases, window.strokes() - had];
    });
    assert.deepEqual(resumed, [false, true, 2], "resumed stroke keeps contact and switches on barrel");
  },

  async "pressing or releasing the pen side button while hovering in place updates the canvas hover tip"(page, tools) {
    await long(page, tools);
    await pointer(page);
    const got = await page.evaluate(() => {
      const v = window.oxnote.viewer();
      const calls = [];
      const orig = v.hover.bind(v);
      v.hover = (...a) => (calls.push([a[0], a[1]]), orig(...a));
      window.send("move", 12, "pen", 200, 200, { buttons: 0, pressure: 0, at: 10 });
      const afterMove = calls.slice();
      window.send("down", 12, "pen", 200, 200, { button: 2, buttons: 2, pressure: 0, at: 20 });
      const afterDown = calls.slice();
      window.send("up", 12, "pen", 200, 200, { button: 2, buttons: 0, pressure: 0, at: 30 });
      const afterUp = calls.slice();
      delete v.hover;
      return { afterMove, afterDown, afterUp };
    });
    assert.deepEqual(got, {
      afterMove: [[1, 0]],
      afterDown: [[1, 0], [1, 2]],
      afterUp: [[1, 0], [1, 2], [1, 0]],
    });
  },

  async "a hovering pen keeps its tip when Ctrl is held; a hovering mouse hides it"(page, tools) {
    await long(page, tools);
    await pointer(page);
    await page.evaluate(() => window.oxnote.viewer().pace_tip(false));
    await page.evaluate(() => window.send("move", 1, "mouse", 200, 200, { buttons: 0, pressure: 0, at: 10 }));
    await painted(page);
    assert.equal(await page.evaluate(() => window.oxnote.viewer().previewing()), true, "mouse hovers");
    await page.evaluate(() => window.send("move", 1, "mouse", 205, 200, { buttons: 0, pressure: 0, ctrlKey: true, at: 20 }));
    await painted(page);
    assert.equal(await page.evaluate(() => window.oxnote.viewer().previewing()), false, "mouse hides on Ctrl");
    await page.evaluate(() => window.send("move", 12, "pen", 200, 200, { buttons: 0, pressure: 0, at: 30 }));
    await painted(page);
    assert.equal(await page.evaluate(() => window.oxnote.viewer().previewing()), true, "pen hovers");
    await page.keyboard.down("Control");
    await painted(page);
    assert.equal(await page.evaluate(() => window.oxnote.viewer().previewing()), true, "pen keeps tip on Ctrl keydown");
    await page.evaluate(() => window.send("move", 12, "pen", 205, 200, { buttons: 0, pressure: 0, ctrlKey: true, at: 40 }));
    await painted(page);
    assert.equal(await page.evaluate(() => window.oxnote.viewer().previewing()), true, "pen keeps tip on Ctrl move");
    await page.keyboard.up("Control");
  },

  async "a side button that a guess about the lift hides makes another stroke"(page, tools) {
    await long(page, tools);
    await pointer(page);
    const got = await page.evaluate(() => {
      const had = window.strokes();
      window.send("down", 12, "pen", 100, 200, { at: 100 });
      window.send("move", 12, "pen", 150, 200, { at: 200 });
      document.dispatchEvent(new Event("visibilitychange"));
      window.send("move", 12, "pen", 200, 200, { at: 300 });
      const same = document.getElementById("t-eraser").classList.contains("on");
      document.dispatchEvent(new Event("visibilitychange"));
      window.send("move", 12, "pen", 250, 200, { at: 400, buttons: 3 });
      const erases = document.getElementById("t-eraser").classList.contains("on");
      window.send("up", 12, "pen", 250, 200, { at: 500 });
      return [same, erases, window.strokes() - had];
    });
    // the first two are one contact, the eraser ends on the second one
    assert.deepEqual(got, [false, true, 2]);
  },

  async "the side button of a pen opens no menu; the right button of the mouse does"(page, tools) {
    await long(page, tools);
    const cdp = await page.context().newCDPSession(page);
    const right = async (pointerType, x, y) => {
      for (const type of ["mousePressed", "mouseReleased"]) {
        await cdp.send("Input.dispatchMouseEvent", { type, x, y, button: "right", clickCount: 1, pointerType,
          buttons: type === "mousePressed" ? 2 : 0, force: pointerType === "pen" ? 0.5 : 0 });
      }
      await page.waitForTimeout(100);
      return page.locator("#menu").count();
    };
    for (const where of ["#canvas", "#tree .page"]) {
      const at = await middle(page, where);
      assert.equal(await right("pen", ...at), 0, where);
      assert.equal(await right("mouse", ...at), 1, where);
      await page.keyboard.press("Escape");
    }
  },

  async "choosing the page that is open leaves the stroke alone"(page, tools) {
    await long(page, tools);
    await pointer(page);
    const got = await page.evaluate(() => {
      const had = window.strokes();
      window.send("down", 12, "pen", 100, 200);
      window.send("move", 12, "pen", 150, 200);
      document.querySelector("#tree .page.selected").click();
      const during = window.strokes() - had;
      window.send("move", 12, "pen", 250, 200);
      window.send("up", 12, "pen", 250, 200);
      return [during, window.strokes() - had, window.begun.join(" "), window.oxnote.viewer().opening()];
    });
    assert.deepEqual(got, [0, 1, "100", false]);
  },

  async "a stroke that goes on stops the page, and draws no line from where the page was"(page, tools) {
    await long(page, tools);
    await pointer(page);
    const got = await page.evaluate(async () => {
      const v = window.oxnote.viewer();
      const view = () => JSON.parse(v.view_state());
      const away = () => document.dispatchEvent(new Event("visibilitychange"));
      const silent = () => {
        window.begun.length = 0;
        window.send("down", 12, "pen", 100, 200);
        away();
      };
      silent();
      const y = view().y;
      v.scroll_to(view().x, y + 100);
      window.send("move", 12, "pen", 250, 200);
      window.send("up", 12, "pen", 250, 200);
      const scrolled = [view().y > y, window.begun.join(" ")];
      silent();
      // a notch of the wheel glides
      v.wheel(0, 120, 0, false, false, false, 300, 300, -120);
      const glides = view().animating;
      window.send("move", 12, "pen", 250, 200);
      const stopped = !view().animating;
      window.send("up", 12, "pen", 250, 200);
      const glided = [glides, stopped, window.begun.join(" ")];
      // a page that opens keeps a pinch for later: the view does not show yet that it moves
      silent();
      v.opening = () => true;
      window.send("move", 12, "pen", 250, 200);
      delete v.opening;
      window.send("up", 12, "pen", 250, 200);
      return { scrolled, glided, opening: window.begun.join(" ") };
    });
    assert.deepEqual(got, { scrolled: [true, "100 250"], glided: [true, true, "100 250"], opening: "100 250" });
  },

  async "a finger that stays down does not move the page that opens"(page, tools) {
    await long(page, tools);
    await page.click("#new-page");
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
    await pointer(page);
    await page.evaluate(() => {
      window.oxnote.viewer().set_touch_mode("pan");
      window.send("down", 20, "touch", 200, 400);
      window.send("move", 20, "touch", 200, 390);
    });
    await page.evaluate(() => document.querySelector("#tree .page").click());
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
    const got = await page.evaluate(() => {
      const before = window.oxnote.viewer().view_state();
      window.send("move", 20, "touch", 200, 200);
      window.send("up", 20, "touch", 200, 200);
      const same = window.oxnote.viewer().view_state() === before;
      window.send("down", 21, "touch", 200, 400);
      window.send("move", 21, "touch", 200, 200);
      return [same, window.oxnote.viewer().view_state() === before];
    });
    assert.deepEqual(got, [true, false], "the next one does");
  },

  async "a finger's stroke that goes on stays one if touch pans by now"(page, tools) {
    await long(page, tools);
    await pointer(page);
    const got = await page.evaluate(() => {
      const v = window.oxnote.viewer();
      v.set_touch_mode("draw");
      const had = window.strokes();
      const view = v.view_state();
      window.send("down", 20, "touch", 100, 300);
      window.send("move", 20, "touch", 150, 300);
      document.dispatchEvent(new Event("visibilitychange"));
      v.set_touch_mode("pan");
      window.send("move", 20, "touch", 250, 300);
      window.send("move", 20, "touch", 350, 300);
      window.send("up", 20, "touch", 350, 300);
      return [window.strokes() - had, v.view_state() === view, v.touch_draws()];
    });
    assert.deepEqual(got, [2, true, false]);
  },

  async "a press that closes a menu ends what its pointer did before"(page, tools) {
    await long(page, tools);
    const { x, y } = await box(page, "#canvas");
    await page.mouse.move(x + 200, y + 200);
    await page.mouse.down();
    await page.mouse.move(x + 260, y + 200);
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    const drawn = await page.evaluate(async () => {
      const v = window.oxnote.viewer();
      (await import("./menu.js")).openMenu([{ label: "One", run() {} }], { x: 5, y: 5, label: "Test" });
      const stage = document.getElementById("stage");
      const r = stage.getBoundingClientRect();
      const send = (type) => stage.dispatchEvent(new PointerEvent(`pointer${type}`, { pointerId: 1,
        pointerType: "mouse", buttons: 1, clientX: r.left + 400, clientY: r.top + 300, bubbles: true, isPrimary: true }));
      send("down");
      // the menu lets go of the press when the window does
      window.dispatchEvent(new Event("blur"));
      const before = v.op_count();
      send("move");
      return [document.getElementById("menu"), v.op_count() - before];
    });
    assert.deepEqual(drawn, [null, 0]);
    const before = await ops(page);
    await page.mouse.up();
    assert.equal(await ops(page), before);
  },

  async "a hovering pen leaves a mouse that drags a scroll bar alone, its press does not"(page, tools) {
    await long(page, tools);
    const b = await box(page, "#canvas");
    const at = (y) => page.mouse.move(b.x + b.width - 5, b.y + y);
    const pen = (type, buttons) => page.evaluate(([type, buttons]) => {
      document.getElementById("stage").setPointerCapture = () => {};
      document.getElementById("stage").dispatchEvent(new PointerEvent(type, { pointerId: 18, pointerType: "pen",
        buttons, pressure: buttons / 2, clientX: 500, clientY: 320, bubbles: true, isPrimary: true }));
    }, [type, buttons]);
    await at(30);
    await page.waitForSelector("#over .bar.down.on");
    await page.mouse.down();
    await at(55);
    await painted(page);
    const first = (await view(page)).y;
    await pen("pointermove", 0);
    await at(125);
    await painted(page);
    const second = (await view(page)).y;
    assert.ok(second > first && first > 0, `${first} to ${second}`);
    await pen("pointerdown", 1);
    await pen("pointerup", 0);
    await at(205);
    await painted(page);
    assert.equal((await view(page)).y, second);
    await page.mouse.up();
  },

  async "a scroll bar drag whose release was missed does not scroll on hover or swallow the next stroke"(page, tools) {
    await long(page, tools);
    await page.evaluate(() => window.oxnote.setTool("pen"));
    const b = await box(page, "#canvas");
    await page.mouse.move(b.x + b.width - 5, b.y + 30);
    await page.waitForSelector("#over .bar.down.on");
    await page.mouse.down();
    const startY = (await view(page)).y;
    await page.evaluate(() => {
      window.__deaf = true;
      for (const t of ["pointerup", "lostpointercapture", "pointercancel"]) {
        window.addEventListener(t, (e) => window.__deaf && e.stopImmediatePropagation(), true);
      }
    });
    await page.mouse.up();
    await page.evaluate(() => (window.__deaf = false));
    // Hover over canvas without buttons: must not scroll and must clear .held
    await page.mouse.move(b.x + 320, b.y + 320);
    await painted(page);
    assert.equal((await view(page)).y, startY, "hover does not scroll");
    assert.equal(await page.locator("#over .bar.down.held").count(), 0, "stale drag cleared");
    // Drawing next stroke must record its ink
    const before = await ops(page);
    await page.mouse.down();
    await page.mouse.move(b.x + 480, b.y + 400, { steps: 5 });
    await page.mouse.up();
    assert.ok((await ops(page)) > before, "next stroke is not swallowed");
  },

  async "deleting the open page ends a scroll bar drag even when the next page takes the same index"(page, tools) {
    await long(page, tools);
    await page.click("#new-page");
    await page.keyboard.press("Escape");
    await page.locator("#tree .page").first().click();
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
    const b = await box(page, "#canvas");
    await page.mouse.move(b.x + b.width - 5, b.y + 30);
    await page.waitForSelector("#over .bar.down.on");
    await page.mouse.down();
    await page.locator("#tree .page").first().focus();
    await page.keyboard.press("Delete");
    await page.waitForSelector("#ask[open]");
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Enter");
    await page.waitForSelector("#ask", { state: "hidden" });
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
    await painted(page);
    const yAfterDelete = (await view(page)).y;
    await page.mouse.move(b.x + b.width - 5, b.y - 50, { steps: 4 });
    await painted(page);
    assert.equal((await view(page)).y, yAfterDelete, "old drag does not scroll the new page");
    await page.mouse.up();
  },

  async "a pen taking over from a touch keeps notices held until the pen lifts"(page, tools) {
    await long(page, tools);
    const got = await page.evaluate(async () => {
      const stage = document.getElementById("stage");
      stage.setPointerCapture = () => {};
      window.oxnote.setTool("pen");
      const r = stage.getBoundingClientRect();
      const send = (type, id, pointerType, x) => {
        const e = new PointerEvent(type, {
          pointerId: id, pointerType, clientX: r.left + x, clientY: r.top + 200,
          isPrimary: true, buttons: type === "pointerup" ? 0 : 1, button: type === "pointermove" ? -1 : 0,
          pressure: type === "pointerup" ? 0 : 0.5, bubbles: true, cancelable: true,
        });
        e.getCoalescedEvents = () => [e];
        stage.dispatchEvent(e);
      };
      const { notice } = await import("./notices.js");
      const shown = () => document.getElementById("notices").textContent.includes("Pending takeover");
      send("pointerdown", 8, "touch", 100);
      notice("Pending takeover", { about: "takeover" });
      const a = shown();
      send("pointerdown", 12, "pen", 130);
      send("pointermove", 12, "pen", 200);
      const b = shown();
      send("pointerup", 12, "pen", 200);
      const c = shown();
      return [a, b, c];
    });
    assert.deepEqual(got, [false, false, true]);
  },

  async "scroll bars move by transforms alone and take no pointer themselves"(page, tools) {
    await long(page, tools);
    assert.ok(await page.$$eval("#over, #over .bar, #over .bar *", (els) =>
      els.every((el) => getComputedStyle(el).pointerEvents === "none")));
    await wheel(page, 50);
    await page.waitForSelector("#over .bar.down.on");
    await page.evaluate(() => {
      window.__styles = [];
      new MutationObserver((all) => all.forEach((m) => window.__styles.push(m.target.getAttribute("style"))))
        .observe(document.getElementById("over"), { subtree: true, attributeFilter: ["style"] });
    });
    for (let i = 0; i < 5; i++) await wheel(page, 60);
    await page.waitForFunction(() => window.__styles.length > 0);
    const styles = await page.evaluate(() => window.__styles);
    assert.ok(styles.every((s) => /^transform: translate[XY]\([^)]+\);$/.test(s)), styles.join(" "));
  },

  async "a mouse near the edge drags the scroll bar; a pen and a finger write there"(page, tools) {
    await long(page, tools);
    const { x, y, width, height } = await box(page, "#canvas");
    await page.mouse.move(x + width - 5, y + height / 2);
    await page.waitForSelector("#over .bar.down.on");
    await page.waitForTimeout(1500);
    assert.deepEqual((await bars(page)).includes("down"), true, "it stays while the mouse is near");
    const from = await view(page);
    const before = await ops(page);
    await drag(page, [x + width - 5, y + 20], [x + width - 5, y + 120]);
    await painted(page);
    const to = await view(page);
    assert.ok(to.y > from.y, `${from.y} to ${to.y}`);
    assert.equal(to.x, from.x);
    assert.equal(await ops(page), before, "and draws nothing");
    await page.waitForSelector("#over .bar.down.on");
    const thumb = await page.evaluate(() => {
      const [from, to] = ["b", "i"].map((el) => document.querySelector(`#over .down ${el}`).getBoundingClientRect());
      return (from.top + to.bottom) / 2;
    });
    const cdp = await page.context().newCDPSession(page);
    const pen = (type, dx) => cdp.send("Input.dispatchMouseEvent", { type, x: x + width - 6 - dx, y: thumb + dx,
      button: "left", buttons: type === "mouseReleased" ? 0 : 1, pointerType: "pen", clickCount: 1 });
    await pen("mousePressed", 0);
    for (let i = 1; i < 6; i++) await pen("mouseMoved", i * 6);
    await pen("mouseReleased", 30);
    await page.waitForTimeout(200);
    assert.ok((await ops(page)) > before, "the pen writes");
    assert.deepEqual(await view(page), to);
  },

  async "a drag of the scroll bar ends with its page"(page, tools) {
    await long(page, tools);
    await page.click("#new-page");
    await page.keyboard.type("Other");
    await page.keyboard.press("Enter");
    const first = page.locator("#tree .page").first();
    await first.click();
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
    const { x, y, width } = await box(page, "#canvas");
    await page.mouse.move(x + width - 5, y + 100);
    await page.waitForSelector("#over .bar.down.on");
    await page.mouse.move(x + width - 5, y + 20);
    await page.mouse.down();
    await page.mouse.move(x + width - 5, y + 40);
    assert.equal(await page.locator("#over .held").count(), 1);
    // the same page again: its bar would take the drag as well
    for (const target of [page.locator("#tree .page", { hasText: /^Other$/ }), first]) {
      await target.evaluate((el) => el.click());
      await page.waitForFunction(() => !window.oxnote.viewer().opening());
    }
    await painted(page);
    const before = [await view(page), await ops(page)];
    await page.mouse.move(x + width - 5, y + 300, { steps: 4 });
    assert.equal(await page.locator("#over .held").count(), 0);
    assert.deepEqual([await view(page), await ops(page)], before, "the pointer does nothing until it lifts");
    await page.mouse.up();
    await page.mouse.move(x + width - 5, y + 20);
    await page.waitForSelector("#over .bar.down.on");
    await drag(page, [x + width - 5, y + 20], [x + width - 5, y + 120]);
    assert.ok((await view(page)).y > before[0].y, "the next press drags again");
  },

  async "the selected tool is filled, without a line at its edge, and the page stays where it is"(page, tools) {
    await long(page, tools);
    const before = await box(page, "#canvas");
    const fills = new Set();
    for (const tool of ["hand", "pen", "pencil", "marker", "eraser", "lasso", "text"]) {
      await page.click(`#t-${tool}`);
      const style = await page.locator(`#t-${tool}`).evaluate((el) => {
        el.getAnimations().forEach((a) => a.finish());
        const s = getComputedStyle(el);
        return { fill: s.backgroundColor, line: [s.borderBottomWidth, s.borderLeftWidth, s.boxShadow].join(" "),
          after: getComputedStyle(el, "::after").content };
      });
      assert.notEqual(style.fill, "rgba(0, 0, 0, 0)", tool);
      assert.ok(/^0px 0px (none|rgb)/.test(style.line) && !/inset/.test(style.line), style.line);
      fills.add(style.fill);
      assert.deepEqual(await box(page, "#canvas"), before, tool);
    }
    assert.equal(fills.size, 1);
  },

  async "what the filter found is readable on every row, in both themes"(page) {
    await list(page, [{ id: "s", label: "Match section", depth: 0, page: null },
      { id: "a", label: "Match", depth: 1, page: 0 }, { id: "b", label: "Match too", depth: 1, page: 1 }], { mark: 0 });
    await page.fill("#filter", "match");
    const got = {};
    for (const theme of ["dark", "light"]) {
      await page.evaluate((theme) => (document.documentElement.dataset.theme = theme), theme);
      for (const [state, index] of [["heading", 0], ["selected", 1], ["normal", 2], ["hover", 2]]) {
        const row = page.locator("#tree .entry").nth(index);
        if (state === "hover") await row.hover();
        else await page.mouse.move(700, 500);
        await page.waitForTimeout(250);
        got[`${theme} ${state}`] = await row.locator("mark").evaluate((el) => {
          const ctx = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true });
          const read = () => [...ctx.getImageData(0, 0, 1, 1).data.slice(0, 3)];
          const paint = (color) => (ctx.fillStyle = color, ctx.fillRect(0, 0, 1, 1));
          const up = [];
          for (let p = el; p; p = p.parentElement) up.unshift(getComputedStyle(p).backgroundColor);
          up.slice(0, -1).forEach(paint);
          const row = read();
          paint(up.at(-1));
          const back = read();
          paint(getComputedStyle(el).color);
          const light = (rgb) => rgb.map((v) => v / 255)
            .map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4))
            .reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
          const ratio = (a, b) => {
            const [x, y] = [light(a), light(b)].sort((p, q) => q - p);
            return (x + 0.05) / (y + 0.05);
          };
          return [ratio(read(), back), ratio(back, row)].map((v) => Number(v.toFixed(2)));
        });
      }
    }
    const low = Object.entries(got).filter(([, [text, mark]]) => text < 4.5 || mark < 1.15);
    assert.deepEqual(low, [], JSON.stringify(got));
  },

  async "the mark of a section is seen in every colour, in both themes"(page) {
    const colors = ["#000000", "#ffffff", "#ffff00", "#0000ff", "#1f2e5a", "#f5f96f", "#8aa8e4", "#e1a2a2", "#7f7f7f",
      "#00ff00", "#800000", null];
    await list(page, colors.map((color, i) => ({ id: `s${i}`, label: `S${i}`, depth: 0, page: null, color })));
    for (const theme of ["dark", "light"]) {
      const got = await page.evaluate((theme) => {
        document.documentElement.dataset.theme = theme;
        const ctx = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true });
        const read = (color) => {
          ctx.fillStyle = color;
          ctx.fillRect(0, 0, 1, 1);
          return [...ctx.getImageData(0, 0, 1, 1).data.slice(0, 3)];
        };
        const root = getComputedStyle(document.documentElement);
        const grounds = ["--rail", "--hover"].map((name) => read(root.getPropertyValue(name)));
        return [...document.querySelectorAll("#tree .section > .kind")].map((el) => ({
          fill: read(getComputedStyle(el, "::before").backgroundColor),
          edge: read(getComputedStyle(el, "::after").backgroundColor), grounds }));
      }, theme);
      const light = (rgb) => rgb.map((v) => v / 255)
        .map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4))
        .reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
      const ratio = (a, b) => {
        const [x, y] = [light(a), light(b)].sort((p, q) => q - p);
        return (x + 0.05) / (y + 0.05);
      };
      assert.equal(got.length, colors.length);
      got.forEach(({ fill, edge, grounds }, i) => {
        const hex = `#${fill.map((v) => v.toString(16).padStart(2, "0")).join("")}`;
        if (colors[i]) assert.equal(hex, colors[i], "filled in its own colour");
        const low = Math.min(...grounds.map((ground) => ratio(edge, ground)));
        assert.ok(low >= 3, `${theme} ${colors[i]}: ${low.toFixed(2)}`);
      });
    }
  },

  async "colours have the contrast that reading needs, in both themes"(page) {
    await list(page, [{ id: "s", kind: "section", label: "S", depth: 0, page: null, color: null },
      { id: "a", kind: "page", label: "A", depth: 1, page: 0 }], { mark: 0 });
    for (const theme of ["dark", "light"]) {
      const c = await page.evaluate((theme) => {
        document.documentElement.dataset.theme = theme;
        const ctx = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true });
        const read = (name) => {
          ctx.fillStyle = getComputedStyle(document.documentElement).getPropertyValue(`--${name}`).trim();
          ctx.fillRect(0, 0, 1, 1);
          return [...ctx.getImageData(0, 0, 1, 1).data.slice(0, 3)];
        };
        return Object.fromEntries(["rail", "panel", "raised", "fg", "dim", "hover", "sel", "on", "edge", "accent",
          "warn", "bad"].map((n) => [n, read(n)]));
      }, theme);
      const light = (rgb) => rgb.map((v) => v / 255)
        .map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4))
        .reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
      const ratio = (a, b) => {
        const [x, y] = [light(c[a]), light(c[b])].sort((p, q) => q - p);
        return (x + 0.05) / (y + 0.05);
      };
      const text = [["on", "sel"], ["fg", "hover"],
        ...["fg", "dim"].flatMap((t) => ["rail", "panel", "raised"].map((b) => [t, b])), ["dim", "hover"],
        ["accent", "panel"], ["accent", "raised"], ["warn", "panel"], ["bad", "panel"], ["bad", "raised"]];
      const marks = ["rail", "panel", "raised"].map((b) => ["edge", b]);
      const low = [...text.map((p) => [...p, 4.5]), ...marks.map((p) => [...p, 3])]
        .map(([a, b, need]) => [a, b, need, ratio(a, b)]).filter(([, , need, got]) => got < need);
      assert.deepEqual(low.map(([a, b, , got]) => `${theme}: ${a} on ${b} ${got.toFixed(2)}`), []);
      if (theme === "dark") {
        for (const grey of ["rail", "panel", "raised", "fg", "dim", "hover", "sel"]) {
          assert.ok(Math.max(...c[grey]) - Math.min(...c[grey]) <= 6, `${grey} is a neutral grey: ${c[grey]}`);
        }
      }
    }
  },

  async "sync acknowledgements without Web Locks only add entries, so no tab can lose one of another"(page, tools) {
    await long(page, tools);
    const stored = () => page.evaluate(() => Object.fromEntries(Object.entries(localStorage)
      .filter(([k]) => k.startsWith("oxnote-seen-conflicts/"))));
    const before = await page.evaluate(() => {
      Object.defineProperty(navigator, "locks", { value: undefined });
      const v = window.oxnote.viewer();
      const key = "oxnote-seen-conflicts/" + v.notebook_id();
      const seen = (hex) => JSON.stringify({ ids: [hex.repeat(32)] });
      const entries = { [key]: seen("a"), [key + "/other"]: seen("b") };
      for (const [k, value] of Object.entries(entries)) localStorage.setItem(k, value);
      const set = v.set_seen_conflicts.bind(v);
      v.set_seen_conflicts = (json) => {
        window.loadedSeen = JSON.parse(json).ids;
        set(json);
      };
      return entries;
    });
    await long(page, tools);
    assert.deepEqual(await page.evaluate(() => window.loadedSeen), ["a".repeat(32), "b".repeat(32)]);
    assert.deepEqual(await stored(), before, "opening leaves every entry");
    await page.evaluate(() => {
      const v = window.oxnote.viewer();
      const original = v.sync_status.bind(v);
      v.presented_conflicts = () => JSON.stringify({ ids: ["c".repeat(32)] });
      v.sync_status = (...args) => JSON.stringify({
        ...JSON.parse(original(...args)), state: "lost_edits", can_mark_seen: true,
        actions: [{ id: "mark_seen", icon: "check", label: "Mark as seen" }],
      });
    });
    await page.click("#sync-button");
    await page.click("#menu button");
    await page.waitForFunction(() => Object.keys(localStorage)
      .filter((k) => k.startsWith("oxnote-seen-conflicts/")).length === 3);
    const after = await stored();
    for (const [k, value] of Object.entries(before)) assert.equal(after[k], value, "marking leaves every entry");
    const added = Object.keys(after).find((k) => !(k in before));
    assert.deepEqual(JSON.parse(after[added]).ids, ["c".repeat(32)]);
  },

  async "sync acknowledgement reports a storage failure, recovers from bad keys and folds separate keys"(page, tools) {
    await long(page, tools);
    const key = await page.evaluate(() => {
      const v = window.oxnote.viewer();
      const original = v.sync_status.bind(v);
      const key = "oxnote-seen-conflicts/" + v.notebook_id();
      const seen = (hex) => JSON.stringify({ ids: [hex.repeat(32)] });
      // Pause the store so problems() > 0 and pruning keeps stored IDs across tabs while incomplete.
      v.pause("offline");
      v.presented_conflicts = () => seen("a");
      v.sync_status = (...args) => JSON.stringify({
        ...JSON.parse(original(...args)), state: "lost_edits", can_mark_seen: true,
        actions: [{ id: "mark_seen", icon: "check", label: "Mark as seen" }],
      });
      // Corrupt base value + one bad extra key + one good extra key written without Web Locks.
      localStorage.setItem(key, "broken");
      localStorage.setItem(key + "/bad", '["' + "c".repeat(32) + '"]');
      localStorage.setItem(key + "/good", seen("b"));
      const store = Storage.prototype.setItem;
      Storage.prototype.setItem = function(k, value) {
        if (k.startsWith("oxnote-seen-conflicts")) {
          Storage.prototype.setItem = store;
          throw new DOMException("quota reached", "QuotaExceededError");
        }
        store.call(this, k, value);
      };
      return key;
    });
    const mark = async () => {
      await page.click("#sync-button");
      await page.click("#menu button");
    };
    await mark();
    await page.waitForFunction(() => document.body.textContent.includes("quota reached"), null, { timeout: 2500 });
    assert.equal(await page.evaluate((k) => localStorage.getItem(k), key), "broken");
    assert.ok(await page.evaluate((k) => localStorage.getItem(k + "/good") !== null, key));
    await mark();
    await page.waitForFunction((k) => {
      try { return JSON.parse(localStorage.getItem(k)).ids.length === 2; } catch { return false; }
    }, key);
    const after = await page.evaluate((k) => ({
      ids: JSON.parse(localStorage.getItem(k)).ids,
      extras: Object.keys(localStorage).filter((x) => x.startsWith(k + "/")),
    }), key);
    assert.deepEqual(after, { ids: ["a".repeat(32), "b".repeat(32)], extras: [] });
  },

  async "sync icon click, right click, long press and keyboard open the sync card and Show details opens the panel"(
    page,
    tools,
  ) {
    await long(page, tools);
    // Click opens sync card
    await page.click("#sync-button");
    await page.waitForSelector("#menu");
    assert.equal(await page.locator("#menu .say strong").textContent(), "Up to date");
    assert.match(await page.locator("#menu .say").textContent(), /Your changes are saved/);
    assert.equal(await page.locator("#menu button").last().textContent(), "Show details");
    assert.equal(await page.getAttribute("#sync-button", "aria-expanded"), "true");
    assert.equal(await page.getAttribute("#sync-button", "aria-controls"), "menu");
    // Clicking sync button again closes card
    await page.click("#sync-button");
    assert.equal(await page.locator("#menu").count(), 0);
    // Right click opens sync card
    await page.locator("#sync-button").click({ button: "right" });
    await page.waitForSelector("#menu");
    assert.equal(await page.locator("#menu .say strong").textContent(), "Up to date");
    // Clicking Show details opens #sync panel
    await page.locator("#menu button").last().click();
    await page.waitForSelector("#sync:not([hidden])");
    assert.equal(await page.locator("#menu").count(), 0);
    await page.click("#close-sync");
    const send = await touches(page);
    const [x, y] = await middle(page, "#sync-button");
    await send("touchStart", [x, y]);
    await page.waitForSelector("#menu");
    await send("touchEnd");
    await page.waitForTimeout(100);
    assert.equal(await page.locator("#menu").count(), 1, "release does not dismiss the held card");
    await page.keyboard.press("Escape");
    // Keyboard ContextMenu opens card and Escape restores focus; Enter also focuses the first item
    await page.locator("#sync-button").focus();
    await page.keyboard.press("Enter");
    await page.waitForSelector("#menu");
    assert.equal(await page.evaluate(() => document.activeElement?.closest("#menu button") !== null), true,
      "Enter on sync button focuses the first card item");
    await page.keyboard.press("Escape");
    assert.equal(await page.evaluate(() => document.activeElement.id), "sync-button");
    await page.keyboard.press("ContextMenu");
    await page.waitForSelector("#menu");
    await page.keyboard.press("Escape");
    assert.equal(await page.locator("#menu").count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement.id), "sync-button");
  },

  async "touch switch right click, 500 ms long press and keyboard open the choices without clicking"(page, tools) {
    await long(page, tools);
    // Right click opens touch menu with Automatic (two lines), Finger draws, Finger moves the page, Open in Settings
    await page.locator("#touch").click({ button: "right" });
    await page.waitForSelector("#menu");
    const menuInfo = await page.evaluate(() => ({
      say: document.querySelector("#menu .say")?.textContent.trim(),
      items: [...document.querySelectorAll("#menu button")].map((b) => ({
        label: b.querySelector(".text")?.textContent,
        more: b.querySelector("small")?.textContent ?? null,
        checked: b.getAttribute("aria-checked"),
        hasTick: !!b.querySelector(".tick-end"),
      })),
    }));
    assert.match(menuInfo.say, /What one finger does on the page/);
    assert.deepEqual(menuInfo.items, [
      { label: "Automatic", more: "Draws until you use a pen", checked: "true", hasTick: true },
      { label: "Finger draws", more: null, checked: "false", hasTick: false },
      { label: "Finger moves the page", more: null, checked: "false", hasTick: false },
      { label: "Open in Settings…", more: null, checked: null, hasTick: false },
    ]);
    // the two lines stand together in the middle of their entry
    const [above, between, below] = await page.evaluate(() => {
      const more = document.querySelector("#menu small");
      const [row, first, second] = [more.closest("button"), more.previousElementSibling, more].map((el) =>
        el.getBoundingClientRect());
      return [first.top - row.top, second.top - first.bottom, row.bottom - second.bottom];
    });
    assert.ok(between < 3, `no gap between the two lines: ${between}`);
    assert.ok(Math.abs(above - below) < 2, `as much room above as below: ${above}, ${below}`);
    // Choose "Finger moves the page"
    await page.locator("#menu button", { hasText: "Finger moves the page" }).click();
    assert.equal(await page.getAttribute("#touch", "aria-pressed"), "false");
    assert.equal(await page.getAttribute("#touch", "data-mode"), "pan");

    await page.locator("#touch").focus();
    await page.keyboard.press("Shift+F10");
    await page.waitForSelector("#menu");
    assert.equal(await page.getAttribute("#touch", "aria-expanded"), "true");
    await page.keyboard.press("Escape");
    assert.equal(await page.evaluate(() => document.activeElement.id), "touch");
    assert.equal(await page.getAttribute("#touch", "aria-expanded"), "false");

    // 500 ms touch long press opens menu and MUST NOT also toggle the touch button
    const send = await touches(page);
    const [tx, ty] = await middle(page, "#touch");
    await send("touchStart", [tx, ty]);
    await page.waitForSelector("#menu");
    await send("touchEnd");
    await page.waitForTimeout(100);
    assert.equal(await page.locator("#menu").count(), 1, "long press opened touch menu");
    assert.equal(await page.getAttribute("#touch", "data-mode"), "pan", "long press did not also click");
    // Open in Settings navigates to Writing
    await page.locator("#menu button", { hasText: "Open in Settings…" }).click();
    await page.waitForSelector("#settings[open]");
    assert.equal(await page.locator('#categories [aria-current="true"]').getAttribute("data-category"), "writing");
    await page.keyboard.press("Escape");
  },
};

module.exports = async (tools) => {
  await runCases({ ...cases, ...keys.cases, ...text.cases }, tools);
  await require("./controls.js")(tools);
};
