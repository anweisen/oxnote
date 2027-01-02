// The page in the Safari of an iPhone simulator, which draws it on below its own floating bar. Playwright's WebKit has
// neither that bar nor the iOS rules of shell.css. macOS with Xcode:
//   node ios.js <repo> <folder for the pictures>
// Nothing drives Safari from outside: the page asks this server what to do next. Each state is a picture of the whole
// screen, in which what lies beside the bar must be what ends the screen. Without a notebook: the simulator of a hosted
// runner takes 15 s for a picture of one, and Safari gives up on the page. A colour stands for the paper.
const { execFileSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");

const [repo, shots] = process.argv.slice(2).map((p) => path.resolve(p));
const types = { ".css": "text/css", ".ttf": "font/ttf", ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm",
  ".svg": "image/svg+xml", ".png": "image/png" };
let udid = "";
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const simctl = (...args) => execFileSync("xcrun", ["simctl", ...args], { encoding: "utf8", timeout: 300000 });

// asks for the next step, runs it and says what came of it
const client = `<script type="module">
for (;;) {
  const step = await (await fetch("/step")).text();
  let said;
  try { said = { value: await (0, eval)("(async () => {" + step + "})()") }; } catch (e) { said = { error: String(e) }; }
  await fetch("/said", { method: "POST", body: JSON.stringify(said) });
}
</script>`;
let ask = null;
let waiting = null;
let answer = null;
const give = () => {
  if (ask === null || !waiting) return;
  waiting.end(ask);
  ask = waiting = null;
};
const server = http.createServer((req, res) => {
  const name = decodeURIComponent(new URL(req.url, "http://x").pathname);
  res.setHeader("cache-control", "no-store");
  if (name === "/step") {
    waiting = res;
    return give();
  }
  if (name === "/said") {
    let body = "";
    req.on("data", (part) => (body += part));
    return req.on("end", () => {
      res.end();
      answer?.(JSON.parse(body));
    });
  }
  const file = path.join(repo, name);
  if (!file.startsWith(repo + path.sep) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) return res.writeHead(404).end();
  res.setHeader("content-type", types[path.extname(file)] ?? "application/octet-stream");
  if (name === "/web/index.html") return res.end(fs.readFileSync(file, "utf8").replace("</body>", client + "</body>"));
  fs.createReadStream(file).pipe(res);
});
// a hosted runner can stand still for more than a minute
async function run(step, ms = 240000) {
  const said = await new Promise((done, failed) => {
    const late = setTimeout(() => failed(new Error(`no answer from the page to: ${step.slice(0, 80)}`)), ms);
    answer = (said) => (clearTimeout(late), done(said));
    ask = step;
    give();
  });
  if (said.error) throw new Error(said.error);
  return said.value;
}

// the screen as {at(x, y)} in points: the middle colour of the 5 by 5 around it
function picture(name, scale) {
  const [png, bmp] = [path.join(shots, `${name}.png`), path.join(shots, `${name}.bmp`)];
  simctl("io", udid, "screenshot", "--mask=ignored", png);
  execFileSync("sips", ["-s", "format", "bmp", png, "--out", bmp]);
  const data = fs.readFileSync(bmp);
  fs.rmSync(bmp);
  const [start, width, rows, bytes] = [data.readUInt32LE(10), data.readInt32LE(18), data.readInt32LE(22), data.readUInt16LE(28) / 8];
  const line = Math.ceil((width * bytes) / 4) * 4;
  const height = Math.abs(rows);
  const sum = createHash("sha256");
  // without the clock
  for (let y = Math.round(60 * scale); y < height; y++) {
    const from = start + (rows > 0 ? height - 1 - y : y) * line;
    sum.update(data.subarray(from, from + width * bytes));
  }
  return {
    sum: sum.digest("hex"),
    at(x, y) {
      const near = [[], [], []];
      for (let dy = -2; dy <= 2; dy++) for (let dx = -2; dx <= 2; dx++) {
        const [px, py] = [Math.round((x + dx) * scale), Math.round((y + dy) * scale)];
        const from = start + (rows > 0 ? height - 1 - py : py) * line + px * bytes;
        for (let i = 0; i < 3; i++) near[i].push(data[from + i]);
      }
      return near.map((all) => all.sort((a, b) => a - b)[12]).reverse();
    },
  };
}

// a finger on the tools that stays down until their menu is there; the page has none without a notebook
const HOLD = `
  const dock = document.getElementById("dock");
  const finger = (type, buttons) => dock.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, composed: true,
    pointerId: 77, pointerType: "touch", isPrimary: true, button: 0, buttons, width: 20, height: 20, clientX: 200, clientY: 70 }));
  finger("pointerdown", 1);
  for (let i = 0; i < 100 && !document.getElementById("menu"); i++) await new Promise((done) => setTimeout(done, 100));
  finger("pointerup", 0);
  if (!document.getElementById("menu")) throw new Error("no menu");`;
const READY = `while (!window.oxnote?.viewer?.()) {
    if (!document.getElementById("failed").hidden) throw new Error(document.getElementById("failed").textContent);
    await new Promise((done) => setTimeout(done, 100));
  }
  document.head.append(Object.assign(document.createElement("style"), { textContent:
    ":root { --panel: #2f9e44 !important; --rail: #1971c2 !important }" +
    "#stage { background: #e8590c } #canvas, #hint { visibility: hidden }" }));`;
const click = (id) => `document.getElementById("${id}").click();`;
// what shows a state, what is on the page then, what ends it
const states = [
  ["page", "", "#stage", ""],
  ["menu of a long press", HOLD, "#menu", 'window.dispatchEvent(new Event("blur"));'],
  ["page list", click("navigation"), "#pane", click("navigation")],
  // its button is only there with a notebook
  ["sync panel", 'document.getElementById("sync").dataset.place = "whole"; document.getElementById("sync").hidden = false;', "#sync", 'document.getElementById("sync").hidden = true;'],
  ["settings", click("settings-button"), "#settings[open]", click("close-settings")],
  ["page after the settings", "", "#stage", ""],
  ["question", 'document.getElementById("ask").showModal();', "#ask[open]", 'document.getElementById("ask").close();'],
  ["page again", "", "#stage", ""],
  ["settings again", click("settings-button"), "#settings[open]", click("close-settings")],
  ["page at last", "", "#stage", ""],
];

function start() {
  simctl("boot", udid);
  simctl("bootstatus", udid, "-b");
}

// a simulator that has just started may take longer than simctl waits, and some never answer until they start again
async function open(url) {
  for (let tried = 1; ; tried++) {
    try {
      return simctl("openurl", udid, url);
    } catch (e) {
      if (tried === 15) throw e;
      if (tried % 5) {
        await sleep(10000);
        continue;
      }
      console.log("the simulator does not answer, it starts again");
      simctl("shutdown", udid);
      start();
    }
  }
}

async function main() {
  fs.mkdirSync(shots, { recursive: true });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const { devices } = JSON.parse(simctl("list", "devices", "available", "-j"));
  const [system, phone] = Object.entries(devices)
    .flatMap(([system, all]) => all.filter((d) => /^iPhone \d+e?$/.test(d.name)).map((d) => [system.split(".").pop(), d]))
    .filter(([system]) => /^iOS-(2[6-9]|[3-9]\d)/.test(system))
    .sort(([a], [b]) => a.localeCompare(b, "en", { numeric: true })).at(-1) ?? [];
  if (!phone) throw new Error("no iPhone simulator with iOS 26 or newer");
  console.log(`${phone.name}, ${system}`);
  udid = phone.udid;
  if (phone.state !== "Booted") start();
  const url = `http://127.0.0.1:${server.address().port}/web/index.html`;
  await open(url);

  await run(READY, 300000);
  // a tip of Safari lies over its bar the first time
  await sleep(4000);
  simctl("terminate", udid, "com.apple.mobilesafari");
  waiting = null;
  await open(url);
  await run(READY, 300000);
  const size = await run(`const probe = document.body.appendChild(document.createElement("i"));
    const px = (height) => (probe.style.cssText = "position:absolute;height:" + height, probe.getBoundingClientRect().height);
    const size = { scale: devicePixelRatio, width: screen.width, height: screen.height, inner: innerHeight, dvh: px("100dvh"), lvh: px("100lvh"),
      top: px("env(safe-area-inset-top)"), bottom: px("env(safe-area-inset-bottom)"), beyond: px("var(--beyond)") };
    probe.remove();
    return size;`);
  console.log(JSON.stringify(size));
  let failed = 0;
  let first = null;
  let before = "";
  let plain = "";
  for (const [name, show, what, hide] of states) {
    await run(show);
    await sleep(1500);
    const [there, scrolled, menus] = await run(`return [!!document.querySelector("${what}")?.getClientRects().length, scrollY,
      document.querySelectorAll("#menu").length]`);
    if (!there || scrolled || menus !== +(what === "#menu")) {
      failed++;
      console.log(`FAIL ${name}: there ${there}, the document is scrolled by ${scrolled}, menus ${menus}`);
    }
    // each state looks different from the one before, and only the page like the page. The simulator can stand still
    // for half a minute while Settings opens or closes, whatever the page does (2027-01-02, seen with older builds too)
    let screen = picture(name.replaceAll(" ", "-"), size.scale);
    const old = () => screen.sum === before || (what !== "#stage" && screen.sum === plain);
    for (let waited = 1; old(); waited++) {
      if (waited > 30) throw new Error(name + ": its picture never came");
      await sleep(2000);
      screen = picture(name.replaceAll(" ", "-"), size.scale);
      console.log(`${name}: nothing new was drawn, picture ${waited + 1}`);
    }
    before = screen.sum;
    plain ||= before;
    // scripts may hear 0 while Safari shows the document scrolled: only the picture tells
    const top = Array.from({ length: 30 }, (_, i) => screen.at(size.width - 5, 60 + 5 * i).join());
    if (what === "#stage" && String(first ??= top) !== String(top)) {
      failed++;
      console.log(`FAIL ${name}: the bars are not where they were first`);
    }
    for (const x of [5, size.width - 5]) {
      // above the floating bar, and at the end of the screen, where the bar throws a shadow: the same colour, darker
      const [above, end] = [screen.at(x, size.height - 110), screen.at(x, size.height - 5)];
      const light = Math.max(...end) / Math.max(...above, 1);
      const ok = light > 0.6 && light < 1.1 && above.every((c, i) => Math.abs(c * light - end[i]) <= 12);
      failed += !ok;
      console.log(`${ok ? "ok  " : "FAIL"} ${name}, x ${x}: ${above} above the bar, ${end} at the end of the screen`);
    }
    await run(hide);
    await sleep(700);
  }
  return failed;
}

main().then((failed) => process.exit(failed ? 1 : 0), (e) => {
  console.error(e);
  try {
    simctl("io", udid, "screenshot", path.join(shots, "failed.png"));
  } catch {}
  process.exit(1);
});
