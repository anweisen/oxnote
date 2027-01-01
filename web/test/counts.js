// What an action costs the page (M25-1), with 3000 pages and with 300: calls into the viewer, rows of the list it
// answers and their bytes, rows of the list that are built or written to, and what the browser lays out and styles.
// `crates/oxnote-desktop/tests/automation/counts.rs` counts the same actions on the desktop.
const assert = require("node:assert/strict");

const NAMES = ["calls", "asked", "treeRows", "treeBytes", "rowsBuilt", "rowsMoved", "layouts", "styles"];
const SENT = ["treeRows", "treeBytes"];
// as many rows as the list keeps in the page, which depends on its height and so on the font
const LIST = "list";
// A pen that rests ends in an edit, for the shape its stroke may become, and in its frame: so many calls. It also rests
// where a slow machine takes long for the next sample. Counted by itself, so that it hides nothing else.
const RESTED = 12;
// The counts of today, as "at most", in the order of NAMES. A slow machine may draw one frame more, which is 6 calls:
// there is room for that, but not for one more call per sample or step. `asked`, `layouts` and `styles` have more room
// where timers and the fonts of the machine decide. `rises`: must be above 0, or the counter does not count; each has a
// case for that, and one whose case is repaired away needs another.
// `grows`: grows with the number of pages today; the entry goes when that is repaired (M26-1).
const LIMITS = {
  stroke: { most: [849, 250, 0, 0, 0, 0, 0, 0], rises: ["calls", "asked"] },
  "stroke with a rest": { most: [849, 250, 0, 0, 0, 0, 0, 0], rises: ["calls", "asked"] },
  "page scroll": { most: [109, 120, 0, 0, 0, 0, 2, 14], rises: ["calls"] },
  "list within a row": { most: [0, 60, 0, 0, 0, 0, 2, 4], rises: [] },
  // a step fills only the rows that are new, but puts all the others in again as soon as one element stands elsewhere
  "list row": { most: [0, 60, 0, 0, 1, LIST, 2, 4], rises: [] },
  "list step": { most: [0, 60, 0, 0, 2, LIST, 2, 4], rises: ["rowsMoved"] },
  "list jump": { most: [0, 60, 0, 0, LIST, LIST, 2, 4], rises: ["rowsBuilt", "layouts", "styles"] },
  "new name": { most: [98, 60, 3220, 421000, LIST, LIST, 12, 18], rises: SENT, grows: SENT },
  "new page": { most: [75, 60, 3221, 421100, LIST, LIST, 3, 6], rises: SENT, grows: SENT },
  menu: { most: [25, 60, 0, 0, 0, 0, 6, 12], rises: ["layouts"] },
  "resize inside": { most: [119, 120, 0, 0, 0, 0, 26, 37], rises: ["layouts", "styles"] },
  "resize over": { most: [119, 120, 0, 0, 0, 0, 28, 30], rises: ["layouts", "styles"] },
};

// mostly asked by timers whether there is something to do: how often says how fast the machine is
const ASKED = [
  "due", "finish_late", "hits_waiting", "hold", "hold_due", "ink_waiting", "places_waiting", "preparing", "rest",
];

const id = (n) => `00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;
const place = (n) => `a${String(n).padStart(4, "0")}5`;
const log = (ops) => ops.map((op, i) => `${JSON.stringify({ seq: i + 1, clock: i + 1, time: 0, op })}\n`).join("");

// Like `many-3000` (oxnote_core::synthetic) 20 groups with 10 sections each and titles of 12 to 40 letters, but a list of
// its own: the same is needed with 300 pages, and with ids that the test knows. The titles and how the pages are spread
// differ, so the bytes in the table are those of this list.
function many(pages) {
  const ops = [{ type: "set_notebook", name: `Many ${pages}` }];
  let page = 0;
  for (let g = 0; g < 20; g++) {
    ops.push({ type: "create_group", id: id(0x10000 + g), pos: place(g), name: `Group ${g + 1}` });
    for (let s = 0; s < 10; s++) {
      const [n, section] = [g * 10 + s, id(0x20000 + g * 10 + s)];
      const name = `Section ${s + 1}`;
      ops.push({ type: "create_section", id: section, parent: id(0x10000 + g), pos: place(s), name });
      for (const end = Math.floor((pages * (n + 1)) / 200); page < end; page++) {
        const title = String.fromCharCode(97 + (page % 26)).repeat(12 + ((page * 7) % 29));
        ops.push({ type: "create_page", id: id(0x30000 + page), section, pos: place(page), title });
      }
    }
  }
  return log(ops);
}

// No time passes inside a call into the viewer. It lays out a page for a few milliseconds and then goes on in another
// call and another frame, so a slow machine would make more of them for the same work. Work done twice still counts.
async function stopClock(page) {
  await page.evaluate(async () => {
    const now = performance.now.bind(performance);
    let stopped = null;
    performance.now = () => stopped ?? now();
    const { prototype } = (await import("./pkg/oxnote_web.js")).Viewer;
    for (const [name, { value }] of Object.entries(Object.getOwnPropertyDescriptors(prototype))) {
      if (typeof value !== "function" || name === "constructor") continue;
      prototype[name] = function (...a) {
        stopped = now();
        try {
          return value.apply(this, a);
        } finally {
          stopped = null;
        }
      };
    }
  });
}

// Counts from now on. The free functions of the module are not seen: nothing can be put around an export
async function watch(page) {
  await page.evaluate(async ([names, asked]) => {
    const n = (window.__counts = Object.assign(Object.fromEntries(names.map((name) => [name, 0])), { by: {}, rests: 0 }));
    const called = (name) => {
      n[asked.includes(name) ? "asked" : "calls"]++;
      n.by[name] = (n.by[name] ?? 0) + 1;
    };
    for (const { prototype } of Object.values(await import("./pkg/oxnote_web.js"))) {
      for (const [name, { value }] of Object.entries(Object.getOwnPropertyDescriptors(prototype ?? {}))) {
        if (typeof value !== "function" || name === "constructor") continue;
        prototype[name] = function (...a) {
          called(name);
          const out = value.apply(this, a);
          if (name === "hold" && out) n.rests++;
          if (["open", "follow", "tree_edit"].includes(name) && typeof out === "string") {
            const answer = JSON.parse(out);
            n.treeRows += (answer.rows ?? answer).length;
            n.treeBytes += new TextEncoder().encode(out).length;
          }
          return out;
        };
      }
    }
    // a row that was in the list before and is only put in is moved
    const entries = (el) => {
      if (el.nodeType !== 1) return [];
      return [...(el.matches(".entry") ? [el] : []), ...el.querySelectorAll(".entry")];
    };
    const known = new WeakSet(entries(document.getElementById("tree")));
    const rows = (records) => {
      const [built, moved] = [new Set(), new Set()];
      for (const { target, addedNodes } of records) {
        const row = (target.nodeType === 1 ? target : target.parentElement)?.closest(".entry");
        if (row) built.add(row);
        for (const el of [...addedNodes].flatMap(entries)) {
          (known.has(el) ? moved : built).add(el);
          known.add(el);
        }
      }
      n.rowsBuilt += built.size;
      n.rowsMoved += [...moved].filter((el) => !built.has(el)).length;
    };
    const seen = new MutationObserver(rows);
    seen.observe(document.getElementById("tree"),
      { subtree: true, childList: true, attributes: true, characterData: true });
    window.__read = () => (rows(seen.takeRecords()), { ...n, by: { ...n.by } });
    // what the test asks while it waits is not counted
    window.__quiet = () => {
      const was = { ...n, by: { ...n.by } };
      const quiet = window.oxnote.quiet();
      return Object.assign(n, was), quiet;
    };
  }, [NAMES, ASKED]);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Performance.enable");
  page.metrics = async () => {
    const { metrics } = await cdp.send("Performance.getMetrics");
    const of = (name) => metrics.find((m) => m.name === name).value;
    return { layouts: of("LayoutCount"), styles: of("RecalcStyleCount") };
  };
}

// no frame asked for, nothing under way, and what observers and scroll events do is done
async function quiet(page) {
  await page.waitForFunction(() => window.__quiet(), null, { polling: 10 });
  await page.evaluate(async () => {
    for (let i = 0; i < 2; i++) await new Promise(requestAnimationFrame);
    await new Promise((go) => setTimeout(go));
  });
  await page.waitForFunction(() => window.__quiet(), null, { polling: 10 });
}

// what `action` costs until the page is quiet; `by`: the calls by name
async function counts(page, action) {
  const read = async () => ({ ...(await page.evaluate(() => window.__read())), ...(await page.metrics()) });
  await quiet(page);
  const before = await read();
  await action();
  await quiet(page);
  const after = await read();
  const by = Object.entries(after.by).map(([k, n]) => [k, n - (before.by[k] ?? 0)]).filter(([, n]) => n);
  const rests = after.rests - before.rests;
  const n = Object.fromEntries(NAMES.map((k) => [k, after[k] - before[k]]));
  return { ...n, calls: n.calls - RESTED * rests, rests, by: Object.fromEntries(by) };
}

const scrollList = async (page, rows) => {
  const [from, to, wanted] = await page.evaluate((rows) => {
    const tree = document.getElementById("tree");
    const from = tree.scrollTop;
    const end = tree.scrollHeight - tree.clientHeight;
    const { height } = document.getElementById("row-size").getBoundingClientRect();
    const wanted = rows === null ? end : rows * height;
    tree.scrollTop = wanted;
    return [from, tree.scrollTop, wanted];
  }, rows);
  assert.ok(from !== to && Math.abs(to - wanted) < 2, `the list scrolls from ${from} to ${wanted}: ${to}`);
};

// what is written has no timer left that tells of it a second later
const saved = async (page) => {
  await page.evaluate(async () => {
    await window.oxnote.save(false);
    await window.oxnote.saves();
  });
  assert.equal(await page.evaluate(() => window.oxnote.viewer().changed_files().length), 0, "all is saved");
  await quiet(page);
};

async function measure(page, notebook, pages) {
  // a glide and a transition have as many frames as the machine draws
  await page.emulateMedia({ reducedMotion: "reduce" });
  const still = "transition: none !important; animation: none !important";
  await page.addStyleTag({ content: `*, ::before, ::after { ${still} }` });
  const { format } = await page.evaluate(async (url) => (await fetch(url)).json(), `/${notebook}/oxnote.json`);
  const files = [
    { path: "Many.oxnote/oxnote.json", text: JSON.stringify({ format, notebook: id(1) }) },
    { path: `Many.oxnote/log/${id(2)}/00000000.jsonl`, text: many(pages) },
  ];
  await page.evaluate((files) => {
    window.__oxnoteFs.seed(files.map(({ path, text }) => ({ path, bytes: new TextEncoder().encode(text) })));
  }, files);
  await stopClock(page);
  await watch(page);
  await page.click("label:has(#pick-folder)");
  await page.waitForFunction((n) => window.__counts.treeRows === n, pages + 220);
  await page.evaluate(async () => (await import("./tree.js")).foldAll(false));
  const out = {};
  const count = async (name, action) => (out[name] = await counts(page, action));

  const box = await page.locator("#stage").boundingBox();
  const [x, y] = [box.x + 100, box.y + 200];
  await page.evaluate(() => window.oxnote.setTool("pen"));
  // the first one starts a new layer
  await page.mouse.move(x, y - 50);
  await page.mouse.down();
  await page.mouse.move(x + 50, y - 50);
  await page.mouse.up();
  await saved(page);
  const ops = () => page.evaluate(() => window.oxnote.viewer().op_count());
  for (const [name, rest, top] of [["stroke", 0, y], ["stroke with a rest", 30, y + 60]]) {
    const written = await ops();
    await page.mouse.move(x, top);
    await page.mouse.down();
    await count(name, async () => {
      for (let i = 1; i <= 60; i++) {
        await page.mouse.move(x + 3 * i, top + 10 * (i % 2));
        await page.waitForFunction(() => window.__quiet(), null, { polling: 10 });
        if (i !== rest) continue;
        const rests = await page.evaluate(() => window.__counts.rests);
        await page.waitForFunction((n) => window.__counts.rests > n, rests, { polling: 10 });
      }
    });
    await page.mouse.up();
    assert.equal(await ops(), written + 1, "a stroke is written");
    assert.ok(!rest || out[name].rests, "the pen rested");
    await saved(page);
  }

  const origin = () => page.evaluate(() => JSON.parse(window.oxnote.viewer().view_state()).y);
  const from = await origin();
  await count("page scroll", async () => {
    for (let i = 0; i < 10; i++) {
      await page.mouse.wheel(0, 20);
      await quiet(page);
    }
  });
  assert.notEqual(await origin(), from, "the page scrolled");

  const ways = { "list within a row": 100.5, "list row": 101, "list step": 102, "list jump": null };
  for (const [name, to] of Object.entries(ways)) {
    await scrollList(page, 100);
    await count(name, () => scrollList(page, to));
  }
  await scrollList(page, 0);

  await page.locator("#tree .page.selected").focus();
  await count("new name", async () => {
    await page.keyboard.press("F2");
    await page.keyboard.type("Named");
    await page.keyboard.press("Enter");
  });
  assert.equal(await page.textContent("#identity"), "Named");
  await saved(page);

  const added = { type: "create_page", id: id(0x40000), section: id(0x20000), pos: "z5", title: "New" };
  await count("new page", () => page.evaluate(async ([path, text]) => {
    window.__oxnoteFs.seed([{ path, bytes: new TextEncoder().encode(text) }]);
    // a header that changed has the folder read again
    const header = await (await window.showDirectoryPicker()).getFileHandle("oxnote.json");
    const old = await (await header.getFile()).text();
    const file = await header.createWritable();
    await file.write(`${old} `);
    await file.close();
    await window.oxnote.save(false);
    await window.oxnote.saves();
  }, [`Many.oxnote/log/${id(3)}/00000000.jsonl`, log([added])]));
  const there = await page.evaluate(async (id) => (await import("./tree.js")).itemOf(id)?.name, added.id);
  assert.equal(there, "New", "the new page is in the list");

  await count("menu", async () => {
    await page.click("#sync-button");
    await page.waitForSelector("#menu");
    await quiet(page);
    await page.keyboard.press("Escape");
    await page.waitForSelector("#menu", { state: "detached" });
  });

  const layout = () => page.evaluate(() => getComputedStyle(document.getElementById("pane")).position);
  const resize = async (width) => {
    await page.setViewportSize({ width, height: 800 });
    await page.waitForFunction((width) => {
      const { right } = document.getElementById("stage").getBoundingClientRect();
      return innerWidth === width && Math.abs(right - width) < 1;
    }, width, { polling: 10 });
    await quiet(page);
  };
  const widths = async (first) => {
    for (let i = 0; i < 10; i++) await resize(first - i * 6);
  };
  // the rows on screen, five more, and those that hold the focus and an edit
  const list = await page.evaluate(() => {
    const [tree, row] = [document.getElementById("tree"), document.getElementById("row-size")];
    return Math.ceil(tree.clientHeight / row.getBoundingClientRect().height) + 7;
  });
  // What is left of the actions before would count too, on some machines more often than on others: the buttons that
  // move through under the pointer, and the scroll bars, which are placed anew with each size until they fade
  await page.mouse.move(x, y);
  await page.waitForFunction(() => !document.querySelector("#over .on"));
  await quiet(page);
  const wide = await layout();
  await count("resize inside", () => widths(1194));
  assert.equal(await layout(), wide, "the layout stays");
  await resize(702);
  assert.equal(await layout(), wide, "still the layout of a wide window");
  // the list lies over the page below 42 rem, which is 672 px
  await count("resize over", () => widths(696));
  assert.notEqual(await layout(), wide, "the layout changes");
  for (const name in out) out[name].list = list;
  return out;
}

async function actions(page, { start, check, notebook }) {
  const few = await start();
  const [with3000, with300] = await Promise.all([measure(page, notebook, 3000), measure(few, notebook, 300)])
    .finally(() => few.close());
  assert.deepEqual(Object.keys(with3000).sort(), Object.keys(LIMITS).sort());
  const rising = Object.values(LIMITS).flatMap(({ rises }) => rises);
  assert.deepEqual(NAMES.filter((name) => !rising.includes(name)), [], "a counter that never has to rise");
  for (const [action, { most, rises, grows = [] }] of Object.entries(LIMITS)) {
    const [large, small] = [with3000[action], with300[action]];
    const by = JSON.stringify((large.calls > small.calls ? large : small).by);
    const wrong = NAMES.flatMap((name, i) => {
      const [n, m] = [large[name], small[name]];
      const limit = most[i] === LIST ? Math.min(large.list, small.list) : most[i];
      const grew = n > 3 * m + 10;
      return [
        Math.max(n, m) > limit && `${name} ${Math.max(n, m)}, at most ${limit}${i > 1 ? "" : `: ${by}`}`,
        rises.includes(name) && !Math.min(n, m) && `${name} does not count`,
        grew && !grows.includes(name) && `${name} grows with the pages`,
        !grew && grows.includes(name) && `${name} does not grow any more: take it out of "grows"`,
      ].filter(Boolean);
    });
    const text = [...NAMES, "rests"].map((name) => `${name} ${large[name]}/${small[name]}`).join(", ");
    check(wrong.length === 0, [`counts (${action}, 3000/300 pages): ${text}`, ...wrong].join("; "));
  }
}

module.exports = { "what an action costs is at most what it cost before": actions };
