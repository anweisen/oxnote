//! Scrolls and zooms over 600 PDF pages with the real tile cache and queue and a simulated renderer: how much of the
//! view shows sharp tiles, readable ones or nothing. Virtual time, no GPU. Costs as measured (`oxnote-pdf` example
//! `tile_bench`) on a fast desktop: the more workers, the longer each takes.

use std::collections::HashSet;

use oxnote_canvas::pdf::{
  Arrived, MAX_WAITING_BYTES, PdfFrame, PdfSlot, PdfTileKey, TileCache, Upload, UploadLimits, bucket_for, budget_for,
};
use oxnote_canvas::schedule::{Motion, Speed, WorkQueue};
use oxnote_canvas::stage::Pixels;
use oxnote_canvas::{DEFAULT_UPLOAD_BUDGET, PdfTileRequest, View};
use oxnote_core::{AssetId, Point, Rect, Size};

const PAGE: Size = Size {
  width: 595.0,
  height: 842.0,
};
const PITCH: f32 = 850.0;
const FRAME_MS: f64 = 1000.0 / 60.0;

#[derive(Clone, Copy)]
struct Machine {
  name: &'static str,
  /// As the desktop app has them on it.
  workers: usize,
  slower: f64,
}

const FAST: Machine = Machine {
  name: "desktop, 16 threads",
  workers: 6,
  slower: 1.0,
};
const LAPTOP: Machine = Machine {
  name: "laptop, 8 threads",
  workers: 4,
  slower: 2.0,
};
const WEAK: Machine = Machine {
  name: "weak laptop, 4 threads",
  workers: 2,
  slower: 3.0,
};

/// Milliseconds per tile and per million pixels. A page at 4 px/pt takes 99 and 53 ms, at 2.8 px/pt 49 and 26 ms;
/// measured were 99 and 53 ms, 51 and 21 ms.
#[derive(Clone, Copy)]
struct Pdf(&'static str, f64, f64);

const HEAVY: Pdf = Pdf("heavy", 2.5, 8.6);
const LIGHT: Pdf = Pdf("light", 1.0, 5.1);

/// Each worker beyond the first slows all of them down by this much: 6 workers do the work of 4.
const CROWDING: f64 = 0.1;

#[derive(Clone, Copy)]
struct Screen {
  size: (u32, u32),
  scale: f32,
  /// Width of a page in window widths.
  zoom: f32,
}

const WINDOW: Screen = Screen {
  size: (1500, 900),
  scale: 1.25,
  zoom: 1.0,
};
/// 2560 x 1440 at 200 %, also just above a tile scale.
const DENSE: Screen = Screen {
  size: (2560, 1440),
  scale: 2.0,
  zoom: 1.0,
};
/// A 5K display at 200 %, at a zoom that just needs the next tile scale.
const HUGE: Screen = Screen {
  size: (5120, 2880),
  scale: 2.0,
  zoom: 0.5,
};

struct Sim {
  machine: Machine,
  pdf: Pdf,
  slots: Vec<PdfSlot>,
  cache: TileCache<()>,
  queue: WorkQueue<PdfTileKey, PdfTileRequest>,
  /// When each worker is free, and what it renders.
  workers: Vec<(f64, Option<PdfTileRequest>)>,
  now: f64,
  view: View,
  /// The view of the frame before.
  drawn: Option<View>,
  /// The speed is read from the frames, as with a wheel or touchpad.
  speed: Speed,
  /// Tiles started although their page had left the view, more than two pages behind.
  outdated: usize,
  most_waiting: usize,
  uploaded_per_frame: u64,
  most_held: u64,
}

impl Sim {
  fn new(machine: Machine, pdf: Pdf, screen: Screen) -> Self {
    let asset = AssetId::new();
    let slots = (0..600)
      .map(|index| PdfSlot {
        rect: Rect::new(0.0, index as f32 * PITCH, PAGE.width, PAGE.height),
        asset,
        index,
        pdf_size: PAGE,
        highlighter_below: 0,
      })
      .collect();
    let mut view = View::new(screen.size, screen.scale);
    view.zoom = screen.zoom * screen.size.0 as f32 / PAGE.width / view.px_per_pt();
    let mut cache = TileCache::default();
    cache.budget = budget_for(screen.size);
    Self {
      pdf,
      workers: vec![(0.0, None); machine.workers],
      machine,
      slots,
      cache,
      queue: WorkQueue::default(),
      now: 0.0,
      view,
      speed: Speed::default(),
      outdated: 0,
      most_waiting: 0,
      drawn: None,
      uploaded_per_frame: 0,
      most_held: 0,
    }
  }

  /// Interpreting the page, then filling its pixels.
  fn render_ms(&self, r: &PdfTileRequest) -> f64 {
    let pixels = f64::from(r.size_px.0) * f64::from(r.size_px.1);
    let others = self.workers.iter().filter(|w| w.1.is_some()).count();
    self.machine.slower * (self.pdf.1 + self.pdf.2 * pixels / 1e6) * (1.0 + CROWDING * others as f64)
  }

  /// The workers' time up to `until`: each takes the next request as soon as it is free.
  fn work(&mut self, until: f64) {
    loop {
      let (at, i) = self
        .workers
        .iter()
        .enumerate()
        .map(|(i, w)| (w.0, i))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap();
      if at > until {
        return;
      }
      if let Some(r) = self.workers[i].1.take() {
        self.queue.done(&r.key);
        let rgba = vec![0; (r.size_px.0 * r.size_px.1 * 4) as usize];
        self.cache.arrive(Arrived::new(r.key, r.size_px, Pixels::Rgba(rgba)));
      }
      self.most_held = self.most_held.max(self.cache.upload_bytes_waiting());
      let full = self.cache.upload_bytes_waiting() >= MAX_WAITING_BYTES;
      match (!full).then(|| self.queue.pop()).flatten() {
        Some((_, r)) => {
          let passed = self.view.visible().origin.y - self.slots[r.index as usize].rect.bottom();
          self.outdated += usize::from(passed > 2.0 * PITCH);
          self.workers[i] = (at + self.render_ms(&r), Some(r));
        }
        None => self.workers[i] = (until + 1e-6, None),
      }
    }
  }

  fn frame(&mut self) -> PdfFrame {
    self.work(self.now);
    let motion = self.speed.next(&self.view, Point::ZERO);
    let k = self.view.px_per_pt();
    // as in the canvas for tiles the workers put into GPU memory
    let moved = self.drawn.replace(self.view).is_some_and(|v| v != self.view);
    let behind = self.cache.upload_bytes_waiting() >= MAX_WAITING_BYTES;
    let near = DEFAULT_UPLOAD_BUDGET / if behind { 1 } else { 2 };
    let in_view = if moved { near } else { u64::MAX };
    let limits = UploadLimits {
      bare: in_view,
      in_view,
      near,
    };
    let uploads = self.cache.take_uploads(&self.slots, k, &motion, limits);
    let bytes: u64 = uploads.iter().map(Upload::bytes).sum();
    if moved {
      self.uploaded_per_frame = self.uploaded_per_frame.max(bytes);
    }
    for u in uploads {
      if u.completes() {
        let (w, h) = u.tile.size;
        self.cache.insert(u.tile.key, (), u64::from(w * h * 4));
      } else {
        self.cache.uploaded_part(u);
      }
    }
    let frame = self.cache.frame(&self.slots, k, &motion);
    self
      .queue
      .replace(self.cache.take_requests().into_iter().map(|r| (r.key, r)));
    self.most_waiting = self.most_waiting.max(self.queue.waiting());
    self.cache.evict();
    self.now += FRAME_MS;
    frame
  }

  /// Pixels per point drawn at page point `p`, 0 for nothing; `None` off the pages.
  fn shown(&self, frame: &PdfFrame, p: Point) -> Option<f32> {
    let i = (p.y / PITCH).floor();
    let inside = |r: &Rect| p.x >= r.origin.x && p.x < r.right() && p.y >= r.origin.y && p.y < r.bottom();
    let slot = self.slots.get(i as usize).filter(|s| i >= 0.0 && inside(&s.rect))?;
    let top = frame.draws[slot.index as usize].iter().rev().find(|(r, _)| inside(r));
    Some(top.map_or(0.0, |(_, key)| key.scale()))
  }

  fn samples(&self) -> Vec<Point> {
    let v = self.view.visible();
    let at = |i: usize, n: usize, start: f32, extent: f32| start + extent * (i as f32 + 0.5) / n as f32;
    (0..24 * 16)
      .map(|i| {
        Point::new(
          at(i % 16, 16, v.origin.x, v.size.width),
          at(i / 16, 24, v.origin.y, v.size.height),
        )
      })
      .collect()
  }
}

/// Percent of the view over a scroll at `pages_per_s`: nothing, readable, sharp. It starts at rest with everything
/// loaded and speeds up within a quarter of a second.
fn scroll(machine: Machine, pdf: Pdf, screen: Screen, pages_per_s: f32) -> ([f64; 3], Sim) {
  let mut sim = Sim::new(machine, pdf, screen);
  for _ in 0..120 {
    sim.frame();
  }
  let start = sim.now;
  let mut counts = [0u32; 3];
  while sim.now < start + 8_000.0 && sim.view.origin.y < 590.0 * PITCH {
    let ramp = ((sim.now - start) / 250.0).min(1.0) as f32;
    sim.view.origin.y += ramp * pages_per_s * PITCH * FRAME_MS as f32 / 1000.0;
    let frame = sim.frame();
    for p in sim.samples() {
      match sim.shown(&frame, p) {
        Some(k) if k >= sim.view.px_per_pt().min(8.0) => counts[2] += 1,
        Some(k) if k >= 1.0 => counts[1] += 1,
        Some(_) => counts[0] += 1,
        None => {}
      }
    }
  }
  let all = f64::from(counts.iter().sum::<u32>());
  (counts.map(|c| f64::from(c) / all * 100.0), sim)
}

#[test]
fn pages_are_ready_before_they_are_scrolled_into_view() {
  let bounds = [
    (LAPTOP, LIGHT, WINDOW, 2.0, 0.1, 99.0),
    (LAPTOP, LIGHT, WINDOW, 6.0, 0.1, 99.0),
    (LAPTOP, HEAVY, WINDOW, 2.0, 0.1, 99.0),
    (LAPTOP, HEAVY, WINDOW, 6.0, 0.1, 95.0),
    (LAPTOP, HEAVY, WINDOW, 20.0, 1.0, 0.0),
    (FAST, HEAVY, WINDOW, 6.0, 0.1, 99.0),
    (WEAK, HEAVY, WINDOW, 2.0, 0.1, 99.0),
    (WEAK, HEAVY, WINDOW, 6.0, 0.5, 50.0),
    (LAPTOP, HEAVY, DENSE, 2.0, 0.1, 95.0),
    (FAST, HEAVY, HUGE, 1.0, 0.1, 95.0),
    (LAPTOP, HEAVY, HUGE, 1.0, 0.1, 95.0),
  ];
  let mut failed = Vec::new();
  for (machine, pdf, screen, speed, nothing, sharp) in bounds {
    let (share, sim) = scroll(machine, pdf, screen, speed);
    let case = format!(
      "{}, {} PDF, {} px wide, {speed} pages/s: nothing {:.2} %, readable {:.2} %, sharp {:.2} %; at most {} waiting, \
       {} MiB of {}, {} MiB held",
      machine.name,
      pdf.0,
      screen.size.0,
      share[0],
      share[1],
      share[2],
      sim.most_waiting,
      sim.cache.bytes() >> 20,
      sim.cache.budget >> 20,
      sim.most_held >> 20
    );
    println!("{case}");
    if share[0] > nothing || share[2] < sharp {
      failed.push(case);
    }
    assert_eq!(sim.outdated, 0, "pages passed long ago are not rendered");
    assert!(sim.most_waiting < 100, "{}", sim.most_waiting);
    let tile = 4 * 1024 * 1024;
    assert!(sim.uploaded_per_frame <= DEFAULT_UPLOAD_BUDGET);
    assert!(sim.most_held <= MAX_WAITING_BYTES + machine.workers as u64 * tile);
  }
  assert!(failed.is_empty(), "{failed:#?}");
}

/// A view that alone needs more than the budget keeps its tiles from frame to frame and still has its next pages.
#[test]
fn a_huge_view_settles_and_keeps_its_next_pages() {
  let mut sim = Sim::new(FAST, HEAVY, HUGE);
  sim.view.origin.y = 100.0 * PITCH;
  for _ in 0..400 {
    sim.frame();
  }
  let settled = sim.frame();
  assert!(
    sim
      .samples()
      .iter()
      .filter_map(|p| sim.shown(&settled, *p))
      .all(|k| k >= 8.0)
  );
  assert_eq!(
    sim.queue.waiting() + sim.queue.active(),
    0,
    "nothing is loaded again and again"
  );
  assert_eq!(sim.frame(), settled);
  let below = Rect::new(0.0, 102.0 * PITCH, 1.0, 1.0);
  let motion = Motion::new(below, Point::ZERO);
  let ahead = sim.cache.frame(&sim.slots, sim.view.px_per_pt(), &motion);
  assert!(!ahead.draws[102].is_empty(), "the next page can be read at once");
}

/// A jump leaves nothing to do for the pages it left.
#[test]
fn a_jump_drops_what_waited() {
  let slow = Machine {
    workers: 1,
    slower: 50.0,
    ..WEAK
  };
  let mut sim = Sim::new(slow, LIGHT, WINDOW);
  sim.frame();
  assert!(sim.queue.waiting() > 0);
  sim.view.origin.y = 300.0 * PITCH;
  sim.frame();
  let mut pages = HashSet::new();
  while let Some((_, r)) = sim.queue.pop() {
    pages.insert(r.index);
  }
  assert!(pages.iter().all(|p| (290..320).contains(p)), "{pages:?}");
}

/// While zooming, no place gets less sharp than it was, unless it is as sharp as the zoom needs.
#[test]
fn zooming_never_lowers_the_sharpness_shown() {
  let slow = Machine { slower: 10.0, ..WEAK };
  for (screen, budget) in [(WINDOW, None), (WINDOW, Some(8 << 20)), (DENSE, None), (HUGE, None)] {
    let mut sim = Sim::new(slow, HEAVY, screen);
    sim.cache.budget = budget.unwrap_or(sim.cache.budget);
    sim.view.origin.y = 100.0 * PITCH;
    for _ in 0..1500 {
      sim.frame();
    }
    let mut before = sim.frame();
    let settled = sim
      .samples()
      .iter()
      .filter_map(|p| sim.shown(&before, *p))
      .fold(f32::MAX, f32::min);
    assert!(settled >= sim.view.px_per_pt().min(8.0), "sharp at rest: {settled}");
    // in, out beyond where it began, and in again
    for step in 0..360 {
      let factor = if (90..270).contains(&step) { 1.0 / 1.02 } else { 1.02 };
      sim.view.zoom_at(factor, Point::new(600.0, 400.0));
      let after = sim.frame();
      let want = sim.view.px_per_pt().min(2f32.powi(bucket_for(sim.view.px_per_pt())));
      for p in sim.samples() {
        let (Some(old), Some(new)) = (sim.shown(&before, p), sim.shown(&after, p)) else {
          continue;
        };
        assert!(
          new >= old.min(want),
          "step {step}: {old} -> {new} px/pt at {p:?}, {want} wanted"
        );
      }
      before = after;
    }
  }
}
