// The language of the page: the browser's or the setting, changed at once everywhere and shared by the tabs, and no
// text that does not come from the catalog (the pseudo-language of a build with PSEUDO=1 shows those).
const assert = require("node:assert/strict");
const { list, runCases } = require("./shell.js");

const ready = (page) => page.waitForFunction(() => window.oxnote);
const lang = (page) => page.getAttribute("html", "lang");
const stored = (page) => page.evaluate(() => JSON.parse(localStorage.getItem("oxnote-settings") ?? "{}"));

// the page as a browser with these preferred languages has it
async function speaks(page, languages) {
  await page.addInitScript((languages) => Object.defineProperty(navigator, "languages", { get: () => languages, configurable: true }),
    languages);
  await page.reload();
  await ready(page);
}

async function choose(page, value) {
  await page.click("#settings-button");
  await page.click('#categories [data-category="appearance"]');
  await page.click(`#languages label:has(input[value="${value}"])`);
}

const rows = [
  { id: 1, depth: 0, label: "Gruppe", page: null, kind: "group" },
  { id: 2, depth: 1, label: "Abschnitt", page: null, kind: "section" },
  { id: 3, depth: 2, label: "Parent", page: 0, kind: "page" },
  { id: 4, depth: 3, label: "", page: 1, kind: "page" },
];

async function checkLayout(empty) {
  const { change, t } = window.oxLang;
  const { closeMenu, renewMenu } = await import("./menu.js");
  const { notice, solved } = await import("./notices.js");
  const { ask } = await import("./modal.js");
  const $ = (s) => document.querySelector(s);
  const errors = new Set();
  const range = document.createRange();
  const measure = document.createElement("canvas").getContext("2d");

  for (const theme of ["light", "dark"]) for (const language of ["en", "de", "pseudo"]) {
    document.documentElement.dataset.theme = theme;
    change(language);
    function fail(el, why) {
      const name = el.id || el.className || el.parentElement.id || el.tagName;
      errors.add([theme, language, name, why].join(" "));
    }

    function scan(selector) {
      const root = $(selector);
      if (!root?.clientWidth) throw Error("missing " + selector);
      for (const el of [root, ...root.querySelectorAll("*")]) {
        if (!(el instanceof HTMLElement) || !el.getClientRects().length) continue;
        const style = getComputedStyle(el);
        if (style.visibility === "hidden" || style.fontSize === "0px") continue;
        const name = el.matches("#identity, #access, .label, .within, .groups") && style.textOverflow === "ellipsis";
        if (name && el.textContent && !el.clientWidth) fail(el, "no room for name");
        if (name && el.textContent && !el.closest("[data-hint], [data-hint-cut]")) fail(el, "no tooltip");
        if (el.matches("input")) {
          if (!el.value && el.placeholder) {
            measure.font = style.fontSize + " " + style.fontFamily;
            if (measure.measureText(el.placeholder).width + parseFloat(style.paddingLeft)
              + parseFloat(style.paddingRight) > el.getBoundingClientRect().width + 1) fail(el, "placeholder");
          }
          continue;
        }
        // The pane's resize handle and the wider pressure targets extend past their parents on purpose.
        const hasText = [...el.childNodes].some((n) => n.nodeType === 3 && n.data.trim());
        if (!name && el.clientWidth && el.scrollWidth > el.clientWidth + 1 && el.id !== "strip"
          && (hasText || style.overflowX !== "visible")) fail(el, "width");
        if (style.overflowY === "hidden" && el.scrollHeight > el.clientHeight + 1) fail(el, "height");
        for (const node of el.childNodes) {
          if (node.nodeType !== Node.TEXT_NODE || !node.data.trim()) continue;
          if (el.closest("#options, #strip, #menu, #sync, #notices, #ask")) {
            el.scrollIntoView({ block: "nearest", inline: "nearest" });
          }
          range.selectNodeContents(node);
          for (const r of range.getClientRects()) {
            if (!r.width || !r.height) continue;
            const box = el.getBoundingClientRect();
            const left = name ? Math.max(r.left, box.left) : r.left;
            const right = name ? Math.min(r.right, box.right) : r.right;
            if (left < -1 || right > innerWidth + 1) fail(el, "outside");
            const y = r.top + r.height / 2;
            for (const x of [left + 1, (left + right) / 2, right - 1]) {
              const hit = document.elementFromPoint(x, y);
              if (hit && (el.contains(hit) || hit.contains(el) || hit.closest("label")?.contains(el))) continue;
              fail(el, "under " + (hit?.id || hit?.className || hit?.tagName || "viewport"));
            }
          }
        }
      }
    }

    if (innerWidth <= 672 && !$("#pane").hidden) $("#navigation").click();
    if (empty) {
      $("#busy").hidden = false;
      scan("#busy");
      $("#busy").hidden = true;
      scan("#hint");
      $("#failed span").textContent = t.load_failed;
      $("#failed button").textContent = t.load_again;
      $("#failed").hidden = false;
      scan("#failed");
      $("#failed").hidden = true;
      continue;
    }
    const sync = $("#sync-button");
    const save = $("#save");
    const viewer = window.oxnote.viewer();
    const size = () => [$("header").offsetHeight, $("#stage").offsetHeight].join("/");
    const before = size();
    const iconWidth = sync.offsetWidth;
    for (const hidden of [true, false]) {
      $("#access").hidden = hidden;
      const base = size();
      if (base !== before) fail($("#access"), "resize " + before + " to " + base);
      const realSync = viewer.sync_status.bind(viewer);
      for (const [state, setup, blocked, failure] of [
        ["in_sync", () => viewer.write_notebook(false), false, undefined],
        ["waiting", () => viewer.write_notebook(true), false, undefined],
        ["paused", () => viewer.write_notebook(false), true, undefined],
        ["waiting", () => {
          viewer.write_notebook(false);
          viewer.write_failed(t.edits_paused, true, performance.now());
        }, false, t.edits_paused],
      ]) {
        setup();
        const sample = realSync(window.oxLang.lang(), blocked, failure);
        viewer.write_notebook(false);
        const { state: actual, name, tooltip, summary, actions, warns } = JSON.parse(sample);
        if (actual !== state) fail(sync, "unexpected state " + actual);
        viewer.sync_status = () => sample;
        sync.click();
        if ($("#menu .say strong").textContent !== name) fail(sync, "wrong explanation");
        const labels = [...document.querySelectorAll("#menu button .text")].map((el) => el.textContent);
        if (labels.join("/") !== actions.map((a) => a.label).join("/")) fail(sync, "wrong actions");
        scan("#menu");
        $("#menu button:last-child").click();
        if (sync.getAttribute("aria-label") !== tooltip
          || $("#sync-summary").textContent !== summary) fail(sync, "missing status");
        if (sync.classList.contains("warn") !== warns) fail(sync, "warning");
        if (sync.offsetWidth !== iconWidth) fail(sync, "icon width");
        if (size() !== base) fail(sync, "status resize " + base + " to " + size());
        delete viewer.sync_status;
        $("#close-sync").click();
      }
      save.disabled = false;
      save.querySelector("span").textContent = t.save_count(123);
      if (size() !== base) fail(save, "resize " + base + " to " + size());
      save.disabled = true;
      save.querySelector("span").textContent = t.save;
    }
    if (!save.getAttribute("aria-label")) fail(save, "missing name");
    for (const el of [sync, $("#touch")]) {
      if (el.textContent || !el.getAttribute("aria-label") || el.offsetWidth !== el.offsetHeight) fail(el, "icon");
    }
    if (innerWidth > 672 && ($("header").offsetHeight !== $("#navigation").offsetHeight + 5
      || $("#identity").clientWidth < 80)) fail($("#identity"), "crowded header " + before);
    scan("header");
    const badge = $("#access").getBoundingClientRect();
    for (const button of $(".commands").children) {
      const rect = button.getBoundingClientRect();
      if (rect.left < badge.right && rect.right > badge.left && rect.top < badge.bottom && rect.bottom > badge.top)
        fail(button, "under access");
    }
    for (const side of ["left", "right", "top"]) {
      document.documentElement.dataset.dock = side;
      scan("#dock");
    }
    if ($("#pane").hidden) $("#navigation").click();
    scan("#pane");
    const tree = $("#tree");
    tree.style.flex = "0 0 2.5rem";
    tree.scrollTop = tree.scrollHeight;
    tree.onscroll();
    scan("#here > div");
    if (getComputedStyle($("#here > div")).userSelect !== "none") fail(tree, "selectable sticky row");
    tree.style.flex = "";
    tree.scrollTop = 0;
    tree.onscroll();
    for (const target of [".page", ".section", "#notebook", "#dock", "header", "#stage", "#filter"]) {
      const el = $(target);
      const tab = el.getAttribute("tabindex");
      el.tabIndex = -1;
      el.focus({ preventScroll: true });
      el.dispatchEvent(new KeyboardEvent("keydown", { key: "ContextMenu", bubbles: true }));
      scan("#menu");
      const label = el.querySelector(".label");
      if (label && !$("#menu .name")?.textContent.includes(label.textContent)) fail(el, "full name missing");
      if (target === "#notebook") {
        const name = label.textContent;
        label.textContent = "";
        renewMenu();
        const unnamed = $("#menu");
        renewMenu();
        if ($("#menu") !== unnamed) fail(el, "empty name rebuilt menu");
        label.textContent = name;
      }
      closeMenu();
      if (tab === null) el.removeAttribute("tabindex");
      else el.setAttribute("tabindex", tab);
    }
    $("#filter").value = "z".repeat(80);
    $("#filter").dispatchEvent(new Event("input", { bubbles: true }));
    scan("#none");
    $("#clear-filter").click();
    $("#sync-button").click();
    scan("#menu");
    $("#menu button:last-child").click();
    scan("#sync");
    $("#close-sync").click();
    notice(() => t.crashed, { problem: true, about: "layout", action: { label: () => t.load_again } });
    scan("#notices");
    solved("layout");
    $("#settings-button").click();
    for (const button of $("#categories").children) {
      button.click();
      scan("#settings");
    }
    $("#setting-search").value = "theme";
    $("#setting-search").dispatchEvent(new Event("input", { bubbles: true }));
    scan("#settings");
    $("#setting-search").value = "z".repeat(80);
    $("#setting-search").dispatchEvent(new Event("input", { bubbles: true }));
    scan("#settings");
    $("#close-settings").click();
    const answer = ask(() => t.lose_title, () => t.lose_since_opened({ name: "x".repeat(80), why: t.no_folder }),
      () => t.lose_edits, { cancel: () => t.stay, other: () => t.save_and_open });
    await Promise.resolve();
    scan("#ask");
    $("#ask button").click();
    await answer;
  }
  return [...errors];
}

const cases = {
  async "labels fit and stay clear of other controls"(page, { open, notebook }) {
    const widths = [360, 390, 768, 961, 1024, 1200, 1440, 1920];
    const failures = [];
    // Include non-interactive text in hit testing and skip the fade after dismissing a notice.
    await page.addStyleTag({
      content: "#hint, #busy, #settings .field kbd { pointer-events: auto } .leaving { display: none }",
    });
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.evaluate(() => document.fonts.ready);
    for (const empty of [true, false]) {
      if (!empty) {
        await open(page, notebook);
        await page.evaluate(async (rows) => {
          const { outline, foldAll, markPage } = await import("./tree.js");
          const name = "Long".repeat(32);
          rows[2].label = name;
          outline(rows, markPage, { name });
          foldAll(false);
          markPage(0);
          window.oxnote.setTool("pen");
        }, rows);
      }
      for (const width of widths) {
        await page.setViewportSize({ width, height: 800 });
        const errors = await page.evaluate(checkLayout, empty);
        failures.push(...errors.map((e) => width + " " + e));
      }
    }
    const session = await page.context().newCDPSession(page);
    await session.send("Emulation.setTouchEmulationEnabled", { enabled: true });
    assert.ok(await page.evaluate(() => matchMedia("(pointer: coarse)").matches));
    for (const width of [360, 390, 961, 1200]) {
      await page.setViewportSize({ width, height: 800 });
      const errors = await page.evaluate(checkLayout, false);
      failures.push(...errors.map((e) => "touch " + width + " " + e));
    }
    assert.deepEqual(failures, []);
  },

  async "the language is the browser's, with regional forms and English for others"(page) {
    for (const [languages, expected, title] of [
      [["de-AT", "en"], "de", "Rückgängig"],
      [["fr-FR", "de-CH"], "de", "Rückgängig"],
      [["fr-FR", "pl"], "en", "Undo"],
    ]) {
      await speaks(page, languages);
      assert.equal(await lang(page), expected, languages.join());
      assert.equal(await page.getAttribute("#undo", "data-hint"), title, languages.join());
    }
    assert.equal(await page.locator('#languages input[value=""]').isChecked(), true);
    assert.match(await page.textContent('#settings [data-category="about"] .setting:last-child p'),
      /^\s*oxnote: MIT or Apache 2\.0\. Noto Sans:\s+SIL Open Font License 1\.1\.\s*$/, "the link stays behind its text");
  },

  async "the setting changes every open part at once and is kept"(page, { pickFolder, notebook }) {
    await pickFolder(page, notebook);
    await page.evaluate(async () => (await import("./notices.js")).notice(() => window.oxLang.t.copy_refused,
      { problem: true, about: "test" }));
    const words = () => page.evaluate(() => ({
      undo: document.querySelector("#undo").dataset.hint,
      pen: document.querySelector("#t-pen").getAttribute("aria-label"),
      find: document.querySelector("#filter").placeholder,
      sync: document.querySelector("#sync-button").getAttribute("aria-label"),
      summary: JSON.parse(window.oxnote.viewer().sync_status(window.oxLang.lang())).summary,
      access: document.querySelector("#access").textContent,
      notice: document.querySelector("#notices .notice span").textContent,
      dismiss: document.querySelector("#notices .notice button").dataset.hint,
      add: document.querySelector("#tree .page .add").dataset.hint,
      save: document.querySelector("#save span").textContent,
      touch: document.querySelector("#touch").dataset.hint,
      shortcut: document.querySelector("#shortcuts h4").textContent,
    }));
    const before = await words();
    assert.equal(before.undo, "Undo");
    await choose(page, "de");
    assert.equal(await lang(page), "de");
    assert.equal(await page.textContent("#settings-place"), "Darstellung");
    assert.equal(await page.textContent('#categories [data-category="writing"]'), "Schreiben");
    const german = await words();
    for (const [part, text] of Object.entries(german)) assert.notEqual(text, before[part], part);
    assert.equal(german.undo, "Rückgängig");
    assert.match(german.sync, /^Synchronisierung: /);
    // the search finds the words of the language shown and the English ones
    for (const query of ["Design", "theme", "Stiftdruck", "pressure", "Rückgängig", "undo"]) {
      await page.fill("#setting-search", query);
      assert.equal(await page.locator("#no-setting").isVisible(), false, query);
    }
    await page.fill("#setting-search", "xyzzy");
    assert.match(await page.textContent("#no-setting"), /\u201Exyzzy\u201C/);
    await page.fill("#setting-search", "");
    await page.click("#close-settings");

    await page.locator("#tree .page").first().click({ button: "right" });
    await page.waitForSelector("#menu");
    assert.ok((await page.locator("#menu .text").allTextContents()).includes("Umbenennen"));
    await page.locator("#menu button", { hasText: "Löschen…" }).click();
    await page.waitForSelector("#ask[open]");
    assert.match(await page.textContent("#ask-title"), /löschen\?$/);
    assert.deepEqual(await page.locator("#ask button:visible").allTextContents(), ["Abbrechen", "Löschen"]);
    await page.click("#ask .plain");

    await page.reload();
    await ready(page);
    assert.equal(await lang(page), "de");
    assert.equal((await stored(page)).language, "de");
    await choose(page, "");
    assert.equal(await lang(page), "en");
    assert.equal(await page.getAttribute("#undo", "data-hint"), "Undo");
    await page.waitForFunction(() => !("language" in JSON.parse(localStorage.getItem("oxnote-settings")))
      || JSON.parse(localStorage.getItem("oxnote-settings")).language === null);
  },

  async "a tree of rows is renamed in place"(page) {
    await list(page, rows, { mark: 1 });
    assert.equal(await page.textContent("#identity"), "Untitled");
    await choose(page, "de");
    await page.click("#close-settings");
    assert.equal(await page.textContent("#identity"), "Ohne Titel");
    assert.deepEqual((await page.locator("#tree .entry .label").allTextContents()).at(-1), "Ohne Titel");
    assert.equal(await page.locator("#tree .section").getAttribute("aria-label"), "Abschnitt, Abschnitt");
    assert.equal(await page.locator("#tree .group").getAttribute("aria-label"), "Gruppe, Abschnittsgruppe");
    await page.fill("#filter", "nirgends");
    assert.match(await page.textContent("#none"), /\u201Enirgends\u201C/);
  },

  async "tabs keep each other's choices and take them over, but not under a stroke"(first) {
    // two tabs of one browser: one context, which a page of its own cannot have
    const context = await first.context().browser().newContext({ viewport: { width: 1200, height: 800 } });
    const [page, other] = [await context.newPage(), await context.newPage()];
    for (const tab of [page, other]) {
      tab.setDefaultTimeout(10000);
      await tab.goto(first.url());
      await ready(tab);
    }
    await other.bringToFront();
    const at = await other.locator("#stage").boundingBox();
    await other.mouse.move(at.x + 100, at.y + 100);
    await other.mouse.down();
    await page.bringToFront();
    await choose(page, "de");
    await page.waitForFunction(() => JSON.parse(localStorage.getItem("oxnote-settings"))?.language === "de");
    await other.waitForTimeout(300);
    assert.equal(await lang(other), "en", "not under the pointer");
    await other.bringToFront();
    await other.mouse.up();
    await other.waitForFunction(() => document.documentElement.lang === "de");
    // a change there does not undo the one here, nor the other way round
    await other.click("#settings-button");
    await other.click('#categories [data-category="writing"]');
    await other.click('#pressure-options [data-choice="strong"]');
    await other.click('#categories [data-category="appearance"]');
    await other.waitForFunction(() => /strong/.test(localStorage.getItem("oxnote-settings")));
    assert.equal((await stored(other)).language, "de");
    await page.bringToFront();
    await page.click('#categories [data-category="writing"]');
    await page.click('label:has(input[name="touch"][value="pan"])');
    await page.waitForFunction(() => /"pan"/.test(localStorage.getItem("oxnote-settings")));
    const both = await page.evaluate(() => localStorage.getItem("oxnote-settings"));
    assert.match(both, /strong/);
    assert.match(both, /"de"/);

    // what is written here mid-stroke does not take over the others' choices either
    await other.bringToFront();
    await other.click("#close-settings");
    await other.mouse.move(at.x + 100, at.y + 100);
    await other.waitForFunction(() => document.documentElement.lang === "de");
    await other.mouse.down();
    await page.bringToFront();
    await page.click('#categories [data-category="appearance"]');
    await page.click('#languages label:has(input[value="en"])');
    await page.click("#close-settings");
    await page.click("#t-pen");
    await page.locator("#pen-row .color").nth(1).click();
    await page.waitForFunction(() => !JSON.parse(localStorage.getItem("oxnote-settings")).language?.startsWith("de"));
    const theme = await other.evaluate(() => document.documentElement.dataset.theme);
    await page.evaluate(() => localStorage.setItem("oxnote-theme", "dark"));
    // the first sight of a pen is stored, which reads what is there
    await other.evaluate(() => document.getElementById("stage").dispatchEvent(new PointerEvent("pointermove",
      { pointerType: "pen", pointerId: 9, bubbles: true, clientX: 300, clientY: 300 })));
    await other.waitForTimeout(300);
    assert.equal(await lang(other), "de", "a pen seen mid-stroke");
    assert.equal(await other.evaluate(() => document.documentElement.dataset.theme), theme, "theme under a stroke");
    await other.bringToFront();
    await other.mouse.up();
    await other.waitForFunction(() => document.documentElement.lang === "en");
    await other.waitForFunction(() => document.documentElement.dataset.theme === "dark");
    await other.waitForFunction(() => JSON.parse(localStorage.getItem("oxnote-settings")).pen_seen === true);

    // cleared storage is the defaults again
    await choose(page, "de");
    await other.waitForFunction(() => document.documentElement.lang === "de");
    await page.evaluate(() => localStorage.clear());
    await other.waitForFunction(() => document.documentElement.lang === "en");
    await context.close();
  },

  async "a choice stored by a tab that was not heard is kept"(first) {
    const context = await first.context().browser().newContext();
    const [page, other] = [await context.newPage(), await context.newPage()];
    // this tab hears nothing of the other one
    await page.addInitScript(() => {
      for (const type of ["storage", "focus"])
        window.addEventListener(type, (e) => e.target === window && e.stopImmediatePropagation(), true);
    });
    for (const tab of [page, other]) {
      tab.setDefaultTimeout(10000);
      await tab.goto(first.url());
      await ready(tab);
    }
    await choose(other, "de");
    await other.waitForFunction(() => /"de"/.test(localStorage.getItem("oxnote-settings")));
    assert.equal(await lang(page), "en");
    await page.click("#settings-button");
    await page.click('#categories [data-category="writing"]');
    await page.click('label:has(input[name="touch"][value="pan"])');
    await page.waitForFunction(() => /"pan"/.test(localStorage.getItem("oxnote-settings")));
    assert.equal((await stored(page)).language, "de");
    await context.close();
  },

  async "the browser's one language counts, however it is written"(page) {
    await speaks(page, ["de_AT"]);
    assert.equal(await lang(page), "de");
    await page.addInitScript(() => Object.defineProperty(navigator, "language", { get: () => "de-DE" }));
    await speaks(page, []);
    assert.equal(await lang(page), "de");
  },

  async "an open menu is in the new language"(page, { pickFolder, notebook }) {
    await pickFolder(page, notebook);
    await page.click("#t-pen");
    const menu = () => page.evaluate(() => {
      const el = document.getElementById("menu");
      return el && [el.getAttribute("aria-label"), el.textContent,
        ...[...el.querySelectorAll("button")].map((b) => `${b.dataset.hint}|${b.getAttribute("aria-label")}`)];
    });
    const to = (tag) => page.evaluate((tag) => window.oxLang.change(tag), tag);
    for (const target of ["#tree .page", "#tree .section", "#notebook", "#dock", "header", "#stage", "#pane", "#filter"]) {
      const open = async () => {
        const at = target === "#pane" ? { x: 10, y: 600 } : { x: 10, y: 10 };
        await page.locator(target).first().click({ button: "right", position: at });
        await page.waitForSelector("#menu");
      };
      await to("en");
      await open();
      const english = await menu();
      await to("de");
      const changed = await menu();
      await page.keyboard.press("Escape");
      await open();
      assert.deepEqual(changed, await menu(), target);
      assert.notDeepEqual(changed, english, target);
      await page.keyboard.press("Escape");
    }
  },

  async "an open question is in the new language"(page) {
    await list(page, rows, { mark: 1 });
    // a viewer that says what a deleted row takes along
    await page.evaluate(() => {
      const viewer = window.oxnote.viewer();
      viewer.editable = () => true;
      viewer.paused = () => undefined;
      viewer.tree_facts = () => JSON.stringify({ pages: 2, sections: 1, strokes: 3, revision: 1 });
    });
    const asked = () => page.evaluate(() => [...document.querySelectorAll("#ask h2, #ask p, #ask button")]
      .map((el) => el.textContent));
    const to = (tag) => page.evaluate((tag) => window.oxLang.change(tag), tag);
    // the untitled page and the section, which has pages under it
    for (const [row, key] of [[page.locator("#tree .page").last(), "Delete"], [page.locator("#tree .section"), "Delete"]]) {
      const open = async () => {
        await row.focus();
        await page.keyboard.press(key);
        await page.waitForSelector("#ask[open]");
      };
      await to("en");
      await open();
      const english = await asked();
      await to("de");
      const changed = await asked();
      await page.click("#ask .plain");
      await open();
      assert.deepEqual(changed, await asked());
      assert.notDeepEqual(changed, english);
      await page.click("#ask .plain");
    }
  },

  async "the question before edits are lost is in the new language"(page, { open, notebook, penStroke }) {
    // without a folder to save into, opening another notebook asks
    await open(page, notebook);
    await penStroke(page, 0.3, 0.6);
    const asked = () => page.evaluate(() => [...document.querySelectorAll("#ask h2, #ask p, #ask button")]
      .map((el) => el.textContent));
    const ask = async () => {
      open(page, notebook).catch(() => {});
      await page.waitForSelector("#ask[open]");
    };
    await ask();
    const english = await asked();
    await page.evaluate(() => window.oxLang.change("de"));
    const changed = await asked();
    await page.click("#ask .plain");
    await ask();
    assert.deepEqual(changed, await asked());
    assert.notDeepEqual(changed, english);
    await page.click("#ask .plain");
  },

  async "blocked storage leaves the browser's language and the setting works"(page) {
    await page.addInitScript(() => Object.defineProperty(window, "localStorage", {
      get() {
        throw new DOMException("blocked", "SecurityError");
      },
    }));
    await speaks(page, ["de"]);
    assert.equal(await lang(page), "de");
    await choose(page, "en");
    assert.equal(await lang(page), "en");
  },

  async "a notice keeps one place and its names in every language"(page) {
    await list(page, rows, { mark: 1 });
    await page.evaluate(async () => {
      const { notice } = await import("./notices.js");
      notice(() => window.oxLang.t.copy_refused, { problem: true });
      window.oxLang.change("de");
      notice(() => window.oxLang.t.copy_refused, { problem: true });
    });
    assert.equal(await page.locator("#notices .notice").count(), 1);
    // a name of an untitled row, typed into and then gone
    await page.evaluate(async () => {
      window.oxLang.change("en");
      const { rename, outline } = await import("./tree.js");
      rename(4);
      const input = document.querySelector("#tree input");
      input.value = "new name";
      input.dispatchEvent(new Event("input"));
      outline([{ id: 1, depth: 0, label: "Gruppe", page: null, kind: "group" }], () => {},
        { refresh: true, gone: () => true });
      window.oxLang.change("de");
    });
    assert.match((await page.locator("#notices .notice span").allTextContents()).join(), /\u201EOhne Titel\u201C/);
  },

  async "the pressure choice keeps the focus when the language changes"(page) {
    await page.click("#settings-button");
    await page.click('#categories [data-category="writing"]');
    await page.focus('#pressure-options [data-choice="normal"]');
    await page.evaluate(() => window.oxLang.change("de"));
    assert.equal(await page.evaluate(() => document.activeElement.dataset.choice), "normal");
  },

  async "the German search finds the English words of options and keys"(page) {
    await speaks(page, ["de"]);
    await page.click("#settings-button");
    const missed = [];
    for (const query of ["strong", "constant", "balanced", "ctrl", "wheel", "shift"]) {
      await page.fill("#setting-search", query);
      if (await page.locator("#no-setting").isVisible()) missed.push(query);
    }
    assert.deepEqual(missed, []);
  },

  async "the language still changes after the viewer crashed"(page) {
    await page.click("#settings-button");
    await page.click('#categories [data-category="appearance"]');
    await page.evaluate(() => {
      const viewer = window.oxnote.viewer();
      for (const name of ["drop_retired", "set_language", "merge_settings", "settings", "touch_draws", "pen_row"]) {
        viewer[name] = () => {
          throw new WebAssembly.RuntimeError("unreachable");
        };
      }
    });
    await page.click('#languages label:has(input[value="de"])');
    assert.equal(await lang(page), "de");
    await page.waitForFunction(() => /"de"/.test(localStorage.getItem("oxnote-settings")));
  },

  async "a file that does not load says so in the language, with a way to load again"(page) {
    const url = page.url();
    const broken = [
      ["wasm not found", "**/oxnote_web_bg.wasm", (r) => r.fulfill({ status: 404, contentType: "text/html", body: "<h1>" })],
      ["wasm lost", "**/oxnote_web_bg.wasm", (r) => r.abort()],
      ["texts", "**/pkg/texts.js", (r) => r.fulfill({ status: 503, body: "" })],
      ["pkg script", "**/pkg/oxnote_web.js", (r) => r.fulfill({ status: 503, body: "" })],
      ["values script", "**/pkg/values.js", (r) => r.fulfill({ status: 404, body: "" })],
      ["values", "**/pkg/values.css", (r) => r.fulfill({ status: 404, body: "" })],
      ["main script", "**/main.js", (r) => r.abort()],
      ["a module of it", "**/tree.js", (r) => r.fulfill({ status: 500, body: "" })],
      ["lang.js", "**/lang.js", (r) => r.abort()],
      ["no WebAssembly", null, null],
    ];
    const context = await page.context().browser().newContext({ locale: "de-DE" });
    for (const [what, pattern, answer] of broken) {
      const tab = await context.newPage();
      tab.setDefaultTimeout(10000);
      let wasm = 0;
      tab.on("request", (r) => (wasm += r.url().endsWith(".wasm")));
      if (pattern) await tab.route(pattern, answer);
      else await tab.addInitScript(() => delete window.WebAssembly);
      await tab.goto(url);
      await tab.locator("#failed").waitFor({ state: "visible" }).catch(() => assert.fail(`${what}: nothing is said`));
      assert.match(await tab.textContent("#failed span"), /^oxnote konnte nicht geladen werden/, what);
      assert.equal(await tab.textContent("#failed button"), "Neu laden", what);
      assert.equal(await tab.locator("#busy").isVisible(), false, what);
      assert.ok(wasm <= 1, `${what}: ${wasm} downloads of the wasm module`);
      if (pattern) await tab.unroute(pattern);
      else await tab.close();
      if (pattern) {
        await tab.click("#failed button");
        await ready(tab);
        await tab.close();
      }
    }
    await context.close();
  },

  async "a script of before an update runs again"(page) {
    let hits = 0;
    await page.route("**/lang.js", async (route) => {
      const response = await route.fetch();
      const body = await response.text();
      // the one the page runs first is another than the server has
      await route.fulfill({ response, body: hits++ ? body : body.replace('let choice = "";', 'let choice = "";\n  window.before = 1;\n  window.oxBefore = true;') });
    });
    await page.reload();
    await ready(page);
    assert.ok(hits >= 3, `lang.js was run ${hits} times`);
  },

  async "settings stored before there was a language still load"(page) {
    await page.evaluate(() => localStorage.setItem("oxnote-settings", '{"touch":"pan"}'));
    await speaks(page, ["de"]);
    assert.equal(await lang(page), "de");
    assert.equal(await page.getAttribute("#touch", "data-hint"), "Finger bewegt die Seite");
  },

  async "no part of the page has a text of its own"(page, { open, notebook }) {
    assert.ok(await page.evaluate(() => "pseudo" in window.oxText.tables), "build the viewer with PSEUDO=1");
    await page.evaluate(() => localStorage.setItem("oxnote-settings", '{"language":"pseudo"}'));
    await page.reload();
    await ready(page);
    const found = new Set();
    // every letter of a text or name that is not inside the brackets of the pseudo-language
    const scan = async (part) => {
      const texts = await page.evaluate(() => {
        const own = "#tree .label, #renderer, #build, #languages [lang], a, svg, script, style";
        const out = [];
        for (const el of document.body.querySelectorAll("*")) {
          if (el.closest(own)) continue;
          for (const node of el.childNodes) if (node.nodeType === 3) out.push(node.data);
          for (const name of ["data-hint", "data-hint-cut", "title", "aria-label", "placeholder"]) out.push(el.getAttribute(name) ?? "");
        }
        return out;
      });
      // what is the user's or the system's own, and put into a message
      const theirs = /oxnote|smoke|New Section 1|Test Page|\bAlt\b|\bF\d+|\b[A-Z]\b|\bmm\b/g;
      const backend = await page.evaluate(() => window.oxnote.viewer().backend());
      for (const text of texts) {
        let rest = text.replaceAll(backend, "");
        for (let last; last !== rest; ) rest = (last = rest).replace(/\[[^\[\]]*\]/g, "");
        if (/\p{L}/u.test(rest.replace(theirs, ""))) found.add(`${part}: ${text.trim()}`);
      }
    };
    await scan("start");
    await open(page, notebook);
    await scan("notebook");
    for (const tool of ["pen", "eraser", "text"]) await page.click(`#t-${tool}`);
    await page.click("#t-pen");
    await scan("tools");
    await page.click("#sync-button");
    await page.waitForSelector("#menu");
    await scan("sync card");
    await page.locator("#menu button").last().click();
    await scan("sync");
    await page.click("#close-sync");
    await page.locator("#touch").click({ button: "right" });
    await page.waitForSelector("#menu");
    await scan("touch menu");
    await page.keyboard.press("Escape");
    for (const target of ["#tree .page", "#tree .section", "#notebook", "#dock", "header", "#stage", "#filter"]) {
      await page.locator(target).first().click({ button: "right", position: { x: 10, y: 10 } });
      await page.waitForSelector("#menu");
      await scan(`menu of ${target}`);
      await page.keyboard.press("Escape");
    }
    await page.locator("#tree .page").first().click({ button: "right" });
    await page.locator("#menu button").nth(-1).click();
    await page.waitForSelector("#ask[open]");
    await scan("delete");
    await page.click("#ask .plain");
    await page.click("#settings-button");
    for (const category of ["appearance", "writing", "shortcuts", "about"]) {
      await page.click(`#categories [data-category="${category}"]`);
      await scan(category);
    }
    await page.fill("#setting-search", "zzz");
    await scan("search");
    assert.deepEqual([...found], []);
  },
};

module.exports = (tools) => runCases(cases, tools);
