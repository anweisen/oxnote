// Finding, creating and arranging pages: the page list with its filter, what it remembers, and the commands on it.
const assert = require("node:assert/strict");
const { focused, list, ops, painted, runCases, treeTexts } = require("./shell.js");

const texts = treeTexts;
const row = (page, name) =>
  page.locator("#tree .entry").filter({ has: page.locator(".label", { hasText: new RegExp(`^${name}$`) }) });
const menuItem = (page, name) => page.locator("#menu button", { hasText: name });
const menuAt = async (page, target) => {
  await target.click({ button: "right" });
  await page.waitForSelector("#menu");
};
const choose = async (page, target, name) => {
  await menuAt(page, target);
  await menuItem(page, name).click();
};
const outline = (page) => page.evaluate(() => {
  const els = [...document.querySelectorAll("#tree .entry")];
  return els.map((el) => "  ".repeat(el.ariaLevel - 1) + el.querySelector(".label").textContent);
});

const cases = {
  async "New page adds one after the open page and its subpages, opens it and edits its title in place"(page, tools) {
    await nested(page, tools);
    await row(page, "Two").click();
    await page.click("#new-page");
    assert.equal(await page.evaluate(() => document.activeElement.closest(".entry")?.ariaLevel), "4", "on its level");
    await page.keyboard.type("Fresh");
    assert.equal(await page.locator(".entry.editing").count(), 1);
    await page.keyboard.press("Enter");
    const rows = await outline(page);
    const at = rows.findIndex((r) => r.trim() === "Two");
    assert.deepEqual(rows.slice(at, at + 4).map((r) => r.trim()), ["Two", "Inside", "Fresh", "Three"]);
    assert.equal(await page.locator("#tree [aria-current] .label").textContent(), "Fresh");
    assert.equal(await page.textContent("#identity"), "Fresh");
    assert.equal((await focused(page)).text, "Fresh");
  },

  async "a subpage by its shortcut goes below the open page; Escape leaves it untitled"(page, tools) {
    await nested(page, tools);
    await row(page, "Three").click();
    await page.click("#t-pen");
    await page.keyboard.press("Control+Alt+Shift+n");
    await page.keyboard.type("gone");
    await page.keyboard.press("Escape");
    const rows = await outline(page);
    const at = rows.findIndex((r) => r.trim() === "Three");
    assert.equal(rows[at + 1], `${rows[at].match(/^ */)[0]}  Untitled`);
    const ops = () => page.evaluate(() => window.oxnote.viewer().op_count());
    const before = await ops();
    await tools.penStroke(page, 0.4, 0.4);
    assert.ok((await ops()) > before);
    // the title is still being edited when somebody writes
    await page.keyboard.press("Control+Alt+n");
    await page.keyboard.type("Kept");
    const more = await ops();
    await tools.penStroke(page, 0.4, 0.4);
    assert.ok((await ops()) > more);
    assert.equal(await page.textContent("#identity"), "Kept");
  },

  async "the plus of a row creates in it without moving its label"(page, tools) {
    await nested(page, tools);
    const label = async (name) => (await row(page, name).locator(".label").boundingBox());
    const before = await label("Three");
    await row(page, "Three").hover();
    await page.waitForTimeout(50);
    assert.ok(await row(page, "Three").locator(".add").isVisible());
    assert.deepEqual(await label("Three"), before);
    await row(page, "Three").locator(".add").click();
    await page.keyboard.type("Below three");
    await page.keyboard.press("Enter");
    await row(page, "Analysis").hover();
    await row(page, "Analysis").locator(".add").click();
    await page.keyboard.type("Last");
    await page.keyboard.press("Enter");
    const rows = await outline(page);
    const at = rows.findIndex((r) => r.trim() === "Three");
    assert.deepEqual(rows.slice(at, at + 3).map((r) => r.replace(rows[at].match(/^ */)[0], "")),
      ["Three", "  Below three", "Last"]);
  },

  async "with the list closed, a new page opens it for its title alone and never resizes the page"(page, tools) {
    await nested(page, tools);
    await page.click("#t-pen");
    for (const width of [1200, 600]) {
      await page.setViewportSize({ width, height: 800 });
      await painted(page);
      if (await page.isVisible("#pane")) await page.click("#navigation");
      await page.evaluate(() => {
        document.activeElement.blur();
        window.__sizes = 0;
        window.__watch?.disconnect();
        window.__watch = new ResizeObserver(() => window.__sizes++);
        window.__watch.observe(document.getElementById("canvas"));
      });
      await painted(page);
      const sizes = await page.evaluate(() => window.__sizes);
      const closed = async (how) => {
        assert.ok(await page.isHidden("#pane"), `${width} px: closed again after ${how}`);
        assert.equal(await page.getAttribute("#navigation", "aria-expanded"), "false");
      };
      await page.keyboard.press("Control+Alt+n");
      assert.ok(await page.isVisible(".entry.editing input"), `${width} px: the title is edited`);
      const [list, view] = [await page.locator("#pane").boundingBox(), await page.locator("#canvas").boundingBox()];
      assert.deepEqual([list.x, list.y], [view.x, view.y], "over the page, not over the tools");
      await page.keyboard.type(`By key ${width}`);
      await page.keyboard.press("Enter");
      await closed("Enter");
      assert.equal(await page.textContent("#identity"), `By key ${width}`);
      assert.ok(await page.evaluate(() => document.activeElement === document.body), "the focus is back on the page");
      await page.locator("#canvas").click({ button: "right" });
      await menuItem(page, "New page").click();
      await page.keyboard.type("dropped");
      await page.keyboard.press("Escape");
      await closed("Escape");
      assert.equal(await page.textContent("#identity"), "Untitled");
      // a pen that begins to write ends the title; on a narrow window that press only closes the list
      await page.keyboard.press("Control+Alt+Shift+n");
      await page.keyboard.type(`Written ${width}`);
      const box = await page.locator("#canvas").boundingBox();
      const before = await ops(page);
      await page.mouse.move(box.x + box.width * 0.8, box.y + 500);
      await page.mouse.down();
      await page.mouse.move(box.x + box.width * 0.8 + 40, box.y + 540, { steps: 5 });
      await closed("a press on the page");
      await page.mouse.up();
      await page.waitForTimeout(200);
      assert.equal(await page.textContent("#identity"), `Written ${width}`);
      assert.equal((await ops(page)) - before > 1, width > 1000, "beside the title a stroke, where one may begin");
      // a click on a row opens that page
      await page.keyboard.press("Control+Alt+n");
      const other = row(page, "Three");
      await other.scrollIntoViewIfNeeded();
      await other.click();
      assert.equal(await page.textContent("#identity"), "Three");
      await closed("a page is chosen");
      assert.equal(await page.evaluate(() => window.__sizes), sizes, `${width} px: the page kept its size`);
    }
    // a list that was open stays
    await page.setViewportSize({ width: 1200, height: 800 });
    await painted(page);
    if (await page.isHidden("#pane")) await page.click("#navigation");
    await page.keyboard.press("Control+Alt+n");
    await page.keyboard.press("Enter");
    assert.ok(await page.isVisible("#pane"));
  },

  async "a new page has its title on it as soon as that is entered"(page, tools) {
    await nested(page, tools);
    const canvas = () => page.locator("#canvas").screenshot({ style: "#over { opacity: 0 !important }" });
    await page.click("#new-page");
    await page.waitForTimeout(300);
    const blank = await canvas();
    await page.keyboard.type("Header");
    await page.keyboard.press("Enter");
    await page.waitForTimeout(300);
    const titled = await canvas();
    assert.ok(!titled.equals(blank), "without another input");
    // the same as when the page is opened again
    await row(page, "One").click();
    await row(page, "Header").click();
    await page.waitForTimeout(300);
    assert.ok((await canvas()).equals(titled));
  },

  async "names, indents and sections are changed from the menu of a row"(page, tools) {
    await nested(page, tools);
    await choose(page, row(page, "Three"), "Indent");
    assert.equal(await row(page, "Three").getAttribute("aria-level"), "5");
    await choose(page, row(page, "Three"), "Outdent");
    assert.equal(await row(page, "Three").getAttribute("aria-level"), "4");
    await menuAt(page, row(page, "One"));
    assert.equal(await menuItem(page, "Indent").getAttribute("aria-disabled"), "true");
    await page.keyboard.press("Escape");
    await choose(page, row(page, "Three"), "Rename");
    await page.keyboard.type("Drei");
    await page.keyboard.press("Enter");
    assert.equal(await row(page, "Drei").count(), 1);
    await page.keyboard.press("F2");
    await page.keyboard.type("not kept");
    await page.keyboard.press("Escape");
    assert.equal(await row(page, "Drei").count(), 1);
    await choose(page, row(page, "Analysis"), "New section below");
    await page.keyboard.type("Algebra");
    await page.keyboard.press("Enter");
    assert.equal(await row(page, "Algebra").getAttribute("aria-level"), "3");
    await choose(page, row(page, "Algebra"), "Rename");
    await page.keyboard.press("Delete");
    await page.keyboard.press("Enter");
    assert.equal(await row(page, "Algebra").count(), 1, "a section keeps a name");
  },

  async "deleting asks first, says what goes with it, and Cancel or Escape keep it"(page, tools) {
    await nested(page, tools);
    await row(page, "Inside").click();
    await tools.penStroke(page, 0.4, 0.4);
    await choose(page, row(page, "Two"), "Delete");
    assert.equal(await page.textContent("#ask-title"), 'Delete "Two"?');
    assert.equal(await page.textContent("#ask-text"),
      "1 subpage and 1 stroke will be deleted with it. This cannot be undone.");
    assert.equal(await page.evaluate(() => document.activeElement.textContent), "Cancel");
    await page.keyboard.press("Escape");
    await choose(page, row(page, "Two"), "Delete");
    await page.click("#ask .plain");
    assert.equal(await row(page, "Two").count(), 1);
    await row(page, "Two").focus();
    await page.keyboard.press("Delete");
    await page.click("#ask .danger");
    await row(page, "Two").waitFor({ state: "detached" });
    assert.equal(await row(page, "Two").count(), 0);
    assert.equal(await row(page, "Inside").count(), 0);
    assert.equal(await page.locator("#tree [aria-current]").count(), 1, "another page is open");
    await choose(page, row(page, "Term"), "Delete");
    assert.match(await page.textContent("#ask-text"), /^1 section and 2 pages will/);
  },

  async "deleting asks again if what goes is not what was said"(page, tools) {
    await nested(page, tools);
    const two = await row(page, "Two").evaluate((el) => el.item.id);
    await choose(page, row(page, "Two"), "Delete");
    assert.match(await page.textContent("#ask-text"), /^1 subpage will/);
    await page.evaluate((of) => window.oxnote.viewer().tree_edit(JSON.stringify({ do: "new_subpage", of })), two);
    const before = await ops(page);
    await page.click("#ask .danger");
    await page.waitForFunction(() => window.__questions.length === 2);
    assert.equal(await page.textContent("#ask-text"),
      "It was changed meanwhile. 2 subpages will be deleted with it. This cannot be undone.");
    assert.equal(await ops(page), before, "nothing is deleted yet");
    await page.click("#ask .danger");
    await row(page, "Two").waitFor({ state: "detached" });
    assert.equal(await page.locator(".notice").count(), 0);
  },

  async "the question to delete goes with its notebook"(page, tools) {
    await nested(page, tools);
    await choose(page, row(page, "Two"), "Delete");
    await tools.open(page, "testdata/onenote-rs/New Section Group").catch(() => {});
    assert.equal(await page.locator("#ask-title:visible", { hasText: "Delete" }).count(), 0);
  },

  async "a refused command says why and changes nothing"(page, tools) {
    await nested(page, tools);
    const before = await texts(page);
    await page.evaluate(() => (window.oxnote.viewer().tree_edit = () => {
      throw new Error("groups cannot be nested any deeper");
    }));
    await choose(page, row(page, "Term"), "New group");
    assert.equal(await page.locator(".notice").textContent(), "Groups cannot be nested any deeper");
    assert.deepEqual(await texts(page), before);
  },

  async "a read-only notebook has no commands that change it"(page, { open }) {
    await open(page, "testdata/onenote-rs/New Section Group");
    await menuAt(page, page.locator("#tree .page").first());
    assert.deepEqual(await page.$$eval("#menu button", (els) => els.map((e) => e.textContent)),
      ["Open", "Expand all", "Collapse all"]);
    await page.keyboard.press("Escape");
    await page.locator("#tree .page").first().hover();
    assert.equal(await page.locator("#tree .add:visible").count(), 0);
    await page.keyboard.press("F2");
    await page.keyboard.press("Control+Alt+n");
    assert.equal(await page.locator(".editing").count(), 0);
  },

  async "the filter finds pages by title and shows where they are; Escape clears it"(page) {
    const rows = [
      { id: "g", kind: "group", label: "Term", depth: 0, page: null },
      { id: "s", label: "Analysis", depth: 1, page: null },
      ...Array.from({ length: 400 }, (_, i) => ({ id: `a${i}`, label: `Lecture ${i}`, depth: 2, page: i })),
      { id: "sub", label: "Übung zur Lecture 399", depth: 3, page: 400 },
      { id: "t", label: "Algebra", depth: 1, page: null },
      { id: "b", label: "Bases", depth: 2, page: 401 },
    ];
    await list(page, rows, { mark: 0 });
    await page.fill("#filter", "ubung");
    await painted(page);
    assert.deepEqual(await texts(page), ["AnalysisTerm", "Übung zur Lecture 399in Lecture 399"], "without its accents");
    assert.equal(await page.textContent("#found"), "1");
    await page.keyboard.press("Enter");
    assert.equal(await page.locator("#tree [aria-current]").getAttribute("data-page"), "400", "Enter opens the first");
    await page.fill("#filter", "lecture 39");
    await painted(page);
    assert.equal(await page.textContent("#found"), "15");
    await page.fill("#filter", "l");
    await painted(page);
    assert.ok(await page.locator("#tree .entry").count() < 100, "only the rows in view");
    await page.keyboard.press("ArrowDown");
    assert.match((await focused(page)).text, /^Lecture 0/);
    await page.fill("#filter", "nothing");
    assert.equal(await page.textContent("#none"), 'No page is called "nothing".');
    await page.keyboard.press("Escape");
    await painted(page);
    assert.equal(await page.inputValue("#filter"), "");
    assert.ok(await page.locator("#tree [aria-current]").isVisible(), "the open page is in view again");
    const box = await page.locator("#tree [aria-current]").boundingBox();
    const view = await page.locator("#tree").boundingBox();
    assert.ok(box.y >= view.y && box.y + box.height <= view.y + view.height);
  },

  async "a section found by its name opens in the list"(page) {
    await list(page, [
      { id: "s", label: "Analysis", depth: 0, page: null }, { id: "a", label: "One", depth: 1, page: 0 },
      { id: "t", label: "Algebra", depth: 0, page: null }, { id: "b", label: "Two", depth: 1, page: 1 },
    ], { mark: 0 });
    await page.evaluate(async () => (await import("./tree.js")).foldAll(true));
    await page.fill("#filter", "alg");
    await row(page, "Algebra").click();
    assert.equal(await page.inputValue("#filter"), "");
    assert.deepEqual(await outline(page), ["Analysis", "  One", "Algebra", "  Two"]);
  },

  async "only the branch of the open page is expanded, and what is expanded comes back with the notebook"(page) {
    const rows = [
      { id: "g", kind: "group", label: "G", depth: 0, page: null },
      { id: "s", kind: "section", label: "S", depth: 1, page: null },
      { id: "a", kind: "page", label: "A", depth: 2, page: 0 },
      { id: "b", kind: "page", label: "B", depth: 3, page: 1 },
      { id: "t", kind: "section", label: "T", depth: 1, page: null },
      { id: "c", kind: "page", label: "C", depth: 2, page: 2 },
      { id: "u", kind: "section", label: "U", depth: 0, page: null },
      { id: "d", kind: "page", label: "D", depth: 1, page: 3 },
    ];
    const open = (id, rows) => page.evaluate(async ([rows, id]) => {
      const { outline } = await import("./tree.js");
      outline(rows, () => {}, { open: 0, id });
    }, [rows, id]);
    await open("one", rows);
    assert.deepEqual(await texts(page), ["G", "S", "A", "B", "T", "U"]);
    assert.equal(await row(page, "T").locator(".count").getAttribute("data-pages"), "1");
    await row(page, "U").click();
    await open("two", rows);
    assert.deepEqual(await texts(page), ["G", "S", "A", "B", "T", "U"], "another notebook has its own");
    await page.reload();
    await page.waitForFunction(() => window.oxnote);
    await open("one", rows);
    assert.deepEqual(await texts(page), ["G", "S", "A", "B", "T", "U", "D"]);
    await page.evaluate(() => localStorage.setItem("oxnote-tree", '[{"id": "one", "open": 5}, null'));
    await page.reload();
    await page.waitForFunction(() => window.oxnote);
    await open("one", rows);
    assert.deepEqual(await texts(page), ["G", "S", "A", "B", "T", "U"], "a broken store is the default");
  },

  async "the section of the rows in view stays at the top with its groups"(page) {
    const pages = (id, from) => Array.from({ length: 60 },
      (_, i) => ({ id: id + i, label: id + i, depth: 2, page: from + i }));
    await list(page, [{ id: "g", kind: "group", label: "Term", depth: 0, page: null },
      { id: "s", label: "Analysis", depth: 1, page: null }, ...pages("a", 0),
      { id: "t", label: "Algebra", depth: 1, page: null }, ...pages("b", 60)], { mark: 0 });
    const scroll = async (top) => {
      await page.locator("#tree").evaluate((el, top) => (el.scrollTop = top), top);
      await painted(page);
    };
    const line = () => page.locator("#here").evaluate(
      (el) => (el.hidden ? null : el.innerText.replace(/\s+/g, " ").trim()));
    assert.equal(await line(), null);
    await scroll(26 * 10);
    assert.equal(await line(), "Term Analysis");
    await scroll(26 * 61 + 13);
    const shift = await page.locator("#here > div").evaluate((el) => new DOMMatrix(getComputedStyle(el).transform).f);
    assert.equal(shift, -13, "the next heading pushes it out");
    await scroll(26 * 80);
    assert.equal(await line(), "Term Algebra");
    await page.click("#here .label");
    await painted(page);
    assert.equal(await page.locator("#tree").evaluate((el) => el.scrollTop), 26 * 62);
    // a row the keyboard comes to is not below it
    await scroll(26 * 80);
    await row(page, "b25").focus();
    for (let i = 0; i < 12; i++) await page.keyboard.press("ArrowUp");
    const [at, top] = [await page.locator(":focus").boundingBox(), await page.locator("#tree").boundingBox()];
    assert.ok(at.y >= top.y + 25.5, `${at.y} below ${top.y + 26}`);
  },

  async "a menu on the sticky section closes cleanly when that line goes away on refresh"(page) {
    const errors = [];
    page.on("pageerror", (e) => errors.push(String(e)));
    const pages = Array.from({ length: 60 }, (_, i) => ({ id: `p${i}`, kind: "page", label: `P${i}`, depth: 1, page: i }));
    await list(page, [{ id: "s", kind: "section", label: "Analysis", depth: 0, page: null }, ...pages], { mark: 0 });
    await page.locator("#tree").evaluate((el) => (el.scrollTop = 26 * 20));
    await painted(page);
    await menuAt(page, page.locator("#here .label"));
    await page.evaluate(async () => {
      const { outline } = await import("./tree.js");
      const { rowsChanged } = await import("./shell.js");
      outline([{ id: "s", kind: "section", label: "Analysis", depth: 0, page: null },
        { id: "p0", kind: "page", label: "P0", depth: 1, page: 0 }], () => {}, { refresh: true });
      rowsChanged(false);
    });
    assert.deepEqual(errors, []);
    assert.equal(await page.locator("#menu").count(), 0);
    await menuAt(page, row(page, "Analysis"));
    assert.equal(await page.locator("#menu").count(), 1);
  },

  async "a menu on the sticky section closes instead of switching to another section on refresh"(page) {
    const section = (id, n) => [{ id, kind: "section", label: id, depth: 0, page: null },
      ...Array.from({ length: n }, (_, i) => ({ id: id + i, kind: "page", label: id + i, depth: 1, page: 0 }))];
    const [a, b, c] = [section("A", 60), section("B", 60), section("C", 6)];
    const number = (arr) => {
      let n = 0;
      return arr.map((r) => (r.kind === "page" ? { ...r, page: n++ } : r));
    };
    await list(page, number([...a, ...b, ...c]), { mark: 0 });
    await page.locator("#tree").evaluate((el) => (el.scrollTop = 26 * 80));
    await painted(page);
    assert.equal(await page.textContent("#here .label"), "B");
    await menuAt(page, page.locator("#here .label"));
    // Refresh removes section B so #here now shows section A: the menu for B must close, not switch to A
    await page.evaluate(async (rows) => {
      const { outline } = await import("./tree.js");
      const { rowsChanged } = await import("./shell.js");
      outline(rows, () => {}, { refresh: true });
      rowsChanged(false);
    }, number([...a, ...c]));
    await painted(page);
    assert.equal(await page.textContent("#here .label"), "A");
    assert.equal(await page.locator("#menu").count(), 0, "menu closed when its section went away");
  },

  async "a command pressed before and released after a refresh runs for its page or not at all"(page, tools) {
    await tools.pickFolder(page, tools.notebook);
    await page.click("#new-page");
    await page.keyboard.press("Escape");
    const ids = () => page.evaluate(() => [...document.querySelectorAll("#tree .page")].map((el) => el.item.id));
    const had = await ids();
    const open = async () => {
      await page.locator("#canvas").click({ button: "right", position: { x: 220, y: 280 } });
      await page.waitForSelector("#menu");
      await page.locator("#menu button", { hasText: "New page" }).hover();
      await page.mouse.down();
    };
    // something else changed: it still does what it says
    await open();
    await page.evaluate(async () => (await import("./shell.js")).rowsChanged(false));
    await page.mouse.up();
    await page.waitForSelector(".editing input");
    await page.keyboard.press("Escape");
    const more = await ids();
    assert.equal(more.length, had.length + 1);
    // its page is gone, another one is open
    await open();
    const gone = await page.evaluate(async () => {
      const { id } = document.querySelector("#tree .page.selected").item;
      const fs = window.__oxnoteFs;
      const op = { seq: 1, clock: 9_000_000, time: 0, op: { type: "delete_page", id } };
      const log = `${fs.files()[0].path.split("/")[0]}/log/00000000-0000-4000-8000-0000000000ef/00000000.jsonl`;
      fs.seed([{ path: log, bytes: new TextEncoder().encode(`${JSON.stringify(op)}\n`) }]);
      // a header that changed has the folder read again
      const header = await (await window.showDirectoryPicker()).getFileHandle("oxnote.json");
      const text = await (await header.getFile()).text();
      const file = await header.createWritable();
      await file.write(`${text} `);
      await file.close();
      await window.oxnote.save();
      await window.oxnote.saves();
      return id;
    });
    const left = await ids();
    assert.ok(!left.includes(gone), "the page is gone");
    await page.mouse.up();
    await page.waitForTimeout(150);
    assert.deepEqual(await ids(), left);
    assert.equal(await page.locator("#menu, .editing input").count(), 0);
  },

  async "recycled rows keep nothing from the row they showed before"(page, tools) {
    await tools.pickFolder(page, tools.notebook);
    const rows = [
      { id: "g0", kind: "group", label: "Alpha", depth: 0, page: null },
      { id: "s0", kind: "section", label: "Colored", depth: 1, page: null, color: "#8aa8e4" },
      { id: "p0", kind: "page", label: "Parent", depth: 2, page: 0 },
      { id: "p1", kind: "page", label: "Child", depth: 3, page: 1 },
      ...Array.from({ length: 80 }, (_, i) => ({ id: `m${i}`, kind: "page", label: `Mid ${i}`, depth: 2, page: i + 2 })),
      { id: "g1", kind: "group", label: "Beta", depth: 0, page: null },
      { id: "s1", kind: "section", label: "Plain", depth: 1, page: null, color: null },
      { id: "p90", kind: "page", label: "Leaf", depth: 2, page: 82 },
    ];
    await list(page, rows, { mark: 0 });
    // Right-click Colored so it gets .target, then scroll far down and back
    await menuAt(page, row(page, "Colored"));
    await page.locator("#tree").evaluate((el) => (el.scrollTop = 26 * 75));
    await painted(page);
    const checkBottom = await page.evaluate(() => {
      const plain = [...document.querySelectorAll("#tree .rows .section")].find((el) => el.item.id === "s1");
      const leaf = [...document.querySelectorAll("#tree .rows .page")].find((el) => el.item.id === "p90");
      return {
        plainColor: plain.style.getPropertyValue("--color"),
        plainTarget: plain.classList.contains("target"),
        plainTitle: plain.dataset.hintCut,
        plainAria: plain.getAttribute("aria-label"),
        leafSelected: leaf.classList.contains("selected") || !!leaf.getAttribute("aria-current"),
        leafArrowTitle: leaf.firstElementChild.getAttribute("data-hint"),
        leafExpanded: leaf.getAttribute("aria-expanded"),
        leafMarks: leaf.querySelectorAll("mark").length,
        leafWithin: leaf.querySelectorAll(".within").length,
        leafEditing: leaf.classList.contains("editing") || leaf.querySelectorAll("input").length,
      };
    });
    assert.deepEqual(checkBottom, {
      plainColor: "", plainTarget: false, plainTitle: "Plain, section", plainAria: "Plain, section",
      leafSelected: false, leafArrowTitle: null, leafExpanded: null, leafMarks: 0, leafWithin: 0, leafEditing: 0,
    });
    // Filter so <mark> and .within appear, then clear filter and check no stale mark/within remains
    await page.keyboard.press("Escape");
    await page.fill("#filter", "Child");
    await painted(page);
    assert.ok(await page.locator("#tree mark").count() > 0);
    assert.ok(await page.locator("#tree .within").count() > 0);
    await page.fill("#filter", "");
    await painted(page);
    assert.equal(await page.locator("#tree mark").count(), 0);
    assert.equal(await page.locator("#tree .within").count(), 0);
    // A focused row's DOM element is never recycled onto a different row
    await row(page, "Parent").focus();
    await page.evaluate(() => (window.__oldEl = document.activeElement));
    await list(page, [{ id: "n0", kind: "section", label: "Other", depth: 0, page: null },
      { id: "n1", kind: "page", label: "New", depth: 1, page: 0 }], { mark: 0 });
    assert.equal(await page.evaluate(() =>
      [...document.querySelectorAll("#tree .rows .entry")].includes(window.__oldEl)), false);
  },

  async "the notebook is named above the rows, by its folder or its files, and has the menu of the list"(page, tools) {
    const name = async () => (await page.isVisible("#notebook")) ? page.textContent("#notebook .label") : null;
    const tree = () => page.getAttribute("#tree .rows", "aria-label");
    assert.equal(await name(), null, "none is open");
    await tools.pickFolder(page, tools.notebook);
    assert.deepEqual([await name(), await tree()], ["smoke", "smoke"]);
    assert.equal(await page.getAttribute("#notebook", "data-hint-cut"), "smoke");
    const entries = await page.locator("#tree .entry").count();
    await page.click("#notebook");
    assert.equal(await page.locator("#notebook :focus, #notebook:focus, #notebook[aria-selected]").count(), 0);
    await menuAt(page, page.locator("#notebook"));
    assert.deepEqual(await page.$$eval("#menu .text", (els) => els.map((el) => el.textContent)),
      ["New page", "New section", "New group", "Expand all", "Collapse all"]);
    assert.ok(await page.locator("#notebook.target").count());
    await menuItem(page, "New section").click();
    await page.keyboard.press("Enter");
    assert.equal(await page.locator("#notebook.target").count(), 0);
    assert.equal(await page.locator("#tree .entry").count(), entries + 1);
    assert.equal(await name(), "smoke", "a refresh keeps it");
    await page.click("#save");
    await page.waitForFunction(() => document.getElementById("save").disabled);
    const long = "A notebook with a name that is far too long for the list";
    await tools.open(page, tools.notebook, false, `University/${long}.oxnote`);
    assert.equal(await name(), long, "the folder of the notebook, not the one around it");
    const [label, pane] = await Promise.all(["#notebook .label", "#pane"].map((s) => page.locator(s).boundingBox()));
    assert.ok(label.x + label.width < pane.x + pane.width, "inside the list");
    assert.ok(await page.locator("#notebook .label").evaluate((el) => el.scrollWidth > el.clientWidth));
    assert.equal(await page.getAttribute("#notebook", "data-hint-cut"), long);
    const one = { url: "/testdata/joplin-converter/ink.one", name: "Physics.one" };
    const files = (names) => page.evaluate(async ([url, names]) => {
      const bytes = await (await fetch(url)).arrayBuffer();
      await window.oxnote.open(names.map((path) => ({ path, file: new File([bytes], path) })));
    }, [one.url, names]);
    await files([one.name]);
    assert.deepEqual([await name(), await tree()], ["Physics", "Physics"]);
    await files([one.name, "Chemistry.one", "Maths.one"]);
    assert.equal(await name(), "Physics and 2 more");
    await files(["Old term/Physics.one", "Old term/Maths.one"]);
    assert.equal(await name(), "Old term");
  },

  async "groups and sections have a mark of their kind, pages have none"(page) {
    await list(page, [{ id: "g", kind: "group", label: "Term", depth: 0, page: null },
      { id: "s", label: "Analysis", depth: 1, page: null, color: "#8aa8e4" },
      { id: "a", label: "One", depth: 2, page: 0 }, { id: "b", label: "Inside", depth: 3, page: 1 },
      { id: "h", kind: "group", label: "Older", depth: 1, page: null },
      { id: "t", label: "Loose", depth: 0, page: null }], { mark: 0 });
    const marks = (selector) => page.$$eval(selector, (els) => els.map((el) => {
      const kind = el.querySelector(".kind");
      const style = kind && getComputedStyle(kind, "::before");
      return kind && [style.maskImage, style.backgroundColor];
    }));
    const [group, section, one, inside, older, loose] = await marks("#tree .entry");
    assert.deepEqual([one, inside], [null, null]);
    assert.equal(section[1], "rgb(138, 168, 228)");
    assert.equal(section[0], loose[0]);
    assert.notEqual(section[1], loose[1], "one without a colour is neutral");
    assert.equal(group[1], older[1]);
    assert.equal(new Set([group[0], older[0], section[0]]).size, 3, "an empty group is drawn closed");
    const place = (name) => row(page, name).evaluate((el) => {
      const range = document.createRange();
      range.selectNodeContents(el.querySelector(".label"));
      return [el.querySelector(".kind")?.getBoundingClientRect().left, range.getBoundingClientRect().left];
    });
    assert.deepEqual(await place("Analysis"), await place("Older"), "one level, one line");
    assert.deepEqual(await place("Term"), await place("Loose"));
    assert.equal((await place("Analysis"))[1] - (await place("Term"))[1], 12);
    const names = () => page.$$eval("#tree .entry", (els) => els.map((el) => [el.dataset.hint ?? el.dataset.hintCut, el.ariaLabel]));
    assert.deepEqual(await names(), [["Term, section group", "Term, section group"],
      ["Analysis, section", "Analysis, section"], ["One", null], ["Inside", null],
      ["Older, section group", "Older, section group"], ["Loose, section", "Loose, section"]]);
    await row(page, "Term").click();
    const [folded] = await marks("#tree .entry");
    assert.equal(folded[0], older[0], "closed");
    await row(page, "Term").click();
    await page.fill("#filter", "analysis");
    assert.deepEqual(await marks("#tree .entry"), [section]);
    assert.deepEqual(await names(), [["Term / Analysis, section", "Analysis, section, in Term"]]);
    const drawings = await page.evaluate(async () => {
      const { icon } = await import("./icons.js");
      return ["group", "section"].map((name) => icon(name).firstElementChild.getAttribute("d"));
    });
    [folded, section].forEach(([mask], i) => assert.ok(decodeURIComponent(mask).includes(drawings[i])));
    assert.ok(drawings.every(Boolean) && drawings[0] !== drawings[1], "as in the menus");
  },

  async "a deep page keeps room for its title"(page) {
    await list(page, [{ id: "s", label: "S", depth: 0, page: null },
      ...Array.from({ length: 24 },
        (_, i) => ({ id: `p${i}`, label: "A title that is long enough", depth: i + 1, page: i }))]);
    const widths = await page.$$eval("#tree .entry .label", (els) => els.map((el) => el.getBoundingClientRect().width));
    assert.ok(Math.min(...widths) > 90, `${Math.min(...widths)}`);
  },

  async "a name is edited while its row is scrolled away and the notebook refreshes"(page, tools) {
    await nested(page, tools);
    const edit = (command) => page.evaluate(async (commands) => {
      const { outline } = await import("./tree.js");
      let rows;
      for (const command of commands) {
        ({ rows } = JSON.parse(window.oxnote.viewer().tree_edit(JSON.stringify(command))));
      }
      outline(rows, () => {}, { refresh: true });
    }, command);
    const last = await row(page, "Three").evaluate((el) => el.item.id);
    await edit(Array.from({ length: 200 }, () => ({ do: "new_page", after: last })));
    await choose(page, row(page, "One"), "Rename");
    await page.keyboard.type("Uno");
    const input = page.locator(".entry.editing input");
    await page.locator("#tree").evaluate((el) => (el.scrollTop = 150 * el.querySelector(".entry").offsetHeight));
    await painted(page);
    const away = async () => {
      const [top, bottom] = await page.locator("#tree").evaluate((el) =>
        [el.getBoundingClientRect().top, el.getBoundingClientRect().bottom]);
      const { y } = await input.boundingBox();
      return y < top - 1000 || y > bottom + 1000;
    };
    assert.ok(await away(), "far beyond the rows that are there");
    assert.ok(await page.locator("#tree .entry").count() < 100);
    await edit([{ do: "new_group", parent: null, name: "Other" }]);
    assert.ok(await away(), "a refresh does not bring it back");
    // typing scrolls to it, as in any field
    await page.keyboard.type("s");
    await page.keyboard.press("Enter");
    await painted(page);
    assert.equal(await row(page, "Unos").count(), 1);
  },

  async "a name nobody typed in follows the title; one that was typed wins"(page, tools) {
    await nested(page, tools);
    // what another device did, as the page shows it
    const theirs = (name, title) => page.evaluate(async ([name, title]) => {
      const { outline } = await import("./tree.js");
      const { id } = [...document.querySelectorAll("#tree .entry")].find((el) => el.item.name === name).item;
      const { rows } = JSON.parse(window.oxnote.viewer().tree_edit(JSON.stringify({ do: "rename", id, name: title })));
      outline(rows, () => {}, { refresh: true });
    }, [name, title]);
    const input = page.locator(".entry.editing input");
    await choose(page, row(page, "One"), "Rename");
    await theirs("One", "Theirs");
    assert.equal(await input.inputValue(), "Theirs");
    assert.deepEqual(await input.evaluate((el) => [el.selectionStart, el.selectionEnd]), [0, 6]);
    const before = await ops(page);
    await page.keyboard.press("Enter");
    assert.equal(await row(page, "Theirs").count(), 1);
    assert.equal(await ops(page), before, "nothing is written");
    await choose(page, row(page, "Theirs"), "Rename");
    await page.keyboard.type("Mine");
    await theirs("Theirs", "Again");
    assert.equal(await input.inputValue(), "Mine");
    await page.keyboard.press("Enter");
    assert.equal(await row(page, "Mine").count(), 1);
    assert.equal(await row(page, "Again").count(), 0);
  },

  async "a name that was refused stays until it is taken, given up or its page is deleted"(page, tools) {
    await nested(page, tools);
    const refuse = (on) => page.evaluate((on) => {
      const viewer = window.oxnote.viewer();
      if (!on) return delete viewer.tree_edit;
      viewer.tree_edit = (command) => {
        if (JSON.parse(command).do === "rename") throw new Error("no names today");
        return Object.getPrototypeOf(viewer).tree_edit.call(viewer, command);
      };
    }, on);
    const input = page.locator(".entry.editing input");
    const begin = async (name, text) => {
      await choose(page, row(page, name), "Rename");
      await page.keyboard.type(text);
    };
    await refuse(true);
    await begin("One", "Uno");
    await page.fill("#filter", "Three");
    assert.equal(await input.inputValue(), "Uno");
    assert.equal(await page.textContent("#found"), "1", "it is not one of those that were found");
    await page.fill("#filter", "nothing like it");
    assert.equal(await input.inputValue(), "Uno");
    assert.match(await page.textContent("#none"), /^No page is called/);
    await page.keyboard.press("Enter");
    assert.equal(await input.inputValue(), "Uno");
    await page.fill("#filter", "Three");
    await page.keyboard.press("Enter");
    assert.equal(await page.textContent("#identity"), "Three", "Enter opens what was found");
    await page.keyboard.press("Escape");
    await page.click("#clear-filter").catch(() => {});
    // the branch it is in stays open
    await page.evaluate(async () => (await import("./tree.js")).foldAll(true));
    assert.equal(await input.inputValue(), "Uno");
    await input.press("Escape");
    assert.equal(await input.count(), 0);
    assert.equal(await row(page, "One").count(), 1);
    await begin("One", "Uno");
    await page.fill("#filter", "Three");
    await refuse(false);
    await input.press("Enter");
    assert.equal(await input.count(), 0, "it is taken");
    assert.deepEqual((await texts(page)).filter((t) => /Uno|One/.test(t)), [], "and is where the filter has it");
    await page.click("#clear-filter");
    assert.equal(await row(page, "Uno").count(), 1);
    await refuse(true);
    await begin("Uno", "Lost");
    await choose(page, row(page, "Analysis"), "Delete");
    assert.equal(await input.inputValue(), "Lost");
    await page.click("#ask .danger");
    await row(page, "Analysis").waitFor({ state: "detached" });
    assert.equal(await input.count(), 0);
    const notices = await page.$$eval(".notice", (els) => els.map((el) => el.innerText.trim()));
    assert.ok(notices.includes('"Uno" was deleted. The new name "Lost" is lost.'), notices.join("|"));
  },

  // the states and transitions of a draft, as tree.js has them
  async "a name being edited goes from state to state as it should"(page, tools) {
    await tools.pickFolder(page, tools.notebook);
    await page.evaluate(async () => {
      const { outline, markPage } = await import("./tree.js");
      const { solved } = await import("./notices.js");
      const viewer = window.oxnote.viewer();
      const row = (id, kind, depth, label, page = null) => ({ id, kind, depth, label, page });
      const show = (refresh) => {
        let count = 0;
        const rows = window.__rows.map((r) => ({ ...r, page: r.kind === "page" ? count++ : null }));
        outline(rows, () => {}, { refresh, open: 0, gone: (id) => window.__deleted.has(id) });
        markPage(0);
        return rows;
      };
      viewer.tree_edit = (json) => {
        const { id, name } = JSON.parse(json);
        if (window.__refuse) throw new Error("no names today");
        window.__edits++;
        window.__rows = window.__rows.map((r) => (r.id === id ? { ...r, label: name } : r));
        return JSON.stringify({ rows: show(true), page: 0, id });
      };
      window.__start = () => {
        document.activeElement.blur();
        window.__refuse = false;
        window.__edits = 0;
        window.__deleted = new Set();
        window.__rows = [row("s", "section", 0, "Section"), row("o", "page", 1, "Other"), row("p", "page", 1, "Old"),
          row("l", "page", 1, "Last"), row("z", "section", 0, "Old")];
        solved("rename", "tree");
        show(false);
      };
      window.__show = show;
    });
    const label = (id) => page.evaluate((id) =>
      [...document.querySelectorAll("#tree .entry")].find((el) => el.item.id === id)
        ?.querySelector(".label").textContent ?? null, id);
    const press = (key) => page.locator(".entry.editing input").press(key);
    const news = (id, change) => page.evaluate(([id, change]) => {
      const at = window.__rows.findIndex((r) => r.id === id);
      const old = window.__rows[at] ?? window.__old;
      if (at >= 0) window.__old = old;
      const others = window.__rows.filter((r) => r.id !== id);
      if (change === "deleted") window.__deleted.add(id);
      if (change === "title") old.label = "New";
      const back = id === "z" ? 4 : 2;
      window.__rows = ["missing", "deleted"].includes(change) ? others : others.toSpliced(back, 0, { ...old });
      window.__show(true);
    }, [id, change]);
    const events = {
      type: () => press("Control+a").then(() => page.keyboard.type("Mine")),
      take: () => press("Enter"),
      refuse: async () => {
        await page.evaluate(() => (window.__refuse = true));
        await press("Enter");
        await page.evaluate(() => (window.__refuse = false));
      },
      escape: () => press("Escape"),
      missing: (id) => news(id, "missing"),
      back: (id) => news(id, "back"),
      title: (id) => news(id, "title"),
      deleted: (id) => news(id, "deleted"),
      filter: async () => {
        await page.evaluate(() => (window.__refuse = true));
        await page.fill("#filter", "last");
        await page.fill("#filter", "");
        await page.evaluate(() => (window.__refuse = false));
      },
      fold: () => page.evaluate(async () => (await import("./tree.js")).foldAll(true)),
    };
    const AWAY = '"Old" is not in the notebook at the moment. It can be renamed when it is back.';
    const LOST = '"Old" was deleted. The new name "Mine" is lost.';
    const NO = "No names today";
    // what happens: the field, the row, the notice, how many names were written
    const table = [
      ["", "Old", "Old", "", 0],
      ["take", null, "Old", "", 0],
      ["escape", null, "Old", "", 0],
      ["title", "New", "New", "", 0],
      ["title take", null, "New", "", 0],
      ["missing", "Old", "Old", AWAY, 0],
      ["missing take", null, null, "", 0],
      ["missing back", "Old", "Old", "", 0],
      ["missing title", "New", "New", "", 0],
      ["deleted", null, null, '"Old" was deleted.', 0],
      ["fold", "Old", "Old", "", 0],
      ["type", "Mine", "Old", "", 0],
      ["type take", null, "Mine", "", 1],
      ["type refuse", "Mine", "Old", NO, 0],
      ["type refuse take", null, "Mine", "", 1],
      ["type refuse escape", null, "Old", NO, 0],
      ["type refuse title take", null, "Mine", "", 1],
      ["type refuse missing", "Mine", "Old", `${NO}|${AWAY}`, 0],
      ["type refuse deleted", null, null, `${NO}|${LOST}`, 0],
      ["type escape", null, "Old", "", 0],
      ["type title", "Mine", "New", "", 0],
      ["type title escape", null, "New", "", 0],
      ["type title take", null, "Mine", "", 1],
      ["type deleted", null, null, LOST, 0],
      ["type filter", "Mine", "Old", NO, 0],
      ["type fold", "Mine", "Old", "", 0],
      ["type missing", "Mine", "Old", AWAY, 0],
      ["type missing missing", "Mine", "Old", AWAY, 0],
      ["type missing take", "Mine", "Old", AWAY, 0],
      ["type missing escape", null, null, "", 0],
      ["type missing filter", "Mine", "Old", AWAY, 0],
      ["type missing fold", "Mine", "Old", AWAY, 0],
      ["type missing deleted", null, null, LOST, 0],
      ["type missing back", "Mine", "Old", "", 0],
      ["type missing back take", null, "Mine", "", 1],
      ["type missing title take", null, "Mine", "", 1],
      ["type missing back missing", "Mine", "Old", AWAY, 0],
      ["type missing back deleted", null, null, LOST, 0],
    ];
    const wrong = [];
    for (const id of ["p", "z"]) {
      for (const [path, ...expected] of table) {
        await page.evaluate(() => window.__start());
        await page.waitForFunction(() => !document.querySelector(".notice"));
        await page.evaluate(async (id) => (await import("./tree.js")).rename(id), id);
        for (const step of path.split(" ").filter(Boolean)) await events[step](id);
        const field = page.locator(".entry.editing input");
        const notices = await page.$$eval(".notice:not(.leaving)", (els) => els.map((el) => el.innerText).join("|"));
        const got = [(await field.count()) ? await field.inputValue() : null, await label(id), notices,
          await page.evaluate(() => window.__edits)];
        if (JSON.stringify(got) !== JSON.stringify(expected)) wrong.push(`${id}: ${path}: ${JSON.stringify(got)}`);
      }
    }
    assert.deepEqual(wrong, []);
  },

  async "a file goes onto the page it was picked for, also if the list changes meanwhile"(page, tools) {
    await nested(page, tools);
    await row(page, "Three").click();
    await page.evaluate(() => {
      const read = File.prototype.arrayBuffer;
      File.prototype.arrayBuffer = async function () {
        File.prototype.arrayBuffer = read;
        await new Promise((go) => (window.__go = go));
        return read.call(this);
      };
    });
    await page.setInputFiles("#insert-file", { name: "a.png", mimeType: "image/png", buffer: Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64") });
    await page.waitForFunction(() => window.__go);
    await choose(page, row(page, "One"), "New subpage");
    await page.keyboard.press("Escape");
    await row(page, "Three").click();
    await page.evaluate(() => window.__go());
    await page.waitForFunction(() => /inserted/.test(document.getElementById("status").textContent));
    assert.equal(await page.textContent("#status"), "inserted a.png");
  },

  async "the width of the list can be dragged, is remembered and resets on a double click"(page) {
    const width = async () => Math.round((await page.locator("#pane").boundingBox()).width);
    const handle = async () => {
      const b = await page.locator("#resize").boundingBox();
      return [b.x + b.width / 2, b.y + 300];
    };
    assert.equal(await width(), 248);
    const [x, y] = await handle();
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + 60, y, { steps: 4 });
    await page.mouse.up();
    assert.equal(await width(), 308);
    await page.reload();
    await page.waitForFunction(() => window.oxnote);
    assert.equal(await width(), 308);
    await page.mouse.dblclick(...(await handle()));
    assert.equal(await width(), 248);
    await page.locator("#resize").focus();
    await page.keyboard.press("ArrowLeft");
    assert.equal(await width(), 232);
    await page.evaluate(() => localStorage.setItem("oxnote-pane", "99999"));
    await page.reload();
    await page.waitForFunction(() => window.oxnote);
    assert.equal(await width(), 248, "nonsense is the default");
  },
};

// groups, a section and pages made as a user does: One, Two with Inside, Three in Term / Maths / Analysis
async function nested(page, { pickFolder, notebook }) {
  await pickFolder(page, notebook);
  const name = async (text) => {
    await page.keyboard.type(text);
    await page.keyboard.press("Enter");
  };
  const box = await page.locator("#tree").boundingBox();
  await page.mouse.click(box.x + 120, box.y + box.height - 20, { button: "right" });
  await menuItem(page, "New group").click();
  await name("Term");
  await choose(page, row(page, "Term"), "New group");
  await name("Maths");
  await choose(page, row(page, "Maths"), "New section");
  await name("Analysis");
  for (const title of ["One", "Two", "Three"]) {
    await choose(page, row(page, "Analysis"), "New page");
    await name(title);
  }
  await choose(page, row(page, "Two"), "New subpage");
  await name("Inside");
}

module.exports = (tools) => runCases({ ...cases, ...require("./dropped.js") }, tools);
