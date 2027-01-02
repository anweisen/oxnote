// Several writers on one folder (M12-4): two tabs, a tab and a sync client. The folder is a real one, in the browser's
// origin private file system, which every tab of a context shares; so are the locks. Each check has a context of its
// own.
const fs = require("fs");
const path = require("path");

const READ_ONLY = "read-only: another oxnote window or command is writing this notebook as this device";

// `start` and `penStroke` are the smoke test's, `files` the notebook's: [{path, url}]
function tabChecks({ browser, start, penStroke, check, errors, files }) {
  async function tab(context, { locks = true } = {}) {
    if (!locks) {
      await context.addInitScript(() => Object.defineProperty(Navigator.prototype, "locks", { get: () => undefined }));
    }
    const page = await start(context, errors);
    await page.evaluate(() => {
      const top = navigator.storage.getDirectory();
      window.__folder = "one";
      window.showDirectoryPicker = async () => (await top).getDirectoryHandle(window.__folder);
      window.__dir = async (parts, create = false) => {
        let dir = await top;
        for (const p of parts) dir = await dir.getDirectoryHandle(p, { create });
        return dir;
      };
      window.__put = async (path, bytes) => {
        const parts = path.split("/");
        const dir = await window.__dir(parts.slice(0, -1), true);
        const w = await (await dir.getFileHandle(parts.at(-1), { create: true })).createWritable();
        await w.write(bytes);
        await w.close();
      };
      window.__logs = async (folder = "one") => {
        const out = {};
        for await (const [device, dir] of (await window.__dir([folder, "log"])).entries()) {
          for await (const [name, file] of dir.entries()) {
            out[`${device}/${name}`] = await (await file.getFile()).text();
          }
        }
        return out;
      };
    });
    return page;
  }

  const seed = (page, folder) =>
    page.evaluate(
      async ([files, folder]) => {
        for (const f of files) await window.__put(`${folder}/${f.path}`, await (await fetch(f.url)).arrayBuffer());
      },
      [files, folder],
    );

  // opens the folder as a user does and waits until the page has it and its first page is there
  async function pick(page, folder = "one") {
    await page.evaluate((folder) => {
      window.__folder = folder;
      document.getElementById("status").textContent = "";
    }, folder);
    await page.click("label:has(#pick-folder)");
    await page.waitForFunction(() =>
      /\d pages?, |read-only|trying again$/.test(document.getElementById("status").textContent),
    );
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
  }

  // what the page asked in its own dialog, and the browser in one of its own
  const questions = async (page) => [...(await page.evaluate(() => window.__questions)), ...page.asked];
  // presses a button of the question, or a key, once it is there
  const answer = async (page, button) => {
    await page.waitForSelector("#ask[open]");
    const focused = await page.evaluate(() => document.activeElement.textContent);
    check(focused === "Stay", `the safe answer has the focus: ${focused}`);
    if (button === "Escape") await page.keyboard.press(button);
    else await page.locator("#ask button", { hasText: button }).click();
    await page.waitForSelector("#ask", { state: "hidden" });
  };
  const text = (page) => page.textContent("#status");
  const status = (page, pattern) =>
    page
      .waitForFunction((p) => new RegExp(p).test(document.getElementById("status").textContent), pattern)
      .catch(async (e) => {
        const shown = await page.evaluate(() =>
          [...document.querySelectorAll("#status, .notice, dialog[open]")].map((el) => el.textContent.trim()),
        );
        throw new Error(`no status ${pattern}, the page shows ${JSON.stringify(shown)}`, { cause: e });
      });
  const ops = (page) => page.evaluate(() => window.oxnote.viewer().op_count());
  const writer = (page) => page.evaluate(() => JSON.parse(window.oxnote.viewer().writer()));
  const problems = (page) => page.evaluate(() => JSON.parse(window.oxnote.viewer().sync_status("en")).problems);
  // the next look at the folder takes one away that is over
  const noProblem = (page) =>
    page
      .waitForFunction(() => !JSON.parse(window.oxnote.viewer().sync_status("en")).problems, null, { timeout: 30000 })
      .then(() => true, () => false);
  const logs = (page, folder = "one") => page.evaluate((folder) => window.__logs(folder), folder);
  const stroke = async (page, fy) => {
    const before = await ops(page);
    await penStroke(page, 0.3, fy);
    return (await ops(page)) - before;
  };

  async function save(page) {
    await page.evaluate(() => (document.getElementById("status").textContent = ""));
    await page.click("#save");
    await status(page, "^sav(ed \\d+ files?|ing failed)");
    const said = await text(page);
    check(said.startsWith("saved"), `save: ${said}`);
  }

  // every operation in the folder's logs, each line once: the device and number of each are its own
  async function opsInFolder(page, folder) {
    const lines = Object.entries(await logs(page, folder)).flatMap(([p, log]) =>
      log
        .split("\n")
        .filter(Boolean)
        .map((l) => `${p.split("/")[0]} ${JSON.parse(l).seq}`),
    );
    check(new Set(lines).size === lines.length, "no sequence number is used twice");
    return lines.length;
  }

  // what a clone of this browser would have written after the log it copied
  const cloneWrites = (page, device) =>
    page.evaluate(async (device) => {
      const path = `${device}/00000000.jsonl`;
      const log = (await window.__logs())[path];
      const last = JSON.parse(log.trim().split("\n").at(-1));
      const op = { type: "set_notebook", name: "from the clone" };
      const line = JSON.stringify({ seq: last.seq + 1, clock: last.clock + 1, time: 0, op });
      await window.__put(`one/log/${path}`, `${log}${line}\n`);
    }, device);

  async function withContext(run) {
    const context = await browser.newContext({ viewport: { width: 1200, height: 800 } });
    try {
      await run(context);
    } finally {
      await context.close();
    }
  }

  const twoTabs = () =>
    withContext(async (context) => {
      const first = await tab(context);
      await seed(first, "one");
      await seed(first, "two");
      await pick(first);
      const device = (await writer(first)).device;
      const start = await ops(first);
      const second = await tab(context);
      await pick(second);
      check((await text(second)) === READ_ONLY, `a second tab says why it only reads: ${await text(second)}`);
      await second.evaluate(() => (document.getElementById("status").textContent = ""));
      check((await stroke(second, 0.5)) === 0, "and takes no stroke");
      check((await text(second)) === READ_ONLY, "but says why again");
      check(await second.isVisible("#sync"), "with the sync panel");
      await second.evaluate(() => {
        document.getElementById("status").textContent = "";
        const { x, y, width, height } = document.getElementById("canvas").getBoundingClientRect();
        const at = { clientX: x + width / 2, clientY: y + height / 2, pointerId: 7, pointerType: "pen", bubbles: true };
        const stage = document.getElementById("stage");
        const capture = stage.setPointerCapture;
        stage.setPointerCapture = () => {};
        stage.dispatchEvent(new PointerEvent("pointerdown", { ...at, buttons: 1, pressure: 0.5 }));
        stage.dispatchEvent(new PointerEvent("pointerup", at));
        stage.setPointerCapture = capture;
      });
      check((await text(second)) === READ_ONLY, "also to a pen");
      check(await second.isEnabled("#insert-file"), "Insert can be pressed there");

      const drawn = (await stroke(first, 0.6)) + (await stroke(first, 0.7));
      check(drawn > 0, "the first tab draws");
      await save(first);
      check((await opsInFolder(first)) === start + drawn, "and saves");
      await first.close();
      await second.waitForFunction(() => /^this tab writes/.test(document.getElementById("status").textContent));
      check((await ops(second)) === start + drawn, "the second tab goes on with what the first one saved");
      check((await writer(second)).device === device, "under the same id");
      const more = await stroke(second, 0.8);
      check(more > 0, "it draws now");
      await save(second);
      check((await opsInFolder(second)) === start + drawn + more, "every operation of both is in the folder");
      check(await second.isEnabled("#insert-file"), "and Insert can be used");

      // the next one waits until another notebook is opened there
      const third = await tab(context);
      await pick(third);
      check((await writer(third)).read_only, "a third tab waits");
      await pick(second, "two");
      await third.waitForFunction(() => /^this tab writes/.test(document.getElementById("status").textContent));
      check((await problems(third)) === 0, "nothing is wrong with the notebook");
      // the same folder again in the tab that writes it
      await pick(third);
      check(!(await writer(third)).read_only, "a tab does not lock itself out");
    });

  // `late`: the clone's log arrives while the save has written its bytes beside the file and not put them there yet
  const cloneWhileOpen = (late) =>
    withContext(async (context) => {
      const what = late ? "during a save" : "before a save";
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const start = await ops(page);
      let drawn = await stroke(page, 0.5);
      await save(page);
      const { notebook, device } = await writer(page);
      drawn += await stroke(page, 0.6);
      if (late) {
        await page.exposeFunction("__cloneWrites", () => cloneWrites(page, device));
        await page.evaluate(() => {
          const write = FileSystemWritableFileStream.prototype.write;
          FileSystemWritableFileStream.prototype.write = async function (data) {
            FileSystemWritableFileStream.prototype.write = write;
            await write.call(this, data);
            await window.__cloneWrites();
          };
        });
      } else await cloneWrites(page, device);
      await save(page);
      const now = await writer(page);
      check(now.device !== device, `a clone's log that came ${what}: the tab goes on under a new id`);
      const all = await logs(page);
      check(all[`${device}/00000000.jsonl`].includes("from the clone"), "the clone's operation is still there");
      check((await opsInFolder(page)) === start + drawn + 1, "and every one of this tab");
      check((await problems(page)) === 0, "without a clash");
      const held = await page.evaluate(async () => (await navigator.locks.query()).held.map((l) => l.name));
      check(held.includes(`oxnote ${notebook} ${now.device}`), "the lock is the new id's");
      check(!held.includes(`oxnote ${notebook} ${device}`), "the old one is free");
      drawn += await stroke(page, 0.7);
      await save(page);
      await pick(page);
      check((await writer(page)).device === now.device, "opened again it keeps that id");
      check((await ops(page)) === start + drawn + 1, "and shows everything");
    });

  const withoutLocks = () =>
    withContext(async (context) => {
      const first = await tab(context, { locks: false });
      await seed(first, "one");
      await pick(first);
      const start = await ops(first);
      let drawn = await stroke(first, 0.4);
      await save(first);
      const second = await tab(context, { locks: false });
      await pick(second);
      check(!(await writer(second)).read_only, "without Web Locks a second tab writes too");
      drawn += (await stroke(first, 0.5)) + (await stroke(second, 0.6));
      await save(first);
      await save(second);
      drawn += (await stroke(first, 0.7)) + (await stroke(second, 0.8));
      await save(second);
      await save(first);
      check((await opsInFolder(first)) === start + drawn, "and the look before a save loses nothing");
      await pick(second);
      check((await problems(second)) === 0 && (await ops(second)) === start + drawn, "nor makes a clash");
    });

  const copiesAndDates = () =>
    withContext(async (context) => {
      const first = await tab(context);
      await seed(first, "one");
      await seed(first, "copy");
      await pick(first);
      await stroke(first, 0.5);
      await save(first);
      const { device } = await writer(first);
      const second = await tab(context);
      await pick(second, "copy");
      const other = await writer(second);
      check(!other.read_only && other.device !== device, "a copy of the notebook is written beside it, as another id");
      await stroke(second, 0.6);
      await save(second);
      // the same bytes with a new date
      await stroke(first, 0.7);
      const path = `${device}/00000000.jsonl`;
      const dates = await first.evaluate(async (path) => {
        const [device, name] = path.split("/");
        const file = await (await window.__dir(["one", "log", device])).getFileHandle(name);
        const before = (await file.getFile()).lastModified;
        let now = before;
        while (now === before) {
          await window.__put(`one/log/${path}`, (await window.__logs())[path]);
          now = (await file.getFile()).lastModified;
        }
        return [before, now];
      }, path);
      check(dates[0] !== dates[1], "a sync client gave the log a new date");
      await save(first);
      check((await writer(first)).device === device, "that alone is no reason for a new id");
    });

  const stored = (page) => page.evaluate(() => localStorage.getItem("oxnote-installation"));
  // every save that was asked for has ended, with the look after it
  const saves = (page) => page.evaluate(() => window.oxnote.saves());

  // presses Ctrl+S and returns what the page says to that
  const pressSave = async (page) => {
    await page.evaluate(() => (document.getElementById("status").textContent = ""));
    await page.keyboard.press("Control+s");
    await status(page, ".");
    return text(page);
  };

  // makes the copy in `folder` a notebook of its own
  const otherNotebook = (page, folder) =>
    page.evaluate(async (folder) => {
      const file = await (await window.__dir([folder])).getFileHandle("oxnote.json");
      const header = await (await file.getFile()).text();
      const id = "11111111-1111-4111-8111-111111111111";
      await window.__put(`${folder}/oxnote.json`, header.replace(/[0-9a-f]{8}-[0-9a-f-]{27}/, id));
    }, folder);

  // folders cannot be listed in this page until __mend()
  const breakFolders = (page) =>
    page.evaluate(() => {
      const entries = FileSystemDirectoryHandle.prototype.entries;
      window.__tries = 0;
      window.__mend = () => (FileSystemDirectoryHandle.prototype.entries = entries);
      FileSystemDirectoryHandle.prototype.entries = function () {
        window.__tries++;
        throw new DOMException("the drive is away", "InvalidStateError");
      };
    });

  // makes the page wait in every close() of a file it writes until release()
  const holdSaves = (page) =>
    page.evaluate(() => {
      const proto = FileSystemWritableFileStream.prototype;
      const close = proto.close;
      window.__closing = false;
      const held = new Promise((go) => {
        window.__release = () => {
          proto.close = close;
          go();
        };
      });
      proto.close = async function () {
        window.__closing = true;
        await held;
        return close.call(this);
      };
    });

  const locksHeld = (page) =>
    page.evaluate(async () => {
      const { held, pending } = await navigator.locks.query();
      return { held: held.map((l) => l.name), pending: pending.map((l) => l.name) };
    });

  // waits until `test`, which may be async, is true in the page: waitForFunction takes a promise for true
  async function until(page, test, arg) {
    const end = Date.now() + 30000;
    while (!(await page.evaluate(test, arg))) {
      if (Date.now() > end) throw new Error(`never came true: ${test}`);
      await page.evaluate(() => new Promise((go) => setTimeout(go, 20)));
    }
  }
  const waitsFor = (page, name) =>
    until(page, async (name) => (await navigator.locks.query()).pending.some((l) => l.name === name), name);
  const isFree = (page, name) =>
    until(page, async (name) => !(await navigator.locks.query()).held.some((l) => l.name === name), name);

  // a tab that waits for one notebook and opens another
  const waitsNoMore = () =>
    withContext(async (context) => {
      const first = await tab(context);
      await seed(first, "one");
      await seed(first, "two");
      await otherNotebook(first, "two");
      await pick(first);
      const { notebook, device } = await writer(first);
      const second = await tab(context);
      await pick(second);
      await waitsFor(second, `oxnote ${notebook} ${device}`);
      await pick(second, "two");
      check((await stroke(second, 0.5)) > 0, "a tab that waited for one notebook writes another one");
      await save(second);
      await first.close();
      const third = await tab(context);
      await pick(third);
      await third.waitForFunction(() => !JSON.parse(window.oxnote.viewer().writer()).read_only);
      check((await stroke(third, 0.5)) > 0, "and leaves the first one to others");
    });

  // the second tab reads the log before the first one saves and the stored id after it
  const openDuringSave = () =>
    withContext(async (context) => {
      const first = await tab(context);
      await seed(first, "one");
      await pick(first);
      const start = await ops(first);
      let drawn = await stroke(first, 0.5);
      await save(first);
      const { device } = await writer(first);
      drawn += await stroke(first, 0.6);
      const size = (await logs(first))[`${device}/00000000.jsonl`].length;
      const second = await tab(context);
      await second.exposeFunction("__between", async () => {
        await save(first);
        await saves(first);
        // the other process gets to see it a little later
        const now = await stored(first);
        await second.waitForFunction((now) => localStorage.getItem("oxnote-installation") === now, now);
      });
      await second.evaluate((size) => {
        const read = File.prototype.arrayBuffer;
        File.prototype.arrayBuffer = async function () {
          const bytes = await read.call(this);
          if (this.size === size) {
            File.prototype.arrayBuffer = read;
            await window.__between();
          }
          return bytes;
        };
      }, size);
      await pick(second);
      const now = await writer(second);
      check(now.read_only && now.device === device, "a tab opened while the first one saves only reads");
      check((await ops(second)) === start + drawn, "what was saved then too");
      check((await text(second)) === READ_ONLY, "and says why");
      check(Object.keys(await logs(first)).filter((p) => p.startsWith(device)).length === 1, "no other id writes");
    });

  const hiddenTab = () =>
    withContext(async (context) => {
      const first = await tab(context);
      await seed(first, "one");
      await pick(first);
      const drawn = await stroke(first, 0.5);
      await save(first);
      const second = await tab(context);
      const hide = (hidden) =>
        second.evaluate((hidden) => {
          Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
          document.dispatchEvent(new Event("visibilitychange"));
        }, hidden);
      await pick(second);
      const { notebook, device } = await writer(second);
      const name = `oxnote ${notebook} ${device}`;
      await waitsFor(second, name);
      await hide(true);
      const third = await tab(context);
      await pick(third);
      await first.close();
      await status(third, "^this tab writes");
      check((await writer(second)).read_only, "a hidden tab does not take the notebook");
      await third.close();
      await until(
        second,
        async (name) => {
          const { held, pending } = await navigator.locks.query();
          return ![...held, ...pending].some((l) => l.name === name);
        },
        name,
      );
      check((await writer(second)).read_only, "nor when nobody writes");
      await hide(false);
      await status(second, "^this tab writes");
      check(drawn > 0 && (await stroke(second, 0.6)) > 0, "it does once it is shown");
    });

  const failedTakeOver = () =>
    withContext(async (context) => {
      const first = await tab(context);
      await seed(first, "one");
      await pick(first);
      const start = await ops(first);
      const second = await tab(context);
      await pick(second);
      await breakFolders(second);
      const drawn = await stroke(first, 0.5);
      await save(first);
      const { notebook, device } = await writer(first);
      await first.close();
      await status(second, "no other tab writes.*the drive is away.*trying again");
      check(true, "a take-over that fails says why");
      check((await stroke(second, 0.6)) === 0, "no stroke meanwhile");
      check(!(await text(second)).startsWith(READ_ONLY), "and no word of another tab");
      // each new try holds it for a moment
      await isFree(second, `oxnote ${notebook} ${device}`);
      await second.waitForFunction(() => window.__tries > 1);
      await second.evaluate(() => window.__mend());
      await status(second, "^this tab writes");
      check((await ops(second)) === start + drawn, "it tries again by itself");
      check((await stroke(second, 0.7)) > 0, "and writes");
    });

  // this device's log cannot be read by the page until its __back(): `kind` says how
  const takeAway = (page, kind, device) =>
    page.evaluate(
      async ([kind, device]) => {
        const path = `one/log/${device}/00000000.jsonl`;
        const bytes = new TextEncoder().encode((await window.__logs())[`${device}/00000000.jsonl`]);
        const top = await navigator.storage.getDirectory();
        if (kind === "a placeholder") {
          const dir = await window.__dir(["one", "log", device]);
          await dir.removeEntry("00000000.jsonl");
          await window.__put(`one/log/${device}/.00000000.jsonl.icloud`, bytes.slice(0, 9));
          window.__back = async () => {
            await window.__put(path, bytes);
            await dir.removeEntry(".00000000.jsonl.icloud");
          };
        } else if (kind === "a folder that is gone") {
          const all = [];
          const walk = async (dir, prefix) => {
            for await (const [name, h] of dir.entries()) {
              if (h.kind === "directory") await walk(h, `${prefix}${name}/`);
              else all.push([`${prefix}${name}`, await (await h.getFile()).arrayBuffer()]);
            }
          };
          await walk(await window.__dir(["one"]), "one/");
          await top.removeEntry("one", { recursive: true });
          window.__back = async () => {
            // the header last: before it there is no notebook, with it and without the log it would be another case
            all.sort(([a], [b]) => a.endsWith("oxnote.json") - b.endsWith("oxnote.json"));
            for (const [path, bytes] of all) await window.__put(path, bytes);
          };
        } else {
          await window.__put(path, new Blob([bytes, " "]));
          const read = File.prototype.arrayBuffer;
          File.prototype.arrayBuffer = function () {
            const own = this.size === bytes.length + 1;
            return own ? Promise.reject(new DOMException("not downloaded", "NotReadableError")) : read.call(this);
          };
          window.__back = async () => {
            await window.__put(path, bytes);
            File.prototype.arrayBuffer = read;
          };
        }
      },
      [kind, device],
    );

  // whether edits are still paused after two more looks at the folder
  const staysPaused = async (page) => {
    await page.evaluate(() => {
      const viewer = window.oxnote.viewer();
      const follow = viewer.follow;
      window.__looks = 0;
      viewer.follow = function (...args) {
        window.__looks++;
        return follow.apply(this, args);
      };
    });
    await page.waitForFunction(() => window.__looks > 1 || !window.oxnote.viewer().paused());
    return page.evaluate(() => {
      const viewer = window.oxnote.viewer();
      delete viewer.follow;
      return !!viewer.paused();
    });
  };

  // this device's log cannot be read when a save looks
  const logAway = (kind) =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const start = await ops(page);
      let drawn = await stroke(page, 0.4);
      await save(page);
      const { device } = await writer(page);
      drawn += (await stroke(page, 0.5)) + (await stroke(page, 0.6));
      await takeAway(page, kind, device);
      await page.click("#save");
      await status(page, "^saving failed.*trying again");
      check((await ops(page)) === start + drawn, `${kind}: a save that fails keeps every edit`);
      check((await page.textContent("#save")) === "Save (1)", "they are still to be saved");
      check((await page.getAttribute("#save", "data-hint")) === "Save (1)", "their number is in the tooltip too");
      check((await stroke(page, 0.7)) === 0, "edits pause");
      await page.evaluate(() => window.__back());
      await status(page, "^saved 1 file");
      check((await opsInFolder(page)) === start + drawn, "all are written once the log is back");
      check((await writer(page)).device === device, "under the same id");
      check((await stroke(page, 0.8)) > 0, "and edits go on");
      await save(page);
      check(await noProblem(page), "without a problem");
    });

  // ... when a tab takes over, or opens the notebook
  const takeOverWithoutLog = (kind) =>
    withContext(async (context) => {
      const first = await tab(context);
      await seed(first, "one");
      await pick(first);
      const start = await ops(first);
      const second = await tab(context);
      await pick(second);
      const drawn = await stroke(first, 0.4);
      await save(first);
      await saves(first);
      const { notebook, device } = await writer(first);
      await takeAway(second, kind, device);
      await first.close();
      await status(second, "^this ");
      const said = await text(second);
      check(/^this device's log cannot be read/.test(said), `${kind}: the tab that takes over says so: ${said}`);
      check((await stroke(second, 0.5)) === 0, "no stroke meanwhile");
      check(await staysPaused(second), "nor after new tries that fail");
      await second.evaluate(() => window.__back());
      await second.waitForFunction(() => !window.oxnote.viewer().paused());
      check((await ops(second)) === start + drawn, "it goes on by itself with everything");
      const now = await writer(second);
      check(!now.read_only && now.device === device, "under the same id");
      check((await locksHeld(second)).held.includes(`oxnote ${notebook} ${device}`), "with the lock");
      const more = await stroke(second, 0.6);
      await save(second);
      check((await opsInFolder(second)) === start + drawn + more && more > 0, "and saves");
      check(await noProblem(second), "without a problem");
    });

  const openWithoutLog = (kind) =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const start = await ops(page);
      const drawn = await stroke(page, 0.4);
      await save(page);
      await saves(page);
      const { device } = await writer(page);
      await takeAway(page, kind, device);
      await pick(page);
      const said = await text(page);
      check(/, trying again$/.test(said), `${kind}: a notebook opened without this device's log says so: ${said}`);
      check((await stroke(page, 0.5)) === 0, "and takes no stroke");
      // one that fails before it looks at the folder is not the last one. Shown again, the tab tries at once and starts
      // with short pauses
      await page.evaluate(() => {
        const viewer = window.oxnote.viewer();
        viewer.text_blur = () => {
          delete viewer.text_blur;
          throw new Error("no luck");
        };
        document.dispatchEvent(new Event("visibilitychange"));
      });
      await page.waitForFunction(() => !Object.hasOwn(window.oxnote.viewer(), "text_blur"));
      check(await staysPaused(page), "nor after new tries that fail");
      await page.evaluate(() => window.__back());
      await page.waitForFunction(() => !window.oxnote.viewer().paused());
      check((await ops(page)) === start + drawn, "it does once the log can be read");
      check((await stroke(page, 0.6)) > 0 && (await writer(page)).device === device, "under the same id");
    });

  // Ctrl+S in a tab that has no right to write
  const saveWithoutRight = () =>
    withContext(async (context) => {
      const first = await tab(context);
      await seed(first, "one");
      await pick(first);
      const start = await ops(first);
      const { notebook, device } = await writer(first);
      const lock = `oxnote ${notebook} ${device}`;
      const second = await tab(context);
      await pick(second);
      check((await pressSave(second)) === READ_ONLY, "Ctrl+S in a tab that only reads says why it does not save");
      await breakFolders(second);
      await first.close();
      await status(second, "no other tab writes.*trying again");
      // new tries say the same with "trying again" behind it, maybe right before or after
      await second.evaluate(() => {
        window.__said = [];
        const line = document.getElementById("status");
        new MutationObserver(() => window.__said.push(line.textContent)).observe(line, { childList: true });
      });
      await second.keyboard.press("Control+s");
      await second.waitForFunction(() =>
        window.__said.some((s) => /no other tab writes.*the drive is away\)$/.test(s)),
      );
      check(true, "after a failed take-over too");
      const third = await tab(context);
      // a try of the second one may have the lock at that moment
      await pick(third);
      await third.waitForFunction(() => !JSON.parse(window.oxnote.viewer().writer()).read_only);
      await waitsFor(second, lock);
      await second.evaluate(() => window.__mend());
      const waiting = await pressSave(second);
      check(waiting === READ_ONLY, `and once another tab writes: ${waiting}`);
      await saves(second);
      check((await writer(second)).read_only, "it does not become a second writer");
      check((await stroke(second, 0.5)) === 0, "and takes no stroke");
      const drawn = await stroke(third, 0.6);
      await save(third);
      check((await writer(third)).device === device, "the one with the lock keeps its id");
      check((await opsInFolder(third)) === start + drawn, "and everything is saved");
    });

  // the log folder cannot be listed: at once, or when the page reads it again after a save of another tab
  const noLogFolder = (again) =>
    withContext(async (context) => {
      const what = again ? "listed again" : "listed";
      const first = await tab(context);
      await seed(first, "one");
      await pick(first);
      const start = await ops(first);
      const drawn = await stroke(first, 0.5);
      const second = await tab(context);
      await second.exposeFunction("__between", async () => {
        await save(first);
        await saves(first);
        const now = await stored(first);
        await second.waitForFunction((now) => localStorage.getItem("oxnote-installation") === now, now);
      });
      await second.evaluate((again) => {
        const proto = FileSystemDirectoryHandle.prototype;
        const get = proto.getDirectoryHandle;
        const read = File.prototype.arrayBuffer;
        const fail = () => {
          proto.getDirectoryHandle = async function (name, ...rest) {
            if (name === "log") throw new DOMException("the drive is away", "InvalidStateError");
            return get.call(this, name, ...rest);
          };
        };
        window.__mend = () => (proto.getDirectoryHandle = get);
        if (!again) return fail();
        File.prototype.arrayBuffer = async function () {
          const bytes = await read.call(this);
          if (this.name.endsWith(".jsonl")) {
            File.prototype.arrayBuffer = read;
            await window.__between();
            fail();
          }
          return bytes;
        };
      }, again);
      if (!again) await save(first);
      await second.click("label:has(#pick-folder)");
      await status(second, "\\d pages?, |read-only|the drive is away");
      check(/the drive is away/.test(await text(second)), `a log folder that cannot be ${what}: ${await text(second)}`);
      check((await second.evaluate(() => window.oxnote.viewer().writer())) === undefined, "no empty notebook opens");
      await second.evaluate(() => window.__mend());
      await pick(second);
      check((await ops(second)) === start + drawn, "the next try opens all of it");
    });

  // unsaved strokes, the id given up by a second tab, the log unreadable at the save
  const givenUpWhileAway = () =>
    withContext(async (context) => {
      const first = await tab(context);
      await seed(first, "one");
      await pick(first);
      const start = await ops(first);
      let drawn = await stroke(first, 0.5);
      await save(first);
      const { device } = await writer(first);
      await cloneWrites(first, device);
      drawn += await stroke(first, 0.6);
      const second = await tab(context);
      await pick(second);
      check((await writer(second)).device !== device, "a second tab gives the id up");
      // a file of the log can be listed, not read
      await first.evaluate(() => {
        const read = File.prototype.arrayBuffer;
        window.__mend = () => (File.prototype.arrayBuffer = read);
        File.prototype.arrayBuffer = async function () {
          if (this.name.endsWith(".jsonl")) throw new DOMException("the drive is away", "NotReadableError");
          return read.call(this);
        };
      });
      await pressSave(first);
      await saves(first);
      check((await ops(first)) === start + drawn, "nothing leaves the page while the log cannot be read");
      await first.evaluate(() => window.__mend());
      await pressSave(first);
      await saves(first);
      // with the one of the clone
      const all = start + drawn + 1;
      const there = await opsInFolder(first);
      check(there === all, `every operation is in the folder (${there} of ${all})`);
      check((await problems(first)) === 0, "no problem is shown");
    });

  // opens a folder during a stroke, which lifts only after that
  const drawAndPick = async (page, folder, said = null) => {
    await page.evaluate(() => window.oxnote.setTool("pen"));
    const box = await page.locator("#canvas").boundingBox();
    const [x, y] = [box.x + box.width * 0.4, box.y + box.height * 0.6];
    await page.mouse.move(x, y);
    await page.mouse.down();
    for (let i = 1; i <= 12; i++) await page.mouse.move(x + i * 8, y + (i % 2) * 20);
    await page.evaluate((folder) => {
      window.__folder = folder;
      document.getElementById("status").textContent = "";
      document.getElementById("pick-folder").parentElement.click();
    }, folder);
    if (said) {
      await page.waitForTimeout(300);
      check(await page.isHidden("#ask"), "nobody is asked before the pen lifts");
      await page.mouse.up();
      await answer(page, said);
    }
    // the last one is there when a tab that only read for a moment writes again before anybody looks
    await status(page, "\\d pages?, |read-only|^this tab writes");
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
    await page.mouse.up();
    await saves(page);
  };

  // a stroke still being drawn when another notebook opens, the same one again, or one whose folder takes no writes
  const strokeWhileOpening = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await pick(page);
      const start = await ops(page);
      await drawAndPick(page, "two");
      const one = await opsInFolder(page, "one");
      check(one > start, `a stroke being drawn is saved before another notebook opens (${start} -> ${one})`);
      check((await ops(page)) === start, "and is not in that one");
      await pick(page, "one");
      await drawAndPick(page, "one");
      const again = await opsInFolder(page, "one");
      check(again > one && (await ops(page)) === again, `the same one opens with it (${one} -> ${again})`);
      check((await problems(page)) === 0, "no problem is shown");
      await page.evaluate(() => {
        const proto = FileSystemFileHandle.prototype;
        const create = proto.createWritable;
        window.__mend = () => (proto.createWritable = create);
        proto.createWritable = () => Promise.reject(new DOMException("the drive is full", "QuotaExceededError"));
      });
      check((await questions(page)).length === 0, "nobody is asked");
      await drawAndPick(page, "two", "Lose edits");
      const asked = (await questions(page)).length === 1 && (await ops(page)) === start;
      check(asked, "if its folder takes no writes the user decides");
      await page.evaluate(() => window.__mend());
    });

  // without storage nothing says that the save changed the log
  const strokeWithoutStorage = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await page.evaluate(() => {
        Storage.prototype.getItem = Storage.prototype.setItem = () => {
          throw new DOMException("no storage", "SecurityError");
        };
      });
      await pick(page);
      const start = await ops(page);
      await drawAndPick(page, "one");
      const now = await ops(page);
      check(now > start, `the same notebook opens with the stroke without storage, too (${start} -> ${now})`);
    });

  // an open that was given up for another one touches nothing of what the user does in that one
  const strokeAfterGivenUpOpen = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await pick(page);
      await page.evaluate(() => {
        const read = File.prototype.arrayBuffer;
        window.__reached = false;
        const gate = new Promise((go) => (window.__go = go));
        File.prototype.arrayBuffer = async function () {
          if (this.name.endsWith(".jsonl")) {
            File.prototype.arrayBuffer = read;
            window.__reached = true;
            await gate;
          }
          return read.call(this);
        };
        window.__folder = "two";
        document.getElementById("pick-folder").parentElement.click();
      });
      await page.waitForFunction(() => window.__reached);
      await pick(page, "one");
      const start = await ops(page);
      await page.evaluate(() => window.oxnote.setTool("pen"));
      const box = await page.locator("#canvas").boundingBox();
      const [x, y] = [box.x + box.width * 0.4, box.y + box.height * 0.6];
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + 40, y);
      await page.evaluate(() => window.__go());
      await page.waitForTimeout(500);
      check((await ops(page)) === start, "an open that was given up does not end a stroke");
      await page.mouse.move(x + 80, y);
      await page.mouse.up();
      check((await ops(page)) > start, "which is there after its lift");
    });

  // a notebook without a folder cannot be saved: its stroke goes with it, or stays with it if no other one opens
  const strokeWithoutFolder = () =>
    withContext(async (context) => {
      const page = await tab(context);
      const open = (broken = false) =>
        page.evaluate(
          async ([files, broken]) => {
            const list = [];
            for (const f of files) {
              const bytes = await (await fetch(f.url)).arrayBuffer();
              const header = broken && f.path === "oxnote.json";
              list.push({ path: `n/${f.path}`, file: new File([header ? "{" : bytes], f.path.split("/").at(-1)) });
            }
            await window.oxnote.open(list);
          },
          [files, broken],
        );
      await open();
      await page.waitForFunction(() => !window.oxnote.viewer().opening());
      const start = await ops(page);
      await page.evaluate(() => {
        window.oxnote.setTool("pen");
        const v = window.oxnote.viewer();
        window.__calls = [];
        for (const name of ["pointer_moves", "pointer_up", "pointer_cancel"]) {
          const f = v[name].bind(v);
          v[name] = (...a) => (window.__calls.push(name), f(...a));
        }
      });
      const box = await page.locator("#canvas").boundingBox();
      const [x, y] = [box.x + box.width * 0.4, box.y + box.height * 0.6];
      const press = async () => {
        await page.mouse.move(x, y);
        await page.mouse.down();
        await page.mouse.move(x + 40, y);
      };
      const lift = async () => {
        await page.evaluate(() => (window.__calls = []));
        await page.mouse.move(x + 80, y);
        await page.mouse.up();
        return page.evaluate(() => window.__calls.join(" "));
      };
      await press();
      const broken = open(true);
      await page.waitForTimeout(300);
      check((await questions(page)).length === 0, "nobody is asked during a stroke");
      const kept = await lift();
      check(/pointer_up$/.test(kept), `a stroke goes on while another notebook would open: ${kept}`);
      await answer(page, "Lose edits");
      await broken;
      check((await ops(page)) > start, "and is stored: the other notebook does not open");
      // nothing is read after the answer, so no stroke can begin before the other notebook is there
      await seed(page, "two");
      await otherNotebook(page, "two");
      await page.evaluate(() => {
        window.__folder = "two";
        document.getElementById("status").textContent = "";
      });
      await page.click("label:has(#pick-folder)");
      await page.waitForSelector("#ask[open]");
      await page.evaluate(() => {
        window.__read = File.prototype.arrayBuffer;
        File.prototype.arrayBuffer = () => new Promise(() => {});
      });
      await answer(page, "Lose edits");
      await press();
      const elsewhere = await page.evaluate(() => JSON.parse(window.oxnote.viewer().writer())?.notebook);
      check(elsewhere?.startsWith("11111111"), "the other notebook opens on the answer");
      await lift();
      await page.evaluate(() => (File.prototype.arrayBuffer = window.__read));
      const there = await ops(page);
      check(there > start, `a stroke after it is one in that notebook: ${start} -> ${there}`);
    });

  // files looked at, read and folders listed by a save; what it takes must not depend on the number of assets
  const workOfASave = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await page.evaluate(async () => {
        const puts = Array.from({ length: 300 }, (_, i) => {
          const name = i.toString(16).padStart(64, "0");
          return window.__put(`one/assets/00/${name}`, "x");
        });
        await Promise.all(puts);
      });
      await pick(page);
      await stroke(page, 0.4);
      await save(page);
      await saves(page);
      const { device } = await writer(page);
      await page.evaluate(() => {
        const count = (proto, name, what) => {
          const f = proto[name];
          proto[name] = function (...args) {
            const header = this.name === "oxnote.json";
            window.__work[header ? { looks: "headers", reads: "headerReads" }[what] : what]++;
            if (header && what === "reads") window.__work.headerBytes += this.size;
            return f.apply(this, args);
          };
        };
        count(FileSystemFileHandle.prototype, "getFile", "looks");
        count(File.prototype, "arrayBuffer", "reads");
        count(FileSystemDirectoryHandle.prototype, "entries", "lists");
      });
      const work = async (before) => {
        await stroke(page, 0.5);
        await before?.();
        // no asset is still being read
        await page.waitForFunction(() => window.oxnote.quiet());
        await page.evaluate(() => {
          window.__work = { headers: 0, headerReads: 0, headerBytes: 0, looks: 0, reads: 0, lists: 0 };
        });
        await save(page);
        await saves(page);
        return page.evaluate(() => window.__work);
      };
      await page.evaluate(() => (window.__work = {}));
      const plain = await work();
      // the price of never writing into a folder of another format
      const once = ({ headerReads, headerBytes }) => headerReads === 1 && headerBytes < 100;
      check(once(plain), `a save reads oxnote.json once: ${plain.headerReads}, ${plain.headerBytes} bytes`);
      check(
        plain.headers <= 2 && plain.looks <= 3 && plain.reads === 0 && plain.lists === 0,
        `a save: ${JSON.stringify(plain)}`,
      );
      const dated = await work(() =>
        page.evaluate(async (device) => {
          const path = `${device}/00000000.jsonl`;
          const file = await (await window.__dir(["one", "log", device])).getFileHandle("00000000.jsonl");
          const before = (await file.getFile()).lastModified;
          while ((await file.getFile()).lastModified === before) {
            await window.__put(`one/log/${path}`, (await window.__logs())[path]);
          }
        }, device),
      );
      check(
        dated.headers <= 2 && dated.looks <= 4 && dated.reads === 1 && dated.lists === 0,
        `with a new date: ${JSON.stringify(dated)}`,
      );
      check(once(dated), `once with a new date, too: ${dated.headerReads}`);
      check((await writer(page)).device === device, "under the same id");
      const changed = await work(() => cloneWrites(page, device));
      check(changed.looks < 20 && changed.reads < 10, `a changed log, 300 assets: ${JSON.stringify(changed)}`);
      check(changed.headerReads === 3, `one more for the refresh and for the new file: ${changed.headerReads}`);
      check((await writer(page)).device !== device, "under a new id");
    });

  // a save follows a changed log while another folder is being read
  const followDuringOpen = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await pick(page);
      const start = await ops(page);
      await stroke(page, 0.4);
      await save(page);
      await stroke(page, 0.5);
      await cloneWrites(page, (await writer(page)).device);
      await page.evaluate(() => {
        const read = File.prototype.arrayBuffer;
        let headers = 0;
        const held = new Promise((go) => (window.__go = go));
        File.prototype.arrayBuffer = async function () {
          // the first header is read for the locks; the page has the second one when it waits for a log
          if (this.name === "oxnote.json") headers++;
          if (this.name.endsWith(".jsonl") && headers === 2 && !window.__reading) {
            window.__reading = true;
            await held;
          }
          return read.call(this);
        };
        window.__folder = "two";
      });
      await page.click("label:has(#pick-folder)");
      await page.waitForFunction(() => window.__reading);
      await save(page);
      await page.evaluate(() => window.__go());
      await status(page, "\\d pages?, |unsupported|Error|cannot|no files");
      check(/\d pages?, /.test(await text(page)), `the other folder opens: ${await text(page)}`);
      check((await ops(page)) === start, "with what is in it");
    });

  // of two folders dropped one after the other the later one opens, whichever is listed first
  const dropDuringDrop = () =>
    withContext(async (context) => {
      for (const order of [[0, 1], [1, 0]]) {
        const page = await tab(context);
        await seed(page, "one");
        await seed(page, "two");
        await otherNotebook(page, "two");
        const names = await page.evaluate(async (order) => {
          const go = [];
          const opened = [];
          const viewer = window.oxnote.viewer();
          const add = viewer.add_file.bind(viewer);
          viewer.add_file = (path, bytes) => {
            opened.push(JSON.parse(new TextDecoder().decode(bytes)).notebook.slice(0, 8));
            add(path, bytes);
          };
          for (const name of ["one", "two"]) {
            const file = await (await (await window.__dir([name])).getFileHandle("oxnote.json")).getFile();
            const entry = { isFile: true, name: "oxnote.json", file: (ok) => go.push(() => ok(file)) };
            const drop = new Event("drop", { bubbles: true, cancelable: true });
            drop.dataTransfer = { types: ["Files"], files: [], items: [{ webkitGetAsEntry: () => entry }] };
            document.getElementById("stage").dispatchEvent(drop);
          }
          for (const i of order) {
            go[i]();
            await new Promise((ok) => setTimeout(ok, 200));
          }
          return opened;
        }, order);
        check(names.join() === "11111111", `listed in the order ${order}: only the later drop is read: ${names}`);
        await page.close();
      }
    });

  // a dropped folder is still listed when the user picks another one: that one stays
  const pickDuringDrop = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      await page.evaluate(async () => {
        const dir = await window.__dir(["two"]);
        const file = await (await dir.getFileHandle("oxnote.json")).getFile();
        const entry = { isFile: true, name: "oxnote.json", file: (ok) => (window.__go = () => ok(file)) };
        const drop = new Event("drop", { bubbles: true, cancelable: true });
        drop.dataTransfer = { types: ["Files"], files: [], items: [{ webkitGetAsEntry: () => entry }] };
        document.getElementById("stage").dispatchEvent(drop);
      });
      await pick(page);
      const start = await writer(page);
      await page.evaluate(() => window.__go());
      await page.waitForTimeout(500);
      const now = await writer(page);
      check(now?.notebook === start.notebook, "a drop that comes too late does not replace what was picked after it");
    });

  // the user picks another folder while a slow one is still read: the last one picked opens, with only its files
  const openDuringOpen = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      await pick(page);
      const { notebook } = await writer(page);
      const start = await ops(page);
      await page.evaluate(() => {
        const read = File.prototype.arrayBuffer;
        const held = new Promise((go) => (window.__go = go));
        File.prototype.arrayBuffer = async function () {
          if (this.name.endsWith(".jsonl") && !window.__reading) {
            window.__reading = true;
            await held;
          }
          return read.call(this);
        };
        window.__folder = "two";
      });
      await page.click("label:has(#pick-folder)");
      await page.waitForFunction(() => window.__reading);
      await pick(page);
      const said = await text(page);
      await page.evaluate(() => window.__go());
      await page.waitForTimeout(500);
      const [now, right] = [await writer(page), await text(page)];
      check(now.notebook === notebook && !now.read_only, `the folder picked last is open: ${said}`);
      check(right === said && (await ops(page)) === start, `the other one is given up: ${right}`);
      const drawn = await stroke(page, 0.5);
      await save(page);
      check((await opsInFolder(page)) === start + drawn, "and this one is saved");
      const locks = await page.evaluate(async () => (await navigator.locks.query()).held.map((l) => l.name));
      check(
        locks.length === 2 && locks.every((l) => l.includes(notebook)),
        `with no lock on the other: ${locks.length} held`,
      );
      const second = await tab(context);
      await pick(second, "two");
      check(!(await writer(second)).read_only, "which another tab writes");
    });

  // another notebook opens once the save of the first one has ended, whose lock nobody else gets meanwhile
  const lockUntilSaved = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      await pick(page, "one");
      const start = await ops(page);
      const drawn = await stroke(page, 0.5);
      const mine = await writer(page);
      const lock = `oxnote ${mine.notebook} ${mine.device}`;
      await holdSaves(page);
      await page.click("#save");
      await page.waitForFunction(() => window.__closing);
      await page.evaluate(() => (window.__folder = "two"));
      await page.click("label:has(#pick-folder)");
      await status(page, "^saving one before the other notebook opens");
      const next = await tab(context);
      await pick(next, "one");
      check((await writer(page)).notebook === mine.notebook, "another notebook waits for the save that runs");
      check((await locksHeld(page)).held.includes(lock), "the lock stays with it");
      check((await writer(next)).read_only, "so nobody else writes meanwhile");
      await page.evaluate(() => window.__release());
      await status(page, "\\d pages?, ");
      check((await writer(page)).notebook !== mine.notebook, "then it opens");
      await status(next, "^this tab writes");
      check((await ops(next)) === start + drawn, "the next one goes on with what was saved");
    });

  // an open that waits for a save is given up for another one: it no longer ends a stroke either
  const strokeAfterGivenUpWait = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await pick(page);
      await stroke(page, 0.4);
      const start = await ops(page);
      const open = (folder) =>
        page.evaluate((folder) => {
          window.__folder = folder;
          document.getElementById("pick-folder").parentElement.click();
        }, folder);
      await holdSaves(page);
      await open("two");
      await status(page, "^saving one before");
      // the next one waits for its log
      await page.evaluate(() => {
        const read = File.prototype.arrayBuffer;
        const gate = new Promise((go) => (window.__go = go));
        window.__reached = false;
        File.prototype.arrayBuffer = async function () {
          if (this.name.endsWith(".jsonl")) {
            window.__reached = true;
            await gate;
          }
          return read.call(this);
        };
      });
      await open("one");
      await page.waitForFunction(() => window.__reached);
      await page.evaluate(() => window.oxnote.setTool("pen"));
      const box = await page.locator("#canvas").boundingBox();
      const [x, y] = [box.x + box.width * 0.4, box.y + box.height * 0.6];
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + 40, y);
      await page.evaluate(() => window.__release());
      await saves(page);
      await page.waitForTimeout(300);
      check((await ops(page)) === start, "an open that was given up while it waited for a save does not end a stroke");
      await page.mouse.move(x + 80, y);
      await page.mouse.up();
      const drawn = await ops(page);
      await page.evaluate(() => window.__go());
      await status(page, "\\d pages?, ");
      check(drawn > start && (await ops(page)) === drawn, "and the next one opens with it");
    });

  // an open that arrives after mark_saved while looks/installation_after_saving finish still waits, and a failing
  // in-flight save is not chained a second time nor forces a re-read of the target folder
  const openWhileLooksAndDoubleFail = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      await pick(page, "one");
      const mine = await writer(page);
      await stroke(page, 0.4);
      // pause writeBack inside Promise.all(looks), after w.close() and viewer.mark_saved()
      await page.evaluate(() => {
        const close = FileSystemWritableFileStream.prototype.close;
        const getFile = FileSystemFileHandle.prototype.getFile;
        window.__afterClose = false;
        window.__inLooks = false;
        const gate = new Promise((go) => (window.__releaseLooks = go));
        window.__restoreLooks = () => {
          FileSystemWritableFileStream.prototype.close = close;
          FileSystemFileHandle.prototype.getFile = getFile;
        };
        FileSystemWritableFileStream.prototype.close = async function () {
          const r = await close.call(this);
          window.__afterClose = true;
          return r;
        };
        FileSystemFileHandle.prototype.getFile = async function () {
          if (window.__afterClose && this.name.endsWith(".jsonl")) {
            window.__afterClose = false;
            window.__inLooks = true;
            await gate;
          }
          return getFile.call(this);
        };
      });
      await page.click("#save");
      await page.waitForFunction(() => window.__inLooks);
      check(!(await page.evaluate(() => window.oxnote.viewer().unsaved())), "unsaved is already false after mark_saved");
      await page.evaluate(() => (window.__folder = "two"));
      await page.click("label:has(#pick-folder)");
      await status(page, "^saving one before the other notebook opens");
      check((await writer(page)).notebook === mine.notebook, "open waits while looks finish");
      await page.evaluate(() => {
        window.__restoreLooks();
        window.__releaseLooks();
      });
      await status(page, "\\d pages?, ");
      check((await writer(page)).notebook !== mine.notebook, "then the other notebook opens cleanly");
      const msg = await page.locator("#status").textContent();
      check(!msg.includes("save stopped"), `status is not clobbered by the old save: ${msg}`);

      // a failing in-flight save is awaited once (not retried) and does not re-list the target folder
      await pick(page, "one");
      await stroke(page, 0.5);
      await page.evaluate(() => {
        const create = FileSystemFileHandle.prototype.createWritable;
        const entries = FileSystemDirectoryHandle.prototype.entries;
        window.__createCalls = 0;
        window.__twoLogLists = 0;
        const gate = new Promise((go) => (window.__releaseFail = go));
        window.__restoreFail = () => {
          FileSystemFileHandle.prototype.createWritable = create;
          FileSystemDirectoryHandle.prototype.entries = entries;
        };
        FileSystemFileHandle.prototype.createWritable = async function () {
          window.__createCalls++;
          await gate;
          throw new DOMException("the drive is full", "QuotaExceededError");
        };
        FileSystemDirectoryHandle.prototype.entries = function () {
          if (this.name === "log" && window.__folder === "two") window.__twoLogLists++;
          return entries.call(this);
        };
      });
      await page.click("#save");
      await page.waitForFunction(() => window.__createCalls === 1);
      await page.evaluate(() => {
        window.__folder = "two";
        document.getElementById("status").textContent = "";
      });
      await page.click("label:has(#pick-folder)");
      await status(page, "^saving one before the other notebook opens");
      await page.evaluate(() => window.__releaseFail());
      await answer(page, "Stay");
      await status(page, "^not opened");
      const said = await questions(page);
      const counts = await page.evaluate(() => ({
        creates: window.__createCalls,
        lists: window.__twoLogLists,
      }));
      await page.evaluate(() => window.__restoreFail());
      check(said.length === 1 && /the drive is full/.test(said[0]), `asked once with reason: ${said}`);
      check(counts.creates === 1, `failing in-flight save is not run twice (createWritable=${counts.creates})`);
      check(counts.lists === 1, `target logs are not re-listed after an immediate failure (lists=${counts.lists})`);
    });

  // a second stroke started during saveEdits while opening dropped files (dir === null) is also saved
  const secondStrokeBeforeDrop = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page, "one");
      const start = await ops(page);
      const first = await stroke(page, 0.35);
      await holdSaves(page);
      const openDrop = page.evaluate(async (files) => {
        const list = files.map(async ({ path, url }) => {
          const file = new File([await (await fetch(url)).arrayBuffer()], path.split("/").at(-1));
          return { path: `drop/${path}`, file };
        });
        return window.oxnote.open(await Promise.all(list));
      }, files);
      await status(page, "^saving one before the other notebook opens");
      await page.waitForFunction(() => window.__closing);
      // start a second stroke while the first save is in flight (left in progress for saveEdits to end and save)
      await page.evaluate(() => window.oxnote.setTool("pen"));
      const box = await page.locator("#canvas").boundingBox();
      await page.mouse.move(box.x + box.width * 0.35, box.y + box.height * 0.65);
      await page.mouse.down();
      await page.mouse.move(box.x + box.width * 0.55, box.y + box.height * 0.68);
      await page.evaluate(() => window.__release());
      await openDrop;
      await page.mouse.up();
      const asked = await questions(page);
      check(asked.length === 0, `no prompt when both strokes save before dropped files open: ${asked}`);
      check(
        (await opsInFolder(page, "one")) > start + first,
        "a second stroke begun during saveEdits is saved before dropped files open",
      );
    });

  // clicking Open folder, panning, wheeling or Fit width during page layout on a dropped or read-only notebook is not
  // an unsaved edit and triggers no confirm or beforeunload
  const nonEditsNotUnsaved = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      // 1. dropped notebook (dir === null)
      await page.evaluate(async (files) => {
        const list = files.map(async ({ path, url }) => {
          const file = new File([await (await fetch(url)).arrayBuffer()], path.split("/").at(-1));
          return { path: `one/${path}`, file };
        });
        await window.oxnote.open(await Promise.all(list));
      }, files);
      await page.waitForFunction(() => !window.oxnote.viewer().opening());
      const box = await page.locator("#canvas").boundingBox();
      const holdPreparing = (p) =>
        p.evaluate(() => {
          const v = window.oxnote.viewer();
          v.prepare_some = () => false;
          const now = performance.now.bind(performance);
          let t = now();
          performance.now = () => (t += 100);
          try {
            v.show_page(0);
          } finally {
            performance.now = now;
          }
          return v.opening();
        });
      check(await holdPreparing(page), "dropped: page is preparing");
      await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5);
      await page.mouse.wheel(0, 60);
      await page.keyboard.press("Control+0");
      await page.evaluate(() => window.oxnote.viewer().pan(10, 10));
      check(
        !(await page.evaluate(() => window.oxnote.viewer().unsaved())),
        "dropped: nav/FitWidth while opening is not unsaved",
      );
      await page.evaluate(() => {
        window.__folder = "two";
        document.getElementById("status").textContent = "";
      });
      await page.click("label:has(#pick-folder)");
      await status(page, "\\d pages?, ");
      const asked = await questions(page);
      check(asked.length === 0, `dropped: clicking Open folder while preparing asks nothing: ${asked}`);

      // 2. read-only second tab (another tab holds the lock)
      const second = await tab(context);
      await pick(second, "two");
      check((await writer(second)).read_only, "second tab is read-only");
      check(await holdPreparing(second), "read-only tab: page is preparing");
      await second.evaluate(() => {
        const v = window.oxnote.viewer();
        v.keep_touch_strokes();
        v.pan(10, 10);
        v.queue_fit_width();
        v.queue_delete_selection(false);
      });
      check(
        !(await second.evaluate(() => window.oxnote.viewer().unsaved())),
        "read-only tab: queued inputs are not unsaved",
      );
      check(await closes(second), "read-only tab: closes without a spurious beforeunload prompt");
    });

  // closes the page as a user does; false if the browser asks first, and it stays then
  async function closes(page) {
    const asked = new Promise((ok) => (page.answer = (d) => d.dismiss().then(() => ok(false))));
    const closed = page.waitForEvent("close").then(
      () => true,
      () => false,
    );
    await page.close({ runBeforeUnload: true });
    return Promise.race([asked, closed]);
  }

  // types `s` into a new text box, which stays open
  async function type(page, s) {
    const box = await page.locator("#canvas").boundingBox();
    await page.evaluate(() => window.oxnote.setTool("text"));
    await page.mouse.click(box.x + box.width * 0.6, box.y + box.height * 0.7);
    await page.waitForFunction(() => window.oxnote.viewer().editing_text());
    // in one piece: a pause between two letters, as on a busy machine, writes the first ones, and the log has no whole word
    await page.keyboard.insertText(s);
    await page.waitForFunction(() => window.oxnote.viewer().needs_tick());
  }

  // `act` runs in the page as soon as text was typed that is not written yet. Half a second later it is in the log, and
  // two steps of a test can be further apart than that on a busy machine
  const onceTyped = (page, act) =>
    page.evaluate(`{
      const v = window.oxnote.viewer();
      const waits = v.needs_tick;
      v.needs_tick = function () {
        if (!waits.call(this)) return false;
        v.needs_tick = waits;
        (${act})();
        return true;
      };
    }`);

  const inFolder = async (page, s) => Object.values(await logs(page)).some((log) => log.includes(s));

  // another notebook, or the same one again, is opened with edits that were not saved
  const unsavedEdits = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      await pick(page);
      const start = await ops(page);
      let drawn = await stroke(page, 0.4);
      await pick(page, "two");
      check((await opsInFolder(page)) === start + drawn, "what is not saved is written before another notebook opens");
      check((await opsInFolder(page, "two")) === start && (await ops(page)) === start, "into its own folder");
      await pick(page);
      drawn += await stroke(page, 0.5);
      await pick(page);
      check((await ops(page)) === start + drawn, "the same notebook opens again with it");
      check((await problems(page)) === 0, "without a problem");
      await type(page, "typed last");
      await pick(page, "two");
      check(await inFolder(page, "typed last"), "text of an open box too");
      const asked = await questions(page);
      check(asked.length === 0, `and nobody is asked: ${asked}`);
    });

  // ... and cannot be: the folder takes no writes, or the notebook was opened without one
  const unsavedEditsStay = (withFolder) =>
    withContext(async (context) => {
      const what = withFolder ? "a folder that takes no writes" : "no folder to save into";
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      if (withFolder) await pick(page);
      else {
        await page.evaluate(async (files) => {
          const list = files.map(async ({ path, url }) => {
            const file = new File([await (await fetch(url)).arrayBuffer()], path.split("/").at(-1));
            return { path: `one/${path}`, file };
          });
          await window.oxnote.open(await Promise.all(list));
        }, files);
        await page.waitForFunction(() => !window.oxnote.viewer().opening());
      }
      const { notebook } = await writer(page);
      const start = await ops(page);
      const drawn = await stroke(page, 0.4);
      await page.evaluate(() => {
        const proto = FileSystemFileHandle.prototype;
        const create = proto.createWritable;
        window.__mend = () => (proto.createWritable = create);
        proto.createWritable = () => Promise.reject(new DOMException("the drive is full", "QuotaExceededError"));
      });
      const openTwo = async (button, meanwhile = () => {}) => {
        await page.evaluate(() => {
          window.__folder = "two";
          document.getElementById("status").textContent = "";
        });
        await page.click("label:has(#pick-folder)");
        await page.waitForSelector("#ask[open]");
        await meanwhile();
        await answer(page, button);
        await status(page, "^not opened|\\d pages?, ");
      };
      await openTwo("Escape");
      const said = await questions(page);
      check(said.length === 1, `${what}: the user is asked once before edits are lost: ${said}`);
      check((withFolder ? /the drive is full/ : /not opened from a folder/).test(said[0]), "and why");
      check(/changed in "one" since it was opened/.test(said[0]), "and what");
      check(/Save and open/.test(said[0]) === withFolder, "and may try to save only where that can work");
      const now = await writer(page);
      check(now?.notebook === notebook && (await ops(page)) === start + drawn, "no: the notebook stays open");
      check((await stroke(page, 0.5)) > 0, "and takes edits");
      const { held } = await locksHeld(page);
      check(held.length === (withFolder ? 2 : 0) && held.every((l) => l.includes(notebook)), "with its own locks only");
      if (withFolder) {
        await page.evaluate(() => window.__mend());
        await save(page);
        await stroke(page, 0.6);
        await page.evaluate(() => {
          FileSystemFileHandle.prototype.createWritable = () => Promise.reject(new DOMException("gone", "AbortError"));
        });
      }
      // before anything is written again
      await page.evaluate(() => {
        window.__refuse = FileSystemFileHandle.prototype.createWritable;
      });
      await openTwo("Lose edits", async () => {
        await page.evaluate(() => window.__mend());
        await otherDevice(page, "two");
        await page.evaluate(() => (FileSystemFileHandle.prototype.createWritable = window.__refuse));
      });
      check((await writer(page)).notebook !== notebook, "yes: the other one opens");
      // read right after it opened, as nothing comes between the answer and that
      await saves(page);
      check((await ops(page)) === start + 1, "as it is after the question");
      await page.evaluate(() => window.__mend());
      check(await closes(page), "nothing of it is left to ask about");
    });

  const nameField = "#tree .entry.editing input";
  // begins to rename the open page
  const renaming = async (page, name) => {
    await page.locator("#tree [aria-current]").focus();
    await page.keyboard.press("F2");
    await page.keyboard.type(name);
  };

  // a name that is being typed is an edit like any other: it is saved, and asked about if it cannot be
  const renameUnsaved = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      await pick(page);
      await renaming(page, "Named by Save");
      await page.evaluate(() => (document.getElementById("status").textContent = ""));
      await page.keyboard.press("Control+s");
      await status(page, "^saved");
      check(await inFolder(page, "Named by Save"), "Ctrl+S during a rename saves the new name");
      check((await page.locator(nameField).count()) === 0, "and ends the rename");
      await renaming(page, "Named by button");
      await page.click("#save", { force: true });
      await saves(page);
      check(await inFolder(page, "Named by button"), "so does the Save button");
      await renaming(page, "Open name");
      check(!(await closes(page)), "the browser asks before it closes a tab during a rename");
      if (page.isClosed()) return;
      await page.keyboard.press("Escape");
      check(await closes(page), "but not after the rename was given up");
    });

  const renameDuringSlowOpen = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      await pick(page);
      const { notebook } = await writer(page);
      const slowly = (folder) =>
        page.evaluate((folder) => {
          const read = File.prototype.arrayBuffer;
          const go = new Promise((ok) => (window.__go = ok));
          File.prototype.arrayBuffer = async function () {
            window.__reading = true;
            await go;
            File.prototype.arrayBuffer = read;
            return read.call(this);
          };
          window.__reading = false;
          window.__folder = folder;
          document.getElementById("status").textContent = "";
        }, folder);
      await slowly("two");
      await page.click("label:has(#pick-folder)");
      await page.waitForFunction(() => window.__reading);
      await renaming(page, "Named while it reads");
      await page.evaluate(() => window.__go());
      await status(page, "\\d pages?, ");
      check(await inFolder(page, "Named while it reads"), "a name typed while another folder is read is saved first");
      check((await writer(page)).notebook !== notebook, "then the other notebook opens");
      const fields = await page.locator(nameField).count();
      check(fields === 0 && (await questions(page)).length === 0, "without a question");

      await pick(page);
      await page.evaluate(() => {
        const viewer = window.oxnote.viewer();
        const edit = viewer.tree_edit;
        window.__mend = () => (viewer.tree_edit = edit);
        viewer.tree_edit = () => {
          throw new Error("no names today");
        };
      });
      await slowly("two");
      await page.click("label:has(#pick-folder)");
      await page.waitForFunction(() => window.__reading);
      await renaming(page, "Refused");
      await page.evaluate(() => window.__go());
      await answer(page, "Stay");
      const said = (await questions(page)).at(-1);
      check(/It cannot be saved: the name "Refused"/.test(said), `a name that is refused is asked about: ${said}`);
      check((await page.locator(nameField).inputValue()) === "Refused", "the field keeps it");
      check((await writer(page)).notebook === notebook, "and the notebook stays");
      await page.evaluate(() => window.__mend());
      await page.locator(nameField).press("Control+s");
      await status(page, "^saved");
      check(await inFolder(page, "Refused"), "the next Save has it");
    });

  // what changes pages follows the right to write, and says why it does nothing without it
  const treeFollowsTheRight = () =>
    withContext(async (context) => {
      const first = await tab(context);
      await seed(first, "one");
      await pick(first);
      const page = await tab(context);
      await pick(page);
      const button = () =>
        page.$eval("#new-page", (el) => [el.getAttribute("aria-disabled"), el.dataset.hint, el.checkVisibility()].join("|"));
      const plus = async () => {
        await page.locator("#tree [aria-current]").hover();
        return page.locator("#tree [aria-current] .add").isVisible();
      };
      const commands = async () => {
        await page.locator("#tree [aria-current]").click({ button: "right" });
        await page.waitForSelector("#menu");
        const out = await page.$$eval("#menu button", (els) =>
          els.map((el) => [el.querySelector(".text").textContent, el.ariaDisabled === "true", el.dataset.hint ?? ""]));
        await page.keyboard.press("Escape");
        return out;
      };
      const start = await ops(page);
      check((await button()) === `true|${READ_ONLY}|true`, `another tab writes: New page says why: ${await button()}`);
      check(!(await plus()), "a row has no plus");
      const off = (await commands()).filter(([, off]) => off);
      check(
        off.map(([name]) => name).join() === "New page below,Rename,Delete…" && off.every(([, , t]) => t === READ_ONLY),
        `its menu says so too: ${JSON.stringify(off)}`,
      );
      await page.locator("#tree [aria-current]").focus();
      for (const key of ["F2", "Delete", "Control+Alt+n"]) await page.keyboard.press(key);
      await page.click("#new-page", { force: true });
      const open = await page.locator(`${nameField}, #ask[open]`).count();
      check(open === 0 && (await ops(page)) === start, "keys and the button change nothing");
      check((await page.locator(".notice").count()) > 0, "and say why");
      await first.close();
      await status(page, "^this tab writes the notebook now");
      check((await button()) === "false|New page|true", `the lock comes over: ${await button()}`);
      check(await plus(), "the row has its plus");
      check((await commands()).every(([, off, title]) => !title || !off), "and its menu every command");
      await page.click("#new-page");
      check((await page.locator(nameField).count()) === 1, "a page is created");
      await page.keyboard.press("Escape");
      // the folder cannot be read when a save has to
      const { device } = await writer(page);
      await breakFolders(page);
      await page.evaluate((device) => {
        const now = localStorage.getItem("oxnote-installation");
        localStorage.setItem("oxnote-installation", now.replaceAll(device, "22222222-2222-4222-8222-222222222222"));
        document.getElementById("save").click();
      }, device);
      await page.waitForFunction(() => window.oxnote.viewer().paused());
      const paused = await button();
      check(/^true\|(?!New page)/.test(paused), `edits pause: ${paused}`);
      await page.evaluate(() => window.__mend());
      await page.waitForFunction(() => !window.oxnote.viewer().paused());
      check((await button()) === "false|New page|true", "and go on");
    });

  const missingHeader = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const start = await opsInFolder(page);
      const drawn = await stroke(page, 0.4);
      const header = await page.evaluate(async () => {
        const dir = await window.__dir(["one"]);
        const text = await (await (await dir.getFileHandle("oxnote.json")).getFile()).text();
        await dir.removeEntry("oxnote.json");
        document.getElementById("status").textContent = "";
        return text;
      });
      await page.keyboard.press("Control+s");
      await status(page, "^sav");
      check(/^saving failed: .*oxnote.json/.test(await text(page)), `missing header: ${await text(page)}`);
      check(await page.isDisabled("#new-page"), "edits pause until the notebook can be identified");
      check((await opsInFolder(page)) === start, "no edits reach a folder without its header");
      check(!(await closes(page)), "the browser asks before it closes the tab meanwhile");
      await page.click("#sync-button");
      await page.getByRole("menuitem", { name: "Try again now" }).waitFor();
      await page.evaluate(async (text) => {
        await window.__put("one/oxnote.json", text);
        document.querySelector("#menu button").click();
      }, header);
      await page.waitForFunction(() => !window.oxnote.viewer().unsaved(), null, { timeout: 5000 });
      check((await opsInFolder(page)) === start + drawn, "the waiting stroke is saved once after the header returns");
      const next = await stroke(page, 0.6);
      await save(page);
      check((await opsInFolder(page)) === start + drawn + next, "retry leaves the save queue usable");
    });

  // a stroke that ended in a pause waits for its page, and that page stays the open one until it is stored
  const heldStrokeKeepsPage = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await page.click("#new-page");
      await page.keyboard.type("Held");
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => !window.oxnote.viewer().opening());
      await saves(page);
      const start = await opsInFolder(page);
      const box = await page.locator("#canvas").boundingBox();
      await page.evaluate(() => window.oxnote.setTool("pen"));
      await page.mouse.move(box.x + 300, box.y + 300);
      await page.mouse.down();
      await page.mouse.move(box.x + 400, box.y + 340, { steps: 5 });
      // the page itself looks at the folder between strokes only, a lock can go at any time
      const header = await page.evaluate(async () => {
        const v = window.oxnote.viewer();
        const file = await (await window.__dir(["one"])).getFileHandle("oxnote.json");
        v.news_gone("one/oxnote.json");
        try {
          v.follow(localStorage.getItem("oxnote-installation"));
        } catch {
          // it says that writing pauses
        }
        return [...new Uint8Array(await (await file.getFile()).arrayBuffer())];
      });
      check(await page.evaluate(() => window.oxnote.viewer().paused()), "writing pauses during the stroke");
      await page.mouse.up();
      check(await page.evaluate(() => window.oxnote.viewer().unsaved()), "the stroke waits");
      await page.evaluate(() => (document.getElementById("status").textContent = ""));
      await page.locator("#tree .page:not([aria-current])").first().click();
      const open = () => page.evaluate(() => [
        document.querySelector("#tree [aria-current] .label")?.textContent,
        document.getElementById("identity").textContent,
      ]);
      check((await open()).join() === "Held,Held", `the page stays open: ${await open()}`);
      check(/oxnote.json/.test(await text(page)), `and says why: ${await text(page)}`);
      await page.evaluate((bytes) => {
        const v = window.oxnote.viewer();
        v.news_file("one/oxnote.json", new Uint8Array(bytes));
        v.follow(localStorage.getItem("oxnote-installation"));
      }, header);
      await page.keyboard.press("Control+s");
      await saves(page);
      check((await opsInFolder(page)) > start, "the stroke is saved once the header is back");
      await page.locator("#tree .page:not([aria-current])").first().click();
      check((await open())[1] !== "Held", "and another page opens again");
    });

  // the header changes while a save of several files runs, after the first file or while it is written: nothing more is
  // written
  const headerDuringSave = async () => {
    for (const step of ["close", "write"]) await headerChangesAt(step);
  };
  const headerChangesAt = (step) =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const start = await opsInFolder(page);
      const header = await page.evaluate(async () => {
        const dir = await window.__dir(["one"]);
        return (await (await dir.getFileHandle("oxnote.json")).getFile()).text();
      });
      await page.evaluate(async () => {
        const c = new OffscreenCanvas(8, 8);
        c.getContext("2d").fillRect(0, 0, 8, 8);
        const file = new File([await c.convertToBlob()], "new.png", { type: "image/png" });
        const data = new DataTransfer();
        data.items.add(file);
        const input = document.getElementById("insert-file");
        input.files = data.files;
        input.dispatchEvent(new Event("change"));
      });
      await status(page, "^inserted");
      const files = await page.evaluate(() => window.oxnote.viewer().changed_files());
      check(files.length === 2, `an asset and the log are to be saved: ${files}`);
      await page.evaluate(([header, step]) => {
        const proto = FileSystemWritableFileStream.prototype;
        const real = proto[step];
        proto[step] = async function (...args) {
          proto[step] = real;
          await real.apply(this, args);
          await window.__put("one/oxnote.json", header.replace(/"format":\d+/, '"format":99'));
        };
        document.getElementById("status").textContent = "";
      }, [header, step]);
      await page.keyboard.press("Control+s");
      await status(page, "^sav");
      check(/^saving failed: .*format 99/.test(await text(page)), `the save stops: ${await text(page)}`);
      check((await opsInFolder(page)) === start, "the log is as it was");
      const asset = await page.evaluate(async (path) => {
        const parts = path.split("/");
        const dir = await window.__dir(parts.slice(0, -1));
        return (await (await dir.getFileHandle(parts.at(-1))).getFile()).size;
      }, files.find((path) => path.includes("/assets/")));
      check(asset > 0 === (step === "close"), `${step}: the asset has ${asset} bytes`);
      await page.evaluate((header) => window.__put("one/oxnote.json", header), header);
      await page.waitForFunction(() => !window.oxnote.viewer().paused());
      await saves(page);
      check((await opsInFolder(page)) > start, "and gets it once the format is back");
    });

  // another device brings the folder to a newer format: nothing is written into it, and the page says why
  const newerFormat = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const start = await ops(page);
      const header = await page.evaluate(async () => {
        const dir = await window.__dir(["one"]);
        return (await (await dir.getFileHandle("oxnote.json")).getFile()).text();
      });
      const put = (text) => page.evaluate((text) => window.__put("one/oxnote.json", text), text);
      const newer = header.replace(/"format":(\d+)/, (_, n) => `"format":${Number(n) + 1}`);
      const drawn = await stroke(page, 0.4);
      await put(newer);
      await page.evaluate(() => (document.getElementById("status").textContent = ""));
      await page.keyboard.press("Control+s");
      await status(page, "^sav");
      check(/^saving failed: .*format/.test(await text(page)), `a save finds another format: ${await text(page)}`);
      check((await opsInFolder(page)) === start, "and writes nothing");
      check((await page.$eval("#new-page", (el) => el.dataset.hint)).includes("format"), "edits pause for that reason");
      const notices = await page.$$eval(".notice", (els) => els.map((el) => el.innerText.trim()));
      const offered = notices.length === 1 && /format[^]*Open again/.test(notices[0]);
      check(offered, `one notice offers to open it: ${notices}`);
      // it is as before: edits go on by themselves
      await put(header);
      await page.waitForFunction(() => !window.oxnote.viewer().paused());
      await page.waitForFunction(() => !document.querySelector(".notice:not(.info, .leaving)"));
      await saves(page);
      check((await opsInFolder(page)) === start + drawn, "once the format is as before, all is saved");
      // the folder has another notebook now, which opens
      await stroke(page, 0.5);
      await put(header.replace(/[0-9a-f]{8}-[0-9a-f-]{27}/, "11111111-1111-4111-8111-111111111111"));
      await page.keyboard.press("Control+s");
      await page.click(".notice button:has-text('Open again')");
      await answer(page, "Lose edits");
      await status(page, "\\d pages?, ");
      check((await writer(page)).notebook.startsWith("11111111"), "Open again opens what is in the folder");
      check((await page.locator(".notice:not(.info, .leaving)").count()) === 0, "and the notice is gone");
    });

  // nothing goes into a folder of another format, also when this page could not take that in the first time
  const headerNotTakenIn = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await stroke(page, 0.3);
      await save(page);
      await saves(page);
      const { device } = await writer(page);
      const start = await opsInFolder(page);
      const drawn = await stroke(page, 0.5);
      await page.evaluate(async (device) => {
        const dir = await window.__dir(["one"]);
        window.__header = await (await (await dir.getFileHandle("oxnote.json")).getFile()).text();
        const newer = window.__header.replace(/"format":(\d+)/, (_, n) => `"format":${Number(n) + 1}`);
        await window.__put("one/oxnote.json", newer);
        const log = await (await window.__dir(["one", "log", device])).getFileHandle("00000000.jsonl");
        const proto = FileSystemFileHandle.prototype;
        const look = proto.getFile;
        proto.getFile = async function () {
          if (await this.isSameEntry(log)) throw new Error("offline");
          return look.call(this);
        };
        window.__mend = () => (proto.getFile = look);
      }, device);
      check(/^saving failed/.test(await pressSave(page)), `the log cannot be read: ${await text(page)}`);
      await page.evaluate(() => window.__mend());
      // one that tried again on its own before that still fails
      await saves(page);
      const said = await pressSave(page);
      check(/^saving failed: .*format/.test(said), `the next save knows the format: ${said}`);
      await page.waitForTimeout(1500);
      check((await opsInFolder(page)) === start, "and no save writes");
      await page.evaluate(() => window.__put("one/oxnote.json", window.__header));
      await page.waitForFunction(() => !window.oxnote.viewer().paused());
      await saves(page);
      check((await opsInFolder(page)) === start + drawn, "until the format is as before");
    });

  // the look right before the write does not rely on what the page or the store know of oxnote.json
  const headerLookedAt = () =>
    withContext(async (context) => {
      for (const kind of ["format", "notebook", "unreadable", "text", "fraction", "twice", "mark", "missing"]) {
        const page = await tab(context);
        await seed(page, kind);
        await pick(page, kind);
        const start = await opsInFolder(page, kind);
        await stroke(page, 0.5);
        await page.evaluate(async (kind) => {
          // from when the log is being written; the date and mostly the size are those the page knows
          const look = FileSystemFileHandle.prototype.getFile;
          FileSystemFileHandle.prototype.getFile = async function () {
            const file = await look.call(this);
            if (this.name !== "oxnote.json" || !window.__writing) return file;
            if (kind === "missing") throw new DOMException("gone", "NotFoundError");
            const text = await file.text();
            const other = {
              format: text.replace(/"format":\d+/, '"format":10'),
              notebook: text.replace(/[0-9a-f]{8}-/, "11111111-"),
              unreadable: text.replace("{", "["),
              // JSON.parse takes these, the store does not
              text: text.replace(/"format":(\d+)/, '"format":"$1"'),
              fraction: text.replace(/"format":(\d+)/, '"format":$1.0'),
              twice: text.replace("{", '{"format":1,'),
              mark: `\ufeff${text}`,
            }[kind];
            return new File([other], file.name, { lastModified: file.lastModified });
          };
          const writable = FileSystemFileHandle.prototype.createWritable;
          FileSystemFileHandle.prototype.createWritable = function (...a) {
            window.__writing = true;
            return writable.apply(this, a);
          };
        }, kind);
        await page.evaluate(() => (document.getElementById("status").textContent = ""));
        await page.keyboard.press("Control+s");
        await status(page, "^sav");
        check(/^saving failed/.test(await text(page)), `${kind}: ${await text(page)}`);
        check((await opsInFolder(page, kind)) === start, `${kind}: nothing is written`);
        await page.close();
      }
    });

  // "Lose edits" is for the edits there are at that moment: nothing is read or waited for after it
  const answerIsLast = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      await pick(page);
      const start = await opsInFolder(page);
      await stroke(page, 0.5);
      const pickTwo = () =>
        page.evaluate(() => {
          const proto = FileSystemFileHandle.prototype;
          const create = (window.__create ??= proto.createWritable);
          window.__mend = () => (proto.createWritable = create);
          proto.createWritable = () => Promise.reject(new DOMException("the drive is full", "QuotaExceededError"));
          window.__folder = "two";
          document.getElementById("status").textContent = "";
          document.getElementById("pick-folder").parentElement.click();
        });
      await pickTwo();
      await page.waitForSelector("#ask[open]");
      const after = await page.evaluate(async () => {
        const said = { reads: 0 };
        const read = File.prototype.arrayBuffer;
        const viewer = window.oxnote.viewer();
        // what is read once it is open is no matter
        viewer.open = () => {
          File.prototype.arrayBuffer = read;
          delete viewer.open;
          return viewer.open();
        };
        File.prototype.arrayBuffer = function () {
          said.reads++;
          return read.call(this);
        };
        const notebook = () => JSON.parse(window.oxnote.viewer().writer()).notebook;
        const before = notebook();
        document.querySelector("#ask .danger").click();
        // before any other input can come
        await new Promise((go) => {
          const { port1, port2 } = new MessageChannel();
          port1.onmessage = go;
          port2.postMessage(0);
        });
        return { ...said, opened: notebook() !== before };
      });
      check(after.opened && after.reads === 0, `the other notebook opens at once: ${JSON.stringify(after)}`);
      await page.evaluate(() => window.__mend());
      check((await opsInFolder(page, "one")) === start, "the edits are lost, as was said");
      // a save of another tab came in between: what was read is old, and the question comes again
      await status(page, "\\d pages?, ");
      await pick(page);
      await stroke(page, 0.6);
      await pickTwo();
      await page.waitForSelector("#ask[open]");
      await page.evaluate(() => {
        const key = "oxnote-installation";
        localStorage.setItem(key, `${localStorage.getItem(key)} `);
        document.querySelector("#ask .danger").click();
      });
      await page.waitForFunction(() => document.getElementById("ask").open);
      check(!(await writer(page)).notebook.startsWith("11111111"), "nothing opens on an answer that is out of date");
      await answer(page, "Lose edits");
      await status(page, "\\d pages?, ");
      check((await writer(page)).notebook.startsWith("11111111"), "the next one counts");
      await page.evaluate(() => window.__mend());
    });

  // and not for a paste or a file that comes while the question is there: it was not asked about
  const answerIsForWhatWasThere = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      const pickTwo = async () => {
        await page.evaluate(() => {
          window.__folder = "two";
          document.getElementById("status").textContent = "";
        });
        await page.click("label:has(#pick-folder)");
        await page.waitForSelector("#ask[open]");
      };
      // without a folder nothing is written, and the text box stays open under the question
      const openOne = () =>
        page.evaluate(async (files) => {
          const list = files.map(async ({ path, url }) => {
            const file = new File([await (await fetch(url)).arrayBuffer()], path.split("/").at(-1));
            return { path: `one/${path}`, file };
          });
          await window.oxnote.open(await Promise.all(list));
        }, files);
      const asked = () => page.evaluate(() => window.__questions.length);
      const inOne = async () => !(await writer(page)).notebook.startsWith("11111111");
      const late = {
        async paste() {
          await page.evaluate(() => {
            navigator.clipboard.readText = () => new Promise((go) => (window.__go = () => go(" and pasted")));
          });
          await page.mouse.click(...inBox, { button: "right" });
          await page.locator("#menu button", { hasText: "Paste" }).click();
        },
        async file() {
          await page.evaluate(() => {
            const read = File.prototype.arrayBuffer;
            File.prototype.arrayBuffer = function () {
              if (this.name !== "late.png") return read.call(this);
              return new Promise((go) => (window.__go = go)).then(() => read.call(this));
            };
          });
          const pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAA" +
            "AABJRU5ErkJggg==";
          await page.setInputFiles("#insert-file",
            { name: "late.png", mimeType: "image/png", buffer: Buffer.from(pixel, "base64") });
        },
        // typed before: it is written while the question is there, and was asked about
        nothing: () => page.evaluate(() => (window.__go = () => {})),
      };
      const box = await page.locator("#canvas").boundingBox();
      const inBox = [box.x + 305, box.y + 303];
      for (const [what, wait] of Object.entries(late)) {
        await openOne();
        await page.evaluate(() => window.oxnote.setTool("text"));
        await page.mouse.click(box.x + 300, box.y + 300);
        await page.keyboard.type("typed");
        await wait();
        await page.waitForFunction(() => window.__go);
        const before = await asked();
        await pickTwo();
        const text = () => page.evaluate(() => window.oxnote.viewer().text_edits());
        const [start, items] = [await text(), await ops(page)];
        await page.evaluate(() => window.__go());
        await page.waitForTimeout(1500);
        if (what === "paste") check((await text()) > start, "the paste lands under the question");
        if (what === "file") check((await ops(page)) > items, "the file lands under the question");
        await page.click("#ask .danger");
        if (what !== "nothing") {
          await page
            .waitForFunction((n) => window.__questions.length === n + 2, before, { timeout: 5000 })
            .catch(() => {});
          const [again, stays] = [(await asked()) - before, await inOne()];
          check(again === 2 && stays, `${what}: asked again, nothing is lost yet: ${again} questions, ${stays}`);
          if (again !== 2) return;
          await answer(page, "Lose edits");
        }
        await status(page, "\\d pages?, ");
        check(!(await inOne()) && (await asked()) === before + (what === "nothing" ? 1 : 2), `${what}: then it opens`);
        await page.evaluate(() => (window.__go = null));
      }
    });

  // Save with a name that is refused does not say that all is well
  const refusedNameAtSave = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await page.evaluate(() => {
        const viewer = window.oxnote.viewer();
        const edit = viewer.tree_edit;
        window.__mend = () => (viewer.tree_edit = edit);
        viewer.tree_edit = () => {
          throw new Error("no names today");
        };
      });
      const notices = () =>
        page.$$eval(".notice:not(.leaving)", (els) => els.map((el) => el.innerText.trim()).join("|"));
      for (const count of [0, 1]) {
        if (count) await stroke(page, 0.5);
        else await renaming(page, "Refused");
        await page.evaluate(() => (document.getElementById("status").textContent = ""));
        await page.keyboard.press("Control+s");
        await saves(page);
        const [said, shown] = [await text(page), await notices()];
        check(said === `saved ${count} file${count === 1 ? "" : "s"}, but not the name "Refused": it was refused`, `Save says it: ${said}`);
        check(/No names today/.test(shown) && !/Nothing to save|Saved in/.test(shown), `and why: ${shown}`);
        check((await page.locator(nameField).inputValue()) === "Refused", "the field keeps the name");
      }
      await page.evaluate(() => window.__mend());
      await page.locator(nameField).press("Control+s");
      await status(page, "^saved 1 file$");
      check(await inFolder(page, "Refused"), "until it is taken");
    });

  // an open menu follows the right to write
  const menuFollowsTheRight = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await page.evaluate(async () => {
        const dir = await window.__dir(["one"]);
        window.__header = await (await (await dir.getFileHandle("oxnote.json")).getFile()).text();
      });
      await stroke(page, 0.5);
      const states = () => page.$$eval("#menu button", (els) => els.map((el) => el.ariaDisabled === "true").join());
      const row = page.locator("#tree [aria-current]");
      await row.click({ button: "right" });
      await page.waitForSelector("#menu");
      const free = await states();
      const several = (states) => states.split("true").length;
      check(several(free) < 4, `the menu has its commands: ${free}`);
      const at = await page.locator("#menu").boundingBox();
      await page.keyboard.press("End");
      const chosen = () => page.evaluate(() => document.activeElement.querySelector(".text")?.textContent);
      const last = await chosen();
      await page.evaluate(async () => {
        await window.__put("one/oxnote.json", window.__header.replace(/"format":\d+/, '"format":99'));
        document.getElementById("save").click();
      });
      await page.waitForFunction(() => window.oxnote.viewer().paused());
      const off = await states();
      check(off !== free && /true,true,true/.test(off), `edits pause: the open menu says so: ${off}`);
      check((await row.getAttribute("class")).includes("target"), "its row is still marked");
      const now = await page.locator("#menu").boundingBox();
      check(now.x === at.x && now.y === at.y, "it stays where it is");
      await page.keyboard.press("End");
      await page.evaluate(() => window.__put("one/oxnote.json", window.__header));
      await page.waitForFunction(() => !window.oxnote.viewer().paused());
      await page.waitForFunction((free) =>
        [...document.querySelectorAll("#menu button")].map((el) => el.ariaDisabled === "true").join() === free, free);
      check((await chosen())?.length > 0, `and has them again, the choice (${last}) stays on ${await chosen()}`);
      await page.keyboard.press("Escape");
      check(await row.evaluate((el) => !el.classList.contains("target") && el === document.activeElement),
        "the focus goes back to where it came from");
    });

  // the page follows the folder with the next save, as its id in the browser's storage is another one
  const loseId = async (page, n) => {
    const { device } = await writer(page);
    await page.evaluate(([from, to]) => {
      const stored = localStorage.getItem("oxnote-installation");
      localStorage.setItem("oxnote-installation", stored.replaceAll(from, to));
    }, [device, `33333333-3333-4333-8333-33333333333${n}`]);
  };
  // from now on every file has the same date, as with a coarse clock
  const oneDate = (page) =>
    page.evaluate(() => {
      const proto = FileSystemFileHandle.prototype;
      const look = proto.getFile;
      proto.getFile = async function () {
        const file = await look.call(this);
        return new File([file], file.name, { lastModified: 1 });
      };
    });
  const headerText = (page) =>
    page.evaluate(async () => {
      const file = await (await window.__dir(["one"])).getFileHandle("oxnote.json");
      return (await file.getFile()).text();
    });
  const putHeader = (page, s) => page.evaluate((s) => window.__put("one/oxnote.json", s), s);
  const nextFormat = (s) => s.replace(/"format":(\d+)/, (_, n) => `"format":${Number(n) + 1}`);
  const saveNow = (page) =>
    page.evaluate(async () => {
      window.oxnote.save(false);
      await window.oxnote.saves();
    });

  // every refresh reads oxnote.json: its size and date do not tell that it is another one
  const headerOfTheSameDate = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await oneDate(page);
      await pick(page);
      await saves(page);
      const header = await headerText(page);
      await putHeader(page, nextFormat(header));
      await loseId(page, 0);
      await saveNow(page);
      const why = await page.evaluate(() => window.oxnote.viewer().paused());
      check(/format/.test(why), `the refresh sees the other format: ${why}`);
      // back to what it was, date and size too, and with it what another device wrote meanwhile
      const id = "00000000-0000-4000-8000-0000000000b0";
      const op = { type: "create_section", id, pos: "z0", name: "Meanwhile" };
      await page.evaluate((line) => window.__put("one/log/00000000-0000-4000-8000-0000000000ef/00000000.jsonl", line),
        `${JSON.stringify({ seq: 1, clock: 9_000_000, time: 0, op })}\n`);
      await saveNow(page);
      check(await page.evaluate(() => !!window.oxnote.viewer().paused()), "still paused with the other device's log");
      await putHeader(page, header);
      await page.evaluate(() => {
        const v = window.oxnote.viewer();
        const file = v.news_file;
        window.__given = [];
        v.news_file = function (path, bytes) {
          window.__given.push(path.split("/").slice(-2).join("/"));
          return file.call(this, path, bytes);
        };
      });
      await saveNow(page);
      const given = (await page.evaluate(() => window.__given)).sort().join();
      check(given === "00000000-0000-4000-8000-0000000000ef/00000000.jsonl,one/oxnote.json",
        `what the store did not take is handed in again, though as before: ${given}`);
      check(!(await page.evaluate(() => window.oxnote.viewer().paused())), "edits go on once it is back");
      const tree = await page.$$eval("#tree .label", (els) => els.map((el) => el.textContent).join());
      check(/Meanwhile/.test(tree), `the log that was read during the pause is taken in: ${tree}`);
      check((await page.locator(".notice:not(.info, .leaving)").count()) === 0, "and nothing is wrong any more");
    });

  const refreshWaitsForStroke = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await saves(page);
      const box = await page.locator("#canvas").boundingBox();
      await page.evaluate(() => {
        window.oxnote.setTool("pen");
        window.__work = [];
        const look = FileSystemFileHandle.prototype.getFile;
        FileSystemFileHandle.prototype.getFile = function () {
          window.__work.push(this.name);
          return look.call(this);
        };
        const v = window.oxnote.viewer();
        const follow = v.follow;
        v.follow = function (...a) {
          window.__work.push("follow");
          return follow.apply(this, a);
        };
      });
      await loseId(page, 1);
      await page.mouse.move(box.x + 300, box.y + 300);
      await page.mouse.down();
      await page.mouse.move(box.x + 350, box.y + 320, { steps: 5 });
      await page.evaluate(() => void window.oxnote.save(false));
      for (let i = 0; i < 8; i++) {
        await page.mouse.move(box.x + 350 + 10 * i, box.y + 320);
        await page.waitForTimeout(50);
      }
      const during = await page.evaluate(() => window.__work.join());
      check(during === "", `no refresh under a stroke: ${during}`);
      await page.mouse.up();
      await page.evaluate(() => window.oxnote.saves());
      const after = await page.evaluate(() => window.__work.join());
      check(/oxnote.json.*follow/.test(after), `it comes with the lift: ${after}`);
    });

  const notices = (page) =>
    page.$$eval(".notice:not(.info, .leaving) span", (els) => els.map((el) => el.textContent.trim()).join("|"));
  const waitForWaitingNotice = (page) =>
    page.waitForFunction(
      () =>
        [...document.querySelectorAll(".notice:not(.info, .leaving) span")].some((el) =>
          el.textContent.includes("waiting to be saved"),
        ),
      null,
      { timeout: 30000 },
    );

  // what was typed while the folder was read, which then could not be taken in, is kept: that is said once
  const typedIntoAPause = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await saves(page);
      await page.evaluate(() => {
        const gate = new Promise((go) => (window.__open = go));
        const proto = FileSystemDirectoryHandle.prototype;
        const entries = proto.entries;
        window.__mend = () => (proto.entries = entries);
        proto.entries = async function* () {
          window.__held = true;
          await gate;
          throw new Error("the drive is away");
        };
      });
      await loseId(page, 3);
      await page.evaluate(() => void window.oxnote.save(false));
      await page.waitForFunction(() => window.__held);
      await onceTyped(page, () => window.__open());
      await type(page, "kept words");
      await page.waitForFunction(() => window.oxnote.viewer().paused());
      check(await page.evaluate(() => window.oxnote.viewer().needs_tick()), "text waits in the open box");
      await waitForWaitingNotice(page);
      check(/waiting to be saved/.test(await notices(page)), `kept input is said to wait: ${await notices(page)}`);
      check((await page.locator(".notice:not(.info, .leaving)").count()) === 1, "in one notice");
      check(await page.evaluate(() => window.oxnote.viewer().unsaved()), "it counts as unsaved");
      if (await page.isVisible("#sync")) await page.evaluate(() => document.getElementById("close-sync").click());
      for (const el of await page.$$(".notice:not(.leaving) [aria-label=Dismiss]")) await el.click();
      await page.waitForTimeout(1500);
      check((await notices(page)) === "", `once dismissed it stays away: ${await notices(page)}`);
      check(!(await page.isVisible("#sync")), "and so does the sync panel");
      check(!(await closes(page)), "the browser asks before it closes the tab");
      await page.keyboard.press("Control+s");
      await waitForWaitingNotice(page);
      check(/waiting to be saved/.test(await notices(page)), `a save says it again: ${await notices(page)}`);
      await page.evaluate(() => window.__mend());
      await page.waitForFunction(() => !window.oxnote.viewer().paused() && !window.oxnote.viewer().unsaved());
      await saves(page);
      check(await inFolder(page, "kept words"), "it is saved once the folder can be read");
      check((await notices(page)) === "", `and the notice goes by itself: ${await notices(page)}`);
      check(await closes(page), "the tab closes without a question");
    });

  // a stroke that ended in a pause: said until it is stored, or that it went with its page
  const strokeIntoAPause = (deleted) =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await page.click("#new-page");
      await page.keyboard.type("Mine");
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => !window.oxnote.viewer().opening());
      await save(page);
      const { device } = await writer(page);
      const id = await page.evaluate(async (device) => {
        const log = (await window.__logs())[`${device}/00000000.jsonl`];
        return log.trim().split("\n")
          .map((l) => JSON.parse(l)).flatMap((s) => [s, ...(s.more ?? [])]).map((s) => s.op)
          .findLast((op) => op.type === "create_page").id;
      }, device);
      const box = await page.locator("#canvas").boundingBox();
      await page.evaluate(() => window.oxnote.setTool("pen"));
      await page.mouse.move(box.x + 300, box.y + 300);
      await page.mouse.down();
      await page.mouse.move(box.x + 400, box.y + 340, { steps: 5 });
      await page.evaluate(() => window.oxnote.viewer().pause("the drive is away"));
      await page.mouse.up();
      check(/waiting to be saved/.test(await notices(page)), `it waits: ${await notices(page)}`);
      check(!(await closes(page)), "the browser asks before it closes the tab");
      if (deleted) {
        const op = { type: "delete_page", id };
        await page.evaluate((line) => window.__put("one/log/00000000-0000-4000-8000-0000000000ef/00000000.jsonl", line),
          `${JSON.stringify({ seq: 1, clock: 9_000_000, time: 0, op })}\n`);
      }
      await loseId(page, 2);
      await saveNow(page);
      check(!(await page.evaluate(() => window.oxnote.viewer().paused())), "edits go on");
      if (!deleted) return check((await notices(page)) === "", `and the notice goes: ${await notices(page)}`);
      const said = await notices(page);
      check(/another device deleted .*lost/i.test(said), `the stroke went with its page: ${said}`);
      await page.waitForTimeout(4500);
      check((await notices(page)) === said, "which stays until it is dismissed");
    });

  // edits can go on, but the log with the stroke that was erased is away: a save does not say that all is saved
  const strokeAway = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const box = await page.locator("#canvas").boundingBox();
      const line = async (tool, y) => {
        await page.evaluate((tool) => window.oxnote.setTool(tool), tool);
        await page.mouse.move(box.x + 300, box.y + y);
        await page.mouse.down();
        await page.mouse.move(box.x + 400, box.y + y, { steps: 8 });
      };
      await line("pen", 300);
      await page.mouse.up();
      await save(page);
      const { device } = await writer(page);
      await loseId(page, 4);
      await saveNow(page);
      check((await writer(page)).device !== device, "the stroke is of another device now");
      await page.evaluate(() => {
        window.oxnote.setTool("eraser");
        window.oxnote.viewer().stop_motion();
      });
      await page.mouse.move(box.x + 350, box.y + 250);
      await page.mouse.down();
      await page.evaluate(() => window.oxnote.viewer().pause("the drive is away"));
      await page.mouse.move(box.x + 350, box.y + 350, { steps: 20 });
      await page.mouse.up();
      const log = await page.evaluate(async (device) => {
        const text = (await window.__logs())[`${device}/00000000.jsonl`];
        await (await window.__dir(["one", "log"])).removeEntry(device, { recursive: true });
        return text;
      }, device);
      await loseId(page, 5);
      await saveNow(page);
      const state = () => page.evaluate(() => {
        const v = window.oxnote.viewer();
        return [!!v.paused(), v.unsaved(), v.changed_files().length].join();
      });
      check((await state()) === "false,true,0", `it waits without a pause: ${await state()}`);
      check(!/nothing to save/i.test(await pressSave(page)), `a save does not hide it: ${await text(page)}`);
      check(/waiting to be saved/.test(await notices(page)), `it says what waits: ${await notices(page)}`);
      check(!(await closes(page)), "the browser asks before it closes the tab");
      await page.evaluate(([device, log]) => window.__put(`one/log/${device}/00000000.jsonl`, log), [device, log]);
      check(await page.isEnabled("#save"), "the button works although no file changed");
      await page.click("#save", { timeout: 3000 }).catch(() => {});
      await saves(page);
      check((await state()) === "false,false,0", `the next save looks for it: ${await state()}`);
      check(await page.isDisabled("#save"), "and then it has nothing to do");
      check((await notices(page)) === "", `and the notice goes: ${await notices(page)}`);
    });

  // a pen of the browser's own, which can go without its pointerup
  const penOf = async (page) => {
    const cdp = await page.context().newCDPSession(page);
    const box = await page.locator("#canvas").boundingBox();
    const send = (type, dx, dy, buttons) =>
      cdp.send("Input.dispatchMouseEvent", {
        type,
        x: box.x + dx,
        y: box.y + dy,
        pointerType: "pen",
        button: type === "mouseMoved" ? "none" : "left",
        buttons,
        force: buttons ? 0.6 : 0,
      });
    return {
      cdp,
      box,
      down: (dx, dy) => send("mousePressed", dx, dy, 1),
      move: (dx, dy) => send("mouseMoved", dx, dy, 1),
      hover: (dx, dy) => send("mouseMoved", dx, dy, 0),
      up: (dx, dy) => send("mouseReleased", dx, dy, 0),
    };
  };
  // the page does not hear of a lift, however it comes
  const loseLifts = (page) =>
    page.evaluate(() => {
      for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
        window.addEventListener(type, (e) => window.__deaf && e.stopImmediatePropagation(), true);
      }
      window.__deaf = true;
    });

  // the lift of a pen never comes: its stroke ends as with one once it is sure that it is over, and not before
  const lostLift = () =>
    withContext(async (context) => {
      for (const proof of ["hover", "pen", "mouse", "hidden", "freeze", "resume", "finger"]) {
        const page = await tab(context);
        await seed(page, proof);
        await pick(page, proof);
        await page.evaluate(() => window.oxnote.setTool("pen"));
        const pen = await penOf(page);
        await pen.hover(200, 240);
        const [start, inThere] = [await ops(page), await opsInFolder(page, proof)];
        await loseLifts(page);
        await pen.down(210, 245);
        await pen.move(250, 260);
        await pen.move(290, 245);
        await page.evaluate(() => {
          window.__saved = false;
          window.oxnote.save().then(() => (window.__saved = true));
        });
        // a pen that rests, and the hand beside it
        const touch = (type, touchPoints) => pen.cdp.send("Input.dispatchTouchEvent", { type, touchPoints });
        await touch("touchStart", [{ x: pen.box.x + 500, y: pen.box.y + 400 }]);
        await touch("touchEnd", []);
        await page.waitForTimeout(1200);
        check((await ops(page)) === start && !(await page.evaluate(() => window.__saved)),
          `${proof}: a pen that rests goes on, and the save waits`);
        await pen.move(330, 260);
        if (proof === "hover") {
          await pen.up(330, 260);
          await pen.hover(340, 260);
        } else if (proof === "pen") {
          // the tip came back without a move before
          await page.evaluate(([x, y]) => {
            const at = { pointerId: 91, pointerType: "pen", isPrimary: true, clientX: x, clientY: y, bubbles: true };
            window.__deaf = false;
            const capture = Element.prototype.setPointerCapture;
            Element.prototype.setPointerCapture = () => {};
            const stage = document.getElementById("stage");
            const send = (type, dx, buttons) => stage.dispatchEvent(
              new PointerEvent(type, { ...at, clientX: x + dx, buttons, button: 0, pressure: buttons ? 0.5 : 0 }));
            send("pointerdown", 0, 1);
            send("pointermove", 40, 1);
            send("pointerup", 40, 0);
            Element.prototype.setPointerCapture = capture;
          }, [pen.box.x + 300, pen.box.y + 400]);
        } else if (proof === "mouse") {
          const press = () => page.evaluate(() => document.getElementById("t-hand").dispatchEvent(
            new PointerEvent("pointerdown", { pointerId: 1, pointerType: "mouse", isPrimary: true, bubbles: true })));
          await pen.move(331, 260);
          await press();
          await page.waitForTimeout(200);
          check((await ops(page)) === start, "a mouse beside a pen that draws does not end the stroke");
          await page.waitForTimeout(600);
          await press();
        } else if (proof === "hidden") {
          await page.evaluate(() => {
            Object.defineProperty(document, "hidden", { value: true, configurable: true });
            document.dispatchEvent(new Event("visibilitychange"));
            delete document.hidden;
          });
        } else if (proof === "freeze" || proof === "resume") {
          // a browser without a window does not send these
          await page.evaluate((type) => document.dispatchEvent(new Event(type)), proof);
        } else {
          // a finger is no proof: the hand rests on the page
          await touch("touchStart", [{ x: pen.box.x + 500, y: pen.box.y + 400 }]);
          await touch("touchEnd", []);
          await page.waitForTimeout(300);
          check((await ops(page)) === start, "a finger does not end the stroke of a pen");
          await page.evaluate(() => (window.__deaf = false));
          await pen.up(330, 260);
        }
        const saved = await page.waitForFunction(() => window.__saved, null, { timeout: 4000 })
          .then(() => true, () => false);
        check(saved, `${proof}: the save goes on`);
        check((await ops(page)) > start, `${proof}: the ink is kept`);
        check((await opsInFolder(page, proof)) > inThere, `${proof}: and in the folder`);
        const shown = await page.waitForFunction(() => document.querySelector(".notice"), null, { timeout: 2000 })
          .then(() => true, () => false);
        check(shown, `${proof}: notices show again`);
        // and the pen writes as before
        await page.evaluate(() => (window.__deaf = false));
        await pen.hover(340, 300);
        const before = await ops(page);
        await pen.down(350, 330);
        await pen.move(400, 340);
        await pen.up(400, 340);
        check((await ops(page)) > before, `${proof}: the next stroke is drawn`);
        await page.close();
      }
    });

  // the button works for a name that is being typed, and only while there is one
  const saveTypedName = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await page.locator("#tree [aria-current]").focus();
      await page.keyboard.press("F2");
      check(await page.isDisabled("#save"), "nothing is typed yet");
      await page.keyboard.type("Typed");
      check(await page.isEnabled("#save"), "a name is typed");
      await page.keyboard.press("Escape");
      check(await page.isDisabled("#save"), "it was given up");
      await page.keyboard.press("F2");
      await page.keyboard.type("Typed");
      await page.click("#save", { timeout: 3000 }).catch(() => {});
      await page.waitForTimeout(300);
      await saves(page);
      check(await inFolder(page, "Typed"), "one click saves it");
      check(await page.isDisabled("#save"), "and there is nothing left");
    });

  // Save while a stroke is drawn waits for its lift, saves once and says so then
  const saveUnderStroke = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const start = await opsInFolder(page);
      const box = await page.locator("#canvas").boundingBox();
      await page.evaluate(() => {
        window.oxnote.setTool("pen");
        const el = document.getElementById("status");
        el.textContent = "";
        window.__said = [];
        const said = new MutationObserver(() => el.textContent && window.__said.push(el.textContent));
        said.observe(el, { childList: true });
      });
      await page.mouse.move(box.x + 300, box.y + 300);
      await page.mouse.down();
      await page.mouse.move(box.x + 360, box.y + 340, { steps: 5 });
      check(await page.isEnabled("#save"), "there is something to save under the stroke");
      await page.keyboard.press("Control+s");
      await page.waitForTimeout(400);
      await page.keyboard.press("Control+s");
      await page.waitForTimeout(400);
      check((await page.evaluate(() => window.__said.join())) === "", "nothing is said before the lift");
      await page.mouse.up();
      await saves(page);
      check((await page.evaluate(() => window.__said.join())) === "saved 1 file",
        `one save with the stroke in it: ${await page.evaluate(() => window.__said.join())}`);
      check((await opsInFolder(page)) > start && !(await page.evaluate(() => window.oxnote.viewer().unsaved())),
        "all is in the folder");
      check(await page.isDisabled("#save"), "and nothing is left to save");
      // the next stroke gets its own
      await page.mouse.down();
      await page.mouse.move(box.x + 420, box.y + 380, { steps: 5 });
      await page.keyboard.press("Control+s");
      await page.mouse.up();
      await saves(page);
      check((await page.evaluate(() => window.__said.length)) === 2, "a second one, too");
    });

  // an earlier save finishing does not clear atLift for a save waiting on a new stroke
  const saveUnderStrokeOverlap = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const box = await page.locator("#canvas").boundingBox();
      await page.evaluate(() => {
        window.oxnote.setTool("pen");
        window.__notices = [];
        new MutationObserver(() => {
          for (const el of document.querySelectorAll(".notice")) window.__notices.push(el.textContent.trim());
        }).observe(document.getElementById("notices"), { childList: true, subtree: true });
      });
      await page.mouse.move(box.x + 260, box.y + 260);
      await page.mouse.down();
      await page.mouse.move(box.x + 310, box.y + 280, { steps: 3 });
      await page.mouse.up();
      await page.evaluate(() => {
        const orig = FileSystemWritableFileStream.prototype.close;
        let held = false;
        FileSystemWritableFileStream.prototype.close = async function (...a) {
          if (!held) {
            held = true;
            await new Promise((go) => (window.__release = go));
            FileSystemWritableFileStream.prototype.close = orig;
          }
          return orig.apply(this, a);
        };
        window.__s1 = window.oxnote.save(true);
      });
      await page.waitForFunction(() => window.__release);
      // start stroke 2 and queue Save #2 while Save #1 is writing
      await page.mouse.move(box.x + 340, box.y + 260);
      await page.mouse.down();
      await page.mouse.move(box.x + 390, box.y + 280, { steps: 3 });
      await page.evaluate(() => {
        window.__s2 = window.oxnote.save(true);
      });
      // finish Save #1 while stroke 2 is still down
      await page.evaluate(async () => {
        window.__release();
        await window.__s1;
      });
      await page.waitForTimeout(50);
      // press Save again under the same stroke 2: must coalesce with Save #2
      const same = await page.evaluate(() => window.oxnote.save(true) === window.__s2);
      await page.mouse.up();
      await saves(page);
      await page.waitForTimeout(50);
      const seen = await page.evaluate(() => window.__notices);
      check(same && !seen.includes("Nothing to save"),
        `coalesced=${same}, notices=${JSON.stringify(seen)}`);
    });

  // opening another notebook clears any dropped-change notice and count from the previous one
  const droppedClearedOnOpen = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      await pick(page);
      await page.click("#new-page");
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => !window.oxnote.viewer().opening());
      await type(page, "stored");
      await page.waitForFunction(() => !window.oxnote.viewer().needs_tick());
      await page.evaluate(() => window.oxnote.save(false));
      await saves(page);
      const { block } = await lastOp(page, "create_block");
      const box = await page.locator("#canvas").boundingBox();
      await page.mouse.dblclick(box.x + box.width * 0.6 + 6, box.y + box.height * 0.7 + 6);
      await page.waitForFunction(() => window.oxnote.viewer().editing_text());
      await onceTyped(page, () => window.oxnote.viewer().pause("away"));
      await page.keyboard.insertText(" more");
      await page.waitForFunction(() => window.oxnote.viewer().paused());
      await theyWrite(page, [{ type: "delete_block", id: block.id }]);
      await loseId(page, 6);
      await saveNow(page);
      check(/your last change is lost/i.test(await notices(page)), "dropped notice shown");
      await page.evaluate(() => (window.__folder = "two"));
      await page.click("label:has(#pick-folder)");
      await status(page, "\\d pages?, ");
      check(!/deleted/.test(await notices(page)), `cleared on open: ${await notices(page)}`);
    });

  // what another device writes into the log it has in the folder
  const theyWrite = (page, ops) =>
    page.evaluate((log) => window.__put("one/log/00000000-0000-4000-8000-0000000000ef/00000000.jsonl", log),
      ops.map((op, i) => `${JSON.stringify({ seq: i + 1, clock: 9_000_000 + i, time: 0, op })}\n`).join(""));
  // the last operation of this kind that this device wrote
  const lastOp = async (page, type) => {
    const { device } = await writer(page);
    const log = (await logs(page))[`${device}/00000000.jsonl`];
    return log.trim().split("\n")
      .map((l) => JSON.parse(l)).flatMap((s) => [s, ...(s.more ?? [])]).map((s) => s.op)
      .findLast((op) => op.type === type);
  };

  // text that waits is gone with its box, also if the page cannot take in the rest of the folder
  const textLost = (fails) =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await page.click("#new-page");
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => !window.oxnote.viewer().opening());
      await type(page, "stored");
      await page.waitForFunction(() => !window.oxnote.viewer().needs_tick());
      await page.evaluate(() => window.oxnote.save(false));
      await saves(page);
      const { block } = await lastOp(page, "create_block");
      const box = await page.locator("#canvas").boundingBox();
      await page.mouse.dblclick(box.x + box.width * 0.6 + 6, box.y + box.height * 0.7 + 6);
      await page.waitForFunction(() => window.oxnote.viewer().editing_text());
      await onceTyped(page, () => window.oxnote.viewer().pause("the drive is away"));
      await page.keyboard.insertText(" and more");
      await page.waitForFunction(() => window.oxnote.viewer().paused());
      check(await page.evaluate(() => window.oxnote.viewer().unsaved()), "text waits");
      await theyWrite(page, [{ type: "delete_block", id: block.id }]);
      await loseId(page, 6);
      if (fails) {
        await page.evaluate(() => {
          const v = window.oxnote.viewer();
          const follow = v.follow;
          v.follow = function (...a) {
            v.follow = follow;
            follow.apply(this, a);
            throw new Error("the rest cannot be read");
          };
        });
      }
      await saveNow(page);
      const said = await notices(page);
      check(/another device deleted .*lost/i.test(said), `the text went with its box: ${said}`);
      await page.waitForTimeout(4500);
      check(/another device deleted .*lost/i.test(await notices(page)), "which stays until it is dismissed");
      await page.locator(".notice:not(.info)", { hasText: "deleted" }).locator("[aria-label=Dismiss]").click();
      await saveNow(page);
      check(!/deleted/.test(await notices(page)), `and is told once: ${await notices(page)}`);
    });

  // drawn on a page that is still being opened, with the pause before it is there
  const strokeLostWhileOpening = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await page.click("#new-page");
      await page.keyboard.type("Slow");
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => !window.oxnote.viewer().opening());
      await page.evaluate(() => {
        const v = window.oxnote.viewer();
        window.oxnote.setTool("pen");
        for (let n = 0; n < 300; n++) {
          v.pointer_down(0, 1, 100 + (n % 50) * 10, 100 + n / 4, -1, NaN, NaN, n * 300);
          for (let i = 1; i < 12; i++) {
            window.oxnote.moveTo(100 + (n % 50) * 10 + i * 9, 100 + n / 4 + (i % 3), -1, n * 300 + i * 8);
          }
          v.pointer_up(n * 300 + 100);
        }
      });
      await save(page);
      const { id } = await lastOp(page, "create_page");
      await page.locator("#tree .page", { hasText: /^Test Page$/ }).click();
      await page.waitForFunction(() => !window.oxnote.viewer().opening());
      const opening = await page.evaluate(() => {
        const v = window.oxnote.viewer();
        // the time of a step is over at once, so the page is not there after the first one
        const now = performance.now;
        let late = 0;
        performance.now = () => now.call(performance) + (late += 100);
        [...document.querySelectorAll("#tree .page")].find((el) => el.textContent === "Slow").click();
        const opening = v.opening();
        performance.now = now;
        v.pointer_down(0, 1, 300, 300, -1, NaN, NaN, 900000);
        window.oxnote.moveTo(350, 340, -1, 900010);
        v.pointer_up(900020);
        v.pause("the drive is away");
        return opening;
      });
      check(opening, "the page is still being opened");
      await theyWrite(page, [{ type: "delete_page", id }]);
      await page.waitForFunction(() => !window.oxnote.viewer().opening());
      check(await page.evaluate(() => window.oxnote.viewer().unsaved()), "the stroke waits");
      await loseId(page, 7);
      await saveNow(page);
      const said = await notices(page);
      check((said.match(/another device deleted/gi) ?? []).length === 1 && /lost/.test(said), `told once: ${said}`);
    });

  // an undo takes back what waits, however it is asked for, and then nothing waits any more
  const undoDuringAPause = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const box = await page.locator("#canvas").boundingBox();
      const start = await ops(page);
      let y = 250;
      for (const how of ["button", "menu", "shortcut"]) {
        await page.evaluate(() => window.oxnote.setTool("pen"));
        await page.mouse.move(box.x + 300, box.y + (y += 40));
        await page.mouse.down();
        await page.mouse.move(box.x + 400, box.y + y, { steps: 5 });
        await page.evaluate(() => window.oxnote.viewer().pause("the drive is away"));
        await page.mouse.up();
        check(/waiting to be saved/.test(await notices(page)), `${how}: the stroke waits: ${await notices(page)}`);
        check(await page.isEnabled("#save"), `${how}: and Save would store it`);
        check(await page.isEnabled("#undo"), `${how}: undo is there`);
        if (how === "button") await page.click("#undo");
        else if (how === "shortcut") await page.keyboard.press("Control+z");
        else {
          // beside the text, which has a menu of its own
          await page.mouse.click(box.x + 20, box.y + 500, { button: "right" });
          const item = page.locator("#menu button", { hasText: "Undo" });
          check((await item.getAttribute("aria-disabled")) !== "true", "the menu has it");
          await item.click();
        }
        const gone = await page.waitForFunction(() => !window.oxnote.viewer().unsaved(), null, { timeout: 2000 })
          .then(() => true, () => false);
        check(gone, `${how}: nothing waits any more`);
        await page.waitForTimeout(100);
        check(!/waiting to be saved/.test(await notices(page)), `${how}: and it is not said: ${await notices(page)}`);
        check(await page.isDisabled("#save"), `${how}: nor is there something to save`);
        await loseId(page, y / 40 | 0);
        await saveNow(page);
        check(!(await page.evaluate(() => window.oxnote.viewer().paused())), `${how}: edits go on`);
      }
      check((await ops(page)) === start, "no stroke was stored");
    });

  // what the store refuses while edits go on is not kept, and stays said
  const refusedEdit = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await page.evaluate(() => {
        const v = window.oxnote.viewer();
        const take = v.take_error;
        v.take_error = function () {
          v.take_error = take;
          return JSON.stringify({ en: "block 7 was deleted on another device" });
        };
      });
      await stroke(page, 0.5);
      await page.waitForTimeout(4500);
      const said = await notices(page);
      check(/not kept.*block 7/i.test(said), `it says that it is lost: ${said}`);
      await saves(page);
      check((await notices(page)) === said, "also after a save");
    });

  // a name is being typed when the log of the page is away for a moment, or when another device deletes the page
  const renameTheirs = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const other = "00000000-0000-4000-8000-0000000000ee";
      const [section, first, second] = [0, 1, 2].map((n) => `00000000-0000-4000-8000-00000000a00${n}`);
      const all = [
        { type: "create_section", id: section, pos: "z0", name: "Theirs" },
        { type: "create_page", id: first, section, pos: "a0", title: "First" },
        { type: "create_page", id: second, section, pos: "a1", title: "Second" },
      ];
      const write = (ops) =>
        page.evaluate(async ([other, ops]) => {
          if (!ops) return (await window.__dir(["one", "log"])).removeEntry(other, { recursive: true });
          const line = (op, i) => `${JSON.stringify({ seq: i + 1, clock: 9_000_000 + i, time: 0, op })}\n`;
          return window.__put(`one/log/${other}/00000000.jsonl`, ops.map(line).join(""));
        }, [other, ops]);
      // the next save finds its id given up, and follows the folder; no key or click, so the field stays as it is
      let given = 0;
      const refresh = async () => {
        const id = `22222222-2222-4222-8222-22222222222${given++}`;
        await page.evaluate(async ([from, to]) => {
          const stored = localStorage.getItem("oxnote-installation");
          localStorage.setItem("oxnote-installation", stored.replaceAll(from, to));
          window.oxnote.save(false);
          await window.oxnote.saves();
        }, [(await writer(page)).device, id]);
      };
      await write(all);
      await refresh();
      const unfold = () => page.evaluate(async () => (await import("./tree.js")).foldAll(false));
      await unfold();
      const names = () => page.$$eval("#tree .label", (els) => els.map((el) => el.textContent).join());
      let before = await names();
      check(/Theirs,First,Second/.test(before), `the pages of the other device: ${before}`);
      const field = page.locator(nameField);
      const edit = async (title, name) => {
        await page.locator("#tree .page", { hasText: new RegExp(`^${title}$`) }).focus();
        await page.keyboard.press("F2");
        await page.keyboard.type(name);
      };
      await edit("Second", "Mine");
      await write(null);
      await refresh();
      check((await field.count()) === 1 && (await field.inputValue()) === "Mine", "their log is away: the name stays");
      check((await names()) === before.replace("Theirs,First,", ""), `with its row: ${await names()}`);
      const said = await page.$$eval(".notice", (els) => els.map((el) => el.innerText.trim()).join("|"));
      check(/not in the notebook at the moment/.test(said), `and it is said why it is not taken: ${said}`);
      check(!(await closes(page)), "the browser asks before it closes the tab");
      // a page is deleted here meanwhile: that says nothing of this one
      await page.locator("#tree .page", { hasText: /^Test Page$/ }).click({ button: "right" });
      await page.locator("#menu button", { hasText: "Delete" }).click();
      await page.locator("#ask button", { hasText: "Delete" }).click();
      await page.waitForFunction(() => !document.querySelector("#tree")?.textContent.includes("Test Page"));
      check((await field.count()) === 1 && (await field.inputValue()) === "Mine",
        "deleting another page leaves the name");
      const told = await page.$$eval(".notice", (els) => els.map((el) => el.innerText.trim()).join("|"));
      check(!/was deleted/.test(told), `and nobody says that it was deleted: ${told}`);
      before = before.replace("Test Page,", "");
      await write(all);
      await refresh();
      check((await field.inputValue()) === "Mine" && (await names()) === before, `it is back: ${await names()}`);
      check((await page.locator(".notice:not(.leaving)").count()) === 0, "nothing is wrong any more");
      await field.press("Enter");
      check((await names()) === before.replace("Second", "Mine"), `the name is taken: ${await names()}`);
      // Escape gives it up, and the row goes
      await edit("First", "Never");
      await write(null);
      await refresh();
      await page.keyboard.press("Escape");
      check(!/First|Never/.test(await names()), `Escape: ${await names()}`);
      await write(all);
      await refresh();
      await unfold();
      // the open page is one that is known to be deleted
      await page.locator("#tree .page", { hasText: /^First$/ }).click();
      await edit("First", "Late");
      await write([...all, { type: "delete_page", id: first }]);
      await refresh();
      check((await field.count()) === 0 && !/First|Late/.test(await names()), `deleted: ${await names()}`);
      const lost = await page.textContent(".notice:not(.leaving)");
      check(/^"First" was deleted\. The new name "Late" is lost\.$/.test(lost), `and it is said: ${lost}`);
      // of another page only the notebook knows it
      await edit("Mine", "Too late");
      await write([...all, { type: "delete_page", id: first }, { type: "delete_page", id: second }]);
      await refresh();
      const rest = await names();
      check((await field.count()) === 0 && !/Mine|late/.test(rest), `another one is deleted: ${rest}`);
      const lostToo = await page.$$eval(".notice:not(.leaving)", (els) => els.map((el) => el.innerText).join("|"));
      check(/"Mine" was deleted\. The new name "Too late" is lost\./.test(lostToo), `and it is said: ${lostToo}`);
    });

  // the log of the open page is away for a moment: the page stays as it is, and no row looks open
  const pageAway = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const { device } = await writer(page);
      const other = "00000000-0000-4000-8000-0000000000ee";
      const id = "00000000-0000-4000-8000-00000000a001";
      await page.evaluate(
        async ([other, id]) => {
          const section = "00000000-0000-4000-8000-00000000a000";
          const ops = [
            { type: "create_section", id: section, pos: "z0", name: "Theirs" },
            { type: "create_page", id, section, pos: "a0", title: "Away" },
          ];
          const lines = ops.map((op, i) => `${JSON.stringify({ seq: i + 1, clock: 9_000_000 + i, time: 0, op })}\n`);
          window.__theirs = lines.join("");
          await window.__put(`one/log/${other}/00000000.jsonl`, window.__theirs);
        },
        [other, id],
      );
      await pick(page);
      await page.evaluate(async () => (await import("./tree.js")).foldAll(false));
      await page.locator("#tree .page", { hasText: /^Away$/ }).click();
      await type(page, "kept");
      const ids = [device, "22222222-2222-4222-8222-222222222222", "33333333-3333-4333-8333-333333333333"];
      // the next save finds its id given up, and follows the folder
      const follow = async (i) => {
        await page.evaluate(([from, to]) => {
          const now = localStorage.getItem("oxnote-installation");
          localStorage.setItem("oxnote-installation", now.replaceAll(from, to));
        }, [(await writer(page)).device, ids[i]]);
        await page.evaluate(() => {
          window.__follows = 0;
          const v = window.oxnote.viewer();
          v.follow = (...a) => {
            delete v.follow;
            const out = Object.getPrototypeOf(v).follow.apply(v, a);
            window.__followed = JSON.parse(out);
            window.__follows++;
            return out;
          };
          document.getElementById("save").disabled = false;
          document.getElementById("save").click();
        });
        await page.waitForFunction(() => window.__follows);
        await saves(page);
        return page.evaluate(() => [window.__followed.page, window.__followed.page_away]);
      };
      await page.evaluate(async (other) => {
        await (await window.__dir(["one", "log"])).removeEntry(other, { recursive: true });
      }, other);
      const [gone, away] = await follow(1);
      check(gone === null && away, `the page is not in the tree: ${[gone, away]}`);
      check((await page.locator("#tree [aria-current], #tree .selected").count()) === 0, "no row looks open");
      check((await page.textContent("#identity")) === "Away", "the title says what is open");
      check((await page.isHidden("#hint")) && (await page.isEnabled("#insert-file")), "it takes edits");
      const before = await ops(page);
      check((await stroke(page, 0.6)) > 0, `also a stroke: ${before}`);
      await page.evaluate((other) => window.__put(`one/log/${other}/00000000.jsonl`, window.__theirs), other);
      const [back, still] = await follow(2);
      check(back !== null && !still, "it comes back");
      check((await page.textContent("#tree [aria-current] .label")) === "Away", "and its row is the open one");
      check(await inFolder(page, "kept"), "with what was typed");
    });

  // another device deleted everything: nothing that belongs to a page is left on the screen or can be drawn on
  const allDeleted = (left) =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const { device } = await writer(page);
      const ids = await page.evaluate(async () => {
        const { foldAll } = await import("./tree.js");
        foldAll(false);
        await new Promise((go) => requestAnimationFrame(() => setTimeout(go)));
        return [...document.querySelectorAll("#tree .page")].map((el) => el.item.id);
      });
      const pages = await page.evaluate(() => document.querySelectorAll("#tree .page").length);
      await page.evaluate(
        async ([ids, device]) => {
          const lines = ids.map((id, i) =>
            JSON.stringify({ seq: i + 1, clock: 9_000_000 + i, time: 0, op: { type: "delete_page", id } }));
          const log = "one/log/00000000-0000-4000-8000-0000000000ee/00000000.jsonl";
          await window.__put(log, `${lines.join("\n")}\n`);
          // the next save finds its id given up, and follows the folder
          const other = "22222222-2222-4222-8222-222222222222";
          const now = localStorage.getItem("oxnote-installation");
          localStorage.setItem("oxnote-installation", now.replaceAll(device, other));
        },
        [ids, device],
      );
      await page.evaluate(() => window.oxnote.setTool("pen"));
      const box = await page.locator("#canvas").boundingBox();
      const at = [box.x + 300, box.y + 300];
      if (left === "question") {
        await page.locator("#tree [aria-current]").focus();
        await page.keyboard.press("Delete");
        await page.waitForSelector("#ask[open]");
      } else await page.mouse.click(...at, { button: "right" });
      if (left === "menu") await page.waitForSelector("#menu");
      await page.evaluate(() => {
        document.getElementById("save").disabled = false;
        document.getElementById("save").click();
      });
      await page.waitForFunction(() => !document.querySelector("#tree .page"));
      await page.waitForTimeout(200);
      check(pages === ids.length && (await page.isVisible("#hint")), `every page deleted: the page says so (${left})`);
      check((await page.locator("#menu, #ask[open]").count()) === 0, `the ${left} of a page is gone`);
      if (await page.locator("#ask[open]").count()) await page.keyboard.press("Escape");
      if (await page.locator("#menu").count()) await page.keyboard.press("Escape");
      const before = await ops(page);
      await page.mouse.move(...at);
      await page.mouse.down();
      await page.mouse.move(at[0] + 60, at[1] + 30, { steps: 5 });
      const cursor = await page.evaluate(() => document.getElementById("stage").style.cursor);
      await page.mouse.up();
      check((await ops(page)) === before, "and nothing is drawn");
      check(cursor === "default", `the cursor does not offer to: ${cursor}`);
      await page.mouse.click(...at, { button: "right" });
      await page.waitForSelector("#menu");
      const offered = await page.$$eval("#menu button:not([aria-disabled])", (els) => els.map((el) => el.textContent));
      check(offered.length === 1 && offered[0].startsWith("New page"), `its menu has a new page alone: ${offered}`);
      check(await page.isDisabled("#insert-file"), "and nothing is inserted");
      await page.locator("#menu button", { hasText: "New page" }).click();
      await page.keyboard.press("Enter");
      check((await stroke(page, 0.4)) > 0 && (await page.isHidden("#hint")), "a new page takes strokes again");
      check(await page.isEnabled("#insert-file"), "and files");
    });

  // an edit of another device comes into the folder
  const otherDevice = (page, folder) =>
    page.evaluate(async (folder) => {
      const line = JSON.stringify({ seq: 1, clock: 9_000_000, time: 0, op: { type: "set_notebook", name: "other" } });
      await window.__put(`${folder}/log/00000000-0000-4000-8000-0000000000ee/00000000.jsonl`, `${line}\n`);
    }, folder);

  // "Save and open": once more in vain it asks again, then the edits are in the folder. What changed in the other
  // notebook while the question was there is read
  const saveFromTheQuestion = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      await pick(page, "two");
      const two = await ops(page);
      await pick(page);
      const start = await ops(page);
      const drawn = await stroke(page, 0.4);
      await page.evaluate(() => {
        const proto = FileSystemFileHandle.prototype;
        const create = proto.createWritable;
        window.__mend = () => (proto.createWritable = create);
        window.__writes = 0;
        proto.createWritable = () => {
          window.__writes++;
          return Promise.reject(new DOMException("the drive is full", "QuotaExceededError"));
        };
        window.__folder = "two";
        document.getElementById("status").textContent = "";
      });
      await page.click("label:has(#pick-folder)");
      await page.waitForSelector("#ask[open]");
      const writes = await page.evaluate(() => window.__writes);
      await page.keyboard.press("Control+s");
      await page.keyboard.press("Control+Alt+n");
      await page.waitForTimeout(200);
      const still = (await page.evaluate(() => window.__writes)) === writes;
      check(still && (await ops(page)) === start + drawn, "keys do nothing to the notebook behind the question");
      await page.click("#ask button:has-text('Save and open')");
      await page.waitForFunction(() => window.__questions.length === 2);
      check((await ops(page)) === start + drawn, "a save that fails again asks again");
      const { held } = await locksHeld(page);
      check(held.length === 4, `the locks of both notebooks are held meanwhile: ${held.length}`);
      await page.evaluate(() => window.__mend());
      await otherDevice(page, "two");
      await answer(page, "Save and open");
      await status(page, "\\d pages?, ");
      check((await opsInFolder(page)) === start + drawn, "then they are in their folder");
      check((await ops(page)) === two + 1, "and the other notebook opens as it is now");
      check((await questions(page)).length === 2, "without another question");
    });

  // a question that is there when another open begins goes: only the newest one asks
  const openDuringTheQuestion = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await seed(page, "two");
      await otherNotebook(page, "two");
      const openFiles = () =>
        page.evaluate(async (files) => {
          const list = files.map(async ({ path, url }) => {
            const file = new File([await (await fetch(url)).arrayBuffer()], path.split("/").at(-1));
            return { path: `one/${path}`, file };
          });
          window.__opening = window.oxnote.open(await Promise.all(list));
        }, files);
      await openFiles();
      await page.waitForFunction(() => /\d pages?, /.test(document.getElementById("status").textContent));
      const start = await ops(page);
      const drawn = await stroke(page, 0.4);
      await page.evaluate(() => (window.__folder = "two"));
      await page.click("label:has(#pick-folder)");
      await page.waitForSelector("#ask[open]");
      await openFiles();
      await page.waitForFunction(() => window.__questions.length === 2);
      check((await page.locator("dialog[open]").count()) === 1, "one question is there");
      await page.waitForTimeout(300);
      check((await ops(page)) === start + drawn, "and nothing is lost yet");
      check((await locksHeld(page)).held.length === 0, "the locks of the notebook that was given up are free");
      // a press on the backdrop is no
      await page.mouse.click(20, 780);
      await status(page, "^not opened");
      check((await ops(page)) === start + drawn, "the notebook stays with its edits");
      check((await stroke(page, 0.6)) > 0, "and takes more");
    });

  // the browser asks before it closes or reloads the tab while something is not saved, and only then
  const closeUnsaved = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      await stroke(page, 0.4);
      check(!(await closes(page)), "the browser asks before it closes a tab with edits that are not saved");
      if (page.isClosed()) return;
      await save(page);
      // the clock stands: what is typed is not written yet
      await page.evaluate(() => (window.oxnote.viewer().tick = () => true));
      await type(page, "typed last");
      check(!(await closes(page)), "and with text that was just typed");
      await page.evaluate(() => delete window.oxnote.viewer().tick);
      await save(page);
      const box = await page.locator("#canvas").boundingBox();
      await page.evaluate(() => window.oxnote.setTool("pen"));
      await page.mouse.move(box.x + 300, box.y + 300);
      await page.mouse.down();
      await page.mouse.move(box.x + 400, box.y + 330);
      check(!(await closes(page)), "and with a stroke that is being drawn");
      await page.mouse.up();
      await save(page);
      await saves(page);
      check(await closes(page), "but not once all is saved");
    });

  const closeDuringSave = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const start = await ops(page);
      const drawn = await stroke(page, 0.5);
      await holdSaves(page);
      await page.click("#save");
      await page.waitForFunction(() => window.__closing);
      check(!(await closes(page)), "the browser asks before it closes a tab that saves");
      if (page.isClosed()) return;
      await page.evaluate(() => window.__release());
      await status(page, "^saved 1");
      check((await opsInFolder(page)) === start + drawn, "the save ends");
    });

  // `atOpen`: the browser stores nothing when the notebook opens, else when it is saved; then another tab gives the id up
  const idLostAfterAFailure = (atOpen) =>
    withContext(async (context) => {
      let page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const start = await ops(page);
      let drawn = await stroke(page, 0.4);
      await save(page);
      const { device } = await writer(page);
      const failing = (on) =>
        page.evaluate((on) => {
          const set = Storage.prototype.setItem;
          if (on) window.__setItem = set;
          Storage.prototype.setItem = on
            ? () => {
                throw new DOMException("no room", "QuotaExceededError");
              }
            : window.__setItem;
        }, on);
      if (atOpen) {
        await page.close();
        page = await tab(context);
      }
      await failing(true);
      if (atOpen) await pick(page);
      else {
        drawn += await stroke(page, 0.5);
        await save(page);
      }
      await failing(false);
      await page.evaluate(
        ([device, other]) => {
          const now = localStorage.getItem("oxnote-installation");
          localStorage.setItem("oxnote-installation", now.replaceAll(device, other));
        },
        [device, "22222222-2222-4222-8222-222222222222"],
      );
      drawn += await stroke(page, 0.6);
      await save(page);
      const what = atOpen ? "at the open" : "at a save";
      check((await writer(page)).device !== device, `${what} nothing was stored: an id given up is still noticed`);
      check((await opsInFolder(page)) === start + drawn, "and everything is saved");
    });

  const saveAfterAFailure = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const start = await ops(page);
      await page.evaluate(() => {
        const v = window.oxnote.viewer();
        const dirty = v.write_dirty.bind(v);
        window.dirtyChecks = 0;
        v.write_dirty = (...args) => (++window.dirtyChecks, dirty(...args));
      });
      const drawn = await stroke(page, 0.5);
      const checks = await page.evaluate(() => {
        delete window.oxnote.viewer().write_dirty;
        return window.dirtyChecks;
      });
      check(checks < 6, `no write tracking per pointer move (${checks} checks over 12 moves)`);
      const sync = page.locator("#sync-button");
      check(await sync.getAttribute("aria-label") === "Sync: Not saved yet", "lift clears the saved label before the clock");
      await page.waitForSelector('#sync-button[data-state="waiting"]', { timeout: 3500 });
      check(await sync.getAttribute("aria-label") === "Sync: Not saved yet", "an outstanding write shows the clock");
      for (const name of ["text_blur", "writer"]) {
        await page.evaluate((name) => {
          const viewer = window.oxnote.viewer();
          viewer[name] = () => {
            delete viewer[name];
            throw new Error("no luck");
          };
        }, name);
        const said = await pressSave(page);
        check(said === "saving failed: no luck", `${name} fails: ${said}`);
        await sync.click();
        check((await page.innerText("#menu")).includes("no luck"), "the card explains the failed write");
        await page.keyboard.press("Escape");
        await page.waitForFunction((name) => !Object.hasOwn(window.oxnote.viewer(), name), name);
      }
      await save(page);
      check((await opsInFolder(page)) === start + drawn, "a save that failed does not stop the next");
      check(await sync.getAttribute("data-state") === "in_sync", "the saved revision is current");
    });

  return [
    twoTabs,
    () => cloneWhileOpen(false),
    () => cloneWhileOpen(true),
    withoutLocks,
    copiesAndDates,
    openDuringSave,
    strokeWhileOpening,
    strokeWithoutStorage,
    strokeAfterGivenUpOpen,
    strokeWithoutFolder,
    hiddenTab,
    failedTakeOver,
    () => logAway("a placeholder"),
    () => logAway("a file that cannot be read"),
    () => logAway("a folder that is gone"),
    () => takeOverWithoutLog("a placeholder"),
    () => takeOverWithoutLog("a file that cannot be read"),
    () => openWithoutLog("a placeholder"),
    () => openWithoutLog("a file that cannot be read"),
    saveWithoutRight,
    () => noLogFolder(false),
    () => noLogFolder(true),
    workOfASave,
    followDuringOpen,
    openDuringOpen,
    pickDuringDrop,
    dropDuringDrop,
    lockUntilSaved,
    waitsNoMore,
    strokeAfterGivenUpWait,
    openWhileLooksAndDoubleFail,
    secondStrokeBeforeDrop,
    nonEditsNotUnsaved,
    closeDuringSave,
    unsavedEdits,
    () => unsavedEditsStay(true),
    () => unsavedEditsStay(false),
    saveFromTheQuestion,
    openDuringTheQuestion,
    treeFollowsTheRight,
    newerFormat,
    headerNotTakenIn,
    headerLookedAt,
    answerIsLast,
    answerIsForWhatWasThere,
    refusedNameAtSave,
    menuFollowsTheRight,
    renameTheirs,
    missingHeader,
    heldStrokeKeepsPage,
    headerDuringSave,
    pageAway,
    renameUnsaved,
    renameDuringSlowOpen,
    () => allDeleted("question"),
    () => allDeleted("menu"),
    closeUnsaved,
    saveAfterAFailure,
    () => idLostAfterAFailure(false),
    () => idLostAfterAFailure(true),
    givenUpWhileAway,
    headerOfTheSameDate,
    refreshWaitsForStroke,
    typedIntoAPause,
    function strokeWaits() {
      return strokeIntoAPause(false);
    },
    function strokeLost() {
      return strokeIntoAPause(true);
    },
    strokeAway,
    lostLift,
    saveTypedName,
    saveUnderStroke,
    saveUnderStrokeOverlap,
    droppedClearedOnOpen,
    function textLostWithItsBox() {
      return textLost(false);
    },
    function textLostInAFailure() {
      return textLost(true);
    },
    strokeLostWhileOpening,
    undoDuringAPause,
    refusedEdit,
  ].filter((run) => !process.env.CHECK || new RegExp(process.env.CHECK).test(`${run.name}${run}`));
}

// the notebook folder's files with the URLs they are served at
function notebookFiles(repo, notebook) {
  const walk = (d) =>
    fs
      .readdirSync(d, { withFileTypes: true })
      .flatMap((e) => (e.isDirectory() ? walk(path.join(d, e.name)) : [path.join(d, e.name)]));
  const slashes = (p) => p.split(path.sep).join("/");
  return walk(path.join(repo, notebook)).map((f) => ({
    path: slashes(path.relative(path.join(repo, notebook), f)),
    url: `/${slashes(path.relative(repo, f))}`,
  }));
}

module.exports = { notebookFiles, tabChecks };
