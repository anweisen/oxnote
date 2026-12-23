//! Frame times of the page x action matrix (`tests/matrix/`), and the same for another build next to it.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use super::*;
use driver::pages::{self, Amount, KINDS, MatrixPage};
use driver::{App, actions};

#[path = "../../tests/matrix/mod.rs"]
mod driver;

const SCALE: f32 = 1.25;
/// Passes over the actions of a page in one process.
const PASSES: usize = 3;
const QUICK_PASSES: usize = 1;
/// Processes per build, taking turns.
const ROUNDS: usize = 5;
/// A cell that got slower does so in as many further rounds.
const CONFIRMING_ROUNDS: usize = 5;
/// Slower by less than both is not reported.
const FLOOR: (f64, f64) = (0.05, 0.05);

#[derive(Default)]
struct Options {
  quick: bool,
  against: Option<String>,
  /// Print the raw numbers for the process that compares.
  raw: bool,
  /// Parts of `page action`.
  only: Vec<String>,
  /// An imported page instead of the synthetic ones.
  file: Option<(String, usize)>,
}

fn options(mut args: impl Iterator<Item = String>) -> Options {
  let mut o = Options::default();
  while let Some(a) = args.next() {
    match a.as_str() {
      "--quick" => o.quick = true,
      "--raw" => o.raw = true,
      "--against" => o.against = Some(args.next().expect("--against <bench binary of the other build>")),
      "--page" => {
        let path = args.next().expect("--page <.one or dir> <page number>");
        let number = args.next().expect("page number").parse().expect("page number");
        o.file = Some((path, number));
      }
      _ => o.only.push(a),
    }
  }
  o
}

/// Per cell, p50/p95/max in ms of each of [`TIMES`] that it has.
type Cells = BTreeMap<String, Vec<f64>>;
/// What the thread that draws needs for a frame, from the input to the picture, and what preparing the page again takes
/// before that picture shows the edit: on a worker in the desktop, on the only thread on the web.
const TIMES: [&str; 3] = ["frame", "input", "prepare"];
const POINTS: [&str; 3] = ["p50", "p95", "max"];

/// `--matrix [--quick] [--against <binary>] [--page <.one or dir> <page number>] [part of a cell's name]...`
pub(super) fn run(args: impl Iterator<Item = String>) {
  let o = options(args);
  let Some(other) = &o.against else {
    let cells = measure(&o);
    if cells.is_empty() {
      eprintln!("no cells matched filter {:?}", o.only);
      std::process::exit(1);
    }
    for (name, v) in &cells {
      if o.raw {
        let v: Vec<_> = v.iter().map(f64::to_string).collect();
        println!("cell\t{name}\t{}", v.join("\t"));
        continue;
      }
      print!("{name:44}");
      for (time, v) in TIMES.iter().zip(v.chunks(3)) {
        print!("  {time} {:6.3}/{:6.3}/{:6.3}", v[0], v[1], v[2]);
      }
      println!();
    }
    return;
  };
  let this = std::env::current_exe().expect("this binary");
  let this = this.to_str().expect("path");
  let (mut base, mut new) = turns(other, this, &o, &o.only, ROUNDS);
  // what only one build has is no reason to call the other good
  let all: BTreeSet<_> = base[0].keys().chain(new[0].keys()).collect();
  let (both, one): (Vec<_>, Vec<_>) = all
    .into_iter()
    .partition(|n| base[0].contains_key(*n) && new[0].contains_key(*n));
  for name in one {
    println!("NOT COMPARED {name}: only one build has it");
  }
  if both.is_empty() {
    eprintln!("nothing to compare for {:?}", o.only);
    std::process::exit(1);
  }
  if let Some(name) = both.iter().find(|n| base[0][**n].len() != new[0][**n].len()) {
    println!("NOT COMPARED all numbers of {name} and maybe others: one build measures fewer");
  }
  let compared = both.len();
  let suspects = slower(&base, &new);
  println!("{compared} cells compared, {} to look at again", suspects.len());
  if suspects.is_empty() {
    return;
  }
  let names: Vec<String> = suspects.iter().map(|s| format!("={}", s.0)).collect();
  (base, new) = turns(other, this, &o, &names, CONFIRMING_ROUNDS);
  let confirmed = slower(&base, &new);
  let confirmed: Vec<_> = confirmed
    .into_iter()
    .filter(|c| suspects.iter().any(|s| (&s.0, s.1) == (&c.0, c.1)))
    .collect();
  for (name, n, before, after) in &confirmed {
    let (time, point) = (TIMES[n / 3], POINTS[n % 3]);
    println!("SLOWER {name:44} {time} {point} {before:.3} -> {after:.3} ms");
  }
  println!("{} cells got slower", confirmed.len());
  if !confirmed.is_empty() {
    std::process::exit(1);
  }
}

/// Both builds in turns, the first one changing.
fn turns(base: &str, new: &str, o: &Options, only: &[String], rounds: usize) -> (Vec<Cells>, Vec<Cells>) {
  let (mut of_base, mut of_new) = (Vec::new(), Vec::new());
  for round in 0..rounds {
    let pair = [(base, true), (new, false)];
    for (binary, is_base) in if round % 2 == 0 { pair } else { [pair[1], pair[0]] } {
      let cells = child(binary, o, only);
      if is_base { &mut of_base } else { &mut of_new }.push(cells);
    }
  }
  (of_base, of_new)
}

fn child(binary: &str, o: &Options, only: &[String]) -> Cells {
  let mut c = Command::new(binary);
  c.args(["--matrix", "--raw"]).args(only);
  if o.quick {
    c.arg("--quick");
  }
  if let Some((path, number)) = &o.file {
    c.args(["--page", path, &number.to_string()]);
  }
  let out = c.output().expect("bench binary");
  assert!(
    out.status.success(),
    "{binary} --matrix: {}",
    String::from_utf8_lossy(&out.stderr)
  );
  let text = String::from_utf8(out.stdout).expect("utf-8");
  let cells = text.lines().filter_map(|l| l.strip_prefix("cell\t")).map(|l| {
    let mut parts = l.split('\t');
    let name = parts.next().expect("name").to_string();
    (name, parts.map(|n| n.parse().expect("number")).collect())
  });
  cells.collect()
}

/// Cells (with the number) whose fastest round is slower than every round of `base`, by more than [`FLOOR`]: the medians
/// before and after. The slowest frame of a run is noise, so it is only shown.
fn slower(base: &[Cells], new: &[Cells]) -> Vec<(String, usize, f64, f64)> {
  let mut out = Vec::new();
  for name in new[0].keys() {
    for n in (0..3 * TIMES.len()).filter(|n| POINTS[n % 3] != "max") {
      let sorted = |runs: &[Cells]| {
        let mut v: Vec<f64> = runs.iter().filter_map(|r| r.get(name)?.get(n).copied()).collect();
        v.sort_by(f64::total_cmp);
        v
      };
      let (b, a) = (sorted(base), sorted(new));
      // a cell or a number the other build does not have
      let (Some(highest), Some(lowest)) = (b.last(), a.first()) else {
        continue;
      };
      let (before, after) = (b[b.len() / 2], a[a.len() / 2]);
      if lowest > highest && after - before > FLOOR.0.max(before * FLOOR.1) {
        out.push((name.clone(), n, before, after));
      }
    }
  }
  out
}

/// Whether `cell` is asked for: `=name` is a whole name.
fn wanted(only: &[String], cell: &str) -> bool {
  only.is_empty()
    || only.iter().any(|o| match o.strip_prefix('=') {
      Some(whole) => whole == cell,
      None => cell.contains(o.as_str()),
    })
}

fn measure(o: &Options) -> Cells {
  let (device, queue) = gpu();
  let mut cells = BTreeMap::new();
  let mut time = |name: &str, build: &dyn Fn() -> MatrixPage| {
    // an action is run for any of its phases
    let actions: Vec<_> = (actions::ACTIONS.into_iter())
      .filter(|a| {
        o.only.is_empty() || {
          let phases = actions::phases(a);
          phases.iter().any(|p| wanted(&o.only, &format!("{name} {p}")))
        }
      })
      .collect();
    if actions.is_empty() {
      return;
    }
    let mut app = App::new(&device, &queue, build(), SIZE, SCALE, || 0);
    app.busy = Some(
      [wgpu::BufferUsages::COPY_SRC, wgpu::BufferUsages::COPY_DST].map(|usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
          label: None,
          size: 16 << 20,
          usage,
          mapped_at_creation: false,
        })
      }),
    );
    let passes = if o.quick { QUICK_PASSES } else { PASSES };
    let mut frames: BTreeMap<String, [Vec<Duration>; 3]> = BTreeMap::new();
    for pass in 0..=passes {
      for action in &actions {
        actions::run(&mut app, action, |phase, _, app| {
          let cell = format!("{name} {phase}");
          // the first pass warms up
          if pass > 0 && wanted(&o.only, &cell) {
            let entry = frames.entry(cell).or_default();
            for (all, new) in entry.iter_mut().zip([&app.frame_times, &app.times, &app.prepare_times]) {
              all.extend(new);
            }
          }
        });
      }
    }
    for (cell, times) in frames {
      let points = times.into_iter().filter(|t| !t.is_empty()).flat_map(|mut t| {
        t.sort();
        [pct(&t, 50), pct(&t, 95), t[t.len() - 1]].map(ms)
      });
      cells.insert(cell, points.collect());
    }
  };
  if let Some((path, number)) = &o.file {
    let build = || {
      let import = oxnote_import_one::import_path(path.as_ref()).expect("import");
      let mut nb = import.notebook;
      let page = nb.pages().nth(number - 1).expect("page").clone();
      nb.entries.clear();
      MatrixPage::with_own(nb, import.assets, page, pages::paragraphs(3))
    };
    time("imported", &build);
    return cells;
  }
  for kind in KINDS {
    for large in [false, true] {
      let name = format!("{} {}", kind.name(), if large { "large" } else { "small" });
      if !o.quick || large {
        time(&name, &|| MatrixPage::build(kind, Amount::of(kind, large)));
      }
    }
  }
  cells
}
