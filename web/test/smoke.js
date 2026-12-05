// Browser smoke test of the web viewer (CI and by hand): serves the repo, opens web/index.html?webgl in headless
// Chromium, opens a OneNote fixture folder and a notebook folder (through a stubbed directory picker, fs-stub.js),
// checks that pages render, draws a stroke, saves it and checks that the saved log brings it back. The notebook
// folder on disk is never written. Needs `sh scripts/build-web.sh` first.
// Usage: node smoke.js <repo> <notebook folder relative to repo> [screenshot dir]
const http = require("http");
const fs = require("fs");
const path = require("path");
const { chromium } = require("playwright");

const [repo, notebook, shots] = process.argv.slice(2);
const types = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
const server = http.createServer((req, res) => {
  const p = path.join(repo, decodeURIComponent(new URL(req.url, "http://x").pathname));
  if (!p.startsWith(repo) || !fs.existsSync(p) || fs.statSync(p).isDirectory()) {
    res.writeHead(404);
    return res.end();
  }
  res.writeHead(200, { "content-type": types[path.extname(p)] || "application/octet-stream" });
  fs.createReadStream(p).pipe(res);
});
const walk = (d) =>
  fs.readdirSync(d, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(d, e.name)) : [path.join(d, e.name)]));

function check(ok, what) {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}`);
  if (!ok) process.exitCode = 1;
}

async function open(page, dir) {
  const base = path.join(repo, dir);
  const files = walk(base).map((f) => ({
    url: `/${path.relative(repo, f)}`,
    path: `${path.basename(base)}/${path.relative(base, f)}`,
  }));
  await page.evaluate(async (files) => {
    const list = [];
    for (const f of files) {
      const buf = await (await fetch(f.url)).arrayBuffer();
      list.push({ path: f.path, file: new File([buf], f.path.split("/").pop()) });
    }
    await window.oxnote.open(list);
  }, files);
  await page.waitForTimeout(2000);
}

// seeds the stubbed directory picker with every file under dir (files saved earlier stay), then opens it the way a
// user does: the Open folder button, showDirectoryPicker, read-write so Save works
async function pickFolder(page, dir) {
  const base = path.join(repo, dir);
  const files = walk(base).map((f) => ({
    url: `/${path.relative(repo, f)}`,
    path: `${path.basename(base)}/${path.relative(base, f)}`,
  }));
  await page.evaluate(async (files) => {
    const list = [];
    for (const f of files) list.push({ path: f.path, bytes: new Uint8Array(await (await fetch(f.url)).arrayBuffer()) });
    window.__oxnoteFs.seed(list);
    document.getElementById("status").textContent = "";
  }, files);
  await page.click("label:has(#pick-folder)");
  await page.waitForFunction(() => /pages/.test(document.getElementById("status").textContent), null, {
    timeout: 30000,
  });
  await page.waitForTimeout(1000);
}

// presses Save and returns what it wrote as {path relative to the picked folder: text}, then forgets it
async function saveAndRead(page) {
  await page.click("#save");
  await page.waitForFunction(() => /^sav(ed \d+ files|ing failed)/.test(document.getElementById("status").textContent));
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

// share of canvas pixels that are not white, from a screenshot (a WebGL canvas cannot be read back after present)
async function inked(page) {
  const png = (await page.locator("#canvas").screenshot()).toString("base64");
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

server.listen(0, async () => {
  const browser = await chromium.launch({ args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] });
  try {
    const page = await browser.newPage({ viewport: { width: 1200, height: 800 } });
    await page.addInitScript({ path: path.join(__dirname, "fs-stub.js") });
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
    await page.goto(`http://127.0.0.1:${server.address().port}/web/index.html?webgl`);
    await page.waitForFunction(() => /ready|no WebGPU/.test(document.getElementById("status").textContent), null, {
      timeout: 60000,
    });
    const ready = await page.textContent("#status");
    check(ready.startsWith("ready"), `viewer starts: ${ready}`);

    await open(page, "testdata/onenote-rs/New Section Group");
    const status = await page.textContent("#status");
    check(/^3 pages/.test(status), `OneNote folder opens: ${status}`);
    const onenote = await inked(page);
    check(onenote > 0.0003, `first OneNote page is drawn (${(onenote * 100).toFixed(2)} % inked)`);

    await pickFolder(page, notebook);
    check(/pages/.test(await page.textContent("#status")), "notebook folder opens");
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
    check(changed.length === 1 && /\/log\/[0-9a-f-]{36}\/\d+\.jsonl$/.test(changed[0]), `edit is in this browser's log: ${changed}`);

    const written = await saveAndRead(page);
    const paths = Object.keys(written);
    check(paths.length === 1 && /^log\/[0-9a-f-]{36}\/00000000\.jsonl$/.test(paths[0]), `save writes this browser's log: ${paths}`);
    const ops = written[paths[0]].trim().split("\n").map((l) => JSON.parse(l).op.type);
    check(ops.includes("add_strokes") || ops.includes("create_block"), `the saved log holds the stroke: ${ops}`);
    check(await page.isDisabled("#save"), "save is disabled after saving");
    check((await page.evaluate(() => window.oxnote.viewer().changed_files())).length === 0, "nothing left to save");
    await pickFolder(page, notebook); // the stub folder now holds the saved log
    const reopened = await inked(page);
    check(reopened >= after * 0.9, "the saved stroke is there after reopening the folder");
    check(reopened > before, `reopened page has more ink than before the stroke (${(reopened * 100).toFixed(2)} %)`);

    if (shots) await page.screenshot({ path: path.join(shots, "smoke.png") });
    check(errors.length === 0, `no page errors${errors.length ? `: ${errors.join(" | ")}` : ""}`);
  } finally {
    await browser.close();
    server.close();
  }
});
