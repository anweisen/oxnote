const assert = require("node:assert/strict");
const { cpus } = require("node:os");

const section = (id, label = id) => ({ id, label, depth: 0 });
const pagesOf = (id, count) => Array.from({ length: count }, (_, i) => ({ id: id + i, label: id + i, depth: 1 }));

// shows these rows, all expanded, those without children numbered as pages, and marks page `mark`
function show(page, rows, { refresh = false, mark = -1 } = {}) {
  let count = 0;
  return list(page, rows.map((row) => ({ ...row, page: row.depth ? count++ : null })), { refresh, mark });
}

function list(page, rows, { refresh = false, mark = -1, name = "" } = {}) {
  const kind = (row) => row.kind ?? (row.page === null ? "section" : "page");
  return page.evaluate(async ([rows, refresh, mark, name]) => {
    const { foldAll, outline, markPage } = await import("./tree.js");
    outline(rows, markPage, { refresh, name });
    if (!refresh) foldAll(false);
    markPage(mark);
  }, [rows.map((row) => ({ ...row, kind: kind(row) })), refresh, mark, name]);
}

const focused = (page) => page.evaluate(() => {
  const el = document.activeElement;
  return { id: el.id, text: el.closest("#tree") && el.textContent, top: el.getBoundingClientRect().top };
});
// a frame, so that what observers and scroll events do is done
// a worker's beats do not wait for the page's frames, nor these for the canvas
const painted = (page) => page.evaluate(async () => {
  const { presenter, framePending } = window.oxnote;
  const { frames } = presenter.stats();
  do await new Promise(requestAnimationFrame);
  while (presenter.far() && framePending() && presenter.stats().frames === frames);
  await new Promise((go) => setTimeout(go));
});
const treeTexts = (page) => page.$$eval("#tree .entry", (els) => els.map((el) => el.textContent));
const ops = (page) => page.evaluate(() => window.oxnote.viewer().op_count());

// each on a page of its own
const cases = {
  async "safe areas keep controls reachable and leave the page edge to edge"(page) {
    await page.emulateMedia({ reducedMotion: "reduce" });
    for (const [width, height, top, side, bottom] of [[390, 844, 54, 0, 34], [844, 390, 0, 47, 21], [390, 664, 0, 0, 0]]) {
      await page.setViewportSize({ width, height });
      await page.evaluate(([t, s, b]) => {
        const style = document.documentElement.style;
        style.setProperty("--safe-top", t + "px");
        style.setProperty("--safe-left", s + "px");
        style.setProperty("--safe-right", s + "px");
        style.setProperty("--safe-bottom", b + "px");
      }, [top, side, bottom]);
      const safe = async (selector) => {
        const r = await page.locator(selector).boundingBox();
        assert(r && r.x >= side && r.y >= top && r.x + r.width <= width - side && r.y + r.height <= height - bottom,
          selector + " outside safe area: " + JSON.stringify(r));
      };
      await safe("#navigation");
      await safe("#settings-button");
      await safe("#over");
      const canvas = await page.locator("#canvas").boundingBox();
      assert.equal(canvas.y + canvas.height, height);
      await page.locator("#settings-button").click();
      await safe("#close-settings");
      await safe("#options");
      if (top) {
        await page.evaluate(() => document.documentElement.style.setProperty("--keyboard", "320px"));
        const options = await page.locator("#options").boundingBox();
        assert.equal(options.y + options.height, height - 320);
        await page.evaluate(() => document.documentElement.style.removeProperty("--keyboard"));
      }
      await page.locator("#close-settings").click();
      if (width < 672) {
        await page.locator("#more").click();
        await safe("#menu");
        await page.keyboard.press("Escape");
      }
    }
    assert.match(await page.locator('meta[name="viewport"]').getAttribute("content"), /viewport-fit=cover/);
  },

  async "under the floating bar of Safari the page and the list go on, and what they hold scrolls clear of it"(page) {
    await page.emulateMedia({ reducedMotion: "reduce" });
    // an iPhone 12 mini with the bar open: 812 high, of which the window has 714 and would have 754
    const [width, height, beyond, beside, below] = [375, 714, 98, 40, 80];
    await page.setViewportSize({ width, height });
    await page.evaluate(([b, beside, below]) => {
      const { style } = document.documentElement;
      style.setProperty("--safe-top", "50px");
      style.setProperty("--beyond", b + "px");
      style.setProperty("--beside-bar", beside + "px");
      style.setProperty("--below-bar", below + "px");
      style.setProperty("--corner", "18px");
    }, [beyond, beside, below]);
    await show(page, [section("a"), ...pagesOf("a", 60)]);
    const end = (selector) => page.$eval(selector, (el) => Math.round(el.getBoundingClientRect().bottom));
    assert.equal(await end("#canvas"), height + beyond);
    assert.equal(await end(".bar.down"), height + beside - 12);
    // between the address bar, which ends at 778, and the line for going home, which begins at 799
    const across = await page.$eval(".bar.across", (el) => el.getBoundingClientRect().toJSON());
    assert.ok(across.top > 778 && across.bottom < 799 && across.left === 18 && across.right === width - 18, JSON.stringify(across));
    assert.equal(await end("#notices"), height - 14);
    if (!await page.locator("#pane").isVisible()) await page.click("#navigation");
    assert.equal(await end("#pane"), height + beyond);
    await page.$eval("#tree", (el) => { el.scrollTop = el.scrollHeight; });
    await painted(page);
    await page.waitForFunction(() => [...document.querySelectorAll("#tree .page")].at(-1)?.textContent.includes("59"));
    assert.ok(await page.$$eval("#tree .page", (els) => els.at(-1).getBoundingClientRect().bottom) <= height);
    for (const dock of ["left", "right"]) {
      await page.evaluate((to) => { document.documentElement.dataset.dock = to; }, dock);
      assert.equal(await end("#dock"), height + beyond, dock);
      assert.ok(await end("#strip") <= height, dock);
    }
    await page.evaluate(() => { document.documentElement.dataset.dock = "top"; });
    await page.keyboard.press("Escape");
    await page.click("#settings-button");
    assert.equal(await page.$eval("#canvas", (el) => getComputedStyle(el).visibility), "hidden", "no page below Settings");
  },

  async "only what is worth copying can be selected, and every field takes text"(page) {
    // Chromium takes either name for the other, Safari does not
    const rules = await page.evaluate(async () => (await (await fetch("shell.css")).text()).match(/[^;{}]*user-select:[^;}]*/g));
    const named = rules.map((rule) => rule.trim().replace(/\s+/g, " "));
    const [safari, others] = [true, false].map((mine) => named.filter((rule) => rule.startsWith("-webkit-") === mine));
    assert.deepEqual(safari, others.map((rule) => "-webkit-" + rule));
    const wrong = await page.evaluate(() => {
      // what Safari goes by where the two differ
      const select = (el) => getComputedStyle(el).webkitUserSelect;
      const wrong = [];
      const expect = (value, ...selectors) => {
        for (const name of selectors) for (const el of document.querySelectorAll(name)) {
          if (select(el) !== value) wrong.push(`${name}: ${select(el)}`);
        }
      };
      const notice = Object.assign(document.createElement("div"), { className: "notice" });
      document.getElementById("notices").append(notice);
      expect("text", "input[type=text]", "textarea", ".notice", "#failed span", "#sync-summary", "#sync-lines", "#ask-title",
        "#ask-text", "#build", "#facts", "#renderer");
      // inherited: the value there is "auto"
      const none = (el) => select(el) === "none" || (select(el) === "auto" && el.parentElement && none(el.parentElement));
      for (const name of ["body", "header", "#dock", "#notebook", "#tree", "#here > div", "#stage", "#canvas", "#busy", "#categories",
        "#menu", "#tooltip", "button"]) {
        for (const el of document.querySelectorAll(name)) if (!none(el)) wrong.push(`${name}: ${select(el)}`);
      }
      notice.remove();
      return wrong;
    });
    assert.deepEqual(wrong, []);
  },
  // Safari on an iPhone stops drawing the page behind its bar then; the pictures of that are in ios.js
  // what Safari chooses itself it scrolls to, and leaves the whole page moved; Chromium gives it to a field even so
  async "a dialog asks for the focus before something in it has it"(page) {
    for (const [id, show] of [["settings", () => document.getElementById("settings-button").click()],
      ["ask", async () => void (await import("./modal.js")).ask(() => "a", () => "b", () => "c")]]) {
      await page.evaluate(show);
      await page.waitForSelector(`#${id}[open]`);
      assert.deepEqual(await page.$eval("#" + id, (el) => [el.autofocus, el.tabIndex]), [true, -1], id);
      await page.keyboard.press("Escape");
      await page.waitForSelector(`#${id}[open]`, { state: "detached" });
    }
  },
  async "no menu, tooltip or dialog makes Safari cover the end of the page"(page) {
    const above = () => page.evaluate(() => [...document.querySelectorAll(":popover-open")].map((el) => el.id));
    await page.hover("#settings-button");
    await page.waitForSelector("#tooltip:not(:empty)", { state: "visible" });
    assert.deepEqual(await above(), [], "the tooltip");
    await page.click("#touch", { button: "right" });
    await page.waitForSelector("#menu");
    assert.deepEqual(await above(), [], "the menu");
    const fixed = await page.evaluate(() => {
      for (const dialog of document.querySelectorAll("dialog")) dialog.showModal();
      const found = [...document.querySelectorAll("*")].flatMap((el) => [null, "::before", "::after", "::backdrop"]
        .filter((part) => (part !== "::backdrop" || el.matches(":modal")) && getComputedStyle(el, part).position === "fixed")
        .map((part) => (el.id || el.tagName) + (part ?? "")));
      for (const dialog of document.querySelectorAll("dialog")) dialog.close();
      return found;
    });
    assert.deepEqual(fixed, []);
  },
  async "the button to add a page covers the name below it"(page) {
    await show(page, [section("a"), ...pagesOf("a", 3)]);
    const color = () => page.$eval("#tree .page:not(.selected)", (el) => {
      el.append(Object.assign(document.createElement("span"), { className: "add" }));
      const { backgroundColor } = getComputedStyle(el.lastElementChild);
      el.lastElementChild.remove();
      return backgroundColor;
    });
    assert.notEqual(await color(), "rgba(0, 0, 0, 0)");
  },

  async "settings on a phone keep each heading in its row and the categories in even rows"(page) {
    await page.emulateMedia({ reducedMotion: "reduce" });
    const boxes = (selector) => page.$$eval(selector, (els) => els.filter((el) => el.checkVisibility())
      .map((el) => el.getBoundingClientRect().toJSON()));
    for (const lang of ["en", "de"]) {
      for (const [width, height, perRow] of [[320, 568, 2], [390, 664, 2], [844, 390, 1]]) {
        await page.setViewportSize({ width, height });
        await page.click("#settings-button");
        await page.click('#categories [data-category="appearance"]');
        await page.click(`#languages label:has(input[value="${lang}"])`);
        await page.waitForFunction((to) => document.documentElement.lang === to, lang);
        const at = `${lang} ${width}x${height}`;
        const places = await boxes("#categories button");
        const rows = Map.groupBy(places, (b) => Math.round(b.top));
        assert.ok([...rows.values()].every((row) => row.length === perRow), at + " categories: " + JSON.stringify(places));
        for (const category of ["appearance", "writing"]) {
          await page.click(`#categories [data-category="${category}"]`);
          const settings = await page.$$eval("#options .setting", (els) => els.filter((el) => el.checkVisibility())
            .map((el) => {
              const [row, head] = [el, el.querySelector("h3")].map((e) => e.getBoundingClientRect());
              const next = el.querySelector("p, .choice").getBoundingClientRect();
              return { name: el.querySelector("h3").textContent, above: head.top - row.top, below: next.top - head.bottom,
                beside: next.left >= head.right };
            }));
          for (const s of settings) {
            assert.ok(s.above >= 8 && (s.beside || (s.below >= 0 && s.below <= 12)), at + " heading: " + JSON.stringify(s));
          }
        }
        // a phone on its side with its keyboard open has about this much left
        if (width > height) {
          await page.evaluate(() => document.documentElement.style.setProperty("--keyboard", "260px"));
          const [window] = await boxes("#settings");
          assert.deepEqual([window.top, window.height], [0, height - 260], at);
          await page.evaluate(() => document.documentElement.style.removeProperty("--keyboard"));
        }
        await page.keyboard.press("Escape");
      }
    }
  },

  async "the end of the screen and the keyboard of iOS, which is not counted after it closed while zoomed in"(page) {
    await page.addInitScript(() => {
      const supports = CSS.supports.bind(CSS);
      CSS.supports = (...a) => a[0] === "-webkit-touch-callout" || supports(...a);
      const fake = Object.assign(new EventTarget(), { scale: 1, offsetTop: 0, height: innerHeight, width: innerWidth });
      Object.defineProperty(window, "visualViewport", { value: fake });
    });
    await page.setViewportSize({ width: 375, height: 664 });
    await page.addInitScript(() => Object.defineProperties(screen, { width: { value: 375 }, height: { value: 812 } }));
    await page.reload();
    await page.waitForFunction(() => window.oxnote);
    const end = () => page.evaluate(() => document.documentElement.style.getPropertyValue("--screen"));
    assert.equal(await end(), "792px", "Safari, whose window begins below the clock");
    const below = () => page.evaluate(() => document.documentElement.style.getPropertyValue("--below-bar"));
    assert.match(await below(), /100lvh/);
    const moved = await page.evaluate(() => {
      const long = document.body.appendChild(document.createElement("i"));
      long.style.cssText = "position: absolute; top: 0; width: 1px; height: 2000px";
      scrollTo(0, 50);
      return scrollY;
    });
    assert.equal(moved, 50);
    await page.waitForFunction(() => scrollY === 0, null, { timeout: 2000 });
    await page.evaluate(() => {
      document.documentElement.style.setProperty("--safe-top", "50px");
      window.dispatchEvent(new Event("resize"));
    });
    assert.equal(await end(), "812px", "from the Home Screen");
    assert.equal(await below(), "", "where no address bar is");
    await page.setViewportSize({ width: 812, height: 375 });
    await page.waitForFunction(() => !document.documentElement.style.getPropertyValue("--screen"));
    const after = (seen) => page.evaluate((to) => {
      Object.assign(window.visualViewport, { scale: 1, offsetTop: 0, height: innerHeight - (to.keyboard ?? 0) }, to.view);
      window.visualViewport.dispatchEvent(new Event("resize"));
      return document.documentElement.style.getPropertyValue("--keyboard");
    }, seen);
    const all = await page.evaluate(() => innerHeight);
    assert.equal(await after({}), "");
    assert.equal(await after({ keyboard: 300 }), "300px");
    assert.equal(await after({ keyboard: 300, view: { offsetTop: 100 } }), "200px", "Safari moved the page up itself");
    const seen = await page.evaluate(() => {
      const settings = document.getElementById("settings");
      settings.showModal();
      const { top, bottom } = settings.getBoundingClientRect();
      const shown = [...document.querySelectorAll("header, main")].map((el) => getComputedStyle(el).visibility);
      settings.close();
      return { top, bottom, shown, end: innerHeight - 200 };
    });
    await page.click("#touch", { button: "right" });
    const menu = await page.waitForSelector("#menu");
    const at = await menu.evaluate((el) => ({ top: el.offsetTop, bottom: el.offsetTop + el.offsetHeight }));
    await page.evaluate(() => window.dispatchEvent(new Event("blur")));
    assert.ok(seen.top >= 100 && seen.bottom <= seen.end + 1, `Settings in what is seen ${JSON.stringify(seen)}`);
    assert.ok(at.top >= 100 && at.bottom <= seen.end + 1, `a menu in what is seen ${JSON.stringify(at)}`);
    assert.deepEqual(seen.shown, ["hidden", "hidden"], "nothing shows beside or below Settings that fill the window");
    assert.equal(await page.evaluate(() => document.documentElement.style.getPropertyValue("--bar")), "0");
    assert.equal(await after({ view: { scale: 2, height: (all - 300) / 2, offsetTop: 40 } }), "300px", "zoomed in");
    assert.equal(await after({ view: { scale: 2, height: all / 2 - 1, offsetTop: 40 } }), "", "closed while zoomed in");
  },

  async "a refresh keeps the keyboard row, collapsed sections and the place in the list"(page) {
    const rows = [section("a"), ...pagesOf("a", 5), section("b", "Same"), ...pagesOf("b", 5), section("c", "Same"),
      ...pagesOf("c", 300)];
    await show(page, rows);
    await page.locator("#tree .heading", { hasText: "Same" }).first().click();
    await page.locator("#tree").evaluate((el) => (el.scrollTop = 38 * el.querySelector(".entry").offsetHeight));
    await page.locator("#tree .page", { hasText: /^c40$/ }).click();
    const before = await focused(page);
    assert.equal(before.text, "c40");
    const more = [section("new", "Same"), ...pagesOf("new", 9), ...rows];
    const less = rows.filter((row) => !/^(a\d|c1\d?)$/.test(row.id));
    for (const [change, next] of [["inserted", more], ["removed", less], ["back", rows]]) {
      await show(page, next, { refresh: true });
      await painted(page);
      assert.deepEqual(await focused(page), before, `rows ${change} above`);
      await page.keyboard.press("Enter");
      assert.equal(await page.textContent("#tree [aria-current]"), "c40");
    }
    await show(page, more, { refresh: true });
    await page.keyboard.press("Home");
    await painted(page);
    const texts = await treeTexts(page);
    assert.deepEqual(texts.slice(0, 10), ["Same", "a", ...pagesOf("a", 5).map((r) => r.id), "Same", "Same", "c0"],
      "b is still collapsed, and what came is not expanded");
    await page.locator("#tree .page", { hasText: /^a2$/ }).click();
    await show(page, more.filter((row) => row.id !== "a2"), { refresh: true });
    assert.equal((await focused(page)).text, "a3", "the next row takes the focus of one that is gone");
  },

  async "the page shown first is unchanged when rows come above it while nothing has the focus"(page) {
    const rows = [section("a"), ...pagesOf("a", 300)];
    await show(page, rows);
    const top = () => page.evaluate(() => {
      const tree = document.getElementById("tree").getBoundingClientRect();
      const el = document.elementFromPoint(tree.left + 60, tree.top + 40).closest(".entry");
      return [el.textContent, el.getBoundingClientRect().top];
    });
    await page.locator("#tree").evaluate((el) => (el.scrollTop = 1234));
    await painted(page);
    const before = await top();
    await show(page, [section("new"), ...pagesOf("new", 70), ...rows], { refresh: true });
    await painted(page);
    assert.deepEqual(await top(), before);
  },

  async "a press that closes the drawer does not draw"(page, { pickFolder, notebook }) {
    await pickFolder(page, notebook);
    await page.click("#t-pen");
    // whether a drag that begins this far from the right edge of the page draws
    const draws = async (right = 30) => {
      const before = await ops(page);
      const { x, y, width, height } = await page.locator("#canvas").boundingBox();
      await page.mouse.move(x + width - right, y + height / 2);
      await page.mouse.down();
      await page.mouse.move(x + width - right - 40, y + height / 2 + 40, { steps: 8 });
      await page.mouse.up();
      await page.waitForTimeout(200);
      return (await ops(page)) > before;
    };
    await page.setViewportSize({ width: 360, height: 800 });
    await page.click("#navigation");
    assert.equal(await draws(), false, "the drawer");
    assert.ok(await page.isHidden("#tree"));
    assert.ok(await draws(), "the next press draws");
    await page.click("#navigation");
    const before = await ops(page);
    const cdp = await page.context().newCDPSession(page);
    const touch = (type, ...xs) => cdp.send("Input.dispatchTouchEvent",
      { type, touchPoints: xs.map(([x, y], id) => ({ x, y, id })) });
    await touch("touchStart", [330, 300]);
    await touch("touchStart", [330, 300], [330, 500]);
    for (let i = 1; i < 8; i++) await touch("touchMove", [330 - i, 300 - 8 * i], [330 - i, 500 + 8 * i]);
    await touch("touchEnd");
    await page.waitForTimeout(200);
    assert.equal(await ops(page), before, "two fingers");
    assert.ok(await page.isHidden("#tree"));
  },

  async "the page list is a tree for screen readers"(page) {
    const rows = [
      { id: "s", label: "Section", depth: 0, page: null },
      { id: "p", label: "Parent", depth: 1, page: 0 },
      { id: "q", label: "Child", depth: 4, page: 1 },
      { id: "r", label: "Other child", depth: 3, page: 2 },
      { id: "t", label: "Leaf", depth: 1, page: 3 },
      { id: "e", label: "Empty", depth: 0, page: null },
    ];
    await list(page, rows, { mark: 3 });
    const item = (name, more) => page.getByRole("tree").getByRole("treeitem", { name, exact: true, ...more });
    const is = async (name, level, place, size) => {
      const el = item(name, { level });
      const got = [await el.getAttribute("aria-posinset"), await el.getAttribute("aria-setsize")];
      assert.deepEqual(got, [String(place), String(size)], name);
    };
    await is("Section, section", 1, 1, 2);
    await is("Parent", 2, 1, 2);
    await is("Child", 3, 1, 2);
    await is("Other child", 3, 2, 2);
    await is("Leaf", 2, 2, 2);
    await is("Empty, section", 1, 2, 2);
    assert.equal(await page.getByRole("tree").getByRole("button").count(), 0, "nothing but items in the tree");
    assert.equal(await item("Leaf").getAttribute("aria-current"), "page");
    assert.equal(await item("Leaf").getAttribute("aria-expanded"), null);
    await page.locator("#filter").focus();
    await page.keyboard.press("Tab");
    assert.equal((await focused(page)).text, "Leaf", "the open page is where Tab enters the tree");
    const keys = async (...steps) => {
      for (const [key, text] of steps) {
        await page.keyboard.press(key);
        assert.equal((await focused(page)).text, text, key);
      }
    };
    await keys(["ArrowRight", "Leaf"], ["ArrowLeft", "Section"], ["ArrowLeft", "Section"]);
    assert.equal(await item("Section, section", { expanded: false }).count(), 1);
    await keys(["ArrowLeft", "Section"], ["ArrowRight", "Section"], ["ArrowRight", "Parent"], ["ArrowRight", "Child"],
      ["ArrowLeft", "Parent"], ["ArrowDown", "Child"], ["End", "Empty"], ["o", "Other child"], ["p", "Parent"]);
    assert.equal(await item("Parent", { expanded: true }).count(), 1, "on the item that has the focus");
    await page.keyboard.press(" ");
    assert.equal(await item("Parent").getAttribute("aria-current"), "page");
    await show(page, [section("a"), ...pagesOf("a", 300)]);
    const numbers = async () => (await treeTexts(page)).slice(1).map((text) => Number(text.slice(1)));
    for (const top of [4000, 0, 700, 300]) {
      await page.locator("#tree").evaluate((el, top) => (el.scrollTop = top), top);
      await painted(page);
      const got = await numbers();
      assert.ok(got.length < 100);
      assert.deepEqual(got, got.toSorted((a, b) => a - b), "in the order on screen");
    }
  },

  async "what the filter finds is a tree for screen readers"(page) {
    await list(page, [
      { id: "g", kind: "group", label: "Hit group", depth: 0, page: null },
      { id: "s", label: "Analysis", depth: 1, page: null },
      { id: "a", label: "Hit one", depth: 2, page: 0 },
      { id: "b", label: "Hit below", depth: 3, page: 1 },
      { id: "c", label: "Else", depth: 2, page: 2 },
      { id: "t", label: "Hit section", depth: 1, page: null },
      { id: "d", label: "Hit two", depth: 2, page: 3 },
      { id: "u", label: "Empty hit", depth: 0, page: null },
    ], { mark: 0 });
    await page.fill("#filter", "hit");
    const got = await page.$$eval("#tree .entry", (els) => els.map((el) =>
      [el.querySelector(".label").textContent, el.ariaLevel, el.ariaPosInSet, el.ariaSetSize].join(" ")));
    assert.deepEqual(got, ["Hit group 1 1 4", "Analysis 1 2 4", "Hit one 2 1 2", "Hit below 2 2 2",
      "Hit section 1 3 4", "Hit two 2 1 1", "Empty hit 1 4 4"]);
    await page.fill("#filter", "");
    const plain = await page.$$eval("#tree .entry", (els) => els.map((el) =>
      [el.querySelector(".label").textContent, el.ariaLevel, el.ariaPosInSet, el.ariaSetSize].join(" ")));
    assert.deepEqual(plain, ["Hit group 1 1 2", "Analysis 2 1 2", "Hit one 3 1 2", "Hit below 4 1 1", "Else 3 2 2",
      "Hit section 2 2 2", "Hit two 3 1 1", "Empty hit 1 2 2"]);
  },

  async "the saved theme and dock are there before the scripts run"(page) {
    await page.emulateMedia({ colorScheme: "dark" });
    await page.evaluate(() => {
      localStorage.setItem("oxnote-theme", "light");
      localStorage.setItem("oxnote-dock", "left");
    });
    await page.route("**/shell.js", () => {});
    const first = async () => {
      await page.reload({ waitUntil: "commit" });
      await page.waitForSelector("#over", { state: "attached" });
      return page.evaluate(() => [{ ...document.documentElement.dataset },
        getComputedStyle(document.body).backgroundColor,
        document.querySelector('meta[name="theme-color"]')?.content]);
    };
    assert.deepEqual(await first(), [{ theme: "light", dock: "left" }, "rgb(255, 255, 255)", "#f4f6fa"]);
    await page.evaluate(() => {
      localStorage.setItem("oxnote-theme", "toString");
      localStorage.setItem("oxnote-dock", "");
    });
    assert.deepEqual(await first(), [{ theme: "dark", dock: "top" }, "rgb(27, 27, 29)", "#161617"]);
    await page.emulateMedia({ colorScheme: "light" });
    assert.deepEqual(await first(), [{ theme: "light", dock: "top" }, "rgb(255, 255, 255)", "#f4f6fa"]);
  },

  async "without localStorage the page starts and the theme can be changed"(page) {
    await page.emulateMedia({ colorScheme: "dark" });
    await page.addInitScript(() => Object.defineProperty(window, "localStorage", {
      get() {
        throw new DOMException("denied", "SecurityError");
      },
    }));
    await page.reload();
    await page.waitForFunction(() => window.oxnote);
    const data = () => page.evaluate(() => ({ ...document.documentElement.dataset }));
    assert.deepEqual(await data(), { theme: "dark", dock: "top" });
    await page.click("#settings-button");
    assert.ok(await page.isChecked('[value="auto"]') && await page.isChecked('[value="top"]'));
    await page.check('[value="light"]');
    await page.click('[data-category="writing"]');
    await page.check('[value="right"]');
    assert.deepEqual(await data(), { theme: "light", dock: "right" });
  },

  async "Theme Auto is first and default, follows the system live and across tabs"(page) {
    await page.emulateMedia({ colorScheme: "dark" });
    await page.reload();
    await page.waitForFunction(() => window.oxnote);
    await page.click("#settings-button");
    const values = await page.$$eval('input[name="theme"]', (els) => els.map((e) => e.value));
    assert.deepEqual(values, ["auto", "dark", "light"]);
    assert.ok(await page.isChecked('input[name="theme"][value="auto"]'));
    const read = (p) => p.evaluate(() => ({
      theme: document.documentElement.dataset.theme,
      color: document.querySelector('meta[name="theme-color"]')?.content,
      icon: document.querySelector('link[type="image/svg+xml"]')?.getAttribute("href"),
      checked: document.querySelector('input[name="theme"]:checked')?.value,
    }));
    assert.deepEqual(await read(page),
      { theme: "dark", color: "#161617", icon: "pkg/favicon-dark.svg", checked: "auto" });
    // Live prefers-color-scheme change updates Auto
    await page.emulateMedia({ colorScheme: "light" });
    await page.waitForFunction(() => document.documentElement.dataset.theme === "light");
    assert.deepEqual(await read(page),
      { theme: "light", color: "#f4f6fa", icon: "pkg/favicon-light.svg", checked: "auto" });
    // Search words find Theme
    for (const word of ["auto", "system", "automatic"]) {
      await page.fill("#setting-search", word);
      assert.ok(await page.locator('.setting:has(input[name="theme"])').isVisible(), word);
    }
    await page.fill("#setting-search", "");
    // Second tab stays in sync when theme changes
    const context = await page.context().browser().newContext();
    const [tabA, tabB] = [await context.newPage(), await context.newPage()];
    for (const p of [tabA, tabB]) {
      await p.emulateMedia({ colorScheme: "light" });
      await p.goto(page.url());
      await p.waitForFunction(() => window.oxnote);
      await p.click("#settings-button");
    }
    await tabA.check('input[name="theme"][value="dark"]');
    assert.deepEqual(await read(tabA),
      { theme: "dark", color: "#161617", icon: "pkg/favicon-light.svg", checked: "dark" });
    await tabB.waitForFunction(() => document.documentElement.dataset.theme === "dark");
    assert.deepEqual(await read(tabB),
      { theme: "dark", color: "#161617", icon: "pkg/favicon-light.svg", checked: "dark" });
    // Stored dark is kept even when system flips
    await tabA.emulateMedia({ colorScheme: "dark" });
    await tabA.emulateMedia({ colorScheme: "light" });
    assert.equal((await read(tabA)).theme, "dark");
    await tabA.reload();
    await tabA.waitForFunction(() => window.oxnote);
    assert.equal(await tabA.evaluate(() => document.documentElement.dataset.theme), "dark");
    await context.close();
  },

  async "pages are indented further than their section"(page) {
    await show(page, [section("a"), ...pagesOf("a", 2), section("empty")]);
    const left = (text) => page.evaluate((text) => {
      const walker = document.createTreeWalker(document.getElementById("tree"), NodeFilter.SHOW_TEXT);
      while (walker.nextNode().data !== text) {}
      const range = document.createRange();
      range.selectNode(walker.currentNode);
      return range.getBoundingClientRect().left;
    }, text);
    assert.ok((await left("a0")) > (await left("a")));
    assert.equal(await left("empty"), await left("a"), "without an arrow as with one");
  },

  async "deep rows indent by 14 px to level 4, then 4 px, and keep at least 96 px for the title"(page) {
    const rows = [];
    for (let d = 0; d < 12; d++) rows.push({ id: `g${d}`, label: `Group ${d}`, depth: d, page: null, kind: "group" });
    rows.push({ id: "s", label: "Section", depth: 12, page: null, kind: "section" });
    for (let l = 0; l <= 5; l++) rows.push({ id: `p${l}`, label: `Page level ${l}`, depth: 13 + l, page: l, kind: "page" });
    await list(page, rows, { mark: 0 });
    await painted(page);
    const read = () => page.evaluate(() => [...document.querySelectorAll("#tree .entry")].map((el) => {
      const r = el.querySelector(".label").getBoundingClientRect();
      return { id: el.item.id, left: r.left, width: r.width };
    }));
    const wide = await read();
    const byId = (arr, id) => arr.find((r) => r.id === id);
    for (let d = 1; d <= 4; d++) {
      const step = byId(wide, `g${d}`).left - byId(wide, `g${d - 1}`).left;
      assert.ok(Math.abs(step - 14) < 0.5, `depth ${d}: ${step}`);
    }
    for (let d = 5; d <= 8; d++) {
      const step = byId(wide, `g${d}`).left - byId(wide, `g${d - 1}`).left;
      assert.ok(Math.abs(step - 4) < 0.5, `depth ${d}: ${step}`);
    }
    for (const r of wide) assert.ok(r.width >= 95.5, `${r.id} width ${r.width} < 96`);

    // narrowest list (180 px) still leaves at least 96 px for every title
    await page.evaluate(() => document.documentElement.style.setProperty("--pane", "180px"));
    await painted(page);
    await painted(page);
    for (const r of await read()) assert.ok(r.width >= 95.5, `180px ${r.id} width ${r.width} < 96`);
    // with the number of its pages, or without it where both have no room
    await page.evaluate(() => document.getElementById("pane").classList.add("editable"));
    await list(page, [
      { id: "g", label: "Group of many", depth: 0, page: null, kind: "group" },
      { id: "s", label: "Section with many pages", depth: 1, page: null, kind: "section" },
      ...Array.from({ length: 123 }, (_, i) => ({ id: `n${i}`, label: `Page ${i}`, depth: 2, page: i, kind: "page" })),
    ], { mark: 0 });
    const label = page.locator("#tree .section .label");
    const arrow = page.locator("#tree .section .arrow");
    for (const [wide, counts] of [[180, false], [215, true], [300, true]]) {
      await page.evaluate((wide) => document.documentElement.style.setProperty("--pane", `${wide}px`), wide);
      await painted(page);
      await painted(page);
      const open = (await label.boundingBox()).x;
      await arrow.click();
      await painted(page);
      const box = await label.boundingBox();
      assert.ok(box.width >= 95.5, `${wide}, with its count: ${box.width} < 96`);
      assert.equal(box.x, open, `${wide}: it stays in its place`);
      assert.equal(await page.locator("#tree .section .count").isVisible(), counts, `${wide}: the count`);
      await arrow.click();
      await painted(page);
    }
    await page.evaluate(() => document.documentElement.style.removeProperty("--pane"));
  },

  async "a stylesheet cached before an update gives way to the new one"(page) {
    const outline = () => page.evaluate(() => getComputedStyle(document.body).outlineStyle);
    const adopted = () => page.evaluate(() => document.adoptedStyleSheets.length);
    assert.equal(await adopted(), 0, "the same stylesheet is not applied twice");
    let links = 0;
    await page.route("**/shell.css", async (route) => {
      if (route.request().resourceType() !== "stylesheet") return route.continue();
      links++;
      return route.fulfill({ contentType: "text/css", body: "body { outline: 7px solid; margin: 50px }" });
    });
    let old;
    await page.route("**/main.js", async (route) => {
      if (route.request().resourceType() === "script") old = await outline();
      return route.continue();
    });
    await page.reload();
    await page.waitForFunction(() => window.oxnote);
    assert.equal(links, 1);
    assert.equal(await outline(), "none");
    assert.equal(old, "none", "before main.js runs");
    assert.equal(await page.evaluate(() => getComputedStyle(document.body).display), "flex");
  },

  async "colours cached before an update give way to the new ones, each by itself"(page) {
    const look = () => page.evaluate(() => [getComputedStyle(document.body).backgroundColor,
      document.adoptedStyleSheets.length, document.styleSheets.length]);
    const today = await look();
    await page.route("**/pkg/values.css", (route) => route.request().resourceType() === "stylesheet"
      ? route.fulfill({ contentType: "text/css", body: ":root { --panel: #123456 }" }) : route.continue());
    let old;
    await page.route("**/main.js", async (route) => {
      if (route.request().resourceType() === "script") old = await look();
      return route.continue();
    });
    await page.reload();
    await page.waitForFunction(() => window.oxnote);
    assert.deepEqual(await look(), [today[0], 1, today[2] - 1]);
    assert.equal(old[0], today[0], "before main.js runs");
  },

  async "without its colours the page still says in both themes that it did not load"(page) {
    const gone = { status: 503, body: "" };
    const startPage = { contentType: "text/html", body: "<!doctype html><title>Start</title>" };
    for (const [theme, text, answer] of [
      ["dark", "rgb(255, 255, 255)", gone], ["light", "rgb(0, 0, 0)", gone], ["dark", "rgb(255, 255, 255)", startPage],
    ]) {
      const context = await page.context().browser().newContext({ colorScheme: theme });
      const tab = await context.newPage();
      await tab.route("**/pkg/values.css", (route) => route.fulfill(answer));
      await tab.goto(page.url());
      await tab.locator("#failed").waitFor({ state: "visible" });
      // the browser paints the ground that goes with the scheme
      assert.deepEqual(await tab.evaluate(() => [getComputedStyle(document.documentElement).colorScheme,
        getComputedStyle(document.querySelector("#failed span")).color]), [theme, text]);
      await context.close();
    }
  },

  async "the colour of the window's frame is that of the bars"(page) {
    for (const theme of ["dark", "light"]) {
      assert.equal(...await page.evaluate((theme) => {
        dispatchEvent(new CustomEvent("oxnote-theme", { detail: theme }));
        const probe = document.body.appendChild(document.createElement("i"));
        const colors = [document.querySelector('meta[name="theme-color"]').content, "var(--rail)"].map((color) => {
          probe.style.color = color;
          return getComputedStyle(probe).color;
        });
        probe.remove();
        return [...colors, theme];
      }, theme));
    }
    const { content } = await page.evaluate(async () => {
      const html = new DOMParser().parseFromString(await (await fetch("index.html")).text(), "text/html");
      return { content: html.querySelector('meta[name="theme-color"]').content };
    });
    const values = await page.evaluate(async () => (await fetch("pkg/values.css")).text());
    assert.equal(/--rail: (.*);/.exec(values)[1], content, "before a script has run: the dark one");
  },

  async "the commands go from names to icons to More, and keep their names"(page) {
    const bar = () => page.evaluate(() => [...document.querySelectorAll(".commands > *, #more")]
      .filter((el) => el.getClientRects().length)
      .map((el) => (getComputedStyle(el).fontSize !== "0px" && el.innerText.trim() ? "" : "icon ") + (el.id || "label")));
    const at = async (width) => {
      await page.setViewportSize({ width, height: 800 });
      return bar();
    };
    const icons = ["icon undo", "icon redo", "icon fit"];
    assert.deepEqual(await at(1121), ["label", "label", "insert", "save", ...icons]);
    assert.deepEqual(await at(1120), ["icon label", "icon label", "icon insert", "icon save", ...icons]);
    assert.deepEqual(await at(672), ["icon more", "icon undo", "icon redo"]);
    assert.deepEqual(await at(359), ["icon more"]);
    const names = (role, all) => Promise.all(all.map((name) => page.getByRole(role, { name, exact: true }).count()));
    const tools = { en: ["Hand", "Pen", "Pencil", "Highlighter", "Eraser", "Lasso", "Text"], de: ["Hand", "Stift", "Textmarker"] };
    for (const width of [1280, 1279]) {
      await at(width);
      const shown = await page.evaluate(() => document.querySelector("#t-pen").innerText.trim());
      assert.equal(shown, width === 1280 ? "Pen" : "");
      assert.deepEqual(await names("button", tools.en), tools.en.map(() => 1), `${width}`);
    }
    await at(340);
    await page.focus("#more");
    await page.keyboard.press("Enter");
    const entries = ["Open folder", "Open files", "Insert", "Save", "Undo", "Redo", "Fit width"];
    assert.deepEqual(await page.locator("#menu .text").allTextContents(), entries);
    assert.deepEqual(await names("menuitem", entries.map((name) => new RegExp("^" + name))), entries.map(() => 1));
    await page.keyboard.press("Escape");
    assert.equal((await focused(page)).id, "more", "Escape");
    await page.evaluate(() => window.oxLang.change("de"));
    await page.click("#more");
    assert.equal(await page.getAttribute("#more", "aria-label"), "Mehr");
    assert.equal(await page.getAttribute("#menu", "aria-label"), "Mehr");
    assert.equal(await page.locator("#menu .text").nth(2).textContent(), "Einfügen");
    await at(1280);
    await painted(page);
    assert.ok(await page.isHidden("#menu"), "the menu goes with its button");
    assert.deepEqual(await names("button", tools.de), [1, 1, 1]);
  },

  async "Tab leaves an empty drawer"(page) {
    await page.setViewportSize({ width: 360, height: 800 });
    await page.click("#navigation");
    await page.keyboard.press("Tab");
    assert.equal((await focused(page)).id, "filter");
  },

  async "a failed keyboard cut says why the text could not be stored"(page, { pickFolder, notebook }) {
    await pickFolder(page, notebook);
    await page.click("#t-text");
    await page.click("#canvas", { position: { x: 300, y: 500 } });
    await page.keyboard.type("ab");
    await page.keyboard.press("Control+a");
    const status = await page.evaluate(() => {
      const viewer = window.oxnote.viewer();
      viewer.text_cut = () => {
        viewer.take_error = () => JSON.stringify({ en: "could not store the text" });
      };
      document.getElementById("text-input").dispatchEvent(new ClipboardEvent("cut"));
      return document.getElementById("status").textContent;
    });
    assert.equal(status, "could not store the text");
  },

  async "a Sync panel that opens by itself leaves the focus where it is"(page, { pickFolder, notebook }) {
    await pickFolder(page, notebook);
    await page.setViewportSize({ width: 800, height: 800 });
    await page.click("#sync-button");
    await page.waitForSelector("#menu");
    await page.locator("#menu button").last().click();
    assert.equal((await focused(page)).id, "stage", "opened by a click");
    await page.click("#close-sync");
    assert.equal((await focused(page)).id, "stage", "closed by a click");
    await page.locator("#sync-button").focus();
    await page.keyboard.press("Enter");
    await page.waitForSelector("#menu");
    await page.keyboard.press("End");
    await page.keyboard.press("Enter");
    assert.equal((await focused(page)).id, "close-sync", "opened by keys");
    await page.keyboard.press("Enter");
    assert.equal((await focused(page)).id, "sync-button", "closed by keys");
    await page.click("#t-text");
    await page.click("#canvas", { position: { x: 300, y: 500 } });
    await page.keyboard.type("ab");
    assert.equal((await focused(page)).id, "text-input");
    await page.evaluate(() => {
      const viewer = window.oxnote.viewer();
      viewer.paused = viewer.take_error = () => JSON.stringify({ en: "stubbed" });
    });
    await page.keyboard.type("c");
    await page.waitForSelector("#sync:not([hidden])");
    assert.equal((await focused(page)).id, "text-input");
    await page.setViewportSize({ width: 1200, height: 800 });
    await page.setViewportSize({ width: 800, height: 800 });
    await painted(page);
    assert.equal((await focused(page)).id, "text-input", "nor does a smaller window take it");
  },

  async "typing keeps the focus while Undo and Redo turn on and off"(page, { pickFolder, notebook }) {
    await pickFolder(page, notebook);
    const off = () => page.evaluate(() => ["undo", "redo"].map((id) => document.getElementById(id).disabled));
    const typing = async (why) => assert.equal((await focused(page)).id, "text-input", why);
    assert.deepEqual(await off(), [true, true]);
    await page.click("#t-text");
    await page.click("#canvas", { position: { x: 300, y: 500 } });
    await typing("a new text box");
    const [undo, redo] = [await page.locator("#undo").boundingBox(), await page.locator("#redo").boundingBox()];
    const press = (b) => page.mouse.click(b.x + b.width / 2, b.y + b.height / 2);
    await press(redo);
    await typing("a press on a button that is off");
    await page.keyboard.type("ab");
    await page.waitForFunction(() => !document.getElementById("undo").disabled);
    await typing("Undo turned on");
    await press(redo);
    await typing("a press on Redo, still off");
    for (let i = 0; i < 9 && !(await off())[0]; i++) {
      await page.keyboard.press("Control+z");
      await painted(page);
    }
    assert.deepEqual(await off(), [true, false]);
    assert.notEqual((await focused(page)).id, "", "Undo turned off");
    // by keys on the button itself: the last step turns it off under the focus
    await page.locator("#redo").focus();
    for (let i = 0; i < 9 && !(await off())[1]; i++) {
      await page.keyboard.press("Enter");
      await painted(page);
    }
    assert.deepEqual(await off(), [false, true]);
    assert.ok(["stage", "text-input"].includes((await focused(page)).id), JSON.stringify(await focused(page)));
  },

  async "the tools are icons of one size in every window, and each has a name to read out"(page) {
    for (const dock of ["top", "left"]) {
      await page.evaluate((dock) => (document.documentElement.dataset.dock = dock), dock);
      for (const width of [673, 1280, 1920]) {
        await page.setViewportSize({ width, height: 800 });
        await painted(page);
        const tools = await page.$$eval('#strip > [id^="t-"]', (els) => els.map((el) =>
          [el.offsetWidth === el.offsetHeight, el.textContent, !!el.getAttribute("aria-label"), !!el.dataset.hint]));
        assert.deepEqual(tools, Array(7).fill([true, "", true, true]), `${dock}, ${width}`);
      }
    }
  },

  async "the panel is beside the page, over it or in its place, and the list gives way to it first"(page, { pickFolder, notebook }) {
    await pickFolder(page, notebook);
    const list = () => page.isVisible("#tree");
    const panel = async (width, height = 800) => {
      await page.setViewportSize({ width, height });
      await painted(page);
      const [stage, side] = [await page.locator("#stage").boundingBox(), await page.locator("#sync").boundingBox()];
      assert.ok(side.x >= 0 && side.x + side.width <= width + 0.5, "in the window");
      return { place: await page.getAttribute("#sync", "data-place"), wide: side.width, list: await list(),
        beside: side.x >= stage.x + stage.width - 1 };
    };
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.click("#sync-button");
    await page.waitForSelector("#menu");
    await page.locator("#menu button").last().click();
    await page.waitForSelector("#sync:not([hidden])");
    assert.deepEqual(await panel(1280), { place: "beside", wide: 304, list: true, beside: true });
    assert.deepEqual(await panel(959), { place: "over", wide: 304, list: true, beside: false });
    assert.deepEqual(await panel(673), { place: "over", wide: 304, list: true, beside: false });
    assert.deepEqual(await panel(672), { place: "whole", wide: 672, list: false, beside: false });
    assert.deepEqual(await panel(1280), { place: "beside", wide: 304, list: true, beside: true });
    // a list this wide leaves the page too little beside a panel
    await page.evaluate(() => document.documentElement.style.setProperty("--pane", "480px"));
    assert.equal((await panel(1000)).list, false, "the list gives way");
    await page.click("#close-sync");
    assert.ok(await list(), "and comes back");
    await page.click("#navigation");
    await page.setViewportSize({ width: 600, height: 800 });
    await page.setViewportSize({ width: 1280, height: 800 });
    await painted(page);
    assert.equal(await list(), false, "closed by hand it stays closed");
  },

  async "a list that goes for a page, a key or a panel hands the focus on"(page, { pickFolder, notebook }) {
    await pickFolder(page, notebook);
    const is = async (list, id, when) => {
      await painted(page);
      const now = await focused(page);
      assert.deepEqual([await page.isVisible("#tree"), now.text ? "row" : now.id], [list, id], when);
    };
    const sync = async () => {
      await page.focus("#sync-button");
      for (const key of ["Enter", "End", "Enter"]) await page.keyboard.press(key);
      await page.waitForSelector("#sync:not([hidden])");
    };
    await page.click("#new-page");
    await page.keyboard.type("second");
    await page.keyboard.press("Enter");
    await page.waitForFunction(() => document.querySelectorAll("#tree .page:not(.editing)").length === 2);
    await page.setViewportSize({ width: 600, height: 800 });
    await page.click("#navigation");
    await is(true, "stage", "opened by a click");
    await page.keyboard.press("Escape");
    await is(false, "navigation", "Escape");
    await page.keyboard.press("Enter");
    await is(true, "row", "opened by a key");
    await page.locator("#tree .page").first().click();
    await is(false, "stage", "a page");
    const wrong = [];
    let open = null;
    for (const key of ["Enter", "Space"]) {
      for (const move of ["ArrowDown", "ArrowUp", null]) {
        await page.focus("#navigation");
        await page.keyboard.press("Enter");
        await is(true, "row", "opened by a key");
        open ??= (await focused(page)).text;
        assert.equal((await focused(page)).text, open, "the row of the page chosen before");
        if (move) await page.keyboard.press(move);
        open = (await focused(page)).text;
        await page.keyboard.press(key);
        await painted(page);
        const now = [await page.isVisible("#tree"), (await focused(page)).id];
        if (now.join() !== "false,stage") wrong.push([key, move, ...now]);
      }
    }
    assert.deepEqual(wrong, [], "a page opened by a key has the focus, and the list is gone");
    await page.setViewportSize({ width: 1000, height: 800 });
    await page.waitForSelector("#tree .selected");
    for (const key of ["Enter", "Space"]) {
      await page.evaluate(() => document.querySelector("#tree .selected").focus());
      await page.keyboard.press(key === "Enter" ? "ArrowDown" : "ArrowUp");
      await page.keyboard.press(key);
      await is(true, "row", `${key} beside the page`);
    }
    await page.focus("#stage");
    await page.evaluate(() => document.documentElement.style.setProperty("--pane", "480px"));
    await is(true, "stage", "beside the page");
    await sync();
    await is(false, "close-sync", "it gives way to a panel");
    await page.keyboard.press("Enter");
    await is(true, "sync-button", "and comes back");
    await page.evaluate(() => document.querySelector("#tree .entry[tabindex='0']").focus());
    await page.click("#sync-button");
    await page.locator("#menu button").last().click();
    await is(false, "stage", "its row had the focus, and a click opened the panel");
  },

  async "the picture of a stroke does not wait for Undo to be painted anew"(page, { pickFolder, notebook, penStroke }) {
    await pickFolder(page, notebook);
    await page.evaluate(() => {
      window.oxnote.setTool("pen");
      const [log, viewer, undo] = [window.__log = [], window.oxnote.viewer(), document.getElementById("undo")];
      const draw = viewer.frame.bind(viewer);
      viewer.frame = (...a) => {
        // what is drawn has the whole stroke in it
        if (viewer.can_undo()) log.push("stroke");
        return draw(...a);
      };
      new MutationObserver(() => log.push(undo.disabled ? "off" : "on")).observe(undo, { attributeFilter: ["disabled"] });
    });
    await penStroke(page, 0.4, 0.4);
    await page.waitForFunction(() => !document.getElementById("undo").disabled);
    const log = await page.evaluate(() => window.__log);
    assert.equal(log[0], "stroke", log.join());
    assert.deepEqual(log.filter((what) => what !== "stroke"), ["on"], log.join());
  },

  // an opacity makes a layer of its own, and every picture with a change in the header takes longer
  async "Undo and Redo that are off are faded by their colour"(page) {
    for (const colorScheme of ["light", "dark"]) {
      await page.emulateMedia({ colorScheme });
      const [undo, redo, on] = await page.evaluate(() => ["undo", "redo", "settings-button"].map((id) => {
        const button = document.getElementById(id);
        const { color } = getComputedStyle(button.querySelector("svg"));
        return { off: button.disabled, opacity: getComputedStyle(button).opacity, color };
      }));
      assert.deepEqual([undo.off, redo.off, undo.opacity, redo.opacity], [true, true, "1", "1"], colorScheme);
      assert.equal(undo.color, redo.color, colorScheme);
      assert.notEqual(undo.color, on.color, colorScheme);
    }
  },

  async "the Sync button is named on a narrow window"(page, { pickFolder, notebook }) {
    await pickFolder(page, notebook);
    await page.setViewportSize({ width: 360, height: 800 });
    await page.evaluate(() => document.getElementById("sync-button").classList.add("warn"));
    assert.equal(await page.getByRole("button", { name: /^Sync: \S/ }).count(), 1);
  },

  async "sync icon shows each state, keeps header height fixed, animates, interrupts, respects reduced motion and skips during a stroke"(
    page,
    { open, pickFolder, notebook },
  ) {
    // Read-only OneNote import shows the lock icon
    await open(page, "testdata/onenote-rs/New Section Group");
    assert.equal(await page.isVisible("#sync-button"), true, "OneNote import shows sync icon");
    assert.equal(await page.getAttribute("#sync-button", "data-state"), "read_only");
    assert.equal(await page.getAttribute("#sync-button", "aria-label"), "Sync: View only");

    await open(page, notebook);
    assert.equal(await page.getAttribute("#sync-button", "aria-label"), "Sync: Not saved yet");
    await page.click("#sync-button");
    assert.match(await page.innerText("#menu"), /only until you close it/);
    await page.keyboard.press("Escape");

    await pickFolder(page, notebook);
    assert.equal(await page.getAttribute("#sync-button", "data-state"), "in_sync");
    assert.equal(await page.getAttribute("#sync-button", "aria-label"), "Sync: Up to date");

    const baseRect = await page.evaluate(() => {
      const h = document.querySelector("header").getBoundingClientRect();
      const b = document.getElementById("sync-button").getBoundingClientRect();
      return { headerH: h.height, w: b.width, h: b.height };
    });

    // Check all 8 states: distinct SVG paths and zero header/button size shift
    const allStates = ["in_sync", "waiting", "on_device", "browser_only", "lost_edits", "read_error", "paused", "read_only"];
    const seenPaths = new Set();
    for (const st of allStates) {
      const info = await page.evaluate((st) => {
        window.oxnote.previewSyncState(st, false);
        const paths = [...document.querySelectorAll("#sync-glyph svg")].map((s) => s.dataset.d).join("|");
        const h = document.querySelector("header").getBoundingClientRect();
        const b = document.getElementById("sync-button").getBoundingClientRect();
        return { paths, headerH: h.height, w: b.width, h: b.height };
      }, st);
      assert.ok(info.paths.length > 0, `${st} has paths`);
      seenPaths.add(info.paths);
      assert.deepEqual({ headerH: info.headerH, w: info.w, h: info.h }, baseRect, `${st} keeps size`);
    }
    assert.equal(seenPaths.size, allStates.length, "every state has a distinct icon");

    // Live animation runs on state change and interrupts cleanly without orphaned layers
    await page.emulateMedia({ reducedMotion: "no-preference" });
    await page.evaluate(() => window.oxnote.previewSyncState("in_sync", false));
    const animCount = await page.evaluate(() => {
      window.oxnote.previewSyncState("lost_edits", true);
      return document.getElementById("sync-glyph").getAnimations({ subtree: true }).length;
    });
    assert.ok(animCount > 0, "state change starts animations");
    // Interrupt mid-flight to another state and wait for completion
    const opacity = await page.evaluate(() => {
      const glyph = document.getElementById("sync-glyph");
      const arms = glyph.lastChild;
      for (const a of arms.getAnimations({ subtree: true })) {
        a.pause();
        a.currentTime = 100;
      }
      window.oxnote.previewSyncState("lost_edits", true);
      const before = getComputedStyle(arms.firstChild).opacity;
      window.oxnote.previewSyncState("waiting", true);
      return [before, getComputedStyle(arms.firstChild).opacity];
    });
    assert.deepEqual(opacity, ["0", "0"], "interrupting does not reveal strokes that have not started");
    await page.waitForFunction(
      () => document.getElementById("sync-glyph").getAnimations({ subtree: true }).length === 0,
      null,
      { timeout: 3000 },
    );
    const settled = await page.evaluate(() => ({
      svgs: document.querySelectorAll("#sync-glyph svg").length,
      anims: document.getElementById("sync-glyph").getAnimations({ subtree: true }).length,
      state: document.getElementById("sync-button").dataset.state,
    }));
    assert.deepEqual(settled, { svgs: 2, anims: 0, state: "waiting" }, "interrupted transition settles cleanly");

    // Instant morph onto a state sharing a still-animating frame cancels that frame's animation too
    const sharedCancel = await page.evaluate(() => {
      window.oxnote.previewSyncState("paused", false);
      window.oxnote.previewSyncState("in_sync", true);
      window.oxnote.previewSyncState("waiting", false);
      return document.getElementById("sync-glyph").getAnimations({ subtree: true }).length;
    });
    assert.equal(sharedCancel, 0, "quick morph cancels running animations on kept shared layers");

    // Reduced motion skips animation immediately
    await page.emulateMedia({ reducedMotion: "reduce" });
    const reducedAnims = await page.evaluate(() => {
      window.oxnote.previewSyncState("paused", true);
      return {
        svgs: document.querySelectorAll("#sync-glyph svg").length,
        anims: document.getElementById("sync-glyph").getAnimations({ subtree: true }).length,
      };
    });
    assert.deepEqual(reducedAnims, { svgs: 2, anims: 0 }, "reduced motion shows result at once");
    await page.emulateMedia({ reducedMotion: "no-preference" });

    // No animation starts while a stroke is being drawn
    await page.click("#t-pen");
    const box = await page.locator("#canvas").boundingBox();
    await page.mouse.move(box.x + 120, box.y + 120);
    await page.mouse.down();
    await page.mouse.move(box.x + 160, box.y + 130);
    const duringStroke = await page.evaluate(() => {
      window.oxnote.previewSyncState("read_error", true);
      return document.getElementById("sync-glyph").getAnimations({ subtree: true }).length;
    });
    await page.mouse.up();
    assert.equal(duringStroke, 0, "no sync animation starts during a stroke");

    // Live announcement fires once per state change and not on repeated identical status
    const announced = await page.evaluate(async () => {
      const statusEl = document.getElementById("sync-live");
      const viewer = window.oxnote.viewer();
      const orig = viewer.sync_status.bind(viewer);
      let count = 0;
      const obs = new MutationObserver(() => count++);
      obs.observe(statusEl, { childList: true, characterData: true, subtree: true });
      viewer.sync_status = (lang) => orig(lang, true);
      window.dispatchEvent(new Event("oxnote-language"));
      await Promise.resolve();
      const afterFirst = count;
      window.dispatchEvent(new Event("oxnote-language"));
      await Promise.resolve();
      const afterRepeat = count;
      viewer.sync_status = orig;
      obs.disconnect();
      return { afterFirst, afterRepeat };
    });
    assert.deepEqual(announced, { afterFirst: 1, afterRepeat: 1 });
  },

  async "touch switch toggles draw and pan with fixed size, finger stays and sign blends"(page, { pickFolder, notebook }) {
    await pickFolder(page, notebook);
    const before = await page.evaluate(() => {
      const b = document.getElementById("touch");
      const pen = document.getElementById("t-pen").getBoundingClientRect();
      const r = b.getBoundingClientRect();
      const finger = document.querySelector("#touch-glyph svg");
      return {
        w: r.width,
        h: r.height,
        penH: pen.height,
        draws: b.getAttribute("aria-pressed"),
        hint: b.dataset.hint,
        fingerD: finger?.dataset.d,
      };
    });
    assert.equal(before.w, before.h, "touch button is square");
    assert.equal(before.h, before.penH, "same height as neighbours");
    assert.equal(before.draws, "true");
    assert.equal(before.hint, "Finger draws (auto)");
    // Click toggles to explicit pan, keeping the finger SVG element and button dimensions unchanged
    const after = await page.evaluate(() => {
      const fingerBefore = document.querySelector("#touch-glyph svg");
      document.getElementById("touch").click();
      const b = document.getElementById("touch");
      const r = b.getBoundingClientRect();
      const svgs = [...document.querySelectorAll("#touch-glyph svg")];
      return {
        w: r.width,
        h: r.height,
        draws: b.getAttribute("aria-pressed"),
        on: b.classList.contains("on"),
        hint: b.dataset.hint,
        sameFingerNode: svgs.includes(fingerBefore),
      };
    });
    assert.equal(after.w, before.w);
    assert.equal(after.h, before.h);
    assert.equal(after.draws, "false");
    assert.equal(after.on, false);
    assert.equal(after.hint, "Finger moves the page");
    assert.equal(after.sameFingerNode, true, "finger layer stays still while sign blends");
    // Reversing touch before the 36 ms incoming delay continues from the visible outgoing sign without dipping to 0
    await page.waitForFunction(
      () => document.getElementById("touch-glyph").getAnimations({ subtree: true }).length === 0,
      null,
      { timeout: 2000 },
    );
    const reversedOpacity = await page.evaluate(() => {
      const b = document.getElementById("touch");
      const glyph = document.getElementById("touch-glyph");
      b.click(); // pan -> draw
      const leaving = [...glyph.children].find((s) => !s.dataset.d);
      for (const a of glyph.getAnimations({ subtree: true })) {
        a.pause();
        a.currentTime = 18;
      }
      const before = Number(getComputedStyle(leaving).opacity);
      b.click(); // reverse back to pan before 36 ms delay
      const revived = [...glyph.children].find((s) => s === leaving);
      return { before, after: revived ? Number(getComputedStyle(revived).opacity) : 0, revived: !!revived };
    });
    assert.equal(reversedOpacity.revived, true, "reversal revives the visible outgoing sign");
    assert.ok(reversedOpacity.after >= reversedOpacity.before - 0.05 && reversedOpacity.after > 0.5,
      `reversed sign kept visible opacity: ${JSON.stringify(reversedOpacity)}`);
  },

  async "a notebook opened while the drawer is closed starts at its top"(page) {
    await page.setViewportSize({ width: 360, height: 800 });
    await show(page, [section("a"), ...pagesOf("a", 300)], { mark: 0 });
    await page.click("#navigation");
    const top = () => page.locator("#tree").evaluate((el) => el.scrollTop);
    await page.locator("#tree").evaluate((el) => (el.scrollTop = 5000));
    await painted(page);
    await page.click("#navigation");
    await show(page, [section("b"), ...pagesOf("b", 300)], { mark: 0 });
    // a wider window shows the list without a move of the focus
    await page.setViewportSize({ width: 1200, height: 800 });
    await painted(page);
    assert.equal(await top(), 0);
    assert.ok((await treeTexts(page)).includes("b1"));
  },

  async "rows are 26 px high with a mouse and 34 px with touch"(page) {
    await show(page, [section("a"), ...pagesOf("a", 60)]);
    const height = async () => (await page.locator("#tree .page").first().boundingBox()).height;
    assert.equal(await height(), 26);
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Emulation.setTouchEmulationEnabled", { enabled: true });
    await cdp.send("Emulation.setEmulatedMedia", { features: [{ name: "pointer", value: "coarse" }] });
    assert.ok(await page.evaluate(() => matchMedia("(pointer: coarse)").matches), "touch is emulated");
    await painted(page);
    assert.equal(await height(), 34);
    await page.locator("#tree").evaluate((el) => (el.scrollTop = 34 * 30));
    await painted(page);
    assert.ok((await treeTexts(page)).includes("a40"), "the rows in view follow the new height");
  },

  async "controls switch between mouse and finger only after release and redraw the page once"(page, { open, notebook }) {
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.setViewportSize({ width: 1280, height: 800 });
    await open(page, notebook);
    await show(page, [section("a"), ...pagesOf("a", 5)]);
    await page.waitForFunction(() => window.oxnote.quiet());
    const sizeOf = (selector) => page.locator(selector).first().boundingBox().then((b) => [Math.round(b.width), Math.round(b.height)]);
    await page.evaluate(() => {
      const viewer = window.oxnote.viewer();
      const draw = viewer.frame.bind(viewer);
      window.__targetFrames = 0;
      viewer.frame = (...a) => {
        window.__targetFrames++;
        return draw(...a);
      };
    });
    const renders = () => page.evaluate(() => window.oxnote.viewer().page_renders());
    const frames = () => page.evaluate(() => window.__targetFrames);
    assert.deepEqual(await sizeOf("#settings-button"), [32, 32]);
    assert.equal((await sizeOf("#tree .page"))[1], 26);

    const dispatch = (type, pointerType, pointerId, buttons = 0) => page.evaluate(([type, pointerType, pointerId, buttons]) => {
      document.getElementById("title").dispatchEvent(
        new PointerEvent(type, { pointerType, pointerId, buttons, bubbles: true }),
      );
    }, [type, pointerType, pointerId, buttons]);

    // finger press waits for release before resizing controls
    await dispatch("pointerdown", "touch", 11, 1);
    await painted(page);
    assert.deepEqual(await sizeOf("#settings-button"), [32, 32], "stays mouse-sized while pressed");

    await page.waitForFunction(() => window.oxnote.quiet());
    const [beforeTouchRenders, beforeTouchFrames] = [await renders(), await frames()];
    await dispatch("pointerup", "touch", 11, 0);
    await painted(page);
    await page.waitForFunction(() => window.oxnote.quiet());
    assert.deepEqual(await sizeOf("#settings-button"), [44, 44]);
    assert.equal((await sizeOf("#tree .page"))[1], 34);
    assert.equal((await renders()) - beforeTouchRenders, 0, "shrinking the canvas draws nothing of the page");
    assert.ok((await frames()) - beforeTouchFrames <= 1, "at most one canvas frame when switching to touch");

    // another touch tap redraws nothing
    const beforeSame = await frames();
    await dispatch("pointerdown", "touch", 12, 1);
    await dispatch("pointerup", "touch", 12, 0);
    await painted(page);
    assert.equal((await frames()) - beforeSame, 0, "same pointer kind redraws nothing");

    // no buttons of a window here: a phone keeps Undo and Redo in the bar
    await page.setViewportSize({ width: 390, height: 844 });
    await painted(page);
    for (const id of ["navigation", "more", "undo", "redo", "settings-button"]) {
      assert.deepEqual(await sizeOf("#" + id), [44, 44], id + " at 390 px");
    }

    // mouse press waits for release before shrinking back
    await dispatch("pointerdown", "mouse", 1, 1);
    await painted(page);
    assert.deepEqual(await sizeOf("#settings-button"), [44, 44], "stays touch-sized while pressed");

    await page.waitForFunction(() => window.oxnote.quiet());
    const [beforeMouseRenders, beforeMouseFrames] = [await renders(), await frames()];
    await dispatch("pointerup", "mouse", 1, 0);
    await painted(page);
    await page.waitForFunction(() => window.oxnote.quiet());
    assert.deepEqual(await sizeOf("#settings-button"), [32, 32]);
    assert.equal(await page.locator("#undo").isVisible(), true, "with a mouse too");
    assert.ok((await renders()) - beforeMouseRenders <= 1, "at most one page render when switching to mouse");
    assert.ok((await frames()) - beforeMouseFrames <= 1, "at most one canvas frame when switching to mouse");
  },

  async "a tap that slides a little runs its command, before the controls grow"(page) {
    await page.setViewportSize({ width: 390, height: 844 });
    await mouseFirst(page);
    assert.equal(await heightOf(page, "#settings-button"), 32);
    const touch = await fingerOf(page);
    await page.evaluate(() => {
      document.getElementById("more").click();
      window.__ran = [];
      for (const el of document.querySelectorAll("#menu button")) {
        el.onclick = (e) => (e.stopPropagation(), window.__ran.push(el.textContent));
      }
    });
    const item = page.locator("#menu button").nth(3);
    const [b, name] = [await item.boundingBox(), await item.textContent()];
    const [x, y] = [b.x + 40, b.y + b.height - 3];
    await touch("touchStart", [x, y]);
    await touch("touchMove", [x + 10, y]);
    await touch("touchEnd");
    await page.waitForFunction(() => window.__ran.length);
    assert.deepEqual(await page.evaluate(() => window.__ran), [name]);
    await page.waitForFunction(() => document.getElementById("settings-button").offsetHeight === 44);
  },

  async "nothing grows under a finger that scrolls"(page) {
    await show(page, [section("a"), ...pagesOf("a", 200)]);
    await mouseFirst(page);
    await page.evaluate(() => window.addEventListener("pointercancel", () => (window.__taken = true), true));
    await painted(page);
    assert.equal(await heightOf(page, "#tree .page"), 26);
    const touch = await fingerOf(page);
    const at = await page.locator("#tree").boundingBox();
    const [left, low] = [at.x + 60, at.y + 500];
    await touch("touchStart", [left, low]);
    for (let i = 1; i <= 20; i++) {
      await touch("touchMove", [left, low - 20 * i]);
      await painted(page);
    }
    assert.equal(await page.evaluate(() => window.__taken), true, "the browser scrolls");
    await page.waitForTimeout(600);
    assert.deepEqual([await heightOf(page, "#tree .page"), await heightOf(page, "#settings-button")], [26, 32], "the finger is still down");
    await touch("touchEnd");
    await page.waitForFunction(() => document.getElementById("settings-button").offsetHeight === 44);
    assert.equal(await heightOf(page, "#tree .page"), 34);
  },

  async "the tree leaves keys with Alt, Ctrl or Meta alone"(page) {
    await show(page, [section("a"), ...pagesOf("a", 5)]);
    await page.locator("#tree .heading").focus();
    const taken = await page.evaluate(() => ["altKey", "ctrlKey", "metaKey"].filter((modifier) => {
      const init = { key: "ArrowLeft", bubbles: true, cancelable: true, [modifier]: true };
      return !document.activeElement.dispatchEvent(new KeyboardEvent("keydown", init));
    }));
    assert.deepEqual(taken, []);
    assert.equal(await page.locator("#tree .page").count(), 5);
  },
};

const heightOf = (page, selector) => page.locator(selector).first().boundingBox().then((b) => Math.round(b.height));
// as on a computer with a mouse and a screen for fingers
const mouseFirst = (page) => page.evaluate(() => {
  for (const [type, buttons] of [["pointerdown", 1], ["pointerup", 0]]) {
    document.getElementById("title").dispatchEvent(
      new PointerEvent(type, { pointerType: "mouse", pointerId: 1, buttons, bubbles: true }));
  }
});
const fingerOf = async (page) => {
  const cdp = await page.context().newCDPSession(page);
  return (type, ...points) => cdp.send("Input.dispatchTouchEvent", { type, touchPoints: points.map(([x, y]) => ({ x, y })) });
};

// whether CASE=text asks for what has this name. smoke.js fails if it asked for nothing in any part that ran
const chosen = (name) => {
  const yes = name.includes(process.env.CASE ?? "");
  chosen.any ||= yes;
  return yes;
};
chosen.any = false;

// runs `cases` a few at a time, no more than the machine has processors, of them those that are chosen
async function runCases(cases, tools) {
  const runs = Object.entries(cases).filter(([name]) => chosen(name));
  const next = async () => {
    for (let run = runs.shift(); run; run = runs.shift()) {
      const [name, body] = run;
      const page = await tools.start();
      // a wait ends as soon as it can: this long only on a machine that is held up
      page.setDefaultTimeout(30000);
      const failed = await body(page, tools).then(() => null, (e) => e);
      tools.check(!failed, failed ? `${name}: ${failed.message}` : name);
      await page.close();
    }
  };
  await Promise.all(Array.from({ length: Math.min(6, cpus().length) }, next));
}

module.exports = (tools) => runCases({
  "themes, dock positions, access and keyboard": workspaceChecks, ...cases, ...require("./counts.js"),
}, tools);
Object.assign(module.exports, { chosen, focused, list, painted, runCases, treeTexts, ops });

async function workspaceChecks(page, { open, pickFolder, notebook, penStroke }) {
  await page.emulateMedia({ colorScheme: "dark" });
  const box = () => page.locator("#canvas").boundingBox();
  await page.evaluate(() => {
    localStorage.setItem("oxnote-theme", "invalid");
    localStorage.setItem("oxnote-dock", "floating");
  });
  const reload = async () => {
    await page.reload();
    await page.waitForFunction(() => window.oxnote);
    return page.evaluate(() => ({ ...document.documentElement.dataset }));
  };
  assert.deepEqual(await reload(), { theme: "dark", dock: "top" });
  assert.equal(await page.getAttribute("#navigation", "aria-expanded"), "true");
  await list(page, [
    { id: 1, depth: 0, label: "Group", page: null, kind: "group" },
    { id: 2, depth: 1, label: "Section", page: null },
    { id: 3, depth: 2, label: "Parent", page: 0 },
    { id: 4, depth: 3, label: "", page: 1 },
    { id: 5, depth: 10, label: "Long title ".repeat(40), page: 2 },
  ], { mark: 1 });
  const selected = page.locator("#tree [aria-current]");
  assert.equal(await selected.textContent(), "Untitled");
  await page.click('[data-hint="Subpages of Parent"]');
  assert.equal(await selected.isVisible(), false);
  assert.equal(await page.textContent("#identity"), "Untitled");
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  assert.equal(await selected.getAttribute("data-page"), "2");
  await page.click("#navigation");
  const closed = await box();
  await page.click("#navigation");
  assert.ok((await box()).width < closed.width);
  for (const width of [1280, 640, 360]) {
    await page.setViewportSize({ width, height: 800 });
    for (const theme of ["dark", "light"]) {
      for (const dock of ["top", "left", "right"]) {
        await page.click("#settings-button");
        await page.click('[data-category="appearance"]');
        await page.check('[value="' + theme + '"]');
        await page.click('[data-category="writing"]');
        await page.check('[value="' + dock + '"]');
        await page.keyboard.press("Escape");
        const before = await box();
        const hand = await page.locator("#t-hand").boundingBox();
        await page.click("#t-pen");
        assert.deepEqual(await box(), before);
        assert.deepEqual(await page.locator("#t-hand").boundingBox(), hand);
        assert.equal(await page.locator(".sample").textContent(), "0.5 mm");
        assert.equal(await page.evaluate(() => document.body.scrollWidth), width, dock);
        await page.click("#t-hand");
        assert.deepEqual(await box(), before);
      }
    }
  }
  await page.evaluate(() => { document.documentElement.style.fontSize = "200%"; });
  await page.click("#t-pen");
  await page.click("#next");
  const strip = await page.locator("#strip").boundingBox();
  const sample = await page.locator(".sample").boundingBox();
  assert.ok(sample.x >= strip.x && sample.x + sample.width <= strip.x + strip.width);
  await page.click("#settings-button");
  await page.locator('[name="dock"]:checked').focus();
  await page.keyboard.press("Control+,");
  assert.ok(await page.isHidden("#settings"), "the settings shortcut closes from a native radio");
  await page.keyboard.press("Control+,");
  await page.keyboard.press("Escape");
  assert.equal(await page.evaluate(() => document.activeElement.id), "settings-button");
  assert.equal(await page.evaluate(() => document.body.scrollWidth), 360);
  assert.deepEqual(await reload(), { theme: "light", dock: "right" });
  await page.setViewportSize({ width: 1200, height: 800 });
  await open(page, "testdata/onenote-rs/New Section Group");
  assert.ok(await page.textContent("#access") === "Read-only", "OneNote is labeled read-only");
  assert.ok(await page.isVisible("#access") && await page.isHidden("#new-page"));
  await pickFolder(page, notebook);
  assert.ok(await page.textContent("#access") === "Folder", "folder writeback is shown");
  assert.ok(await page.isHidden("#access"), "without a word beside the title");
  await penStroke(page, 0.4, 0.3);
  assert.ok(await page.isEnabled("#save"));
  await page.click("#sync-button");
  await page.waitForSelector("#menu");
  await page.locator("#menu button").last().click();
  await page.keyboard.press("Control+s");
  await page.evaluate(() => window.oxnote.saves());
  const saved = await page.isDisabled("#save");
  await page.setViewportSize({ width: 360, height: 800 });
  await page.keyboard.press("Shift+Tab");
  const contained = await page.evaluate(() => document.activeElement.id === "close-sync");
  await page.keyboard.press("Escape");
  const restored = await page.evaluate(() => document.activeElement.id === "sync-button");
  if (await page.isHidden("#sync")) {
    await page.click("#sync-button");
    await page.waitForSelector("#menu");
    await page.locator("#menu button").last().click();
  }
  await page.click("#navigation");
  const exclusive = await page.isHidden("#sync") && await page.isVisible("#tree");
  await page.setViewportSize({ width: 1200, height: 800 });
  const many = (count, name) => [{ id: "s", depth: 0, label: "Section", page: null },
    ...Array.from({ length: count }, (_, page) => ({ id: page, depth: 1, label: `${name} ${page}`, page }))];
  await list(page, many(5000, "Page"), { mark: 0 });
  const bounded = await page.locator("#tree .page").count() < 100;
  assert.deepEqual({ saved, contained, restored, exclusive, bounded },
    { saved: true, contained: true, restored: true, exclusive: true, bounded: true });
  await page.locator('#tree [data-page="5"]').click();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  assert.equal(await selected.getAttribute("data-page"), "6");
  await page.locator("#tree .heading").focus();
  await page.keyboard.press("End");
  await page.keyboard.press("Enter");
  assert.equal(await selected.getAttribute("data-page"), "4999");
  await page.keyboard.press("Home");
  await page.keyboard.press("ArrowLeft");
  assert.equal(await page.locator("#tree .page").count(), 0);
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("End");
  assert.equal(await selected.getAttribute("data-page"), "4999");
  await list(page, many(5001, "Updated"), { refresh: true, mark: 4999 });
  assert.equal(await selected.textContent(), "Updated 4999");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  assert.equal(await selected.getAttribute("data-page"), "5000");
  assert.ok(await page.locator("#tree .page").count() < 100);
  await open(page, notebook, false, "Copy.oxnote");
  assert.ok(await page.textContent("#access") === "Temporary edits", "temporary edits are labeled");
  assert.ok(await page.isVisible("#access"));
  await penStroke(page, 0.4, 0.3);
  const edits = () => page.evaluate(() => window.oxnote.viewer().changed_files());
  const pending = await edits();
  await page.click("#settings-button");
  await page.click('[data-category="appearance"]');
  await page.check('[value="dark"]');
  await page.click('[data-category="writing"]');
  await page.check('[value="left"]');
  await page.keyboard.press("Escape");
  assert.ok(pending.length && String(await edits()) === String(pending) && await page.isDisabled("#save"),
    "changing appearance keeps the unsaved files in this tab");
  await page.click("#sync-button");
  await page.waitForSelector("#menu");
  await page.locator("#menu button").last().click();
  await page.keyboard.press("Escape");
  assert.ok(await page.evaluate(() => document.activeElement.id === "sync-button"),
    "Escape returns focus to Sync");
}
