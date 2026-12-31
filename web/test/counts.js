// What an action costs the page (M25-1), with 3000 pages and with 300: calls into the viewer, rows of the list it
// answers and their bytes, rows of the list that are built or written to, and what the browser lays out and styles.
// `crates/oxnote-desktop/tests/automation/counts.rs` counts the same actions on the desktop.
const assert = require("node:assert/strict");

const NAMES = ["calls", "treeRows", "treeBytes", "rowsBuilt", "layouts", "styles"];
const ROWS = ["treeRows", "treeBytes"];
// The counts of today, as "at most", in the order of NAMES, with room for one more frame, but not for one more call per
// sample or step. `rises`: must be above 0, or the counter does not count.
// `grows`: grows with the number of pages today; the entry goes when that is repaired (M26-1).
const LIMITS = {
  stroke: { most: [850, 0, 0, 0, 0, 0], rises: ["calls"] },
  "page scroll": { most: [108, 0, 0, 0, 2, 14], rises: ["calls"] },
  "list step": { most: [0, 0, 0, 32, 2, 4], rises: ["rowsBuilt", "styles"] },
  "list jump": { most: [0, 0, 0, 32, 2, 4], rises: ["rowsBuilt", "layouts"] },
  "new name": { most: [95, 3220, 421000, 33, 10, 18], rises: ROWS, grows: ROWS },
  "new page": { most: [110, 3221, 421100, 32, 6, 12], rises: ROWS, grows: ROWS },
  "resize inside": { most: [125, 0, 0, 0, 22, 50], rises: ["layouts"] },
  "resize over": { most: [125, 0, 0, 0, 26, 50], rises: ["layouts"] },
  menu: { most: [12, 0, 0, 0, 7, 24], rises: ["layouts"] },
};

// asked by timers whether there is something to do: how often says how fast the machine is
const ASKED = ["finish_late", "hits_waiting", "hold", "hold_due", "ink_waiting", "places_waiting", "preparing", "rest"];

const id = (n) => `00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;
const place = (n) => `a${String(n).padStart(4, "0")}5`;
const log = (ops) => ops.map((op, i) => `${JSON.stringify({ seq: i + 1, clock: i + 1, time: 0, op })}\n`).join("");

// the shape of `many-3000` (oxnote_core::synthetic): 20 groups with 10 sections each and titles of 12 to 40 letters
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

// counts from now on; `quiet` only asks what is in ASKED
async function watch(page) {
  await page.evaluate(async (asked) => {
    const { Viewer } = await import("./pkg/oxnote_web.js");
    const n = (window.__counts = { calls: 0, treeRows: 0, treeBytes: 0, rowsBuilt: 0, by: {} });
    for (const [name, { value }] of Object.entries(Object.getOwnPropertyDescriptors(Viewer.prototype))) {
      if (typeof value !== "function" || ["constructor", ...asked].includes(name)) continue;
      Viewer.prototype[name] = function (...a) {
        n.calls++;
        n.by[name] = (n.by[name] ?? 0) + 1;
        const out = value.apply(this, a);
        if (["open", "follow", "tree_edit"].includes(name)) {
          const answer = JSON.parse(out);
          n.treeRows += (answer.rows ?? answer).length;
          n.treeBytes += new TextEncoder().encode(out).length;
        }
        return out;
      };
    }
    const rows = (records) => {
      const of = (node) => node.nodeType === 1 && node.matches(".entry") ? [node] : [];
      const all = records.flatMap((r) => {
        const row = (r.target.nodeType === 1 ? r.target : r.target.parentElement)?.closest(".entry");
        return [...(row ? [row] : []), ...[...r.addedNodes].flatMap(of)];
      });
      n.rowsBuilt += new Set(all).size;
    };
    const seen = new MutationObserver(rows);
    seen.observe(document.getElementById("tree"),
      { subtree: true, childList: true, attributes: true, characterData: true });
    window.__read = () => (rows(seen.takeRecords()), { ...n, by: { ...n.by } });
  }, ASKED);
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
  await page.waitForFunction(() => window.oxnote.quiet(), null, { polling: 10 });
  await page.evaluate(async () => {
    for (let i = 0; i < 2; i++) await new Promise(requestAnimationFrame);
    await new Promise((go) => setTimeout(go));
  });
  await page.waitForFunction(() => window.oxnote.quiet(), null, { polling: 10 });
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
  return { ...Object.fromEntries(NAMES.map((k) => [k, after[k] - before[k]])), by: Object.fromEntries(by) };
}

const scrollList = (page, rows) => page.evaluate((rows) => {
  const tree = document.getElementById("tree");
  tree.scrollTop = rows === null ? tree.scrollHeight : rows * document.getElementById("row-size").offsetHeight;
}, rows);

async function measure(page, notebook, pages) {
  // a glide has as many frames as the machine draws
  await page.emulateMedia({ reducedMotion: "reduce" });
  const { format } = await page.evaluate(async (url) => (await fetch(url)).json(), `/${notebook}/oxnote.json`);
  const files = [
    { path: "Many.oxnote/oxnote.json", text: JSON.stringify({ format, notebook: id(1) }) },
    { path: `Many.oxnote/log/${id(2)}/00000000.jsonl`, text: many(pages) },
  ];
  await page.evaluate((files) => {
    window.__oxnoteFs.seed(files.map(({ path, text }) => ({ path, bytes: new TextEncoder().encode(text) })));
  }, files);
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
  await page.mouse.move(x, y);
  await page.mouse.down();
  await count("stroke", async () => {
    for (let i = 1; i <= 60; i++) {
      await page.mouse.move(x + 3 * i, y + 10 * (i % 2));
      await page.waitForFunction(() => window.oxnote.quiet(), null, { polling: 10 });
    }
  });
  await page.mouse.up();

  const origin = () => page.evaluate(() => JSON.parse(window.oxnote.viewer().view_state()).y);
  const from = await origin();
  await count("page scroll", async () => {
    for (let i = 0; i < 10; i++) {
      await page.mouse.wheel(0, 20);
      await quiet(page);
    }
  });
  assert.notEqual(await origin(), from, "the page scrolled");

  await scrollList(page, 100);
  await count("list step", () => scrollList(page, 102));
  await scrollList(page, 0);
  await count("list jump", () => scrollList(page, null));
  await scrollList(page, 0);
  await quiet(page);

  await page.locator("#tree .page.selected").focus();
  await count("new name", async () => {
    await page.keyboard.press("F2");
    await page.keyboard.type("Named");
    await page.keyboard.press("Enter");
  });
  assert.equal(await page.textContent("#identity"), "Named");

  const added = { type: "create_page", id: id(0x40000), section: id(0x20000), pos: "z5", title: "New" };
  await count("new page", () => page.evaluate(async ([path, text]) => {
    window.__oxnoteFs.seed([{ path, bytes: new TextEncoder().encode(text) }]);
    // a header that changed has the folder read again
    const header = await (await window.showDirectoryPicker()).getFileHandle("oxnote.json");
    const old = await (await header.getFile()).text();
    const file = await header.createWritable();
    await file.write(`${old} `);
    await file.close();
    await window.oxnote.save();
    await window.oxnote.saves();
  }, [`Many.oxnote/log/${id(3)}/00000000.jsonl`, log([added])]));

  await count("menu", async () => {
    await page.click("#sync-button");
    await page.waitForSelector("#menu");
    await quiet(page);
    await page.keyboard.press("Escape");
    await page.waitForSelector("#menu", { state: "detached" });
  });

  const widths = async (first, step) => {
    for (let i = 0; i < 10; i++) {
      await page.setViewportSize({ width: first + i * step, height: 800 });
      await quiet(page);
    }
  };
  await count("resize inside", () => widths(1194, -6));
  await page.setViewportSize({ width: 702, height: 800 });
  // the list and the bars change at 42 rem, which is 672 px
  await count("resize over", () => widths(696, -6));
  return out;
}

async function actions(page, { start, check, notebook }) {
  const few = await start();
  const [with3000, with300] = await Promise.all([measure(page, notebook, 3000), measure(few, notebook, 300)]);
  await few.close();
  assert.deepEqual(Object.keys(with3000).sort(), Object.keys(LIMITS).sort());
  for (const [action, { most, rises, grows = [] }] of Object.entries(LIMITS)) {
    const [large, small] = [with3000[action], with300[action]];
    const by = JSON.stringify((large.calls > small.calls ? large : small).by);
    const wrong = NAMES.flatMap((name, i) => {
      const [n, m] = [large[name], small[name]];
      const grew = n > 3 * m + 10;
      return [
        Math.max(n, m) > most[i] && `${name} ${Math.max(n, m)}, at most ${most[i]}${i ? "" : `: ${by}`}`,
        rises.includes(name) && !Math.min(n, m) && `${name} does not count`,
        grew && !grows.includes(name) && `${name} grows with the pages`,
        !grew && grows.includes(name) && `${name} does not grow any more: take it out of "grows"`,
      ].filter(Boolean);
    });
    const text = NAMES.map((name) => `${name} ${large[name]}/${small[name]}`).join(", ");
    check(wrong.length === 0, [`counts (${action}, 3000/300 pages): ${text}`, ...wrong].join("; "));
  }
}

module.exports = { "what an action costs is at most what it cost before": actions };
