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

/// What one build needs for a cell, in ms.
#[derive(Clone, Default)]
struct Cell {
  /// The frames of a run of the action, the longest first: each the middle one of all runs.
  frames: Vec<f64>,
  /// Of a run, the middle one of all: [`RUN`].
  run: [f64; RUN.len()],
  /// Of a frame, over all of them: [`FRAME`].
  frame: [f64; FRAME.len()],
}

type Cells = BTreeMap<String, Cell>;
/// Its longest frame and all of them, from the input to the picture; the longest an input took to show, with the page
/// prepared again where it takes that; and preparing alone, which is on a worker in the desktop and on the only thread
/// on the web (0: nothing was prepared).
const RUN: [&str; 4] = ["longest frame", "all frames", "until shown", "prepare"];
/// From the input to the picture, and drawing alone. A build that draws fewer frames has none of the light ones that
/// make these look good, so they are compared for the same number of frames only.
const FRAME: [&str; 4] = ["input p50", "input p95", "draw p50", "draw p95"];

/// A line of `--raw` for a cell: another one whenever its numbers mean something else.
const RAW: &str = "cell3";

/// The frames of an action, once.
struct Run {
  input: Vec<Duration>,
  draw: Vec<Duration>,
  answers: Vec<Duration>,
  prepares: Vec<Duration>,
}

fn cell(runs: &[Run]) -> Cell {
  let longest = |t: &[Duration]| t.iter().max().copied().unwrap_or_default();
  let middle = |of: &dyn Fn(&Run) -> Duration| {
    let mut v: Vec<_> = runs.iter().map(of).collect();
    v.sort();
    ms(v[v.len() / 2])
  };
  let point = |of: &dyn Fn(&Run) -> &Vec<Duration>, p| {
    let mut v: Vec<_> = runs.iter().flat_map(of).copied().collect();
    v.sort();
    ms(pct(&v, p))
  };
  Cell {
    frames: (0..runs[0].input.len())
      .map(|n| {
        middle(&|r| {
          let mut v = r.input.clone();
          v.sort_by(|a, b| b.cmp(a));
          v.get(n).copied().unwrap_or_default()
        })
      })
      .collect(),
    run: [
      middle(&|r| longest(&r.input)),
      middle(&|r| r.input.iter().sum()),
      middle(&|r| longest(&r.answers)),
      middle(&|r| r.prepares.iter().sum()),
    ],
    frame: [
      point(&|r| &r.input, 50),
      point(&|r| &r.input, 95),
      point(&|r| &r.draw, 50),
      point(&|r| &r.draw, 95),
    ],
  }
}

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
      let Cell { frames, run, frame } = v;
      if o.raw {
        let v: Vec<_> = run.iter().chain(frame).map(f64::to_string).collect();
        let frames: Vec<_> = frames.iter().map(f64::to_string).collect();
        println!("{RAW}\t{name}\t{}\t{}", frames.join(","), v.join("\t"));
        continue;
      }
      print!("{name:44} {:3} frames", frames.len());
      for (what, v) in RUN.iter().zip(run).chain(FRAME.iter().zip(frame)) {
        print!("  {what} {v:.3}");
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
    eprintln!(
      "nothing to compare for {:?} (a build from before {RAW} needs this one's examples/bench and tests/matrix)",
      o.only
    );
    std::process::exit(1);
  }
  let compared = both.len();
  let other_frames = both
    .iter()
    .filter(|n| base[0][**n].frames.len() != new[0][**n].frames.len());
  for name in other_frames {
    let (before, after) = (base[0][*name].frames.len(), new[0][*name].frames.len());
    println!("{name:44} {before} -> {after} frames: whole runs and as many of the longest frames are compared");
  }
  let suspects = slower(&base, &new);
  println!("{compared} cells compared, {} numbers to look at again", suspects.len());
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
  for (name, what, before, after) in &confirmed {
    println!("SLOWER {name:44} {what} {before:.3} -> {after:.3} ms");
  }
  println!("{} numbers got slower", confirmed.len());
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
  let cells = text.lines().filter_map(|l| l.strip_prefix(RAW)?.strip_prefix('\t'));
  let cells = cells.map(|l| {
    let mut parts = l.split('\t');
    let name = parts.next().expect("name").to_string();
    let frames = parts.next().expect("frames").split(',').filter(|n| !n.is_empty());
    let frames = frames.map(|n| n.parse().expect("number")).collect();
    let v: Vec<f64> = parts.map(|n| n.parse().expect("number")).collect();
    let (run, frame) = v.split_at(RUN.len());
    let cell = Cell {
      frames,
      run: run.try_into().expect("run"),
      frame: frame.try_into().expect("frame"),
    };
    (name, cell)
  });
  cells.collect()
}

/// Cells (with what of them) whose fastest round is slower than every round of `base`, by more than [`FLOOR`]: the
/// medians before and after.
fn slower(base: &[Cells], new: &[Cells]) -> Vec<(String, &'static str, f64, f64)> {
  let mut out = Vec::new();
  for name in new[0].keys() {
    let of = |runs: &[Cells]| runs.iter().filter_map(|r| r.get(name).cloned()).collect::<Vec<_>>();
    let (b, a) = (of(base), of(new));
    if b.is_empty() || a.is_empty() {
      continue;
    }
    let mut compare = |what: &'static str, value: &dyn Fn(&Cell) -> f64| {
      let sorted = |cells: &[Cell]| {
        let mut v: Vec<f64> = cells.iter().map(value).collect();
        v.sort_by(f64::total_cmp);
        v
      };
      let (b, a) = (sorted(&b), sorted(&a));
      let (before, after) = (b[b.len() / 2], a[a.len() / 2]);
      if a[0] > b[b.len() - 1] && after - before > FLOOR.0.max(before * FLOOR.1) {
        out.push((name.clone(), what, before, after));
      }
    };
    for (n, what) in RUN.into_iter().enumerate() {
      compare(what, &|c| c.run[n]);
    }
    let count = |c: &Cell| c.frames.len();
    let fewest = a.iter().chain(&b).map(count).min().unwrap_or_default();
    if a.iter().chain(&b).any(|c| count(c) != fewest) {
      // the light frames of one build have none to be compared with in the other
      compare("longest frames", &|c| c.frames[..fewest].iter().sum());
    } else {
      for (n, what) in FRAME.into_iter().enumerate() {
        compare(what, &|c| c.frame[n]);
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
    let mut runs: BTreeMap<String, Vec<Run>> = BTreeMap::new();
    for pass in 0..=passes {
      for action in &actions {
        actions::run(&mut app, action, |phase, _, app| {
          let cell = format!("{name} {phase}");
          // the first pass warms up
          if pass > 0 && wanted(&o.only, &cell) {
            runs.entry(cell).or_default().push(Run {
              input: app.times.clone(),
              draw: app.frame_times.clone(),
              answers: app.answer_times.clone(),
              prepares: app.prepare_times.clone(),
            });
          }
        });
      }
    }
    cells.extend(runs.into_iter().map(|(name, runs)| (name, cell(&runs))));
  };
  if let Some((path, number)) = &o.file {
    let build = || {
      let import = oxnote_import_one::import_path(path.as_ref()).expect("import");
      let mut nb = import.notebook;
      let page = nb.pages().nth(number - 1).expect("page").clone();
      nb.entries.clear();
      MatrixPage::with_own(nb, import.assets, page, pages::paragraphs(3), false)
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
