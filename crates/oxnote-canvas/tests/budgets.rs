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
  // cloning what is on screen and wgpu's own bookkeeping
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
  early: 0,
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
  instances: 30_000,
  draws: 60,
  ..NOTHING
};
/// A block changed: laid out alone and shown in the same frame. The page is not prepared, nor its ink sent.
const LAID: Work = Work {
  blocks: 1,
  ui_kib: 640,
  page_kib: 4,
  ..PAGE
};
/// As much ink as a frame may expand and send: the budget, to within a stroke.
const INK_FRAME: u64 = 4 * 1024 * 1024 + 16 * 1024;
/// A scan has a frame to itself.
const PICTURE: u64 = 12 * 1024 * 1024;
const TILES: u64 = 8 * 1024 * 1024;
/// Tiles sent in strips while the view moves.
const STRIPS: u64 = 1024 * 1024;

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
      strokes: 1,
      appends: 1,
      log_bytes: 700,
      added: 1,
      ui_kib: 512,
      ..LAID
    },
  ),
  ("stroke write", Work { frames: 30, ..NOTHING }),
  (
    "stroke lift",
    Work {
      frames: 1,
      strokes: 1,
      appends: 1,
      // with `"fit_to_curve":true`, 20 bytes (M18-8); real ink saves ~7 bytes in points (net +13)
      log_bytes: 545,
      added: 1,
      ui_kib: 384,
      ..PAGE
    },
  ),
  (
    "highlighter first",
    Work {
      frames: 3,
      patches: 2,
      patch_px: 1_000,
      strokes: 1,
      appends: 1,
      log_bytes: 700,
      added: 1,
      ui_kib: 512,
      ..LAID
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
      // with `"fit_to_curve":true`, 20 bytes (M18-8); real ink saves ~7 bytes in points (net +13)
      log_bytes: 545,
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
      ui_kib: 512,
      ..LAID
    },
  ),
  // however much is on the page, only the text box
  ("type click", Work { frames: 1, ..LAID }),
  (
    "type keys",
    Work {
      frames: 3,
      redraws: 3,
      blocks: 3,
      ..LAID
    },
  ),
  (
    "type commit",
    Work {
      frames: 1,
      appends: 1,
      log_bytes: 200,
      ui_kib: 896,
      ..LAID
    },
  ),
  ("type close", Work { frames: 1, ..LAID }),
  // the first text after ink was written
  ("type after ink", Work { frames: 1, ..LAID }),
  // 20 strokes at once: one write, one frame
  (
    "undo burst",
    Work {
      frames: 1,
      strokes: 20,
      appends: 1,
      log_bytes: 1_100,
      added: 1,
      ..LAID
    },
  ),
  (
    "redo burst",
    Work {
      frames: 1,
      strokes: 20,
      appends: 1,
      // 160 of them say whose strokes the ink layer that is made again goes on from (M12-6)
      log_bytes: 3_800,
      added: 1,
      ..LAID
    },
  ),
  // the page that puts them all at their places comes in a pause: one, however often that changes
  (
    "undo held over scattered strokes",
    Work {
      frames: 36,
      // the pause, then the page's ink again
      after: 12,
      redraws: 37,
      prepares: 1,
      strokes: 36,
      appends: 36,
      log_bytes: 9_800,
      ink_bytes: INK_FRAME,
      added: 36,
      ..LAID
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
    "deep zoom",
    Work {
      frames: 30,
      redraws: 30,
      ui_kib: 320,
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
      // the ink that is not in view follows, a frame's budget at a time
      after: 7,
      redraws: 2,
      prepares: 1,
      ink_bytes: INK_FRAME,
      pdf_bytes: TILES,
      jobs: 4,
      ui_kib: 5 * 1024,
      // pictures' placeholders, not ink
      page_kib: 256,
      ..PAGE
    },
  ),
];

/// How much more than on the small page a phase may cost on the large one. The counts that are left out may not differ.
const GROWTH: Work = Work {
  // ids get longer with the log
  log_bytes: 32,
  // the text of the long box is copied when it is edited
  ui_kib: 512,
  ..NONE
};

/// The budget of a phase on pages of `kind`: what the page has nothing of costs nothing.
fn budget(kind: Kind, phase: &str) -> Work {
  let found = BUDGETS.iter().find(|b| b.0 == phase);
  let mut b = found.unwrap_or_else(|| panic!("no budget for {phase}")).1;
  let prepared = b.prepares > 0;
  if matches!(kind, Kind::Pdf | Kind::Pictures) {
    // a header and the few strokes of the user
    b.ink_bytes = if prepared { 48 * 1024 } else { 0 };
    b.instances = b.instances.min(match phase {
      // the page draws the moved strokes, in their place
      "drag ink drop" => 1_400,
      _ => 800,
    });
    // each of eight places parts the ink into two draws
    b.draws = b.draws.min(if phase.starts_with("undo held") { 20 } else { 5 });
    // placeholders of pages and pictures
    let (page, ui) = match kind {
      Kind::Pdf => (256, if prepared { 900 } else { 450 }),
      _ => (80, 300),
    };
    b.page_kib = b.page_kib.min(page);
    b.ui_kib = b.ui_kib.min(ui);
  }
  if matches!(kind, Kind::Ink | Kind::Written | Kind::Pictures) {
    b.pdf_bytes = 0;
  }
  if matches!(kind, Kind::Ink | Kind::Written | Kind::Pdf) {
    // the user's one small picture
    b.image_bytes = b.image_bytes.min(1024 * 1024);
  }
  b
}

/// Cells that may grow, and why.
fn growth(kind: Kind, phase: &str) -> Work {
  let mut g = GROWTH;
  let budget = budget(kind, phase);
  if phase == "type commit" {
    // and read and written
    g.ui_kib = 768;
  }
  if budget.prepares > 0 {
    // placeholders of the whole page, and about 1 KiB per block for the list of them
    g.page_kib = budget.page_kib;
    g.ui_kib = 896;
  }
  if matches!(kind, Kind::Ink | Kind::Written | Kind::Mixed) {
    // A small page keeps all of its ink on the GPU, a large one the tiles in view (`ink_tiles.rs`): it loads some as it
    // moves, within the budget of a frame. Written in another order, its runs of strokes reach farther over the view
    // (measured 5,106).
    g.instances = 5_400;
    g.draws = 45;
    g.ink_bytes = budget.ink_bytes;
    if budget.ink_bytes == INK_FRAME {
      g.ui_kib = budget.ui_kib;
    }
    if phase == "switch" || phase.starts_with("undo held") {
      g.after = 5;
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

/// One adapter for all tests, but a device for each page: what a thread submits takes along what others wrote to the
/// queue and cleans up after them, which counted as its own allocations when the machine was busy.
fn gpu() -> Option<&'static wgpu::Adapter> {
  static GPU: OnceLock<Option<wgpu::Adapter>> = OnceLock::new();
  let gpu = GPU.get_or_init(|| {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
      backends: wgpu::Backends::VULKAN,
      ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    adapters.into_iter().find(|a| a.get_info().driver == "llvmpipe")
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

fn measure(adapter: &wgpu::Adapter, kind: Kind, large: bool) -> Phases {
  let device = adapter.request_device(&wgpu::DeviceDescriptor::default());
  let (device, queue) = &pollster::block_on(device).expect("device");
  let mut amount = Amount::of(kind, large);
  // more only takes longer: from here on not all ink of a page stays on the GPU (with 70 it still does)
  amount.ink_bands = amount.ink_bands.min(90);
  amount.written_lines = amount.written_lines.min(180);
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
  let Some(adapter) = gpu() else { return };
  let (small, large) = std::thread::scope(|s| {
    let small = s.spawn(|| measure(adapter, kind, false));
    let large = measure(adapter, kind, true);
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
fn a_page_written_here() {
  check(Kind::Written);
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
