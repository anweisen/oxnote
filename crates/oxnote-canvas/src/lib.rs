//! Renders one page of the oxnote model with wgpu: ink, rich text, images, attachments and PDF page previews.
//!
//! No windowing: a host hands in a device, a queue and a target texture view. Page content is uploaded once per
//! [`Canvas::set_page`]; [`Canvas::render`] only updates the view transform and text glyphs.

mod background;
pub mod detail;
mod fonts;
mod header;
mod images;
pub mod ink_tiles;
pub mod nav;
mod owners;
mod pdf;
mod render;
mod scene;
mod shape;
mod view;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use oxnote_core::{
  AssetId, AssetSource, BlockContent, BlockId, ContentHash, InkTool, Page, PageContext, Point, Rect, Size, Stroke,
  StrokeId, TextItem,
};

pub use header::{HeaderDate, HeaderDateFormat, format_header_date};
pub use images::{MAX_IMAGE_PIXELS, MAX_TEXTURE_SIDE, image_size};
pub use nav::Navigator;
pub use pdf::{PdfTileKey, PdfTileRequest, TILE_PX};
pub use scene::resolve_origins;
pub use view::{PX_PER_PT, View, start_origin};

use crate::fonts::Fonts;
use crate::images::Decoded;
use crate::ink_tiles::INK_TILE_THRESHOLD_SHAPES;
use crate::render::{Renderer, log_error};
use crate::scene::{ImageInfo, Scene, StrokeLevels, StrokeShapes};
use crate::shape::Shape;

/// A stroke's instance ranges with its instances per level.
type LiftedShapes = (StrokeShapes, [Vec<Shape>; detail::LEVELS]);

/// Options for [`Canvas::with_options`].
#[derive(Clone, Copy, Debug)]
pub struct CanvasOptions {
  /// Use installed fonts for families a page names. Without, all text uses the bundled Noto Sans, which makes
  /// rendering identical on every machine (golden tests). Always off on the web.
  pub system_fonts: bool,
  /// Formats the page header's created date. Hosts that know the user's locale and time zone set it; the default is
  /// [`format_header_date`] (English, UTC).
  pub header_date: HeaderDateFormat,
}

impl Default for CanvasOptions {
  fn default() -> Self {
    Self {
      system_fonts: !cfg!(target_arch = "wasm32"),
      header_date: format_header_date,
    }
  }
}

/// Images are decoded at most this many pixels per point of the size they are shown at: sharp up to about 150 % zoom on
/// a 2x display, and a 24 MP photo shown 400 pt wide costs 1600 px instead of 4096.
pub const DECODE_PX_PER_PT: f32 = 4.0;

/// Image texture bytes a frame uploads by default: about 10 ms of copying on a laptop iGPU.
pub const DEFAULT_UPLOAD_BUDGET: u64 = 32 * 1024 * 1024;

pub struct Canvas {
  renderer: Renderer,
  fonts: Fonts,
  prep: Prep,
  scene: Option<Scene>,
  /// Strokes added since the page was uploaded, in insertion order.
  added: Vec<Added>,
  /// Strokes lifted for a drag ([`Canvas::lift`]): hidden where the page draws them.
  lifted: HashSet<(BlockId, StrokeId)>,
  /// The lifted strokes themselves: the page's CPU shapes are gone after the upload, so a restoring
  /// [`Canvas::unlift`] expands these again.
  lifted_strokes: Vec<(BlockId, Point, Stroke)>,
  /// The lifted strokes as the page prepared during the lift has them (a sync may have changed them), with their
  /// instances; a restoring [`Canvas::unlift`] writes these instead.
  lifted_current: HashMap<(BlockId, StrokeId), LiftedShapes>,
  /// Image bytes uploaded per frame, see [`Canvas::set_upload_budget`].
  upload_budget: u64,
  /// Offscreen texture and readback buffer of `render_to_rgba`, kept while the size stays.
  readback: Option<Readback>,
  /// Decoded images of the last page `set_page` prepared.
  images: ImageCache,
}

struct Added {
  key: (BlockId, StrokeId),
  highlighter: bool,
  /// Lifted: drawn by the lifted overlay instead.
  hidden: bool,
  shapes: Vec<Shape>,
}

struct Readback {
  texture: wgpu::Texture,
  buffer: wgpu::Buffer,
  size: (u32, u32),
  row: u32,
}

impl Canvas {
  pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
    Self::with_options(device, queue, format, CanvasOptions::default())
  }

  pub fn with_options(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    options: CanvasOptions,
  ) -> Self {
    Self {
      renderer: Renderer::new(device, queue, format),
      fonts: Fonts::new(options.system_fonts),
      prep: Prep {
        max_side: MAX_TEXTURE_SIDE.min(device.limits().max_texture_dimension_2d),
        srgb: format.is_srgb(),
        header_date: options.header_date,
        ink_tile_threshold: INK_TILE_THRESHOLD_SHAPES,
      },
      scene: None,
      added: Vec::new(),
      lifted: HashSet::new(),
      lifted_strokes: Vec::new(),
      lifted_current: HashMap::new(),
      readback: None,
      upload_budget: DEFAULT_UPLOAD_BUDGET,
      images: ImageCache::default(),
    }
  }

  /// The target format this canvas renders to.
  pub fn format(&self) -> wgpu::TextureFormat {
    self.renderer.format()
  }

  /// Upload a page: geometry and textures stay on the GPU until the next `set_page`. Decodes images and shapes text
  /// on the calling thread; [`Canvas::preparer`] and [`Canvas::set_prepared`] move that work to another thread.
  pub fn set_page(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    page: &Page,
    context: &impl PageContext,
    assets: &dyn AssetSource,
  ) {
    let prepared = prepare(&mut self.fonts, self.prep, page, context, assets, &mut self.images);
    self.set_prepared(device, queue, prepared);
  }

  /// A [`PagePreparer`] for this canvas, to run the CPU half of `set_page` on a worker thread.
  pub fn preparer(&self) -> PagePreparer {
    PagePreparer {
      fonts: self.fonts.fork(),
      prep: self.prep,
      images: ImageCache::default(),
    }
  }

  /// Upload a page prepared by this canvas's [`PagePreparer`]; only creates buffers and textures.
  ///
  /// A page prepared for another canvas still uploads, but its text may draw with the wrong fonts: an error is
  /// logged.
  pub fn set_prepared(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, prepared: PreparedPage) {
    if prepared.fonts_key != self.fonts.key {
      log_error("set_prepared: page was prepared with another canvas's preparer");
    }
    self.renderer.upload(device, &prepared.scene, prepared.decoded);
    // pages with few images are complete at once; heavier ones continue in the next frames, visible images first
    self
      .renderer
      .upload_images(device, queue, self.upload_budget, &HashSet::new());
    let mut scene = prepared.scene;
    self.lifted_current = self
      .lifted
      .iter()
      .filter_map(|k| Some((*k, scene.stroke_levels(k)?)))
      .collect();
    scene.drop_cpu_shapes();
    self.scene = Some(scene);
    self.added.clear();
    // prepared before the drop: the lifted strokes are still drawn by the lifted overlay
    self.hide_lifted(device, queue);
  }

  /// Drop the current page; `render` then only clears to the background.
  pub fn clear_page(&mut self) {
    self.scene = None;
    self.added.clear();
    self.lifted.clear();
    self.lifted_strokes.clear();
    self.lifted_current.clear();
    self.renderer.clear_page();
  }

  /// Content bounds of the current page in points.
  pub fn page_bounds(&self) -> Option<Rect> {
    self.scene.as_ref()?.bounds
  }

  /// The text caret before character `offset` of top-level paragraph `item` of text block `block`: a zero-width
  /// rectangle in page points, as laid out by the last prepared page.
  pub fn caret_rect(&self, block: BlockId, item: usize, offset: usize) -> Option<Rect> {
    self.scene.as_ref()?.caret_rect(block, item, offset)
  }

  /// Paragraph (top-level item index) and character offset of text block `block` nearest to page point `p`.
  pub fn text_hit(&self, block: BlockId, p: Point) -> Option<(usize, usize)> {
    self.scene.as_ref()?.text_hit(block, p)
  }

  /// Page rectangle of every top-level block of the current page, as laid out (text height included).
  pub fn block_rects(&self) -> Option<&HashMap<BlockId, Rect>> {
    Some(&self.scene.as_ref()?.blocks)
  }

  /// Stop drawing strokes of the current page without preparing it again.
  pub fn remove_strokes(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, strokes: &[(BlockId, StrokeId)]) {
    let Some(scene) = &mut self.scene else { return };
    self.renderer.invalidate();
    let mut hidden = Vec::new();
    let before = self.added.len();
    for key in strokes {
      if let Some(shapes) = scene.strokes.remove(key) {
        hidden.push(shapes);
        scene.hidden_strokes.insert(*key);
      }
      self.added.retain(|a| a.key != *key);
    }
    self.renderer.hide(queue, &hidden);
    if self.added.len() != before {
      self.upload_added(device, queue);
    }
  }

  /// Draw strokes of ink block `block` (block coordinates, block origin `origin` on the page) without preparing the
  /// page again. They draw above everything already on the page until the next `set_page`/`set_prepared`; a stroke
  /// id that is already shown is replaced.
  pub fn add_strokes(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    block: BlockId,
    origin: Point,
    strokes: &[Stroke],
  ) {
    if self.scene.is_none() || strokes.is_empty() {
      return;
    }
    let keys: Vec<_> = strokes.iter().map(|s| (block, s.id)).collect();
    self.remove_strokes(device, queue, &keys);
    let scene = self.scene.as_mut().expect("scene");
    scene.ink_origins.entry(block).or_insert(origin);
    for stroke in strokes {
      let mut shapes = Vec::new();
      shape::expand_stroke(stroke, origin, &mut shapes);
      for s in &shapes {
        let b = s.bounds();
        scene.bounds = Some(scene.bounds.map_or(b, |r| r.union(&b)));
      }
      self.added.push(Added {
        key: (block, stroke.id),
        highlighter: stroke.tool == InkTool::Highlighter,
        hidden: self.lifted.contains(&(block, stroke.id)),
        shapes,
      });
    }
    self.upload_added(device, queue);
    self.renderer.invalidate();
  }

  /// Lift `strokes` (block, page origin of the block, stroke) for a drag: they stop drawing where they are (the page
  /// at every level of detail, or strokes added since the upload) and draw once more from the lifted overlay, above
  /// the page, moved by [`Canvas::set_lift_offset`], so each move of the drag costs one uniform write. Strokes that
  /// were lifted before are shown again first.
  pub fn lift(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, strokes: &[(BlockId, Point, Stroke)]) {
    self.unlift(device, queue, true);
    if self.scene.is_none() || strokes.is_empty() {
      return;
    }
    self.lifted = strokes.iter().map(|(b, _, s)| (*b, s.id)).collect();
    self.lifted_strokes = strokes.to_vec();
    self.hide_lifted(device, queue);
    let (mut ink, mut highlighter) = (Vec::new(), Vec::new());
    for (_, origin, stroke) in strokes {
      let out = if stroke.tool == InkTool::Highlighter {
        &mut highlighter
      } else {
        &mut ink
      };
      shape::expand_stroke(stroke, *origin, out);
    }
    self.renderer.set_lifted(device, queue, &mut ink, &highlighter);
  }

  /// Draws the lifted strokes moved by `offset` page points.
  pub fn set_lift_offset(&mut self, queue: &wgpu::Queue, offset: Point) {
    self.renderer.set_lift_offset(queue, offset);
  }

  /// Ends a lift. With `restore` the lifted strokes draw where they were again (a drop that moved nothing, or a
  /// cancelled drag); without, they stay hidden until the host replaces them (the editor's move delta).
  pub fn unlift(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, restore: bool) {
    if self.lifted.is_empty() {
      return;
    }
    let keys = std::mem::take(&mut self.lifted);
    let lifted = std::mem::take(&mut self.lifted_strokes);
    let mut current = std::mem::take(&mut self.lifted_current);
    self.renderer.set_lifted(device, queue, &mut [], &[]);
    if !restore {
      self.added.retain(|a| !keys.contains(&a.key));
      return;
    }
    if let Some(scene) = &mut self.scene {
      // expanded like `Scene::build` did, at the origin it used
      let mut levels = StrokeLevels::default();
      let mut writes = Vec::new();
      for (block, origin, stroke) in &lifted {
        let key = (*block, stroke.id);
        let Some(shapes) = scene.strokes.get(&key) else {
          continue;
        };
        scene.hidden_strokes.remove(&key);
        if let Some(shapes) = current.remove(&key) {
          writes.push(shapes);
          continue;
        }
        let origin = scene.ink_origins.get(block).copied().unwrap_or(*origin);
        levels.expand(stroke, origin, true);
        writes.push((shapes.clone(), levels.out.clone()));
      }
      self.renderer.restore(queue, &writes);
    }
    if self.added.iter().any(|a| a.hidden) {
      self.added.iter_mut().for_each(|a| a.hidden = false);
      self.upload_added(device, queue);
    }
  }

  /// Whether strokes are lifted ([`Canvas::lift`]).
  pub fn is_lifted(&self) -> bool {
    !self.lifted.is_empty()
  }

  /// Whether strokes are lifted and every lifted stroke appears in `keys` (e.g. a move delta replacing them all, so
  /// [`Canvas::unlift`] can skip restoring the hidden originals).
  pub fn lift_covered_by(&self, keys: &[(BlockId, StrokeId)]) -> bool {
    if self.lifted.is_empty() || keys.len() < self.lifted.len() {
      return false;
    }
    let set: HashSet<(BlockId, StrokeId)> = keys.iter().copied().collect();
    self.lifted.iter().all(|k| set.contains(k))
  }

  /// Hides the lifted strokes in the uploaded page and among the added ones.
  fn hide_lifted(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
    let Some(scene) = &mut self.scene else { return };
    if self.lifted.is_empty() {
      return;
    }
    let ranges: Vec<_> = self
      .lifted
      .iter()
      .filter_map(|k| scene.strokes.get(k).cloned())
      .collect();
    scene.hidden_strokes.extend(self.lifted.iter().copied());
    self.renderer.hide(queue, &ranges);
    let mut changed = false;
    for a in &mut self.added {
      let hidden = self.lifted.contains(&a.key);
      changed |= a.hidden != hidden;
      a.hidden = hidden;
    }
    if changed {
      self.upload_added(device, queue);
    }
  }

  /// Whether images of the page are still being uploaded (a few per frame, visible ones first; until then they draw
  /// nothing), or the last frame drew ink of a tile still to upload at a coarser level. Hosts keep requesting frames
  /// while this is true.
  pub fn is_loading(&self) -> bool {
    self.renderer.images_pending() || self.renderer.ink_missing()
  }

  /// GPU memory for full-detail ink tiles of huge pages ([`ink_tiles`]); tiles drawn in the current frame stay even
  /// above it. Default [`ink_tiles::DEFAULT_INK_GPU_BUDGET`].
  pub fn set_ink_budget(&mut self, bytes: u64) {
    self.renderer.set_ink_budget(bytes);
  }

  /// Test hook: pages with more full-detail ink segments than this are tiled; applies to pages prepared afterwards,
  /// also by preparers made afterwards.
  #[doc(hidden)]
  pub fn set_ink_tile_threshold(&mut self, shapes: usize) {
    self.prep.ink_tile_threshold = shapes;
  }

  /// Test hook: ink tile bytes uploaded per frame, see [`ink_tiles::DEFAULT_INK_UPLOAD_BUDGET`].
  #[doc(hidden)]
  pub fn set_ink_upload_budget(&mut self, bytes: u64) {
    self.renderer.ink_upload_budget = bytes;
  }

  /// Test hook: bytes of CPU shape copies the current page still holds (0 once uploaded).
  #[doc(hidden)]
  pub fn cpu_shape_bytes(&self) -> usize {
    self.scene.as_ref().map_or(0, Scene::cpu_shape_bytes)
  }

  /// Test hook: bytes of the compact CPU source of full-detail ink tiles.
  #[doc(hidden)]
  pub fn ink_tile_cpu_bytes(&self) -> usize {
    self.scene.as_ref().map_or(0, |s| s.ink.cpu_bytes())
  }

  /// Test hook: full-detail ink tiles uploaded.
  #[doc(hidden)]
  pub fn ink_tiles_resident(&self) -> usize {
    self.renderer.ink_tiles_resident()
  }

  /// Image bytes uploaded per `render` (at least one image), so `set_prepared` of an image-heavy page does not block
  /// the UI thread. Default [`DEFAULT_UPLOAD_BUDGET`]; `u64::MAX` uploads everything in the next frame.
  pub fn set_upload_budget(&mut self, bytes: u64) {
    self.upload_budget = bytes;
  }

  /// Number of strokes drawn on top of the page since it was uploaded. Hosts prepare the page again in the
  /// background when this grows, so z-order and memory stay exact.
  pub fn added_strokes(&self) -> usize {
    self.added.len()
  }

  /// Strokes in progress, in page coordinates, drawn above everything; replaces the previous wet strokes. Only these
  /// are uploaded, so calling it on every input event is cheap.
  pub fn set_wet(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, strokes: &[Stroke]) {
    let (mut ink, mut highlighter) = (Vec::new(), Vec::new());
    for stroke in strokes {
      let out = if stroke.tool == InkTool::Highlighter {
        &mut highlighter
      } else {
        &mut ink
      };
      shape::expand_stroke(stroke, Point::ZERO, out);
    }
    self.renderer.set_wet(device, queue, &mut ink, &highlighter);
  }

  /// Test hook: binds at most `bytes` of ink per storage window (capped at the device limit), so small pages take
  /// the multi-window path. Applies to ink buffers created afterwards; call it before the first `set_page`.
  #[doc(hidden)]
  pub fn set_owner_window_bytes(&mut self, bytes: u64) {
    self.renderer.set_owner_window_bytes(bytes);
  }

  /// Test hook: storage bind groups created for ink so far (0 without per-stroke coverage).
  #[doc(hidden)]
  pub fn owner_bind_groups_built(&self) -> u64 {
    self.renderer.owner_bind_groups_built()
  }

  /// Test hook: draw ink at this level of detail (0 = full) whatever the zoom; `None` picks it by zoom.
  #[doc(hidden)]
  pub fn set_detail_level(&mut self, level: Option<usize>) {
    self.renderer.set_detail_level(level);
  }

  /// Test hook: full page renders so far (frames not drawn from the page cache).
  #[doc(hidden)]
  pub fn page_renders(&self) -> u64 {
    self.renderer.page_renders()
  }

  fn upload_added(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
    let (mut ink, mut highlighter) = (Vec::new(), Vec::new());
    for a in self.added.iter().filter(|a| !a.hidden) {
      if a.highlighter {
        highlighter.extend_from_slice(&a.shapes);
      } else {
        ink.extend_from_slice(&a.shapes);
      }
    }
    self.renderer.set_delta(device, queue, &mut ink, &highlighter);
  }

  /// Draw the page. PDF pages draw from tiles the host renders: after a frame, [`Canvas::take_pdf_requests`] lists
  /// missing ones; until they arrive a page shows its thumbnail, preview or placeholder.
  pub fn render(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::TextureView, view: &View) {
    if let Some(scene) = &self.scene
      && self.renderer.images_pending()
    {
      let visible = view.visible();
      let first: HashSet<usize> = scene
        .images
        .iter()
        .filter(|q| render::intersects(q.rect, visible))
        .map(|q| q.texture)
        .collect();
      self.renderer.upload_images(device, queue, self.upload_budget, &first);
    }
    let tiles = &mut self.renderer.pdf_tiles;
    tiles.begin_frame();
    let mut draws = Vec::new();
    // a tile still to come (requested now or earlier, not failed) changes the page when it arrives
    let mut pdf_missing = false;
    if let Some(scene) = &self.scene {
      let visible = view.visible();
      let bucket = pdf::bucket_for(view.px_per_pt());
      for slot in &scene.pdf {
        let mut list = Vec::new();
        let sharp = pdf::tiles(slot, bucket, visible);
        if sharp.is_empty() {
          draws.push(list);
          continue;
        }
        let mut complete = true;
        for (req, rect) in &sharp {
          let have = tiles.want(req).is_some();
          complete &= have;
          pdf_missing |= !have && !tiles.is_failed(&req.key);
          list.push((*rect, req.key));
        }
        if !complete && bucket != pdf::THUMB_BUCKET {
          // the thumbnail covers what is still missing; it goes below the sharp tiles
          let thumbs = pdf::tiles(slot, pdf::THUMB_BUCKET, slot.rect);
          let mut have = Vec::new();
          for (req, rect) in &thumbs {
            if tiles.want(req).is_some() {
              have.push((*rect, req.key));
            } else {
              pdf_missing |= !tiles.is_failed(&req.key);
            }
          }
          list.splice(0..0, have);
        }
        draws.push(list);
      }
    }
    self.renderer.render(
      device,
      queue,
      target,
      view,
      self.scene.as_ref(),
      &mut self.fonts,
      &draws,
      pdf_missing,
    );
    self.renderer.pdf_tiles.evict();
  }

  /// PDF tiles the last `render` was missing, thumbnails first. Render each with the host's PDF library
  /// (`oxnote_pdf::PdfFile::render(index, RenderRequest { scale, region: Some(region), .. })`), off the UI thread,
  /// and hand it back with [`Canvas::set_pdf_tile`] or [`Canvas::pdf_tile_failed`]; requests taken are not repeated.
  pub fn take_pdf_requests(&mut self) -> Vec<PdfTileRequest> {
    self.renderer.pdf_tiles.take_requests()
  }

  /// A rendered tile: premultiplied RGBA8 rows of `size` pixels. Ask for a redraw afterwards.
  pub fn set_pdf_tile(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    key: PdfTileKey,
    size: (u32, u32),
    rgba: &[u8],
  ) {
    if size.0 == 0 || size.1 == 0 || rgba.len() as u64 != u64::from(size.0) * u64::from(size.1) * 4 {
      log_error("set_pdf_tile: bitmap size does not match its pixels");
      self.pdf_tile_failed(key);
      return;
    }
    self.renderer.upload_tile(device, queue, key, size, rgba);
  }

  /// The PDF's bytes are not there yet (a sync client is still delivering them): the tile is requested again in a
  /// later frame.
  pub fn pdf_tile_unavailable(&mut self, key: PdfTileKey) {
    self.renderer.pdf_tiles.retry(key);
    self.renderer.invalidate();
  }

  /// The host could not render this tile; it is not requested again.
  pub fn pdf_tile_failed(&mut self, key: PdfTileKey) {
    self.renderer.pdf_tiles.fail(key);
    self.renderer.invalidate();
  }

  /// Texture memory for PDF tiles; least recently drawn tiles beyond it are dropped. Default 256 MB.
  pub fn set_pdf_budget(&mut self, bytes: u64) {
    self.renderer.pdf_tiles.budget = bytes;
  }

  /// Bytes of PDF tiles currently uploaded.
  pub fn pdf_cache_bytes(&self) -> u64 {
    self.renderer.pdf_tiles.bytes()
  }

  /// Bytes of image textures currently uploaded on the GPU.
  pub fn image_cache_bytes(&self) -> u64 {
    self.renderer.image_cache_bytes()
  }

  /// Bytes of ink and shape GPU buffers currently allocated.
  pub fn ink_gpu_bytes(&self) -> u64 {
    self.renderer.ink_gpu_bytes()
  }
}

/// The CPU half of [`Canvas::set_page`] (image decoding, text shaping, geometry), for a worker thread. Get one from
/// [`Canvas::preparer`] and keep it: it holds a copy of the canvas's font state, so later pages shape faster, and the
/// decoded images of the last page, so preparing it again after an edit does not decode them again.
pub struct PagePreparer {
  fonts: Fonts,
  prep: Prep,
  images: ImageCache,
}

impl PagePreparer {
  /// Decodes the page's images (in parallel on native targets) and lays out its content.
  pub fn prepare(&mut self, page: &Page, context: &impl PageContext, assets: &dyn AssetSource) -> PreparedPage {
    prepare(&mut self.fonts, self.prep, page, context, assets, &mut self.images)
  }
}

/// Decoded images (or failed decodes) of the last prepared page by content and decode size. Assets are immutable
/// files named by their hash, so a hit is always current; what the next page does not use is dropped.
#[derive(Default)]
struct ImageCache(HashMap<(ContentHash, u32), Option<Decoded>>);

/// A page ready for [`Canvas::set_prepared`]: decoded images and laid-out content, no GPU resources.
pub struct PreparedPage {
  scene: Scene,
  decoded: Vec<Decoded>,
  fonts_key: u64,
}

impl PreparedPage {
  /// Content bounds in points, as [`Canvas::page_bounds`] reports them after upload.
  pub fn bounds(&self) -> Option<Rect> {
    self.scene.bounds
  }

  /// Test hook: bytes of the shapes to upload; a tiled page holds no full-detail ink here.
  #[doc(hidden)]
  pub fn cpu_shape_bytes(&self) -> usize {
    self.scene.cpu_shape_bytes()
  }
}

/// Settings of a canvas that page preparation needs.
#[derive(Clone, Copy)]
struct Prep {
  max_side: u32,
  srgb: bool,
  header_date: HeaderDateFormat,
  ink_tile_threshold: usize,
}

fn prepare(
  fonts: &mut Fonts,
  prep: Prep,
  page: &Page,
  context: &dyn PageContext,
  assets: &dyn AssetSource,
  cache: &mut ImageCache,
) -> PreparedPage {
  // per asset the largest side it is shown at; `None` once any use has no known size
  let mut shown: Vec<(AssetId, Option<f32>)> = Vec::new();
  for (id, side) in image_assets(page) {
    match shown.iter_mut().find(|(a, _)| *a == id) {
      Some((_, s)) => *s = s.zip(side).map(|(a, b)| a.max(b)),
      None => shown.push((id, side)),
    }
  }
  let mut used = Vec::new();
  let mut kept = HashMap::new();
  let mut sources = Vec::new();
  let mut source_keys = Vec::new();
  for (id, side) in shown {
    let Some(asset) = context.asset(id) else { continue };
    let cap = side.map_or(prep.max_side, |s| {
      ((s * DECODE_PX_PER_PT).ceil() as u32).clamp(1, prep.max_side)
    });
    let key = (asset.hash, cap);
    if let Some(d) = cache.0.remove(&key) {
      kept.insert(key, d);
    } else if !kept.contains_key(&key) && !source_keys.contains(&key) {
      let Some(bytes) = assets.asset_bytes(&asset.hash) else {
        continue;
      };
      sources.push((id, bytes, cap));
      source_keys.push(key);
    }
    used.push((id, key));
  }
  kept.extend(source_keys.into_iter().zip(decode_all(&sources, prep.srgb)));
  cache.0 = kept;
  let mut decoded = Vec::new();
  let mut infos = HashMap::new();
  for (id, key) in used {
    let Some(Some(d)) = cache.0.get(&key) else { continue };
    infos.insert(
      id,
      ImageInfo {
        texture: decoded.len(),
        size_px: d.source_size,
      },
    );
    decoded.push(d.clone());
  }
  let scene = Scene::build(page, context, fonts, &infos, prep.header_date, prep.ink_tile_threshold);
  PreparedPage {
    scene,
    decoded,
    fonts_key: fonts.key,
  }
}

/// Decodes every source, on up to 8 threads on native targets (largest first, so one big photo does not finish last).
fn decode_all(sources: &[(AssetId, Cow<'_, [u8]>, u32)], srgb: bool) -> Vec<Option<Decoded>> {
  let threads = if cfg!(target_arch = "wasm32") {
    1
  } else {
    std::thread::available_parallelism()
      .map_or(1, |n| n.get())
      .min(8)
      .min(sources.len())
  };
  if threads <= 1 {
    return sources
      .iter()
      .map(|(_, b, side)| images::decode(b, *side, srgb))
      .collect();
  }
  let mut order: Vec<usize> = (0..sources.len()).collect();
  order.sort_by_key(|&i| std::cmp::Reverse(sources[i].1.len()));
  let next = AtomicUsize::new(0);
  let mut out: Vec<Option<Decoded>> = (0..sources.len()).map(|_| None).collect();
  std::thread::scope(|s| {
    let workers: Vec<_> = (0..threads)
      .map(|_| {
        s.spawn(|| {
          let mut done = Vec::new();
          loop {
            let Some(&i) = order.get(next.fetch_add(1, Ordering::Relaxed)) else {
              break done;
            };
            done.push((i, images::decode(&sources[i].1, sources[i].2, srgb)));
          }
        })
      })
      .collect();
    for w in workers {
      for (i, d) in w.join().expect("image decode thread") {
        out[i] = d;
      }
    }
  });
  out
}

/// Every asset of a page that is drawn as an image: image blocks, inline images, PDF page previews.
/// Every image asset of a page with the longest side it is shown at in points, if known: the image's or the block's
/// size, inline images at most the wrap width of their text block (as the scene lays them out).
fn image_assets(page: &Page) -> Vec<(AssetId, Option<f32>)> {
  let longest = |s: Option<Size>| {
    s.filter(|s| s.width > 0.0 && s.height > 0.0)
      .map(|s| s.width.max(s.height))
  };
  let mut out = Vec::new();
  for block in &page.blocks {
    match &block.content {
      BlockContent::Image(i) => out.extend(i.asset.map(|a| (a, longest(i.size.or(block.size))))),
      BlockContent::PdfPage(p) => out.extend(p.preview.map(|a| (a, longest(p.size.or(block.size))))),
      BlockContent::Text(t) => {
        let wrap = block.size.map(|s| s.width).filter(|w| *w > 0.0);
        t.walk(&mut |item| {
          if let TextItem::Image(i) = item
            && let Some(a) = i.asset
          {
            let side = match (i.size.filter(|s| s.width > 0.0 && s.height > 0.0), wrap) {
              (Some(s), Some(w)) if s.width > w => Some(w.max(s.height * w / s.width)),
              (s, _) => longest(s),
            };
            out.push((a, side));
          }
        })
      }
      BlockContent::Ink(_) | BlockContent::File(_) => {}
    }
  }
  out
}

/// Offscreen helper for tests and the readback host: renders `view` and returns tightly packed RGBA8 rows
/// (`size_px.0 * size_px.1 * 4` bytes). The canvas format must be an 8-bit RGBA or BGRA format.
pub fn render_to_rgba(device: &wgpu::Device, queue: &wgpu::Queue, canvas: &mut Canvas, view: &View) -> Vec<u8> {
  // headless callers want the finished page, not the first frame of a progressive load
  let budget = std::mem::replace(&mut canvas.upload_budget, u64::MAX);
  let first = HashSet::new();
  while canvas.renderer.upload_images(device, queue, u64::MAX, &first) {}
  canvas.upload_budget = budget;
  let ink = std::mem::replace(&mut canvas.renderer.ink_upload_budget, u64::MAX);
  let out = readback(device, queue, canvas, view);
  canvas.renderer.ink_upload_budget = ink;
  out
}

/// Test hook: like [`render_to_rgba`], but one frame as a window would draw it, with the upload budgets as set.
#[doc(hidden)]
pub fn render_step_to_rgba(device: &wgpu::Device, queue: &wgpu::Queue, canvas: &mut Canvas, view: &View) -> Vec<u8> {
  readback(device, queue, canvas, view)
}

fn readback(device: &wgpu::Device, queue: &wgpu::Queue, canvas: &mut Canvas, view: &View) -> Vec<u8> {
  use wgpu::TextureFormat as F;
  let format = canvas.format();
  let bgra = match format {
    F::Rgba8Unorm | F::Rgba8UnormSrgb => false,
    F::Bgra8Unorm | F::Bgra8UnormSrgb => true,
    other => panic!("render_to_rgba: unsupported canvas format {other:?}"),
  };
  let (w, h) = (view.size_px.0.max(1), view.size_px.1.max(1));
  let view = View {
    size_px: (w, h),
    ..*view
  };
  if canvas.readback.as_ref().is_none_or(|r| r.size != (w, h)) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
      label: Some("oxnote offscreen"),
      size: wgpu::Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
      },
      mip_level_count: 1,
      sample_count: 1,
      dimension: wgpu::TextureDimension::D2,
      format,
      usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
      view_formats: &[],
    });
    let row = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("oxnote readback"),
      size: (row * h) as u64,
      usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
      mapped_at_creation: false,
    });
    canvas.readback = Some(Readback {
      texture,
      buffer,
      size: (w, h),
      row,
    });
  }
  let rb = canvas.readback.take().expect("readback resources");
  canvas.render(device, queue, &rb.texture.create_view(&Default::default()), &view);
  let (texture, buffer, row) = (&rb.texture, &rb.buffer, rb.row);
  let mut encoder = device.create_command_encoder(&Default::default());
  encoder.copy_texture_to_buffer(
    texture.as_image_copy(),
    wgpu::TexelCopyBufferInfo {
      buffer,
      layout: wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(row),
        rows_per_image: None,
      },
    },
    wgpu::Extent3d {
      width: w,
      height: h,
      depth_or_array_layers: 1,
    },
  );
  queue.submit([encoder.finish()]);
  let slice = buffer.slice(..);
  slice.map_async(wgpu::MapMode::Read, |_| {});
  let _ = device.poll(wgpu::PollType::wait_indefinitely());
  let mut out = Vec::with_capacity((w * h * 4) as usize);
  {
    let data = slice.get_mapped_range().expect("readback buffer mapped");
    for y in 0..h {
      let start = (y * row) as usize;
      out.extend_from_slice(&data[start..start + (w * 4) as usize]);
    }
  }
  buffer.unmap();
  canvas.readback = Some(rb);
  if bgra {
    for px in out.as_chunks_mut::<4>().0 {
      px.swap(0, 2);
    }
  }
  out
}

#[cfg(test)]
mod decode_cap_tests {
  use super::*;
  use oxnote_core::{Block, ImageContent, Paragraph, TextContent};

  #[test]
  fn shown_sizes_cap_decoding() {
    let (a, b, c) = (AssetId::new(), AssetId::new(), AssetId::new());
    let image = |asset, size| ImageContent {
      asset: Some(asset),
      size,
      ..Default::default()
    };
    let mut page = Page::new("t");
    page.blocks.push(Block::new(
      Point::ZERO,
      BlockContent::Image(image(a, Some(Size::new(100.0, 50.0)))),
    ));
    page
      .blocks
      .push(Block::new(Point::ZERO, BlockContent::Image(image(c, None))));
    let mut text = Block::new(
      Point::ZERO,
      BlockContent::Text(TextContent {
        items: vec![
          TextItem::Paragraph(Paragraph::default()),
          TextItem::Image(image(b, Some(Size::new(400.0, 300.0)))),
        ],
      }),
    );
    text.size = Some(Size::new(200.0, 0.0));
    page.blocks.push(text);
    let got = image_assets(&page);
    // a sized block; an inline image shrunk to its text block's width; an image of unknown size is not capped
    assert_eq!(got, vec![(a, Some(100.0)), (c, None), (b, Some(200.0))]);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{AssetStore, Block, ImageContent, MemoryAssetStore, Notebook, PageId};
  use std::sync::Arc;

  fn image_page(nb: &mut Notebook, store: &mut MemoryAssetStore, side: u32) -> Page {
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(side, side, image::Rgba([0, 0, 0, 255]))
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    let size = png.len() as u64;
    let asset = nb.add_asset(store.put(png), size, "image/png".into(), None);
    let block = Block::new(
      Point::new(0.0, 0.0),
      BlockContent::Image(ImageContent {
        asset: Some(asset),
        size: Some(Size::new(side as f32, side as f32)),
        ..Default::default()
      }),
    );
    Page {
      id: PageId::new(),
      title: String::new(),
      level: 0,
      created_ms: None,
      modified_ms: None,
      author: None,
      background: None,
      blocks: vec![block],
    }
  }

  fn prepare_with(
    fonts: &mut Fonts,
    cache: &mut ImageCache,
    page: &Page,
    nb: &Notebook,
    store: &MemoryAssetStore,
  ) -> PreparedPage {
    let prep = Prep {
      max_side: MAX_TEXTURE_SIDE,
      srgb: true,
      header_date: format_header_date,
      ink_tile_threshold: INK_TILE_THRESHOLD_SHAPES,
    };
    prepare(fonts, prep, page, nb, store, cache)
  }

  #[test]
  fn preparing_a_page_again_reuses_its_decoded_images() {
    let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
    let page = image_page(&mut nb, &mut store, 8);
    let other = image_page(&mut nb, &mut store, 9);
    let (mut fonts, mut cache) = (Fonts::new(false), ImageCache::default());
    let first = prepare_with(&mut fonts, &mut cache, &page, &nb, &store);
    let again = prepare_with(&mut fonts, &mut cache, &page, &nb, &store);
    assert_eq!(first.decoded.len(), 1);
    assert!(
      Arc::ptr_eq(&first.decoded[0].levels, &again.decoded[0].levels),
      "decoded once"
    );
    let switched = prepare_with(&mut fonts, &mut cache, &other, &nb, &store);
    assert_eq!(switched.decoded[0].source_size, (9, 9));
    assert_eq!(cache.0.len(), 1, "images of the previous page are dropped");
    let back = prepare_with(&mut fonts, &mut cache, &page, &nb, &store);
    assert!(!Arc::ptr_eq(&first.decoded[0].levels, &back.decoded[0].levels));
    assert_eq!(back.decoded[0].levels[0], first.decoded[0].levels[0]);
  }
}
