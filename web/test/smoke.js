// Browser smoke test of the web viewer (CI and by hand): serves the repo, opens web/index.html?webgl in headless
// Chromium, opens a OneNote fixture folder and a notebook folder (through a stubbed directory picker, fs-stub.js),
// checks that pages render, that PDF tiles come from the worker (compared with ?pdf=inline, also under a zoom flood
// and a notebook switch), draws a stroke, saves it and checks that the saved log brings it back, types into a text
// box (Backspace and Ctrl+Z edit the text, Save takes it), inserts images and a PDF, checks where Save writes
// (only the folder the open notebook came from, edits during a save stay unsaved), that a crashing PDF worker is
// restarted without a resend loop and that a PDF missing from the folder is not asked for every frame, and that the
// Sync button and panel list sync problems (a missing asset, a cloud placeholder, a file that cannot be read) and
// refuse edits while this browser's own log cannot be read, that a stroke held still snaps to a shape and one drawn
// during a stall does not, that a hovering pen or mouse shows its tip in place of the cursor, that the pen settings draw
// and survive a reload, and that a page background (a grid set by another device's log) is drawn. The work budgets of
// the web host (budgets.js) run on pages of their own. The notebook folder on disk is never written. Needs
// `sh scripts/build-web.sh` first.
// Several writers on one folder (tabs.js) run beside each other in contexts of their own. `ONLY` runs one part, so that
// parts can run side by side: `shell`, `pages` or `overlays` (the page around the canvas: shell.js, pages.js with
// dropped.js, overlays.js), `tabs`, or `canvas` for everything else.
// Usage: node smoke.js <repo> <notebook folder relative to repo> [screenshot dir]
const http = require("http");
const crypto = require("crypto");
const fs = require("fs");
const path = require("path");
const { chromium } = require("playwright");
const {
  budgetPages,
  commandsDuringSwitch,
  deletedWhilePrepared,
  firstTouch,
  framesOfSwitch,
  hostBudgets,
  inputDuringSwitch,
  openedOnce,
  preparedInSteps,
  placesInPauses,
  strokesBesideInput,
  syncPanelWhileDrawing,
  tipDuringSwitch,
} = require("./budgets.js");
const { notebookFiles, tabChecks } = require("./tabs.js");
// for screenshots that compare the page: without the notices and scroll bars that lie over it
const PAGE_ONLY = "#over { opacity: 0 !important }";
// the devices as web/main.js numbers them for the viewer
const [MOUSE, PEN, TOUCH] = [0, 1, 2];

const [repo, notebook, shots] = process.argv.slice(2);
const types = {
  ".css": "text/css",
  ".ttf": "font/ttf",
  ".html": "text/html",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".svg": "image/svg+xml",
  ".png": "image/png",
};
// while set, the PDF worker is served with a trap in render, as a panic in the PDF renderer traps the wasm instance
let trapWorker = false;
// while set, web/pkg is served without this method of Viewer, as if built before the page began to call it
let oldPkg = null;
// while set, sees requests for web/beat-worker.js, and answers those it returns true for
let beatRoute = null;
const trap = 'if (data.type === "render") throw new WebAssembly.RuntimeError("unreachable");';
// paths answered with 404; an installed Edge or Chrome asks for /favicon.ico, the headless shell does not
const missing = [];
const server = http.createServer((req, res) => {
  const p = path.join(repo, decodeURIComponent(new URL(req.url, "http://x").pathname));
  if (!p.startsWith(repo) || !fs.existsSync(p) || fs.statSync(p).isDirectory()) {
    missing.push(req.url);
    res.writeHead(404);
    return res.end();
  }
  res.writeHead(200, {
    "content-type": types[path.extname(p)] || "application/octet-stream",
    "cache-control": "no-store",
  });
  if (trapWorker && p.endsWith("pdf-worker.js")) {
    const src = fs.readFileSync(p, "utf8");
    const patched = src.replace("function handle(renderer, data) {", `function handle(renderer, data) {\n  ${trap}`);
    check(patched !== src, "the PDF worker can be patched to trap");
    return res.end(patched);
  }
  if (beatRoute && p.endsWith("beat-worker.js")) {
    if (beatRoute(req, res, p, fs)) return;
  }
  if (oldPkg && p.endsWith("oxnote_web.js")) {
    return res.end(fs.readFileSync(p, "utf8").replace(`    ${oldPkg}(`, `    ${oldPkg}_gone(`));
  }
  fs.createReadStream(p).pipe(res);
});
const walk = (d) =>
  fs
    .readdirSync(d, { withFileTypes: true })
    .flatMap((e) => (e.isDirectory() ? walk(path.join(d, e.name)) : [path.join(d, e.name)]));
// a relative path with / on every OS: URLs and the app's file paths
const rel = (from, to) => path.relative(from, to).split(path.sep).join("/");

function check(ok, what) {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}`);
  if (!ok) process.exitCode = 1;
}

// opens the files under dir as dropped; with pendingTiles, zooms into the PDF first (ctrl + wheel) and opens at the
// first frame that has PDF tiles with the worker; name: the folder's name as dropped (default its own)
async function open(page, dir, pendingTiles = false, name = path.basename(dir)) {
  const base = path.join(repo, dir);
  const files = walk(base).map((f) => ({
    url: `/${rel(repo, f)}`,
    path: `${name}/${rel(base, f)}`,
  }));
  await page.evaluate(
    async ([files, pendingTiles]) => {
      const list = [];
      for (const f of files) {
        const buf = await (await fetch(f.url)).arrayBuffer();
        list.push({ path: f.path, file: new File([buf], f.path.split("/").pop()) });
      }
      // the worker gets its tiles only once the next notebook is open: every reply comes too late. The zoom goes further
      // in than any before, whose tiles may still be there
      const post = Worker.prototype.postMessage;
      const held = [];
      if (pendingTiles) {
        Worker.prototype.postMessage = function (msg, ...rest) {
          if (msg?.type === "render") held.push(() => post.call(this, msg, ...rest));
          else post.call(this, msg, ...rest);
        };
        const r = document.getElementById("canvas").getBoundingClientRect();
        const [clientX, clientY] = [r.left + r.width * 0.78, r.top + r.height * 0.2];
        const wheel = { deltaY: -1100, ctrlKey: true, clientX, clientY, cancelable: true, bubbles: true };
        document.getElementById("stage").dispatchEvent(new WheelEvent("wheel", wheel));
      }
      const until = performance.now() + 20000;
      while (pendingTiles && held.length === 0 && performance.now() < until) {
        await new Promise(requestAnimationFrame);
      }
      await window.oxnote.open(list);
      Worker.prototype.postMessage = post;
      for (const send of held) send();
    },
    [files, pendingTiles],
  );
  await page.waitForFunction(() => !window.oxnote.viewer().opening(), null, { timeout: 30000 });
  await expandAll(page);
  await page.waitForFunction(() => window.oxnote.quiet(), null, { timeout: 30000 });
}

// seeds the stubbed directory picker with every file under dir (files saved earlier stay) but those in leaveOut, plus
// extra files ([{path, bytes, fail}], paths in the folder; fail: the file cannot be read), then opens it the way a
// user does: the Open folder button, showDirectoryPicker, read-write so Save works
// `lose`: the open notebook has edits that cannot be saved, and the page asks about them
async function pickFolder(page, dir, { leaveOut = [], extra = [], lose = false } = {}) {
  const base = path.join(repo, dir);
  const name = path.basename(base);
  const files = walk(base)
    .filter((f) => !leaveOut.includes(rel(base, f)))
    .map((f) => ({ url: `/${rel(repo, f)}`, path: `${name}/${rel(base, f)}` }));
  const more = extra.map((f) => ({ path: `${name}/${f.path}`, bytes: f.bytes ?? [], fail: f.fail }));
  await page.evaluate(
    async ([files, more]) => {
      const list = [];
      for (const f of files) {
        list.push({ path: f.path, bytes: new Uint8Array(await (await fetch(f.url)).arrayBuffer()) });
      }
      window.__oxnoteFs.seed([...list, ...more]);
      document.getElementById("status").textContent = "";
    },
    [files, more],
  );
  const press = (await page.evaluate(() => matchMedia("(pointer: coarse)").matches))
    ? (selector) => page.tap(selector)
    : (selector) => page.click(selector);
  // in a narrow window it is under More
  if (await page.isVisible("#more")) {
    await press("#more");
    await press("#menu>button");
  } else await press("label:has(#pick-folder)");
  if (lose) await press("#ask .danger");
  await page.waitForFunction(
    () =>
      (/\d pages?, |trying again$/.test(document.getElementById("status").textContent) &&
        !window.oxnote.viewer().opening()),
    null,
    { timeout: 30000 },
  );
  await expandAll(page);
  await page.waitForFunction(() => window.oxnote.quiet(), null, { timeout: 30000 });
}

// the device id this browser writes as
const deviceOf = (page) => page.evaluate(() => JSON.parse(localStorage.getItem("oxnote-installation")).device);

// presses Save and returns what it wrote as {path relative to the picked folder: text}, then forgets it
async function saveAndRead(page) {
  await page.evaluate(() => (document.getElementById("status").textContent = ""));
  await page.click("#save");
  await page.waitForFunction(() => /^sav(ed \d+ files?|ing failed)/.test(document.getElementById("status").textContent));
  const status = await page.textContent("#status");
  check(status.startsWith("saved"), `save: ${status}`);
  return page.evaluate(() => {
    const out = {};
    for (const [p, bytes] of Object.entries(window.__oxnoteFs.written)) {
      out[p] = new TextDecoder().decode(bytes);
      delete window.__oxnoteFs.written[p];
    }
    return out;
  });
}

// a black square PNG made in the page, 64 x 64 unless told otherwise
async function blackPng(page, side = 64) {
  const bytes = await page.evaluate(async (side) => {
    const c = new OffscreenCanvas(side, side);
    const ctx = c.getContext("2d");
    ctx.fillRect(0, 0, side, side);
    return [...new Uint8Array(await (await c.convertToBlob({ type: "image/png" })).arrayBuffer())];
  }, side);
  return Buffer.from(bytes);
}

// drops a file on the canvas area as a user drags it from the desktop; returns the status line afterwards
async function dropFile(page, name, buffer) {
  const previousStatus = await page.textContent("#status");
  await page.evaluate(
    ([name, bytes]) => {
      const file = new File([new Uint8Array(bytes)], name);
      // Synthetic files lack the entry the viewer reads when a drop cannot insert an image.
      const entry = { isFile: true, name, file: (ok) => ok(file) };
      const drop = new Event("drop", { bubbles: true, cancelable: true });
      drop.dataTransfer = { types: ["Files"], files: [file], items: [{ webkitGetAsEntry: () => entry }] };
      document.getElementById("stage").dispatchEvent(drop);
    },
    [name, [...buffer]],
  );
  await page.waitForFunction(
    (previousStatus) => {
      const viewer = window.oxnote.viewer();
      return (
        document.getElementById("status").textContent !== previousStatus &&
        document.getElementById("busy").hidden &&
        !viewer.opening() &&
        window.oxnote.quiet()
      );
    },
    previousStatus,
    { timeout: 30000 },
  );
  return page.textContent("#status");
}

// a pen stroke across the canvas from a share (fx, fy) of it; the stage stays when another canvas takes over
async function penStroke(page, fx, fy) {
  const before = await page.evaluate(() => {
    const viewer = window.oxnote.viewer();
    return { opCount: viewer.op_count(), expectsStroke: viewer.editable() && !viewer.paused() };
  });
  await page.evaluate(() => window.oxnote.setTool("pen"));
  const box = await page.locator("#stage").boundingBox();
  const [x, y] = [box.x + box.width * fx, box.y + box.height * fy];
  await page.mouse.move(x, y);
  await page.mouse.down();
  for (let i = 1; i <= 12; i++) await page.mouse.move(x + i * 8, y + (i % 2) * 20);
  await page.mouse.up();
  await page.waitForFunction(() => new Promise((resolve) => requestAnimationFrame(() => resolve(true))), null, {
    timeout: 30000,
  });
  await page.waitForFunction(
    ({ opCount, expectsStroke }) => {
      const viewer = window.oxnote.viewer();
      return (!expectsStroke || viewer.op_count() > opCount) && window.oxnote.quiet();
    },
    before,
    { timeout: 30000 },
  );
}

const pageCount = (page) => page.evaluate(() => document.querySelectorAll("#tree .page").length);

// how many pixels two screenshots of one size show clearly different, by more than `over` of 255 levels
function changedPixels(page, a, b, over = 64) {
  return page.evaluate(
    async ([over, ...shots]) => {
      const [p, q] = await Promise.all(
        shots.map(async (png) => {
          const img = new Image();
          img.src = `data:image/png;base64,${png}`;
          await img.decode();
          const c = new OffscreenCanvas(img.width, img.height).getContext("2d");
          c.drawImage(img, 0, 0);
          return c.getImageData(0, 0, img.width, img.height).data;
        }),
      );
      let n = 0;
      for (let i = 0; i < p.length; i += 4) n += [0, 1, 2].some((k) => Math.abs(p[i + k] - q[i + k]) > over);
      return n;
    },
    [over, a.toString("base64"), b.toString("base64")],
  );
}

// share of canvas pixels (or of `clip`, page pixels) that are not white, from a screenshot (a WebGL canvas cannot be
// read back after present)
async function inked(page, clip) {
  const style = PAGE_ONLY;
  const shot = clip ? page.screenshot({ clip, style }) : page.locator("#canvas").screenshot({ style });
  const png = (await shot).toString("base64");
  return page.evaluate(async (png) => {
    const img = new Image();
    img.src = `data:image/png;base64,${png}`;
    await img.decode();
    const c = document.createElement("canvas");
    [c.width, c.height] = [img.width, img.height];
    const ctx = c.getContext("2d");
    ctx.drawImage(img, 0, 0);
    const d = ctx.getImageData(0, 0, c.width, c.height).data;
    let n = 0;
    for (let i = 0; i < d.length; i += 4) if (d[i] < 200 || d[i + 1] < 200 || d[i + 2] < 200) n++;
    return n / (d.length / 4);
  }, png);
}

// a fresh page of the viewer with the stubbed picker; page and console errors land in errors
async function start(browser, errors, query = "", initScripts = [], hasTouch = false) {
  const page = await browser.newPage({ viewport: { width: 1200, height: 800 }, hasTouch });
  await page.addInitScript({ path: path.join(__dirname, "fs-stub.js") });
  for (const fn of initScripts) await page.addInitScript(fn);
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
  // what the browser asks before edits are lost; a check may answer in another way
  page.asked = [];
  page.answer = (dialog) => dialog.accept();
  page.on("dialog", (dialog) => {
    page.asked.push(dialog.type());
    return page.answer(dialog);
  });
  // what the app asks itself is recorded, and answered by the check
  await page.addInitScript(() => {
    window.__questions = [];
    const show = HTMLDialogElement.prototype.showModal;
    HTMLDialogElement.prototype.showModal = function () {
      show.call(this);
      if (this.id === "ask") window.__questions.push(this.innerText);
    };
  });
  const beat = process.env.BEAT && !query.includes("beat=") ? `&beat=${process.env.BEAT}` : "";
  const gpu = query.includes("&webgpu") ? "" : "webgl";
  await page.goto(`http://127.0.0.1:${server.address().port}/web/index.html?${gpu}${beat}${query}`);
  await page.waitForFunction(() => /ready|no WebGPU/.test(document.getElementById("status").textContent), null, {
    timeout: 60000,
  });
  // the canvas moves over once the viewer is there
  if (beat === "&beat=worker") {
    await page.waitForFunction(() => window.oxnote?.presenter.stats().mode === "worker", null, { timeout: 60000 });
  }
  return page;
}

// share of the canvas that is blank when the browser paints, for each of `steps` window sizes: an observer added after
// the page's own runs once that has handled the new size, still before the paint
async function blankWhileResizing(page, steps) {
  await page.evaluate(() => {
    const canvas = document.getElementById("canvas");
    window.__blank = [];
    window.__sizes = new ResizeObserver(() => {
      const c = document.createElement("canvas");
      [c.width, c.height] = [64, 64];
      const ctx = c.getContext("2d");
      ctx.drawImage(canvas, 0, 0, 64, 64);
      const d = ctx.getImageData(0, 0, 64, 64).data;
      let blank = 0;
      for (let i = 3; i < d.length; i += 4) blank += d[i] < 255;
      window.__blank.push(blank / 4096);
    });
    window.__sizes.observe(document.getElementById("stage"));
  });
  // let the initial observe callback fire before the resize loop so Chromium cannot coalesce it with step 1
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  await page.evaluate(() => (window.__blank = []));
  const { width, height } = page.viewportSize();
  for (let i = 1; i <= steps; i++) {
    await page.setViewportSize({ width: width - i * 9, height: height - i * 5 });
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  }
  await page.setViewportSize({ width, height });
  return page.evaluate(() => (window.__sizes.disconnect(), window.__blank));
}

// ctrl + wheel at a share (fx, fy) of the canvas, as a user zooms
async function wheelZoom(page, fx, fy, deltaY) {
  const box = await page.locator("#canvas").boundingBox();
  await page.mouse.move(box.x + box.width * fx, box.y + box.height * fy);
  await page.keyboard.down("Control");
  await page.mouse.wheel(0, deltaY);
  await page.keyboard.up("Control");
}

// every page of the list has a row: a notebook opens with the branch of its first page expanded
const expandAll = (page) => page.evaluate(async () => (await import("./tree.js")).foldAll(false));

// waits until no zoom animation or fling moves the view
async function still(page) {
  await page.waitForFunction(() => !JSON.parse(window.oxnote.viewer().view_state()).animating, null, {
    polling: 20,
    timeout: 5000,
  });
}

// waits until no PDF tile is with the worker and the last replies are drawn
async function settle(page) {
  await page.waitForFunction(
    () => window.oxnote.tilesInFlight() === 0 && window.oxnote.quiet(),
    null,
    { timeout: 30000 },
  );
}

// zooms into the top PDF page of the test notebook (inserted at 700,40, right of the text) from the fitted view;
// its inked share then
async function zoomToPdf(page) {
  await page.click("#fit");
  await wheelZoom(page, 0.78, 0.2, -300);
  await still(page);
  await settle(page);
  return inked(page);
}

// the tip of a hovering pen or mouse (M18-3): drawn where it would do something, with the cursor hidden exactly then
async function hoverChecks(browser, errors) {
  const page = await start(browser, errors);
  await pickFolder(page, notebook);
  const box = await page.locator("#canvas").boundingBox();
  // an empty part of the page
  const [x, y] = [box.x + box.width * 0.45, box.y + box.height * 0.75];
  const clip = { x: x - 40, y: y - 40, width: 80, height: 80 };
  const cdp = await page.context().newCDPSession(page);
  const penAt = (type, x, y, pressed) =>
    cdp.send("Input.dispatchMouseEvent", {
      type,
      x,
      y,
      button: type === "mouseMoved" && !pressed ? "none" : "left",
      buttons: pressed ? 1 : 0,
      clickCount: 1,
      pointerType: "pen",
      force: pressed ? 0.5 : 0,
    });
  const shown = async () => {
    await page.waitForTimeout(100);
    return page.evaluate(() => [
      window.oxnote.viewer().previewing(),
      document.getElementById("stage").style.cursor,
    ]);
  };
  const is = async (previewing, cursor, what) => {
    let s = await shown();
    // a busy machine draws the next frame later
    for (let i = 0; i < 20 && (s[0] !== previewing || s[1] !== cursor); i++) s = await shown();
    check(s[0] === previewing && s[1] === cursor, `hover: ${what} (${s})`);
  };
  const tool = (t) => page.evaluate((t) => window.oxnote.setTool(t), t);

  // a software GPU may be too slow for the tip
  const pace = (on) => page.evaluate((on) => window.oxnote.viewer().pace_tip(on), on);
  await pace(false);
  await page.mouse.move(x, y);
  await tool("hand");
  await is(false, "grab", "the mouse with the hand shows no tip");
  const empty = await inked(page, clip);
  await tool("marker");
  await is(true, "none", "the tool chosen under a resting mouse shows its tip");
  const tip = await inked(page, clip);
  check(tip > empty + 0.005, `hover: the tip is drawn (${empty} -> ${tip})`);
  // chosen with the keyboard, the pointer rests over the page (M18-3)
  const look = async () => {
    await page.waitForTimeout(100);
    return (await page.screenshot({ clip, style: PAGE_ONLY })).toString("base64");
  };
  const looks = [await look()];
  for (const kind of ["color", "width"]) {
    await page.locator(`#pen-row .${kind}:not(.on)`).last().focus();
    await page.keyboard.press("Enter");
    looks.push(await look());
  }
  check(new Set(looks).size === 3, "hover: the resting tip takes a new colour and width at once");
  if (shots) await page.screenshot({ path: path.join(shots, "web-hover.png") });

  // a resting pointer asks for no frames, many moves for at most one per displayed frame
  const frames = (during) =>
    page.evaluate(async (during) => {
      const v = window.oxnote.viewer();
      const frame = v.frame.bind(v);
      let n = 0;
      v.frame = (...args) => (n++, frame(...args));
      const stage = document.getElementById("stage");
      const r = stage.getBoundingClientRect();
      let displayed = 0;
      for (let i = 0; i < 20; i++) {
        for (let k = 0; during === "move" && k < 5; k++) {
          const [clientX, clientY] = [r.left + 300 + i * 5 + k, r.top + 200];
          stage.dispatchEvent(new PointerEvent("pointermove", { pointerType: "pen", clientX, clientY, bubbles: true }));
        }
        await new Promise(requestAnimationFrame);
        displayed++;
      }
      delete v.frame;
      return [n, displayed];
    }, during);
  const [resting] = await frames("rest");
  check(resting === 0, `hover: a resting pointer draws no frame (${resting})`);
  const [moving, displayed] = await frames("move");
  check(moving > 0 && moving <= displayed, `hover: 100 moves in ${displayed} displayed frames draw ${moving}`);

  await page.mouse.move(x + 5, y);
  await is(true, "none", "the mouse shows it again");
  // frames that come late: the cursor, which never lags, takes over (M19-1)
  await pace(true);
  const late = await page.evaluate(() => {
    const v = window.oxnote.viewer();
    for (let i = 0; i < 3; i++) v.frame(performance.now(), 200);
    const during = v.previewing();
    v.pace_tip(false);
    v.frame(performance.now(), 0);
    return [during, v.previewing()];
  });
  check(late.join() === "false,true", `hover: late frames give the cursor back (${late})`);
  await page.keyboard.down("Control");
  await is(false, "crosshair", "Ctrl, which pans, hides it");
  await page.keyboard.up("Control");
  await page.mouse.move(x, y);
  await tool("text");
  await is(false, "text", "the text tool has a cursor of its own");
  await tool("eraser");
  await is(true, "none", "the eraser shows its size");
  await page.mouse.move(box.x + 50, box.y - 20);
  await is(false, "crosshair", "gone over the toolbar");

  await tool("pen");
  await page.mouse.move(x, y);
  await is(true, "none", "back over the page");
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await is(false, "crosshair", "gone when the window loses the focus");
  await page.mouse.move(x + 3, y);
  await is(false, "crosshair", "and stays away without it");
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));

  // the pen writes with the hand selected; a stroke hides the tip, lifting brings it back
  await tool("hand");
  await penAt("mouseMoved", x, y, false);
  await is(true, "none", "a pen shows its tip with the hand");
  await penAt("mousePressed", x, y, true);
  await is(false, "grab", "gone while the pen draws");
  await penAt("mouseMoved", x + 20, y, true);
  await is(false, "grab", "still gone");
  await penAt("mouseReleased", x + 20, y, false);
  await penAt("mouseMoved", x + 22, y, false);
  await is(true, "none", "back after the stroke");
  // the side of the pen decides
  const kinds = await page.evaluate(() => {
    const v = window.oxnote.viewer();
    const hover = v.hover.bind(v);
    const kinds = [];
    v.hover = (device, buttons, ...at) => (kinds.push(`${device} ${buttons}`), hover(device, buttons, ...at));
    const stage = document.getElementById("stage");
    const r = stage.getBoundingClientRect();
    const at = { clientX: r.left + 200, clientY: r.top + 200, bubbles: true };
    for (const init of [
      { pointerType: "pen", buttons: 0 },
      { pointerType: "pen", buttons: 32, pressure: 0 },
      { pointerType: "touch", buttons: 0 },
    ]) {
      stage.dispatchEvent(new PointerEvent("pointermove", { ...at, ...init }));
    }
    delete v.hover;
    return kinds;
  });
  check(kinds.join() === "1 0,1 32", `hover: the eraser end shows the eraser, touch nothing (${kinds})`);

  // the page stops drawing: the cursor comes back, whatever the frame on screen shows
  await is(true, "none", "the eraser end's tip");
  const lost = await page.evaluate(() => {
    const v = window.oxnote.viewer();
    v.previewing = () => false;
    window.dispatchEvent(new Event("oxnote-device-lost"));
    delete v.previewing;
    return document.getElementById("stage").style.cursor;
  });
  check(lost === "grab", `hover: a lost WebGPU device gives the cursor back at once (${lost})`);
  await penAt("mouseMoved", x + 30, y, false);
  await is(true, "none", "the pen's tip");
  const gone = await page.evaluate(() => {
    window.oxnote.presenter.surface().dispatchEvent(new Event("webglcontextlost"));
    return document.getElementById("stage").style.cursor;
  });
  check(gone === "grab", `hover: a lost context gives the cursor back (${gone})`);
  await page.waitForFunction(() => window.oxnote.presenter.stats().switches && window.oxnote.quiet(), null, { polling: 20 });
  await penAt("mouseMoved", x + 34, y, false);
  await is(true, "none", "the tip shows in the canvas that took its place");
  await page.close();
}

// a viewer that crashed outside a frame draws no more: the next move gives the cursor back (M18-3)
async function hoverCrashCheck(browser, pointerType) {
  const errors = [];
  const page = await start(browser, errors);
  await pickFolder(page, notebook);
  const cursor = (move) =>
    page.evaluate(
      async ([pointerType, move]) => {
        const stage = document.getElementById("stage");
        const r = stage.getBoundingClientRect();
        const at = { clientX: r.left + 300 + move, clientY: r.top + 300, bubbles: true };
        stage.dispatchEvent(new PointerEvent("pointermove", { pointerType, ...at }));
        await new Promise((done) => setTimeout(done, 100));
        return stage.style.cursor;
      },
      [pointerType, move],
    );
  await page.evaluate(() => {
    window.oxnote.viewer().pace_tip(false);
    window.oxnote.setTool("marker");
  });
  const before = await cursor(0);
  await page.evaluate(() => window.oxnote.viewer().free());
  const after = await cursor(5);
  check(
    before === "none" && after === "crosshair" && errors.length > 0,
    `hover: a crashed viewer gives the cursor back to the ${pointerType} (${before} -> ${after}, ${errors[0]})`,
  );
  await page.close();
}

// highlighter ink on a picture and on a PDF page (M18-4): what is drawn before the file is inserted is hidden by it, what
// is drawn after colours its white and leaves its black, through the clear, fade and tint passes on WebGL
async function markerOnFilesChecks(browser, errors) {
  for (const kind of ["picture", "PDF page"]) {
    const page = await start(browser, errors);
    await pickFolder(page, notebook);
    // blank space below the content
    await wheelZoom(page, 0.1, 0.9, -500);
    await still(page);
    await page.mouse.wheel(0, 4000);
    await page.mouse.wheel(-4000, 0);
    await page.waitForTimeout(500);
    await settle(page);
    const v = await page.evaluate(() => JSON.parse(window.oxnote.viewer().view_state()));
    const box = await page.locator("#canvas").boundingBox();
    // points from the top left of the view; an inserted file starts at (24, 24)
    const css = (x, y) => [box.x + (x * v.zoom * 4) / 3, box.y + (y * v.zoom * 4) / 3];
    await page.evaluate(() => window.oxnote.setTool("marker"));
    const mark = async (y) => {
      await page.mouse.move(...css(6, y));
      await page.mouse.down();
      for (let i = 1; i <= 20; i++) await page.mouse.move(...css(6 + i * 4, y + (i % 2)));
      await page.mouse.up();
      await page.waitForTimeout(200);
    };
    // the share of yellow pixels around a stroke at y, and the brightest channel of the darkest pixel
    const strip = async (x0, x1, y) => {
      const [[left, top], [right, bottom]] = [css(x0, y - 3), css(x1, y + 3)];
      const clip = { x: left, y: top, width: right - left, height: bottom - top };
      const shot = (await page.screenshot({ clip, style: PAGE_ONLY })).toString("base64");
      return page.evaluate(async (png) => {
        const img = new Image();
        img.src = `data:image/png;base64,${png}`;
        await img.decode();
        const c = new OffscreenCanvas(img.width, img.height).getContext("2d");
        c.drawImage(img, 0, 0);
        const d = c.getImageData(0, 0, img.width, img.height).data;
        let [yellow, dark] = [0, 255];
        for (let i = 0; i < d.length; i += 4) {
          yellow += d[i] > 230 && d[i + 1] > 210 && d[i + 2] < 200;
          dark = Math.min(dark, Math.max(d[i], d[i + 1], d[i + 2]));
        }
        return { yellow: yellow / (d.length / 4), dark };
      }, shot);
    };
    const [low, high] = [44, 66];
    await mark(low);
    const before = await strip(30, 80, low);
    check(before.yellow > 0.9, `highlighter ink on the blank page (${before.yellow.toFixed(2)} yellow)`);
    let file;
    if (kind === "picture") {
      const bytes = await page.evaluate(async () => {
        const c = new OffscreenCanvas(160, 100);
        const ctx = c.getContext("2d");
        ctx.fillStyle = "white";
        ctx.fillRect(0, 0, 160, 100);
        ctx.fillStyle = "black";
        for (let x = 20; x < 160; x += 20) ctx.fillRect(x, 0, 6, 100);
        return [...new Uint8Array(await (await c.convertToBlob({ type: "image/png" })).arrayBuffer())];
      });
      file = { name: "scan.png", mimeType: "image/png", buffer: Buffer.from(bytes) };
    } else {
      const buffer = fs.readFileSync(path.join(repo, "testdata/pdf/shapes.pdf"));
      file = { name: "shapes.pdf", mimeType: "application/pdf", buffer };
    }
    await page.setInputFiles("#insert-file", [file]);
    await page.waitForFunction(() => /^inserted/.test(document.getElementById("status").textContent));
    await settle(page);
    const [hidden, beside] = [await strip(30, 80, low), await strip(8, 20, low)];
    check(
      hidden.yellow === 0 && beside.yellow > 0.9,
      `a ${kind} hides the highlighter ink below it (${hidden.yellow.toFixed(2)} yellow, ${beside.yellow.toFixed(2)} beside it)`,
    );
    const plain = await strip(30, 80, high);
    await page.evaluate(() => window.oxnote.setTool("marker"));
    await mark(high);
    const [marked, below] = [await strip(30, 80, high), await strip(30, 80, low)];
    if (shots) await page.screenshot({ path: path.join(shots, `highlight-${kind.replace(" ", "-")}.png`) });
    check(
      plain.yellow === 0 && marked.yellow > 0.5 && marked.dark <= plain.dark + 5 && below.yellow === 0,
      `highlighter ink on a ${kind} shows and leaves its black (${marked.yellow.toFixed(2)} yellow, ` +
        `darkest pixel ${plain.dark} before, ${marked.dark} after)`,
    );
    await page.close();
  }
}

server.listen(0, async () => {
  // PW_CHANNEL=msedge or chrome runs an installed browser instead of Playwright's own (local runs)
  // the texts the checks look for are the English ones, whatever the machine speaks
  const args = ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--lang=en-US"];
  const browser = await chromium.launch({ channel: process.env.PW_CHANNEL, args });
  try {
    const errors = [];
    const only = process.env.ONLY;
    const around = ["shell", "pages", "overlays", "language", "layout"];
    for (const part of around.filter((name) => !only || only === name)) {
      await require(`./${part}.js`)({
        start: (touch = false) => start(browser, errors, "", [], touch), check, open, pickFolder, notebook, penStroke,
      });
    }
    if (around.includes(only)) {
      check(errors.length === 0, errors.join(" | ") || "no page errors");
      return;
    }
    for (const part of ["beat", "faults", "losses", "table"].filter((name) => !only || only === name)) {
      await require(`./${part}.js`)({
        browser,
        start,
        check,
        open,
        pickFolder,
        notebook,
        penStroke,
        inked,
        changedPixels,
        repo,
        setBeatRoute: (fn) => (beatRoute = fn),
      });
    }
    if (["beat", "faults", "losses", "table"].includes(only)) {
      check(errors.length === 0, errors.join(" | ") || "no page errors");
      return;
    }
    const files = notebookFiles(repo, notebook);
    const checks = only === "canvas" ? [] : tabChecks({ browser, start, penStroke, check, errors, files });
    const next = async () => {
      for (let run = checks.shift(); run; run = checks.shift()) await run();
    };
    await Promise.all([next(), next(), next(), next(), next()]);
    if (process.env.ONLY === "tabs") {
      check(errors.length === 0, `no page errors${errors.length ? `: ${errors.join(" | ")}` : ""}`);
      return;
    }
    const page = await start(browser, errors);
    for (const colorScheme of ["light", "dark", "light"]) {
      await page.emulateMedia({ colorScheme });
      await page.waitForFunction(
        (name) => document.querySelector('link[type="image/svg+xml"]').href.endsWith("/" + name),
        `pkg/favicon-${colorScheme}.svg`,
      );
      // Headless Chromium does not fetch tab icons on its own.
      const size = await page.evaluate(async () => {
        const icon = new Image();
        icon.src = document.querySelector('link[type="image/svg+xml"]').href;
        await icon.decode();
        return [icon.naturalWidth, icon.naturalHeight];
      });
      check(size.join("x") === "1024x1024", `${colorScheme} favicon decodes`);
    }
    const pngIcons = await page.evaluate(async () => {
      const links = document.querySelectorAll('link[rel="icon"][type="image/png"], link[rel="apple-touch-icon"]');
      return Promise.all(
        [...links].map(async ({ href }) => {
          const icon = new Image();
          icon.src = href;
          await icon.decode();
          return icon.naturalWidth;
        }),
      );
    });
    check(pngIcons.join() === "32,180", `PNG favicon and touch icon decode: ${pngIcons}`);
    const ready = await page.textContent("#status");
    check(ready.startsWith("ready"), `viewer starts: ${ready}`);
    const build = await page.textContent("#build");
    const buildRe = /^oxnote \d+\.\d+\.\d+ \((unknown|[0-9a-f]{9})(-dirty)?, \w+\)$/;
    check(buildRe.test(build), `the settings show the build: ${build}`);

    const png = await blackPng(page);
    check(await page.isDisabled("#insert-file"), "insert is disabled with no notebook");
    const noNotebook = await dropFile(page, "dot.png", png);
    check(
      !/inserted/.test(noNotebook) && (await pageCount(page)) === 0,
      `an image dropped on no notebook is not inserted: ${noNotebook}`,
    );

    // a fuzz crash input is refused with an error and the module keeps working for the next import
    await page.evaluate(async () => {
      const seed = "/fuzz/regressions/import_section/crash-b29550edcb6d4904e613cbf9d5073e57d2a29530";
      const buf = await (await fetch(seed)).arrayBuffer();
      await window.oxnote.open([{ path: "crash/crash.one", file: new File([buf], "crash.one") }]);
    });
    const crashStatus = await page.textContent("#status");
    check(
      /crash\.one/.test(crashStatus) && !/\d pages?, /.test(crashStatus),
      `a fuzz crash input shows an error: ${crashStatus}`,
    );

    await open(page, "testdata/onenote-rs/New Section Group");
    const status = await page.textContent("#status");
    check(/^3 pages/.test(status), `OneNote folder opens: ${status}`);
    const onenote = await inked(page);
    check(onenote > 0.0003, `first OneNote page is drawn (${(onenote * 100).toFixed(2)} % inked)`);
    check(await page.isDisabled("#insert-file"), "insert is disabled on a OneNote import");
    const readOnly = await dropFile(page, "dot.png", png);
    check(
      !/inserted/.test(readOnly) && (await pageCount(page)) === 3,
      `an image dropped on a OneNote import is not inserted: ${readOnly}`,
    );
    // read-only notebook: even with a drawing tool selected, left mouse drag pans
    await page.evaluate(() => window.oxnote.setTool("pen"));
    await wheelZoom(page, 0.5, 0.5, -300);
    await still(page);
    const ro0 = await page.evaluate(() => JSON.parse(window.oxnote.viewer().view_state()));
    const rob = await page.locator("#canvas").boundingBox();
    await page.mouse.move(rob.x + rob.width * 0.5, rob.y + rob.height * 0.5);
    await page.mouse.down();
    for (let i = 1; i <= 6; i++) {
      await page.mouse.move(rob.x + rob.width * 0.5 - i * 10, rob.y + rob.height * 0.5 - i * 10);
    }
    await page.mouse.up();
    const ro1 = await page.evaluate(() => JSON.parse(window.oxnote.viewer().view_state()));
    check(
      Math.abs(ro1.x - ro0.x) > 1 || Math.abs(ro1.y - ro0.y) > 1,
      `a read-only notebook pans on left drag (${ro0.x},${ro0.y} -> ${ro1.x},${ro1.y})`,
    );
    await page.evaluate(() => window.oxnote.setTool("hand"));

    await pickFolder(page, notebook);
    check(/\d pages?, /.test(await page.textContent("#status")), "notebook folder opens");
    const startZoom = await page.evaluate(() => window.oxnote.viewer().zoom());
    check(startZoom === 1, `a page opens at 100 % like OneNote, not fitted to the width (zoom ${startZoom})`);

    const blankShares = await blankWhileResizing(page, 8);
    check(
      blankShares.length >= 8 && Math.max(...blankShares) === 0,
      `the page stays drawn while the window is resized (blank shares ${blankShares.map((b) => b.toFixed(2)).join(" ")})`,
    );

    // PDF tiles come from the worker, and the PDF page looks as with inline tiles
    check((await page.evaluate(() => window.oxnote.pdfMode())) === "worker", "PDF tiles render in a worker");
    const workerShare = await zoomToPdf(page);
    const onMain = await page.evaluate(() => window.oxnote.viewer().tiles_rendered_inline());
    check(onMain === 0, `no PDF tile rendered on the main thread (${onMain})`);
    const fromWorker = await page.evaluate(() => window.oxnote.tilesFromWorker());
    check(fromWorker > 0, `the worker rendered ${fromWorker} PDF tiles`);
    const workerFetched = await page.evaluate(() => window.oxnote.assetsFetched());
    check(workerFetched > 0, `assets read when the page needed them, also the worker's PDF (${workerFetched})`);
    const inlinePage = await start(browser, errors, "&pdf=inline");
    await pickFolder(inlinePage, notebook);
    check((await inlinePage.evaluate(() => window.oxnote.pdfMode())) === "inline", "?pdf=inline renders inline");
    const inlineShare = await zoomToPdf(inlinePage);
    const inlineTiles = await inlinePage.evaluate(() => window.oxnote.viewer().tiles_rendered_inline());
    check(inlineTiles > 0, `inline mode renders PDF tiles on the main thread (${inlineTiles})`);
    const inlineFetched = await inlinePage.evaluate(() => window.oxnote.assetsFetched());
    check(inlineFetched > 0, `inline mode reads the PDF when its tiles are needed (${inlineFetched} assets read)`);
    const pct = (v) => (v * 100).toFixed(2);
    check(
      workerShare > inlineShare * 0.9,
      `PDF page from the worker as inline (${pct(workerShare)} vs ${pct(inlineShare)} % inked)`,
    );
    await inlinePage.close();
    await page.click("#fit");
    await page.waitForTimeout(500);
    const before = await inked(page);
    await page.evaluate(() => window.oxnote.setTool("pen"));
    const box = await page.locator("#canvas").boundingBox();
    const [x, y] = [box.x + box.width * 0.45, box.y + 120];
    await page.mouse.move(x, y);
    await page.mouse.down();
    for (let i = 1; i <= 24; i++) await page.mouse.move(x + i * 8, y + (i % 2) * 30);
    await page.mouse.up();
    await page.waitForTimeout(500);
    const after = await inked(page);
    check(after > before, `the stroke is drawn (${(before * 100).toFixed(2)} -> ${(after * 100).toFixed(2)} % inked)`);
    const changed = await page.evaluate(() => window.oxnote.viewer().changed_files());
    const logPath = /\/log\/[0-9a-f-]{36}\/\d+\.jsonl$/;
    check(changed.length === 1 && logPath.test(changed[0]), `edit is in this browser's log: ${changed}`);

    const written = await saveAndRead(page);
    const paths = Object.keys(written);
    const firstSegment = /^log\/[0-9a-f-]{36}\/00000000\.jsonl$/;
    check(paths.length === 1 && firstSegment.test(paths[0]), `save writes this browser's log: ${paths}`);
    const ops = written[paths[0]].trim().split("\n")
      .map((l) => JSON.parse(l)).flatMap((s) => [s, ...(s.more ?? [])]).map((s) => s.op).map((op) => op.type);
    check(ops.includes("add_strokes") || ops.includes("create_block"), `the saved log holds the stroke: ${ops}`);
    // the log's time is wall-clock ms (spec m2-store), not ms since the page loaded
    const times = written[paths[0]].trim().split("\n").map((l) => JSON.parse(l).time);
    const wall = (t) => t > Date.UTC(2020, 0, 1) && t < Date.now() + 86400000;
    check(times.every(wall), `the saved ops carry wall-clock times: ${times}`);
    check(await page.isDisabled("#save"), "save is disabled after saving");
    check((await page.evaluate(() => window.oxnote.viewer().changed_files())).length === 0, "nothing left to save");
    await pickFolder(page, notebook); // the stub folder now holds the saved log
    await page.click("#fit"); // the view the stroke was drawn in
    await page.waitForTimeout(500);
    const reopened = await inked(page);
    check(reopened >= after * 0.9, "the saved stroke is there after reopening the folder");
    const wroteAs = paths[0].split("/")[1];
    const reopenedAs = await page.evaluate(() => JSON.parse(window.oxnote.viewer().installation()).device);
    const kept = wroteAs === reopenedAs && wroteAs === (await deviceOf(page));
    check(kept, `reopening the folder keeps the device id: ${wroteAs} -> ${reopenedAs}`);
    check(reopened > before, `reopened page has more ink than before the stroke (${(reopened * 100).toFixed(2)} %)`);

    // Text tool: with a selected stroke on the page, typing, Backspace and Ctrl+Z edit the open text box, never the
    // selection or the stroke; Save right after typing takes what was typed
    const savedLines = written[paths[0]].trim().split("\n").length;
    const textAt = async (fx, fy) => {
      const b = await page.locator("#canvas").boundingBox();
      await page.mouse.click(b.x + b.width * fx, b.y + b.height * fy);
      await page.waitForTimeout(300);
    };
    const editingText = () => page.evaluate(() => window.oxnote.viewer().editing_text());
    // the status line can wrap and resize the canvas; ink is compared under the same one-line status
    const steadyInk = async () => {
      await page.evaluate(() => (document.getElementById("status").textContent = "text"));
      await page.waitForTimeout(300);
      return inked(page);
    };
    await page.click("#t-pen");
    const noStroke = await steadyInk();
    const [sx, sy] = [box.x + box.width * 0.4, box.y + box.height * 0.75];
    await page.mouse.move(sx, sy);
    await page.mouse.down();
    for (let i = 1; i <= 16; i++) await page.mouse.move(sx + i * 6, sy + (i % 2) * 20);
    await page.mouse.up();
    const stroked = await steadyInk();
    await page.click("#t-lasso");
    const loop = [
      [sx - 20, sy - 20],
      [sx + 120, sy - 20],
      [sx + 120, sy + 40],
      [sx - 20, sy + 40],
      [sx - 20, sy - 18],
    ];
    await page.mouse.move(...loop[0]);
    await page.mouse.down();
    for (const p of loop.slice(1)) await page.mouse.move(...p, { steps: 8 });
    await page.mouse.up();
    await page.waitForTimeout(300);
    await page.click("#t-text");
    const noText = await steadyInk();
    check(noText > stroked, "the lasso selects the new stroke (its frame is drawn)");
    await textAt(0.4, 0.45);
    check(await editingText(), "a click with the text tool opens a text box");
    check(await page.evaluate(() => document.activeElement?.id === "text-input"), "the text input has the focus");
    await page.keyboard.type("Hello web");
    await page.keyboard.press("Backspace");
    await page.keyboard.insertText("äö");
    await page.waitForTimeout(300);
    const typed = await steadyInk();
    check(typed > noText, `the typed text is drawn (${pct(noText)} -> ${pct(typed)} % inked)`);
    if (shots) await page.screenshot({ path: path.join(shots, "text.png") });
    const savedText = await saveAndRead(page);
    const textLogs = Object.keys(savedText).filter((p) => p.startsWith("log/"));
    check(textLogs.every((p) => p.split("/")[1] === wroteAs), `edits after reopening go to the same log: ${textLogs}`);
    const newLines = (savedText[paths[0]] ?? "").trim().split("\n").slice(savedLines);
    const textLine = newLines.find((l) => l.includes("Hello weäö"));
    const textOp = textLine && JSON.parse(textLine).op.type;
    check(
      textOp === "create_block" || textOp === "text_update",
      `save right after typing writes the text (${textOp}): ${newLines.map((l) => JSON.parse(l).op.type)}`,
    );
    const removed = newLines.filter((l) => /"type":"(remove|delete)/.test(l));
    check(removed.length === 0, `Backspace in the text box deleted no selected stroke (${removed.length} removals)`);
    check(!(await editingText()), "save closes the text box");
    await textAt(0.405, 0.455);
    check(await editingText(), "a click on the text opens its box again");
    await page.keyboard.press("Escape");
    check(!(await editingText()), "Escape closes the text box");
    await page.keyboard.press("Control+z");
    await page.waitForTimeout(500);
    const undone = await steadyInk();
    // the same state draws the same pixels: half the text's ink tells text from no text
    const textInk = typed - noText;
    const pct3 = (v) => (v * 100).toFixed(3);
    check(
      Math.abs(undone - noText) < textInk / 2,
      `Ctrl+Z after closing undoes the text (${pct3(typed)} -> ${pct3(undone)} vs ${pct3(noText)} % inked)`,
    );
    await textAt(0.4, 0.45);
    await page.keyboard.type("Hello again");
    check(await editingText(), "typing keeps the box open");
    const typedAgain = await steadyInk();
    check(typedAgain - noText > textInk / 2, `the second text is drawn (${pct3(typedAgain)} % inked)`);
    await page.keyboard.press("Control+z");
    await page.waitForTimeout(500);
    const undoneOpen = await steadyInk();
    check(!(await editingText()), "Ctrl+Z with the box open closes it");
    check(
      Math.abs(undoneOpen - noText) < textInk / 2 && noText - noStroke > textInk,
      `Ctrl+Z with the box open undoes the text, not the stroke (${pct3(undoneOpen)} vs ${pct3(noText)}, ` +
        `${pct3(noStroke)} without the stroke)`,
    );
    await page.click("#t-hand");

    // Insert...: a PDF and an image become assets plus ops in this browser's log; they land at the top left of the
    // view, so the view moves to blank space first, away from the text and the stroke (inserted files cover what is
    // under them): zoomed in, then scrolled as far down and left as the content allows
    check(!(await page.isDisabled("#insert-file")), "insert is enabled on a notebook folder");
    const pages = await pageCount(page);
    await wheelZoom(page, 0.1, 0.9, -500);
    await still(page);
    await page.mouse.wheel(0, 4000);
    await page.mouse.wheel(-4000, 0);
    await page.waitForTimeout(500);
    const blank = await inked(page);
    const pdf = fs.readFileSync(path.join(repo, "testdata/pdf/shapes.pdf"));
    await page.setInputFiles("#insert-file", [
      { name: "shapes.pdf", mimeType: "application/pdf", buffer: pdf },
      { name: "black.png", mimeType: "image/png", buffer: png },
    ]);
    await page.waitForFunction(() => /inserted black\.png/.test(document.getElementById("status").textContent));
    await settle(page);
    const assetPath = /\/assets\/[0-9a-f]{2}\/[0-9a-f]{64}$/;
    const pending = await page.evaluate(() => window.oxnote.viewer().changed_files());
    check(
      pending.length === 3 &&
        pending.filter((p) => assetPath.test(p)).length === 2 &&
        pending.some((p) => logPath.test(p)),
      `inserting writes two assets and the log: ${pending}`,
    );
    const inserted = await inked(page);
    if (shots) await page.screenshot({ path: path.join(shots, "insert.png") });
    const pct2 = (v) => (v * 100).toFixed(2);
    check(inserted > blank + 0.001, `the inserted files are drawn (${pct2(blank)} -> ${pct2(inserted)} % inked)`);
    const savedInsert = Object.keys(await saveAndRead(page));
    check(
      savedInsert.length === 3 && savedInsert.filter((p) => /^assets\//.test(p)).length === 2,
      `save writes the inserted assets and the log: ${savedInsert}`,
    );

    // ink on the inserted PDF page goes to its annotation layer, anchored to the page: the first stroke creates the
    // layer (the page is prepared again), the second is added to the canvas directly and must be drawn where it was
    // written, not at the layer's stored (page-relative) position
    const onPdf = [];
    for (const fy of [0.55, 0.7]) {
      await penStroke(page, 0.3, fy);
      onPdf.push(await inked(page));
    }
    if (shots) await page.screenshot({ path: path.join(shots, "pdf-ink.png") });
    await page.click("#t-hand");
    check(
      onPdf[0] > inserted + 0.0001 && onPdf[1] > onPdf[0] + 0.0001,
      `strokes on the PDF page are drawn where they are written (${pct2(inserted)} -> ${onPdf.map(pct2).join(" -> ")} % inked)`,
    );

    // an image dropped on an editable notebook is inserted, the notebook stays open
    // another image than the inserted one, so its asset is new
    const dropStatus = await dropFile(page, "dot.png", await blackPng(page, 32));
    const afterDrop = await page.evaluate(() => window.oxnote.viewer().changed_files());
    check(
      dropStatus === "inserted dot.png" && (await pageCount(page)) === pages,
      `a dropped image is inserted into the open notebook: ${dropStatus}`,
    );
    check(afterDrop.filter((p) => assetPath.test(p)).length === 1, `the dropped image is one more asset: ${afterDrop}`);
    await page.click("#fit");

    // zooming fast floods the worker: tiles in flight stay capped, the page keeps answering, the PDF is drawn after
    await zoomToPdf(page);
    // sample synchronously at every worker tile dispatch so a fast worker or slow IPC cannot miss the peak (and any
    // momentary overshoot above the cap is caught too)
    await page.evaluate(() => {
      const orig = Worker.prototype.postMessage;
      window.__tilePeak = 0;
      window.__restorePostMessage = () => {
        Worker.prototype.postMessage = orig;
      };
      Worker.prototype.postMessage = function (msg, ...rest) {
        if (msg && msg.type === "render") {
          window.__tilePeak = Math.max(window.__tilePeak, window.oxnote.tilesInFlight());
        }
        return orig.call(this, msg, ...rest);
      };
    });
    let most = 0;
    try {
      for (let i = 0; i < 12; i++) {
        await wheelZoom(page, 0.3 + 0.04 * i, 0.5, i % 2 ? 100 : -220);
        // let the zoom animation advance and a frame queue tiles for the new scale
        await page.waitForTimeout(40);
      }
      await still(page);
      most = await page.evaluate(() => Math.max(window.__tilePeak, window.oxnote.tilesInFlight()));
    } finally {
      await page.evaluate(() => {
        window.__restorePostMessage?.();
        delete window.__restorePostMessage;
        delete window.__tilePeak;
      });
    }
    check(most > 0 && most <= 8, `PDF tiles in flight stay capped while zooming (at most ${most})`);
    const t0 = Date.now();
    await page.evaluate(() => window.oxnote.viewer().zoom());
    const answer = Date.now() - t0;
    check(answer < 1000, `the page answers while the worker renders (${answer} ms)`);
    await settle(page);
    await page.click("#fit");
    const zoomed = await zoomToPdf(page);
    check(zoomed > 0.001, `the zoomed PDF page ends up drawn (${(zoomed * 100).toFixed(2)} % inked)`);

    // another notebook opens while tiles are pending: their replies are ignored, the new page looks as before
    await open(page, "testdata/onenote-rs/New Section Group", true);
    const dropped = await page.evaluate(() => window.oxnote.ticketsDropped());
    check(dropped > 0, `tiles were pending when the next notebook opened (${dropped})`);
    const switched = await inked(page);
    check(
      Math.abs(switched - onenote) <= onenote * 0.1,
      `stale PDF tiles stay off the next notebook (${(switched * 100).toFixed(2)} vs ${(onenote * 100).toFixed(2)} %)`,
    );

    if (shots) await page.screenshot({ path: path.join(shots, "smoke.png") });

    // Save writes only into the folder the open notebook was picked from: a notebook opened another way (here a copy
    // under another name, as dropped) has no save folder, even right after a folder was picked
    await pickFolder(page, notebook);
    const folderName = path.basename(notebook);
    await open(page, notebook, false, "Copy.oxnote");
    // what the opens before it saved
    await page.evaluate(() => {
      for (const p of Object.keys(window.__oxnoteFs.written)) delete window.__oxnoteFs.written[p];
    });
    await penStroke(page, 0.5, 0.3);
    const copyChanged = await page.evaluate(() => window.oxnote.viewer().changed_files());
    const copyOk = copyChanged.length === 1 && copyChanged[0].startsWith("Copy.oxnote/");
    check(copyOk, `the copy has an edit: ${copyChanged}`);
    check(await page.isDisabled("#save"), "a notebook opened without the folder picker has nowhere to save");
    await page.keyboard.press("Control+s");
    await page.waitForTimeout(300);
    const strayWrites = await page.evaluate(() => Object.keys(window.__oxnoteFs.written));
    check(strayWrites.length === 0, `Ctrl+S writes nothing for it: ${strayWrites}`);

    // a picked folder that does not open leaves the open notebook and its save folder as they were
    await pickFolder(page, notebook, { lose: true });
    const savedBefore = await page.evaluate(
      (name) => window.__oxnoteFs.files(name).filter((f) => /\/log\//.test(f.path)).length,
      folderName,
    );
    await penStroke(page, 0.5, 0.3);
    await page.evaluate(() => {
      window.__oxnoteFs.reset();
      window.__oxnoteFs.seed([{ path: "Empty/readme.txt", bytes: new TextEncoder().encode("no notebook") }]);
      document.getElementById("status").textContent = "";
    });
    await page.click("label:has(#pick-folder)");
    await page.waitForFunction(() => {
      const s = document.getElementById("status").textContent;
      return (
        s &&
        !/^reading/.test(s) &&
        !/\d pages?, /.test(s) &&
        !window.oxnote.viewer().opening() &&
        document.getElementById("save").disabled
      );
    }, null, { timeout: 30000 });
    const notOpened = await page.textContent("#status");
    check(!/\d pages?, /.test(notOpened), `a folder without a notebook does not open: ${notOpened}`);
    check(await page.isDisabled("#save"), "the notebook still open was saved");
    await penStroke(page, 0.5, 0.4);
    check(!(await page.isDisabled("#save")), "and can still be saved");

    // edits made while Save writes stay unsaved and are written by the next Save
    await page.evaluate(() => {
      window.__oxnoteFs.hold = new Promise((ok) => (window.__letWrite = ok));
    });
    await page.click("#save");
    await penStroke(page, 0.5, 0.6);
    const during = await page.textContent("#status");
    check(!/^saved/.test(during), `the stroke was drawn while saving (${during})`);
    await page.evaluate(() => window.__letWrite());
    await page.waitForFunction(() => /^sav(ed|ing failed)/.test(document.getElementById("status").textContent));
    await page.evaluate(() => (window.__oxnoteFs.hold = null));
    const firstSave = await page.evaluate(() => {
      const out = {};
      for (const [p, bytes] of Object.entries(window.__oxnoteFs.written)) {
        out[p] = new TextDecoder().decode(bytes);
        delete window.__oxnoteFs.written[p];
      }
      return out;
    });
    const intoEmpty = await page.evaluate(() => window.__oxnoteFs.files("Empty").map((f) => f.path));
    check(intoEmpty.length === 1, `nothing is written into the folder that did not open: ${intoEmpty}`);
    const logs = await page.evaluate(
      (name) => window.__oxnoteFs.files(name).filter((f) => /\/log\//.test(f.path)).length,
      folderName,
    );
    check(Object.keys(firstSave).length === 1 && logs >= savedBefore, `Save wrote into the notebook's folder`);
    const left = await page.evaluate(() => window.oxnote.viewer().changed_files());
    check(left.length === 1 && logPath.test(left[0]), `the stroke drawn while saving is still to save: ${left}`);
    check(!(await page.isDisabled("#save")), "save stays enabled for it");
    const firstLog = Object.values(firstSave)[0] ?? "";
    const secondSave = await saveAndRead(page);
    const secondLog = secondSave[Object.keys(firstSave)[0]] ?? "";
    check(
      secondLog.startsWith(firstLog) && secondLog.length > firstLog.length,
      `the next Save writes it (${firstLog.length} -> ${secondLog.length} bytes)`,
    );

    // another folder picked while Save writes: the save ends first, nothing of the first notebook lands in the second
    const twoFiles = await dropFile(page, "late.png", await blackPng(page, 40));
    const pendingTwo = await page.evaluate(() => window.oxnote.viewer().changed_files());
    check(pendingTwo.length === 2, `an inserted image leaves two files to save (${twoFiles}): ${pendingTwo}`);
    await page.evaluate(() => (window.__oxnoteFs.delayMs = 1000));
    await page.click("#save");
    const otherFiles = walk(path.join(repo, notebook)).map((f) => ({
      url: `/${rel(repo, f)}`,
      path: `Other.oxnote/${rel(path.join(repo, notebook), f)}`,
    }));
    const otherBefore = await page.evaluate(async (files) => {
      const list = [];
      for (const f of files) {
        list.push({ path: f.path, bytes: new Uint8Array(await (await fetch(f.url)).arrayBuffer()) });
      }
      window.__oxnoteFs.reset();
      window.__oxnoteFs.seed(list);
      document.getElementById("status").textContent = "";
      return window.__oxnoteFs.files("Other.oxnote").map((f) => `${f.path}:${f.bytes.length}`);
    }, otherFiles);
    await page.click("label:has(#pick-folder)");
    await page.waitForFunction(() => /\d pages?, /.test(document.getElementById("status").textContent), null, {
      timeout: 30000,
    });
    await page.evaluate(() => (window.__oxnoteFs.delayMs = 0));
    const otherAfter = await page.evaluate(() =>
      window.__oxnoteFs.files("Other.oxnote").map((f) => `${f.path}:${f.bytes.length}`),
    );
    check(
      JSON.stringify(otherAfter) === JSON.stringify(otherBefore),
      `the folder picked during the save is untouched (${otherBefore.length} -> ${otherAfter.length} files)`,
    );
    const lateWrites = await page.evaluate(() =>
      Object.entries(window.__oxnoteFs.written).map(([p, b]) => `${p}:${b.length}`),
    );
    check(
      lateWrites.length === 2 && lateWrites.every((w) => /^(assets|log)\/.*:[1-9]/.test(w)),
      `both files were written, into the first folder: ${lateWrites}`,
    );
    const otherChanged = await page.evaluate(() => window.oxnote.viewer().changed_files());
    check(otherChanged.length === 0, `the new notebook has nothing marked or pending: ${otherChanged}`);
    await page.evaluate(() => {
      for (const p of Object.keys(window.__oxnoteFs.written)) delete window.__oxnoteFs.written[p];
    });

    const nbDir = path.join(repo, notebook);
    const nbFiles = walk(nbDir).map((f) => rel(nbDir, f));

    // page backgrounds (M9-2): another device's log gives every page a red 1 cm grid; the shared canvas draws it on the
    // web too, lines one spacing apart
    const pageIds = nbFiles
      .filter((p) => p.endsWith(".jsonl"))
      .flatMap((p) => fs.readFileSync(path.join(nbDir, p), "utf8").split("\n"))
      .filter((l) => l.includes('"create_page"'))
      .map((l) => JSON.parse(l).op.id);
    const red = { r: 255, g: 0, b: 0, a: 255 };
    const grid = { horizontal: { spacing: 28.3464, color: red }, vertical: { spacing: 28.3464, color: red } };
    const gridLog = pageIds
      .map((id, i) =>
        JSON.stringify({
          seq: i + 1,
          clock: 1000000 + i,
          time: 0,
          op: { type: "set_page_background", page: id, background: { lines: grid } },
        }),
      )
      .map((l) => `${l}\n`)
      .join("");
    const gridPage = await start(browser, errors);
    await pickFolder(gridPage, notebook, {
      extra: [{ path: "log/00000000-0000-4000-8000-0000000000bb/00000000.jsonl", bytes: [...Buffer.from(gridLog)] }],
    });
    const gridShot = (await gridPage.locator("#canvas").screenshot({ style: PAGE_ONLY })).toString("base64");
    const gridLines = await gridPage.evaluate(async (png) => {
      const img = new Image();
      img.src = `data:image/png;base64,${png}`;
      await img.decode();
      const c = document.createElement("canvas");
      [c.width, c.height] = [img.width, img.height];
      const ctx = c.getContext("2d");
      ctx.drawImage(img, 0, 0);
      const d = ctx.getImageData(0, 0, c.width, c.height).data;
      const red = (x, y) => {
        const i = (y * c.width + x) * 4;
        return d[i] > 200 && d[i + 1] < 80 && d[i + 2] < 80;
      };
      // columns red over more than half the height and rows red over more than half the width: the grid lines
      const count = (m, f) => [...Array(m).keys()].filter(f).length;
      const along = (n, m, at) => [...Array(n).keys()].filter((i) => count(m, (j) => at(i, j)) > m / 2);
      return {
        cols: along(c.width, c.height, (x, y) => red(x, y)),
        rows: along(c.height, c.width, (y, x) => red(x, y)),
      };
    }, gridShot);
    const gridZoom = await gridPage.evaluate(() => window.oxnote.viewer().zoom());
    const spacing = 28.3464 * gridZoom * (96 / 72);
    for (const [what, lines] of Object.entries(gridLines)) {
      const gaps = lines.slice(1).map((x, i) => x - lines[i]);
      const regular = gaps.filter((g) => Math.abs(g - spacing) <= 1.5).length;
      check(
        lines.length >= 3 && regular >= gaps.length - 2 && gaps.every((g) => g > 1),
        `a page with a grid background draws 1 px lines ${spacing.toFixed(2)} px apart: ${what} ${lines}`,
      );
    }
    if (shots) await gridPage.screenshot({ path: path.join(shots, "grid.png") });
    await gridPage.close();

    // sync status: a copy of the notebook with its image left out, a cloud placeholder for the next segment of its log
    // and another device's log that cannot be read
    const image = nbFiles.find(
      (p) => p.startsWith("assets/") && !fs.readFileSync(path.join(nbDir, p)).subarray(0, 4).equals(Buffer.from("%PDF")),
    );
    const nbDevice = nbFiles.find((p) => p.startsWith("log/")).split("/")[1];
    const otherLog = "log/00000000-0000-4000-8000-0000000000ff/00000000.jsonl";
    const syncPage = await start(browser, errors);
    await pickFolder(syncPage, notebook, {
      leaveOut: [image],
      extra: [
        { path: `log/${nbDevice}/.00000001.jsonl.icloud` },
        { path: otherLog, bytes: [123], fail: "not downloaded yet" },
      ],
    });
    const syncOpened = await syncPage.textContent("#status");
    check(/^\d+ pages?, /.test(syncOpened), `a notebook with sync problems opens: ${syncOpened}`);
    const syncLabel = await syncPage.getAttribute("#sync-button", "aria-label");
    check(syncLabel === "Sync: Some files cannot be read", `the Sync button shows the state: ${syncLabel}`);
    check(await syncPage.isHidden("#sync"), "the sync panel starts closed");
    await syncPage.click("#sync-button");
    await syncPage.waitForSelector("#menu");
    await syncPage.locator("#menu button").last().click();
    check(await syncPage.isVisible("#sync"), "Show details opens the panel");
    const problems = await syncPage.$$eval("#sync-lines .problem", (els) => els.map((e) => e.textContent));
    const listed = [image, `log/${nbDevice}/00000001.jsonl`, otherLog].every((p) => problems.some((t) => t.includes(p)));
    check(problems.length === 3 && listed, `the panel lists the three paths: ${problems.join(" | ")}`);
    const warnColor = await syncPage.$eval("#sync-lines .problem", (e) => getComputedStyle(e).color);
    const okColor = await syncPage.$eval("#sync-lines .ok", (e) => getComputedStyle(e).color);
    check(warnColor !== okColor, `problem lines have a warning color (${warnColor}, others ${okColor})`);
    await syncPage.click("#sync-button");
    check(await syncPage.isHidden("#sync"), "the Sync button closes the panel");
    await syncPage.close();

    // this browser's own log cannot be read: edits are refused before they start
    const pausedPage = await start(browser, errors);
    // the first notebook that can be saved gives this browser its id
    await pickFolder(pausedPage, notebook);
    const me = await deviceOf(pausedPage);
    await pickFolder(pausedPage, notebook, {
      extra: [{ path: `log/${me}/00000000.jsonl`, bytes: [123], fail: "not downloaded yet" }],
    });
    const refusal = "this device's log cannot be read right now, edits are paused until it can";
    const pausedLabel = await pausedPage.getAttribute("#sync-button", "aria-label");
    check(pausedLabel === "Sync: Editing is paused", `paused edits show the paused state: ${pausedLabel}`);
    // the panel narrows the canvas: open it first, then close it, so the refusal is what opens it again
    await pausedPage.click("#sync-button");
    await pausedPage.waitForSelector("#menu");
    await pausedPage.locator("#menu button").last().click();
    await pausedPage.waitForTimeout(500);
    const pausedBefore = await inked(pausedPage);
    await pausedPage.click("#sync-button");
    await penStroke(pausedPage, 0.3, 0.6);
    await pausedPage.waitForTimeout(500);
    const pausedStatus = await pausedPage.textContent("#status");
    check(pausedStatus === refusal, `a pen stroke is refused at pointer-down: ${pausedStatus}`);
    const pausedAfter = await inked(pausedPage);
    check(Math.abs(pausedAfter - pausedBefore) < 1e-6, `no ink is drawn (${pausedBefore} -> ${pausedAfter})`);
    check(await pausedPage.isVisible("#sync"), "the refusal opens the sync panel");
    const pausedLines = await pausedPage.$$eval("#sync-lines .problem", (els) => els.map((e) => e.textContent));
    check(
      pausedLines.includes("edits paused: this device's log cannot be read"),
      `the panel says edits are paused: ${pausedLines.join(" | ")}`,
    );
    const pausedTries = [];
    for (const tool of ["eraser", "lasso", "text"]) {
      await pausedPage.evaluate((tool) => {
        window.oxnote.setTool(tool);
        document.getElementById("status").textContent = "";
      }, tool);
      const box = await pausedPage.locator("#canvas").boundingBox();
      // text that is there can be selected all the same, so beside it
      const at = await pausedPage.evaluate(({ x, y, width, height }) => {
        for (let fy = 0.05; fy < 0.95; fy += 0.05) {
          for (let fx = 0.4; fx < 0.95; fx += 0.05) {
            const [px, py] = [width * fx, height * fy];
            const free = document.elementFromPoint(x + px, y + py)?.closest("#stage");
            if (free && !window.oxnote.viewer().selects_at(px * devicePixelRatio, py * devicePixelRatio)) return [px, py];
          }
        }
        throw Error("text everywhere");
      }, box);
      await pausedPage.mouse.click(box.x + at[0], box.y + at[1]);
      pausedTries.push([tool, await pausedPage.textContent("#status")]);
    }
    for (const [label, action] of [
      ["insert", async () => dropFile(pausedPage, "dot.png", png)],
    ]) {
      await pausedPage.evaluate(() => (document.getElementById("status").textContent = ""));
      await action();
      await pausedPage.waitForTimeout(200);
      pausedTries.push([label, await pausedPage.textContent("#status")]);
    }
    const notRefused = pausedTries.filter(([, s]) => s !== refusal);
    check(notRefused.length === 0, `eraser, lasso, text and insert are refused: ${notRefused.join(" | ")}`);
    const off = await pausedPage.isDisabled("#undo") && await pausedPage.isDisabled("#redo");
    check(off, "undo and redo are off, as nothing was changed");
    const editing = await pausedPage.evaluate(() => window.oxnote.viewer().editing_text());
    check(!editing, "no text box opens while edits are paused");
    const pausedChanged = await pausedPage.evaluate(() => window.oxnote.viewer().changed_files());
    check(pausedChanged.length === 0, `nothing is left to save: ${pausedChanged}`);
    await pausedPage.close();

    // a second pointer (the mouse, a palm) during a pen stroke neither adds to the stroke nor ends it
    const multi = await start(browser, errors);
    await pickFolder(multi, notebook);
    await multi.evaluate(() => {
      window.oxnote.setTool("pen");
      const v = window.oxnote.viewer();
      window.__calls = [];
      window.__mouseMoves = 0;
      document.getElementById("stage").addEventListener("pointermove", (e) => {
        if (e.pointerType === "mouse") window.__mouseMoves++;
      });
      for (const name of ["pointer_down", "pointer_moves", "pointer_up"]) {
        const f = v[name].bind(v);
        v[name] = (...a) => {
          const at = { pointer_down: () => [a[2]], pointer_moves: () => window.oxnote.movesX(a[0]) }[name]?.() ?? [0];
          window.__calls.push(...at.map((x) => [name, x]));
          return f(...a);
        };
      }
    });
    const cdp = await multi.context().newCDPSession(multi);
    const mb = await multi.locator("#canvas").boundingBox();
    const dpr = await multi.evaluate(() => window.devicePixelRatio || 1);
    // 8 ms apart whatever the machine does: a pen that rests for half a second gives way to a mouse
    let at = Date.now() / 1000;
    const input = (type, x, y, pointerType, pressed) =>
      cdp.send("Input.dispatchMouseEvent", {
        type,
        timestamp: (at += 0.008),
        x,
        y,
        button: pressed || type !== "mouseMoved" ? "left" : "none",
        buttons: pressed ? 1 : 0,
        clickCount: 1,
        pointerType,
        force: pointerType === "pen" ? 0.5 : 0,
      });
    const [px, py, farX] = [mb.x + mb.width * 0.3, mb.y + mb.height * 0.5, mb.x + mb.width * 0.9];
    await input("mousePressed", px, py, "pen", true);
    for (let i = 1; i <= 20; i++) {
      await input("mouseMoved", px + i * 8, py + (i % 2) * 10, "pen", true);
      if (i % 4 === 0) await input("mouseMoved", farX, py - 100 + i, "mouse", false);
      if (i === 10) {
        await input("mousePressed", farX, py - 50, "mouse", true);
        await input("mouseReleased", farX, py - 50, "mouse", false);
      }
    }
    await input("mouseReleased", px + 168, py, "pen", false);
    await multi.waitForTimeout(300);
    const calls = await multi.evaluate(() => window.__calls);
    const mouseMoves = await multi.evaluate(() => window.__mouseMoves);
    const count = (n) => calls.filter((c) => c[0] === n).length;
    const stray = calls.filter((c) => c[0] === "pointer_moves" && c[1] > mb.width * 0.7 * dpr);
    check(mouseMoves > 0, `the mouse moved over the page during the pen stroke (${mouseMoves} events)`);
    const [downs, ups] = [count("pointer_down"), count("pointer_up")];
    check(downs === 1 && ups === 1, `one stroke, ended once (${downs} down, ${ups} up)`);
    check(calls.at(-1)?.[0] === "pointer_up", "the stroke ends with the pen's up, not the mouse's");
    check(stray.length === 0, `no mouse point in the pen stroke (${stray.length} of ${count("pointer_moves")})`);
    await multi.close();

    await hoverChecks(browser, errors);
    await markerOnFilesChecks(browser, errors);
    for (const pointerType of ["mouse", "pen"]) await hoverCrashCheck(browser, pointerType);

    // hold to snap (M18-1): a pen or finger held still sends nothing, and the page notices by itself. A crooked box
    // becomes a clean one while still held, lifting stores what was shown, undo gives the ink back, moving on keeps it
    const hold = await start(browser, errors);
    await pickFolder(hold, notebook);
    await hold.evaluate(() => window.oxnote.setTool("pen"));
    const hc = await hold.context().newCDPSession(hold);
    const hb = await hold.locator("#canvas").boundingBox();
    const [hx, hy] = [hb.x + hb.width * 0.45, hb.y + hb.height * 0.45];
    const holdInput = (kind, type, x, y) =>
      kind === "pen"
        ? hc.send("Input.dispatchMouseEvent", {
            type: { down: "mousePressed", move: "mouseMoved", up: "mouseReleased" }[type],
            x,
            y,
            button: "left",
            buttons: type === "up" ? 0 : 1,
            clickCount: 1,
            pointerType: "pen",
            force: 0.5,
          })
        : hc.send("Input.dispatchTouchEvent", {
            type: { down: "touchStart", move: "touchMove", up: "touchEnd" }[type],
            touchPoints: type === "up" ? [] : [{ x, y }],
          });
    const crookedBox = async (kind) => {
      const corners = [[0, 0], [150, 3], [148, 100], [1, 98], [0, 2]];
      await holdInput(kind, "down", hx, hy);
      for (let i = 1; i < corners.length; i++) {
        const [[x0, y0], [x1, y1]] = [corners[i - 1], corners[i]];
        for (let k = 1; k <= 15; k++) {
          await holdInput(kind, "move", hx + x0 + ((x1 - x0) * k) / 15, hy + y0 + ((y1 - y0) * k) / 15);
        }
      }
    };
    const holdShot = () => hold.locator("#canvas").screenshot({ style: PAGE_ONLY });
    // size of the newest stroke's points as this browser's log has them last
    const pointsSize = async () => {
      const log = Object.values(await saveAndRead(hold)).join("\n");
      const found = {};
      const visit = (v) => {
        if (!v || typeof v !== "object") return;
        if (v.id && v.tool && v.points) found[v.id] = v.points;
        Object.values(v).forEach(visit);
      };
      for (const line of log.split("\n").filter(Boolean)) visit(JSON.parse(line));
      return JSON.stringify(Object.values(found).at(-1)).length;
    };
    for (const kind of ["touch", "pen"]) {
      const before = await holdShot();
      await crookedBox(kind);
      const snapped = () => hold.evaluate(() => window.oxnote.viewer().snapped());
      await hold.waitForFunction(() => window.oxnote.viewer().snapped(), null, { timeout: 5000 }).catch(() => {});
      check(await snapped(), `${kind}: a stroke held still snaps without another event`);
      await hold.waitForTimeout(400);
      check(await snapped(), `${kind}: a long press does not end the stroke`);
      const preview = await holdShot();
      if (shots) fs.writeFileSync(path.join(shots, `web-hold-${kind}.png`), preview);
      await holdInput(kind, "up", hx, hy + 2);
      await hold.waitForTimeout(200);
      // stored points are rounded to 1/256 pt: up to 0.003 px, which is 4 levels on a dark edge pixel (sRGB)
      const off = await changedPixels(hold, await holdShot(), preview, 4);
      check(off === 0, `${kind}: the stored shape looks like its preview (${off} pixels differ)`);
      const shape = await pointsSize();
      await hold.click("#undo");
      await hold.waitForTimeout(200);
      check(!(await holdShot()).equals(preview), `${kind}: undo changes the shape`);
      const ink = await pointsSize();
      check(shape < ink, `${kind}: undo gives the ink back (${shape} -> ${ink})`);
      await hold.click("#undo");
      await hold.waitForTimeout(200);
      check((await holdShot()).equals(before), `${kind}: the second undo removes it`);

      // the page stalled and its hold timer ran before the lift that was waiting, whose time says it never rested
      await crookedBox(kind);
      // moves wait for a frame: without them the box is not whole
      await hold.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
      const stalled = hold.evaluate(() => {
        const until = performance.now() + 900;
        while (performance.now() < until);
        window.oxnote.viewer().hold();
        return window.oxnote.viewer().snapped();
      });
      await hold.waitForTimeout(100);
      const lift = holdInput(kind, "up", hx, hy + 2);
      check(await stalled, `${kind}: the timer took the stall for a rest`);
      await lift;
      await hold.waitForTimeout(200);
      const drawn = await pointsSize();
      check(drawn > shape * 2, `${kind}: never rested, stored as drawn (${drawn}, a shape has ${shape})`);
      await hold.click("#undo");
      await hold.waitForTimeout(200);
      check((await holdShot()).equals(before), `${kind}: one undo removes it`);
    }
    // M18-7: undo while the pen draws takes back the stroke before, not the one under the pen
    {
      const line = async (y, steps, lift) => {
        await holdInput("pen", "down", hx, hy + y);
        for (let i = 1; i <= steps; i++) await holdInput("pen", "move", hx + i * 15, hy + y);
        if (lift) await holdInput("pen", "up", hx + steps * 15, hy + y);
      };
      const afterHold = async () => (await hold.waitForTimeout(200), holdShot());
      await line(60, 10, true);
      const alone = await afterHold();
      await hold.click("#undo");
      await line(20, 10, true);
      await line(60, 5, false);
      await hold.keyboard.press("Control+z");
      for (let i = 6; i <= 10; i++) await holdInput("pen", "move", hx + i * 15, hy + 60);
      await holdInput("pen", "up", hx + 150, hy + 60);
      check((await afterHold()).equals(alone), "undo during a stroke leaves only that stroke");
      await hold.keyboard.press("Control+z");
      await afterHold();
      await line(20, 10, true);
      await line(60, 10, false);
      await hold.waitForTimeout(50);
      await hold.evaluate(() => {
        const v = window.oxnote.viewer();
        v.queue_undo(false);
        v.pointer_up(NaN);
      });
      await holdInput("pen", "up", hx + 150, hy + 60);
      check((await afterHold()).equals(alone), "nor does the lift in the same frame change that");
      await hold.keyboard.press("Control+z");
      const none = await afterHold();
      // a key, or the button with Enter, held on past the lift does not take back the stroke just written
      for (const key of ["z", "Enter"]) {
        const button = key === "Enter";
        await line(20, 10, true);
        await line(60, 5, false);
        if (button) await hold.focus("#undo");
        else await hold.keyboard.down("Control");
        await hold.keyboard.down(key);
        for (let i = 6; i <= 10; i++) await holdInput("pen", "move", hx + i * 15, hy + 60);
        await holdInput("pen", "up", hx + 150, hy + 60);
        await hold.waitForTimeout(50);
        for (let i = 0; i < 3; i++) await hold.keyboard.down(key);
        check((await afterHold()).equals(alone), `${button ? "a held button" : "held undo"} stops at the lift`);
        if (button) {
          const frame = await hold.evaluate(() => {
            const undo = document.getElementById("undo");
            undo.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", repeat: true, bubbles: true }));
            undo.click();
            return window.oxnote.framePending();
          });
          check(!frame, "and asks for no frame");
        }
        await hold.keyboard.up(key);
        await hold.keyboard.down(key);
        check((await afterHold()).equals(none), "a new press takes it back");
        await hold.keyboard.up(key);
        if (!button) await hold.keyboard.up("Control");
      }
      await line(20, 10, true);
      await line(60, 10, true);
      await hold.click("#undo");
      const one = await afterHold();
      await hold.evaluate(() => {
        const undo = document.getElementById("undo");
        undo.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", repeat: true, bubbles: true }));
        undo.click();
        undo.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", bubbles: true }));
      });
      check((await afterHold()).equals(one), "letting go of the button drops the repeats that wait");
      await hold.click("#undo");
      await afterHold();
    }

    await crookedBox("pen");
    await hold.waitForFunction(() => window.oxnote.viewer().snapped(), null, { timeout: 5000 }).catch(() => {});
    await holdInput("pen", "move", hx + 60, hy + 40);
    check(!(await hold.evaluate(() => window.oxnote.viewer().snapped())), "moving on goes back to the ink");
    await holdInput("pen", "up", hx + 60, hy + 40);
    await hold.close();

    const viewState = (p) => p.evaluate(() => JSON.parse(window.oxnote.viewer().view_state()));
    // a highlighter along a line of PDF text marks the line (M18-2): the worker reads the text lines once the tool is
    // chosen. Without a worker nothing is read and the stroke stays as drawn
    for (const query of ["", "&pdf=inline"]) {
      const what = query ? "without a worker" : "with the worker";
      const text = await start(browser, errors, query);
      await pickFolder(text, notebook);
      await zoomToPdf(text);
      const held = () => text.evaluate(() => window.oxnote.pdfLinesBytes());
      check((await held()) === 0, `${what}: no text lines are read for other tools`);
      await text.evaluate(() => window.oxnote.setTool("marker"));
      if (query) await text.waitForTimeout(500);
      else {
        const read = () => window.oxnote.pdfLinesBytes() > 0;
        await text.waitForFunction(read, null, { timeout: 10000 }).catch(() => {});
      }
      check((await held()) > 0 === !query, `${what}: text lines take ${await held()} bytes`);
      // the PDF page is at (700, 40); its text starts at x 72 in 11 pt with 14.3 pt from line to line, the first
      // baseline at y 72. Row 2 is "Winter term lecture notes"; its middle is 0.265 font sizes above the baseline
      const v = await viewState(text);
      const box = await text.locator("#canvas").boundingBox();
      const css = (x, y) => [box.x + ((x - v.x) * v.zoom * 4) / 3, box.y + ((y - v.y) * v.zoom * 4) / 3];
      const y = 40 + 72 + 2 * 14.3 - 0.265 * 11;
      // over the text the stroke covers: the share of yellow pixels, and the brightest channel of the darkest pixel
      const strip = async () => {
        const [[x0, y0], [x1, y1]] = [css(780, y - 3), css(868, y + 3)];
        const clip = { x: x0, y: y0, width: x1 - x0, height: y1 - y0 };
        const shot = (await text.screenshot({ clip, style: PAGE_ONLY })).toString("base64");
        return text.evaluate(async (png) => {
          const img = new Image();
          img.src = `data:image/png;base64,${png}`;
          await img.decode();
          const c = new OffscreenCanvas(img.width, img.height).getContext("2d");
          c.drawImage(img, 0, 0);
          const d = c.getImageData(0, 0, img.width, img.height).data;
          let [yellow, dark] = [0, 255];
          for (let i = 0; i < d.length; i += 4) {
            yellow += d[i] > 230 && d[i + 1] > 210 && d[i + 2] < 200;
            dark = Math.min(dark, Math.max(d[i], d[i + 1], d[i + 2]));
          }
          return { yellow: yellow / (d.length / 4), dark };
        }, shot);
      };
      const plain = await strip();
      await text.mouse.move(...css(774, y));
      await text.mouse.down();
      for (let i = 1; i <= 20; i++) await text.mouse.move(...css(774 + i * 5, y));
      await text.mouse.up();
      await text.waitForTimeout(200);
      if (shots) await text.screenshot({ path: path.join(shots, `highlight${query ? "-inline" : ""}.png`) });
      const marked = await strip();
      check(
        plain.yellow === 0 && marked.yellow > 0.3 && marked.dark <= plain.dark + 5,
        `${what}: the highlight shows on the PDF page and its text stays black ` +
          `(${pct(marked.yellow)} % yellow, darkest pixel ${plain.dark} before, ${marked.dark} after)`,
      );
      const marks = [];
      const visit = (o) => {
        if (!o || typeof o !== "object") return;
        if (o.tool === "highlighter" && o.width) marks.push({ width: o.width, flat_ends: !!o.flat_ends });
        Object.values(o).forEach(visit);
      };
      const log = Object.values(await saveAndRead(text)).join("\n");
      for (const line of log.split("\n").filter(Boolean)) visit(JSON.parse(line));
      const want = query ? (4 * 72) / 25.4 : 1.1 * 0.97 * 11;
      check(
        marks.length === 1 && Math.abs(marks[0].width - want) < 0.02 && marks[0].flat_ends === !query,
        `${what}: the stroke is ${JSON.stringify(marks)}, expected width ${want.toFixed(2)} and flat_ends=${!query}`,
      );
      await text.close();
    }

    // a highlighter along typed text becomes the text's own highlight style (no ink), undo #1 brings back the drawn
    // stroke, redo restores the text highlight, and the eraser removes it (M18-11)
    {
      const mark = await start(browser, errors);
      await pickFolder(mark, notebook);
      await mark.click("#t-text");
      const v = await viewState(mark);
      const box = await mark.locator("#canvas").boundingBox();
      const css = (x, y) => [box.x + ((x - v.x) * v.zoom * 4) / 3, box.y + ((y - v.y) * v.zoom * 4) / 3];
      // a box of its own: the one on the left has tables, where a mark stays ink
      const [tx, ty] = [530, 420];
      await mark.mouse.click(...css(tx, ty));
      await mark.keyboard.type("Hello marked world");
      await mark.click("#t-marker");
      await mark.waitForTimeout(150);
      const y = ty + 7;
      const strip = async () => {
        const [[x0, y0], [x1, y1]] = [css(tx + 2, ty + 1), css(tx + 92, ty + 12)];
        const clip = { x: x0, y: y0, width: x1 - x0, height: y1 - y0 };
        const shot = (await mark.screenshot({ clip, style: PAGE_ONLY })).toString("base64");
        return mark.evaluate(async (png) => {
          const img = new Image();
          img.src = `data:image/png;base64,${png}`;
          await img.decode();
          const c = new OffscreenCanvas(img.width, img.height).getContext("2d");
          c.drawImage(img, 0, 0);
          const d = c.getImageData(0, 0, img.width, img.height).data;
          let [yellow, dark] = [0, 255];
          for (let i = 0; i < d.length; i += 4) {
            yellow += d[i] > 230 && d[i + 1] > 210 && d[i + 2] < 200;
            dark = Math.min(dark, Math.max(d[i], d[i + 1], d[i + 2]));
          }
          return { yellow: yellow / (d.length / 4), dark };
        }, shot);
      };
      const plain = await strip();
      await mark.mouse.move(...css(tx + 2, y));
      await mark.mouse.down();
      for (let i = 1; i <= 20; i++) await mark.mouse.move(...css(tx + 2 + i * 4.5, y));
      await mark.mouse.up();
      await mark.waitForTimeout(200);
      const marked = await strip();
      check(
        plain.yellow === 0 && marked.yellow > 0.3 && marked.dark <= plain.dark + 10,
        `typed text highlight shows at once and keeps text black ` +
          `(${pct(marked.yellow)} % yellow, darkest ${plain.dark} -> ${marked.dark})`,
      );
      // log has no add_strokes op: only the text highlight style was written
      const logOps = async () => {
        const out = [];
        for (const text of Object.values(await saveAndRead(mark))) {
          for (const line of text.split("\n").filter(Boolean)) {
            const env = JSON.parse(line);
            for (const entry of [env, ...(env.more ?? [])]) if (entry.op) out.push(entry.op);
          }
        }
        return out;
      };
      const afterMark = await logOps();
      check(
        !afterMark.some((op) => op.type === "add_strokes"),
        "marking typed text writes no ink strokes to the log",
      );
      // undo #1 gives back the raw drawn ink stroke; redo restores the text highlight
      await mark.keyboard.press("Control+z");
      await mark.waitForTimeout(200);
      const afterUndo = await logOps();
      check(
        afterUndo.some((op) => op.type === "add_strokes"),
        "first undo of a typed text mark restores the drawn highlighter stroke",
      );
      await mark.keyboard.press("Control+y");
      await mark.waitForTimeout(200);
      const redone = await strip();
      check(redone.yellow > 0.3, `redo restores typed text highlight (${pct(redone.yellow)} % yellow)`);
      // eraser removes the text highlight where it passes
      await mark.click("#t-eraser");
      await mark.mouse.move(...css(tx + 2, y));
      await mark.mouse.down();
      for (let i = 1; i <= 20; i++) await mark.mouse.move(...css(tx + 2 + i * 4.5, y));
      await mark.mouse.up();
      await mark.waitForTimeout(200);
      const erased = await strip();
      check(
        erased.yellow < 0.02,
        `eraser removes typed text highlight (${pct(erased.yellow)} % yellow left)`,
      );
      await mark.close();
    }

    // colour, width and pressure response of the writing tools: broken settings are the defaults, what is chosen draws,
    // is there after a reload, and the saved ink looks the same then
    const inkPage = await start(browser, errors);
    await inkPage.evaluate(() => localStorage.setItem("oxnote-settings", '{"pen": {"color": "bl'));
    const reload = async (extra) => {
      await inkPage.reload();
      await inkPage.waitForFunction(() => /ready/.test(document.getElementById("status").textContent));
      await pickFolder(inkPage, notebook, { extra });
      await inkPage.evaluate(() => window.oxnote.setTool("pen"));
    };
    await reload();
    const chosen = () =>
      inkPage.evaluate(() => [...document.querySelectorAll("#pen-row .on")].map((e) => e.dataset.choice).join());
    const chosenPressure = () =>
      inkPage.evaluate(() => document.querySelector('#settings [aria-checked="true"]')?.dataset.choice ?? "");
    const settingsOpen = () => inkPage.evaluate(() => document.getElementById("settings").open);
    const stage = () => inkPage.locator("#canvas").boundingBox();
    const penRowBox = () => inkPage.locator("#pen-row").boundingBox();
    const withPen = await stage();
    const penRowHeight = (await penRowBox()).height;
    check(
      (await inkPage.locator("#pen-row .response").count()) === 0,
      "pressure choices left the toolbar on web",
    );
    check((await chosen()) === "black,0.5", `broken settings are the defaults (pen row): ${await chosen()}`);
    check((await chosenPressure()) === "normal", `default pen pressure is normal: ${await chosenPressure()}`);
    for (const [tool, want] of [["marker", "yellow,4"], ["pencil", "dark_grey,0.5"], ["hand", ""]]) {
      await inkPage.click(`#t-${tool}`);
      const [got, box, rowBox] = [await chosen(), await stage(), await penRowBox()];
      const same = box.y === withPen.y && box.height === withPen.height && rowBox.height === penRowHeight;
      check(got === want && same, `${tool} shows its own settings and the canvas stays: ${got} (${box.y}, ${box.height})`);
    }
    // gear button at the end of the toolbar, reachable by mouse, pen, touch and keyboard, with Escape + focus back + click outside
    await inkPage.click("#t-hand");
    await inkPage.locator("#settings-button").focus();
    await inkPage.keyboard.press("Enter");
    check(
      await settingsOpen(),
      "keyboard Enter on gear button opens settings",
    );
    check(
      await inkPage.evaluate(() => document.activeElement?.id === "setting-search"),
      "opening settings focuses the search",
    );
    await inkPage.click('#categories [data-category="writing"]');
    await inkPage.locator('#settings [data-choice="normal"]').focus();
    await inkPage.keyboard.press("ArrowDown");
    check((await chosenPressure()) === "strong", `ArrowDown selects strong: ${await chosenPressure()}`);
    await inkPage.keyboard.press("Escape");
    check(
      !(await settingsOpen()),
      "Escape closes settings",
    );
    check(
      await inkPage.evaluate(() => document.activeElement?.id === "settings-button"),
      "Escape returns focus to the gear button",
    );
    // reachable by pen pointer
    const ic = await inkPage.context().newCDPSession(inkPage);
    const penClick = async (selector) => {
      const b = await inkPage.locator(selector).boundingBox();
      const [px, py] = [b.x + b.width / 2, b.y + b.height / 2];
      await ic.send("Input.dispatchMouseEvent", { type: "mousePressed", x: px, y: py, button: "left", buttons: 1, clickCount: 1, pointerType: "pen" });
      await ic.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: px, y: py, button: "left", buttons: 0, clickCount: 1, pointerType: "pen" });
    };
    await penClick("#settings-button");
    check(await settingsOpen(), "pen opens settings");
    await penClick('#settings [data-choice="off"]');
    check((await chosenPressure()) === "off", `pen selects off: ${await chosenPressure()}`);
    // click outside closes settings
    await inkPage.mouse.click(30, 400);
    check(!(await settingsOpen()), "click outside closes settings");
    // reachable by touch tap
    const touchTap = async (selector) => {
      const b = await inkPage.locator(selector).boundingBox();
      const [tx, ty] = [b.x + b.width / 2, b.y + b.height / 2];
      await ic.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: tx, y: ty, id: 1 }] });
      await ic.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    };
    await touchTap("#settings-button");
    check(await settingsOpen(), "touch opens settings");
    await touchTap('#settings [data-choice="strong"]');
    check((await chosenPressure()) === "strong", `touch selects strong: ${await chosenPressure()}`);
    // fit at 1280 and in a narrow viewport
    const fingerRowHeight = (await penRowBox()).height;
    for (const [vw, vh] of [[1280, 800], [640, 700]]) {
      await inkPage.setViewportSize({ width: vw, height: vh });
      const gearBox = await inkPage.locator("#settings-button").boundingBox();
      const panelBox = await inkPage.locator("#settings").boundingBox();
      const rowBox = await penRowBox();
      check(
        gearBox && gearBox.x >= 0 && gearBox.x + gearBox.width <= vw + 1,
        `web gear button fits at ${vw}x${vh}`,
      );
      check(
        panelBox && panelBox.x >= 0 && panelBox.x + panelBox.width <= vw + 1 && panelBox.height > 100,
        `web settings fit at ${vw}x${vh}`,
      );
      check(rowBox.height === fingerRowHeight, `web pen row keeps its height at ${vw}x${vh}`);
    }
    await inkPage.setViewportSize({ width: 1280, height: 800 });
    await inkPage.keyboard.press("Escape");
    await inkPage.click("#t-pen");
    for (const choice of ["red", "1"]) await inkPage.click(`#pen-row [data-choice="${choice}"]`);
    await inkPage.click("#t-eraser");
    await inkPage.click("#t-pen");
    check((await chosen()) === "red,1", `the pen's settings are back after the eraser: ${await chosen()}`);
    check((await chosenPressure()) === "strong", `pen pressure stays strong: ${await chosenPressure()}`);
    if (shots) await inkPage.screenshot({ path: path.join(shots, "web-pen-row.png") });
    // red pixels of the canvas
    const redInk = async () => {
      const shot = (await inkPage.locator("#canvas").screenshot({ style: PAGE_ONLY })).toString("base64");
      return inkPage.evaluate(async (png) => {
        const img = new Image();
        img.src = `data:image/png;base64,${png}`;
        await img.decode();
        const c = new OffscreenCanvas(img.width, img.height).getContext("2d");
        c.drawImage(img, 0, 0);
        const d = c.getImageData(0, 0, img.width, img.height).data;
        let n = 0;
        for (let i = 0; i < d.length; i += 4) n += d[i] > 150 && d[i + 1] < 100 && d[i + 2] < 100;
        return n;
      }, shot);
    };
    const noRed = await redInk();
    const press = (type, i) =>
      ic.send("Input.dispatchMouseEvent", {
        type,
        x: withPen.x + 200 + i * 12,
        y: withPen.y + 250 + (i % 2) * 20,
        button: "left",
        buttons: type === "mouseReleased" ? 0 : 1,
        clickCount: 1,
        pointerType: "pen",
        force: 0.3,
      });
    await press("mousePressed", 0);
    for (let i = 1; i <= 20; i++) await press("mouseMoved", i);
    await inkPage.waitForTimeout(300);
    const wetRed = (await redInk()) - noRed;
    await press("mouseReleased", 20);
    await inkPage.waitForTimeout(300);
    const drawnRed = (await redInk()) - noRed;
    check(
      drawnRed > 300 && Math.abs(wetRed - drawnRed) <= drawnRed * 0.01,
      `red ink, as wide while drawn as after (${wetRed}, ${drawnRed} pixels)`,
    );
    const inkLog = Object.entries(await saveAndRead(inkPage));
    check(/"width_factor"/.test(inkLog[0][1]), "the log keeps the widths of the strong response");
    await reload(inkLog.map(([p, text]) => ({ path: p, bytes: [...Buffer.from(text)] })));
    check(
      (await chosen()) === "red,1" && (await chosenPressure()) === "strong",
      `the settings survive a reload: ${await chosen()}, ${await chosenPressure()}`,
    );
    const reopenedRed = (await redInk()) - noRed;
    check(reopenedRed === drawnRed, `reopened ink looks as drawn (${drawnRed}, ${reopenedRed} pixels)`);
    await inkPage.close();

    // fingers draw until a pen is seen, then pan (one) and zoom (two); a palm during a pen stroke is ignored
    const touch = await start(browser, errors);
    // without a pointer: a mouse would change the size of the controls back, and the page moves with that
    const choose = (selector) => touch.waitForSelector(selector + ":enabled").then((el) => el.evaluate((to) => to.click()));
    await pickFolder(touch, notebook);
    await touch.evaluate(() => {
      window.oxnote.setTool("pen");
      const v = window.oxnote.viewer();
      window.__calls = [];
      for (const name of ["pointer_down", "pointer_up", "pointer_cancel"]) {
        const f = v[name].bind(v);
        v[name] = (...a) => (window.__calls.push([name, a[0]]), f(...a));
      }
    });
    const tc = await touch.context().newCDPSession(touch);
    const tb = await touch.locator("#canvas").boundingBox();
    const [tx, ty] = [tb.x + tb.width * 0.5, tb.y + tb.height * 0.5];
    const fingers = (type, points, timestamp) =>
      tc.send("Input.dispatchTouchEvent", {
        type,
        touchPoints: points.map(([x, y], id) => ({ x, y, id })),
        ...(timestamp !== undefined ? { timestamp } : {}),
      });
    const drag = async (x, y, dx, dy) => {
      await fingers("touchStart", [[x, y]]);
      for (let i = 1; i <= 10; i++) await fingers("touchMove", [[x + (dx * i) / 10, y + (dy * i) / 10]]);
      const end = Date.now() / 1000;
      await fingers("touchEnd", [], end);
      return end;
    };
    const pen = (type, x, y, pressed, timestamp) =>
      tc.send("Input.dispatchMouseEvent", {
        type,
        x,
        y,
        button: pressed || type !== "mouseMoved" ? "left" : "none",
        buttons: pressed ? 1 : 0,
        clickCount: 1,
        pointerType: "pen",
        force: 0.5,
        ...(timestamp !== undefined ? { timestamp } : {}),
      });
    const taken = () => touch.evaluate(() => window.__calls.splice(0));
    const shot = () => touch.locator("#canvas").screenshot({ style: PAGE_ONLY });
    check((await touch.getAttribute("#touch", "aria-label")) === "Finger draws (auto)", "without a pen, touch draws");
    await drag(tx - 100, ty - 80, 120, 30);
    let got = await taken();
    check(
      got.length === 2 && got[0][0] === "pointer_down" && got[0][1] === TOUCH && got[1][0] === "pointer_up",
      `a finger draws before a pen is seen: ${JSON.stringify(got)}`,
    );
    await pen("mousePressed", tx - 100, ty, true);
    for (let i = 1; i <= 10; i++) await pen("mouseMoved", tx - 100 + i * 12, ty, true);
    await pen("mouseReleased", tx + 20, ty, false);
    got = await taken();
    check(got.length === 2 && got[0][1] === PEN, `the pen draws: ${JSON.stringify(got)}`);
    check((await touch.getAttribute("#touch", "aria-label")) === "Finger moves the page (auto)", "after a pen, touch pans");
    const stored = () => touch.evaluate(() => JSON.parse(localStorage.getItem("oxnote-settings")));
    const remembered = await stored();
    check(
      remembered.pen_seen === true && remembered.touch === "auto",
      `the seen pen is remembered: ${JSON.stringify(remembered)}`,
    );
    // the pen left the range (hover counts as near for a moment)
    await touch.waitForTimeout(400);
    const beforePan = await shot();
    await drag(tx, ty, -80, -60);
    await touch.waitForTimeout(200);
    check((await taken()).length === 0, "a finger after the pen does not draw");
    check(!beforePan.equals(await shot()), "a finger after the pen pans the page");
    const zoom0 = await touch.evaluate(() => window.oxnote.viewer().zoom());
    await fingers("touchStart", [[tx - 50, ty], [tx + 50, ty]]);
    for (let i = 1; i <= 10; i++) await fingers("touchMove", [[tx - 50 - i * 5, ty], [tx + 50 + i * 5, ty]]);
    await fingers("touchEnd", []);
    const zoom1 = await touch.evaluate(() => window.oxnote.viewer().zoom());
    check(Math.abs(zoom1 / zoom0 - 2) < 0.05, `two fingers spread to twice the distance zoom 2x (${zoom0} -> ${zoom1})`);
    // palm: down before the pen, moves and lifts during the pen stroke
    await fingers("touchStart", [[tx + 150, ty + 150]]);
    await pen("mousePressed", tx - 150, ty + 60, true);
    for (let i = 1; i <= 10; i++) {
      await pen("mouseMoved", tx - 150 + i * 10, ty + 60, true);
      if (i < 5) await fingers("touchMove", [[tx + 150 + i * 3, ty + 150]]);
      if (i === 5) await fingers("touchEnd", []);
    }
    await pen("mouseReleased", tx - 50, ty + 60, false);
    got = await taken();
    check(
      got.length === 2 && got[0][1] === PEN && got[1][0] === "pointer_up",
      `a palm neither draws nor ends the pen stroke: ${JSON.stringify(got)}`,
    );
    // the toggle makes fingers draw again
    await choose("#touch");
    await touch.waitForTimeout(400);
    await drag(tx - 100, ty - 120, 60, 0);
    got = await taken();
    check(got.length === 2 && got[0][1] === TOUCH, `"Touch: draw" lets a finger draw: ${JSON.stringify(got)}`);
    check((await stored()).touch === "draw", "the toggle is remembered");
    // M10-22: a second finger turns what the first one began into pan and zoom, a later one leaves the stroke alone
    const fittedShot = async () => {
      await choose("#fit");
      await touch.waitForFunction(() => window.oxnote.quiet());
      return shot();
    };
    const beforeTwo = await fittedShot();
    const zoom2 = await touch.evaluate(() => window.oxnote.viewer().zoom());
    const t2 = Date.now() / 1000;
    await fingers("touchStart", [[tx - 60, ty]], t2);
    await fingers("touchMove", [[tx - 50, ty]], t2 + 0.03);
    await fingers("touchStart", [[tx - 50, ty], [tx + 50, ty]], t2 + 0.1);
    const spread = (from, to) => [[tx - from - (to - from), ty], [tx + from + (to - from), ty]];
    for (let i = 1; i <= 10; i++) await fingers("touchMove", spread(50, 50 + i * 5), t2 + 0.1 + i * 0.01);
    await touch.waitForTimeout(100);
    const zoom3 = await touch.evaluate(() => window.oxnote.viewer().zoom());
    for (let i = 9; i >= 0; i--) await fingers("touchMove", spread(50, 50 + i * 5), t2 + 0.3 - i * 0.01);
    await fingers("touchEnd", [], t2 + 0.4);
    await touch.waitForTimeout(200);
    got = await taken();
    check(Math.abs(zoom3 / zoom2 - 2) < 0.05, `"Touch: draw": two fingers zoom (${zoom2} -> ${zoom3})`);
    check(!got.some((c) => c[0] === "pointer_up"), `the first finger's stroke is not stored: ${JSON.stringify(got)}`);
    // Fit both views before comparing pixels: reversing a pinch can leave a rounded viewport.
    const leftOver = await changedPixels(touch, beforeTwo, await fittedShot());
    check(leftOver === 0, `and leaves nothing on the page (${leftOver} pixels)`);
    await fingers("touchStart", [[tx - 100, ty - 60]], t2 + 1);
    await fingers("touchMove", [[tx - 60, ty - 60]], t2 + 1.4);
    await fingers("touchStart", [[tx - 60, ty - 60], [tx + 100, ty]], t2 + 1.5);
    await fingers("touchMove", [[tx - 40, ty - 60], [tx + 120, ty]], t2 + 1.6);
    await fingers("touchEnd", [], t2 + 1.7);
    got = await taken();
    const zoom4 = await touch.evaluate(() => window.oxnote.viewer().zoom());
    check(got.at(-1)?.[0] === "pointer_up", `a stroke drawn for a while stays: ${JSON.stringify(got)}`);
    check(Math.abs(zoom4 / zoom2 - 1) < 0.01, `and the page where it was (${zoom2} -> ${zoom4})`);
    await choose("#undo");
    await touch.waitForTimeout(400);
    // M10-3 with "Touch: draw": a palm stroke that ended just before the pen comes into range is taken back, one in
    // progress when the pen hovers is dropped, and a contact larger than a finger draws nothing. Ink is measured where
    // each one goes (the pen hovering draws its own pointer elsewhere).
    const band = (y) => ({ x: tx + 50, y: ty + y - 15, width: 170, height: 30 });
    const ink = (y) => inked(touch, band(y));
    await touch.waitForTimeout(100);
    const [blank1, blank2, blank3] = [await ink(100), await ink(150), await ink(200)];
    const palmEnd1 = await drag(tx + 60, ty + 100, 90, 5);
    await touch.waitForTimeout(100);
    const palm1 = await ink(100);
    check(palm1 > blank1, `a palm landing before the pen draws at first (${blank1} -> ${palm1})`);
    // keep the pen 100 ms after touchEnd in event time so a slow screenshot under load cannot expire PALM_RETRACT_MS
    await pen("mouseMoved", tx - 200, ty - 150, false, palmEnd1 + 0.1);
    await touch.waitForTimeout(200);
    const back1 = await ink(100);
    check(back1 === blank1, `the pen coming into range takes back the palm stroke from just before (${back1})`);
    check((await taken()).filter((c) => c[0] === "pointer_down").length === 1, "the palm stroke reached the editor");
    await touch.waitForTimeout(400);
    await fingers("touchStart", [[tx + 60, ty + 150]]);
    for (let i = 1; i <= 5; i++) await fingers("touchMove", [[tx + 60 + i * 15, ty + 150]]);
    await touch.waitForTimeout(100);
    const wet2 = await ink(150);
    await pen("mouseMoved", tx - 200, ty - 150, false);
    for (let i = 6; i <= 10; i++) await fingers("touchMove", [[tx + 60 + i * 15, ty + 150]]);
    await fingers("touchEnd", []);
    await touch.waitForTimeout(200);
    got = await taken();
    const back2 = await ink(150);
    check(
      wet2 > blank2 && back2 === blank2 && !got.some((c) => c[0] === "pointer_up"),
      `a palm stroke in progress when the pen hovers is dropped (${blank2} -> ${wet2} -> ${back2}): ${JSON.stringify(got)}`,
    );
    await touch.waitForTimeout(400);
    // CDP contact radius in CSS pixels: `PointerEvent.width` is twice it (50 -> 26 mm, 20 -> 11 mm)
    const wide = (type, x, y, radius) =>
      tc.send("Input.dispatchTouchEvent", {
        type,
        touchPoints: type === "touchEnd" ? [] : [{ x, y, id: 0, radiusX: radius, radiusY: radius }],
      });
    const contact = async (radius) => {
      await wide("touchStart", tx + 60, ty + 200, radius);
      for (let i = 1; i <= 10; i++) await wide("touchMove", tx + 60 + i * 9, ty + 200, radius);
      await wide("touchEnd");
      await touch.waitForTimeout(100);
      return [await taken(), await ink(200)];
    };
    const [calls3, ink3] = await contact(50);
    check(calls3.length === 0 && ink3 === blank3, `a 26 mm contact draws nothing (${ink3}): ${JSON.stringify(calls3)}`);
    const [calls4, ink4] = await contact(20);
    check(
      calls4.length === 2 && calls4[0][1] === TOUCH && ink4 > blank3,
      `an 11 mm fingertip draws (${ink4}): ${JSON.stringify(calls4)}`,
    );
    await touch.waitForTimeout(400);
    // a palm held still before it lifts counts from the lift, not from its last move
    const blank5 = await ink(-40);
    await fingers("touchStart", [[tx + 60, ty - 40]]);
    for (let i = 1; i <= 5; i++) await fingers("touchMove", [[tx + 60 + i * 20, ty - 40]]);
    await touch.waitForTimeout(1300);
    const palmEnd5 = Date.now() / 1000;
    await fingers("touchEnd", [], palmEnd5);
    await touch.waitForTimeout(100);
    const held = await ink(-40);
    await pen("mouseMoved", tx - 200, ty - 150, false, palmEnd5 + 0.1);
    await touch.waitForTimeout(200);
    const heldBack = await ink(-40);
    check(
      held > blank5 && heldBack === blank5,
      `a palm held still for 1.3 s is taken back when the pen comes right after it lifts (${blank5} -> ${held} -> ${heldBack})`,
    );
    await touch.waitForTimeout(400);
    // switching the touch mode is the user's own action: the finger stroke before it stays
    const blank6 = await ink(-80);
    await drag(tx + 60, ty - 80, 90, 5);
    await choose("#touch");
    await choose("#touch");
    await pen("mouseMoved", tx - 200, ty - 150, false);
    await touch.waitForTimeout(200);
    const kept6 = await ink(-80);
    check(kept6 > blank6, `a finger stroke before a touch mode change stays (${blank6} -> ${kept6})`);
    await touch.waitForTimeout(400);
    // choosing a tool, the hand too, is the user's own action: the finger stroke before it stays
    const blank9 = await ink(50);
    await drag(tx + 60, ty + 50, 90, 5);
    await choose("#t-hand");
    await pen("mouseMoved", tx - 200, ty - 150, false);
    await touch.waitForTimeout(200);
    const kept9 = await ink(50);
    check(kept9 > blank9, `a finger stroke before choosing the hand stays (${blank9} -> ${kept9})`);
    await choose("#t-pen");
    await touch.waitForTimeout(400);
    // a contact that grows into a palm mid-stroke draws nothing
    await taken();
    const blank7 = await ink(-120);
    await wide("touchStart", tx + 60, ty - 120, 20);
    for (let i = 1; i <= 4; i++) await wide("touchMove", tx + 60 + i * 15, ty - 120, 20);
    for (let i = 5; i <= 10; i++) await wide("touchMove", tx + 60 + i * 15, ty - 120, 50);
    await wide("touchEnd");
    await touch.waitForTimeout(100);
    const grown = await ink(-120);
    got = await taken();
    check(
      grown === blank7 && !got.some((c) => c[0] === "pointer_up"),
      `a contact growing to 26 mm mid-stroke draws nothing (${grown}): ${JSON.stringify(got)}`,
    );
    // a palm with the eraser takes nothing away: the pen ink comes back on hover and on contact
    const blank8 = await ink(0);
    await pen("mousePressed", tx + 60, ty, true);
    for (let i = 1; i <= 10; i++) await pen("mouseMoved", tx + 60 + i * 15, ty, true);
    await pen("mouseReleased", tx + 210, ty, false);
    await touch.waitForTimeout(100);
    const penInk = await ink(0);
    check(penInk > blank8, `the pen drew the line a palm will try to erase (${penInk})`);
    await touch.evaluate(() => window.oxnote.setTool("eraser"));
    for (const arrive of ["hover", "contact"]) {
      await touch.waitForTimeout(400);
      await fingers("touchStart", [[tx + 70, ty]]);
      for (let i = 1; i <= 10; i++) await fingers("touchMove", [[tx + 70 + i * 13, ty]]);
      await touch.waitForTimeout(100);
      const erased = await ink(0);
      if (arrive === "hover") await pen("mouseMoved", tx - 200, ty - 150, false);
      else {
        await pen("mousePressed", tx - 200, ty - 150, true);
        await pen("mouseReleased", tx - 200, ty - 150, false);
      }
      await fingers("touchEnd", []);
      await touch.waitForTimeout(200);
      const back = await ink(0);
      check(
        erased < penInk && back === penInk,
        `a palm erasing is undone when the pen comes (${arrive}: ${penInk} -> ${erased} -> ${back})`,
      );
    }
    // any press outside the stage is the user's own action, through one hook (toolbar, page list, panels): a Fit width
    // first, so that the one under test leaves the view and the measured band in place
    await touch.evaluate(() => window.oxnote.setTool("pen"));
    await choose("#fit");
    await touch.waitForTimeout(400);
    const pageList = async () => {
      const b = await touch.locator("#tree").boundingBox();
      await fingers("touchStart", [[b.x + b.width / 2, b.y + b.height - 5]]);
      await fingers("touchEnd", []);
    };
    for (const [y, what, press] of [
      [250, "Fit width", () => choose("#fit")],
      [-200, "a press on the page list", pageList],
      [-240, "a key press", () => touch.keyboard.press("Shift")],
      [210, "click-only activation of Fit width", () => touch.evaluate(() => document.getElementById("fit").click())],
      [130, "choosing a colour", () => choose('#pen-row [data-choice="blue"]')],
      [170, "click-only activation of Hand", () => touch.evaluate(() => document.getElementById("t-hand").click())],
    ]) {
      const blank = await ink(y);
      await drag(tx + 60, ty + y, 90, 5);
      await press();
      await pen("mouseMoved", tx - 200, ty - 150, false);
      await touch.waitForTimeout(200);
      const kept = await ink(y);
      check(kept > blank, `a finger stroke before ${what} stays (${blank} -> ${kept})`);
      await touch.waitForTimeout(400);
    }
    await touch.evaluate(() => window.oxnote.setTool("pen"));
    await touch.close();

    // M10-10: a dragged selection moves on screen before the drop; a drop that moves nothing leaves it in place
    const dragPage = await start(browser, errors);
    await pickFolder(dragPage, notebook);
    {
      const b = await dragPage.locator("#canvas").boundingBox();
      const [sx, sy] = [b.x + b.width * 0.15, b.y + b.height * 0.55];
      const area = (dy) => ({ x: sx - 6, y: sy - 6 + dy, width: 108, height: 34 });
      const share = (v) => (v * 100).toFixed(2);
      const [at0, below0] = [await inked(dragPage, area(0)), await inked(dragPage, area(80))];
      await dragPage.evaluate(() => window.oxnote.setTool("pen"));
      await dragPage.mouse.move(sx, sy);
      await dragPage.mouse.down();
      for (let i = 1; i <= 16; i++) await dragPage.mouse.move(sx + i * 6, sy + (i % 2) * 20);
      await dragPage.mouse.up();
      await dragPage.evaluate(() => window.oxnote.setTool("lasso"));
      await dragPage.mouse.move(sx - 30, sy - 30);
      await dragPage.mouse.down();
      for (const [x, y] of [
        [sx + 130, sy - 30],
        [sx + 130, sy + 50],
        [sx - 30, sy + 50],
        [sx - 30, sy - 28],
      ]) {
        await dragPage.mouse.move(x, y, { steps: 8 });
      }
      await dragPage.mouse.up();
      await dragPage.waitForTimeout(300);
      const at1 = await inked(dragPage, area(0));
      check(at1 > at0 + 0.02, `the new stroke is drawn (${share(at0)} -> ${share(at1)} %)`);
      // a drop without a move
      await dragPage.mouse.move(sx + 48, sy + 10);
      await dragPage.mouse.down();
      await dragPage.mouse.up();
      await dragPage.waitForTimeout(300);
      const kept = await inked(dragPage, area(0));
      check(Math.abs(kept - at1) < 0.01, `a drop that moves nothing leaves the stroke (${share(at1)} -> ${share(kept)} %)`);
      await dragPage.mouse.down();
      await dragPage.mouse.move(sx + 48, sy + 90, { steps: 10 });
      await dragPage.waitForTimeout(300);
      const [at2, below2] = [await inked(dragPage, area(0)), await inked(dragPage, area(80))];
      check(
        at2 <= at0 + 0.01 && below2 > below0 + 0.02,
        `before the drop the stroke is drawn moved (${share(at0)}/${share(below0)} -> ${share(at2)}/${share(below2)} %)`,
      );
      await dragPage.mouse.up();
      await dragPage.waitForTimeout(300);
      const below3 = await inked(dragPage, area(80));
      check(Math.abs(below3 - below2) < 0.02, `the drop keeps it there (${share(below2)} -> ${share(below3)} %)`);
    }
    await dragPage.close();

    // M10: the pen always writes (also with the hand), Ctrl and middle drag pan, Ctrl+wheel zooms smoothly, scrolling
    // stops at the content, a flung page glides on, prefers-reduced-motion, the toolbar shows the eraser while erasing
    const navPage = await start(browser, errors);
    await pickFolder(navPage, notebook);
    const recordDowns = (p) =>
      p.evaluate(() => {
        window.oxnote.setTool("pen");
        const v = window.oxnote.viewer();
        window.__downs = [];
        const f = v.pointer_down.bind(v);
        v.pointer_down = (...a) => (window.__downs.push(a[0]), f(...a));
      });
    await recordDowns(navPage);
    const nc = await navPage.context().newCDPSession(navPage);
    const nb = await navPage.locator("#canvas").boundingBox();
    const [nx, ny] = [nb.x + nb.width * 0.5, nb.y + nb.height * 0.5];
    // the view once no zoom animation or fling runs, polled every 20 ms; `ms`: how long that took
    const settled = async (p, timeout = 3000) => {
      const t0 = Date.now();
      for (;;) {
        const s = await viewState(p);
        if (!s.animating || Date.now() - t0 > timeout) return { ...s, ms: Date.now() - t0 };
        await p.waitForTimeout(20);
      }
    };
    const takeDowns = (p) => p.evaluate(() => window.__downs.splice(0));
    const mouse = (cdp, type, x, y, { button = "left", buttons = 1, modifiers = 0, pointerType = "mouse" } = {}) =>
      cdp.send("Input.dispatchMouseEvent", {
        type,
        x,
        y,
        button,
        buttons,
        modifiers,
        clickCount: 1,
        pointerType,
        force: pointerType === "pen" ? 0.5 : 0,
      });
    const mouseDrag = async (cdp, x, y, dx, dy, opts = {}) => {
      await mouse(cdp, "mousePressed", x, y, opts);
      for (let i = 1; i <= 8; i++) await mouse(cdp, "mouseMoved", x + (dx * i) / 8, y + (dy * i) / 8, opts);
      await mouse(cdp, "mouseReleased", x + dx, y + dy, { ...opts, buttons: 0 });
      await navPage.waitForTimeout(100);
    };
    const moved = (a, b) => Math.abs(a.x - b.x) > 1 || Math.abs(a.y - b.y) > 1;
    let s0 = await viewState(navPage);
    await mouseDrag(nc, nx, ny, -60, -80, { modifiers: 2 });
    let s1 = await viewState(navPage);
    got = await takeDowns(navPage);
    check(got.length === 0 && moved(s0, s1), `Ctrl + left drag pans and draws nothing: ${got}, ${JSON.stringify(s1)}`);
    await mouseDrag(nc, nx - 200, ny, 80, 30);
    got = await takeDowns(navPage);
    check(got.length === 1 && got[0] === MOUSE, `a plain left drag draws: ${got}`);
    s0 = await viewState(navPage);
    await mouseDrag(nc, nx, ny, -40, -60, { button: "middle", buttons: 4 });
    s1 = await viewState(navPage);
    got = await takeDowns(navPage);
    check(got.length === 0 && moved(s0, s1), `a middle drag pans and draws nothing: ${got}, ${JSON.stringify(s1)}`);
    const penDrag = async (cdp, x, y, buttons = 1) => {
      await mouseDrag(cdp, x, y, 90, 20, { pointerType: "pen", buttons });
    };
    await navPage.evaluate(() => window.oxnote.setTool("hand"));
    await penDrag(nc, nx - 250, ny + 100);
    got = await takeDowns(navPage);
    check(got.length === 1 && got[0] === PEN, `the pen writes with the hand selected: ${got}`);
    await navPage.evaluate(() => window.oxnote.setTool("text"));
    await mouse(nc, "mousePressed", nx - 250, ny + 140, { pointerType: "pen" });
    await mouse(nc, "mouseReleased", nx - 250, ny + 140, { pointerType: "pen", buttons: 0 });
    const penTextBox = await navPage.evaluate(() => window.oxnote.viewer().editing_text());
    check(penTextBox, `with the text tool the pen places a text box (${penTextBox})`);
    await takeDowns(navPage);
    await navPage.evaluate(() => window.oxnote.setTool("hand"));
    await penDrag(nc, nx - 250, ny + 160);
    got = await takeDowns(navPage);
    const textBox = await navPage.evaluate(() => window.oxnote.viewer().editing_text());
    check(got.length === 1 && got[0] === PEN && !textBox, `text, then hand: the pen writes (${got}, box ${textBox})`);

    // the toolbar shows the eraser while the pen's eraser end touches, then the selected tool again; CDP has no eraser
    // button (it derives `buttons` from `button`), so these are page events, and their pointer cannot be captured
    const shown = (tool) =>
      navPage.evaluate(
        (t) => ["eraser", t].map((k) => document.getElementById(`t-${k}`).classList.contains("on")),
        tool,
      );
    const eraserEvent = (type, x, y, buttons) =>
      navPage.evaluate(
        ([type, x, y, buttons]) => {
          const stage = document.getElementById("stage");
          stage.setPointerCapture = () => {};
          const init = { pointerId: 77, pointerType: "pen", isPrimary: true, clientX: x, clientY: y, pressure: 0.5 };
          stage.dispatchEvent(new PointerEvent(type, { ...init, button: 5, buttons, bubbles: true, cancelable: true }));
        },
        [type, x, y, buttons],
      );
    for (const tool of ["pen", "text", "hand"]) {
      await navPage.evaluate((t) => window.oxnote.setTool(t), tool);
      await eraserEvent("pointerdown", nx - 200, ny + 220, 32);
      await eraserEvent("pointermove", nx - 190, ny + 220, 32);
      const erasing = await shown(tool);
      const box = await navPage.evaluate(() => window.oxnote.viewer().editing_text());
      await eraserEvent("pointerup", nx - 190, ny + 220, 0);
      const lifted = await shown(tool);
      check(
        erasing.join() === "true,false" && !box,
        `the eraser is shown while erasing with ${tool}: ${erasing} (box ${box})`,
      );
      check(lifted.join() === "false,true", `${tool} is shown again after eraser lifts: ${lifted}`);
    }
    await navPage.evaluate(() => delete document.getElementById("stage").setPointerCapture);
    await navPage.evaluate(() => window.oxnote.setTool("pen"));
    await takeDowns(navPage);

    // a notch animates to 1.2x (read right after the event: still animating); two notches retarget to 1.44x; a precise
    // wheel with Ctrl held zooms at once by exp(-deltaY / ZOOM_PX)
    const zoomPx = 120 / Math.log(1.2);
    const z0 = (await viewState(navPage)).zoom;
    const right = await navPage.evaluate(([x, y]) => {
      const stage = document.getElementById("stage");
      const wheel = { deltaY: -100, ctrlKey: true, clientX: x, clientY: y, cancelable: true, bubbles: true };
      stage.dispatchEvent(new WheelEvent("wheel", wheel));
      // a horizontal-only Ctrl+wheel (deltaY 0) must not cancel the running zoom animation
      stage.dispatchEvent(new WheelEvent("wheel", { ...wheel, deltaX: 50, deltaY: 0 }));
      return JSON.parse(window.oxnote.viewer().view_state());
    }, [nx, ny]);
    check(right.animating, `a Ctrl+wheel notch starts an animation (kept across deltaY 0): ${JSON.stringify(right)}`);
    const cdpWheel = (cdp, deltaY, modifiers = 2, deltaX = 0) =>
      cdp.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: nx, y: ny, deltaX, deltaY, modifiers });
    let z = (await settled(navPage)).zoom;
    check(Math.abs(z / z0 - 1.2) < 0.012, `one notch zooms 1.2x (${z0} -> ${z})`);
    const z1 = z;
    await cdpWheel(nc, -100);
    await navPage.waitForTimeout(30);
    await cdpWheel(nc, -100);
    z = (await settled(navPage)).zoom;
    check(Math.abs(z / z1 - 1.44) < 0.0144, `two notches 30 ms apart zoom 1.44x (${z1} -> ${z})`);
    // no Ctrl key held: a touchpad pinch, where browsers send 100 px per factor e
    await cdpWheel(nc, -10);
    const pinched = await viewState(navPage);
    check(
      Math.abs(pinched.zoom / (z * Math.exp(0.1)) - 1) < 1e-3 && !pinched.animating,
      `a touchpad pinch zooms as far as the fingers move (${z} -> ${pinched.zoom})`,
    );
    z = pinched.zoom;
    await navPage.keyboard.down("Control");
    await cdpWheel(nc, -10);
    await navPage.keyboard.up("Control");
    const precise = await viewState(navPage);
    const want = z * Math.exp(10 / zoomPx);
    check(
      Math.abs(precise.zoom / want - 1) < 1e-3 && !precise.animating,
      `a precise Ctrl+wheel zooms at once (${z} -> ${precise.zoom}, want ${want})`,
    );
    // Shift+wheel scrolls sideways when deltaX is 0
    const beforeShift = await viewState(navPage);
    await navPage.evaluate(([x, y]) => {
      const wheel = { deltaX: 0, deltaY: 100, shiftKey: true, clientX: x, clientY: y, cancelable: true, bubbles: true };
      document.getElementById("stage").dispatchEvent(new WheelEvent("wheel", wheel));
    }, [nx, ny]);
    const afterShift = await viewState(navPage);
    check(
      afterShift.x > beforeShift.x + 1 && Math.abs(afterShift.y - beforeShift.y) < 0.01,
      `Shift+wheel scrolls sideways (${beforeShift.x},${beforeShift.y} -> ${afterShift.x},${afterShift.y})`,
    );
    // a pointer down during a zoom animation freezes it where it is
    const zoomStopped = await navPage.evaluate(([x, y]) => {
      const stage = document.getElementById("stage");
      const wheel = { deltaY: -100, ctrlKey: true, clientX: x, clientY: y, cancelable: true, bubbles: true };
      stage.dispatchEvent(new WheelEvent("wheel", wheel));
      const running = JSON.parse(window.oxnote.viewer().view_state()).animating;
      stage.setPointerCapture = () => {};
      const init = { pointerId: 78, pointerType: "pen", isPrimary: true, clientX: x, clientY: y, pressure: 0.5 };
      stage.dispatchEvent(new PointerEvent("pointerdown", { ...init, button: 0, buttons: 1, bubbles: true }));
      const after = JSON.parse(window.oxnote.viewer().view_state()).animating;
      stage.dispatchEvent(new PointerEvent("pointerup", { ...init, button: 0, buttons: 0, bubbles: true }));
      delete stage.setPointerCapture;
      return [running, after];
    }, [nx, ny]);
    check(zoomStopped[0] && !zoomStopped[1], `pen down stops a zoom animation (${zoomStopped})`);
    await takeDowns(navPage);
    // the look for a held stroke, due up to half a second after the pen lifted, draws nothing on a page at rest
    await settle(navPage);
    await penDrag(nc, nx - 250, ny + 180);
    const afterStroke = await navPage.evaluate(async () => {
      const v = window.oxnote.viewer();
      const f = v.frame;
      let frames = 0;
      v.frame = (...a) => (frames++, f.apply(v, a));
      await new Promise((done) => setTimeout(done, 1000));
      delete v.frame;
      return frames;
    });
    check(afterStroke === 0, `no frame is drawn once a stroke has ended (${afterStroke})`);
    await takeDowns(navPage);
    // a wheel notch (wheelDelta 120) glides to its full distance, moves with its first frame and adds up; then no
    // frame is drawn any more
    await navPage.evaluate(() => {
      const v = window.oxnote.viewer();
      const f = v.frame.bind(v);
      window.__ys = [];
      window.__lastMore = null;
      v.frame = (...a) => {
        const more = f(...a);
        window.__ys.push(JSON.parse(v.view_state()).y);
        window.__lastMore = more;
        return more;
      };
      // from the first event on, not a frame still due from before
      const w = v.wheel.bind(v);
      v.wheel = (...a) => ((window.__ys = []), w(...a));
    });
    const glide = async (notches, gap = 0) => {
      const from = await viewState(navPage);
      for (let i = 0; i < notches; i++) {
        await cdpWheel(nc, 120, 0);
        if (gap) await navPage.waitForTimeout(gap);
      }
      const to = await settled(navPage);
      const px = (to.zoom * 96) / 72;
      const ys = await navPage.evaluate(() => window.__ys);
      return { moved: (to.y - from.y) * px, steps: ys.map((y, i) => (y - (ys[i - 1] ?? from.y)) * px) };
    };
    // a notch right after a finer delta (the synthetic Shift+wheel above has no wheelDelta) counts as a touchpad's
    await navPage.waitForTimeout(150);
    let g = await glide(1);
    check(
      Math.abs(g.moved - 120) < 0.1 && g.steps[0] > 12 && g.steps.length > 3 && g.steps.every((d) => d >= -0.01),
      `a wheel notch glides 120 px from its first frame on (${g.moved.toFixed(2)}: ${g.steps.map((d) => d.toFixed(1))})`,
    );
    // wait for any PDF worker tiles queued during the preceding zoom/glide to finish before checking idle frames
    await navPage.waitForFunction(() => window.oxnote.tilesInFlight() === 0, null, { timeout: 10000 });
    await navPage.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
    const lastMore = await navPage.evaluate(() => window.__lastMore);
    await navPage.evaluate(() => (window.__ys = []));
    await navPage.waitForTimeout(300);
    const idle = await navPage.evaluate(() => window.__ys.length);
    check(idle === 0 && lastMore === false, `no frame is drawn after a glide (${idle}, more=${lastMore})`);
    g = await glide(3, 40);
    check(Math.abs(g.moved - 360) < 0.1, `three notches add up to 360 px (${g.moved.toFixed(2)})`);
    // a touchpad's step of the same size is applied at once; a key stops a glide, a modifier does not
    const dispatch = (events) =>
      navPage.evaluate(
        ([events, x, y]) => {
          const states = [JSON.parse(window.oxnote.viewer().view_state())];
          const init = { clientX: x, clientY: y, cancelable: true, bubbles: true };
          for (const e of events) {
            const target = document.getElementById("stage");
            target.dispatchEvent(e.key ? new KeyboardEvent("keydown", { ...init, ...e }) : new WheelEvent("wheel", { ...init, ...e }));
            states.push(JSON.parse(window.oxnote.viewer().view_state()));
          }
          return states;
        },
        [events, nx, ny],
      );
    const pad = await dispatch([{ deltaY: 64, wheelDeltaY: -64 }]);
    check(!pad[1].animating && pad[1].y > pad[0].y + 1, `a touchpad step is not eased: ${JSON.stringify(pad)}`);
    await navPage.waitForTimeout(150);
    const keys = await dispatch([{ deltaY: 100, wheelDeltaY: -120 }, { key: "Shift" }, { key: "a" }]);
    check(
      keys.map((s) => s.animating).join() === "false,true,true,false",
      `a key stops a glide, a modifier does not: ${keys.map((s) => s.animating)}`,
    );
    // the page stays where it is under a stroke, whatever the wheel or a touchpad does; no frame is asked for
    await navPage.evaluate(() => window.oxnote.setTool("pen"));
    await mouse(nc, "mousePressed", nx - 200, ny);
    await mouse(nc, "mouseMoved", nx - 180, ny);
    const underStroke = await dispatch([
      { deltaY: 100, wheelDeltaY: -120 },
      { deltaY: 20, wheelDeltaY: -20 },
      { deltaY: -100, ctrlKey: true },
    ]);
    await navPage.waitForTimeout(100);
    underStroke.push(await viewState(navPage));
    await mouse(nc, "mouseReleased", nx - 180, ny, { buttons: 0 });
    const views = new Set(underStroke.map((s) => [s.x, s.y, s.zoom, s.animating].join()));
    check(views.size === 1 && !underStroke[0].animating, `the wheel moves nothing during a stroke: ${[...views].join(" | ")}`);
    await takeDowns(navPage);
    for (let i = 0; i < 50; i++) await cdpWheel(nc, -120, 0);
    const top = await settled(navPage);
    check(Math.abs(top.y + 24) <= 0.1, `scrolling up stops 24 pt above the page (y ${top.y})`);
    await navPage.close();

    // a touch pan flings on after the finger lifts and comes to rest; with prefers-reduced-motion it stops at the lift
    // and a notch jumps
    const flingPage = await start(browser, errors);
    await pickFolder(flingPage, notebook);
    await recordDowns(flingPage);
    const fc = await flingPage.context().newCDPSession(flingPage);
    const fb = await flingPage.locator("#canvas").boundingBox();
    const [fx, fy] = [fb.x + fb.width * 0.5, fb.y + fb.height * 0.5];
    // a pen seen: one finger pans from now on
    await mouse(fc, "mouseMoved", fx, fy, { pointerType: "pen", buttons: 0, button: "none" });
    await flingPage.waitForTimeout(400);
    const finger = (type, points, timestamp) =>
      fc.send("Input.dispatchTouchEvent", { type, timestamp, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
    const flick = async (endType = "touchEnd") => {
      // CDP timestamps are epoch seconds. Keep several moves in the 100 ms velocity window and lift
      // within 50 ms of the last move even when Chromium takes longer to deliver the events.
      const start = Date.now();
      const at = (i) => (start + i * 20) / 1000;
      await finger("touchStart", [[fx, fy + 108]], at(0));
      for (let i = 1; i <= 18; i++) {
        await finger("touchMove", [[fx, fy + 108 - i * 12]], at(i));
      }
      await finger(endType, [], at(19));
    };
    // read as the finger lifts: on a slow machine the fling is over before a call from here
    await flingPage.evaluate(() => {
      const lifted = () => (window.__liftY = JSON.parse(window.oxnote.viewer().view_state()).y);
      window.addEventListener("pointerup", lifted, { capture: true, once: true });
    });
    await flick();
    const rest = await settled(flingPage, 4000);
    const liftY = await flingPage.evaluate(() => window.__liftY);
    check(
      rest.y > liftY + 1,
      `a flung page keeps moving after the finger lifts (y ${liftY} -> ${rest.y})`,
    );
    check(!rest.animating && rest.ms <= 2000, `the fling comes to rest within 2 s (${rest.ms} ms, y ${rest.y})`);
    check((await takeDowns(flingPage)).length === 0, "the finger does not draw");
    // a cancelled touch pan moves the page and never flings
    const beforeCancel = await viewState(flingPage);
    await flick("touchCancel");
    const cancel0 = await viewState(flingPage);
    await flingPage.waitForTimeout(150);
    const cancel1 = await viewState(flingPage);
    check(
      cancel0.y > beforeCancel.y + 10 && !cancel0.animating && Math.abs(cancel1.y - cancel0.y) < 0.01,
      `a cancelled touch pan moves then does not fling (y ${beforeCancel.y} -> ${cancel0.y} -> ${cancel1.y})`,
    );
    // a pen touching down during a fling stops it immediately
    await flick();
    await flingPage.waitForTimeout(40);
    const midFling = await viewState(flingPage);
    await mouse(fc, "mousePressed", fx, fy, { pointerType: "pen" });
    const stoppedFling = await viewState(flingPage);
    await mouse(fc, "mouseReleased", fx, fy, { pointerType: "pen", buttons: 0 });
    check(
      midFling.animating && !stoppedFling.animating,
      `pen down stops a fling (${midFling.animating} -> ${stoppedFling.animating})`,
    );
    await mouse(fc, "mouseMoved", fx, fy, { pointerType: "pen", buttons: 0, button: "none" });
    await flingPage.waitForTimeout(400);
    await takeDowns(flingPage);
    // a pinch (two fingers) zooms and never flings, even if one finger moves alone before lifting
    const beforePinch = await viewState(flingPage);
    await finger("touchStart", [[fx - 40, fy], [fx + 40, fy]]);
    for (let i = 1; i <= 8; i++) {
      await finger("touchMove", [[fx - 40 - i * 4, fy - i * 6], [fx + 40 + i * 4, fy - i * 6]]);
      await flingPage.waitForTimeout(8);
    }
    await finger("touchEnd", [[fx - 72, fy - 48]]);
    for (let i = 1; i < 6; i++) {
      await finger("touchMove", [[fx - 72, fy - 48 - i * 12]]);
      await flingPage.waitForTimeout(8);
    }
    await Promise.all([finger("touchMove", [[fx - 72, fy - 48 - 6 * 12]]), finger("touchEnd", [])]);
    const pinch0 = await viewState(flingPage);
    check(
      pinch0.zoom > beforePinch.zoom * 1.1 && !pinch0.animating,
      `a pinch zooms and never flings (zoom ${beforePinch.zoom} -> ${pinch0.zoom}, animating ${pinch0.animating})`,
    );
    await flingPage.emulateMedia({ reducedMotion: "reduce" });
    await flingPage.waitForTimeout(100);
    const beforeReduced = await viewState(flingPage);
    await flick();
    const still0 = await viewState(flingPage);
    await flingPage.waitForTimeout(150);
    const still1 = await viewState(flingPage);
    check(
      still0.y > beforeReduced.y + 10 && !still0.animating && Math.abs(still1.y - still0.y) < 0.01,
      `with reduced motion the page pans and stops at the lift (y ${beforeReduced.y} -> ${still0.y} -> ${still1.y})`,
    );
    const zr = still1.zoom;
    await fc.send("Input.dispatchMouseEvent", {
      type: "mouseWheel",
      x: fx,
      y: fy,
      deltaX: 0,
      deltaY: -100,
      modifiers: 2,
    });
    const jumped = await viewState(flingPage);
    check(
      Math.abs(jumped.zoom / zr - 1.2) < 0.012 && !jumped.animating,
      `with reduced motion a notch jumps to 1.2x (${zr} -> ${jumped.zoom})`,
    );
    await flingPage.close();

    // a PDF that traps the worker's wasm: the worker restarts, the PDF stays blank, nothing is sent again in a loop
    trapWorker = true;
    const trapErrors = [];
    const trapPage = await start(browser, trapErrors);
    await pickFolder(trapPage, notebook);
    await zoomToPdf(trapPage);
    const restarts = await trapPage.evaluate(() => window.oxnote.workerRestarts());
    check(restarts === 1, `the worker restarts once after the trap (${restarts})`);
    check((await trapPage.evaluate(() => window.oxnote.pdfMode())) === "worker", "PDF tiles stay with the worker");
    for (let i = 0; i < 4; i++) await wheelZoom(trapPage, 0.7, 0.3, i % 2 ? 120 : -120);
    await trapPage.waitForTimeout(1500);
    const later = await trapPage.evaluate(() => window.oxnote.workerRestarts());
    const inFlight = await trapPage.evaluate(() => window.oxnote.tilesInFlight());
    check(later === restarts && inFlight === 0, `the trapped PDF is not sent again (${later} restarts, ${inFlight})`);
    const trapInline = await trapPage.evaluate(() => window.oxnote.viewer().tiles_rendered_inline());
    check(trapInline === 0, `the trapped PDF is never rendered on the main thread (${trapInline})`);
    check(trapErrors.length === 0, `no page errors after the trap${trapErrors.length ? `: ${trapErrors}` : ""}`);
    trapWorker = false;
    await trapPage.close();

    // a copy without its PDF asset: the page opens, the worker gets nothing and the tiles are not asked for forever
    const pdfAsset = nbFiles.find(
      (p) => p.startsWith("assets/") && fs.readFileSync(path.join(nbDir, p)).subarray(0, 4).equals(Buffer.from("%PDF")),
    );
    check(pdfAsset !== undefined, "the test notebook has a PDF asset");
    const noPdfPage = await start(browser, errors);
    await pickFolder(noPdfPage, notebook, { leaveOut: [pdfAsset] });
    check(/^\d+ pages?, /.test(await noPdfPage.textContent("#status")), "a notebook without its PDF opens");
    await noPdfPage.evaluate(() => {
      const v = window.oxnote.viewer();
      const take = v.take_tile_requests.bind(v);
      window.__tileAsks = 0;
      v.take_tile_requests = () => {
        const asks = take();
        if (asks !== "[]") window.__tileAsks++;
        return asks;
      };
    });
    await zoomToPdf(noPdfPage);
    const asksBefore = await noPdfPage.evaluate(() => window.__tileAsks);
    // later frames of the same view (a wheel without delta pans by nothing and redraws)
    await noPdfPage.evaluate(async () => {
      for (let i = 0; i < 10; i++) {
        const wheel = { deltaX: 0, deltaY: 0, cancelable: true, bubbles: true };
        document.getElementById("stage").dispatchEvent(new WheelEvent("wheel", wheel));
        for (let f = 0; f < 3; f++) await new Promise(requestAnimationFrame);
      }
    });
    await noPdfPage.waitForTimeout(500);
    const asksAfter = await noPdfPage.evaluate(() => window.__tileAsks);
    const noPdfInFlight = await noPdfPage.evaluate(() => window.oxnote.tilesInFlight());
    check(asksBefore > 0, `the missing PDF's tiles were asked for (${asksBefore} frames)`);
    check(
      asksAfter === asksBefore && noPdfInFlight === 0,
      `a missing PDF is not asked for again (${asksBefore} -> ${asksAfter} frames, ${noPdfInFlight} in flight)`,
    );
    await noPdfPage.close();

    // M14-1: multi-page memory & scroll-fling measurement (walk pages, wheel scroll + touch fling, record rAF timing
    // and CDP JS heap stats)
    {
      const memPage = await start(browser, errors);
      const mc = await memPage.context().newCDPSession(memPage);
      await mc.send("Performance.enable");
      const heapUsed = async () => {
        const { metrics } = await mc.send("Performance.getMetrics");
        return metrics.find((m) => m.name === "JSHeapUsedSize")?.value ?? 0;
      };
      // extend the test notebook with a second section of 7 extra pages (ink, images, PDF pages) in memory
      const extraAssets = [];
      const extraOps = [];
      let seq = 1;
      let clock = 2_000_000;
      const pushOp = (op) => extraOps.push(JSON.stringify({ seq: seq++, clock: clock++, time: 0, op }));
      const secId = crypto.randomUUID();
      pushOp({ type: "create_section", id: secId, pos: "z0", name: "Synthetic Memory" });
      // borrow an existing ink block from the notebook log so stroke encoding stays exact
      const srcBlocks = nbFiles
        .filter((p) => p.endsWith(".jsonl"))
        .flatMap((p) => fs.readFileSync(path.join(nbDir, p), "utf8").split("\n"))
        .filter((l) => l.includes('"create_block"'))
        .map((l) => JSON.parse(l)).flatMap((s) => [s, ...(s.more ?? [])]).map((s) => s.op)
        .flatMap((op) => op.block ?? []);
      const sampleInk = srcBlocks.find((b) => b.content?.kind === "ink");
      const samplePdf = srcBlocks.find((b) => b.content?.kind === "pdf_page");
      for (let i = 0; i < 5; i++) {
        const pid = crypto.randomUUID();
        pushOp({ type: "create_page", id: pid, section: secId, pos: `a${i}`, title: `Mem Ink ${i + 1}` });
        if (sampleInk) {
          const copies = i === 4 ? 12 : 3;
          for (let c = 0; c < copies; c++) {
            const strokes = sampleInk.content.strokes.map((s) => ({ ...s, id: crypto.randomUUID() }));
            pushOp({
              type: "create_block",
              page: pid,
              pos: `b${String(c).padStart(3, "0")}`,
              block: {
                id: crypto.randomUUID(),
                position: { x: 40, y: 100 + c * 220 },
                content: { kind: "ink", strokes },
              },
            });
          }
        }
      }
      // 1 image page with 4 distinct PNG assets
      const imgPageId = crypto.randomUUID();
      pushOp({ type: "create_page", id: imgPageId, section: secId, pos: "a5", title: "Mem Images" });
      for (let k = 0; k < 4; k++) {
        const buf = await blackPng(memPage, 256 + k * 8);
        const hash = crypto.createHash("sha256").update(buf).digest("hex");
        const aid = crypto.randomUUID();
        extraAssets.push({ path: `assets/${hash.slice(0, 2)}/${hash}`, bytes: [...buf] });
        pushOp({
          type: "add_asset",
          asset: { id: aid, hash: `sha256:${hash}`, size: buf.length, media_type: "image/png" },
        });
        pushOp({
          type: "create_block",
          page: imgPageId,
          pos: `i${k}`,
          block: {
            id: crypto.randomUUID(),
            position: { x: 36 + (k % 2) * 170, y: 96 + Math.floor(k / 2) * 130 },
            content: { kind: "image", asset: aid, size: { width: 160, height: 120 } },
          },
        });
      }
      // 1 PDF page referencing the notebook's PDF document if present
      const pdfPageId = crypto.randomUUID();
      pushOp({ type: "create_page", id: pdfPageId, section: secId, pos: "a6", title: "Mem PDF" });
      if (samplePdf) {
        pushOp({
          type: "create_block",
          page: pdfPageId,
          pos: "p0",
          block: {
            id: crypto.randomUUID(),
            position: { x: 36, y: 96 },
            content: samplePdf.content,
          },
        });
      }
      const extraLog = `${extraOps.join("\n")}\n`;
      const tOpen = Date.now();
      await pickFolder(memPage, notebook, {
        extra: [
          ...extraAssets,
          { path: "log/00000000-0000-4000-8000-0000000000cc/00000000.jsonl", bytes: [...Buffer.from(extraLog)] },
        ],
      });
      const openMs = Date.now() - tOpen;
      const wasmMb = async () => (await memPage.evaluate(() => window.oxnote.wasmBytes())) / 1e6;
      const wasmOpen = await wasmMb();
      const totalPages = await pageCount(memPage);
      check(totalPages >= 8, `multi-page memory notebook opened (${totalPages} pages in ${openMs} ms)`);
      // assets are listed at open and read only for the pages shown
      const expected = [pdfAsset];
      const checkReads = async (stage) => {
        const { reads, fetched } = await memPage.evaluate(() => ({
          reads: window.__oxnoteFs.assetReads,
          fetched: window.oxnote.assetsFetched(),
        }));
        check(
          fetched === expected.length && reads.sort().join() === [...expected].sort().join(),
          `${stage}: read only the ${expected.length} assets shown (${reads.length} reads, ${fetched} fetches)`,
        );
      };
      await checkReads("open");
      const openSync = JSON.parse(await memPage.evaluate(() => window.oxnote.viewer().sync_status("en")));
      check(openSync.problems === 0, `sync status clean: ${openSync.summary}`);
      await checkReads("sync status");
      const imagesRow = await memPage.evaluate(() =>
        [...document.querySelectorAll("#tree .page")].find((e) => e.textContent === "Mem Images")?.dataset.page,
      );
      let peakHeap = await heapUsed();
      for (let i = 0; i < totalPages; i++) {
        await memPage.locator(`#tree .page[data-page="${i}"]`).click();
        await settle(memPage);
        if (i === Number(imagesRow)) expected.push(...extraAssets.map((a) => a.path));
        await checkReads(`page ${i}`);
        peakHeap = Math.max(peakHeap, await heapUsed());
      }
      const decoded = await memPage.evaluate(() => window.oxnote.viewer().images_decoded());
      check(decoded === extraAssets.length, `decoded the four images when shown (${decoded} decodes)`);
      const readsPeak = await memPage.evaluate(() => window.oxnote.assetReadsPeak());
      check(readsPeak > 0 && readsPeak <= 4, `at most 4 assets read at a time (peak ${readsPeak})`);
      // showing the image page again decodes nothing: the decodes stay on the GPU
      await memPage.locator(`#tree .page[data-page="${imagesRow}"]`).click();
      await settle(memPage);
      const decodedAgain = await memPage.evaluate(() => window.oxnote.viewer().images_decoded());
      check(decodedAgain === decoded, `an image page shown again decodes nothing (${decoded} -> ${decodedAgain})`);
      const unsaved = await memPage.evaluate(() => window.oxnote.viewer().changed_files());
      const saveOff = await memPage.isDisabled("#save");
      check(unsaved.length === 0 && saveOff, `assets read while browsing are nothing to save (${unsaved.join(", ")})`);

      // scroll + touch fling on the first page (tall PDF + ink) while recording rAF frame deltas
      await memPage.locator('#tree .page[data-page="0"]').click();
      await settle(memPage);
      await memPage.evaluate(() => {
        window.__rafDeltas = [];
        window.__rafStop = false;
        let prev = performance.now();
        const tick = (now) => {
          window.__rafDeltas.push(now - prev);
          prev = now;
          if (!window.__rafStop) requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
      });
      const mb2 = await memPage.locator("#canvas").boundingBox();
      const [mx, my] = [mb2.x + mb2.width * 0.5, mb2.y + mb2.height * 0.5];
      const yBefore = (await viewState(memPage)).y;
      for (let i = 0; i < 12; i++) {
        await mc.send("Input.dispatchMouseEvent", {
          type: "mouseWheel",
          x: mx,
          y: my,
          deltaX: 0,
          deltaY: i < 6 ? 120 : -120,
          modifiers: 0,
        });
        await memPage.waitForTimeout(25);
      }
      // pen hover once so touch pans & flings
      await mouse(mc, "mouseMoved", mx, my, { pointerType: "pen", buttons: 0, button: "none" });
      await memPage.waitForTimeout(400);
      const mFinger = (type, points) =>
        mc.send("Input.dispatchTouchEvent", { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
      await mFinger("touchStart", [[mx, my + 108]]);
      for (let i = 1; i < 14; i++) {
        await mFinger("touchMove", [[mx, my + 108 - i * 14]]);
        await memPage.waitForTimeout(8);
      }
      await Promise.all([mFinger("touchMove", [[mx, my + 108 - 14 * 14]]), mFinger("touchEnd", [])]);
      await settled(memPage, 3000);
      const yAfter = (await viewState(memPage)).y;
      const deltas = await memPage.evaluate(() => {
        window.__rafStop = true;
        return window.__rafDeltas.slice(1);
      });
      const steadyHeap = await heapUsed();
      peakHeap = Math.max(peakHeap, steadyHeap);
      const sorted = [...deltas].sort((a, b) => a - b);
      const pctOf = (p) => sorted[Math.max(0, Math.ceil((sorted.length * p) / 100) - 1)] ?? 0;
      console.log(
        `  memory/scroll (${totalPages} pages): open ${openMs} ms, jsHeap peak ${(peakHeap / 1e6).toFixed(1)} MB, ` +
          `steady ${(steadyHeap / 1e6).toFixed(1)} MB, rAF p50 ${pctOf(50).toFixed(1)} ms ` +
          `p95 ${pctOf(95).toFixed(1)} ms max ${pctOf(100).toFixed(1)} ms (n=${sorted.length}), ` +
          `wasm memory ${wasmOpen.toFixed(1)} MB after open, ${(await wasmMb()).toFixed(1)} MB after the walk`,
      );
      check(
        yAfter > yBefore + 10 && sorted.length > 0 && peakHeap > 0,
        `multi-page scroll and fling completed (y ${yBefore.toFixed(1)} -> ${yAfter.toFixed(1)}, ${sorted.length} rAFs)`,
      );
      // Scrolling brings the first page's embedded JPEG into view.
      expected.push(image);
      await checkReads("after fling");
      const changes = await memPage.evaluate(() => window.oxnote.viewer().changed_files());
      check(changes.length === 0, `nothing to save after fling (${changes})`);
      // CDP excludes wasm linear memory. Bound both independently on this small fixture.
      check(peakHeap <= 16 * 1024 * 1024, "JS heap stayed within 16 MiB");
      check(wasmOpen > 0 && (await wasmMb()) <= 32, "wasm memory stayed within 32 MB");

      await memPage.close();

      // M19-6
      const budgetPage = await start(browser, errors);
      const { log, asset } = budgetPages({ ink: sampleInk, pdf: samplePdf, png: await blackPng(budgetPage) });
      const pick = () =>
        pickFolder(budgetPage, notebook, {
          extra: [
            asset,
            { path: "log/00000000-0000-4000-8000-0000000000dd/00000000.jsonl", bytes: [...Buffer.from(log)] },
          ],
        });
      await pick();
      await openedOnce(budgetPage, check, pick);
      await hostBudgets(budgetPage, check, await budgetPage.context().newCDPSession(budgetPage));
      await preparedInSteps(budgetPage, check, await blackPng(budgetPage));
      await inputDuringSwitch(budgetPage, check);
      await framesOfSwitch(budgetPage, check);
      await firstTouch(budgetPage, check);
      await strokesBesideInput(budgetPage, check);
      await placesInPauses(budgetPage, check);
      await tipDuringSwitch(budgetPage, check);
      await syncPanelWhileDrawing(budgetPage, check);
      await commandsDuringSwitch(budgetPage, check);
      const ops = nbFiles.filter((p) => p.endsWith(".jsonl")).map((p) => fs.readFileSync(path.join(nbDir, p), "utf8"));
      const pages = [...ops, log].join("").matchAll(/"type":"create_page","id":"([^"]+)"/g);
      const steps = JSON.parse(log.split("\n").find((l) => l.includes('"Budget steps"'))).op.id;
      await deletedWhilePrepared(budgetPage, check, [...pages].map((m) => m[1]), steps);
      await budgetPage.close();
    }

    // web/pkg from an older build than the page (cargo build does not build it)
    oldPkg = "hover_end";
    const oldPage = await browser.newPage();
    oldPage.on("pageerror", (e) => errors.push(`old pkg: ${e}`));
    await oldPage.goto(`http://127.0.0.1:${server.address().port}/web/index.html?webgl`);
    await oldPage.waitForFunction(() => document.getElementById("status").textContent !== "Loading…", null, {
      timeout: 20000,
    });
    const told = await oldPage.textContent("#status");
    check(/older.*build-web\.sh/.test(told), `an outdated web/pkg is named: ${told}`);
    check(await oldPage.evaluate(() => window.oxnote === undefined), "the page does not start with it");
    oldPkg = null;
    await oldPage.close();

    check(errors.length === 0, `no page errors${errors.length ? `: ${errors.join(" | ")}` : ""}`);
    const html = fs.readFileSync(path.join(repo, "web", "index.html"), "utf8");
    check(/<link rel="icon"/.test(html), "index.html declares an icon, so browsers do not ask for /favicon.ico");
    check(missing.length === 0, `the server was asked for no missing file${missing.length ? `: ${missing.join(" ")}` : ""}`);
  } finally {
    const { chosen } = require("./shell.js");
    if (process.env.CASE) check(chosen.any, `CASE=${process.env.CASE} is the name of something that ran`);
    await browser.close();
    server.close();
  }
});
