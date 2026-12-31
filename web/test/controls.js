// Every control of `oxnote-editor/contracts/controls.json` is pressed in every way it has, and does what the list says
// and nothing else. The rules are those of the desktop (`oxnote-desktop/tests/automation/controls.rs`), in the same
// words. A control that is not in the list fails, and one of the list that is never seen.
const assert = require("node:assert/strict");
const layout = require("../../crates/oxnote-editor/contracts/layout.json");
const contract = require("../../crates/oxnote-editor/contracts/controls.json");
const { runCases } = require("./shell.js");

const selectorOf = (c) => c.web !== undefined ? c.web : layout.controls.find(({ id }) => id === c.id).web;
const controls = contract.controls.map((c) => ({ ...c, web: selectorOf(c), effect: c.effect.web ?? c.effect }))
  .filter((c) => c.web && (c.only ?? "web") === "web");
const nameOf = (c) => `${c.id}@${c.in}`;

// in the page: what is open and set, and what a press did to it
async function install(controls) {
  const { focusedByKey } = await import("./keys.js");
  const { currentItem, itemOf } = await import("./tree.js");
  const $ = (selector) => document.querySelector(selector);
  const { t } = window.oxLang;
  const seen = (el) => el.checkVisibility() && el.getClientRects().length > 0;
  const asked = [];
  const me = (window.__press = { asked, answer: null, clipboard: "pasted" });
  // nothing of this leaves the page
  const pick = window.showDirectoryPicker;
  me.pick = pick;
  window.showDirectoryPicker = async () => {
    asked.push("open-folder");
    throw new DOMException("caught", "AbortError");
  };
  Object.defineProperty(navigator, "clipboard", { value: {
    writeText: async (text) => (asked.push("clipboard"), void (me.clipboard = text)),
    readText: async () => me.clipboard,
  } });
  // a command of the browser in a field
  for (const type of ["copy", "cut"]) window.addEventListener(type, () => asked.push("clipboard"), true);
  me.saves = window.oxnote.saves();
  window.addEventListener("click", (e) => {
    const file = e.target.closest("input[type=file]");
    const link = e.target.closest("a[href]");
    if (!file && !link) return;
    e.preventDefault();
    asked.push(link ? "link" : { "pick-files": "open-file", "insert-file": "insert" }[file.id] ?? file.id);
  }, true);

  function menuName() {
    if (!$("#menu")) return null;
    const by = { "sync-button": "sync", touch: "touch" }[$("[aria-controls=menu]")?.id];
    if (by) return by;
    if ($(".entry.target")) return $(".entry.target").item.kind;
    if ($("#notebook.target")) return "notebook";
    const names = { box: t.text_box, field: t.tool_text, canvas: t.page, dock: t.tools, window: t.window,
      list: t.page_list, here: t.section };
    return Object.keys(names).find((name) => names[name] === $("#menu").getAttribute("aria-label")) ?? "unknown";
  }
  me.read = () => {
    if (me.saves !== window.oxnote.saves()) asked.push("folder");
    me.saves = window.oxnote.saves();
    const viewer = window.oxnote.viewer();
    const root = document.documentElement;
    const settings = JSON.parse(viewer.settings());
    const row = JSON.parse(viewer.pen_row("en") ?? null);
    const { view: seen } = JSON.parse(viewer.view_extent());
    const field = $(".entry.editing>input");
    const rows = [...document.querySelectorAll("#tree .rows .entry")];
    const at = document.activeElement;
    const marked = at.matches("#filter") ? at.value.slice(at.selectionStart, at.selectionEnd)
      : viewer.text_copy() ?? "";
    return {
      list: !$("#pane").hidden,
      panel: !$("#sync").hidden,
      settings: $("#settings").open,
      question: $("#ask").open,
      notice: [...document.querySelectorAll(".notice:not(.leaving)")].map((el) => el.textContent).join("|"),
      menu: menuName(),
      rename: !!field,
      typed: field?.value ?? null,
      filter: $("#filter").value,
      search: $("#setting-search").value,
      category: $("#categories [aria-current]")?.dataset.category ?? null,
      tool: $("#strip [aria-pressed=true][id^=t-]")?.id.slice(2) ?? null,
      touch: settings.touch,
      color: row?.colors.find((c) => c.on).name ?? null,
      width: row?.widths.find((w) => w.on).mm ?? null,
      pressure: JSON.parse(viewer.pressure_options()).find((o) => o.on).name,
      theme: $("[name=theme]:checked").value,
      dock: root.dataset.dock,
      language: window.oxLang.choice(),
      page: currentItem()?.id ?? null,
      rows: viewer.op_count() && rows.length + $("#tree .rows").textContent.length,
      folded: rows.filter((el) => el.getAttribute("aria-expanded") === "false").map((el) => el.item.id).join(),
      place: Math.round($("#tree").scrollTop),
      pane: $("#pane").hidden ? null : $("#pane").offsetWidth,
      strip: Math.round($("#strip").scrollLeft),
      view: [seen.x, seen.y, viewer.zoom()].map((v) => Math.round(v * 100)).join(),
      edits: viewer.op_count(),
      selection: viewer.has_selection(),
      marked,
      saved: Object.values(window.__oxnoteFs.written).reduce((n, bytes) => n + bytes.length, 0),
      seen: Object.entries(localStorage).filter(([k]) => k.startsWith("oxnote-seen-conflicts/")).join(),
      asked: asked.join(),
      answer: me.answer,
    };
  };
  me.endName = () => $(".entry.editing>input")
    .dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  // where keys go now
  me.focus = (el) => {
    const at = document.activeElement;
    if (at.closest("#menu")) return ["menu"];
    if (at.closest("#ask")) return ["question"];
    if (at.closest(".editing")) return el?.contains(at) ? ["self", "rename"] : ["rename"];
    const id = { "setting-search": "search", "settings-button": "settings", "sync-button": "sync" }[at.id] ?? at.id;
    const self = el && (el === at || el.contains(at) || (el.dataset.choice && el.dataset.choice === at.dataset.choice));
    if (at.closest("#settings")) return ["in-settings", id, ...(self ? ["self"] : [])];
    if (at.closest("#tree")) return ["list"];
    if (at === document.body || at.closest("#stage")) return ["page"];
    // a pointer leaves the focus on a button, the keys are for the page
    if (!focusedByKey() && !at.matches("input")) return ["page"];
    return [id, ...(self ? ["self"] : [])];
  };
  me.elements = ({ web, label, id }) => {
    let all = [...document.querySelectorAll(web)].filter(seen);
    const mode = label?.split("touch:")[1];
    const { entries } = JSON.parse(window.oxnote.viewer().touch_menu("en"));
    const name = mode ? entries.find((e) => (e.mode ?? "settings") === mode).label : t[label];
    const textOf = (el) => el.getAttribute("aria-label") ?? el.querySelector(".text").textContent;
    if (label) all = all.filter((el) => textOf(el) === name);
    if (id === "expand") all = all.slice(0, 1);
    if (id === "row") all = all.filter((el) => el.item.kind === "page" && el.item !== currentItem()).slice(0, 3);
    if (id === "add") all = all.slice(0, 1);
    return all;
  };
  const chosen = "[aria-pressed=true],[aria-current],[aria-checked=true]";
  me.on = (el) => el.matches(chosen) || !!el.querySelector("input:checked");
  const can = "button,input,select,textarea,a[href],label[role=button],[tabindex='0'],[aria-expanded]>.arrow,.add," +
    "#here .label";
  me.unlisted = (state) => {
    // these are parts of another menu
    const whole = { undone: "canvas", selection: "canvas", first: "row", subpage: "row", "window-list": "window" };
    const all = whole[state.replace("-menu", "")] + "-menu";
    const listed = new Set(controls.filter((c) => !c.label || c.in === state || c.in === all).flatMap(me.elements));
    for (const { web, label } of controls) {
      if (!label) document.querySelectorAll(web).forEach((el) => listed.add(el));
    }
    return [...document.querySelectorAll(can)].filter((el) => seen(el) && el.id !== "text-input")
      .filter((el) => ![...listed].some((l) => l.contains(el)))
      .map((el) => `${el.tagName}#${el.id} ${el.className} ${el.textContent || el.getAttribute("aria-label")}`);
  };
  const met = (effect, before, now) => {
    const [, verb, key, value] = /^(\w+)(?::([\w-]+)(?:=(.*))?)?$/.exec(effect);
    if (verb === "edits") return [now.edits !== before.edits, "edits"];
    if (verb === "asks") return [now.asked !== before.asked && now.asked.endsWith(key), "asked"];
    if (verb === "tool") return [now.tool !== before.tool && now.tool === key, "tool"];
    const changed = now[key] !== before[key];
    if (value?.startsWith("answer:")) return [changed && now.answer === value.slice(7), key];
    const right = !value || value === "*" || String(now[key]) === value;
    if (verb === "opens") return [changed && !!now[key] && right, key];
    if (verb === "closes") return [changed && !now[key], key];
    if (verb === "toggles") return [changed && right, key];
    throw Error("unknown effect " + effect);
  };
  const frame = () => new Promise((done) => requestAnimationFrame(done));
  // begins before the press; answers with what it did once that is seen and all is quiet
  me.watch = (effect, el) => {
    const before = me.read();
    let at = null;
    const note = (e) => (at = e.timeStamp);
    const events = ["pointerdown", "pointerup", "click", "dblclick", "contextmenu", "keydown", "keyup"];
    for (const type of events) window.addEventListener(type, note, true);
    me.done = (async () => {
      let ms = null;
      const began = performance.now();
      for (let frames = 0; ;) {
        const now = await frame();
        if (at === null) {
          if (performance.now() - began > 5000) throw Error("no event came");
          continue;
        }
        if (effect === "nothing" ? ++frames > 3 : met(effect, before, me.read())[0]) {
          ms = now - at;
          break;
        }
        if (performance.now() - at > 3000) break;
      }
      return { ms };
    })();
    me.after = async () => {
      const { ms } = await me.done;
      for (const type of events) window.removeEventListener(type, note, true);
      await window.oxnote.saves();
      while ($(".notice.leaving")) await frame();
      let calm = 0;
      while (calm < 2) calm = (await frame(), window.oxnote.quiet() ? calm + 1 : 0);
      const now = me.read();
      const ok = effect === "nothing" || met(effect, before, now);
      const own = effect === "nothing" ? null : ok[1];
      const changed = Object.keys(now).filter((k) => now[k] !== before[k] && k !== own);
      // the same read in another way
      const same = { list: ["pane"], settings: ["category"], rename: ["typed"], tool: ["color", "width"] };
      // a notice goes by itself
      const others = changed.filter((k) => k !== "notice" || now.notice)
        .filter((k) => ![own, ...changed].some((by) => same[by]?.includes(k)))
        .map((k) => [k, `${before[k]} -> ${now[k]}`.slice(0, 200)]);
      const came = ms !== null && (effect === "nothing" || ok[0]);
      return { ms, ok: came, changed: others, value: now[own], focus: me.focus(el) };
    };
  };
}

// brings the page into `state`, from wherever the press before left it
async function enter(page, state, control) {
  await page.evaluate(async ([state, { effect }]) => {
    const $ = (selector) => document.querySelector(selector);
    const { closeMenu } = await import("./menu.js");
    const { chooseDock } = await import("./settings.js");
    const { solved } = await import("./notices.js");
    const viewer = window.oxnote.viewer();
    await window.oxnote.saves();
    if ($("#ask").open) $("#ask button[value='']").click();
    closeMenu(false);
    $("#settings").close();
    if (!$("#sync").hidden) $("#close-sync").click();
    $(".entry.editing>input")?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    if ($("#filter").value) $("#clear-filter").click();
    solved("test", "clipboard", "pdf", "open", "tree");
    document.querySelectorAll(".notice:not(.leaving)>button:not(.action)").forEach((el) => el.click());
    window.__press.clipboard = "pasted";
    delete viewer.sync_status;
    delete viewer.presented_conflicts;
    delete viewer.mark_conflicts_seen;
    getSelection().removeAllRanges();
    const list = /^(list|filtered|rename|here|row|first|subpage|section|group|reader|delete|field|window-list)/;
    if ($("#pane").hidden === list.test(state)) $("#navigation").click();
    // the choice is made from another one
    const [, key, value] = /^(tool|toggles:\w+)[:=](.*)$/.exec(effect) ?? [];
    window.oxnote.setTool(key === "tool" && value === "pen" ? "hand" : "pen");
    if (key === "toggles:dock") chooseDock(value === "left" ? "right" : "left");
    else if (document.documentElement.dataset.dock !== "top") chooseDock("top");
    if (key === "toggles:touch" && value !== "*") viewer.set_touch_mode(value === "auto" ? "pan" : "auto");
    if (key === "toggles:theme") {
      const radio = $(`[name=theme]:not([value=${value}])`);
      radio.checked = true;
      radio.onchange();
    }
    const undone = state.startsWith("undone");
    while (!undone && viewer.can_undo()) viewer.undo();
    document.activeElement.blur();
  }, [state, control]);
  const middle = async (selector) => {
    const box = await page.locator(selector).first().boundingBox();
    return [box.x + box.width / 2, box.y + box.height / 2];
  };
  const right = async (at) => {
    await page.mouse.click(...(typeof at === "string" ? await middle(at) : at), { button: "right" });
    await page.waitForSelector("#menu");
  };
  // on the page, beside what lies on it
  const blank = async (dx = 0) => {
    const box = await page.locator("#stage").boundingBox();
    return [box.x + box.width * 0.6 + dx, box.y + box.height * 0.85];
  };
  const stroke = async () => {
    const [x, y] = await blank();
    await page.evaluate(() => window.oxnote.setTool("pen"));
    const before = await page.evaluate(() => window.oxnote.viewer().op_count());
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + 60, y + 9, { steps: 4 });
    await page.mouse.up();
    await page.waitForFunction((n) => window.oxnote.viewer().op_count() > n && window.oxnote.quiet(), before);
  };
  // a row that has what the menu needs, marked for the press
  const row = async (kind, place) => {
    const find = () => page.evaluate(async ([kind, place]) => {
      const { currentItem } = await import("./tree.js");
      const fits = ({ item }) => item.kind === kind && (kind !== "page" ||
        (place === "any" ? item !== currentItem() : place === "subpage" ? item.parent.kind === "page"
          : place === "first" ? item.place === 1 : item.place > 1 && item.parent.kind !== "page"));
      const el = [...document.querySelectorAll("#tree .rows .entry")].find(fits);
      document.querySelector("[data-test-row]")?.removeAttribute("data-test-row");
      el?.setAttribute("data-test-row", "");
      return !!el;
    }, [kind, place]);
    if (!(await find())) {
      await page.evaluate(async (place) => {
        const { newPage, newSubpage } = await import("./shell.js");
        (place === "subpage" ? newSubpage : newPage)();
        window.__press.endName();
      }, place);
      assert(await find(), `no ${place} ${kind}`);
    }
    return "[data-test-row]>.label";
  };
  const fit = (zoomed) => page.evaluate((zoomed) => {
    document.querySelector("#fit").click();
    const { x, y } = document.querySelector("#canvas").getBoundingClientRect();
    const wheel = { deltaY: -300, ctrlKey: true, clientX: x + 50, clientY: y + 50, bubbles: true, cancelable: true };
    if (zoomed) document.querySelector("#stage").dispatchEvent(new WheelEvent("wheel", wheel));
  }, zoomed);
  // what folds has something to fold
  const folds = async () => {
    await page.evaluate(async (label) => {
      const { foldAll } = await import("./tree.js");
      foldAll(label === "expand_all");
    }, control.label);
  };
  const sync = (action) => page.evaluate((action) => {
    const viewer = window.oxnote.viewer();
    const own = viewer.sync_status.bind(viewer);
    const id = Math.random().toString(16).slice(2).padEnd(32, "0").slice(0, 32);
    // the folder has no such conflict
    viewer.mark_conflicts_seen = (chunks, ids) => viewer.join_conflicts(JSON.stringify([...JSON.parse(chunks), ids]));
    viewer.presented_conflicts = () => JSON.stringify({ ids: [id] });
    viewer.sync_status = (...args) => {
      const status = JSON.parse(own(...args));
      status.actions?.unshift({ id: action, icon: action === "retry" ? "sync" : "tick", label: action });
      return JSON.stringify({ ...status, can_mark_seen: action === "mark_seen" });
    };
  }, action);
  const settings = async (category) => {
    await page.click("#settings-button");
    if (category) await page.click(`#categories [data-category=${category}]`);
  };
  switch (state) {
    case "plain":
    case "list":
      break;
    case "edited":
      await stroke();
      break;
    case "undone":
    case "undone-menu":
      await stroke();
      await page.evaluate(() => window.oxnote.viewer().undo());
      if (state === "undone-menu") await right(await blank());
      break;
    case "moved":
      await fit(true);
      break;
    case "strip":
    case "strip-end":
      await page.setViewportSize({ width: 390, height: 844 });
      await page.waitForSelector("#next:not([hidden])");
      await page.evaluate((end) => {
        const strip = document.querySelector("#strip");
        strip.scrollTo({ left: end ? strip.scrollWidth : 0, behavior: "instant" });
      }, state === "strip-end");
      break;
    case "filtered":
      await page.fill("#filter", "e");
      break;
    case "rename":
      await page.evaluate(async () => {
        const { currentItem, rename } = await import("./tree.js");
        rename(currentItem().id);
      });
      break;
    case "here":
      await page.setViewportSize({ width: 1280, height: 300 });
      await page.evaluate(async () => {
        const [tree, here] = ["#tree", "#here"].map((s) => document.querySelector(s));
        const most = tree.scrollHeight - tree.clientHeight;
        for (tree.scrollTop = 5; here.hidden && tree.scrollTop < most; tree.scrollTop += 13) {
          await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
        }
      });
      assert(await page.evaluate(() => !document.querySelector("#here").hidden), "no section stays on top");
      break;
    case "settings":
      await settings();
      break;
    case "appearance":
    case "writing":
    case "about":
      await settings(state);
      break;
    case "searched":
      await settings();
      await page.fill("#setting-search", "pen");
      break;
    case "sync-menu":
      await page.click("#sync-button");
      break;
    case "retry-menu":
    case "seen-menu":
      await sync(state === "retry-menu" ? "retry" : "mark_seen");
      await page.click("#sync-button");
      break;
    case "retry-panel":
    case "seen-panel":
      await sync(state === "retry-panel" ? "retry" : "mark_seen");
      await page.click("#sync-button");
      await page.click("#menu>button:last-child");
      break;
    case "panel":
      await page.click("#sync-button");
      await page.click("#menu>button:last-child");
      break;
    case "touch-menu":
      await right("#touch");
      break;
    case "row-menu":
      await right(await row("page", "next"));
      break;
    case "first-menu":
      await right(await row("page", "first"));
      break;
    case "subpage-menu":
      await right(await row("page", "subpage"));
      break;
    case "section-menu":
      await right(await row("section"));
      break;
    case "group-menu":
      await right(await row("group"));
      break;
    case "list-menu":
      await folds();
      await right("#notebook");
      break;
    case "reader-menu":
      await folds();
      if (control.id === "reader.open") await right(await row("page", "any"));
      else await right("#tree .rows .entry>.label");
      break;
    case "canvas-menu":
      await stroke();
      await fit(control.id === "canvas.fit");
      if (control.effect === "tool:pen") await page.evaluate(() => window.oxnote.setTool("hand"));
      await page.waitForFunction(() => window.oxnote.quiet());
      await right(await blank());
      break;
    case "selection-menu": {
      await stroke();
      await page.evaluate(() => window.oxnote.setTool("lasso"));
      const [x, y] = await blank(-30);
      await page.mouse.move(x, y - 30);
      await page.mouse.down();
      for (const [dx, dy] of [[130, -30], [130, 40], [0, 40], [0, -30]]) {
        await page.mouse.move(x + dx, y + dy, { steps: 3 });
      }
      await page.mouse.up();
      await page.waitForFunction(() => window.oxnote.viewer().has_selection());
      await right([x + 60, y]);
      break;
    }
    case "dock-menu": {
      const dock = await page.locator("#dock").boundingBox();
      await right([dock.x + dock.width - 4, dock.y + dock.height - 4]);
      break;
    }
    case "window-menu":
    case "window-list-menu":
      await right("#title");
      break;
    case "field-menu":
      await page.fill("#filter", "text");
      await page.evaluate((all) => document.querySelector("#filter").setSelectionRange(0, all ? 1 : 4),
        control.label === "select_all");
      await right("#filter");
      break;
    case "box-menu": {
      await page.evaluate(() => window.oxnote.setTool("text"));
      const [x, y] = await blank();
      await page.mouse.click(x, y);
      await page.keyboard.type("hello");
      if (control.label !== "select_all") {
        // no key does this in a text box
        await page.evaluate(() => window.oxnote.viewer().text_select_all());
        await page.waitForFunction(() => window.oxnote.viewer().text_copy() === "hello");
      }
      await page.waitForFunction(() => window.oxnote.quiet());
      await right([x + 5, y + 3]);
      break;
    }
    case "text-menu":
      await page.click("#sync-button");
      await page.click("#menu>button:last-child");
      await page.evaluate(() => getSelection().selectAllChildren(document.querySelector("#sync-summary")));
      await right("#sync-summary");
      break;
    case "question":
      await page.evaluate(async () => {
        const { ask } = await import("./modal.js");
        const text = () => "question";
        window.__press.answer = null;
        ask(text, text, text, { other: text }).then((answer) => (window.__press.answer = answer || "no"));
      });
      break;
    case "delete-question": {
      const label = await row("page", "next");
      await right(label);
      await page.click("#menu .danger");
      break;
    }
    case "problem":
    case "offer":
      await page.evaluate(async (offer) => {
        const { notice } = await import("./notices.js");
        const run = () => window.__press.asked.push("action");
        notice("test", { problem: true, about: "test", action: offer && { label: "Do it", run } });
      }, state === "offer");
      break;
    default:
      throw Error("no way to " + state);
  }
}

async function press(page, how, control, el, { touches }) {
  const { effect } = control;
  const point = async () => {
    // that line is always in view, and scrolling takes it away
    const near = { block: "nearest", inline: "nearest", behavior: "instant" };
    await el.evaluate((el, near) => void (el.closest("#here") || el.scrollIntoView(near)), near);
    const [x, y, hit] = await el.evaluate((el) => {
      const [r] = el.getClientRects();
      const [x, y] = [r.x + r.width / 2, r.y + r.height / 2];
      return [x, y, el.contains(document.elementFromPoint(x, y))];
    });
    assert(hit, "something lies over it");
    return [x, y];
  };
  const watch = () => el.evaluate((el, effect) => window.__press.watch(effect, el), effect);
  if (["enter", "space", "arrows", "tab"].includes(how)) {
    await page.keyboard.press("Shift");
    const reached = await el.evaluate((el, arrows) => {
      const radio = el.querySelector("input[type=radio]");
      const group = radio && [...document.getElementsByName(radio.name)];
      const at = !arrows ? radio ?? el
        : group ? group.find((r) => r.checked)
        : el.getAttribute("role") === "radio" ? el.parentElement.querySelector("[aria-checked=true]") : el;
      const row = at.matches("input") ? null : at.closest(".entry");
      if (row) row.focus();
      if (row) return document.activeElement === row;
      const stop = at.tabIndex >= 0 || !!at.closest("#menu,#tree");
      // the keys are for it only if they brought the focus
      if (stop && !at.closest("#menu,.editing")) at.blur();
      if (stop) at.focus();
      return stop && !at.disabled && document.activeElement === at;
    }, how === "arrows");
    if (!reached) return { rule: "tab" };
    await watch();
    if (how === "tab") await page.keyboard.type("a");
    else if (how !== "arrows") await page.keyboard.press(how === "enter" ? "Enter" : "Space");
    else {
      const on = () => el.evaluate((el) => el.isConnected ? window.__press.on(el) : true);
      const choice = await el.evaluate((el) => el.dataset.choice ?? null);
      const chosen = () => page.evaluate((c) => document.activeElement.dataset.choice === c, choice);
      for (let i = 0; i < 12; i++) {
        await page.keyboard.press("ArrowRight");
        if (control.id === "resize" || (choice ? await chosen() : await on())) break;
      }
    }
  } else {
    const at = await point();
    // where the menu would be hidden by its own hint or a row by the pointer
    await page.mouse.move(at[0], at[1]);
    await watch();
    if (how === "click") await page.mouse.click(...at);
    else if (how === "right") await page.mouse.click(...at, { button: "right" });
    else if (how === "double") await page.mouse.dblclick(...at);
    else if (how === "touch") await page.touchscreen.tap(...at);
    else if (how === "drag") {
      await page.mouse.down();
      await page.mouse.move(at[0] + 40, at[1], { steps: 3 });
      await page.mouse.up();
    } else if (how === "long") {
      await touches("touchStart", at);
      await page.evaluate(() => window.__press.done);
      await touches("touchEnd");
    } else throw Error("no way to press " + how);
    if (control.types) await page.keyboard.type("a");
  }
  return page.evaluate(() => window.__press.after());
}

const groups = {
  "the bars": /^(plain|edited|undone|moved|strip|strip-end|panel|(sync|touch)-menu|(retry|seen)-(menu|panel))$/,
  "the page list": /^(list|filtered|rename|here|row-menu|first-menu|subpage-menu)$/,
  "sections, groups and questions": /^(section-menu|group-menu|list-menu|question|delete-question|problem|offer)$/,
  "the settings": /^(settings|appearance|writing|about|searched)$/,
  "the menus of the page": /^(canvas|undone|selection|dock|window|window-list|field|box|text)-menu$/,
  "a notebook to read": /^reader-menu$/,
};

module.exports = async (tools) => {
  const issues = new Map();
  const pressed = new Set();
  const times = [];
  const fail = (control, how, rule, what = "") => issues.set([nameOf(control), how, rule].join("/"), what);
  const waysOf = (c, touch) => (c.press.web ?? c.press).filter((how) => ["touch", "long"].includes(how) === touch);
  for (const c of controls) {
    const keys = (c.press.web ?? c.press).some((how) => ["enter", "space", "tab", "arrows"].includes(how));
    const extra = c.disabled || (c.press.web ?? c.press).every((how) => ["right", "long"].includes(how));
    assert(keys || c.no_key || extra, "no reason: " + nameOf(c));
    assert(c.effect !== "nothing" || c.why, "no reason: " + nameOf(c));
    assert(Object.values(groups).some((states) => states.test(c.in)), "no group: " + nameOf(c));
  }
  const run = (states, touch) => async (page, { open, pickFolder, notebook, dir }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    const own = async () => {
      await page.setViewportSize({ width: 1280, height: 800 });
      if (states.test("reader-menu")) await open(page, "testdata/onenote-rs/New Section Group");
      else await pickFolder(page, notebook, { layout: true });
      await page.evaluate(install, controls);
    };
    await own();
    if (states.test("list")) {
      await page.evaluate(async () => {
        const { newPage } = await import("./shell.js");
        for (let i = 0; i < 12; i++) {
          newPage();
          window.__press.endName();
        }
      });
    }
    if (states.test("group-menu")) {
      await page.click("#notebook", { button: "right" });
      await page.locator("#menu button", { hasText: await page.evaluate(() => window.oxLang.t.new_group) }).click();
      await page.evaluate(async () => {
        window.__press.endName();
      });
    }
    const cdp = await page.context().newCDPSession(page);
    const touches = (type, ...points) => cdp.send("Input.dispatchTouchEvent",
      { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
    const checked = new Set();
    const find = async (control) => {
      const list = await page.evaluateHandle((c) => window.__press.elements(c), control);
      return [...(await list.getProperties()).values()].map((h) => h.asElement());
    };
    for (const control of controls.filter((c) => states.test(c.in))) {
      for (const how of waysOf(control, touch)) {
        const values = new Set();
        // the first way presses all of a kind, the others one
        const all = control.effect.endsWith("=*") && ["click", "touch"].includes(how);
        for (let i = 0, n = 1; i < n; i++) {
          const what = `${nameOf(control)}/${how}`;
          try {
            await page.setViewportSize({ width: 1280, height: 800 });
            await enter(page, control.in, control);
            if (!checked.has(control.in)) {
              checked.add(control.in);
              const unlisted = await page.evaluate((state) => window.__press.unlisted(state), control.in);
              assert(!unlisted.length, `not in the list: ${unlisted.join(", ")}`);
            }
            let els = await find(control);
            if (!els.length) {
              fail(control, how, "missing");
              break;
            }
            if (all) n = els.length;
            if (control.effect.endsWith("=*") && await els[i].evaluate((el) => window.__press.on(el))) {
              await els[(i + 1) % els.length].click();
              els = await find(control);
            }
            if (control.disabled) {
              const off = await els[i].evaluate((el) => el.disabled || el.getAttribute("aria-disabled") === "true");
              if (!off) fail(control, how, "enabled");
              else if (["enter", "space"].includes(how) && control.web !== "#menu button") {
                pressed.add(nameOf(control));
                continue;
              }
            }
            const result = await press(page, how, control, els[i], { touches });
            pressed.add(nameOf(control));
            if (result.rule) {
              fail(control, how, result.rule);
              continue;
            }
            if (!result.ok) fail(control, how, "effect");
            else times.push([result.ms, what]);
            if (all) {
              if (values.has(result.value)) fail(control, how, "same", String(result.value));
              values.add(result.value);
            }
            const also = [...(control.also ?? []), ...(/-menu$/.test(control.in) && !control.disabled ? ["menu"] : [])];
            for (const [key, what] of result.changed) if (!also.includes(key)) fail(control, how, "other:" + key, what);
            const focus = [control.focus].flat();
            const wanted = focus[["enter", "space", "arrows", "tab"].includes(how) ? focus.length - 1 : 0];
            if (wanted !== "any" && !result.focus.includes(wanted)) fail(control, how, "focus", result.focus.join());
          } catch (e) {
            throw Error(`${what}: ${e.message}`);
          }
        }
      }
    }
  };
  for (const touch of [false, true]) {
    const cases = {};
    for (const [name, states] of Object.entries(groups)) {
      if (!controls.some((c) => states.test(c.in) && waysOf(c, touch).length)) continue;
      const how = touch ? "touched" : "with mouse and keys";
      cases[`every control of ${name} does what it says, ${how}`] = run(states, touch);
    }
    await runCases(cases, { ...tools, start: () => tools.start(touch) });
  }
  if (process.env.CASE) return void console.log([...issues].map(([k, v]) => `${k} ${v}`).join("\n"));
  times.sort(([a], [b]) => b - a);
  console.log("ms to the first frame with the effect, slowest first: " +
    times.slice(0, 12).map(([ms, what]) => `${what} ${Math.round(ms)}`).join(", "));
  const known = new Set(contract.known.filter((k) => k.host === "web").flatMap(({ ids, press, rule, why }) => {
    assert(why, "no reason");
    return ids.flatMap((id) => press.map((how) => [id, how, rule].join("/")));
  }));
  const lines = (keys) => keys.sort().map((key) => `\n  ${key} ${issues.get(key) ?? ""}`).join("");
  const fresh = lines([...issues.keys()].filter((key) => !known.has(key)));
  const gone = lines([...known].filter((key) => !issues.has(key)));
  const never = controls.map(nameOf).filter((name) => !pressed.has(name)).join(", ");
  tools.check(!fresh && !gone && !never, fresh || gone || never
    ? `controls: not known:${fresh}\nno longer there:${gone}\nnever pressed: ${never}`
    : `${new Set(controls.map((c) => c.id)).size} controls pressed`);
};
