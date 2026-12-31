// What the interface costs, in milliseconds and megabytes, for today's numbers and to compare any two builds (M25-1). By
// hand on a quiet machine, never in CI. The scenarios and how to read the tables: docs/research/interface-baseline.md.
// `sh scripts/measure.sh` builds what this needs and calls it.
//
// node measure.js web <name>=<folder with index.html and pkg>... --notebooks-in <folder of hard_notebooks --large>
// node measure.js desktop <name>=<program>... --notebooks-in <folder> --tests <test program `automation`>
//   --out <file>        all values, one line of JSON each; the same command goes on where this file ends
//   --rounds <n>        5 without it, at least 3 for a comparison
//   --notebooks <a,b>   one-page, many-30000 and ink-20000 without it; there is many-3000 too
//   --groups <a,b>      start, page, type, list, resize, panels, pen, memory
//   --slow <a,b>        web: 1 and 6 without it, how much slower the processor is made
//   --report            prints the tables of the file and measures nothing
//
// The first build is the one the others are compared with. It is measured twice in each half of a round, as if it were two
// builds: what those two differ by is noise. The second half of a round has the opposite order (A B A' then A' B A), so
// that a machine that gets slower meets all builds alike.
const { spawn } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const web = require("./measure-web.js");

const HOSTS = {
  web: {
    groups: web.GROUPS,
    // seconds of a visit with all groups, by how much slower the processor is; for the time said up front
    seconds: { 1: 28, 6: 42 },
    slow: [1, 6],
  },
  desktop: {
    // the desktop has no search and no field for a name
    groups: Object.fromEntries(Object.entries(web.GROUPS).map(([k, v]) => [k, v.filter((g) => g !== "type")])),
    seconds: { 1: 38 },
    slow: [1],
  },
};
// the desktop draws with the processor, like the browser here, unless the caller chooses another driver
const DRIVERS = process.env.VK_LOADER_DRIVERS_SELECT ?? "*lvp*";
const AGAIN = " again";
// how often chance alone may look like a difference
const CHANCE = 0.002;

const fail = (why) => {
  console.error(why);
  process.exit(2);
};

function options(argv) {
  const [host, ...rest] = argv;
  if (!HOSTS[host]) fail("measure.js web|desktop <name>=<build>... : see the head of this file");
  const o = { host, builds: [], rounds: 5, notebooks: ["one-page", "many-30000", "ink-20000"], slow: HOSTS[host].slow };
  for (let i = 0; i < rest.length; i++) {
    const value = () => rest[++i] ?? fail(`${rest[i - 1]} needs a value`);
    const list = () => value().split(",");
    switch (rest[i]) {
      case "--out": o.out = path.resolve(value()); break;
      case "--rounds": o.rounds = Number(value()); break;
      case "--notebooks": o.notebooks = list(); break;
      case "--groups": o.groups = list(); break;
      case "--slow": o.slow = list().map(Number); break;
      case "--notebooks-in": o.dir = path.resolve(value()); break;
      case "--tests": o.tests = path.resolve(value()); break;
      case "--report": o.report = true; break;
      default: {
        const [, name, at] = /^([\w.-]+)=(.+)$/.exec(rest[i]) ?? fail(`unknown: ${rest[i]}`);
        o.builds.push({ name, at: path.resolve(at) });
      }
    }
  }
  o.out ??= path.resolve(`interface-${host}.jsonl`);
  const groups = HOSTS[host].groups;
  for (const n of o.notebooks) if (!groups[n]) fail(`no notebook ${n}: ${Object.keys(groups).join(", ")}`);
  const known = new Set(Object.values(groups).flat());
  for (const g of o.groups ?? []) if (!known.has(g)) fail(`no group ${g} on this host: ${[...known].join(", ")}`);
  return o;
}

// the same build has the same id, wherever it lies
function idOf(at) {
  const hash = crypto.createHash("sha256");
  const add = (file) => {
    if (fs.statSync(file).isDirectory()) {
      for (const name of fs.readdirSync(file).sort()) if (name !== "test") add(path.join(file, name));
    } else hash.update(path.relative(at, file)).update(fs.readFileSync(file));
  };
  add(at);
  return hash.digest("hex").slice(0, 16);
}

// the lines of all visits that came to their end
function read(file) {
  const found = { builds: {}, facts: {}, rows: [], done: new Set() };
  if (!fs.existsSync(file)) return found;
  let open = [];
  for (const text of fs.readFileSync(file, "utf8").split("\n")) {
    let line;
    try {
      line = JSON.parse(text);
    } catch {
      continue;
    }
    if (line.build) found.builds[line.build] = line;
    else if (line.facts) Object.assign(found.facts, line.facts);
    else if (line.done) {
      found.rows.push(...open.filter((r) => r.visit === line.visit));
      open = [];
      for (const group of line.done) found.done.add(`${line.visit}|${group}`);
      found.load = Math.max(found.load ?? 0, line.load);
    } else open.push(line);
  }
  return found;
}

function visits(o) {
  const [base, ...others] = o.builds;
  const half = [base, ...others, { ...base, copy: base.name + AGAIN }];
  const all = [];
  for (let round = 1; round <= o.rounds; round++) {
    for (const notebook of o.notebooks) {
      const groups = HOSTS[o.host].groups[notebook].filter((g) => !o.groups || o.groups.includes(g));
      if (!groups.length) continue;
      for (const slow of o.slow) {
        [...half, ...half.toReversed()].forEach(({ name, at, copy = name }, place) => {
          all.push({ id: [round, place, copy, notebook, slow].join("|"), round, copy, at, notebook, slow, groups });
        });
      }
    }
  }
  return all;
}

const minutes = (s) => (s < 90 ? `${Math.round(s)} s` : `${Math.round(s / 60)} minutes`);

// a display of its own for the desktop app, away from whoever uses the machine
async function display() {
  const server = spawn("Xvfb", ["-displayfd", "3", "-screen", "0", "1600x1000x24", "-nolisten", "tcp"], {
    stdio: ["ignore", "ignore", "ignore", "pipe"],
  });
  const number = await new Promise((done, no) => {
    server.stdio[3].once("data", (text) => done(String(text).trim()));
    server.once("error", no);
    server.once("exit", () => no(new Error("Xvfb does not start")));
  });
  process.once("exit", () => server.kill());
  return { name: `:${number}`, close: () => server.kill() };
}

async function desktopVisit({ build, notebooks, notebook, wanted, tests, screen }) {
  const out = path.join(os.tmpdir(), `oxnote-times-${process.pid}.jsonl`);
  const env = { ...process.env, VK_LOADER_DRIVERS_SELECT: DRIVERS, DISPLAY: screen, OXNOTE_APP: build, MEASURE_OUT: out };
  env.MEASURE_GROUPS = wanted.join(",");
  env.MEASURE_NOTEBOOK = path.join(notebooks, `${notebook}.oxnote`);
  delete env.WAYLAND_DISPLAY;
  const child = spawn(tests, ["--ignored", "--exact", "times::interface_times", "--nocapture"], { env, detached: true });
  let said = "";
  for (const from of [child.stdout, child.stderr]) from.on("data", (text) => (said = (said + text).slice(-4000)));
  // with the app it started
  const stop = () => {
    try {
      process.kill(-child.pid);
    } catch {}
  };
  process.once("exit", stop);
  const code = await new Promise((done, no) => child.once("error", no).once("exit", done));
  process.off("exit", stop);
  stop();
  if (code !== 0) throw new Error(said);
  const rows = fs.readFileSync(out, "utf8").trim().split("\n").map((line) => JSON.parse(line));
  fs.rmSync(out);
  return rows;
}

async function measure(o) {
  if (!o.builds.length) fail("which build? <name>=<path>");
  if (!o.dir) fail("--notebooks-in is missing");
  if (o.host === "desktop" && !o.tests) fail("--tests is missing");
  const old = read(o.out);
  for (const b of o.builds) {
    const id = idOf(b.at);
    const before = old.builds[b.name];
    if (before && before.id !== id) fail(`${o.out} has another build ${b.name}: take another file or name`);
    b.fresh = !before;
    b.id = id;
  }
  const all = visits(o);
  for (const v of all) v.groups = v.groups.filter((g) => !old.done.has(`${v.id}|${g}`));
  const left = all.filter((v) => v.groups.length);
  const { groups, seconds } = HOSTS[o.host];
  // a visit costs a start besides its groups
  const cost = (v) => (seconds[v.slow] ?? seconds[1] * v.slow) * (v.groups.length + 1) / (groups[v.notebook].length + 1);
  const planned = left.reduce((sum, v) => sum + cost(v), 0);
  console.error(`${left.length} of ${all.length} visits to do, about ${minutes(planned)}; values go to ${o.out}`);
  const add = (...lines) => fs.appendFileSync(o.out, lines.map((l) => `${JSON.stringify(l)}\n`).join(""));
  // a line that an abort cut off must not swallow the next one
  if (fs.existsSync(o.out)) fs.appendFileSync(o.out, "\n");
  const playwright = o.host === "web" ? require("playwright") : null;
  for (const b of o.builds.filter((one) => one.fresh)) {
    const size = o.host === "web" ? await web.download(b.at, o.dir, playwright) : { plain: fs.statSync(b.at).size / 1e6 };
    add({ build: b.name, id: b.id, size });
  }
  const screen = o.host === "desktop" ? await display() : null;
  const began = Date.now();
  let spent = 0;
  try {
    for (const [i, v] of left.entries()) {
      const load = os.loadavg()[0];
      const go = () => (o.host === "web" ? web.visit : desktopVisit)({
        build: v.at, notebooks: o.dir, notebook: v.notebook, slow: v.slow, wanted: v.groups, playwright, tests: o.tests,
        screen: screen?.name,
      });
      const rows = await go().catch((e) => {
        console.error(`once more, ${v.id}: ${e.message}`);
        return go();
      });
      if (i === 0) {
        add({ facts: { processor: os.cpus()[0].model, system: os.type(), browser: rows.version, drivers: DRIVERS } });
      }
      const lines = rows.map((r) => ({ visit: v.id, round: v.round, copy: v.copy, notebook: v.notebook, slow: v.slow, ...r }));
      add(...lines, { visit: v.id, done: v.groups, load });
      spent += cost(v);
      const rest = ((Date.now() - began) / 1000 / spent) * (planned - spent);
      console.error(`${i + 1}/${left.length} ${v.id.replaceAll("|", " ")}, ${minutes(rest)} left`);
    }
  } finally {
    screen?.close();
  }
}

const sorted = (values) => [...values].sort((a, b) => a - b);
function percentile(values, p) {
  const all = sorted(values);
  return all[Math.min(all.length - 1, Math.max(0, Math.ceil((p / 100) * all.length) - 1))];
}
function median(values) {
  const all = sorted(values);
  const half = all.length >> 1;
  return all.length % 2 ? all[half] : (all[half - 1] + all[half]) / 2;
}
const mean = (values) => values.reduce((a, b) => a + b, 0) / values.length;

// How far `there` lies from `here`, and whether chance explains it: the visits of a round change their builds with each
// other many times, and a difference counts if hardly any of these mixtures has one as large. Visits of one round are
// compared with each other only, so that a slow quarter of an hour does not matter.
function distance(here, there) {
  const rounds = [...new Set(here.map((v) => v.round))].filter((r) => there.some((v) => v.round === r));
  const pairs = rounds.map((r) => [here, there].map((side) => side.filter((v) => v.round === r).map((v) => v.value)));
  const by = (all) => mean(all.map(([a, b]) => mean(b) - mean(a)));
  const real = by(pairs);
  // work is not known for every scenario
  if (Number.isNaN(real)) return { by: real, chance: 1 };
  let seed = 1;
  const random = () => (seed = (seed * 48271) % 2147483647) / 2147483647;
  const tries = 4000;
  let asFar = 0;
  for (let i = 0; i < tries; i++) {
    const mixed = pairs.map(([a, b]) => {
      const all = [...a, ...b];
      for (let k = all.length - 1; k > 0; k--) {
        const j = Math.floor(random() * (k + 1));
        [all[k], all[j]] = [all[j], all[k]];
      }
      return [all.slice(0, a.length), all.slice(a.length)];
    });
    asFar += Math.abs(by(mixed)) >= Math.abs(real) - 1e-9;
  }
  return { by: real, chance: asFar / tries };
}

function report(o) {
  const { builds, facts, rows, load } = read(o.out);
  if (!rows.length) return fail(`nothing in ${o.out}`);
  const [base, ...others] = Object.keys(builds);
  const out = [];
  const say = (...cells) => out.push(`| ${cells.join(" | ")} |`);
  const table = (...heads) => (say(...heads), say(...heads.map((_, i) => (i < 2 ? "---" : "---:"))));
  const n = (v) => (v === undefined || Number.isNaN(v) ? "" : v.toFixed(Math.abs(v) < 9.95 ? 1 : 0));
  const signed = (v) => `${v > 0 ? "+" : ""}${n(v)}`;
  const drivers = facts.drivers === "*lvp*" ? "Mesa lavapipe (the processor draws)" : `Vulkan driver ${facts.drivers}`;
  const graphics = o.host === "web" ? "SwiftShader (the processor draws)" : drivers;
  out.push(`Processor: ${facts.processor}, ${facts.system}. ${facts.browser ? `Chromium ${facts.browser}. ` : ""}` +
    `Graphics: ${graphics}. Highest load before a visit: ${load.toFixed(1)}.`, "");
  if (o.host === "web") {
    table("Build", "Files", "Download, MB", "gzip, MB", "brotli, MB");
    for (const [name, { size }] of Object.entries(builds)) {
      say(name, size.files, ...[size.plain, size.gzip, size.brotli].map((v) => v.toFixed(2)));
    }
  } else {
    table("Build", "", "Program, MB");
    for (const [name, { size }] of Object.entries(builds)) say(name, "", n(size.plain));
  }
  out.push("");
  const control = { ms: [], work: [], all: 0, seen: [] };
  for (const slow of [...new Set(rows.map((r) => r.slow))]) {
    const here = rows.filter((r) => r.slow === slow);
    const kinds = new Map(here.map((r) => [`${r.notebook}|${r.group}|${r.scenario}`, r]));
    const cells = [...kinds.values()].map(({ notebook, group, scenario, unit }) => {
      const of = (copy) => here.filter((r) =>
        r.copy === copy && r.notebook === notebook && r.group === group && r.scenario === scenario);
      const visitsOf = (list, pick) => {
        const byVisit = Map.groupBy(list, (r) => r.visit);
        return [...byVisit.values()].map((all) => ({ round: all[0].round, value: pick(all) }));
      };
      const values = (list) => visitsOf(list, (all) => median(all.flatMap((r) => r.values)));
      const works = (list) => visitsOf(list, (all) => mean(all.map((r) => r.work ?? NaN)));
      return { notebook, scenario, unit, of, values, works };
    });
    if (o.host === "web") out.push(`Processor ${slow === 1 ? "at full speed" : `slowed ${slow} times`}:`, "");
    table("Notebook", `Scenario (${base})`, "Median", "95 %", "Worst", "Missed frames", "Work", "Same build again", "its work", "n");
    for (const c of cells) {
      const [one, again] = [c.of(base), c.of(base + AGAIN)];
      if (!one.length || !again.length) continue;
      const all = [...one, ...again];
      const values = all.flatMap((r) => r.values);
      const frames = all.filter((r) => r.frames).map((r) => r.frames);
      const [lost, room] = [0, 1].map((k) => frames.reduce((sum, f) => sum + f[k], 0));
      const work = c.works(all).map((v) => v.value);
      const apart = distance(c.values(one), c.values(again));
      const workApart = distance(c.works(one), c.works(again));
      if (c.unit === "ms") {
        control.all++;
        control.ms.push(Math.abs(apart.by) / median(values));
        if (!Number.isNaN(workApart.by)) control.work.push(Math.abs(workApart.by) / mean(work));
        if (apart.chance < CHANCE || workApart.chance < CHANCE) control.seen.push(`${c.notebook}: ${c.scenario}`);
      }
      const unit = c.unit === "ms" ? "" : ` ${c.unit}`;
      say(c.notebook, c.scenario, n(median(values)) + unit, n(percentile(values, 95)), n(Math.max(...values)),
        frames.length ? `${n((100 * lost) / room)} %` : "", n(mean(work)), signed(apart.by), signed(workApart.by), values.length);
    }
    out.push("");
    for (const other of others) {
      table("Notebook", `Scenario (${other} against ${base})`, base, other, "Difference", "Work", "Difference", "Result");
      const quiet = [];
      for (const c of cells) {
        const [one, again, new_] = [base, base + AGAIN, other].map(c.of);
        if (!one.length || !again.length || !new_.length) continue;
        const all = [...one, ...again];
        const judged = [[c.values, "time"], [c.works, "work"]].map(([pick, what]) => {
          const d = distance(pick(all), pick(new_));
          const noise = Math.abs(distance(pick(one), pick(again)).by);
          return { ...d, what, here: median(pick(all).map((v) => v.value)), counts: d.chance < CHANCE && Math.abs(d.by) > noise };
        });
        const found = judged.filter((d) => d.counts)
          .map((d) => (d.what === "time" && c.unit === "ms" ? (d.by > 0 ? "**slower**" : "**faster**")
            : `**${d.by > 0 ? "more" : "less"} ${d.what === "work" ? "work" : "memory"}**`));
        if (!found.length) {
          quiet.push(c);
          continue;
        }
        const [time, work] = judged;
        say(c.notebook, c.scenario, n(time.here), n(time.here + time.by), signed(time.by), n(work.here), signed(work.by),
          found.join(", "));
      }
      out.push("", `No difference beyond chance in the other ${quiet.length} of ${cells.length} scenarios.`, "");
    }
  }
  const percent = (list, p) => `${(100 * percentile(list, p)).toFixed(1)} %`;
  out.push(`The two equal builds: in half of ${control.all} scenarios at most ${percent(control.ms, 50)} apart in time and ` +
    `${percent(control.work, 50)} in work, in 95 % at most ${percent(control.ms, 95)} and ${percent(control.work, 95)}. ` +
    (control.seen.length ? `Told apart although equal: ${control.seen.join("; ")}.` : "None of them were told apart."));
  console.log(out.join("\n"));
}

async function main() {
  const o = options(process.argv.slice(2));
  for (const signal of ["SIGINT", "SIGTERM"]) process.once(signal, () => process.exit(130));
  if (!o.report) await measure(o);
  report(o);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
