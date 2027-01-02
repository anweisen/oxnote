// What a worker must not do to the canvas and a switch must not miss (`ONLY=faults`; `CASE`: only the cases with this in
// their name): workers without a picture or an answer, new contexts that fail, input at the worst moment, pictures that
// are still missing, heavy frames.
const fs = require("node:fs");
const path = require("node:path");
const { quiet, PAGE_ONLY, THROTTLE_INIT, CAPTURE_OFFSCREEN_INIT, turned } = require("./beat.js");
const { chosen } = require("./shell.js");

// init script that counts the beat workers alive
const COUNT_WORKERS_INIT = () => {
  const Real = window.Worker;
  window.__beatWorkers = 0;
  window.Worker = class extends Real {
    constructor(url, options) {
      super(url, options);
      this.beat = String(url).includes("beat-worker");
      if (this.beat) window.__beatWorkers++;
    }
    terminate() {
      if (this.beat) window.__beatWorkers--;
      this.beat = false;
      super.terminate();
    }
  };
};

module.exports = Object.assign(faultChecks, { COUNT_WORKERS_INIT });

async function faultChecks({
  browser,
  start,
  check,
  pickFolder,
  notebook,
  penStroke,
  changedPixels,
  repo,
  setBeatRoute,
}) {
  const errors = [];
  const direct = (page) =>
    page.waitForFunction(
      () => window.oxnote.presenter.stats().mode === "direct" && !window.oxnote.presenter.stats().switching,
      null,
      { timeout: 15000 },
    );
  const shot = (page) => page.locator("#canvas").screenshot({ style: PAGE_ONLY });
  const drawsStill = async (page, name) => {
    await quiet(page);
    const before = await shot(page);
    await penStroke(page, 0.3, 0.5);
    await quiet(page);
    const px = await changedPixels(page, before, await shot(page));
    check(px > 50, `${name}: a stroke shows (${px} px)`);
    const workers = await page.evaluate(() => window.__beatWorkers);
    check(workers === 0, `${name}: no worker is left (${workers})`);
  };
  const workerWith = (code) =>
    setBeatRoute((req, res, filePath, fs) => {
      if (!filePath.endsWith("beat-worker.js")) return null;
      res.end(code + fs.readFileSync(filePath, "utf8"));
      return true;
    });
  const startOnly = (query = "", init = []) =>
    start(browser, errors, query, [THROTTLE_INIT, COUNT_WORKERS_INIT, ...init]);
  const opened = async (query = "", init = []) => {
    const page = await startOnly(query, init);
    await pickFolder(page, notebook);
    await quiet(page);
    return page;
  };
  const go = (page, to) => page.evaluate((to) => window.oxnote.presenter.go(to), to);

  const cases = {
    async "scrolled in the moment it goes over"(name) {
      const page = await opened();
      await page.evaluate(() => {
        const v = window.oxnote.viewer();
        const commit = v.commit_switch.bind(v);
        v.commit_switch = (...a) => {
          delete v.commit_switch;
          const did = commit(...a);
          // the canvas that goes has a frame to come yet
          const init = { deltaY: 40, clientX: 300, clientY: 400, bubbles: true, cancelable: true };
          document.getElementById("canvas").dispatchEvent(new WheelEvent("wheel", init));
          return did;
        };
      });
      for (const to of ["worker", "direct"]) {
        if (to === "worker") check(await go(page, to), `${name}: to the ${to}`);
        else await go(page, to);
        await page.waitForTimeout(300);
        const at = () => page.evaluate(() => window.oxnote.viewer().view_state());
        const before = await at();
        const shown = await shot(page);
        await page.mouse.move(300, 400);
        await page.mouse.wheel(0, 150);
        await page.waitForTimeout(500);
        await quiet(page);
        const px = await changedPixels(page, shown, await shot(page));
        check(px > 50 && (await at()) !== before, `${name}: it scrolls on, ${to} (${px} px)`);
      }
      return page;
    },
    async "a script that did not load"(name) {
      const page = await opened();
      let failed = 0;
      await page.route("**/beat-worker.js", (route) => (failed++ ? route.continue() : route.abort()));
      const seen = await page.evaluate(async () => {
        const { presenter } = window.oxnote;
        const said = await presenter.go("worker").then(() => "went", () => "refused");
        return { said, busy: presenter.busy() };
      });
      check(seen.said === "refused" && !seen.busy, `${name}: it is over (${JSON.stringify(seen)})`);
      await go(page, "worker");
      const { mode } = await page.evaluate(() => window.oxnote.presenter.stats());
      check(mode === "worker", `${name}: the next switch works (${mode})`);
      // the browser reports the request that was refused
      const at = errors.findIndex((e) => e.includes("net::ERR_FAILED"));
      if (at >= 0) errors.splice(at, 1);
      return page;
    },
    async "the first canvas"(name) {
      const page = await opened();
      await page.evaluate(() => (window.__first = new WeakRef(document.querySelector("#canvas"))));
      await go(page, "worker");
      await quiet(page);
      const cdp = await page.context().newCDPSession(page);
      let kept = true;
      for (let i = 0; kept && i < 20; i++) {
        await page.waitForTimeout(100);
        await cdp.send("HeapProfiler.collectGarbage");
        kept = await page.evaluate(() => window.__first.deref() !== undefined);
      }
      check(!kept, `${name}: it goes after a switch, with its context`);
      return page;
    },
    async "a worker without a bitmaprenderer"(name) {
      workerWith("OffscreenCanvas.prototype.getContext = () => null;\n");
      const page = await opened();
      await go(page, "worker");
      await direct(page);
      await drawsStill(page, name);
      return page;
    },
    async "a worker that says nothing"(name) {
      workerWith("self.postMessage = () => {};\n");
      const page = await opened();
      await go(page, "worker");
      setBeatRoute(null);
      await direct(page);
      await drawsStill(page, name);
      return page;
    },
    async "a worker that falls silent"(name) {
      workerWith(`
const post = self.postMessage.bind(self);
let left = 14;
self.postMessage = (m) => left-- > 0 && post(m);
`);
      const page = await opened();
      await go(page, "worker");
      setBeatRoute(null);
      const { mode } = await page.evaluate(() => window.oxnote.presenter.stats());
      check(mode === "worker", `${name}: it worked at first (${mode})`);
      for (let i = 0; i < 4; i++) await penStroke(page, 0.25 + i * 0.05, 0.4);
      await direct(page);
      await drawsStill(page, name);
      return page;
    },
    async "press and lift while the worker takes the picture"(name) {
      workerWith(`
const post = self.postMessage.bind(self);
self.postMessage = (m) => setTimeout(post, 150, m);
`);
      const page = await opened();
      const before = await shot(page);
      await page.evaluate(() => {
        window.oxnote.setTool("hand");
        // ink of each picture that goes to the worker; the first one is met by a press and a lift
        window.__sent = [];
        const real = Worker.prototype.postMessage;
        Worker.prototype.postMessage = function (m, ...rest) {
          if (m?.bitmap) {
            const c = document.createElement("canvas");
            [c.width, c.height] = [m.bitmap.width, m.bitmap.height];
            const g = c.getContext("2d");
            g.drawImage(m.bitmap, 0, 0);
            const px = g.getImageData(0, 0, c.width, c.height).data;
            let ink = 0;
            for (let i = 0; i < px.length; i += 4) if (px[i + 3] > 200 && px[i] < 150) ink++;
            if (!window.__sent.length) {
              const at = document.getElementById("stage").getBoundingClientRect();
              const point = (type, buttons) =>
                document.getElementById("canvas").dispatchEvent(
                  new PointerEvent(type, {
                    pointerId: 1,
                    pointerType: "mouse",
                    button: 0,
                    buttons,
                    clientX: at.x + 300,
                    clientY: at.y + 300,
                    bubbles: true,
                  }),
                );
              setTimeout(() => point("pointerdown", 1), 100);
              setTimeout(() => point("pointerup", 0), 260);
            }
            window.__sent.push(ink);
          }
          return real.call(this, m, ...rest);
        };
      });
      await go(page, "worker");
      await quiet(page);
      const sent = await page.evaluate(() => window.__sent);
      check(sent.length > 1 && sent.every((ink) => ink > 50), `${name}: no picture is blank (ink ${sent})`);
      const px = await changedPixels(page, before, await shot(page));
      check(px < 60, `${name}: the page looks as before (${px} px differ)`);
      return page;
    },
    async "PDF pages and pictures, with a pan meanwhile"(name) {
      const page = await opened();
      await page.click("#fit");
      await quiet(page);
      for (const to of ["worker", "direct"]) {
        const wrong = await page.evaluate(async (to) => {
          const { presenter, quiet, viewer } = window.oxnote;
          const v = viewer();
          const step = v.step_switch.bind(v);
          let pictures = 0;
          v.step_switch = (...a) => {
            const did = step(...a);
            if (did === "picture" && ++pictures === 2) {
              v.pan(0, -40);
              window.oxnote.setTool("hand");
            }
            return did;
          };
          const pixels = () => {
            const from = document.getElementById("canvas");
            const c = document.createElement("canvas");
            [c.width, c.height] = [from.width, from.height];
            const g = c.getContext("2d");
            g.drawImage(from, 0, 0);
            return g.getImageData(0, 0, c.width, c.height).data;
          };
          await presenter.go(to);
          const first = pixels();
          delete v.step_switch;
          await new Promise((done) => setTimeout(done, 500));
          while (!quiet()) await new Promise((done) => setTimeout(done, 20));
          // what the browser has painted is gone from a canvas on the page
          if (to === "direct") v.frame(performance.now(), 0);
          const last = pixels();
          let wrong = first.length === last.length ? 0 : Infinity;
          for (let i = 0; i < last.length; i += 4) if (Math.abs(first[i] - last[i]) > 24) wrong++;
          return wrong;
        }, to);
        check(wrong < 60, `${name}: at the swap to ${to} all of it is there (${wrong} px come later)`);
      }
      return page;
    },
    async "PDF pages that do not come"(name) {
      const page = await opened();
      await page.setViewportSize({ width: 1150, height: 860 });
      await page.click("#fit");
      await quiet(page);
      await page.evaluate(() => {
        window.__held = [];
        const post = Worker.prototype.postMessage;
        Worker.prototype.postMessage = function (m, ...a) {
          if (m?.type === "render" && window.__held) window.__held.push(() => post.call(this, m, ...a));
          else post.call(this, m, ...a);
        };
        window.oxnote.viewer().zoom_at(3.2, 350, 112);
        window.oxnote.setTool("hand");
      });
      await page.waitForTimeout(500);
      const early = await page.evaluate(() => {
        window.__going = window.oxnote.presenter.go("worker");
        return Promise.race([window.__going, new Promise((done) => setTimeout(done, 1500, "waits"))]);
      });
      check(early === "waits", `${name}: pages less sharp than on screen do not go over (${early})`);
      const went = await page.evaluate(() => {
        const held = window.__held;
        window.__held = null;
        held.forEach((send) => send());
        return window.__going;
      });
      check(went, `${name}: once they are there, it goes over`);
      return page;
    },
    async "PDF pages without a worker"(name) {
      for (const query of ["&pdf=inline", ""]) {
        const page = await opened(query);
        await page.click("#fit");
        await quiet(page);
        if (!query)
          await page.evaluate(() => {
            const real = Worker.prototype.postMessage;
            Worker.prototype.postMessage = function (m, ...a) {
              real.call(this, m, ...a);
              if (m?.type === "render") setTimeout(() => this.onerror?.(new ErrorEvent("error", { message: "simulated" })));
            };
          });
        const went = [await go(page, "worker"), await go(page, "direct")];
        const mode = await page.evaluate(() => window.oxnote.pdfMode());
        check(went.every(Boolean) && mode === "inline", `${name}${query}: there and back (${went}, ${mode})`);
        if (!query) return page;
        await page.close();
      }
    },
    // two pictures of 20 MB: the file of the first one goes when the second one is read
    async "a file that is no longer in memory"(name) {
      const page = await startOnly();
      const root = path.join(repo, notebook);
      const files = fs.readdirSync(root, { recursive: true }).filter((f) => fs.statSync(path.join(root, f)).isFile());
      await page.evaluate(
        async ([files, root]) => {
          const file = (path, parts) => ({ path: `smoke.oxnote/${path}`, file: new File(parts, path.split("/").pop()) });
          const read = async (f) => file(f, [await (await fetch(`/${root}/${f}`)).arrayBuffer()]);
          const list = await Promise.all(files.map(read));
          const id = () => crypto.randomUUID();
          const [section, page] = [id(), id()];
          const ops = [
            { type: "create_section", id: section, pos: "a9", name: "Pictures" },
            { type: "create_page", id: page, section, pos: "a0", title: "Two pictures" },
          ];
          for (const [i, color] of ["#c00", "#00c"].entries()) {
            const c = new OffscreenCanvas(300, 200);
            const g = c.getContext("2d");
            g.fillStyle = color;
            g.fillRect(0, 0, 300, 200);
            const bytes = new Uint8Array(20 << 20);
            bytes.set(new Uint8Array(await (await c.convertToBlob({ type: "image/png" })).arrayBuffer()));
            const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
            const hash = [...digest].map((b) => b.toString(16).padStart(2, "0")).join("");
            const asset = { id: id(), hash: `sha256:${hash}`, size: bytes.length, media_type: "image/png" };
            const content = { kind: "image", asset: asset.id, size: { width: 150, height: 100 } };
            const block = { id: id(), position: { x: 40 + i * 170, y: 120 }, content };
            ops.push({ type: "add_asset", asset }, { type: "create_block", page, pos: `a${i}`, block });
            list.push(file(`assets/${hash.slice(0, 2)}/${hash}`, [bytes]));
          }
          const lines = ops.map((op, i) => JSON.stringify({ seq: i + 1, clock: 3_000_000 + i, time: 0, op }));
          const log = "log/00000000-0000-4000-8000-0000000000dd/00000000.jsonl";
          list.push(file(log, [lines.map((l) => `${l}\n`).join("")]));
          await window.oxnote.open(list);
          (await import("./tree.js")).foldAll(false);
        },
        [files, notebook],
      );
      await page.locator("#tree .page", { hasText: /^Two pictures$/ }).click();
      await quiet(page);
      const colours = () =>
        page.evaluate(() => {
          const from = document.getElementById("canvas");
          const c = document.createElement("canvas");
          [c.width, c.height] = [from.width, from.height];
          const g = c.getContext("2d");
          g.drawImage(from, 0, 0);
          const px = g.getImageData(0, 0, c.width, c.height).data;
          let [red, blue] = [0, 0];
          for (let i = 0; i < px.length; i += 4) {
            if (px[i] > 180 && px[i + 2] < 40) red++;
            if (px[i + 2] > 180 && px[i] < 40) blue++;
          }
          return [red, blue];
        });
      const before = await page.evaluate(() => window.oxnote.assetsFetched());
      await go(page, "worker");
      const [red, blue] = await colours();
      const again = (await page.evaluate(() => window.oxnote.assetsFetched())) - before;
      check(again > 0, `${name}: it is read again (${again})`);
      check(red > 5000 && blue > 5000, `${name}: both pictures are there at the swap (${red} and ${blue} px)`);
      return page;
    },
    async "a new context that is lost"(name) {
      const page = await opened("", [CAPTURE_OFFSCREEN_INIT]);
      await page.evaluate(() => {
        const v = window.oxnote.viewer();
        const step = v.step_switch.bind(v);
        let steps = 0;
        v.step_switch = (...a) => {
          if (++steps === 30) window.__offscreens[0].dispatchEvent(new Event("webglcontextlost"));
          return step(...a);
        };
      });
      const went = await go(page, "worker");
      const { mode } = await page.evaluate(() => window.oxnote.presenter.stats());
      check(!went && mode === "direct", `${name}: the canvas stays (${mode})`);
      await drawsStill(page, name);
      return page;
    },
    async "no new context"(name) {
      const page = await opened("", [
        () => {
          const real = OffscreenCanvas.prototype.getContext;
          OffscreenCanvas.prototype.getContext = function (kind, ...a) {
            return kind === "webgl2" ? null : real.call(this, kind, ...a);
          };
        },
      ]);
      const went = await go(page, "worker");
      check(!went, `${name}: the canvas stays`);
      await drawsStill(page, name);
      return page;
    },
    // contacts.js: what is down holds the switch up; what is only taken for lifted does not, and its stroke goes on
    async "contacts during a switch"(name) {
      const page = await opened();
      const pen = (type, x, y, more = {}) =>
        page.evaluate(
          ([type, x, y, more]) => {
            document.getElementById("stage").setPointerCapture = () => {};
            const canvas = document.getElementById("canvas");
            const r = canvas.getBoundingClientRect();
            const e = new PointerEvent(type, {
              pointerId: 7,
              pointerType: "pen",
              button: type === "pointermove" ? -1 : 0,
              buttons: type === "pointerup" ? 0 : 1,
              pressure: 0.5,
              clientX: r.x + x,
              clientY: r.y + y,
              bubbles: true,
              cancelable: true,
              ...more,
            });
            e.getCoalescedEvents = () => [e];
            canvas.dispatchEvent(e);
          },
          [type, x, y, more],
        );
      const stats = () => page.evaluate(() => window.oxnote.presenter.stats());
      const strokes = () => page.evaluate(() => window.oxnote.viewer().op_count());
      await page.evaluate(() => window.oxnote.setTool("pen"));

      // down: DRAWS, then RESTS once another page is there
      await pen("pointerdown", 200, 200);
      await pen("pointermove", 230, 210);
      let going = go(page, "worker");
      // the page fetches the script of the worker first
      const begun = () => window.oxnote.presenter.stats().switching;
      await page.waitForFunction(begun, null, { polling: 5, timeout: 15000 }).catch(() => {});
      await page.waitForTimeout(700);
      const held = await stats();
      check(held.mode === "direct" && held.switching, `${name}: a stroke holds it up (${JSON.stringify(held)})`);
      await page.evaluate(() => document.querySelector("#new-page").click());
      await page.waitForTimeout(700);
      const turned = await stats();
      check(turned.mode === "direct", `${name}: and so does a pen that rests after a page change (${turned.mode})`);
      const before = await strokes();
      await pen("pointermove", 300, 260);
      await pen("pointermove", 330, 270);
      await pen("pointerup", 330, 270);
      check((await strokes()) === before, `${name}: it draws nothing on the other page`);
      check(await going, `${name}: once it lifts, the canvas moves over`);
      await quiet(page);

      // SILENT: the page was frozen for a moment, the lift may have been lost
      const clean = await shot(page);
      await pen("pointerdown", 200, 300);
      for (let i = 1; i <= 5; i++) await pen("pointermove", 200 + i * 10, 300);
      await page.evaluate(() => document.dispatchEvent(new Event("freeze")));
      going = go(page, "direct");
      check(await going, `${name}: a pen taken for lifted does not hold it up`);
      await quiet(page);
      const half = await shot(page);
      for (let i = 6; i <= 20; i++) await pen("pointermove", 200 + i * 10, 300);
      await pen("pointerup", 400, 300);
      await quiet(page);
      const px = [await changedPixels(page, clean, half), await changedPixels(page, half, await shot(page))];
      check(px[0] > 50 && px[1] > px[0], `${name}: its stroke goes on in the other canvas (${px} px)`);
      return page;
    },
    async "the canvas is lost under the pen"(name) {
      const page = await opened();
      await go(page, "worker");
      const seen = await page.evaluate(async () => {
        const { presenter, setTool } = window.oxnote;
        document.getElementById("stage").setPointerCapture = () => {};
        const pen = (type, x, y) => {
          const canvas = document.getElementById("canvas");
          const r = canvas.getBoundingClientRect();
          const buttons = type === "pointerup" ? 0 : 1;
          const e = new PointerEvent(type, {
            ...{ pointerId: 7, pointerType: "pen", button: type === "pointermove" ? -1 : 0, buttons, pressure: 0.9 },
            ...{ clientX: r.x + x, clientY: r.y + y, bubbles: true, cancelable: true },
          });
          e.getCoalescedEvents = () => [e];
          canvas.dispatchEvent(e);
        };
        const ink = () => {
          window.oxnote.viewer().frame(performance.now(), 0);
          const c = document.createElement("canvas");
          const from = document.getElementById("canvas");
          [c.width, c.height] = [from.width, from.height];
          const g = c.getContext("2d");
          g.drawImage(from, 0, 0);
          const px = g.getImageData(60, 380, 400, 40).data;
          let n = 0;
          for (let i = 0; i < px.length; i += 4) if (px[i] < 150) n++;
          return n;
        };
        setTool("pen");
        pen("pointerdown", 70, 400);
        presenter.surface().getContext("webgl2").getExtension("WEBGL_lose_context").loseContext();
        let x = 70;
        for (const end = performance.now() + 9000; presenter.stats().switches < 2 && performance.now() < end; ) {
          pen("pointermove", (x = Math.min(x + 1, 430)), 400 + (x % 3));
          await new Promise((done) => setTimeout(done, 8));
        }
        const before = presenter.stats();
        const during = ink();
        pen("pointerup", x, 400);
        while (!window.oxnote.quiet()) await new Promise((done) => setTimeout(done, 20));
        return { mode: before.mode, during, after: ink() };
      });
      check(
        seen.mode === "direct" && seen.during > 50 && seen.after > 50,
        `${name}: it shows in the new one before the lift, and stays (${JSON.stringify(seen)})`,
      );
      return page;
    },
    async "heavy frames"(name) {
      const page = await opened();
      await page.evaluate(() => (window.__throttleMainMs = 34));
      await page.evaluate(() => window.dispatchEvent(new Event("focus")));
      await turned(page, "worker");
      await page.evaluate(() => {
        window.__throttleMainMs = 0;
        const v = window.oxnote.viewer();
        const frame = v.frame.bind(v);
        v.frame = (...a) => {
          const end = performance.now() + 25;
          while (performance.now() < end);
          return frame(...a);
        };
      });
      const box = await page.locator("#canvas").boundingBox();
      await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5);
      for (let i = 0; i < 90; i++) {
        await page.mouse.wheel(0, i % 2 ? 60 : -60);
        await page.waitForTimeout(50);
      }
      await direct(page).catch(() => {});
      const { mode } = await page.evaluate(() => window.oxnote.presenter.stats());
      check(mode === "direct", `${name}: the canvas is back once the page has all its frames (${mode})`);
      return page;
    },
    async "frames halved from the start"(name) {
      const toWorker = (page) =>
        page.waitForFunction(() => window.oxnote.presenter.stats().mode === "worker", null, { timeout: 6000 });
      const init = [() => (window.__throttleMainMs = 34)];
      let page = await opened("", init);
      // a busy machine disturbs the one look at the start, often several times in a row: then another start
      for (let i = 0; i < 10 && !(await toWorker(page).then(() => true, () => false)); i++) {
        await page.close();
        page = await opened("", init);
      }
      await toWorker(page);
      await quiet(page);
      const workers = await page.evaluate(() => window.__beatWorkers);
      check(workers === 1, `${name}: one worker (${workers})`);
      return page;
    },
  };
  for (const [name, run] of Object.entries(cases)) {
    if (!chosen(name)) continue;
    try {
      await (await run(`beat, ${name}`)).close();
    } catch (e) {
      check(false, `beat, ${name}: ${e.message.split("\n")[0]}`);
    }
    setBeatRoute(null);
  }
  check(errors.length === 0, `faults: no page errors${errors.length ? `: ${errors.join(" | ")}` : ""}`);
}
