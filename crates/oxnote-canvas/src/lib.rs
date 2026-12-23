//! Renders one page of the oxnote model with wgpu: ink, rich text, images, attachments and PDF page previews.
//!
//! No windowing: a host hands in a device, a queue and a target texture view. Page content is uploaded once per
//! [`Canvas::set_page`]; [`Canvas::render`] only updates the view transform and text glyphs.

mod background;
pub mod detail;
mod fonts;
mod gpu_timer;
mod header;
mod images;
pub mod ink_tiles;
pub mod nav;
mod owners;
pub mod pdf;
mod preview;
mod render;
mod scene;
mod shape;
mod tip_pace;
mod view;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use oxnote_core::{
  AssetId, AssetSource, BlockContent, BlockId, ContentHash, InkTool, Page, PageContext, PdfPageContent, Point, Rect,
  Size, Stroke, StrokeId, TextItem,
};

pub use gpu_timer::GpuTimer;
pub use header::{HeaderDate, HeaderDateFormat, format_header_date};
pub use images::{
  DEFAULT_IMAGE_CPU_BUDGET, Decoded, IMAGE_THUMB_SIDE, IMAGE_TIERS, ImageCpuCache, ImageKey, MAX_IMAGE_PIXELS,
  MAX_TEXTURE_SIDE, image_size, tier_side_for,
};
pub use nav::Navigator;
pub use pdf::{PdfTileKey, PdfTileRequest, TILE_PX};
pub use preview::Preview;
pub use scene::resolve_origins;
pub use tip_pace::TipPace;
pub use view::{PX_PER_PT, View, start_origin};

use crate::fonts::Fonts;
pub use render::{DEFAULT_IMAGE_GPU_BUDGET, FrameStats, ShapeStats};

use crate::ink_tiles::INK_TILE_THRESHOLD_SHAPES;
use crate::render::{ImageMark, Renderer, log_error};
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
  /// Leave out a PDF page's preview image when its PDF is in the notebook: the page draws from PDF tiles
  /// ([`Canvas::take_pdf_requests`]). A preview is drawn while the PDF is missing (still syncing).
  pub prefer_pdf_tiles: bool,
  /// Decode no images while preparing a page: they load as they come into view, decoded by the host
  /// ([`Canvas::take_image_requests`]). Off, every image of a page is decoded when it is prepared.
  pub async_images: bool,
}

impl Default for CanvasOptions {
  fn default() -> Self {
    Self {
      system_fonts: !cfg!(target_arch = "wasm32"),
      header_date: format_header_date,
      prefer_pdf_tiles: true,
      async_images: false,
    }
  }
}

/// An image the canvas wants decoded ([`Canvas::take_image_requests`]): the asset with content `key.hash`, at most
/// `key.max_side` pixels on its longer side, with [`decode_image`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageRequest {
  pub key: ImageKey,
  pub asset: AssetId,
  /// 0 visible thumbnail, 1 visible sharp, 3 near the view (only within the GPU budget left by visible images).
  pub priority: u8,
  /// The `srgb` argument of [`decode_image`]: whether the canvas renders to an sRGB target.
  pub srgb: bool,
}

/// Decodes an image for [`Canvas::set_image`]: downscaled to fit `max_side`, premultiplied, with mips; `srgb` as
/// in [`ImageRequest::srgb`]. `None` if the bytes are not an image this build reads.
pub fn decode_image(bytes: &[u8], max_side: u32, srgb: bool) -> Option<Decoded> {
  images::decode(bytes, max_side, srgb)
}

/// Images are decoded at most this many pixels per point of the size they are shown at: sharp up to about 150 % zoom on
/// a 2x display, and a 24 MP photo shown 400 pt wide costs 1600 px instead of 4096.
pub const DECODE_PX_PER_PT: f32 = 4.0;

/// Image texture bytes a frame uploads by default: a few ms of copying on a laptop iGPU.
pub const DEFAULT_UPLOAD_BUDGET: u64 = 8 * 1024 * 1024;

pub struct Canvas {
  renderer: Renderer,
  fonts: Fonts,
  prep: Prep,
  scene: Option<Scene>,
  /// Strokes added since the page was uploaded, in insertion order.
  added: Vec<Added>,
  added_uploads: u64,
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
  /// Decoded images `set_page` prepared lately.
  images: ImageCpuCache,
  /// Images loaded on demand ([`CanvasOptions::async_images`]).
  loads: ImageLoads,
  /// PDFs whose tiles failed or are not there: their pages show their preview again. Shared with the preparers.
  pdf_fallback: PdfFallback,
  /// A PDF joined `pdf_fallback` while its page showed no preview: see [`Canvas::take_prepare_request`].
  prepare_wanted: bool,
  /// How fast the host moves the view ([`Canvas::set_scroll_velocity`]).
  scroll_velocity: Point,
  /// The view of the last frame, to tell how fast it moves when the host does not say.
  last_view: Option<View>,
  /// See [`Canvas::set_shown`].
  shown: Option<(u32, u32)>,
  /// Frames since the view or the page changed.
  still_frames: u32,
}

/// Frames per second assumed where the view's speed is read from two frames.
const ASSUMED_FRAME_HZ: f32 = 60.0;
/// Frames without a move after which a view counts as at rest: the wheel sends less than one event per frame.
const REST_FRAMES: u32 = 6;

type PdfFallback = Arc<Mutex<HashSet<AssetId>>>;

/// Bookkeeping of images loaded on demand.
#[derive(Default)]
struct ImageLoads {
  /// Asked for and not uploaded yet, with the most urgent priority asked for.
  requested: HashMap<ImageKey, u8>,
  /// Not readable: drawn as missing, never asked for again.
  failed: HashSet<ContentHash>,
  requests: Vec<ImageRequest>,
}

impl ImageLoads {
  /// Asks for `key` once, and again when it is wanted more urgently than before (a near image came into view).
  fn request(&mut self, key: ImageKey, asset: AssetId, priority: u8, srgb: bool) {
    let asked = self.requested.entry(key).or_insert(u8::MAX);
    if priority < *asked {
      *asked = priority;
      self.requests.push(ImageRequest {
        key,
        asset,
        priority,
        srgb,
      });
    }
  }
}

/// One step of [`Canvas::update_strokes`].
#[derive(Clone, Copy, Debug)]
pub enum StrokeChange<'a> {
  Remove((BlockId, StrokeId)),
  /// Ink block, its origin on the page, the stroke in block coordinates.
  Add(BlockId, Point, &'a Stroke),
}

struct Added {
  key: (BlockId, StrokeId),
  highlighter: bool,
  /// Lifted: drawn by the lifted overlay instead.
  hidden: bool,
  shapes: Vec<Shape>,
}

struct Readback {
  #[cfg(target_os = "linux")]
  workers: usize,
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
        srgb: format.has_srgb_suffix(),
        header_date: options.header_date,
        ink_tile_threshold: INK_TILE_THRESHOLD_SHAPES,
        prefer_pdf_tiles: options.prefer_pdf_tiles,
        async_images: options.async_images,
      },
      scene: None,
      added: Vec::new(),
      added_uploads: 0,
      lifted: HashSet::new(),
      lifted_strokes: Vec::new(),
      lifted_current: HashMap::new(),
      readback: None,
      upload_budget: DEFAULT_UPLOAD_BUDGET,
      images: ImageCpuCache::default(),
      loads: ImageLoads::default(),
      pdf_fallback: PdfFallback::default(),
      prepare_wanted: false,
      scroll_velocity: Point::ZERO,
      last_view: None,
      shown: None,
      still_frames: 0,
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
    let fallback = self.pdf_fallback.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let prepared = prepare(
      &mut self.fonts,
      self.prep,
      page,
      context,
      assets,
      &mut self.images,
      &fallback,
    );
    self.set_prepared(device, queue, prepared);
  }

  /// A [`PagePreparer`] for this canvas, to run the CPU half of `set_page` on a worker thread.
  pub fn preparer(&self) -> PagePreparer {
    PagePreparer {
      fonts: self.fonts.fork(),
      prep: self.prep,
      images: ImageCpuCache::default(),
      pdf_fallback: self.pdf_fallback.clone(),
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
    if self.scene.as_ref().and_then(|s| s.page) != prepared.scene.page {
      self
        .renderer
        .pdf_tiles
        .trim_to_thumbnails(pdf::PAGE_SWITCH_THUMB_BUDGET);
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
    self.still_frames = 0;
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
    self
      .renderer
      .pdf_tiles
      .trim_to_thumbnails(pdf::PAGE_SWITCH_THUMB_BUDGET);
  }

  /// How fast the view's origin moves, in page points per second ([`nav::Navigator::velocity_pt_per_s`] during a
  /// fling): content ahead in that direction is loaded first ([`nav::prefetch_rect`]). Without it (zero), the speed
  /// between the last two frames counts.
  pub fn set_scroll_velocity(&mut self, velocity_pt_per_s: Point) {
    self.scroll_velocity = velocity_pt_per_s;
  }

  /// Images of the current page that wait for their bytes to be laid out (no size is stored): the host prepares the
  /// page again when one arrives.
  pub fn images_waiting_for_size(&self) -> Vec<ContentHash> {
    self.scene.as_ref().map_or_else(Vec::new, |s| {
      s.images.iter().filter(|q| q.pending_size).map(|q| q.hash).collect()
    })
  }

  /// Test hook: text renderers kept for the page's text batches.
  #[doc(hidden)]
  pub fn text_renderers(&self) -> usize {
    self.renderer.text_renderers()
  }

  /// Test hook: full-size textures kept for highlighter ink.
  #[doc(hidden)]
  pub fn highlighter_layers(&self) -> usize {
    self.renderer.highlighter_layers()
  }

  /// Test hook: rectangles the last frame drew lifted highlighter ink in.
  #[doc(hidden)]
  pub fn lift_quads(&self) -> u32 {
    self.renderer.lift_quads()
  }

  /// The area to load ahead in for `visible`: see [`Canvas::set_scroll_velocity`].
  fn prefetch_rect(&mut self, view: &View, visible: Rect) -> Rect {
    let last = self.last_view.replace(*view);
    let mut velocity = self.scroll_velocity;
    if velocity == Point::ZERO
      && let Some(last) = last
      && last.zoom == view.zoom
      && last.scale == view.scale
    {
      let (dx, dy) = (view.origin.x - last.origin.x, view.origin.y - last.origin.y);
      // a jump of a viewport or more is no scroll
      if dx.abs() < visible.size.width && dy.abs() < visible.size.height {
        velocity = Point::new(dx * ASSUMED_FRAME_HZ, dy * ASSUMED_FRAME_HZ);
      }
    }
    self.renderer.scrolling = velocity.x != 0.0 || velocity.y != 0.0;
    nav::prefetch_rect(visible, velocity)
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
    self.update_strokes(device, queue, strokes.iter().map(|k| StrokeChange::Remove(*k)));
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
    self.update_strokes(
      device,
      queue,
      strokes.iter().map(|s| StrokeChange::Add(block, origin, s)),
    );
  }

  /// Applies [`Canvas::remove_strokes`] and [`Canvas::add_strokes`] in order with at most one upload of the added
  /// strokes: a dropped selection replaces thousands, and an upload each costs quadratic time and GPU memory.
  pub fn update_strokes<'a>(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    changes: impl IntoIterator<Item = StrokeChange<'a>>,
  ) {
    let Some(scene) = &mut self.scene else { return };
    let mut added: Vec<Option<Added>> = std::mem::take(&mut self.added).into_iter().map(Some).collect();
    let mut index: HashMap<_, usize> = added
      .iter()
      .enumerate()
      .filter_map(|(i, a)| Some((a.as_ref()?.key, i)))
      .collect();
    let mut hidden = Vec::new();
    let mut upload = false;
    for change in changes {
      let key = match change {
        StrokeChange::Remove(key) => key,
        StrokeChange::Add(block, _, stroke) => (block, stroke.id),
      };
      if let Some(shapes) = scene.strokes.remove(&key) {
        hidden.push(shapes);
        scene.hidden_strokes.insert(key);
      }
      if let Some(i) = index.remove(&key) {
        added[i] = None;
        upload = true;
      }
      let StrokeChange::Add(block, origin, stroke) = change else {
        continue;
      };
      scene.ink_origins.entry(block).or_insert(origin);
      let mut shapes = Vec::new();
      shape::expand_stroke(stroke, origin, &mut shapes);
      for s in &shapes {
        let b = s.bounds();
        scene.bounds = Some(scene.bounds.map_or(b, |r| r.union(&b)));
      }
      index.insert(key, added.len());
      added.push(Some(Added {
        key,
        highlighter: stroke.tool == InkTool::Highlighter,
        hidden: self.lifted.contains(&key),
        shapes,
      }));
      upload = true;
    }
    self.added = added.into_iter().flatten().collect();
    self.renderer.hide(queue, &hidden, None);
    if upload {
      self.upload_added(device, queue, None);
    }
  }

  /// How often the strokes added since the page was uploaded went to the GPU.
  pub fn added_uploads(&self) -> u64 {
    self.added_uploads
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
    let (mut ink, mut highlighter) = (Vec::new(), Vec::new());
    for (_, origin, stroke) in strokes {
      let out = if stroke.tool == InkTool::Highlighter {
        &mut highlighter
      } else {
        &mut ink
      };
      shape::expand_stroke(stroke, *origin, out);
    }
    self.hide_lifted(device, queue);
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
        levels.motion_tolerance = scene.motion_tolerance;
        levels.expand(stroke, origin, true);
        writes.push((shapes.clone(), levels.out.clone()));
      }
      self.renderer.restore(queue, &writes);
    }
    if self.added.iter().any(|a| a.hidden) {
      self.added.iter_mut().for_each(|a| a.hidden = false);
      self.upload_added(device, queue, None);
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

  /// Hides the lifted strokes in the uploaded page and among the added ones. What the canvas has of them may differ
  /// from what is lifted: a page changed by a sync or an undo is still being prepared.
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
    let area = ranges.iter().fold(None, |a, r| render::union(a, r.bounds));
    self.renderer.hide(queue, &ranges, area);
    let (mut changed, mut area) = (false, None);
    for a in &mut self.added {
      let hidden = self.lifted.contains(&a.key);
      if a.hidden != hidden {
        changed = true;
        area = render::union(area, render::bounds(&a.shapes));
      }
      a.hidden = hidden;
    }
    if changed {
      self.upload_added(device, queue, area);
    }
  }

  /// Whether images of the page are still being uploaded (a few per frame, visible ones first; until then they draw
  /// nothing), the last frame drew ink of a tile still to upload at a coarser level, or only the part on screen
  /// ([`Canvas::set_shown`]). Hosts keep requesting frames while this is true.
  pub fn is_loading(&self) -> bool {
    self.renderer.images_pending()
      || !self.renderer.pending_image_uploads.is_empty()
      || self.renderer.ink_missing()
      || self.renderer.partly_drawn()
  }

  /// Images loaded on demand ([`CanvasOptions::async_images`]) the last `render` wanted, visible thumbnails first.
  /// Decode each with [`decode_image`] off the UI thread and hand it back with [`Canvas::set_image`] (or
  /// [`Canvas::image_unavailable`], [`Canvas::image_failed`]), then ask for a redraw; requests taken are not
  /// repeated. Until then an image draws a smaller decode of it or a placeholder box, and [`Canvas::is_loading`]
  /// stays false.
  pub fn take_image_requests(&mut self) -> Vec<ImageRequest> {
    let mut out = std::mem::take(&mut self.loads.requests);
    out.sort_by_key(|r| r.priority);
    out
  }

  /// A decoded image for a request: uploaded in the next frames, a few MB per frame.
  pub fn set_image(&mut self, key: ImageKey, decoded: Decoded) {
    if self.loads.failed.contains(&key.hash) || self.renderer.image_gpu.contains(&key) {
      self.loads.requested.remove(&key);
      return;
    }
    self.renderer.pending_image_uploads.push_back((key, decoded));
  }

  /// The image's bytes are not there yet (a sync client is still delivering them): asked for again in a later
  /// frame.
  pub fn image_unavailable(&mut self, key: ImageKey) {
    self.loads.requested.remove(&key);
  }

  /// The image cannot be decoded: it draws as a missing image and is not asked for again.
  pub fn image_failed(&mut self, key: ImageKey) {
    self.loads.requested.remove(&key);
    self.loads.failed.insert(key.hash);
  }

  /// GPU memory for images loaded on demand; the least recently drawn beyond it are dropped. Default
  /// [`DEFAULT_IMAGE_GPU_BUDGET`].
  pub fn set_image_budget(&mut self, bytes: u64) {
    self.renderer.image_gpu.budget = bytes;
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

  /// GPU bytes of full-detail tiles, excluding permanently resident shapes.
  pub fn ink_tile_gpu_bytes(&self) -> u64 {
    self.renderer.ink_tile_gpu_bytes()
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

  /// Shows the tip of a hovering pointer above the page from the next frame on; `None` shows none. It is not part of
  /// the page: a frame that differs only in it reuses the rendered page.
  pub fn set_preview(&mut self, preview: Option<Preview>) {
    self.renderer.preview = preview;
  }

  pub fn preview(&self) -> Option<Preview> {
    self.renderer.preview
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

  #[doc(hidden)]
  pub fn shape_stats(&self) -> ShapeStats {
    self.renderer.shape_stats
  }

  /// Test hook: full page renders so far (frames not drawn from the page cache).
  #[doc(hidden)]
  pub fn page_renders(&self) -> u64 {
    self.renderer.page_renders()
  }

  /// Test hook: frames that drew only the surroundings of moving highlighter ink into the cached page.
  #[doc(hidden)]
  pub fn page_patches(&self) -> u64 {
    self.renderer.page_patches()
  }

  /// Pixels drawn again by those frames.
  pub fn patched_px(&self) -> u64 {
    self.renderer.patched_px()
  }

  /// What the last frame did, for traces.
  pub fn frame_stats(&self) -> FrameStats {
    self.renderer.frame
  }

  /// PDF tiles asked for and not delivered yet.
  pub fn pdf_tiles_pending(&self) -> usize {
    self.renderer.pdf_tiles.pending()
  }

  /// Images asked for and not delivered yet.
  pub fn images_requested(&self) -> usize {
    self.loads.requested.len()
  }

  /// How much of the target is on screen, in pixels from its top left corner; `None` for all of it. Only that part is
  /// drawn and loaded for until the view has been still for a few frames.
  pub fn set_shown(&mut self, shown: Option<(u32, u32)>) {
    self.shown = shown;
  }

  /// Measure the GPU time of frames ([`FrameStats::gpu_ms`]); without effect if the device lacks
  /// [`GpuTimer::features`].
  pub fn time_gpu(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, on: bool) {
    if on != self.renderer.timer.is_some() {
      self.renderer.timer = on.then(|| GpuTimer::new(device, queue)).flatten();
    }
  }

  /// What this changes in the page lies within `area` if there is one.
  fn upload_added(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, area: Option<Rect>) {
    self.added_uploads += 1;
    let (mut ink, mut highlighter) = (Vec::new(), Vec::new());
    for a in self.added.iter().filter(|a| !a.hidden) {
      if a.highlighter {
        highlighter.extend_from_slice(&a.shapes);
      } else {
        ink.extend_from_slice(&a.shapes);
      }
    }
    self.renderer.set_delta(device, queue, &mut ink, &highlighter, area);
  }

  /// Draw the page. PDF pages draw from tiles the host renders: after a frame, [`Canvas::take_pdf_requests`] lists
  /// missing ones; until they arrive a page shows its thumbnail, preview or placeholder.
  pub fn render(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::TextureView, view: &View) {
    self.still_frames = match self.last_view == Some(*view) {
      true => self.still_frames.saturating_add(1),
      false => 0,
    };
    let part = self.shown.filter(|_| self.still_frames < REST_FRAMES);
    self.renderer.part = part;
    let visible = View {
      size_px: part.map_or(view.size_px, |(w, h)| (w.min(view.size_px.0), h.min(view.size_px.1))),
      ..*view
    }
    .visible();
    if let Some(scene) = &self.scene
      && self.renderer.images_pending()
    {
      let first: HashSet<usize> = scene
        .images
        .iter()
        .filter(|q| render::intersects(q.rect, visible))
        .filter_map(|q| q.texture)
        .collect();
      self.renderer.upload_images(device, queue, self.upload_budget, &first);
    }
    let prefetch = self.prefetch_rect(view, visible);
    let image_draws = self.load_images(device, queue, view, visible, prefetch);
    let tiles = &mut self.renderer.pdf_tiles;
    tiles.begin_frame();
    let mut draws = Vec::new();
    if let Some(scene) = &self.scene {
      let bucket = pdf::bucket_for(view.px_per_pt());
      for slot in &scene.pdf {
        let mut list = Vec::new();
        let sharp = pdf::tiles(slot, bucket, visible);
        if sharp.is_empty() {
          if render::intersects(slot.rect, prefetch) {
            for (req, _) in pdf::tiles(slot, pdf::THUMB_BUCKET, slot.rect) {
              tiles.prefetch(&req);
            }
          }
          draws.push(list);
          continue;
        }
        let mut complete = true;
        for (req, rect) in &sharp {
          let have = tiles.want(req).is_some();
          complete &= have;
          list.push((*rect, req.key));
        }
        if !complete && bucket != pdf::THUMB_BUCKET {
          // the thumbnail covers what is still missing; it goes below the sharp tiles
          let thumbs = pdf::tiles(slot, pdf::THUMB_BUCKET, slot.rect);
          let mut have = Vec::new();
          for (req, rect) in &thumbs {
            if tiles.want(req).is_some() {
              have.push((*rect, req.key));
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
      &image_draws,
      visible,
      prefetch,
    );
    self.renderer.pdf_tiles.evict();
    self.renderer.image_gpu.evict();
  }

  /// Uploads delivered on-demand images, then picks the decode each one in view draws and asks for what is missing
  /// in view or near it. Returns the decode per `Scene::images` entry.
  fn load_images(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    view: &View,
    visible: Rect,
    near: Rect,
  ) -> Vec<Option<ImageKey>> {
    for key in self.renderer.upload_delivered(device, queue, self.upload_budget) {
      self.loads.requested.remove(&key);
    }
    let gpu = &mut self.renderer.image_gpu;
    gpu.begin_frame();
    let Some(scene) = &self.scene else {
      return Vec::new();
    };
    if scene.images.iter().all(|q| q.texture.is_some()) {
      return Vec::new();
    }
    let k = view.px_per_pt();
    let side_of = |q: &scene::ImageQuad| tier_side_for(q.rect.size.width.max(q.rect.size.height) * k, q.max_side);
    let key = |q: &scene::ImageQuad, max_side| ImageKey { hash: q.hash, max_side };
    let mut draws = vec![None; scene.images.len()];
    let mut marks = Vec::new();
    // images in view first: they are drawn, so they stay even above the budget
    let mut used = 0u64;
    for (i, q) in scene.images.iter().enumerate() {
      if q.texture.is_some() || !render::intersects(q.rect, visible) {
        continue;
      }
      let mark = if self.loads.failed.contains(&q.hash) {
        ImageMark::Failed
      } else if q.pending_size {
        ImageMark::Loading
      } else {
        let side = side_of(q);
        let resident = gpu.best(&q.hash, side, true);
        used += resident.and_then(|r| gpu.bytes_of(&r)).unwrap_or(0);
        if resident.is_none_or(|r| r.max_side < side) {
          let thumb = IMAGE_THUMB_SIDE.min(side);
          if resident.is_none() && thumb < side && !gpu.contains(&key(q, thumb)) {
            self.loads.request(key(q, thumb), q.asset, 0, self.prep.srgb);
          }
          self.loads.request(key(q, side), q.asset, 1, self.prep.srgb);
          used += estimated_bytes(q, side);
        }
        draws[i] = resident;
        if resident.is_some() {
          ImageMark::Hidden
        } else {
          ImageMark::Loading
        }
      };
      marks.push((i, mark));
    }
    // near the view: only what fits the budget left, so nothing asked for now is evicted at the next frame
    let mut room = gpu.budget.saturating_sub(used);
    for q in &scene.images {
      if q.texture.is_some()
        || q.pending_size
        || render::intersects(q.rect, visible)
        || !render::intersects(q.rect, near)
        || self.loads.failed.contains(&q.hash)
      {
        continue;
      }
      let side = side_of(q);
      let cost = match gpu.best(&q.hash, side, false).filter(|r| r.max_side >= side) {
        Some(r) => gpu.bytes_of(&r).unwrap_or(0),
        None => estimated_bytes(q, side),
      };
      if cost > room {
        continue;
      }
      room -= cost;
      match gpu.best(&q.hash, side, false).filter(|r| r.max_side >= side) {
        Some(r) => gpu.keep(&r),
        None => self.loads.request(key(q, side), q.asset, 3, self.prep.srgb),
      }
    }
    self.renderer.mark_images(queue, scene, &marks);
    draws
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
  /// later frame, and the PDF's pages show their previews meanwhile ([`Canvas::take_prepare_request`]).
  pub fn pdf_tile_unavailable(&mut self, key: PdfTileKey) {
    self.renderer.pdf_tiles.retry(key);
    self.fall_back_to_previews(key.asset);
  }

  /// The tile was not rendered for now (the host ran out of time or has too many in flight): it is requested again in
  /// a later frame. Unlike [`Canvas::pdf_tile_unavailable`] the PDF's pages keep showing no previews.
  pub fn pdf_tile_later(&mut self, key: PdfTileKey) {
    self.renderer.pdf_tiles.retry(key);
  }

  /// The host could not render this tile; it is not requested again, and the PDF's pages show their previews
  /// ([`Canvas::take_prepare_request`]).
  pub fn pdf_tile_failed(&mut self, key: PdfTileKey) {
    self.renderer.pdf_tiles.fail(key);
    self.fall_back_to_previews(key.asset);
  }

  fn fall_back_to_previews(&mut self, pdf: AssetId) {
    let added = self.pdf_fallback.lock().unwrap_or_else(|e| e.into_inner()).insert(pdf);
    if added
      && self
        .scene
        .as_ref()
        .is_some_and(|s| s.pdf_without_preview.contains(&pdf))
    {
      self.prepare_wanted = true;
    }
  }

  /// Whether the page should be prepared again (once, and taken by this call): a PDF on it could not be rendered,
  /// so its pages now show the preview images that [`CanvasOptions::prefer_pdf_tiles`] left out.
  pub fn take_prepare_request(&mut self) -> bool {
    std::mem::take(&mut self.prepare_wanted)
  }

  /// Texture memory for PDF tiles; least recently drawn tiles beyond it are dropped. Default [`pdf::DEFAULT_BUDGET`].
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

/// Upper bound of the texture bytes, mips included, of `q` decoded to fit `side`: exact from the source size, else
/// that of a square `side`, the largest any aspect can decode to (the block's aspect may differ from the source's).
fn estimated_bytes(q: &scene::ImageQuad, side: u32) -> u64 {
  let (mut w, mut h) = q.size_px.map_or((side, side), |s| images::fit(s, side));
  let mut bytes = 0;
  loop {
    bytes += u64::from(w) * u64::from(h) * 4;
    if (w, h) == (1, 1) {
      return bytes;
    }
    (w, h) = ((w / 2).max(1), (h / 2).max(1));
  }
}

/// The CPU half of [`Canvas::set_page`] (image decoding, text shaping, geometry), for a worker thread. Get one from
/// [`Canvas::preparer`] and keep it: it holds a copy of the canvas's font state, so later pages shape faster, and the
/// decoded images of the last page, so preparing it again after an edit does not decode them again.
pub struct PagePreparer {
  fonts: Fonts,
  prep: Prep,
  images: ImageCpuCache,
  pdf_fallback: PdfFallback,
}

impl PagePreparer {
  /// Decodes the page's images (in parallel on native targets) and lays out its content.
  pub fn prepare(&mut self, page: &Page, context: &impl PageContext, assets: &dyn AssetSource) -> PreparedPage {
    let fallback = self.pdf_fallback.lock().unwrap_or_else(|e| e.into_inner()).clone();
    prepare(
      &mut self.fonts,
      self.prep,
      page,
      context,
      assets,
      &mut self.images,
      &fallback,
    )
  }
}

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
  prefer_pdf_tiles: bool,
  async_images: bool,
}

fn prepare(
  fonts: &mut Fonts,
  prep: Prep,
  page: &Page,
  context: &dyn PageContext,
  assets: &dyn AssetSource,
  cache: &mut ImageCpuCache,
  pdf_fallback: &HashSet<AssetId>,
) -> PreparedPage {
  // a preview stands in for the PDF page until its tiles arrive: not needed while the PDF is here and renders, nor
  // for a page hidden by a replace or delete
  let keep_preview = |p: &PdfPageContent| {
    !context.is_pdf_page_removed(p.page)
      && (!prep.prefer_pdf_tiles
        || context.resolve_pdf_page(p.page).is_none_or(|(doc, _)| {
          pdf_fallback.contains(&doc.asset) || context.asset(doc.asset).is_none_or(|a| !assets.has_asset(&a.hash))
        }))
  };
  // per asset the largest side it is shown at; `None` once any use has no known size
  let mut shown: Vec<(AssetId, Option<f32>)> = Vec::new();
  for (id, side) in image_assets(page, &keep_preview) {
    match shown.iter_mut().find(|(a, _)| *a == id) {
      Some((_, s)) => *s = s.zip(side).map(|(a, b)| a.max(b)),
      None => shown.push((id, side)),
    }
  }
  let cap = |side: Option<f32>| {
    side.map_or(prep.max_side, |s| {
      ((s * DECODE_PX_PER_PT).ceil() as u32).clamp(1, prep.max_side)
    })
  };
  let mut infos = HashMap::new();
  let mut decoded = Vec::new();
  if prep.async_images {
    for (id, side) in shown {
      let Some(asset) = context.asset(id) else { continue };
      // the pixel size is read from the header only where no size is stored
      let size_px = match side {
        Some(_) if assets.has_asset(&asset.hash) => None,
        Some(_) => continue,
        None => match assets.asset_bytes(&asset.hash) {
          // not an image: drawn as missing, like a failed decode
          Some(bytes) => match images::image_size(&bytes) {
            Some(s) => Some(s),
            None => continue,
          },
          None if assets.has_asset(&asset.hash) => None,
          None => continue,
        },
      };
      let info = ImageInfo {
        texture: None,
        asset: id,
        hash: asset.hash,
        max_side: cap(side),
        size_px,
        pending_size: side.is_none() && size_px.is_none(),
      };
      infos.insert(id, info);
    }
  } else {
    let mut found: HashMap<ImageKey, Option<Decoded>> = HashMap::new();
    let mut used = Vec::new();
    let mut sources = Vec::new();
    let mut source_keys = Vec::new();
    for (id, side) in shown {
      let Some(asset) = context.asset(id) else { continue };
      let key = ImageKey {
        hash: asset.hash,
        max_side: cap(side),
      };
      if !found.contains_key(&key) && !source_keys.contains(&key) {
        match cache.get(&key) {
          Some(d) => {
            found.insert(key, d);
          }
          None => {
            let Some(bytes) = assets.asset_bytes(&asset.hash) else {
              continue;
            };
            sources.push((id, bytes, key.max_side));
            source_keys.push(key);
          }
        }
      }
      used.push((id, key));
    }
    for (key, d) in source_keys.into_iter().zip(decode_all(&sources, prep.srgb)) {
      cache.insert(key, d.clone());
      found.insert(key, d);
    }
    for (id, key) in used {
      let Some(Some(d)) = found.get(&key) else { continue };
      infos.insert(
        id,
        ImageInfo {
          texture: Some(decoded.len()),
          asset: id,
          hash: key.hash,
          max_side: key.max_side,
          size_px: Some(d.source_size),
          pending_size: false,
        },
      );
      decoded.push(d.clone());
    }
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
fn image_assets(page: &Page, keep_preview: &dyn Fn(&PdfPageContent) -> bool) -> Vec<(AssetId, Option<f32>)> {
  let longest = |s: Option<Size>| {
    s.filter(|s| s.width > 0.0 && s.height > 0.0)
      .map(|s| s.width.max(s.height))
  };
  let mut out = Vec::new();
  for block in &page.blocks {
    match &block.content {
      BlockContent::Image(i) => out.extend(i.asset.map(|a| (a, longest(i.size.or(block.size))))),
      BlockContent::PdfPage(p) if keep_preview(p) => out.extend(p.preview.map(|a| (a, longest(p.size.or(block.size))))),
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
      BlockContent::Ink(_) | BlockContent::File(_) | BlockContent::PdfPage(_) => {}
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
  let ink = std::mem::replace(&mut canvas.renderer.ink_upload_budget, u64::MAX);
  let out = readback(device, queue, canvas, view);
  canvas.renderer.ink_upload_budget = ink;
  canvas.upload_budget = budget;
  out
}

/// Test hook: like [`render_to_rgba`], but one frame as a window would draw it, with the upload budgets as set.
#[doc(hidden)]
pub fn render_step_to_rgba(device: &wgpu::Device, queue: &wgpu::Queue, canvas: &mut Canvas, view: &View) -> Vec<u8> {
  readback(device, queue, canvas, view)
}

// Some integrated Intel Vulkan adapters expose no coherent, cached memory type. Reading the
// resulting uncached mapping serially can take longer than the entire frame budget.
#[cfg(target_os = "linux")]
fn readback_workers(device: &wgpu::Device, bytes: usize) -> usize {
  if bytes >= 1024 * 1024 {
    let info = device.adapter_info();
    if info.backend == wgpu::Backend::Vulkan
      && info.vendor == 0x8086
      && info.device_type == wgpu::DeviceType::IntegratedGpu
    {
      return std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    }
  }
  1
}

#[cfg(target_os = "linux")]
fn copy_rows(src: &[u8], stride: usize, dst: &mut [u8], width: usize, workers: usize) {
  let copy = |src: &[u8], dst: &mut [u8]| {
    for (from, to) in src.chunks_exact(stride).zip(dst.chunks_exact_mut(width)) {
      to.copy_from_slice(&from[..width]);
    }
  };
  if workers <= 1 || dst.is_empty() {
    return copy(src, dst);
  }
  let rows = (dst.len() / width).div_ceil(workers);
  let copied = std::thread::scope(|scope| {
    let mut chunks = src.chunks(rows * stride).zip(dst.chunks_mut(rows * width));
    let first = chunks.next();
    for (from, to) in chunks {
      if std::thread::Builder::new()
        .spawn_scoped(scope, move || copy(from, to))
        .is_err()
      {
        return false;
      }
    }
    if let Some((from, to)) = first {
      copy(from, to);
    }
    true
  });
  if !copied {
    copy(src, dst);
  }
}

#[cfg(target_os = "linux")]
#[test]
fn readback_preserves_rows_across_worker_boundaries() {
  let src: Vec<_> = (0..13 * 16).map(|i| i as u8).collect();
  for width in [12, 16] {
    let expected: Vec<_> = src
      .as_chunks::<16>()
      .0
      .iter()
      .flat_map(|row| &row[..width])
      .copied()
      .collect();
    for workers in [1, 2, 8, 16] {
      let mut dst = vec![0; expected.len()];
      copy_rows(&src, 16, &mut dst, width, workers);
      assert_eq!(dst, expected);
    }
  }
}

impl Readback {
  fn pixels(&self, data: &[u8]) -> Vec<u8> {
    let width = self.size.0 as usize * 4;
    let len = width * self.size.1 as usize;
    #[cfg(target_os = "linux")]
    if self.workers > 1 {
      let mut out = vec![0; len];
      copy_rows(data, self.row as usize, &mut out, width, self.workers);
      return out;
    }
    let mut out = Vec::with_capacity(len);
    for row in data.chunks_exact(self.row as usize) {
      out.extend_from_slice(&row[..width]);
    }
    out
  }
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
      texture_binding_view_dimension: None,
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
      #[cfg(target_os = "linux")]
      workers: readback_workers(device, w as usize * h as usize * 4),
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
  let mut out = rb.pixels(&slice.get_mapped_range().expect("readback buffer mapped"));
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
    let got = image_assets(&page, &|_| true);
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
    cache: &mut ImageCpuCache,
    page: &Page,
    nb: &Notebook,
    store: &MemoryAssetStore,
  ) -> PreparedPage {
    let prep = Prep {
      max_side: MAX_TEXTURE_SIDE,
      srgb: true,
      header_date: format_header_date,
      ink_tile_threshold: INK_TILE_THRESHOLD_SHAPES,
      prefer_pdf_tiles: true,
      async_images: false,
    };
    prepare(fonts, prep, page, nb, store, cache, &HashSet::new())
  }

  #[test]
  fn preparing_a_page_again_reuses_its_decoded_images() {
    let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
    let page = image_page(&mut nb, &mut store, 8);
    let other = image_page(&mut nb, &mut store, 9);
    let fonts = &mut Fonts::new(false);
    let mut cache = ImageCpuCache::default();
    let first = prepare_with(fonts, &mut cache, &page, &nb, &store);
    let again = prepare_with(fonts, &mut cache, &page, &nb, &store);
    assert_eq!(first.decoded.len(), 1);
    assert!(
      Arc::ptr_eq(&first.decoded[0].levels, &again.decoded[0].levels),
      "decoded once"
    );
    let switched = prepare_with(fonts, &mut cache, &other, &nb, &store);
    assert_eq!(switched.decoded[0].source_size, (9, 9));
    let back = prepare_with(fonts, &mut cache, &page, &nb, &store);
    assert!(
      Arc::ptr_eq(&first.decoded[0].levels, &back.decoded[0].levels),
      "kept within the budget"
    );
    // the cache holds what fits its budget: here one page's image
    let one = first.decoded[0].bytes().max(switched.decoded[0].bytes());
    let mut small = ImageCpuCache::new(one);
    let first = prepare_with(fonts, &mut small, &page, &nb, &store);
    prepare_with(fonts, &mut small, &other, &nb, &store);
    assert!(small.bytes() <= one);
    let back = prepare_with(fonts, &mut small, &page, &nb, &store);
    assert!(!Arc::ptr_eq(&first.decoded[0].levels, &back.decoded[0].levels));
    assert_eq!(back.decoded[0].levels[0], first.decoded[0].levels[0]);
  }

  #[test]
  fn an_image_over_the_cpu_budget_is_not_decoded_again() {
    let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
    // about 23 MiB with mips, over the 16 MiB budget
    let page = image_page(&mut nb, &mut store, 2100);
    let (fonts, mut cache) = (&mut Fonts::new(false), ImageCpuCache::default());
    let first = prepare_with(fonts, &mut cache, &page, &nb, &store);
    assert!(first.decoded[0].bytes() > DEFAULT_IMAGE_CPU_BUDGET);
    let again = prepare_with(fonts, &mut cache, &page, &nb, &store);
    assert!(
      Arc::ptr_eq(&first.decoded[0].levels, &again.decoded[0].levels),
      "kept as the most recent"
    );
  }
}
