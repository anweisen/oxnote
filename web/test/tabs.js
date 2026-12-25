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
      /pages|read-only|trying again$/.test(document.getElementById("status").textContent),
    );
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
  }

  const text = (page) => page.textContent("#status");
  const status = (page, pattern) =>
    page.waitForFunction((p) => new RegExp(p).test(document.getElementById("status").textContent), pattern);
  const ops = (page) => page.evaluate(() => window.oxnote.viewer().op_count());
  const writer = (page) => page.evaluate(() => JSON.parse(window.oxnote.viewer().writer()));
  const problems = (page) => page.evaluate(() => JSON.parse(window.oxnote.viewer().sync_status()).problems);
  // the next look at the folder takes one away that is over
  const noProblem = (page) =>
    page
      .waitForFunction(() => !JSON.parse(window.oxnote.viewer().sync_status()).problems, null, { timeout: 10000 })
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
    await status(page, "^sav(ed \\d+ files|ing failed)");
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
      check((await stroke(page, 0.7)) === 0, "edits pause");
      await page.evaluate(() => window.__back());
      await status(page, "^saved 1 files");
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
      await status(second, "pages|read-only|the drive is away");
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
  const drawAndPick = async (page, folder) => {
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
    // the last one is there when a tab that only read for a moment writes again before anybody looks
    await status(page, "pages, |read-only|^this tab writes");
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
      check(page.asked.length === 0, "nobody is asked");
      await drawAndPick(page, "two");
      check(page.asked.length === 1 && (await ops(page)) === start, "if its folder takes no writes the user decides");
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
        for (const name of ["pointer_move", "pointer_up", "pointer_cancel"]) {
          const f = v[name].bind(v);
          v[name] = (...a) => (window.__calls.push(name), f(...a));
        }
      });
      const box = await page.locator("#canvas").boundingBox();
      const [x, y] = [box.x + box.width * 0.4, box.y + box.height * 0.6];
      const drawAndOpen = async (broken) => {
        await page.mouse.move(x, y);
        await page.mouse.down();
        await page.mouse.move(x + 40, y);
        await open(broken);
        await page.waitForFunction(() => !window.oxnote.viewer().opening());
        await page.evaluate(() => (window.__calls = []));
        await page.mouse.move(x + 80, y);
        await page.mouse.up();
        return page.evaluate(() => window.__calls.join(" "));
      };
      const kept = await drawAndOpen(true);
      check(/pointer_up$/.test(kept), `a stroke goes on when the other notebook does not open: ${kept}`);
      check((await ops(page)) > start, "and is stored");
      const crossed = await drawAndOpen(false);
      check(crossed === "", `a stroke does not go on in another notebook: ${crossed}`);
      check((await ops(page)) === start, "which has nothing of it");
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
        window.__work = { looks: 0, reads: 0, lists: 0 };
        const count = (proto, name, what) => {
          const f = proto[name];
          proto[name] = function (...args) {
            window.__work[what]++;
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
        await page.evaluate(() => (window.__work = { looks: 0, reads: 0, lists: 0 }));
        await save(page);
        await saves(page);
        return page.evaluate(() => window.__work);
      };
      const plain = await work();
      check(plain.looks <= 3 && plain.reads === 0 && plain.lists === 0, `a save: ${JSON.stringify(plain)}`);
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
      check(dated.looks <= 4 && dated.reads === 1 && dated.lists === 0, `with a new date: ${JSON.stringify(dated)}`);
      check((await writer(page)).device === device, "under the same id");
      const changed = await work(() => cloneWrites(page, device));
      check(changed.looks < 20 && changed.reads < 10, `a changed log, 300 assets: ${JSON.stringify(changed)}`);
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
      await status(page, "pages|unsupported|Error|cannot|no files");
      check(/pages/.test(await text(page)), `the other folder opens: ${await text(page)}`);
      check((await ops(page)) === start, "with what is in it");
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
      await status(page, "pages, ");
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
      await status(page, "pages, ");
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
      await status(page, "pages, ");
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
      const said = [];
      page.answer = (d) => said.push(d.message()) && d.dismiss();
      await page.click("#save");
      await page.waitForFunction(() => window.__createCalls === 1);
      await page.evaluate(() => {
        window.__folder = "two";
        document.getElementById("status").textContent = "";
      });
      await page.click("label:has(#pick-folder)");
      await status(page, "^saving one before the other notebook opens");
      await page.evaluate(() => window.__releaseFail());
      await status(page, "^not opened");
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
      check(page.asked.length === 0, `no prompt when both strokes save before dropped files open: ${page.asked}`);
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
      await status(page, "pages, ");
      check(page.asked.length === 0, `dropped: clicking Open folder while preparing triggers no confirm: ${page.asked}`);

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
    await page.keyboard.type(s);
    await page.waitForFunction(() => window.oxnote.viewer().needs_tick());
  }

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
      check(page.asked.length === 0, `and nobody is asked: ${page.asked}`);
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
      const said = [];
      page.answer = (d) => said.push(d.message()) && d.dismiss();
      const openTwo = async () => {
        await page.evaluate(() => {
          window.__folder = "two";
          document.getElementById("status").textContent = "";
        });
        await page.click("label:has(#pick-folder)");
        await status(page, "^not opened|pages, ");
      };
      await openTwo();
      check(said.length === 1, `${what}: the user is asked once before edits are lost: ${said}`);
      if (withFolder) check(/the drive is full/.test(said[0]), "and why");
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
      page.answer = (d) => d.accept();
      await openTwo();
      check((await writer(page)).notebook !== notebook && (await ops(page)) === start, "yes: the other one opens");
      await page.evaluate(() => window.__mend());
      check(await closes(page), "nothing of it is left to ask about");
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
      const drawn = await stroke(page, 0.5);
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
        await page.waitForFunction((name) => !Object.hasOwn(window.oxnote.viewer(), name), name);
      }
      await save(page);
      check((await opsInFolder(page)) === start + drawn, "a save that failed does not stop the next");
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
    closeUnsaved,
    saveAfterAFailure,
    () => idLostAfterAFailure(false),
    () => idLostAfterAFailure(true),
    givenUpWhileAway,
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
