// What the interface costs, in milliseconds and megabytes, for today's numbers and to compare any two builds (M25-1). By
// hand on a quiet Linux machine, never in CI; `scripts/measure.sh` builds what this needs and calls it. The scenarios
// and how to read the tables: docs/research/interface-baseline.md.
//
// node measure.js web <name>=<folder with index.html and pkg>... --notebooks-in <folder of hard_notebooks --large>
// node measure.js desktop <name>=<program>... --notebooks-in <folder> --tests <test program `automation`>
//   --out <file>        the values; the same command goes on where this file ends, any other one is refused
//   --rounds <n>        5 without it; with fewer nothing is called a difference
//   --notebooks <a,b>   one-page, many-30000 and ink-20000 without it; there is many-3000 too
//   --groups <a,b>      start, page, type, list, resize, panels, pen, reader, memory; all without it
//   --slow <a,b>        web only: 1 and 6 without it, how much slower the processor is made
// node measure.js report <file>
//
// The first build is the one the others are compared with. It is measured as if it were two builds: what those two differ
// by is noise. A round is A B A' and then A' B A, so that a machine that gets slower meets all builds alike.
const { spawn } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const { difference, keyOf, parse, parts, slots, tables } = require("./measure-report.js");

// The groups of each notebook, and about how many seconds a visit takes with each: for the time said up front, and to end
// a visit that hangs.
const HOSTS = {
  web: {
    seconds: { start: 9, page: 6, type: 5, list: 5, resize: 16, panels: 7, pen: 12, reader: 6, memory: 4 },
    slow: [1, 6],
  },
  desktop: {
    // no search and no field for a name there, and no way to have it slower
    seconds: { start: 8, page: 7, list: 5, resize: 26, panels: 14, pen: 13, memory: 5 },
    slow: [1],
  },
};
const GROUPS = {
  "one-page": ["start", "type", "resize", "panels", "pen", "reader", "memory"],
  "many-3000": ["start", "page", "type", "list", "resize", "panels", "reader", "memory"],
  "many-30000": ["start", "page", "type", "list", "resize", "panels", "reader", "memory"],
  "ink-20000": ["start", "page", "resize", "pen", "memory"],
};
// Vulkan drivers of the desktop app: the processor draws, as in the browser here, unless the caller chooses others
const DRIVERS = process.env.VK_LOADER_DRIVERS_SELECT ?? "*lvp*";
// every process of this run has it in its environment, so none can stay behind unseen
const RUN = `oxnote-measure-${crypto.randomUUID()}`;

class Refused extends Error {}
const check = (yes, why) => {
  if (!yes) throw new Refused(why);
};

function options([host, ...rest]) {
  check(HOSTS[host], "measure.js web|desktop <name>=<build>... : see the head of this file");
  const o = { host, builds: [], rounds: 5, notebooks: ["one-page", "many-30000", "ink-20000"], slow: HOSTS[host].slow };
  for (let i = 0; i < rest.length; i++) {
    const value = () => {
      check(rest[i + 1], `${rest[i]} needs a value`);
      return rest[++i];
    };
    const list = () => [...new Set(value().split(","))];
    switch (rest[i]) {
      case "--out": o.out = path.resolve(value()); break;
      case "--rounds": o.rounds = Number(value()); break;
      case "--notebooks": o.notebooks = list(); break;
      case "--groups": o.wanted = list(); break;
      case "--slow":
        check(host === "web", "--slow: only a browser can be made slower");
        o.slow = list().map(Number);
        break;
      case "--notebooks-in": o.dir = path.resolve(value()); break;
      case "--tests": o.tests = path.resolve(value()); break;
      default: {
        const [, name, at] = /^([A-Za-z][\w.-]*)=(.+)$/.exec(rest[i]) ?? [];
        check(name, `unknown: ${rest[i]}`);
        check(!o.builds.some((b) => b.name === name), `two builds ${name}`);
        o.builds.push({ name, at: path.resolve(at) });
      }
    }
  }
  check(o.builds.length, "which build? <name>=<path>");
  check(o.dir, "--notebooks-in is missing");
  check(host === "web" || o.tests, "--tests is missing");
  check(Number.isInteger(o.rounds) && o.rounds > 0, "--rounds: a whole number from 1 on");
  check(o.slow.every((n) => Number.isInteger(n) && n >= 1 && n <= 20), "--slow: whole numbers from 1 to 20");
  o.out ??= path.resolve(`interface-${host}.jsonl`);
  const known = Object.keys(HOSTS[host].seconds);
  for (const g of o.wanted ?? []) check(known.includes(g), `no group ${g} on this host: ${known.join(", ")}`);
  o.groups = {};
  for (const n of o.notebooks) {
    check(GROUPS[n], `no notebook ${n}: ${Object.keys(GROUPS).join(", ")}`);
    o.groups[n] = GROUPS[n].filter((g) => known.includes(g) && (!o.wanted || o.wanted.includes(g)));
    check(o.groups[n].length, `none of these groups on ${n}: ${GROUPS[n].join(", ")}`);
  }
  for (const g of o.wanted ?? []) {
    check(o.notebooks.some((n) => o.groups[n].includes(g)), `no group ${g} on ${o.notebooks.join(", ")}`);
  }
  return o;
}

// of all files with their names, wherever they lie
function digest(...places) {
  const hash = crypto.createHash("sha256");
  const add = (at, name) => {
    if (fs.statSync(at).isDirectory()) for (const one of fs.readdirSync(at).sort()) add(path.join(at, one), `${name}/${one}`);
    else hash.update(`${name}\0${fs.statSync(at).size}\0`).update(fs.readFileSync(at));
  };
  for (const at of places) add(at, "");
  return hash.digest("hex").slice(0, 16);
}

// the graphics chips the system has, used or not
function chips() {
  const cards = fs.existsSync("/sys/class/drm") ? fs.readdirSync("/sys/class/drm").filter((n) => /^card\d+$/.test(n)) : [];
  const read = (card, name) => fs.readFileSync(`/sys/class/drm/${card}/device/${name}`, "utf8").trim().replace("0x", "");
  const names = cards.flatMap((card) => {
    try {
      return [`PCI ${read(card, "vendor")}:${read(card, "device")}`];
    } catch {
      return [];
    }
  });
  return names.join(", ") || "none";
}

// all running processes but this one: parent, when it began, whether `mark` is in its environment
function processes(mark) {
  const all = new Map();
  for (const pid of fs.readdirSync("/proc").filter((n) => /^\d+$/.test(n)).map(Number)) {
    try {
      const [state, parent, ...more] = fs.readFileSync(`/proc/${pid}/stat`, "latin1").replace(/^.*\) /s, "").split(" ");
      if (pid !== process.pid && state !== "Z") all.set(pid, { parent: Number(parent), began: more[17], has: false });
      all.get(pid).has = fs.readFileSync(`/proc/${pid}/environ`, "latin1").includes(mark);
    } catch {}
  }
  return all;
}

// Ends the processes with `mark` and all they started, and waits until they are gone. The browser hides the environment of
// some of its own, and they lose their parent on the way.
function end(mark) {
  const known = new Map();
  for (let i = 0; i < 100; i++) {
    const now = processes(mark);
    const ours = (pid) => now.has(pid) && (now.get(pid).has || ours(now.get(pid).parent));
    for (const [pid, { began }] of now) if (ours(pid)) known.set(pid, began);
    const left = [...known].filter(([pid, began]) => now.get(pid)?.began === began);
    if (!left.length) return true;
    for (const [pid] of left) {
      try {
        process.kill(pid, "SIGKILL");
      } catch {}
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50);
  }
  console.error(`still running: ${[...known.keys()].join(" ")}`);
  return false;
}

// Runs one visit to its end, not longer than `seconds`; afterwards nothing of it is left.
let visits = 0;
async function run(command, args, env, seconds) {
  const mark = `${RUN}.${++visits}.`;
  const child = spawn(command, args, { env: { ...process.env, ...env, OXNOTE_MEASURE: mark }, stdio: ["ignore", "pipe", "pipe"] });
  let said = "";
  for (const from of [child.stdout, child.stderr]) from.on("data", (text) => (said = (said + text).slice(-20000)));
  let late = false;
  const timer = setTimeout(() => {
    late = true;
    end(mark);
  }, seconds * 1000);
  const code = await new Promise((done, no) => child.once("error", no).once("exit", (code, signal) => done(code ?? signal)));
  clearTimeout(timer);
  const clean = end(mark);
  if (late) throw new Error(`ended after ${Math.round(seconds)} s without a result\n${said}`);
  if (code !== 0) throw new Error(`ended with ${code}\n${said}`);
  if (!clean) throw new Error("something of it does not end");
}

// a display of its own for the desktop app, away from whoever uses the machine
async function display() {
  const server = spawn("Xvfb", ["-displayfd", "3", "-screen", "0", "1600x1000x24", "-nolisten", "tcp"], {
    stdio: ["ignore", "ignore", "ignore", "pipe"], env: { ...process.env, OXNOTE_MEASURE: `${RUN}.display` },
  });
  return new Promise((done, no) => {
    const timer = setTimeout(() => no(new Error("Xvfb does not answer")), 10000);
    server.stdio[3].once("data", (text) => done(`:${String(text).trim()}`));
    server.once("error", no).once("exit", () => no(new Error("Xvfb ended")));
    server.stdio[3].once("data", () => clearTimeout(timer));
  });
}

async function measure(o) {
  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "oxnote-measure-"));
  process.once("exit", () => fs.rmSync(scratch, { recursive: true, force: true }));
  const result = path.join(scratch, "result.json");
  const env = { TMPDIR: scratch };
  const visitor = (task, seconds) => run(process.execPath, [path.join(__dirname, "measure-web.js"),
    JSON.stringify({ ...task, notebooks: o.dir, out: result })], env, seconds);
  const take = () => {
    const found = JSON.parse(fs.readFileSync(result, "utf8"));
    fs.rmSync(result);
    return found;
  };
  if (o.host === "desktop") {
    delete process.env.WAYLAND_DISPLAY;
    Object.assign(env, { DISPLAY: await display(), VK_LOADER_DRIVERS_SELECT: DRIVERS, MEASURE_OUT: result });
  }
  const program = (task, seconds) => run(o.tests, ["--ignored", "--exact", "times::interface_times", "--nocapture"], {
    ...env, OXNOTE_APP: task.build, MEASURE_GROUPS: task.wanted.join(","), MEASURE_NOTEBOOK: path.join(o.dir, `${task.notebook}.oxnote`),
  }, seconds);

  const machine = { Processor: os.cpus()[0].model, System: `${os.type()} ${os.release()}`, "Graphics chip (not used)": chips() };
  const builds = o.builds.map(({ name, at }) => ({ name, digest: digest(at) }));
  if (o.host === "web") {
    await visitor({ builds: o.builds.map((b) => b.at) }, 60 * o.builds.length);
    const { browser, renderer, sizes } = take();
    Object.assign(machine, { Browser: `Chromium ${browser}`, "Drawn by": renderer });
    builds.forEach((b, i) => (b.size = sizes[i]));
  } else {
    await program({ build: o.builds[0].at, wanted: ["facts"], notebook: o.notebooks[0] }, 60);
    const { software } = take();
    machine["Drawn by"] = `Vulkan drivers ${DRIVERS}, ${software ? "the processor" : "a graphics chip"}`;
    if (!software) delete machine["Graphics chip (not used)"];
    if (!software) machine["Graphics chip"] = chips();
    builds.forEach((b, i) => (b.size = { plain: fs.statSync(o.builds[i].at).size / 1e6 }));
  }
  const manifest = {
    host: o.host, builds, rounds: o.rounds, groups: o.groups, slow: o.slow, machine,
    notebooks: digest(...o.notebooks.map((n) => path.join(o.dir, `${n}.oxnote`))),
    tool: digest(...["measure.js", "measure-web.js", "measure-trace.js", "measure-report.js", "fs-stub.js"]
      .map((n) => path.join(__dirname, n)), ...(o.tests ? [o.tests] : [])),
  };

  const old = fs.existsSync(o.out) ? parse(fs.readFileSync(o.out, "utf8")) : { manifest: null, end: 0 };
  if (old.manifest) {
    const other = difference(old.manifest, manifest);
    check(!other, `${o.out} is another experiment (${other}): choose another file with --out`);
    fs.truncateSync(o.out, old.end);
  } else {
    fs.writeFileSync(o.out, `${JSON.stringify({ manifest })}\n`);
  }
  const done = new Set(old.parts?.map(keyOf));
  const left = parts(manifest).filter((p) => !done.has(keyOf(p)));
  const { seconds } = HOSTS[o.host];
  // the time goes with the processor for about a tenth of a visit
  const cost = (p) => o.groups[p.notebook].reduce((sum, g) => sum + seconds[g], 0) * (1 + (p.slow - 1) / 10);
  const places = slots(manifest);
  const minutes = (s) => (s < 90 ? `${Math.round(s)} s` : `${Math.round(s / 60)} minutes`);
  const planned = left.reduce((sum, p) => sum + cost(p) * places.length, 0);
  console.error(`${left.length} of ${parts(manifest).length} rounds to do, about ${minutes(planned)}; values go to ${o.out}`);
  const began = Date.now();
  let spent = 0;
  for (const [i, p] of left.entries()) {
    const found = { ...p, load: 0, visits: [] };
    for (const name of places) {
      found.load = Math.max(found.load, os.loadavg()[0]);
      const at = (o.builds.find((b) => b.name === name) ?? o.builds[0]).at;
      const task = { build: at, notebook: p.notebook, slow: p.slow, wanted: o.groups[p.notebook] };
      try {
        await (o.host === "web" ? visitor : program)(task, 60 + 4 * cost(p));
        found.visits.push({ build: name, rows: take() });
      } catch (e) {
        throw new Error(`round ${p.round}, ${p.notebook}, slowed ${p.slow} times, ${name}: ${e.message}`);
      }
    }
    // whole or not at all
    const line = `${JSON.stringify(found)}\n`;
    parse(`${JSON.stringify({ manifest })}\n${line}`);
    fs.appendFileSync(o.out, line);
    spent += cost(p) * places.length;
    const rest = ((Date.now() - began) / 1000 / spent) * (planned - spent);
    console.error(`${i + 1} of ${left.length}: round ${p.round}, ${p.notebook}, slowed ${p.slow} times; ${minutes(rest)} left`);
  }
}

async function main() {
  if (process.argv[2] === "report") return console.log(tables(parse(fs.readFileSync(process.argv[3], "utf8"))));
  const o = options(process.argv.slice(2));
  check(process.platform === "linux", "only on Linux: elsewhere nothing would end what a visit leaves behind");
  process.once("exit", () => end(RUN));
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.once(signal, () => process.exit(130));
  await measure(o);
  console.log(tables(parse(fs.readFileSync(o.out, "utf8"))));
  process.exit(0);
}

if (require.main === module) {
  main().catch((e) => {
    console.error(e instanceof Refused ? e.message : e);
    process.exit(e instanceof Refused ? 2 : 1);
  });
}

module.exports = { options };
