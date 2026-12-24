// Several writers on one folder (M12-4): two tabs, a tab and a sync client. The folder is a real one, in the browser's
// origin private file system, which every tab of a context shares; so are the locks. Each check has a context of its own.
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
          for await (const [name, file] of dir.entries()) out[`${device}/${name}`] = await (await file.getFile()).text();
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
    await page.waitForFunction(() => /pages|read-only/.test(document.getElementById("status").textContent));
    await page.waitForFunction(() => !window.oxnote.viewer().opening());
  }

  const text = (page) => page.textContent("#status");
  const ops = (page) => page.evaluate(() => window.oxnote.viewer().op_count());
  const writer = (page) => page.evaluate(() => JSON.parse(window.oxnote.viewer().writer()));
  const problems = (page) => page.evaluate(() => JSON.parse(window.oxnote.viewer().sync_status()).problems);
  const logs = (page, folder = "one") => page.evaluate((folder) => window.__logs(folder), folder);
  const stroke = async (page, fy) => {
    const before = await ops(page);
    await penStroke(page, 0.3, fy);
    return (await ops(page)) - before;
  };

  async function save(page) {
    await page.evaluate(() => (document.getElementById("status").textContent = ""));
    await page.click("#save");
    await page.waitForFunction(() => /^sav(ed \d+ files|ing failed)/.test(document.getElementById("status").textContent));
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

  const status = (page, pattern) =>
    page.waitForFunction((p) => new RegExp(p).test(document.getElementById("status").textContent), pattern);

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
      await second.exposeFunction("__between", () => save(first));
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
      await second.waitForFunction(
        async (name) => (await navigator.locks.query()).pending.some((l) => l.name === name),
        name,
      );
      await hide(true);
      const third = await tab(context);
      await pick(third);
      await first.close();
      await status(third, "^this tab writes");
      check((await writer(second)).read_only, "a hidden tab does not take the notebook");
      await third.close();
      await second.waitForFunction(async (name) => {
        const { held, pending } = await navigator.locks.query();
        return ![...held, ...pending].some((l) => l.name === name);
      }, name);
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
      await second.evaluate(() => {
        const entries = FileSystemDirectoryHandle.prototype.entries;
        window.__tries = 0;
        window.__mend = () => (FileSystemDirectoryHandle.prototype.entries = entries);
        FileSystemDirectoryHandle.prototype.entries = function () {
          window.__tries++;
          throw new DOMException("the drive is away", "InvalidStateError");
        };
      });
      const drawn = await stroke(first, 0.5);
      await save(first);
      const { notebook, device } = await writer(first);
      await first.close();
      await status(second, "no other tab writes.*the drive is away.*trying again");
      check(true, "a take-over that fails says why");
      check((await stroke(second, 0.6)) === 0, "no stroke meanwhile");
      check(!(await text(second)).startsWith(READ_ONLY), "and no word of another tab");
      check(!(await locksHeld(second)).held.includes(`oxnote ${notebook} ${device}`), "the lock is free for others");
      await second.waitForFunction(() => window.__tries > 1);
      await second.evaluate(() => window.__mend());
      await status(second, "^this tab writes");
      check((await ops(second)) === start + drawn, "it tries again by itself");
      check((await stroke(second, 0.7)) > 0, "and writes");
    });

  // this device's log cannot be read when a save looks: `kind` says how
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
      await page.evaluate(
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
      check((await problems(page)) === 0, "without a problem");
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
        await page.evaluate(() => (window.__work = { looks: 0, reads: 0, lists: 0 }));
        await save(page);
        // the look after a save does not hold it up
        await page.waitForFunction(() => window.oxnote.quiet());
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

  // a tab that opened another notebook still saves the first one when it becomes the writer of the other
  const lockUntilSaved = () =>
    withContext(async (context) => {
      const other = await tab(context);
      await seed(other, "one");
      await seed(other, "two");
      const id = "11111111-1111-4111-8111-111111111111";
      await other.evaluate(async (id) => {
        const file = await (await window.__dir(["two"])).getFileHandle("oxnote.json");
        const header = await (await file.getFile()).text();
        await window.__put("two/oxnote.json", header.replace(/[0-9a-f]{8}-[0-9a-f-]{27}/, id));
      }, id);
      await pick(other, "two");
      const page = await tab(context);
      await pick(page, "one");
      const start = await ops(page);
      const drawn = await stroke(page, 0.5);
      const mine = await writer(page);
      const lock = `oxnote ${mine.notebook} ${mine.device}`;
      await holdSaves(page);
      await page.click("#save");
      await page.waitForFunction(() => window.__closing);
      await pick(page, "two");
      check((await writer(page)).read_only, "the other notebook is written elsewhere");
      await other.close();
      await status(page, "^this tab writes");
      check((await locksHeld(page)).held.includes(lock), "the lock stays with the save that runs");
      const next = await tab(context);
      await pick(next, "one");
      check((await writer(next)).read_only, "so nobody else writes meanwhile");
      await page.evaluate(() => window.__release());
      await status(next, "^this tab writes");
      check((await ops(next)) === start + drawn, "the next one goes on with what was saved");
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
      const asked = page.waitForEvent("dialog").then(
        (d) => d.dismiss().then(() => true),
        () => false,
      );
      const closed = page.waitForEvent("close").then(() => false);
      await page.close({ runBeforeUnload: true });
      const stays = await Promise.race([asked, closed]);
      check(stays, "the browser asks before it closes a tab that saves");
      if (!stays) return;
      await page.evaluate(() => window.__release());
      await status(page, "^saved 1");
      check((await opsInFolder(page)) === start + drawn, "the save ends");
    });

  const saveAfterAFailure = () =>
    withContext(async (context) => {
      const page = await tab(context);
      await seed(page, "one");
      await pick(page);
      const start = await ops(page);
      const drawn = await stroke(page, 0.5);
      await page.evaluate(() => {
        const viewer = window.oxnote.viewer();
        viewer.text_blur = () => {
          delete viewer.text_blur;
          throw new Error("no luck");
        };
      });
      await page.click("#save");
      // said, or swallowed as an unhandled rejection
      await page.waitForFunction(() => !Object.hasOwn(window.oxnote.viewer(), "text_blur"));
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
    hiddenTab,
    failedTakeOver,
    () => logAway("a placeholder"),
    () => logAway("a file that cannot be read"),
    () => logAway("a folder that is gone"),
    workOfASave,
    followDuringOpen,
    lockUntilSaved,
    closeDuringSave,
    saveAfterAFailure,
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
