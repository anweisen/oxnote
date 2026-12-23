//! Frame times of the page x action matrix (`tests/matrix/`), and the same for another build next to it.

use std::collections::BTreeMap;
use std::process::Command;

use super::*;
use driver::pages::{self, Amount, KINDS, MatrixPage};
use driver::{App, actions};

#[path = "../../tests/matrix/mod.rs"]
mod driver;

const SCALE: f32 = 1.25;
/// Passes over the actions of a page in one process.
const PASSES: usize = 3;
/// Processes per build, taking turns.
const ROUNDS: usize = 5;
const QUICK_ROUNDS: usize = 3;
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

/// Per cell: frame p50/p95/max and input-to-present p50/p95/max, in ms.
type Cells = BTreeMap<String, [f64; 6]>;
const NUMBERS: [&str; 6] = [
  "frame p50",
  "frame p95",
  "frame max",
  "input p50",
  "input p95",
  "input max",
];
const COMPARED: [usize; 4] = [0, 1, 3, 4];

/// `--matrix [--quick] [--against <binary>] [--page <.one or dir> <page number>] [part of a cell's name]...`
pub(super) fn run(args: impl Iterator<Item = String>) {
  let o = options(args);
  let Some(other) = &o.against else {
    let cells = measure(&o);
    for (name, v) in &cells {
      match o.raw {
        true => println!(
          "cell\t{name}\t{}\t{}\t{}\t{}\t{}\t{}",
          v[0], v[1], v[2], v[3], v[4], v[5]
        ),
        false => println!(
          "{name:44} frame {:6.3}/{:6.3}/{:6.3}  input {:6.3}/{:6.3}/{:6.3}",
          v[0], v[1], v[2], v[3], v[4], v[5]
        ),
      }
    }
    return;
  };
  let this = std::env::current_exe().expect("this binary");
  let this = this.to_str().expect("path");
  let rounds = if o.quick { QUICK_ROUNDS } else { ROUNDS };
  let (mut base, mut new) = turns(other, this, &o, &o.only, rounds);
  let suspects = slower(&base, &new);
  println!("{} cells, {} to look at again", new[0].len(), suspects.len());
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
    println!("SLOWER {name:44} {} {before:.3} -> {after:.3} ms", NUMBERS[*n]);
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
    let mut number = || parts.next().expect("number").parse().expect("number");
    (name, [number(), number(), number(), number(), number(), number()])
  });
  cells.collect()
}

/// Cells (with the number) whose fastest round is slower than every round of `base`, by more than [`FLOOR`]: the medians
/// before and after. The slowest frame of a run is noise, so it is only shown.
fn slower(base: &[Cells], new: &[Cells]) -> Vec<(String, usize, f64, f64)> {
  let mut out = Vec::new();
  for name in new[0].keys() {
    for n in COMPARED {
      let sorted = |runs: &[Cells]| {
        let mut v: Vec<f64> = runs.iter().filter_map(|r| r.get(name)).map(|c| c[n]).collect();
        v.sort_by(f64::total_cmp);
        v
      };
      let (b, a) = (sorted(base), sorted(new));
      // a cell the other build does not have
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
    let mut frames: BTreeMap<String, (Vec<Duration>, Vec<Duration>)> = BTreeMap::new();
    for pass in 0..=PASSES {
      for action in &actions {
        actions::run(&mut app, action, |phase, _, app| {
          let cell = format!("{name} {phase}");
          // the first pass warms up
          if pass > 0 && wanted(&o.only, &cell) {
            let entry = frames.entry(cell).or_default();
            entry.0.extend(&app.frame_times);
            entry.1.extend(&app.times);
          }
        });
      }
    }
    for (cell, (mut f, mut i)) in frames {
      f.sort();
      i.sort();
      let f_max = *f.last().expect("frames");
      let i_max = *i.last().expect("frames");
      cells.insert(
        cell,
        [pct(&f, 50), pct(&f, 95), f_max, pct(&i, 50), pct(&i, 95), i_max].map(ms),
      );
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
