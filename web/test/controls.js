// Every control of `oxnote-editor/contracts/controls.json` is pressed in every way it has, and does what the list says
// and nothing else. The rules are those of the desktop (`oxnote-desktop/tests/automation/controls.rs`), in the same
// words. A control that is not in the list fails, and one of the list that is never seen. What lies over a control
// and is not painted is caught here: the press does not arrive.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const layout = require("../../crates/oxnote-editor/contracts/layout.json");
const contract = require("../../crates/oxnote-editor/contracts/controls.json");
const { runCases } = require("./shell.js");

const selectorOf = (c) => c.web !== undefined ? c.web : layout.controls.find(({ id }) => id === c.id).web;
const controls = contract.controls
  .map((c) => ({ ...c, web: selectorOf(c), effect: c.effect.web ?? c.effect, press: c.press?.web ?? c.press }))
  .filter((c) => c.web && (c.only ?? "web") === "web");
const nameOf = (c) => `${c.id}@${c.in}`;
const KEYS = ["enter", "space", "tab", "arrows", "type"];
const TOUCH = ["touch", "long", "swipe"];
const WAYS = [...KEYS, ...TOUCH, "click", "right", "double", "drag"];

// in the page: what is open and set, and what a press did to it
async function install(controls) {
  const { focusedByKey } = await import("./keys.js");
  const { currentItem, foldAll, itemOf, stuckItem } = await import("./tree.js");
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
    const by = { "sync-button": "sync", touch: "touch", more: "more" }[$("[aria-controls=menu]")?.id];
    if (by) return by;
    if ($(".entry.target")) return $(".entry.target").item.kind;
    if ($("#notebook.target")) return "notebook";
    const names = { box: t.text_box, field: t.tool_text, canvas: t.page, dock: t.tools, window: t.window,
      list: t.page_list, here: t.section };
    return Object.keys(names).find((name) => names[name] === $("#menu").getAttribute("aria-label")) ?? "unknown";
  }
  // all rows, also those that are folded or scrolled away now: each was there once
  const ids = new Set();
  const allRows = () => {
    for (const el of document.querySelectorAll("#tree .rows .entry")) ids.add(el.item.id);
    return [...ids].map(itemOf).filter(Boolean)
      .map(({ id, kind, parent, place }) => [id, kind, parent.id ?? null, place].join()).sort().join("|");
  };
  me.seeAll = async () => {
    foldAll(false);
    for (let i = 0; i < 3; i++) await frame();
    allRows();
  };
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
      language: window.oxLang.choice() || "system",
      page: currentItem()?.id ?? null,
      rows: viewer.op_count() && rows.length + $("#tree .rows").textContent.length,
      folded: rows.filter((el) => el.getAttribute("aria-expanded") === "false").map((el) => el.item.id).join(),
      place: Math.round($("#tree").scrollTop),
      pane: $("#pane").hidden ? null : $("#pane").offsetWidth,
      strip: Math.round($("#strip").scrollLeft),
      view: [seen.x, seen.y, viewer.zoom()].map((v) => Math.round(v * 100)).join(),
      edits: viewer.op_count(),
      tree: allRows(),
      selection: viewer.has_selection(),
      marked,
      saved: Object.values(window.__oxnoteFs.written).reduce((n, bytes) => n + bytes.length, 0),
      seen: Object.entries(localStorage).filter(([k]) => k.startsWith("oxnote-seen-conflicts/")).join(),
      asked: [...asked],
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
    if (at === document.body) return ["nothing"];
    if (at.closest("#stage")) return ["page"];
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
    if (id === "row") all = all.filter((el) => el.item.kind === "page" && el.item !== currentItem()).slice(0, 3);
    return all;
  };
  const chosen = "[aria-pressed=true],[aria-current],[aria-checked=true]";
  me.on = (el) => el.matches(chosen) || !!el.querySelector("input:checked");
  const can = "button,input,select,textarea,a[href],label[role=button],[tabindex='0'],[aria-expanded]>.arrow,.add," +
    "#here .label";
  // the names in the list of what can be pressed: of a menu only its own count, or those of the one it is a variant of
  me.names = (el, state) => {
    const whole = { undone: "canvas", selection: "canvas", first: "row", subpage: "row", "window-list": "window",
      retry: "sync", seen: "sync", "edited-more": "more" };
    const at = (el.matches("input") && el.closest("label")) || el;
    const menu = !!at.closest("#menu");
    const of = (some) => [...new Set(some.filter((c) => c.web.includes("#menu") === menu)
      .filter((c) => (c.label ? me.elements(c).includes(at) : at.matches(c.web))).map((c) => c.id))];
    const own = of(controls.filter((c) => c.in === state));
    const all = whole[state.replace(/-menu$/, "")] + "-menu";
    return own.length ? own : of(controls.filter((c) => !menu || c.in === all));
  };
  // of a kind, or one on each row
  const several = new Set(controls.filter((c) => c.each || c.effect.endsWith("=*")).map(({ id }) => id));
  me.unlisted = (state) => {
    const told = (el) => `${el.tagName}#${el.id} ${el.className} ${el.textContent || el.getAttribute("aria-label")}`;
    // a label and the field in it are one, and answer to one name
    const whole = (el) => (el.matches("input") && el.closest("label")) || el;
    const all = [...new Set([...document.querySelectorAll(can)]
      .filter((el) => seen(el) && el.id !== "text-input").map(whole))];
    const named = all.map((el) => [el, me.names(el, state)]);
    const wrong = named.filter(([, names]) => names.length !== 1);
    const single = named.map(([, names]) => names.join()).filter((name) => !several.has(name));
    const twice = single.filter((name, i) => single.indexOf(name) !== i);
    return [...wrong.map(([el, names]) => `${told(el)} [${names}]`), ...twice.map((name) => "twice " + name)];
  };
  const numbers = new WeakMap();
  let stops = 0;
  // where Tab came to: a number for the place, and the names of what it is; a group of choices is one place
  me.stop = (state) => {
    const at = document.activeElement;
    if (!numbers.has(at)) numbers.set(at, ++stops);
    const group = at.type === "radio" ? [...document.getElementsByName(at.name)] : [at];
    const tree = at.closest("#tree");
    return { n: numbers.get(at), inside: at.closest("dialog")?.id ?? null, told: at.id || at.className || at.tagName,
      names: at === document.body ? ["page"] : tree ? ["tree"] : group.flatMap((el) => me.names(el, state)) };
  };
  const differs = (a, b) => (Array.isArray(a) ? a.join() !== b.join() : a !== b);
  // `value`: of this one of a kind
  const met = ({ effect, value: own, how }, before, now) => {
    const [, verb, key, named] = /^(\w+)(?::([\w-]+)(?:=(.*))?)?$/.exec(effect);
    // a step that undo takes back as one
    if (verb === "edits") return [now.edits === before.edits + 1, "edits"];
    if (verb === "asks") return [now.asked.join() === [...before.asked, key].join(), "asked"];
    if (verb === "tool") return [now.tool !== before.tool && now.tool === key, "tool"];
    const changed = differs(now[key], before[key]);
    const value = named === "*" ? own : named;
    if (value?.startsWith?.("answer:")) return [changed && now.answer === value.slice(7), key];
    if (key === "seen") return [changed && now.seen.includes(me.conflict), key];
    // a pointer puts the caret into the name, else all of it is marked
    const longer = now.typed?.length === before.typed?.length + 1;
    if (key === "typed") return [how === "type" ? now.typed === "a" : longer, key];
    const right = !value || String(now[key]) === String(value);
    if (verb === "opens") return [changed && !!now[key] && right, key];
    if (verb === "closes") return [changed && !now[key], key];
    if (verb === "toggles") return [changed && right, key];
    throw Error("unknown effect " + effect);
  };
  const listOf = ({ tree }) => new Map(tree.split("|").map((row) => {
    const [id, kind, parent, place] = row.split(",");
    return [id, { kind, parent, place: Number(place) }];
  }));
  // whether the change is where it belongs: seen from the row that was pressed, from the open page or in the notebook
  const placed = (where, before, now, row) => {
    const [what, how, whom] = where.split(" ");
    const [old, rows] = [listOf(before), listOf(now)];
    const fresh = [...rows.keys()].filter((id) => !old.has(id));
    const gone = [...old.keys()].filter((id) => !rows.has(id));
    const id = what === "open" || whom === "open" ? before.page : row;
    const [was, is] = [old.get(id), rows.get(id)];
    if (how === "folds") {
      const folded = (read) => read.folded.split(",").filter(Boolean);
      const [a, b] = [folded(before), folded(now)];
      return [...a.filter((v) => !b.includes(v)), ...b.filter((v) => !a.includes(v))].join() === id;
    }
    if (how === "renamed") return $(".entry.editing")?.item.id === id && !fresh.length && !gone.length;
    if (how === "gone") return gone.join() === id && !fresh.length;
    if (gone.length) return false;
    if (how === "out") return !fresh.length && is.parent === old.get(was.parent).parent;
    if (what === "target") {
      const above = [...old].find(([, v]) => v.parent === was.parent && v.place === was.place - 1);
      return !fresh.length && is.parent === above[0];
    }
    const { kind, parent, place } = rows.get(fresh[0]) ?? {};
    if (fresh.length !== 1 || kind !== what || $(".entry.editing")?.item.id !== fresh[0]) return false;
    if (how === "below") return parent === was.parent && place === was.place + 1;
    return parent === (whom === "notebook" ? "" : id);
  };
  const frame = () => new Promise((done) => requestAnimationFrame(done));
  const within = async (what, done) => {
    for (const began = performance.now(); !done(); await frame()) {
      if (performance.now() - began > 5000) throw Error("still waits: " + what);
    }
  };
  const boxText = () => {
    window.oxnote.viewer().text_select_all();
    return window.oxnote.viewer().text_copy() ?? "";
  };
  // begins before the press; answers with what it did once that is seen and all is quiet
  me.watch = (press, el) => {
    const { effect, where, strokes, leaves } = press;
    const before = me.read();
    const ink = () => JSON.parse(window.oxnote.viewer().tree_facts(currentItem().id)).strokes;
    const had = strokes && ink();
    const row = el.closest("#here") ? stuckItem()?.id : (el.closest(".entry") ?? $("[data-test-row]"))?.item?.id;
    if (press.value === "target") press.value = row;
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
        if (effect === "nothing" ? ++frames > 3 : met(press, before, me.read())[0]) {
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
      await within("notice", () => !$(".notice.leaving"));
      let calm = 0;
      await within("quiet", () => (calm = window.oxnote.quiet() ? calm + 1 : 0) > 2);
      const now = me.read();
      const ok = effect === "nothing" || met(press, before, now);
      const own = effect === "nothing" ? null : ok[1];
      const changed = Object.keys(now).filter((k) => differs(now[k], before[k]) && k !== own);
      // the same read in another way
      const same = { list: ["pane"], settings: ["category"], rename: ["typed"], tool: ["color", "width"] };
      // a notice goes by itself
      const others = changed.filter((k) => (k !== "notice" || now.notice) && (k !== "tree" || !where))
        .filter((k) => ![own, ...changed].some((by) => same[by]?.includes(k)))
        .map((k) => [k, `${before[k]} -> ${now[k]}`.slice(0, 200)]);
      const came = ms !== null && (effect === "nothing" || ok[0]);
      const at = me.focus(el);
      const drawn = strokes && ink() - had;
      const all = { ...now, asked: now.asked.slice(before.asked.length).join(), clipboard: me.clipboard };
      if (leaves && "text" in leaves) all.text = boxText();
      const left = Object.keys(leaves ?? {}).filter((k) => all[k] !== leaves[k]).map((k) => `${k}: ${all[k]}`);
      return { ms, drawn, left: left.join(), ok: came, changed: others, value: JSON.stringify(now[own]), focus: at, menu: now.menu,
        placed: !where || !came || placed(where, before, now, row), tree: `${row}: ${before.tree} -> ${now.tree}` };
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
    const list = /^(list|filtered|rename|here|hovered|row|first|subpage|section|group|reader|delete|field|window-list)/;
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
    for (let steps = 0; !undone && viewer.can_undo(); $("#undo").click()) if (++steps > 100) throw Error("undo has no end");
    $("#stage").focus();
  }, [state, control]);
  const right = async (at) => {
    // a click on an element waits until it stands still, and a list may still move after an undo
    if (typeof at === "string") await page.locator(at).first().click({ button: "right" });
    else await page.mouse.click(...at, { button: "right" });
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
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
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
    window.__press.conflict = id;
    let marked = false;
    // the folder has no such conflict
    viewer.mark_conflicts_seen = (chunks, ids) => {
      marked = true;
      return viewer.join_conflicts(JSON.stringify([...JSON.parse(chunks), ids]));
    };
    viewer.presented_conflicts = () => JSON.stringify({ ids: [id] });
    viewer.sync_status = (...args) => {
      const status = JSON.parse(own(...args));
      if (!marked) status.actions?.unshift({ id: action, icon: action === "retry" ? "sync" : "tick", label: action });
      return JSON.stringify({ ...status, can_mark_seen: action === "mark_seen" && !marked });
    };
  }, action);
  const settings = async (category) => {
    await page.click("#settings-button");
    if (category) await page.click(`#categories [data-category=${category}]`);
  };
  // a new size closes a menu, and the page hears of it a frame later
  const narrow = async (width) => {
    await page.setViewportSize({ width, height: 844 });
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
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
      await page.evaluate(() => document.querySelector("#undo").click());
      if (state === "undone-menu") await right(await blank());
      break;
    case "moved":
      await fit(true);
      break;
    case "narrow":
      await narrow(390);
      break;
    case "more-menu":
      if (control.id === "more.fit") await fit(true);
      await narrow(390);
      await page.click("#more");
      break;
    case "edited-more-menu":
      await stroke();
      // here Undo and Redo are in it too
      await narrow(340);
      await page.click("#more");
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
    case "hovered-page":
      await page.locator(await row("page", "any")).first().hover();
      break;
    case "hovered-section":
      await page.locator(await row("section")).first().hover();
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
      // the right button takes the word by itself
      await page.keyboard.type(control.label === "select_all" ? "hello you" : "hello");
      if (control.label !== "select_all") {
        await page.keyboard.press("Control+a");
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

async function press(page, how, control, el, { touches, value }) {
  const { effect, where, strokes, leaves } = control;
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
  const watch = () => el.evaluate((el, press) => window.__press.watch(press, el),
    { effect, value, where, how, strokes, leaves });
  const has = () => el.evaluate((el) => el === document.activeElement);
  if (how === "tab") {
    await page.evaluate(() => /** @type {HTMLElement} */ (document.activeElement).blur());
    for (let i = 0; !(await has()); i++) {
      if (i > 60) return { rule: "tab" };
      await page.keyboard.press("Tab");
    }
    await watch();
    await page.keyboard.type("a");
  } else if (how === "type") {
    if (!(await has())) return { rule: "type" };
    await watch();
    await page.keyboard.type("a");
  } else if (["enter", "space", "arrows"].includes(how)) {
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
    if (how !== "arrows") await page.keyboard.press(how === "enter" ? "Enter" : "Space");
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
    if (!TOUCH.includes(how)) await page.mouse.move(at[0], at[1]);
    await watch();
    if (how === "click") await page.mouse.click(...at);
    else if (how === "right") await page.mouse.click(...at, { button: "right" });
    else if (how === "double") await page.mouse.dblclick(...at);
    else if (how === "touch") await page.touchscreen.tap(...at);
    else if (how === "drag") {
      await page.mouse.down();
      await page.mouse.move(at[0] + 40, at[1], { steps: 3 });
      await page.mouse.up();
    } else if (how === "swipe") {
      await touches("touchStart", at);
      for (const by of [20, 40]) await touches("touchMove", [at[0] + by, at[1]]);
      await touches("touchEnd");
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
  "the bars": /^(plain|edited|undone|moved|narrow|more-menu|edited-more-menu|strip|strip-end|panel|(sync|touch)-menu|(retry|seen)-(menu|panel))$/,
  "the page list": /^(list|filtered|rename|here|hovered-page|hovered-section|row-menu|first-menu|subpage-menu)$/,
  "sections, groups and questions": /^(section-menu|group-menu|list-menu|question|delete-question|problem|offer)$/,
  "the settings": /^(settings|appearance|writing|about|searched)$/,
  "the menus of the page": /^(canvas|undone|selection|dock|window|window-list|field|box|text)-menu$/,
  "a notebook to read": /^reader-menu$/,
};

module.exports = async (tools) => {
  const issues = new Map();
  const tried = new Set();
  const times = [];
  const fail = (control, how, rule, what = "") => issues.set([nameOf(control), how, rule].join("/"), what);
  const waysOf = (c, touch) => c.press.filter((how) => TOUCH.includes(how) === touch);
  const hosts = ["web", "desktop"];
  const twice = (all) => all.filter((v, i) => all.indexOf(v) !== i).join(", ");
  const some = (list) => Array.isArray(list) && list.length > 0;
  // what is not pressed in any way would be missed by no check below
  for (const c of controls) {
    assert(some(c.press) && c.press.every((how) => WAYS.includes(how)),
      `no way to press, or an unknown one: ${nameOf(c)} ${JSON.stringify(c.press)}`);
  }
  for (const c of contract.controls) assert(!c.only || hosts.includes(c.only), "no such host: " + nameOf(c));
  assert.equal(twice(controls.flatMap((c) => c.press.map((how) => `${nameOf(c)}/${how}`))), "", "twice in the list");
  const mistakes = contract.known.flatMap(({ host, ids, press, rule, why }) => {
    assert(why && hosts.includes(host), "no reason or host: " + ids);
    assert(some(ids) && some(press) && rule, "known of nothing: " + why);
    return host === "web" ? ids.flatMap((id) => press.map((how) => [id, how, rule].join("/"))) : [];
  });
  for (const { id, host, by: [file, text], why } of contract.left_out) {
    assert(why && [...hosts, "both"].includes(host), "no reason or host: " + id);
    assert(host === "desktop" || fs.readFileSync(path.resolve(__dirname, "../..", file), "utf8").includes(text),
      `${id} is not in ${file} any more`);
  }
  for (const { id, web, region } of layout.controls) {
    assert(!web || region || controls.some((c) => c.id === id), "not pressed: " + id);
  }
  for (const c of controls) {
    // the other way to a menu, beside what a press does
    const extra = c.disabled || c.press.every((how) => ["right", "long"].includes(how));
    assert(c.press.some((how) => KEYS.includes(how)) || c.no_key || extra, "no reason for no key: " + nameOf(c));
    assert(c.press.some((how) => TOUCH.includes(how)) || c.no_touch || extra, "no reason for no touch: " + nameOf(c));
    assert(!c.effect.endsWith("=*") || c.values || c.id === "row", "no values: " + nameOf(c));
    assert(c.effect !== "nothing" || c.why, "no reason: " + nameOf(c));
    assert(Object.values(groups).some((states) => states.test(c.in)), "no group: " + nameOf(c));
  }
  const run = (states, touch) => async (page, { open, pickFolder, notebook, dir }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    const own = async () => {
      await page.setViewportSize({ width: 1280, height: 2000 });
      if (states.test("reader-menu")) await open(page, "testdata/onenote-rs/New Section Group");
      else await pickFolder(page, notebook);
      await page.evaluate(install, controls);
      await page.evaluate(() => window.__press.seeAll());
      await page.setViewportSize({ width: 1280, height: 800 });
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
    const find = async (control) => {
      const list = await page.evaluateHandle((c) => window.__press.elements(c), control);
      return [...(await list.getProperties()).values()].map((h) => h.asElement());
    };
    for (const control of controls.filter((c) => states.test(c.in))) {
      for (const how of waysOf(control, touch)) {
        const kind = control.effect.endsWith("=*");
        const what = `${nameOf(control)}/${how}`;
        for (let i = 0, n = 1; i < n; i++) {
          tried.add(what);
          try {
            await page.setViewportSize({ width: 1280, height: 800 });
            await enter(page, control.in, control);
            const unlisted = await page.evaluate((state) => window.__press.unlisted(state), control.in);
            assert(!unlisted.length, `not in the list, or not once: ${unlisted.join(", ")}`);
            let els = await find(control);
            if (!els.length) {
              fail(control, how, "missing");
              break;
            }
            if (kind) n = els.length;
            if (!kind && !control.each && els.length > 1) fail(control, how, "count", String(els.length));
            if (control.values && n !== control.values.length) fail(control, how, "count", String(n));
            if (kind && await els[i].evaluate((el) => window.__press.on(el))) {
              await els[(i + 1) % els.length].click();
              els = await find(control);
            }
            if (control.disabled) {
              const off = await els[i].evaluate((el) => el.disabled || el.getAttribute("aria-disabled") === "true");
              if (!off) fail(control, how, "enabled");
              else if (["enter", "space"].includes(how) && !control.web.includes("#menu")) continue;
            }
            const value = kind ? control.values?.[i] ?? "target" : null;
            const result = await press(page, how, control, els[i], { touches, value });
            if (result.rule) {
              fail(control, how, result.rule);
              continue;
            }
            if (!result.ok) fail(control, how, "effect", `${value ?? ""} ${result.value}`);
            else times.push([result.ms, what]);
            if (control.strokes && result.drawn !== control.strokes) fail(control, how, "strokes=" + result.drawn);
            if (result.left) fail(control, how, "leaves", result.left);
            if (!result.placed) fail(control, how, "where", result.tree);
            // a command closes the menu it is in
            const command = /-menu$/.test(control.in) && !control.disabled;
            if (command && result.menu) fail(control, how, "menu", result.menu);
            const also = [...(control.also ?? []), ...(command ? ["menu"] : [])];
            for (const [key, what] of result.changed) if (!also.includes(key)) fail(control, how, "other:" + key, what);
            const focus = [control.focus].flat();
            const wanted = focus[KEYS.includes(how) ? focus.length - 1 : 0];
            if (!result.focus.includes(wanted)) fail(control, how, "focus=" + result.focus[0]);
          } catch (e) {
            throw Error(`${what}: ${e.message}`);
          }
        }
      }
    }
  };
  // Tab as a user presses it: all around, and back by one
  const walk = async (page, state, names, inside) => {
    const stop = () => page.evaluate((state) => window.__press.stop(state), state);
    const stops = [];
    for (;;) {
      await page.keyboard.press("Tab");
      const at = await stop();
      if (at.n === stops[0]?.n) break;
      assert(!stops.some(({ n }) => n === at.n), `Tab is held at ${at.told}`);
      assert(stops.length < 100, "Tab has no end");
      assert(at.names.length, `Tab comes to what is not in the list: ${at.told}`);
      assert(at.inside === inside, `Tab leaves ${inside}: ${at.told}`);
      stops.push(at);
    }
    await page.keyboard.press("Shift+Tab");
    assert.equal((await stop()).n, stops.at(-1).n, "Shift+Tab does not go back");
    const seen = stops.flatMap((at) => at.names);
    const missed = names.filter((name) => !seen.includes(name));
    assert(!missed.length, `Tab does not come to ${missed}: ${stops.map(({ told }) => told)}`);
  };
  const byKey = (...states) => [...new Set(controls
    .filter((c) => states.includes(c.in) && !c.disabled && c.press.some((how) => KEYS.includes(how)))
    .map(({ id }) => (["row", "section"].includes(id) ? "tree" : id)))];
  const all = "Tab goes to every control of the window and of the settings, and on";
  const walks = { [all]: async (page, { pickFolder, notebook }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    await page.setViewportSize({ width: 1280, height: 800 });
    await pickFolder(page, notebook);
    await page.evaluate(install, controls);
    await enter(page, "list", controls[0]);
    await walk(page, "list", byKey("plain", "list"), null);
    await page.focus("#settings-button");
    await page.keyboard.press("Enter");
    await page.waitForSelector("#settings[open]");
    await walk(page, "settings", byKey("settings", "appearance"), "settings");
  } };
  for (const touch of [false, true]) {
    const cases = touch ? {} : walks;
    for (const [name, states] of Object.entries(groups)) {
      if (!controls.some((c) => states.test(c.in) && waysOf(c, touch).length)) continue;
      const how = touch ? "touched" : "with mouse and keys";
      cases[`every control of ${name} does what it says, ${how}`] = run(states, touch);
    }
    await runCases(cases, { ...tools, start: () => tools.start(touch) });
  }
  times.sort(([a], [b]) => b - a);
  console.log("ms to the first frame with the effect, the twelve slowest: " +
    times.slice(0, 12).map(([ms, what]) => `${what} ${Math.round(ms)}`).join(", "));
  const ways = controls.flatMap((c) => c.press.map((how) => `${nameOf(c)}/${how}`));
  assert.equal(twice(mistakes), "", "known twice");
  const wayOf = (key) => key.split("/").slice(0, 2).join("/");
  const nowhere = mistakes.filter((key) => !ways.includes(wayOf(key))).join(", ");
  assert(!nowhere, "known of what is not pressed: " + nowhere);
  const known = new Set(mistakes);
  const lines = (keys) => keys.sort().map((key) => `\n  ${key} ${issues.get(key) ?? ""}`).join("");
  const fresh = lines([...issues.keys()].filter((key) => !known.has(key)));
  const gone = lines([...known].filter((key) => tried.has(wayOf(key)) && !issues.has(key)));
  const never = process.env.CASE ? "" : ways.filter((way) => !tried.has(way)).join(", ");
  tools.check(!fresh && !gone && !never, fresh || gone || never
    ? `controls: not known:${fresh}\nno longer there:${gone}\nnever pressed: ${never}`
    : `${new Set([...tried].map((way) => way.split("@")[0])).size} controls pressed`);
};
