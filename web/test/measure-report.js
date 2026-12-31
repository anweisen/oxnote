// The file with the values of measure.js and the tables made from it. A file is one experiment: its first line, the
// manifest, says what was measured and how, each further line is a whole round of one notebook at one speed. How to read
// the tables: docs/research/interface-baseline.md.
const AGAIN = " again";
// with fewer whole rounds nothing is called a difference
const ENOUGH = 5;

const sum = (values) => values.reduce((a, b) => a + b, 0);
const mean = (values) => sum(values) / values.length;
const sorted = (values) => [...values].sort((a, b) => a - b);
function percentile(values, p) {
  const all = sorted(values);
  return all[Math.max(0, Math.ceil((p / 100) * all.length) - 1)];
}
function median(values) {
  const all = sorted(values);
  const half = all.length >> 1;
  return all.length % 2 ? all[half] : (all[half - 1] + all[half]) / 2;
}

// what is compared, each for itself; every one is made of rows of the same scenario, undefined if they do not have it
const pooled = (of) => (rows) => of(rows.flatMap((r) => r.values));
const METRICS = [
  { name: "median", of: pooled(median) },
  { name: "95 %", of: pooled((v) => percentile(v, 95)), only: "ms" },
  { name: "worst", of: pooled((v) => Math.max(...v)), only: "ms" },
  { name: "missed", unit: " %", of: (rows) => {
    if (!rows[0].frames) return undefined;
    return (100 * sum(rows.map((r) => r.frames[0]))) / sum(rows.map((r) => r.frames[1]));
  } },
  { name: "work", of: (rows) => (rows[0].work === undefined ? undefined : mean(rows.map((r) => r.work))) },
];

// the builds of a round in their order: A B A', then A' B A
function slots(manifest) {
  const names = manifest.builds.map((b) => b.name);
  const half = [...names, names[0] + AGAIN];
  return [...half, ...half.toReversed()];
}

function parts(manifest) {
  const all = [];
  for (let round = 1; round <= manifest.rounds; round++) {
    for (const notebook of Object.keys(manifest.groups)) {
      for (const slow of manifest.slow) all.push({ round, notebook, slow });
    }
  }
  return all;
}
// each input of these has its own time; a row of them also says how many were sent, their work and the missed pictures
const STREAMS = ["scrolling the list", "a sample of the pen"];
const FIELDS = ["sent", "work", "frames"];
const keyOf = ({ round, notebook, slow }) => `${round}|${notebook}|${slow}`;
const scenarioOf = (r) => `${r.group}|${r.scenario}|${r.unit}`;
// the scenarios of a visit, each with the fields it has beside its values
const contentOf = ({ rows }) => rows.map((r) => [scenarioOf(r), ...FIELDS.filter((f) => r[f] !== undefined)].join("|"));
// a scenario that one of them lacks, or has in another form
function odd(a, b) {
  const [one, other] = [a, b].map(contentOf);
  return one.find((s) => !other.includes(s)) ?? other.find((s) => !one.includes(s));
}

function checkPart(manifest, part) {
  const where = `round ${keyOf(part)}`;
  const names = part.visits?.map((v) => v.build);
  if (JSON.stringify(names) !== JSON.stringify(slots(manifest))) throw new Error(`${where}: not one visit per place`);
  const wanted = part.visits[0].rows.map(scenarioOf);
  if (new Set(wanted).size !== wanted.length) throw new Error(`${where}: a scenario twice in one visit`);
  const groups = new Set(part.visits[0].rows.map((r) => r.group));
  if (manifest.groups[part.notebook].some((g) => !groups.has(g))) throw new Error(`${where}: a group is missing`);
  const known = (v) => typeof v === "number" && Number.isFinite(v);
  for (const visit of part.visits) {
    const { rows } = visit;
    const other = odd(part.visits[0], visit);
    if (other || rows.length !== wanted.length) throw new Error(`${where}: other scenarios: ${other ?? "one twice"}`);
    for (const r of rows) {
      const stream = STREAMS.includes(r.scenario) || r.sent !== undefined || r.frames !== undefined;
      const whole = known(r.work) && r.sent > 0 && r.frames?.length === 2 && r.frames.every(known) && r.frames[1] > 0;
      if (stream && !whole) throw new Error(`${where}: ${r.scenario}: a stream without its inputs, work or frames`);
    }
    if (!rows.every((r) => r.values.length && r.values.every(known))) throw new Error(`${where}: a value is missing`);
  }
}

// `end`: how far the file is good. Only its last line can have been cut off by an abort; anything else is an error.
function parse(text) {
  const end = text.lastIndexOf("\n") + 1;
  const lines = text.slice(0, end).split("\n").slice(0, -1).map((line) => JSON.parse(line));
  if (!lines.length) return { manifest: null, parts: [], end: 0 };
  const [{ manifest }, ...rounds] = lines;
  if (!manifest) throw new Error("the first line is no manifest");
  const planned = new Set(parts(manifest).map(keyOf));
  const first = new Map();
  for (const part of rounds) {
    if (!planned.delete(keyOf(part))) throw new Error(`round ${keyOf(part)}: twice or not planned`);
    checkPart(manifest, part);
    const of = `${part.notebook}|${part.slow}`;
    if (!first.has(of)) first.set(of, part);
    const other = odd(first.get(of).visits[0], part.visits[0]);
    if (other) throw new Error(`round ${keyOf(part)}: not in every round: ${other}`);
  }
  return { manifest, parts: rounds, end };
}

// what differs between two manifests, null if nothing does
function difference(a, b) {
  const keys = [...new Set([...Object.keys(a), ...Object.keys(b)])];
  const other = keys.filter((k) => JSON.stringify(a[k]) !== JSON.stringify(b[k]));
  return other.length ? other.join(", ") : null;
}

// One value of one scenario over all rounds. The noise is the largest distance the two equal builds had in any round. A
// build differs if it is further away than that in the middle and lies on the same side of both in every round. If not
// every round agrees, that is no answer: it has to be measured again.
function judge(metric, rounds, base, other) {
  const of = (round, name) => metric.of(round.filter((v) => v.build === name).map((v) => v.row));
  if (of(rounds[0], base) === undefined) return null;
  const pairs = rounds.map((r) => [of(r, base), of(r, base + AGAIN)]);
  const noise = Math.max(...pairs.map(([a, b]) => Math.abs(a - b)));
  if (!other) return { noise };
  const values = rounds.map((r) => of(r, other));
  const by = median(values.map((v, i) => v - mean(pairs[i])));
  const outside = (side) => values.every((v, i) => pairs[i].every((p) => side * (v - p) > 0));
  const beyond = rounds.length >= ENOUGH && Math.abs(by) > noise;
  return { noise, by, says: !beyond ? "within" : outside(Math.sign(by)) ? "differs" : "unclear" };
}

const show = (v) => {
  const text = v.toFixed(Math.abs(v) < 9.95 ? 1 : 0);
  return Number(text) === 0 ? text.replace("-", "") : text;
};
const signed = (v) => (v > 0 && Number(show(v)) !== 0 ? "+" : "") + show(v);

function tables({ manifest, parts: rounds }) {
  const { builds, host, machine } = manifest;
  const [base, ...others] = builds.map((b) => b.name);
  const out = [];
  const say = (...cells) => out.push(`| ${cells.join(" | ")} |`);
  const head = (text, ...cells) => {
    out.push(text, "");
    say(...cells);
    say(...cells.map((_, i) => (i < 3 ? "---" : "---:")));
  };
  const found = { differs: [], unclear: [] };
  out.push(`${Object.entries(machine).map(([k, v]) => `${k}: ${v}`).join(". ")}. ` +
    `Highest load before a visit: ${Math.max(0, ...rounds.map((r) => r.load)).toFixed(1)}.`, "");
  if (host === "web") {
    head("What a first start loads until nothing has been asked for during 2 s, no notebook open:",
      "Build", "Content", "Files", "Plain, MB", "gzip, MB", "brotli, MB");
    for (const { name, digest, size } of builds) {
      say(name, digest, size.files.length, ...[size.plain, size.gzip, size.brotli].map((v) => v.toFixed(2)));
    }
    out.push("", `Files of ${base}: ${builds[0].size.files.join(", ")}.`, "");
  } else {
    head("The program:", "Build", "Content", "", "MB");
    for (const { name, digest, size } of builds) say(name, digest, "", show(size.plain));
    out.push("");
  }
  for (const slow of manifest.slow) {
    const planned = manifest.rounds;
    const have = Object.keys(manifest.groups).map((notebook) =>
      [notebook, rounds.filter((r) => r.slow === slow && r.notebook === notebook)]);
    const counts = have.map(([notebook, list]) => `${notebook} ${list.length} of ${planned}`).join(", ");
    const speed = slow === 1 ? "at full speed" : `slowed ${slow} times`;
    head(`Processor ${speed}. Whole rounds: ${counts}.`, "Notebook", "Scenario", "Build",
      ...METRICS.map((m) => m.name[0].toUpperCase() + m.name.slice(1)), "Values");
    for (const [notebook, list] of have) {
      for (const { group, scenario, unit } of list[0]?.visits[0].rows ?? []) {
        const wanted = scenarioOf({ group, scenario, unit });
        const byRound = list.map((r) => r.visits.map((v) =>
          ({ build: v.build, row: v.rows.find((row) => scenarioOf(row) === wanted) })));
        for (const name of [base, base + AGAIN, ...others]) {
          const rows = byRound.flat().filter((v) => v.build === name).map((v) => v.row);
          const cells = METRICS.map((metric) => {
            const value = !metric.only || metric.only === unit ? metric.of(rows) : undefined;
            if (value === undefined) return "";
            const text = `${show(value)}${metric.unit ?? (unit === "ms" ? "" : ` ${unit}`)}`;
            if (name === base + AGAIN) return text;
            const { noise, by, says } = judge(metric, byRound, base, name === base ? null : name);
            if (name === base) return `${text} ±${show(noise)}`;
            if (says === "within") return `${text} (${signed(by)})`;
            const [less, more] = metric.only === "ms" || (metric.name === "median" && unit === "ms")
              ? ["faster", "slower"] : ["less", "more"];
            const way = says === "differs" ? `, ${by > 0 ? more : less}` : "";
            found[says].push(`- ${name}, ${speed}, ${notebook}, ${scenario}: ${metric.name} ${signed(by)}${way} ` +
              `(equal builds up to ${show(noise)} apart)`);
            return says === "differs" ? `${text} **(${signed(by)})**` : `${text} (${signed(by)}?)`;
          });
          const seen = sum(rows.map((r) => r.values.length));
          const sent = sum(rows.map((r) => r.sent ?? 0));
          say(...(name === base ? [notebook, scenario] : ["", ""]), name, ...cells, seen < sent ? `${seen} of ${sent}` : seen);
        }
      }
    }
    out.push("");
  }
  if (others.length) {
    const whole = rounds.length && parts(manifest).length === rounds.length && manifest.rounds >= ENOUGH;
    if (!whole) out.push(`Not enough rounds: below ${ENOUGH} whole rounds of a notebook nothing is called a difference.`, "");
    const { differs, unclear } = found;
    if (differs.length) out.push("Differences:", "", ...differs, "");
    if (unclear.length) {
      out.push("Unclear, measure again: further apart than the equal builds, but not in every round.", "", ...unclear, "");
    }
    if (whole && !differs.length && !unclear.length) out.push("No differences beyond the distance of the equal builds.");
  }
  return `${out.join("\n").trimEnd()}\n`;
}

module.exports = { ENOUGH, difference, judge, keyOf, METRICS, parse, parts, slots, tables };
