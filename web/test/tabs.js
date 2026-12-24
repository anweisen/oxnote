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

  return [twoTabs, () => cloneWhileOpen(false), () => cloneWhileOpen(true), withoutLocks, copiesAndDates];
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
