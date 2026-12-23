//! Work budgets: what each action may cost on each kind of page (`matrix/`), counted instead of timed, so that they
//! hold on any machine. Every phase of every action has a budget for the large page, and may cost it hardly more than the
//! small one. `cargo test -p oxnote-canvas --test budgets -- --nocapture` prints the whole matrix (small > large).
//!
//! A cell over its budget got slower for the user. Find the cause before touching the number: a budget only goes up with
//! the reason next to it.
//!
//! Like the golden tests they need Mesa's llvmpipe, and skip without it unless `OXNOTE_REQUIRE_GPU=1`.

mod matrix;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fmt::Write;
use std::sync::OnceLock;

use matrix::pages::{Amount, Kind, MatrixPage};
use matrix::{App, Work, actions};

const NOTHING: Work = Work {
  // cloning what is on screen and wgpu's own bookkeeping, also of the pages tested at the same time
  ui_kib: 128,
  ..NONE
};
const NONE: Work = Work {
  frames: 0,
  after: 0,
  redraws: 0,
  patches: 0,
  patch_px: 0,
  instances: 0,
  draws: 0,
  ink_bytes: 0,
  image_bytes: 0,
  pdf_bytes: 0,
  added: 0,
  jobs: 0,
  prepares: 0,
  strokes: 0,
  blocks: 0,
  appends: 0,
  log_bytes: 0,
  ui_kib: 0,
  page_kib: 0,
};

/// A frame that draws the page: what is in view at 100 %.
const PAGE: Work = Work {
  redraws: 1,
  instances: 38_000,
  draws: 50,
  ..NOTHING
};
/// The page prepared again because a block changed, shown one frame later. Nothing of the ink is sent again.
const RELAID: Work = Work {
  after: 1,
  prepares: 1,
  blocks: 1,
  ui_kib: 640,
  ..PAGE
};
/// As much ink as a frame may expand and send: the budget, to within a stroke.
const INK_FRAME: u64 = 4 * 1024 * 1024 + 16 * 1024;
/// A scan has a frame to itself.
const PICTURE: u64 = 12 * 1024 * 1024;
const TILES: u64 = 8 * 1024 * 1024;
/// Tiles sent in strips while the view moves.
const STRIPS: u64 = 1024 * 1024;
/// Over budget (M19-9): the thread that draws sends all coarse ink of a page whose ink changed since it was prepared.
const ALL_INK_KIB: u64 = 25 * 1024;

/// The most a phase may cost on any page.
const BUDGETS: &[(&str, Work)] = &[
  // the tip is drawn over the page as it is
  ("hover pen", Work { frames: 30, ..NOTHING }),
  ("hover pencil", Work { frames: 30, ..NOTHING }),
  ("hover highlighter", Work { frames: 30, ..NOTHING }),
  ("hover eraser", Work { frames: 30, ..NOTHING }),
  ("hover lasso", Work { frames: 30, ..NOTHING }),
  // the first stroke on a page starts a block of its own
  (
    "stroke first",
    Work {
      frames: 3,
      redraws: 2,
      strokes: 1,
      appends: 1,
      log_bytes: 700,
      added: 1,
      ink_bytes: 64 * 1024,
      ui_kib: 1024,
      page_kib: ALL_INK_KIB,
      ..RELAID
    },
  ),
  ("stroke write", Work { frames: 30, ..NOTHING }),
  (
    "stroke lift",
    Work {
      frames: 1,
      strokes: 1,
      appends: 1,
      log_bytes: 520,
      added: 1,
      ui_kib: 384,
      ..PAGE
    },
  ),
  (
    "highlighter first",
    Work {
      frames: 3,
      redraws: 2,
      patches: 2,
      patch_px: 1_000,
      strokes: 1,
      appends: 1,
      log_bytes: 700,
      added: 1,
      ui_kib: 1024,
      // all highlighter ink of the page
      page_kib: 4 * 1024,
      ..RELAID
    },
  ),
  // only the surroundings of the new ink are drawn again
  (
    "highlighter write",
    Work {
      frames: 30,
      patches: 30,
      patch_px: 1_000,
      ui_kib: 320,
      ..NOTHING
    },
  ),
  (
    "highlighter lift",
    Work {
      frames: 1,
      strokes: 1,
      appends: 1,
      log_bytes: 520,
      added: 1,
      ui_kib: 384,
      ..PAGE
    },
  ),
  // a frame that erases something draws the page once
  (
    "erase",
    Work {
      frames: 32,
      redraws: 7,
      strokes: 7,
      appends: 7,
      log_bytes: 1_200,
      ui_kib: 512,
      ..PAGE
    },
  ),
  ("lasso draw", Work { frames: 33, ..NOTHING }),
  ("lasso close", Work { frames: 1, ..NOTHING }),
  // picking up draws only what lay below the selection, moving it nothing
  (
    "drag ink pick up",
    Work {
      frames: 2,
      patches: 1,
      patch_px: 20_000,
      ui_kib: 384,
      ..NOTHING
    },
  ),
  ("drag ink move", Work { frames: 28, ..NOTHING }),
  (
    "drag ink drop",
    Work {
      frames: 1,
      strokes: 20,
      appends: 1,
      log_bytes: 4_600,
      added: 1,
      ui_kib: 512,
      ..PAGE
    },
  ),
  (
    "drag highlighter pick up",
    Work {
      frames: 2,
      patches: 1,
      patch_px: 10_000,
      ui_kib: 384,
      ..NOTHING
    },
  ),
  ("drag highlighter move", Work { frames: 28, ..NOTHING }),
  (
    "drag highlighter drop",
    Work {
      frames: 1,
      strokes: 6,
      appends: 1,
      log_bytes: 1_600,
      added: 1,
      ui_kib: 512,
      ..PAGE
    },
  ),
  ("drag picture pick up", Work { frames: 2, ..NOTHING }),
  ("drag picture move", Work { frames: 28, ..NOTHING }),
  (
    "drag picture drop",
    Work {
      frames: 1,
      appends: 1,
      log_bytes: 160,
      // Over budget (M19-9): moving a picture moves its placeholder in the shared shape buffer, resending all coarse ink
      page_kib: ALL_INK_KIB,
      ..RELAID
    },
  ),
  ("type click", Work { frames: 1, ..RELAID }),
  // Over budget (M19-9): each key prepares the whole page
  (
    "type keys",
    Work {
      frames: 3,
      redraws: 3,
      prepares: 3,
      blocks: 3,
      ..RELAID
    },
  ),
  (
    "type commit",
    Work {
      frames: 1,
      appends: 1,
      log_bytes: 200,
      ui_kib: 768,
      ..RELAID
    },
  ),
  ("type close", Work { frames: 1, ..RELAID }),
  // the first text after ink was written
  (
    "type after ink",
    Work {
      frames: 1,
      ink_bytes: 64 * 1024,
      page_kib: ALL_INK_KIB,
      ..RELAID
    },
  ),
  // 20 strokes at once: one write, one frame
  (
    "undo burst",
    Work {
      frames: 1,
      redraws: 2,
      strokes: 20,
      appends: 1,
      log_bytes: 1_100,
      added: 1,
      ink_bytes: 64 * 1024,
      page_kib: ALL_INK_KIB,
      ..RELAID
    },
  ),
  (
    "redo burst",
    Work {
      frames: 1,
      redraws: 2,
      strokes: 20,
      appends: 1,
      log_bytes: 3_700,
      added: 1,
      ink_bytes: 64 * 1024,
      ui_kib: 896,
      page_kib: ALL_INK_KIB,
      ..RELAID
    },
  ),
  // the glide after the last notch ends
  (
    "wheel",
    Work {
      frames: 20,
      after: 10,
      redraws: 30,
      ink_bytes: INK_FRAME,
      image_bytes: PICTURE,
      pdf_bytes: STRIPS,
      jobs: 14,
      ui_kib: 5 * 1024,
      ..PAGE
    },
  ),
  (
    "pan",
    Work {
      frames: 30,
      redraws: 30,
      ui_kib: 320,
      ..PAGE
    },
  ),
  (
    "fling",
    Work {
      frames: 115,
      redraws: 115,
      image_bytes: PICTURE,
      pdf_bytes: STRIPS,
      jobs: 4,
      ui_kib: 384,
      ..PAGE
    },
  ),
  // tiles of the next scale come after the zoom, not during it
  (
    "zoom in",
    Work {
      frames: 30,
      after: 10,
      redraws: 32,
      ink_bytes: INK_FRAME,
      image_bytes: PICTURE,
      pdf_bytes: TILES,
      jobs: 14,
      ui_kib: 5 * 1024,
      ..PAGE
    },
  ),
  // to 23 %: 19 times as much page in view, at a coarser level
  (
    "zoom out",
    Work {
      frames: 30,
      redraws: 30,
      instances: 72_000,
      ink_bytes: INK_FRAME,
      pdf_bytes: STRIPS,
      jobs: 8,
      ui_kib: 3 * 1024,
      ..PAGE
    },
  ),
  (
    "jump",
    Work {
      frames: 1,
      // PDF tiles come in strips, and the page is drawn once they are all there
      after: 13,
      redraws: 4,
      ink_bytes: INK_FRAME,
      image_bytes: PICTURE,
      pdf_bytes: TILES,
      jobs: 10,
      ui_kib: 5 * 1024,
      ..PAGE
    },
  ),
  (
    "switch",
    Work {
      frames: 1,
      after: 4,
      redraws: 2,
      blocks: 0,
      ink_bytes: INK_FRAME,
      pdf_bytes: TILES,
      jobs: 4,
      ui_kib: 5 * 1024,
      page_kib: ALL_INK_KIB,
      ..RELAID
    },
  ),
];

/// How much more than on the small page a phase may cost on the large one. The counts that are left out may not differ.
const GROWTH: Work = Work {
  // ids get longer with the log
  log_bytes: 32,
  // about 1 KiB per block for the list of blocks a prepared page is made from: 0.1 ms for 1,000
  ui_kib: 896,
  ..NONE
};

/// The budget of a phase on pages of `kind`: what the page has nothing of costs nothing.
fn budget(kind: Kind, phase: &str) -> Work {
  let found = BUDGETS.iter().find(|b| b.0 == phase);
  let mut b = found.unwrap_or_else(|| panic!("no budget for {phase}")).1;
  let relaid = b.prepares > 0;
  if matches!(kind, Kind::Pdf | Kind::Pictures) {
    // a header and the few strokes of the user
    b.ink_bytes = 0;
    b.instances = b.instances.min(800);
    b.draws = b.draws.min(5);
    // placeholders of pages and pictures
    let (page, ui) = match kind {
      Kind::Pdf => (800, if relaid { 900 } else { 450 }),
      _ => (300, 300),
    };
    b.page_kib = b.page_kib.min(page);
    b.ui_kib = b.ui_kib.min(ui);
  }
  if matches!(kind, Kind::Ink | Kind::Pictures) {
    b.pdf_bytes = 0;
  }
  if matches!(kind, Kind::Ink | Kind::Pdf) {
    // the user's one small picture
    b.image_bytes = b.image_bytes.min(1024 * 1024);
  }
  b
}

/// Cells that may grow, and why.
fn growth(kind: Kind, phase: &str) -> Work {
  let mut g = GROWTH;
  let budget = budget(kind, phase);
  // placeholders and coarse ink of the whole page, where any may be sent (M19-9)
  g.page_kib = budget.page_kib;
  if matches!(kind, Kind::Ink | Kind::Mixed) {
    // A small page keeps all of its ink on the GPU, a large one the tiles in view (`ink_tiles.rs`): it draws whole tiles
    // and loads some as it moves, within the budget of a frame.
    g.instances = 12_000;
    g.draws = 45;
    g.ink_bytes = budget.ink_bytes;
    if budget.ink_bytes == INK_FRAME {
      g.ui_kib = budget.ui_kib;
    }
    if phase == "jump" {
      // a second frame for tiles over the 4 MiB of the first
      g.after = 1;
      g.redraws = 1;
    }
  }
  if kind == Kind::Pictures {
    g.ui_kib = 192;
  }
  g
}

struct Counting;

thread_local!(static ALLOCATED: Cell<u64> = const { Cell::new(0) });

fn count(bytes: usize) {
  // not while the thread ends
  let _ = ALLOCATED.try_with(|a| a.set(a.get() + bytes as u64));
}

#[allow(unsafe_code, reason = "passes every call on to the system allocator")]
unsafe impl GlobalAlloc for Counting {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    count(layout.size());
    unsafe { System.alloc(layout) }
  }

  unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
    unsafe { System.dealloc(ptr, layout) }
  }

  unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
    count(size.saturating_sub(layout.size()));
    unsafe { System.realloc(ptr, layout, size) }
  }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// One device for all tests, as in `golden.rs`.
fn gpu() -> Option<&'static (wgpu::Device, wgpu::Queue)> {
  static GPU: OnceLock<Option<(wgpu::Device, wgpu::Queue)>> = OnceLock::new();
  let gpu = GPU.get_or_init(|| {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
      backends: wgpu::Backends::VULKAN,
      ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    let adapter = adapters.into_iter().find(|a| a.get_info().driver == "llvmpipe")?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
  });
  let required = std::env::var("OXNOTE_REQUIRE_GPU").is_ok_and(|v| v == "1");
  assert!(
    gpu.is_some() || !required,
    "OXNOTE_REQUIRE_GPU=1 but no llvmpipe device"
  );
  if gpu.is_none() {
    eprintln!("skipping budgets: no llvmpipe adapter");
  }
  gpu.as_ref()
}

type Phases = Vec<(String, Work)>;

fn measure(device: &wgpu::Device, queue: &wgpu::Queue, kind: Kind, large: bool) -> Phases {
  let mut amount = Amount::of(kind, large);
  // more only takes longer: from here on not all ink of a page stays on the GPU (with 70 it still does)
  amount.ink_bands = amount.ink_bands.min(90);
  let page = MatrixPage::build(kind, amount);
  let mut app = App::new(device, queue, page, (640, 400), 1.0, || ALLOCATED.with(Cell::get));
  let mut phases = Vec::new();
  for action in actions::ACTIONS {
    let known = actions::phases(action);
    let first = phases.len();
    actions::run(&mut app, action, |name, work, _| phases.push((name.to_string(), work)));
    let ran: Vec<_> = phases[first..].iter().map(|p| p.0.clone()).collect();
    assert_eq!(ran, known, "phases of {action}");
  }
  phases
}

fn check(kind: Kind) {
  let Some((device, queue)) = gpu() else { return };
  let (small, large) = std::thread::scope(|s| {
    let small = s.spawn(|| measure(device, queue, kind, false));
    let large = measure(device, queue, kind, true);
    (small.join().expect("small page"), large)
  });
  let (mut over, mut table) = (String::new(), format!("{} (small > large)\n", kind.name()));
  for ((phase, s), (_, l)) in small.iter().zip(&large) {
    let budget = budget(kind, phase).values();
    let growth = growth(kind, phase).values();
    let _ = write!(table, "  {phase:26}");
    for (i, name) in Work::NAMES.iter().enumerate() {
      let (s, l) = (s.values()[i], l.values()[i]);
      let _ = match (s, l) {
        (0, 0) => Ok(()),
        _ if s == l => write!(table, " {name} {l}"),
        _ => write!(table, " {name} {s} > {l}"),
      };
      let most = s.max(l);
      if most > budget[i] {
        let _ = writeln!(over, "  {} {phase}: {name} {most}, budget {}", kind.name(), budget[i]);
      }
      if l > s + growth[i] {
        let _ = writeln!(
          over,
          "  {} {phase}: {name} grows with the page, {s} > {l}, by {} at most",
          kind.name(),
          growth[i]
        );
      }
    }
    table.push('\n');
  }
  println!("{table}");
  assert!(over.is_empty(), "over budget:\n{over}");
}

#[test]
fn a_page_of_ink() {
  check(Kind::Ink);
}

#[test]
fn a_long_pdf() {
  check(Kind::Pdf);
}

#[test]
fn a_page_of_pictures() {
  check(Kind::Pictures);
}

#[test]
fn ink_pdf_pictures_and_a_long_text() {
  check(Kind::Mixed);
}
