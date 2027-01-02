//! The editor and the canvas together, as a host drives them: whatever happens to strokes, the page looks as one
//! prepared now, except while a page that the canvas asked for is on its way (M10-21).

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use oxnote_canvas::{
  BlockChange, Canvas, CanvasOptions, PagePreparer, PlacedBlock, PreparedPage, StrokeEvent, View, decode_image,
  render_to_rgba,
};
use oxnote_core::*;
use oxnote_editor::{Editor, Item, PointerKind, Sample, Tool};
use oxnote_store::{MemoryStorage, Store, into_ops};
use uuid::Uuid;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const SIZE: (u32, u32) = (400, 300);

type Ed = Editor<MemoryStorage>;

#[derive(Clone)]
struct Gpu(wgpu::Device, wgpu::Queue);

/// One device, used by one test at a time, as in the golden tests.
fn gpu() -> Option<MutexGuard<'static, Gpu>> {
  static GPU: OnceLock<Option<Mutex<Gpu>>> = OnceLock::new();
  let gpu = GPU.get_or_init(|| {
    let backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
      backends,
      ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapters = pollster::block_on(instance.enumerate_adapters(backends));
    let adapter = adapters.into_iter().find(|a| a.get_info().driver == "llvmpipe")?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).ok()?;
    Some(Mutex::new(Gpu(device, queue)))
  });
  let required = std::env::var("OXNOTE_REQUIRE_GPU").is_ok_and(|v| v == "1");
  assert!(
    gpu.is_some() || !required,
    "OXNOTE_REQUIRE_GPU=1 but no llvmpipe device"
  );
  Some(gpu.as_ref()?.lock().unwrap_or_else(|e| e.into_inner()))
}

struct Rng(u64);

impl Rng {
  fn below(&mut self, n: usize) -> usize {
    self.0 ^= self.0 << 13;
    self.0 ^= self.0 >> 7;
    self.0 ^= self.0 << 17;
    (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
  }

  fn one_in(&mut self, n: usize) -> bool {
    self.below(n) == 0
  }

  fn f(&mut self, from: f32, to: f32) -> f32 {
    from + (to - from) * self.below(10_000) as f32 / 10_000.0
  }

  fn point(&mut self) -> Point {
    Point::new(self.f(10.0, 380.0), self.f(10.0, 280.0))
  }

  fn color(&mut self) -> Color {
    let mut c = || self.below(256) as u8;
    let (r, g, b) = (c(), c(), c());
    Color::rgba(r, g, b, [255, 255, 160, 90][self.below(4)])
  }

  fn stroke(&mut self) -> Stroke {
    let tool = if self.one_in(4) {
      InkTool::Highlighter
    } else {
      InkTool::Pen
    };
    let (a, b) = (self.point(), self.point());
    Stroke {
      tool,
      color: self.color(),
      width: self.f(2.0, 16.0),
      ..bar(a, b, Color::BLACK)
    }
  }
}

fn bar(a: Point, b: Point, color: Color) -> Stroke {
  let points = (0..14).map(|i| {
    let t = i as f32 / 13.0;
    let y = a.y + (b.y - a.y) * t + (t * 9.0).sin() * 6.0;
    InkPoint::with_pressure(a.x + (b.x - a.x) * t, y, 0.4 + 0.5 * t)
  });
  Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color,
    width: 14.0,
    fit_to_curve: false,
    flat_ends: false,
    points: points.collect(),
  }
}

/// Bars that all cross each other.
fn bars(n: usize) -> Vec<Stroke> {
  let bar = |i| {
    let (y, c) = (60.0 + i as f32 * 25.0, i as u8 * 60);
    bar(
      Point::new(20.0, y),
      Point::new(350.0, 240.0 - y),
      Color::rgb(c, 200 - c, 90),
    )
  };
  (0..n).map(bar).collect()
}

/// A canvas and an editor as in a host; the pages it asks for take some steps to arrive.
struct Host {
  gpu: Gpu,
  ed: Ed,
  canvas: Canvas,
  preparer: PagePreparer,
  assets: Arc<MemoryAssetStore>,
  threshold: usize,
  wanted: bool,
  on_its_way: Option<(PreparedPage, usize)>,
  since: Vec<StrokeEvent>,
  changed: Vec<BlockId>,
  dragging: bool,
  asked: usize,
  /// Of those, for blocks: they do not wait for a pause.
  at_once: usize,
  arrived: usize,
}

impl Host {
  fn new(gpu: &Gpu, page: Page, mut nb: Notebook, assets: MemoryAssetStore, threshold: usize) -> Self {
    let id = page.id;
    nb.entries.push(SectionEntry::Section(Section {
      id: SectionId::new(),
      name: "s".into(),
      color: None,
      pages: vec![page],
    }));
    let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).expect("store");
    store.apply(into_ops(nb), 0).expect("apply");
    let mut ed = Editor::new(store);
    ed.open_page(id).expect("page");
    ed.take_delta();
    let canvas = new_canvas(gpu, threshold);
    let mut host = Self {
      gpu: gpu.clone(),
      preparer: canvas.preparer(),
      canvas,
      ed,
      assets: Arc::new(assets),
      threshold,
      wanted: true,
      on_its_way: None,
      since: Vec::new(),
      changed: Vec::new(),
      dragging: false,
      asked: 0,
      at_once: 0,
      arrived: 0,
    };
    host.background(0);
    host
  }

  fn with_ink(gpu: &Gpu, strokes: Vec<Stroke>) -> (Self, BlockId) {
    let mut page = Page::new("");
    page.blocks.push(layer(Point::ZERO, strokes));
    let id = page.blocks[0].id;
    let host = Self::new(gpu, page, Notebook::new("t"), MemoryAssetStore::new(), usize::MAX);
    (host, id)
  }

  /// Another device that has the notebook as it is now.
  fn other_device(&self) -> Ed {
    let storage = self.ed.store().expect("store").storage().clone();
    let mut ed = Editor::new(Store::open(storage, Uuid::from_u128(0xb)).expect("open"));
    ed.open_page(self.ed.page_id().expect("page")).expect("page");
    ed
  }

  fn replay(&mut self, events: &[StrokeEvent]) {
    let below = self.ed.stroke_below(StrokeEvent::blocks(events));
    let changes = events.iter().map(StrokeEvent::change);
    self
      .canvas
      .update_strokes(&self.gpu.0, &self.gpu.1, Some(&below), changes);
    drop(below);
    self.wanted |= self.canvas.take_prepare_request() | self.canvas.take_calm_request();
  }

  fn lay_out(&mut self, changed: &[BlockId]) {
    let Some(page) = self.ed.page_id().filter(|_| !changed.is_empty()) else {
      return;
    };
    let changed = [changed, &self.canvas.added_blocks()].concat();
    let blocks = self.ed.shown_blocks(&changed);
    let changes = blocks.iter().map(|(id, now)| BlockChange {
      id: *id,
      now: now.as_ref().map(|b| PlacedBlock {
        block: b,
        origin: b.origin,
        below: b.below,
      }),
    });
    let changes: Vec<_> = changes.collect();
    let context = self.ed.page_context();
    let at_once = self
      .canvas
      .update_blocks(&self.gpu.0, &self.gpu.1, page, &context, &changes);
    self.at_once += usize::from(at_once);
    self.wanted |= at_once | self.canvas.take_calm_request();
    let rects = self.canvas.block_rects();
    let rects = blocks
      .iter()
      .map(|(id, _)| (*id, rects.and_then(|r| r.get(id)).copied()));
    self.ed.update_block_bounds(rects.collect::<Vec<_>>());
  }

  /// Shows what the editor changed.
  fn apply(&mut self) {
    let delta = self.ed.take_delta();
    let drag = self.ed.drag_offset();
    let picked_up = drag.is_some() && !self.dragging;
    let lift = picked_up.then(|| self.ed.selected_strokes().expect("selection"));
    if self.dragging && drag.is_none() {
      let added: Vec<_> = delta.added_strokes.iter().map(|(b, _, s)| (*b, s.id)).collect();
      let restore = !self.canvas.lift_covered_by(&added);
      self.canvas.unlift(&self.gpu.0, &self.gpu.1, restore);
    }
    self.dragging = drag.is_some();
    let removed = delta.removed_strokes.into_iter().map(StrokeEvent::Remove);
    let added = delta
      .added_strokes
      .into_iter()
      .map(|(b, at, s)| StrokeEvent::Add(b, at, s));
    let events: Vec<_> = removed.chain(added).collect();
    self.replay(&events);
    if !delta.reload {
      self.lay_out(&delta.changed_blocks);
    }
    if let Some(strokes) = &lift {
      self.canvas.lift(&self.gpu.0, &self.gpu.1, strokes);
    }
    if let Some(offset) = drag {
      self.canvas.set_lift_offset(&self.gpu.1, offset);
    }
    self.since.extend(events);
    self.changed.extend(delta.changed_blocks);
    self.wanted |= delta.reload;
  }

  /// One step of the other threads. A page asked for replaces the one on its way, as on the desktop, and is there after
  /// `steps` more.
  fn background(&mut self, steps: usize) {
    if let Some((_, left)) = &mut self.on_its_way {
      *left = left.saturating_sub(1);
    }
    if std::mem::take(&mut self.wanted) {
      self.asked += 1;
      self.since.clear();
      self.changed.clear();
      let meta = self.ed.meta();
      let resources = PageResources {
        assets: meta.assets.clone(),
        documents: meta.documents.clone(),
      };
      let page = self.ed.page_snapshot().expect("page").into_page();
      self.on_its_way = Some((self.preparer.prepare(&page, &resources, &*self.assets), steps));
    }
    let Some((page, _)) = self.on_its_way.take_if(|p| p.1 == 0) else {
      return;
    };
    self.arrived += 1;
    self.canvas.set_prepared(&self.gpu.0, &self.gpu.1, page);
    let events = std::mem::take(&mut self.since);
    self.replay(&events);
    if let Some(rects) = self.canvas.block_rects().cloned() {
      self.ed.set_block_bounds(rects);
    }
    let changed = std::mem::take(&mut self.changed);
    self.lay_out(&changed);
    (self.since, self.changed) = (events, changed);
  }

  /// How many pixels differ from the page prepared now.
  fn off(&mut self) -> usize {
    let mut new = new_canvas(&self.gpu, self.threshold);
    let page = self.ed.page().expect("page");
    let context = self.ed.page_context();
    new.set_page(&self.gpu.0, &self.gpu.1, &page, &context, &*self.assets);
    let (a, b) = (
      shown(&self.gpu, &mut self.canvas, &self.assets),
      shown(&self.gpu, &mut new, &self.assets),
    );
    let differs = |(a, b): &(&[u8], &[u8])| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 1);
    a.chunks(4).zip(b.chunks(4)).filter(differs).count()
  }

  fn erase(&mut self, items: Vec<Item>) {
    self.ed.select(items);
    self.ed.delete_selection().expect("delete");
    self.apply();
  }

  fn shift(&mut self, items: Vec<Item>) {
    self.ed.select(items);
    self.ed.move_selection(3.0, 4.0).expect("move");
    self.apply();
  }

  fn undo(&mut self) {
    self.ed.undo().expect("undo");
    self.apply();
  }

  fn write(&mut self, y: f32, at: usize) {
    self.ed.set_tool(Tool::Pen).expect("tool");
    draw(&mut self.ed, Point::new(20.0, y), Point::new(200.0, y + 5.0), at);
    self.apply();
  }
}

fn new_canvas(gpu: &Gpu, threshold: usize) -> Canvas {
  let options = CanvasOptions {
    system_fonts: false,
    async_images: true,
    ..Default::default()
  };
  let mut canvas = Canvas::with_options(&gpu.0, &gpu.1, FORMAT, options);
  canvas.set_ink_tile_threshold(threshold);
  canvas.set_detail_level(Some(0));
  canvas
}

fn shown(gpu: &Gpu, canvas: &mut Canvas, assets: &MemoryAssetStore) -> Vec<u8> {
  let view = View::new(SIZE, 1.0);
  loop {
    let out = render_to_rgba(&gpu.0, &gpu.1, canvas, &view);
    let (images, tiles) = (canvas.take_image_requests(), canvas.take_pdf_requests());
    if images.is_empty() && tiles.is_empty() && canvas.pdf_upload_bytes_waiting() == 0 {
      return out;
    }
    for r in images {
      let bytes = assets.asset_bytes(&r.key.hash).expect("asset");
      canvas.set_image(r.key, decode_image(&bytes, r.key.max_side, r.srgb).expect("png"));
    }
    for r in tiles {
      let pixels = r.size_px.0 as usize * r.size_px.1 as usize;
      canvas.set_pdf_tile(r.key, r.size_px, [250, 240, 220, 255].repeat(pixels));
    }
  }
}

fn layer(at: Point, strokes: Vec<Stroke>) -> Block {
  Block::new(at, BlockContent::Ink(InkContent { strokes }))
}

fn draw(ed: &mut Ed, a: Point, b: Point, at: usize) {
  let at = at as u32 * 700;
  let sample = |i: u32| {
    let t = i as f32 / 10.0;
    let y = a.y + (b.y - a.y) * t + (t * 9.0).sin() * 5.0;
    Sample::new(a.x + (b.x - a.x) * t, y, at + i * 8)
  };
  ed.pointer_down(PointerKind::Pen, sample(0)).expect("down");
  for i in 1..=10 {
    ed.pointer_move(&[sample(i)]).expect("move");
  }
  ed.pointer_up_at(at + 90).expect("up");
}

/// Brings the edits of `from` to `to`.
fn sync(from: &Ed, to: &mut Ed) {
  let files = to.store_mut().expect("store").storage_mut();
  for (path, data) in from.store().expect("store").storage().files() {
    if path.starts_with("log/") && files.files().get(path).is_none_or(|d| d.len() < data.len()) {
      files.put(path, data.clone());
    }
  }
  to.refresh().expect("refresh");
}

/// Layers with pictures, text and PDF pages between them.
fn random_page(r: &mut Rng) -> (Page, Notebook, MemoryAssetStore) {
  let (mut nb, mut assets) = (Notebook::new("t"), MemoryAssetStore::new());
  let mut asset = |bytes, mime: &str| nb.add_asset(assets.put(bytes), 0, mime.into(), None);
  let pictures = [255, 0].map(|alpha| asset(png(alpha), "image/png"));
  let pdf = PdfDocument::new(asset(b"%PDF-none".to_vec(), "application/pdf"), 2);
  let picture = |x, y, asset| {
    let content = ImageContent {
      asset: Some(asset),
      size: Some(Size::new(90.0, 70.0)),
      ..Default::default()
    };
    Block::new(Point::new(x, y), BlockContent::Image(content))
  };
  let sheet = |x, y, page| {
    let content = PdfPageContent {
      page: pdf.page_ref(page).expect("page"),
      size: Some(Size::new(150.0, 200.0)),
      preview: None,
      text: None,
    };
    Block::new(Point::new(x, y), BlockContent::PdfPage(content))
  };
  let words = Paragraph {
    runs: vec![TextRun::plain("over the ink there is text")],
    ..Default::default()
  };
  let words = TextContent {
    items: vec![TextItem::Paragraph(words)],
  };
  let mut text = Block::new(Point::new(120.0, 120.0), BlockContent::Text(words));
  text.size = Some(Size::new(150.0, 0.0));
  let ink = |r: &mut Rng, n: usize| {
    let at = Point::new(r.below(9) as f32, r.below(9) as f32);
    layer(at, (0..n).map(|_| r.stroke()).collect())
  };
  let mut page = Page::new("");
  let blocks = &mut page.blocks;
  if r.one_in(2) {
    blocks.push(sheet(20.0, 20.0, 0));
  }
  let n = 4 + r.below(12);
  blocks.push(ink(r, n));
  blocks.push(picture(60.0, 60.0, pictures[0]));
  if r.one_in(2) {
    blocks.push(ink(r, 3));
    blocks.push(sheet(200.0, 40.0, 1));
  }
  blocks.push(text);
  blocks.push(picture(220.0, 130.0, pictures[1]));
  if !r.one_in(3) {
    let n = r.below(12);
    blocks.push(ink(r, n));
  }
  nb.documents.push(pdf);
  (page, nb, assets)
}

fn png(alpha: u8) -> Vec<u8> {
  let pixel = |x, y| image::Rgba([(x * 4) as u8, (y * 5) as u8, 160, if x > 40 { alpha } else { 255 }]);
  let mut out = std::io::Cursor::new(Vec::new());
  let picture = image::RgbaImage::from_fn(64, 48, pixel);
  picture.write_to(&mut out, image::ImageFormat::Png).expect("png");
  out.into_inner()
}

/// The strokes of each layer.
fn strokes(ed: &Ed) -> Vec<Vec<Item>> {
  let page = ed.page().expect("page");
  let ink = page.blocks.iter().filter_map(|b| match &b.content {
    BlockContent::Ink(ink) => Some((b.id, ink)),
    _ => None,
  });
  ink
    .map(|(id, ink)| ink.strokes.iter().map(|s| Item::Stroke(id, s.id)).collect())
    .collect()
}

/// Some neighbours in a layer, or strokes from everywhere.
fn some_strokes(ed: &Ed, r: &mut Rng) -> Vec<Item> {
  let mut layers = strokes(ed);
  layers.retain(|l| !l.is_empty());
  if layers.is_empty() {
    return Vec::new();
  }
  if r.one_in(3) {
    return layers.into_iter().flatten().filter(|_| r.one_in(6)).collect();
  }
  let layer = layers.swap_remove(r.below(layers.len()));
  let from = r.below(layer.len());
  layer.into_iter().skip(from).take(1 + r.below(3)).collect()
}

/// Strokes, by turns with pictures, text and PDF pages.
fn some_things(ed: &Ed, r: &mut Rng) -> Vec<Item> {
  let mut out = some_strokes(ed, r);
  if r.one_in(2) {
    let blocks = ed.page().expect("page").blocks.into_iter();
    let blocks = blocks.filter(|b| !matches!(b.content, BlockContent::Ink(_)));
    out.extend(blocks.filter(|_| r.one_in(2)).map(|b| Item::Block(b.id)));
  }
  out
}

fn random_edit(ed: &mut Ed, r: &mut Rng, at: usize) -> &'static str {
  ed.set_tool(Tool::Lasso).expect("tool");
  match r.below(18) {
    0..=1 => {
      let (tool, ink) = match r.one_in(3) {
        true => (Tool::Highlighter, InkTool::Highlighter),
        false => (Tool::Pen, InkTool::Pen),
      };
      ed.set_tool(tool).expect("tool");
      let mut style = ed.style(ink);
      (style.color, style.width) = (r.color(), r.f(3.0, 14.0));
      ed.set_style(style);
      draw(ed, r.point(), r.point(), at);
      "write"
    }
    2 => {
      ed.set_tool(Tool::Eraser).expect("tool");
      let a = r.point();
      draw(ed, a, Point::new(a.x + r.f(-60.0, 60.0), a.y + r.f(-60.0, 60.0)), at);
      "erase"
    }
    3..=7 => {
      let n = [1, 1, 2, 4][r.below(4)];
      ed.undo_many(n).expect("undo");
      "undo"
    }
    8..=9 => {
      ed.redo_many(1 + r.below(4)).expect("redo");
      "redo"
    }
    10..=11 => {
      ed.select(some_strokes(ed, r));
      ed.delete_selection().expect("delete");
      "delete"
    }
    12..=14 => {
      // a stroke changes while neighbours below it are away
      let Some(layer) = strokes(ed).into_iter().find(|l| l.len() > 2) else {
        return "nothing";
      };
      let from = r.below(layer.len() - 2);
      let above = from + 2;
      let mut shift = |ed: &mut Ed| {
        ed.select(vec![layer[above]]);
        ed.move_selection(r.f(-9.0, 9.0), 5.0).expect("move");
      };
      shift(ed);
      ed.select(layer[from..from + 2].to_vec());
      ed.delete_selection().expect("delete");
      shift(ed);
      ed.clear_selection();
      "delete below"
    }
    15..=16 => {
      ed.select(some_things(ed, r));
      ed.move_selection(r.f(-20.0, 20.0), r.f(-20.0, 20.0)).expect("move");
      ed.clear_selection();
      "move"
    }
    _ => {
      let blocks = ed.page().expect("page").blocks;
      if let Some(b) = blocks.get(r.below(blocks.len().max(1))) {
        let all = strokes(ed).into_iter().flatten();
        let own: Vec<_> = all
          .filter(|i| matches!(i, Item::Stroke(id, _) if *id == b.id))
          .collect();
        ed.select(if own.is_empty() { vec![Item::Block(b.id)] } else { own });
        ed.delete_selection().expect("delete");
      }
      "delete block"
    }
  }
}

/// Steps that had to look right at once, and what did not.
fn random_steps(gpu: &Gpu, seed: u64) -> (usize, Vec<String>) {
  let mut r = Rng((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
  let (page, nb, assets) = random_page(&mut r);
  let threshold = if r.one_in(2) { 1 } else { usize::MAX };
  let mut host = Host::new(gpu, page, nb, assets, threshold);
  let mut other = host.other_device();
  if r.one_in(4) {
    host.canvas.set_ink_budget(1);
  }
  let (mut exact, mut bad, mut log) = (0, Vec::new(), Vec::new());
  for step in 1..=40 {
    let what = match r.below(24) {
      0..=1 => {
        sync(&host.ed, &mut other);
        for _ in 0..1 + r.below(3) {
          random_edit(&mut other, &mut r, step);
        }
        sync(&other, &mut host.ed);
        "sync"
      }
      2..=3 => {
        host.ed.set_tool(Tool::Lasso).expect("tool");
        host.ed.select(some_things(&host.ed, &mut r));
        host.apply();
        if let Some(b) = host.ed.selection_bounds().expect("bounds") {
          let from = Point::new(b.origin.x + b.size.width / 2.0, b.origin.y + b.size.height / 2.0);
          let to = Point::new(from.x + r.f(-30.0, 30.0), from.y + r.f(-30.0, 30.0));
          let at = step as u32 * 700;
          host
            .ed
            .pointer_down(PointerKind::Pen, Sample::new(from.x, from.y, at))
            .expect("down");
          host.apply();
          host.ed.pointer_move(&[Sample::new(to.x, to.y, at + 10)]).expect("move");
          host.apply();
          shown(gpu, &mut host.canvas, &host.assets);
          host.background(r.below(3));
          host.ed.pointer_up_at(at + 60).expect("up");
          host.ed.clear_selection();
        }
        "drag"
      }
      4 => {
        host.wanted = true;
        "prepare"
      }
      _ => random_edit(&mut host.ed, &mut r, step),
    };
    log.push(what);
    host.apply();
    if r.one_in(3) {
      host.background(r.below(5));
    }
    if host.wanted || host.on_its_way.is_some() {
      continue;
    }
    exact += 1;
    let off = host.off();
    if off > 0 {
      let last = &log[log.len().saturating_sub(8)..];
      bad.push(format!(
        "seed {seed}, step {step}, tiles from {threshold}: {off} px after {last:?}"
      ));
      break;
    }
  }
  (exact, bad)
}

/// Edits, undo of several at once, drags and another device's edits, with pages that arrive late.
#[test]
fn a_page_looks_new_after_random_edits_in_the_editor() {
  let Some(gpu) = gpu() else { return };
  let next = std::sync::atomic::AtomicU64::new(SEEDS.start);
  let run = || {
    let mut all = (0, Vec::new());
    loop {
      let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
      if seed >= SEEDS.end {
        return all;
      }
      let (exact, bad) = random_steps(&gpu, seed);
      all.0 += exact;
      all.1.extend(bad);
    }
  };
  let (exact, bad) = std::thread::scope(|s| {
    let threads: Vec<_> = (0..4).map(|_| s.spawn(run)).collect();
    let done = threads.into_iter().map(|t| t.join().expect("run"));
    done.fold((0, Vec::new()), |a, b| (a.0 + b.0, [a.1, b.1].concat()))
  });
  assert!(bad.is_empty(), "{}", bad.join("\n"));
  assert!(
    exact > SEEDS.count() * 8,
    "only {exact} pictures had to be right at once"
  );
}

/// Seed 40 finds neighbours sorted apart.
const SEEDS: std::ops::Range<u64> = 32..48;

/// Pictures and text with ink on them and below them, dropped on a later picture and taken back: the page looks right
/// at once and is not prepared for it. Where ink around an old place is drawn at once by now, a pause puts that right.
#[test]
fn a_selection_put_on_top_waits_for_no_page() {
  let Some(gpu) = gpu() else { return };
  for threshold in [1, usize::MAX] {
    let (mut nb, mut assets) = (Notebook::new("t"), MemoryAssetStore::new());
    let id = assets.put(png(255));
    let asset = nb.add_asset(id, 0, "image/png".into(), None);
    let picture = |x, y| {
      let content = ImageContent {
        asset: Some(asset),
        size: Some(Size::new(110.0, 80.0)),
        ..Default::default()
      };
      Block::new(Point::new(x, y), BlockContent::Image(content))
    };
    let ink = |n: u8, y: f32| {
      let line = |i: u8| {
        let y = y + 14.0 * f32::from(i);
        let color = Color::rgb(60 * n, 40 * i, 90);
        Stroke {
          width: 5.0,
          tool: if i == 1 { InkTool::Highlighter } else { InkTool::Pen },
          ..bar(Point::new(5.0, y), Point::new(150.0, y), color)
        }
      };
      layer(Point::ZERO, (0..3).map(line).collect())
    };
    let words = Paragraph {
      runs: vec![TextRun::plain("text on it")],
      ..Default::default()
    };
    let items = vec![TextItem::Paragraph(words)];
    let text = Block::new(Point::new(40.0, 50.0), BlockContent::Text(TextContent { items }));
    let mut page = Page::new("");
    page.blocks = vec![ink(1, 20.0), picture(30.0, 20.0), picture(20.0, 35.0), ink(2, 30.0)];
    page.blocks.extend([text, ink(3, 45.0)]);
    page
      .blocks
      .extend([picture(60.0, 60.0), picture(200.0, 150.0), ink(4, 200.0)]);
    let ids: Vec<_> = page.blocks.iter().map(|b| b.id).collect();
    let mut host = Host::new(&gpu, page, nb, assets, threshold);
    host.ed.set_tool(Tool::Lasso).expect("tool");
    let ink: Vec<Item> = strokes(&host.ed).into_iter().take(3).flatten().collect();
    let some = vec![ink[0], ink[3], Item::Block(ids[1]), Item::Block(ids[2])];
    let all = [ink, [1, 2, 4].map(|i| Item::Block(ids[i])).to_vec()].concat();
    let start = shown(&gpu, &mut host.canvas, &host.assets);
    let two = vec![Item::Block(ids[1]), Item::Block(ids[2])];
    for (what, items) in [("all", all), ("pictures", two), ("pictures and some ink", some)] {
      let raise = |host: &mut Host| {
        host.ed.select(items.clone());
        host.ed.move_selection(180.0, 120.0).expect("move");
        host.apply();
      };
      raise(&mut host);
      assert_eq!(host.off(), 0, "{what} dropped");
      let blocks = host.ed.page().expect("page").blocks;
      let place = |id: BlockId| blocks.iter().position(|b| b.id == id).expect("block");
      assert!(place(ids[1]) > place(ids[8]), "{what} on top");
      host.undo();
      assert_eq!(host.off(), 0, "{what} taken back");
      host.ed.redo().expect("redo");
      host.apply();
      assert_eq!(host.off(), 0, "{what} dropped again");
      host.undo();
      assert!(!host.wanted, "{what}: no page is asked for");
      // the page is prepared while they are on top
      host.ed.redo().expect("redo");
      host.apply();
      host.wanted = true;
      host.background(0);
      assert_eq!(host.off(), 0);
      host.undo();
      if what != "all" {
        assert!(host.wanted, "ink is drawn at once where the picture was");
      }
      host.background(0);
      assert_eq!(host.off(), 0, "{what} taken back, then a pause");
      assert_eq!(host.at_once, 0, "{what}: a page is prepared at once");
      host.wanted = true;
      host.background(0);
    }
    assert!(shown(&gpu, &mut host.canvas, &host.assets) == start, "as at the start");
  }
}

/// An added stroke above two neighbours stays above both when they come back in one step.
#[test]
fn neighbours_that_come_back_together_stay_below_a_moved_stroke() {
  let Some(gpu) = gpu() else { return };
  let ink = bars(4);
  let ids: Vec<_> = ink.iter().map(|s| s.id).collect();
  let (mut host, layer) = Host::with_ink(&gpu, ink);
  let item = |i: usize| Item::Stroke(layer, ids[i]);
  host.ed.set_tool(Tool::Lasso).expect("tool");
  let mut off = Vec::new();
  host.shift(vec![item(3)]);
  off.push(host.off());
  host.erase(vec![item(1), item(2)]);
  off.push(host.off());
  host.shift(vec![item(3)]);
  off.push(host.off());
  host.undo();
  off.push(host.off());
  host.undo();
  off.push(host.off());
  assert_eq!(off, [0; 5], "moved, erased, moved, undone, undone");
  assert!(!host.wanted, "nothing asks for a page");
}

/// Another device's stroke comes with a new page: writing on top of it meanwhile does not hold that page back.
#[test]
fn writing_does_not_hold_back_a_page_on_its_way() {
  let Some(gpu) = gpu() else { return };
  let (mut host, _) = Host::with_ink(&gpu, bars(2));
  for i in 0..2 {
    host.write(200.0 + i as f32 * 30.0, i);
  }
  let mut other = host.other_device();
  let last = strokes(&other).pop().and_then(|mut l| l.pop()).expect("stroke");
  other.set_tool(Tool::Lasso).expect("tool");
  other.select(vec![last]);
  other.delete_selection().expect("delete");
  sync(&other, &mut host.ed);
  host.apply();
  host.wanted = true;
  host.background(0);
  other.undo().expect("undo");
  sync(&other, &mut host.ed);
  host.apply();
  host.background(3);
  let (arrived, asked) = (host.arrived, host.asked);
  for i in 0..6 {
    host.write(20.0 + i as f32 * 12.0, 10 + i);
    host.background(3);
  }
  assert!(
    host.arrived > arrived,
    "no page within 6 strokes, asked for {} more",
    host.asked - asked
  );
  assert_eq!(host.off(), 0);
}

/// Many strokes that came back all over the page wait on top for a page: typing meanwhile does not begin it again.
#[test]
fn title_layout_replaces_only_the_header_and_matches_a_prepared_page() {
  let Some(gpu) = gpu() else { return };
  let mut page = Page::new("");
  page.created_ms = Some(0);
  page.blocks.push(layer(
    Point::ZERO,
    vec![bar(Point::new(40.0, 100.0), Point::new(220.0, 160.0), Color::BLACK)],
  ));
  let mut host = Host::new(
    &gpu,
    page.clone(),
    Notebook::new("t"),
    MemoryAssetStore::new(),
    usize::MAX,
  );
  let key = BlockId::new();
  let context = host.ed.page_context();
  for title in ["", "A long title crossing the end of the rule", "one", ""] {
    let h = PageHeader {
      page: page.id,
      title: title.into(),
      created_ms: page.created_ms,
      editing: Some(key),
    };
    host.canvas.update_header(&gpu.0, &gpu.1, &context, &h, "Untitled");
    let r = host.canvas.caret_rect(key, 0, 0).unwrap();
    assert_eq!(r.origin.x, 36.0);
    assert_eq!(host.canvas.title_hit(Point::new(36.0, 26.0), 0.0).unwrap().offset, 0);
    let pixels = shown(&gpu, &mut host.canvas, &host.assets);
    if title.is_empty() {
      continue;
    }
    page.title = title.into();
    let mut other = Host::new(
      &gpu,
      page.clone(),
      Notebook::new("t"),
      MemoryAssetStore::new(),
      usize::MAX,
    );
    assert!(pixels == shown(&gpu, &mut other.canvas, &other.assets));
  }
}

#[test]
fn typing_does_not_restart_a_page_that_strokes_wait_for() {
  let Some(gpu) = gpu() else { return };
  for n in [60, 600] {
    let mut page = Page::new("");
    page.blocks.push(layer(Point::ZERO, {
      let mut r = Rng(5);
      (0..n).map(|_| r.stroke()).collect()
    }));
    let (id, ids) = (page.blocks[0].id, page.blocks[0].clone());
    let BlockContent::Ink(ink) = ids.content else {
      unreachable!()
    };
    let mut host = Host::new(&gpu, page, Notebook::new("t"), MemoryAssetStore::new(), usize::MAX);
    host.ed.set_tool(Tool::Lasso).expect("tool");
    host.erase(ink.strokes.iter().step_by(2).map(|s| Item::Stroke(id, s.id)).collect());
    host.wanted = true;
    host.background(0);
    host.undo();
    assert!(host.wanted, "{n} strokes: a page is asked for");
    host.background(4);
    let asked = host.asked;
    host.ed.set_tool(Tool::Text).expect("tool");
    host.ed.text_click(Point::new(300.0, 20.0)).expect("click");
    for letter in ["a", "b", "c", "d", "e"] {
      host.ed.text_insert(letter).expect("type");
      host.apply();
      host.background(4);
    }
    assert_eq!(host.asked, asked, "{n} strokes: the page was begun again");
    assert!(host.on_its_way.is_none(), "{n} strokes: the page is there");
    assert_eq!(host.off(), 0);
  }
}

/// What the canvas can only move with the whole page (M10-23).
#[test]
fn the_selection_outline_stays_with_a_moved_block() {
  let Some(gpu) = gpu() else { return };
  let (page, nb, assets) = random_page(&mut Rng(0x5eed));
  let blocks: Vec<_> = page.blocks.iter().filter(|b| b.anchor.is_none()).cloned().collect();
  let mut host = Host::new(&gpu, page, nb, assets, usize::MAX);
  let mut pdf_pages = 0;
  for b in blocks {
    if matches!(b.content, BlockContent::Ink(_)) {
      continue;
    }
    pdf_pages += matches!(b.content, BlockContent::PdfPage(_)) as usize;
    host.ed.select(vec![Item::Block(b.id)]);
    let outline = |h: &mut Host| h.ed.selection_bounds().expect("bounds").expect("selected");
    let before = outline(&mut host);
    for n in 1..=2 {
      host.ed.move_selection(30.0, 40.0).expect("move");
      host.apply();
      let now = outline(&mut host);
      let by = (now.origin.x - before.origin.x, now.origin.y - before.origin.y);
      let n = n as f32;
      assert!(
        (by.0 - 30.0 * n).abs() < 0.01 && (by.1 - 40.0 * n).abs() < 0.01,
        "{by:?} after {n}"
      );
    }
    host.undo();
    host.undo();
    host.ed.select(vec![Item::Block(b.id)]);
    assert_eq!(outline(&mut host), before);
    host.background(0);
    assert_eq!(outline(&mut host), before);
  }
  assert!(pdf_pages > 0);
}
