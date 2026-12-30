//! A page x action matrix without a window: the editor, the canvas and the navigator put together as the hosts do it
//! (`oxnote-desktop/src/app.rs`, `oxnote-web/src/viewer.rs`), with virtual time and workers that answer after a frame.
//! Used by `tests/budgets.rs`, which counts the work, and by the `bench` example, which times the same actions.

pub mod actions;
pub mod pages;

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use oxnote_canvas::schedule::WorkQueue;
use oxnote_canvas::{
  BlockChange, Canvas, CanvasOptions, Decoded, ImageKey, ImageRequest, Navigator, PagePreparer, PdfTileKey,
  PdfTileRequest, PlacedBlock, PreparedPage, Preview, StrokeChange, View,
};
use oxnote_core::{BlockId, Color, InkPoint, InkTool, PageResources, Point, Stroke, StrokeId};
use oxnote_editor::{Editor, EditorError, Item, PageSnapshot, PointerKind, Sample, Tool};
use oxnote_store::{FileStat, MemoryStorage, Storage, Store, into_ops};
use pages::MatrixPage;
use uuid::Uuid;

pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const FRAME_MS: f64 = 1000.0 / 60.0;
/// Jobs of each kind answered per frame, as many as a laptop's workers manage.
const JOBS_PER_FRAME: usize = 4;
/// Without input for as long, a page that only puts strokes at their places may be asked for and shown.
const CALM_MS: f64 = 100.0;
/// An action whose frames have not stopped by then never does.
pub const MOST_FRAMES: usize = 400;

macro_rules! counts {
  ($($(#[$meta:meta])* $field:ident),* $(,)?) => {
    /// What one phase of an action cost.
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct Work { $($(#[$meta])* pub $field: u64),* }

    impl Work {
      #[allow(dead_code, reason = "the bench only times")]
      pub const NAMES: &'static [&'static str] = &[$(stringify!($field)),*];

      #[allow(dead_code, reason = "the bench only times")]
      pub fn values(&self) -> Vec<u64> {
        vec![$(self.$field),*]
      }

    }
  };
}

counts! {
  /// Frames with input or an animation, until the action ended.
  frames,
  /// Frames drawn after that, until nothing was left to do.
  after,
  /// Frames that drew the whole page.
  redraws,
  /// Frames that drew a part of it, and the most pixels one of them drew.
  patches,
  patch_px,
  /// The most a frame that drew the page sent through the pen pipeline, and in how many draws.
  instances,
  draws,
  /// The most bytes a frame uploaded.
  ink_bytes,
  image_bytes,
  pdf_bytes,
  /// Uploads of the strokes written since the page was prepared.
  added,
  /// Tiles rendered and pictures decoded.
  jobs,
  /// The page prepared again in the background.
  prepares,
  /// Pages prepared and pages shown until the action ended: each makes a frame longer that answers an input.
  early,
  /// Strokes the canvas was told of, and blocks laid out again.
  strokes,
  blocks,
  /// Writes to the log.
  appends,
  log_bytes,
  /// The most KiB a frame's input and drawing allocated on the thread that draws.
  ui_kib,
  /// The most KiB of ink and shapes a prepared page sent at once.
  page_kib,
}

/// Bytes allocated by this thread so far, where the binary counts them.
pub type Allocated = fn() -> u64;

#[derive(Clone, Default)]
struct Appends {
  count: Arc<AtomicU64>,
  bytes: Arc<AtomicU64>,
}

pub struct CountingStorage {
  inner: MemoryStorage,
  appends: Appends,
}

impl Storage for CountingStorage {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    self.inner.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.inner.read_from(path, offset)
  }
  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.inner.len(path)
  }
  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    self.inner.stat(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.appends.count.fetch_add(1, Ordering::Relaxed);
    self.appends.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
    self.inner.append(path, data)
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    self.inner.rename(from, to)
  }
  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.inner.remove(path)
  }
}

enum Event {
  Remove((BlockId, StrokeId)),
  Add(BlockId, Point, Stroke),
}

pub struct App {
  device: wgpu::Device,
  queue: wgpu::Queue,
  target: wgpu::TextureView,
  canvas: Canvas,
  preparer: PagePreparer,
  pub page: MatrixPage,
  pub editor: Editor<CountingStorage>,
  pub nav: Navigator,
  pub view: View,
  tool: Option<Tool>,
  kind: PointerKind,
  hover: Option<Point>,
  now_ms: f64,
  // as in the desktop's viewer
  redraw: bool,
  dragging: bool,
  wanted: bool,
  /// The page on its way only puts strokes at their places: shown in a pause.
  for_pause: bool,
  /// The last input or step of an animation, and whether a pointer is down.
  active_ms: f64,
  down: bool,
  /// Taken by the thread that draws, prepared by another.
  snapshot: Option<(PageSnapshot, PageResources)>,
  since_prepare: Vec<Event>,
  changed_since: Vec<BlockId>,
  ready: Option<PreparedPage>,
  tiles: WorkQueue<PdfTileKey, PdfTileRequest>,
  images: WorkQueue<ImageKey, ImageRequest>,
  /// What the workers finished during the last frame.
  done: (Vec<PdfTileRequest>, Vec<ImageRequest>),
  decoded: HashMap<u32, Decoded>,
  appends: Appends,
  allocated: Allocated,
  work: Work,
  /// Prepared pages shown in this phase.
  shows: u64,
  /// Render + GPU wait time for every frame of the phase.
  pub frame_times: Vec<Duration>,
  /// From the input to the finished frame, for every frame of the phase.
  pub times: Vec<Duration>,
  /// Background `PagePreparer::prepare` times during the phase.
  pub prepare_times: Vec<Duration>,
  /// From an input until a frame shows all of it: with the page prepared again where it takes that.
  pub answer_times: Vec<Duration>,
  answering: Duration,
  /// The same GPU work between any two frames: else it clocks down after light ones, and the faster build looks slower.
  pub busy: Option<[wgpu::Buffer; 2]>,
}

impl App {
  pub fn new(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    page: MatrixPage,
    size: (u32, u32),
    scale: f32,
    allocated: Allocated,
  ) -> Self {
    let appends = Appends::default();
    let storage = CountingStorage {
      inner: MemoryStorage::new(),
      appends: appends.clone(),
    };
    let store = Store::create(storage, page.notebook.id, Uuid::from_u128(1)).expect("store");
    // the cache is not the log: its writes are not counted
    let mut store = store.with_cache(MemoryStorage::new());
    store.apply(into_ops(page.notebook.clone()), 0).expect("import");
    let mut editor = Editor::new(store);
    editor.open_page(page.page).expect("page");
    let options = CanvasOptions {
      force_curves: true,
      system_fonts: false,
      async_images: true,
      ..Default::default()
    };
    let mut canvas = Canvas::with_options(device, queue, FORMAT, options);
    canvas.finish_late(device);
    let target = device.create_texture(&wgpu::TextureDescriptor {
      label: None,
      size: wgpu::Extent3d {
        width: size.0,
        height: size.1,
        depth_or_array_layers: 1,
      },
      mip_level_count: 1,
      sample_count: 1,
      dimension: wgpu::TextureDimension::D2,
      format: FORMAT,
      usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
      texture_binding_view_dimension: None,
      view_formats: &[],
    });
    let mut app = Self {
      device: device.clone(),
      queue: queue.clone(),
      target: target.create_view(&Default::default()),
      preparer: canvas.preparer(),
      canvas,
      page,
      editor,
      nav: Navigator::default(),
      view: View::new(size, scale),
      tool: None,
      kind: PointerKind::Mouse,
      hover: None,
      now_ms: 0.0,
      redraw: true,
      dragging: false,
      wanted: false,
      for_pause: false,
      active_ms: 0.0,
      down: false,
      snapshot: None,
      since_prepare: Vec::new(),
      changed_since: Vec::new(),
      ready: None,
      tiles: WorkQueue::default(),
      images: WorkQueue::default(),
      done: Default::default(),
      decoded: HashMap::new(),
      appends,
      allocated,
      work: Work::default(),
      shows: 0,
      frame_times: Vec::new(),
      times: Vec::new(),
      prepare_times: Vec::new(),
      answer_times: Vec::new(),
      answering: Duration::ZERO,
      busy: None,
    };
    app.apply_delta();
    app.settle();
    // the log in memory and the arena of the hit index double now, not under the first stroke that is measured
    app.editor.prepare_hits().expect("hits");
    app.gesture(&[Point::new(5.0, 5.0), Point::new(9.0, 5.0)]);
    app.undo(1);
    app.settle();
    app
  }

  /// Runs `f` as one phase: what it costs until nothing is left to do.
  pub fn phase(&mut self, f: impl FnOnce(&mut Self)) -> Work {
    self.settle();
    self.work = Work::default();
    self.shows = 0;
    self.frame_times.clear();
    self.times.clear();
    self.prepare_times.clear();
    self.answer_times.clear();
    let (appends, bytes) = self.appended();
    f(self);
    self.work.frames = self.times.len() as u64;
    self.work.early = self.work.prepares + self.shows;
    self.settle();
    let mut work = std::mem::take(&mut self.work);
    let (appends_now, bytes_now) = self.appended();
    (work.appends, work.log_bytes) = (appends_now - appends, bytes_now - bytes);
    work
  }

  fn appended(&self) -> (u64, u64) {
    let a = &self.appends;
    (a.count.load(Ordering::Relaxed), a.bytes.load(Ordering::Relaxed))
  }

  /// Draws until nothing asks for a frame any more.
  pub fn settle(&mut self) {
    for _ in 0..MOST_FRAMES {
      if !self.wants_frame() {
        return;
      }
      self.step(|_| {});
      self.work.after += 1;
    }
  }

  fn wants_frame(&self) -> bool {
    self.redraw
      || self.nav.animating()
      || self.canvas.is_loading()
      || self.wanted
      || self.canvas.calm_request()
      || self.snapshot.is_some()
      || self.ready.is_some()
      || self.tiles.waiting() + self.images.waiting() > 0
      || !(self.done.0.is_empty() && self.done.1.is_empty())
  }

  /// One frame with the input that came before it.
  pub fn step(&mut self, input: impl FnOnce(&mut Self)) {
    self.work_in_background();
    self.now_ms += FRAME_MS;
    let allocated = (self.allocated)();
    let start = Instant::now();
    let view = self.view;
    input(self);
    if self.nav.animating() {
      self.nav.step(&mut self.view, self.now_ms);
    }
    if self.view != view {
      self.active_ms = self.now_ms;
    }
    let calm = !self.down && self.now_ms - self.active_ms >= CALM_MS;
    let show = calm || !self.for_pause;
    if let Some(page) = self.ready.take_if(|_| show) {
      self.show(page);
    }
    let for_pause = !self.wanted && calm && self.ready.is_none() && self.canvas.take_calm_request();
    if std::mem::take(&mut self.wanted) || for_pause {
      self.for_pause = for_pause;
      self.ready = None;
      let meta = self.editor.meta();
      let resources = PageResources {
        assets: meta.assets.clone(),
        documents: meta.documents.clone(),
      };
      self.snapshot = self.editor.page_snapshot().map(|s| (s, resources));
      self.since_prepare.clear();
      self.changed_since.clear();
    }
    let (renders, patches, px) = self.drawn();
    let added = self.canvas.added_uploads();
    let frame_start = Instant::now();
    self.canvas.begin_frame(self.nav.velocity_pt_per_s(&self.view));
    self.canvas.set_preview(self.preview());
    self.redraw = false;
    self.canvas.render(&self.device, &self.queue, &self.target, &self.view);
    if let Some((tiles, images)) = self.canvas.take_missing() {
      self.tiles.replace(tiles.into_iter().map(|r| (r.key, r)));
      self.images.replace(images.into_iter().map(|r| (r.key, r)));
    }
    let used = (self.allocated)() - allocated;
    self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
    self.frame_times.push(frame_start.elapsed());
    self.times.push(start.elapsed());
    self.answering += start.elapsed();
    if !self.wanted && self.snapshot.is_none() && self.ready.is_none() {
      self.answer_times.push(std::mem::take(&mut self.answering));
    }

    let w = &mut self.work;
    w.ui_kib = w.ui_kib.max(used / 1024);
    let frame = self.canvas.frame_stats();
    let shapes = self.canvas.shape_stats();
    if self.canvas.page_renders() > renders {
      w.redraws += 1;
      w.instances = w.instances.max(shapes.instances);
      w.draws = w.draws.max(u64::from(shapes.draws));
    }
    if self.canvas.page_patches() > patches {
      w.patches += 1;
      w.patch_px = w.patch_px.max(self.canvas.patched_px() - px);
    }
    w.ink_bytes = w.ink_bytes.max(shapes.tile_upload_bytes + shapes.level_upload_bytes);
    w.image_bytes = w.image_bytes.max(frame.image_upload_bytes);
    w.pdf_bytes = w.pdf_bytes.max(frame.pdf_upload_bytes);
    w.added += self.canvas.added_uploads() - added;
  }

  fn drawn(&self) -> (u64, u64, u64) {
    let c = &self.canvas;
    (c.page_renders(), c.page_patches(), c.patched_px())
  }

  fn preview(&self) -> Option<Preview> {
    let at = self.hover?;
    let tip = self.editor.hover_tip(self.kind, self.tool)?;
    Some(Preview { tip, at })
  }

  /// What the hosts' other threads do between two frames.
  fn work_in_background(&mut self) {
    if let Some([from, to]) = &self.busy {
      let mut encoder = self.device.create_command_encoder(&Default::default());
      encoder.copy_buffer_to_buffer(from, 0, to, 0, from.size());
      self.queue.submit([encoder.finish()]);
      self.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
    }
    let (tiles, images) = std::mem::take(&mut self.done);
    for r in tiles {
      let bytes = r.size_px.0 as usize * r.size_px.1 as usize * 4;
      self.canvas.set_pdf_tile(r.key, r.size_px, vec![255; bytes]);
      self.tiles.done(&r.key);
      self.redraw = true;
    }
    let glass = self.page.glass;
    for r in images {
      let side = r.key.max_side;
      let picture = self.decoded.entry(side).or_insert_with(|| picture(side, glass)).clone();
      self.canvas.set_image(r.key, picture);
      self.images.done(&r.key);
      self.redraw = true;
    }
    for _ in 0..JOBS_PER_FRAME {
      if let Some((_, r)) = self.tiles.pop() {
        self.done.0.push(r);
        self.work.jobs += 1;
      }
      if let Some((_, r)) = self.images.pop() {
        self.done.1.push(r);
        self.work.jobs += 1;
      }
    }
    if let Some((page, resources)) = self.snapshot.take() {
      self.work.prepares += 1;
      let start = Instant::now();
      let page = page.into_page();
      self.ready = Some(self.preparer.prepare(&page, &resources, &self.page.assets));
      self.prepare_times.push(start.elapsed());
      self.answering += start.elapsed();
    }
  }

  fn show(&mut self, page: PreparedPage) {
    let before = self.canvas.geometry_bytes();
    self.canvas.set_prepared(&self.device, &self.queue, page);
    self.shows += 1;
    self.work.page_kib = self.work.page_kib.max((self.canvas.geometry_bytes() - before) / 1024);
    let events = std::mem::take(&mut self.since_prepare);
    self.replay(&events);
    self.since_prepare = events;
    if let Some(rects) = self.canvas.block_rects().cloned() {
      self.editor.set_block_bounds(rects);
    }
    let changed = self.changed_since.clone();
    self.lay_out(&changed);
    self.show_wet();
    self.nav.set_content(self.canvas.page_bounds());
  }

  fn replay(&mut self, events: &[Event]) {
    let changes = events.iter().map(|e| match e {
      Event::Remove(key) => StrokeChange::Remove(*key),
      Event::Add(block, origin, stroke) => StrokeChange::Add(*block, *origin, stroke),
    });
    let blocks = events.iter().filter_map(|e| match e {
      Event::Add(block, ..) => Some(*block),
      Event::Remove(_) => None,
    });
    let below = self.editor.stroke_below(blocks);
    self
      .canvas
      .update_strokes(&self.device, &self.queue, Some(&below), changes);
    drop(below);
    self.wanted |= self.canvas.take_prepare_request();
  }

  /// Shows blocks as they are now, or has the page prepared again.
  fn lay_out(&mut self, changed: &[BlockId]) {
    let Some(page) = self.editor.page_id().filter(|_| !changed.is_empty()) else {
      return;
    };
    let sent = self.canvas.geometry_bytes();
    let changed = [changed, &self.canvas.added_blocks()].concat();
    let blocks = self.editor.shown_blocks(&changed);
    let changes: Vec<_> = blocks
      .iter()
      .map(|(id, now)| BlockChange {
        id: *id,
        now: now.as_ref().map(|b| PlacedBlock {
          block: b,
          origin: b.origin,
          below: b.below,
        }),
      })
      .collect();
    let context = self.editor.page_context();
    self.wanted |= self
      .canvas
      .update_blocks(&self.device, &self.queue, page, &context, &changes);
    let rects = self.canvas.block_rects();
    let rects = blocks
      .iter()
      .map(|(id, _)| (*id, rects.and_then(|r| r.get(id)).copied()));
    self.editor.update_block_bounds(rects.collect::<Vec<_>>());
    self.work.page_kib = self.work.page_kib.max((self.canvas.geometry_bytes() - sent) / 1024);
  }

  pub fn edit(&mut self, f: impl FnOnce(&mut Editor<CountingStorage>) -> Result<(), EditorError>) {
    self.active_ms = self.now_ms;
    f(&mut self.editor).expect("edit");
    self.apply_delta();
  }

  fn apply_delta(&mut self) {
    let delta = self.editor.take_delta();
    self.work.strokes += (delta.added_strokes.len() + delta.removed_strokes.len()) as u64;
    self.work.blocks += delta.changed_blocks.len() as u64;
    let drag = self.editor.drag_offset();
    let picked_up = drag.is_some() && !self.dragging;
    let lift = picked_up.then(|| self.editor.selected_strokes().expect("selection"));
    if self.dragging && drag.is_none() {
      let added: Vec<_> = delta.added_strokes.iter().map(|(b, _, s)| (*b, s.id)).collect();
      let restore = !self.canvas.lift_covered_by(&added);
      self.canvas.unlift(&self.device, &self.queue, restore);
    }
    self.dragging = drag.is_some();
    let removed = delta.removed_strokes.into_iter().map(Event::Remove);
    let added = delta.added_strokes.into_iter().map(|(b, at, s)| Event::Add(b, at, s));
    let events: Vec<_> = removed.chain(added).collect();
    self.replay(&events);
    if !delta.reload {
      self.lay_out(&delta.changed_blocks);
    }
    if let Some(strokes) = &lift {
      self.canvas.lift(&self.device, &self.queue, strokes);
    }
    if let Some(offset) = drag {
      self.canvas.set_lift_offset(&self.queue, offset);
    }
    self.show_wet();
    self.nav.set_content(self.canvas.page_bounds());
    self.since_prepare.extend(events);
    self.changed_since.extend(delta.changed_blocks);
    self.wanted |= delta.reload;
    self.redraw = true;
  }

  /// The stroke in progress, the lasso, the frame of the selection and the caret.
  fn show_wet(&mut self) {
    let guide = |points: Vec<InkPoint>| Stroke {
      id: StrokeId(Uuid::nil()),
      tool: InkTool::Pen,
      color: Color::rgba(60, 110, 210, 220),
      width: 1.0,
      fit_to_curve: false,
      flat_ends: false,
      points: points.into(),
    };
    let mut wet = Vec::new();
    if let Some(w) = self.editor.wet() {
      wet.push(Stroke {
        tool: w.style.tool,
        color: w.style.color,
        width: w.style.width,
        fit_to_curve: w.curve,
        points: w.points.as_slice().into(),
        ..guide(Vec::new())
      });
    }
    if let Some(path) = self.editor.lasso_path() {
      wet.push(guide(path.iter().map(|p| InkPoint::new(p.x, p.y)).collect()));
    }
    if let Some(r) = self.editor.selection_bounds().expect("selection") {
      let d = self.editor.drag_offset().unwrap_or(Point::ZERO);
      let (x0, y0) = (r.origin.x + d.x - 3.0, r.origin.y + d.y - 3.0);
      let (x1, y1) = (r.right() + d.x + 3.0, r.bottom() + d.y + 3.0);
      let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)];
      wet.push(guide(corners.map(|(x, y)| InkPoint::new(x, y)).to_vec()));
    }
    if let Some(c) = self.editor.text_caret()
      && let Some(r) = self.canvas.caret_rect(c.block, c.caret.item, c.caret.offset)
    {
      let end = r.origin.y + r.size.height;
      wet.push(guide(vec![
        InkPoint::new(r.origin.x, r.origin.y),
        InkPoint::new(r.origin.x, end),
      ]));
    }
    self.canvas.set_wet(&self.device, &self.queue, &wet);
  }

  pub fn now_ms(&self) -> f64 {
    self.now_ms
  }

  /// `None` is the hand.
  pub fn set_tool(&mut self, tool: Option<Tool>) {
    self.tool = tool;
    self.hover = None;
    let editing = tool.unwrap_or_else(|| self.editor.pen_tool());
    self.edit(|e| e.set_tool(editing));
    if matches!(tool, Some(Tool::Eraser | Tool::Lasso)) {
      self.editor.prepare_hits().expect("hits");
    }
  }

  pub fn hover(&mut self, at: Point) {
    self.active_ms = self.now_ms;
    self.hover = Some(self.view.to_px(at));
  }

  fn sample(&self, at: Point) -> Sample {
    Sample::new(at.x, at.y, self.now_ms as u32)
  }

  pub fn down(&mut self, at: Point) {
    self.hover = None;
    let (kind, sample) = (self.kind, self.sample(at));
    self.edit(|e| e.pointer_down(kind, sample));
    self.down = true;
  }

  pub fn drag_to(&mut self, at: Point) {
    let sample = self.sample(at);
    self.edit(|e| e.pointer_move(&[sample]));
  }

  pub fn up(&mut self) {
    let t = self.now_ms as u32;
    self.edit(|e| e.pointer_up_at(t));
    self.down = false;
  }

  /// A whole stroke of the selected tool, one frame per point.
  pub fn gesture(&mut self, points: &[Point]) {
    self.step(|a| a.down(points[0]));
    for p in &points[1..] {
      self.step(|a| a.drag_to(*p));
    }
    self.step(Self::up);
  }

  pub fn select(&mut self, items: Vec<Item>) {
    self.edit(|e| {
      e.select(items);
      Ok(())
    });
  }

  pub fn undo(&mut self, steps: usize) {
    self.edit(|e| e.undo_many(steps).map(|b| assert_eq!(b.steps, steps)));
  }

  pub fn redo(&mut self, steps: usize) {
    self.edit(|e| e.redo_many(steps).map(|b| assert_eq!(b.steps, steps)));
  }

  pub fn open(&mut self, page: oxnote_core::PageId) {
    self.edit(|e| e.open_page(page));
    self.view.origin = Point::ZERO;
    self.nav.stop();
  }

  pub fn look_at(&mut self, zoom: f32, origin: Point) {
    self.nav.stop();
    (self.view.zoom, self.view.origin) = (zoom, origin);
    self.redraw = true;
  }

  /// Prepares the current page again during cleanup between actions so hidden strokes from one action do not leak into
  /// the next.
  pub fn reprepare(&mut self) {
    self.wanted = true;
    self.settle();
  }
}

/// A scan as large as the page's pictures, decoded to fit `side`.
fn picture(side: u32, glass: bool) -> Decoded {
  let (w, h) = pages::PICTURE_PX;
  let f = (side as f32 / w.max(h) as f32).min(1.0);
  let mut size = ((w as f32 * f).round() as u32, (h as f32 * f).round() as u32);
  // premultiplied
  let pixel = image::Rgba(if glass { [90; 4] } else { [230, 230, 230, 255] });
  let mut levels = Vec::new();
  loop {
    levels.push(image::RgbaImage::from_pixel(size.0, size.1, pixel));
    if size == (1, 1) {
      break;
    }
    size = ((size.0 / 2).max(1), (size.1 / 2).max(1));
  }
  Decoded {
    source_size: (w, h),
    levels: Arc::new(levels),
    opaque: !glass,
  }
}
