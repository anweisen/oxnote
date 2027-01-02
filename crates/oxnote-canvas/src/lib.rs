//! Renders one page of the oxnote model with wgpu: ink, rich text, images, attachments and PDF page previews.
//!
//! No windowing: a host hands in a device, a queue and a target texture view. Page content is uploaded once per
//! [`Canvas::set_page`]; [`Canvas::render`] only updates the view transform and text glyphs.

mod background;
mod blocks;
pub mod detail;
mod fonts;
mod gpu_timer;
mod header;
mod images;
mod ink_buffer;
pub mod ink_tiles;
mod layout;
pub mod nav;
mod owners;
mod parts;
pub mod pdf;
mod places;
mod preview;
mod print;
mod render;
mod scene;
pub mod schedule;
mod shape;
pub mod stage;
mod tip_look;
mod tip_pace;
mod view;
mod wet;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use oxnote_core::{
  AssetId, AssetSource, Block, BlockContent, BlockId, Color, ContentHash, InkPoint, InkTool, Page, PageContext,
  PageResources, PdfPageContent, Point, Rect, Size, Stroke, StrokeId, TextHit, TextItem,
};
use oxnote_ink::index::FastMap;

pub use blocks::{BlockChange, PlacedBlock};
pub use gpu_timer::GpuTimer;
pub use header::{HeaderDate, HeaderDateFormat, format_header_date};
pub use images::{
  DEFAULT_IMAGE_CPU_BUDGET, Decoded, IMAGE_THUMB_SIDE, IMAGE_TIERS, ImageCpuCache, ImageKey, MAX_IMAGE_PIXELS,
  MAX_TEXTURE_SIDE, image_size, tier_side_for,
};
pub use nav::Navigator;
pub use pdf::{PdfTileKey, PdfTileRequest, TILE_PX};
pub use places::StrokeBelow;
pub use preview::Preview;
pub use scene::resolve_origins;
pub use tip_look::TipLook;
pub use tip_pace::TipPace;
pub use view::{PX_PER_PT, View, start_origin};

use crate::fonts::Fonts;
pub use render::{BuildPhase, DEFAULT_IMAGE_GPU_BUDGET, FrameStats, ShapeStats};

use crate::ink_tiles::INK_TILE_THRESHOLD_SHAPES;
use crate::layout::{Layout, Sources};
use crate::pdf::{Arrived, MAX_WAITING_BYTES, UploadLimits};
use crate::places::InkAt;
use crate::render::{ImageMark, Renderer, RendererBuilder, log_error};
use crate::scene::{ImageInfo, Scene, StrokeLevels, StrokeShapes};
use crate::schedule::{Motion, Speed};
use crate::shape::Shape;
use crate::stage::{Pixels, StagedTile, TileStager};
use crate::wet::WetCurve;

/// A stroke's instance ranges with its instances per level.
type LiftedShapes = (StrokeShapes, [Vec<Shape>; detail::LEVELS]);

/// Options for [`Canvas::with_options`].
#[derive(Clone, Copy, Debug)]
pub struct CanvasOptions {
  /// Use installed fonts for families a page names. Without, all text uses the bundled Noto Sans, which makes
  /// rendering identical on every machine (golden tests). Always off on the web.
  pub system_fonts: bool,
  /// Exercise the curved ink shaders on software adapters in rendering tests.
  pub force_curves: bool,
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
      force_curves: false,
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
  /// 0 in view and nothing to draw yet, 1 in view and not sharp, 3 near the view (within the GPU budget left by those).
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

/// Behind selected text, as translucent as a highlighter.
const SELECTED_TEXT: Color = Color::rgb(70, 140, 255);

/// A paragraph of a text block and how many characters are before the place in it.
pub type TextPlace = (usize, usize);

pub struct Canvas {
  renderer: Renderer,
  fonts: Fonts,
  prep: Prep,
  scene: Option<Scene>,
  /// Strokes added since the page was uploaded, in drawing order; those without a place are last.
  added: Vec<Added>,
  added_uploads: u64,
  /// Prepared pages taken.
  prepares: u64,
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
  /// An image in view did not fit beside the PDF tiles of the last frame: the next one uploads it and no tiles.
  image_held: bool,
  /// The last frame zoomed and left out what is near the view: the next one asks for it if the zoom has ended.
  zoom_held: bool,
  /// Offscreen texture and readback buffer of `render_to_rgba`, kept while the size stays.
  readback: Option<Readback>,
  /// Decoded images `set_page` prepared lately.
  images: ImageCpuCache,
  /// On-demand images ([`CanvasOptions::async_images`]) the last frame was missing.
  image_requests: Vec<ImageRequest>,
  /// A frame listed what it misses since [`Canvas::take_missing`].
  missing_listed: bool,
  /// Not readable: drawn as missing, never asked for again.
  failed_images: HashSet<ContentHash>,
  /// PDFs whose tiles failed or are not there: their pages show their preview again. Shared with the preparers.
  pdf_fallback: PdfFallback,
  /// A PDF joined `pdf_fallback` while its page showed no preview: see [`Canvas::take_prepare_request`].
  prepare_wanted: bool,
  /// This page asked for a new one because of its added strokes.
  places_asked: bool,
  /// The host does not know of that yet.
  places_wanted: bool,
  places_found: u64,
  /// How fast the host moves the view ([`Canvas::begin_frame`]).
  scroll_velocity: Point,
  speed: Speed,
  /// [`Canvas::begin_frame`] was called for the next frame.
  begun: bool,
  /// Strokes are in progress.
  wet: bool,
  wet_curve: WetCurve,
  /// Room for the instances of [`Self::set_wet`].
  wet_shapes: (Vec<Shape>, Vec<Shape>),
  /// The wet ink or the hovering tip changed since the last frame.
  overlay_changed: bool,
  /// The part of the page's height that the marks of a selected text were made for.
  marked: Option<(f32, f32)>,
  /// What the last frame that loads draws; `None` once the page is another.
  plan: Option<Plan>,
  /// PDF tile budget set by the host, else [`pdf::budget_for`] the view.
  pdf_budget: Option<u64>,
  /// See [`Canvas::set_shown`].
  shown: Option<(u32, u32)>,
  /// Frames that load since the view or the page changed.
  still_frames: u32,
}

/// The tiles and images a view draws, kept for frames that only change wet ink or the hovering tip.
struct Plan {
  view: View,
  /// See [`Canvas::set_shown`].
  shown: Option<(u32, u32)>,
  /// The page area on screen.
  visible: Rect,
  pdf: Vec<Vec<(Rect, PdfTileKey)>>,
  images: Vec<Option<ImageKey>>,
  /// [`Renderer::pictures`] of both.
  pictures: u64,
  /// PDF tiles and images the frame asked for.
  asked: (usize, usize),
}

/// Frames without a move after which a view counts as at rest: the wheel sends less than one event per frame.
const REST_FRAMES: u32 = 6;
/// Images this far ahead of the view are decoded: a decode takes 15 to 40 ms.
const IMAGES_AHEAD_SECS: f32 = 1.5;
const IMAGES_AHEAD_VIEWPORTS: f32 = 6.0;

type PdfFallback = Arc<Mutex<HashSet<AssetId>>>;

/// One step of [`Canvas::update_strokes`].
#[derive(Clone, Copy, Debug)]
pub enum StrokeChange<'a> {
  Remove((BlockId, StrokeId)),
  /// Ink block, its origin on the page, the stroke in block coordinates.
  Add(BlockId, Point, &'a Stroke),
}

/// A [`StrokeChange`] kept until the page being prepared, which does not know of it, is shown.
pub enum StrokeEvent {
  Remove((BlockId, StrokeId)),
  Add(BlockId, Point, Stroke),
}

impl StrokeEvent {
  /// The ink blocks that `events` add strokes to.
  pub fn blocks(events: &[Self]) -> impl Iterator<Item = BlockId> + '_ {
    events.iter().filter_map(|e| match e {
      Self::Add(block, ..) => Some(*block),
      Self::Remove(_) => None,
    })
  }

  pub fn change(&self) -> StrokeChange<'_> {
    match self {
      Self::Remove(key) => StrokeChange::Remove(*key),
      Self::Add(block, origin, stroke) => StrokeChange::Add(*block, *origin, stroke),
    }
  }
}

struct Added {
  key: (BlockId, StrokeId),
  /// Its place in the ink of the page, [`Default`] for highlighter ink, whose order does not show. `None`: above
  /// everything.
  at: Option<InkAt>,
  highlighter: bool,
  /// Lifted: drawn by the lifted overlay instead.
  hidden: bool,
  bounds: Option<Rect>,
  shapes: Vec<Shape>,
}

struct Readback {
  workers: usize,
  texture: wgpu::Texture,
  buffer: wgpu::Buffer,
  size: (u32, u32),
  row: u32,
}

/// Builds a [`Canvas`] in short steps (one pipeline or 1x1 hidden warm-up draw per step) so a replacement GPU side can
/// be prepared beside an active canvas without blocking the main thread.
pub struct CanvasBuilder {
  renderer: RendererBuilder,
  fonts: Fonts,
  prep: Prep,
}

impl CanvasBuilder {
  /// Starts building a [`Canvas`]. Pass `fonts_from: Some(&existing)` to fork its already-parsed font database instead
  /// of re-parsing the bundled TTFs.
  pub fn new(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    options: CanvasOptions,
    fonts_from: Option<&Canvas>,
  ) -> Self {
    let fonts = match fonts_from {
      Some(c) => c.fonts.fork(),
      None => Fonts::new(options.system_fonts),
    };
    let straight = !options.force_curves && device.adapter_info().device_type == wgpu::DeviceType::Cpu;
    Self {
      renderer: RendererBuilder::new(device, format, !straight),
      fonts,
      prep: Prep {
        max_side: MAX_TEXTURE_SIDE.min(device.limits().max_texture_dimension_2d),
        srgb: format.has_srgb_suffix(),
        header_date: options.header_date,
        ink_tile_threshold: INK_TILE_THRESHOLD_SHAPES,
        straight,
        prefer_pdf_tiles: options.prefer_pdf_tiles,
        async_images: options.async_images,
      },
    }
  }

  /// Advances the build by one pipeline compilation or one 1x1 hidden warm-up draw.
  pub fn step(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, warm_up: bool) -> BuildPhase {
    self.renderer.step(device, queue, &mut self.fonts, warm_up)
  }

  /// Completes any remaining pipeline steps (without warm-up draws) and returns the built [`Canvas`].
  pub fn finish(self, device: &wgpu::Device, queue: &wgpu::Queue) -> Canvas {
    Canvas::from_parts(self.renderer.finish(device, queue), self.fonts, self.prep)
  }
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
    CanvasBuilder::new(device, format, options, None).finish(device, queue)
  }

  fn from_parts(renderer: Renderer, fonts: Fonts, prep: Prep) -> Self {
    Self {
      renderer,
      fonts,
      prep,
      scene: None,
      added: Vec::new(),
      added_uploads: 0,
      prepares: 0,
      lifted: HashSet::new(),
      lifted_strokes: Vec::new(),
      lifted_current: HashMap::new(),
      readback: None,
      upload_budget: DEFAULT_UPLOAD_BUDGET,
      image_held: false,
      zoom_held: false,
      images: ImageCpuCache::default(),
      image_requests: Vec::new(),
      missing_listed: false,
      failed_images: HashSet::new(),
      pdf_fallback: PdfFallback::default(),
      prepare_wanted: false,
      places_asked: false,
      places_wanted: false,
      places_found: 0,
      scroll_velocity: Point::ZERO,
      speed: Speed::default(),
      begun: false,
      wet: false,
      wet_curve: WetCurve::default(),
      wet_shapes: Default::default(),
      overlay_changed: false,
      marked: None,
      plan: None,
      pdf_budget: None,
      shown: None,
      still_frames: 0,
    }
  }

  /// Makes what a new canvas can draw without but draws faster with: some ms of work for an idle moment after the first
  /// frame. Where pipelines can be made on another thread it is done there already, and this waits for it.
  pub fn finish_late(&mut self, device: &wgpu::Device) {
    self.renderer.finish_late(device);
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

  /// Begins to do what [`Self::set_page`] does in one go, for a host without a thread for it: [`Self::go_on`] with it
  /// until it returns the page. Edits made in between are not in it.
  pub fn start_page(&mut self, page: Page, resources: PageResources, assets: &dyn AssetSource) -> PageWork {
    let fallback = self.pdf_fallback.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let gathered = gather(self.prep, &page, &resources, assets, &mut self.images, &fallback);
    let Prep {
      header_date,
      ink_tile_threshold,
      ..
    } = self.prep;
    PageWork {
      layout: Layout::new(&page, &resources, header_date, ink_tile_threshold).straight(self.prep.straight),
      page,
      resources,
      gathered,
    }
  }

  /// Lays out more of a page until `pause`, asked about every millisecond, returns true. The page for
  /// [`Self::set_prepared`] once it is done; then `work` is used up.
  pub fn go_on(&mut self, work: &mut PageWork, pause: &mut dyn FnMut() -> bool) -> Option<PreparedPage> {
    let mut sources = Sources {
      context: &work.resources,
      fonts: &mut self.fonts,
      images: &work.gathered.infos,
    };
    let scene = work.layout.go_on(&work.page, &mut sources, Some(pause))?;
    Some(std::mem::take(&mut work.gathered).page(scene, self.fonts.key))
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

  /// Shows a page prepared by this canvas's [`PagePreparer`]. This only creates buffers and textures: ink is sent with
  /// the frames that draw it, the rest within the budget of the frames after ([`Canvas::is_loading`]).
  ///
  /// A page prepared for another canvas still uploads, but its text may draw with the wrong fonts: an error is
  /// logged.
  pub fn set_prepared(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, prepared: PreparedPage) {
    if prepared.fonts_key != self.fonts.key {
      log_error("set_prepared: page was prepared with another canvas's preparer");
    }
    if self.scene.as_ref().and_then(|s| s.page) != prepared.scene.page {
      self.renderer.pdf_tiles.trim_to_pages(pdf::PAGE_SWITCH_BUDGET);
      self.marked = None;
    }
    self.plan = None;
    self.prepares += 1;
    let mut scene = prepared.scene;
    self.lifted_current = self
      .lifted
      .iter()
      .filter_map(|k| Some((*k, scene.stroke_levels(k)?)))
      .collect();
    self.renderer.upload(device, queue, &mut scene, prepared.decoded);
    // pages with few images are complete at once; heavier ones continue in the next frames, visible images first
    self
      .renderer
      .upload_images(device, queue, self.upload_budget, &HashSet::new());
    self.scene = Some(scene);
    self.added.clear();
    self.places_asked = false;
    self.places_wanted = false;
    // prepared before the drop: the lifted strokes are still drawn by the lifted overlay
    self.hide_lifted(device, queue);
  }

  /// Drop the current page; `render` then only clears to the background.
  pub fn clear_page(&mut self) {
    self.scene = None;
    self.marked = None;
    self.added.clear();
    self.lifted.clear();
    self.lifted_strokes.clear();
    self.lifted_current.clear();
    self.plan = None;
    self.image_held = false;
    self.zoom_held = false;
    self.renderer.clear_page();
    self.renderer.pdf_tiles.trim_to_pages(pdf::PAGE_SWITCH_BUDGET);
  }

  /// Another notebook is opened: clears the page and frees every tile and image of this one, also those handed in and
  /// not uploaded, and forgets what failed.
  pub fn clear_notebook(&mut self) {
    self.clear_page();
    self.renderer.pdf_tiles.clear();
    self.renderer.reset_spare();
    self.renderer.image_gpu.clear();
    self.renderer.pending_image_uploads.clear();
    self.image_requests.clear();
    self.images = ImageCpuCache::default();
    self.failed_images.clear();
    self.pdf_fallback.lock().unwrap_or_else(|e| e.into_inner()).clear();
    self.prepare_wanted = false;
    self.places_asked = false;
    self.places_wanted = false;
  }

  /// Called before each frame of the host's own frame loop: that frame loads (uploads what was handed in, lists what is
  /// missing). `velocity_pt_per_s` is how fast the view's origin moves, in page points per second
  /// ([`nav::Navigator::velocity_pt_per_s`] during a fling): content ahead in that direction is loaded first
  /// ([`nav::prefetch_rect`]). With zero, the speed between the last two frames counts.
  ///
  /// A frame drawn without it in which only [`Canvas::set_wet`] or [`Canvas::set_preview`] changed answers an input
  /// event: it loads nothing and draws over the page as the last frame had it.
  pub fn begin_frame(&mut self, velocity_pt_per_s: Point) {
    self.scroll_velocity = velocity_pt_per_s;
    self.begun = true;
  }

  /// The view has not moved for some seconds: frees the PDF tiles loaded ahead of it that are not near it now.
  pub fn rest(&mut self) {
    self.speed.rest();
    if let (Some(plan), Some(scene)) = (&self.plan, &self.scene) {
      self
        .renderer
        .pdf_tiles
        .rest(&scene.pdf, plan.view.px_per_pt(), plan.visible);
    }
    self.renderer.drop_spare();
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

  /// Content bounds of the current page in points.
  pub fn page_bounds(&self) -> Option<Rect> {
    self.scene.as_ref()?.bounds
  }

  /// The text caret before character `offset` of top-level paragraph `item` of text block `block`: a zero-width
  /// rectangle in page points, as laid out by the last prepared page.
  pub fn caret_rect(&self, block: BlockId, item: usize, offset: usize) -> Option<Rect> {
    self.scene.as_ref()?.caret_rect(block, item, offset)
  }

  /// The place in the top-level paragraphs of text block `block` nearest to page point `p`.
  pub fn text_hit(&self, block: BlockId, p: Point) -> Option<TextHit> {
    self.scene.as_ref()?.text_hit(block, p)
  }

  /// What shows the caret of an open text box, or the selection from `anchor` to it (paragraph and character offset
  /// each), for [`Canvas::set_wet`]. Of a selection only the lines on the screen of `view` and one screen around it:
  /// once [`Canvas::text_marks_end`] they have to be asked for again.
  pub fn text_marks(&mut self, text: Option<(BlockId, TextPlace, Option<TextPlace>)>, view: &View) -> Vec<Stroke> {
    self.marked = None;
    let (Some(scene), Some((block, caret, anchor))) = (&self.scene, text) else {
      return Vec::new();
    };
    let mark = |tool, color, width, a: Point, b: Point| Stroke {
      id: StrokeId(Default::default()),
      tool,
      color,
      width,
      fit_to_curve: false,
      flat_ends: tool == InkTool::Highlighter,
      points: vec![InkPoint::new(a.x, a.y), InkPoint::new(b.x, b.y)].into(),
    };
    let Some(anchor) = anchor.filter(|a| *a != caret) else {
      let caret = scene.caret_rect(block, caret.0, caret.1);
      return caret
        .map(|r| {
          let end = Point::new(r.origin.x, r.bottom());
          mark(InkTool::Pen, Color::rgb(20, 20, 20), 1.2, r.origin, end)
        })
        .into_iter()
        .collect();
    };
    let seen = view.visible();
    let band = (seen.origin.y - seen.size.height, seen.bottom() + seen.size.height);
    self.marked = Some(band);
    let (from, to) = (anchor.min(caret), anchor.max(caret));
    let lines = scene.text_range(block, from, to, band).unwrap_or_default();
    lines
      .iter()
      .map(|r| {
        let y = r.origin.y + 0.5 * r.size.height;
        let (a, b) = (Point::new(r.origin.x, y), Point::new(r.right(), y));
        mark(InkTool::Highlighter, SELECTED_TEXT, r.size.height, a, b)
      })
      .collect()
  }

  /// Whether `view` shows more than the last [`Canvas::text_marks`] were made for.
  pub fn text_marks_end(&self, view: &View) -> bool {
    let seen = view.visible();
    let ends = |(from, to): (f32, f32)| seen.origin.y < from || seen.bottom() > to;
    self.marked.is_some_and(ends)
  }

  /// Laid-out visual lines of text block `block` in block-local points, for snapping a highlighter or erasing text
  /// marks (M18-11).
  pub fn text_lines(&self, block: BlockId, band: Option<(f32, f32)>) -> Option<oxnote_core::TextBlockLines> {
    self.scene.as_ref()?.text_lines(block, band)
  }

  /// Page rectangle of every top-level block of the current page, as laid out (text height included).
  pub fn block_rects(&self) -> Option<&HashMap<BlockId, Rect>> {
    Some(&self.scene.as_ref()?.blocks)
  }

  /// Stop drawing strokes of the current page without preparing it again.
  pub fn remove_strokes(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, strokes: &[(BlockId, StrokeId)]) {
    self.update_strokes(device, queue, None, strokes.iter().map(|k| StrokeChange::Remove(*k)));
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
      None,
      strokes.iter().map(|s| StrokeChange::Add(block, origin, s)),
    );
  }

  /// Applies [`Canvas::remove_strokes`] and [`Canvas::add_strokes`] in order with at most one upload of the added
  /// strokes: a dropped selection replaces thousands, and an upload each costs quadratic time and GPU memory.
  ///
  /// `below` tells where the strokes are in their blocks once all changes are made: they are drawn there, below what is
  /// above them. Without it they are above everything on the page, and so are those of a block that the canvas does not
  /// know yet, until [`Canvas::update_blocks`].
  ///
  /// A stroke that was removed and comes back unchanged is drawn where it was: its neighbours in the block must be the
  /// same as then, as after an undo. Where `below` shows that they are not, a new page is asked for
  /// ([`Canvas::take_prepare_request`]); without it that is not checked.
  pub fn update_strokes<'a>(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    below: Option<&StrokeBelow<'_>>,
    changes: impl IntoIterator<Item = StrokeChange<'a>>,
  ) {
    let Some(scene) = &mut self.scene else { return };
    let mut added: Vec<Option<Added>> = std::mem::take(&mut self.added).into_iter().map(Some).collect();
    let mut index: FastMap<_, usize> = added
      .iter()
      .enumerate()
      .filter_map(|(i, a)| Some((a.as_ref()?.key, i)))
      .collect();
    let mut hidden = Vec::new();
    let mut restored = Vec::new();
    let mut new = Vec::new();
    let mut upload = false;
    let mut parts: FastMap<BlockId, Option<usize>> = FastMap::default();
    let mut part_of = |scene: &Scene, b: BlockId| *parts.entry(b).or_insert_with(|| scene.part_of(b));
    for change in changes {
      let key = match change {
        StrokeChange::Remove(key) => key,
        StrokeChange::Add(block, _, stroke) => (block, stroke.id),
      };
      let mut gone = None;
      if let Some(shapes) = scene.strokes.remove(&key) {
        gone = shapes.bounds;
        hidden.push(shapes.clone());
        scene.hidden_strokes.insert(key);
        scene.erased.insert(key, shapes);
      }
      if let Some(a) = index.remove(&key).and_then(|i| added[i].take()) {
        gone = render::union(gone, a.bounds);
        upload = true;
      }
      if let (Some(b), Some(p)) = (gone, part_of(scene, key.0)) {
        let part = &mut scene.parts[p];
        part.shrunk |= part.bounds.touched_by(b);
      }
      let StrokeChange::Add(block, origin, stroke) = change else {
        continue;
      };
      scene.ink_origins.entry(block).or_insert(origin);
      let as_it_was = |s: &&StrokeShapes| !self.lifted.contains(&key) && s.is_of(stroke, origin);
      if let Some(shapes) = scene.erased.get(&key).filter(as_it_was).cloned() {
        scene.erased.remove(&key);
        let part = part_of(scene, block);
        if let (Some(b), Some(p)) = (shapes.bounds, part) {
          scene.parts[p].bounds.add(b);
        }
        shapes.bounds.into_iter().for_each(|b| scene.edges.add(b));
        scene.hidden_strokes.remove(&key);
        scene.strokes.insert(key, shapes);
        restored.push((key, origin, stroke));
        continue;
      }
      new.push(key);
      let mut shapes = Vec::with_capacity(stroke.points.len());
      shape::expand_stroke(&shape::for_device(stroke, scene.straight), origin, &mut shapes);
      let bounds = scene::shapes_bounds(&shapes);
      if let Some(b) = bounds {
        scene.edges.add(b);
        if let Some(p) = part_of(scene, block) {
          scene.parts[p].bounds.add(b);
        }
      }
      index.insert(key, added.len());
      added.push(Some(Added {
        key,
        at: None,
        highlighter: stroke.tool == InkTool::Highlighter,
        hidden: self.lifted.contains(&key),
        bounds,
        shapes,
      }));
      upload = true;
    }
    scene.bounds = scene.edges.rect();
    if index.len() < added.len() {
      let mut left = 0;
      let slot = |a: &Option<Added>| {
        left += usize::from(a.is_some());
        left.wrapping_sub(1)
      };
      let slots: Vec<usize> = added.iter().map(slot).collect();
      index.values_mut().for_each(|i| *i = slots[*i]);
    }
    self.added = added.into_iter().flatten().collect();
    self.renderer.hide(queue, &hidden, None);
    let mut placed = false;
    if let Some(below) = below
      && !self.places_asked
    {
      new.extend(restored.iter().map(|r| r.0));
      if self.added.is_empty() {
        self.check_restored(&new, &index, below);
      } else {
        // told of and gone again
        new.retain(|k| index.contains_key(k) || scene.strokes.contains_key(k));
        placed = !new.is_empty();
        upload |= self.place_strokes(&new, &index, below);
      }
    }
    let Some(scene) = &self.scene else { return };
    let mut levels = StrokeLevels::default();
    levels.straight = scene.straight;
    levels.motion_tolerance = scene.motion_tolerance;
    let restored = restored
      .into_iter()
      .filter_map(|(key, origin, stroke)| Some((scene.strokes.get(&key)?, origin, stroke)));
    self
      .renderer
      .restore_strokes(queue, &restored.collect::<Vec<_>>(), &mut levels);
    if upload {
      self.upload_added(device, queue, None);
    } else if placed && self.added.iter().any(|a| a.at.is_some()) {
      // what lies above a stroke that came back may have another place
      self.renderer.places = self.places();
    }
  }

  /// Test hook: bytes of ink and shapes that prepared pages sent so far. What a page prepared again has in common with
  /// the one before is not sent.
  #[doc(hidden)]
  pub fn geometry_bytes(&self) -> u64 {
    self.renderer.geometry_bytes()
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
      shape::expand_stroke(&shape::for_device(stroke, self.prep.straight), *origin, out);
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
        levels.straight = scene.straight;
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

  /// Whether strokes are lifted and every lifted stroke appears in `keys`, in its block or another one (e.g. a move delta
  /// replacing them all, so [`Canvas::unlift`] can skip restoring the hidden originals).
  pub fn lift_covered_by(&self, keys: &[(BlockId, StrokeId)]) -> bool {
    if self.lifted.is_empty() || keys.len() < self.lifted.len() {
      return false;
    }
    let set: HashSet<StrokeId> = keys.iter().map(|k| k.1).collect();
    self.lifted.iter().all(|k| set.contains(&k.1))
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

  /// Whether images or PDF tiles that are here still wait for their upload (a few MB per frame, visible ones first), the
  /// last frame drew ink of a tile still to upload at a coarser level, or only the part on screen
  /// ([`Canvas::set_shown`]), or a zoom left out what is near the view. Hosts keep requesting frames while this is true.
  pub fn is_loading(&self) -> bool {
    self.wants_frame() || self.ink_waiting()
  }

  /// [`Self::is_loading`] without ink that no frame needed so far: for that [`Self::send_ink`] is enough.
  pub fn wants_frame(&self) -> bool {
    self.renderer.images_pending()
      || !self.renderer.pending_image_uploads.is_empty()
      || self.pdf_uploads_waiting() > 0
      || self.renderer.ink_missing()
      || self.renderer.partly_drawn()
      || self.zoom_held
  }

  /// Whether its last frame drew the view that the last one of `other` did, with every picture and PDF page of it, each
  /// at least as sharp as there, or as sharp as the view can show.
  pub fn shows_all_of(&self, other: &Canvas) -> bool {
    let (Some(before), Some(was)) = (&other.plan, &other.scene) else {
      return true;
    };
    let (Some(now), Some(is)) = (&self.plan, &self.scene) else {
      return false;
    };
    if before.view != now.view {
      return false;
    }
    let k = now.view.px_per_pt();
    let seen = |q: &scene::ImageQuad| render::intersects(q.rect, now.visible);
    let images = was.images.iter().zip(&before.images).filter(|(q, _)| seen(q));
    let drawn = |hash, side| {
      let mut same = is
        .images
        .iter()
        .zip(&now.images)
        .filter(|(q, _)| q.hash == hash && seen(q));
      same.all(|(_, key)| key.is_some_and(|key| key.max_side >= side))
    };
    let side = |q: &scene::ImageQuad| tier_side_for(q.rect.size.width.max(q.rect.size.height) * k, q.max_side);
    images
      .filter_map(|(q, key)| key.map(|key| (key.hash, key.max_side.min(side(q)))))
      .all(|(hash, side)| drawn(hash, side))
      && pdf::as_sharp((&is.pdf, &now.pdf), (&was.pdf, &before.pdf), now.visible, k)
  }

  /// Whether the GPU still lacks ink of the page that no frame needed so far.
  pub fn ink_waiting(&self) -> bool {
    self.renderer.waiting_bytes() > 0
  }

  /// Sends the next portion of that ink without drawing: a frame would do it too, but show what is on screen already.
  pub fn send_ink(&mut self, queue: &wgpu::Queue) {
    self.renderer.send_ink(queue);
  }

  /// PDF tiles handed in and not uploaded yet: a host that must save memory renders no more until they are.
  pub fn pdf_uploads_waiting(&self) -> usize {
    self.renderer.pdf_tiles.uploads_waiting()
  }

  /// Their pixels, in bytes: hosts stop rendering at [`pdf::MAX_WAITING_BYTES`].
  pub fn pdf_upload_bytes_waiting(&self) -> u64 {
    self.renderer.pdf_tiles.upload_bytes_waiting()
  }

  /// Images handed in and not uploaded yet.
  pub fn image_uploads_waiting(&self) -> usize {
    self.renderer.pending_image_uploads.len()
  }

  /// [`Canvas::take_pdf_requests`] and [`Canvas::take_image_requests`] of the last frame, to replace what waits in the
  /// host's queues; `None` if nothing was drawn since the last call, so they stay as they are.
  pub fn take_missing(&mut self) -> Option<(Vec<PdfTileRequest>, Vec<ImageRequest>)> {
    // a host paint that drew nothing leaves `begun` behind: clear it so the next input frame does not load
    self.begun = false;
    std::mem::take(&mut self.missing_listed).then(|| (self.take_pdf_requests(), self.take_image_requests()))
  }

  /// Images loaded on demand ([`CanvasOptions::async_images`]) the last `render` was missing in view or near it, most
  /// urgent first. Decode each with [`decode_image`] off the UI thread and hand it back with [`Canvas::set_image`] (or
  /// [`Canvas::image_failed`]), then ask for a redraw. Every frame lists what it still misses, so the list replaces
  /// the one before ([`schedule::WorkQueue`]). Until then an image draws another decode of it or a placeholder box,
  /// and [`Canvas::is_loading`] stays false.
  pub fn take_image_requests(&mut self) -> Vec<ImageRequest> {
    std::mem::take(&mut self.image_requests)
  }

  /// A decoded image for a request: uploaded in the next frames, a few MB per frame.
  pub fn set_image(&mut self, key: ImageKey, decoded: Decoded) {
    if self.failed_images.contains(&key.hash) || self.renderer.image_gpu.contains(&key) {
      return;
    }
    self.renderer.pending_image_uploads.push_back((key, decoded));
  }

  /// The image cannot be decoded: it draws as a missing image and is not asked for again.
  pub fn image_failed(&mut self, key: ImageKey) {
    self.failed_images.insert(key.hash);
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

  /// Test hook: bytes of CPU shape copies the current page still holds (0 once uploaded, some frames after it is
  /// shown).
  #[doc(hidden)]
  pub fn cpu_shape_bytes(&self) -> usize {
    self.renderer.waiting_bytes() + self.scene.as_ref().map_or(0, Scene::cpu_shape_bytes)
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

  /// PDF tile and image bytes uploaded per `render` (at least one of them), so `set_prepared` of an image-heavy page does
  /// not block the UI thread, half as many while the view moves. Default [`DEFAULT_UPLOAD_BUDGET`]; `u64::MAX` uploads everything in the next frame.
  pub fn set_upload_budget(&mut self, bytes: u64) {
    self.upload_budget = bytes;
  }

  /// Number of strokes drawn on top of the page since it was uploaded. Hosts prepare the page again in the
  /// background when this grows, so z-order and memory stay exact.
  pub fn added_strokes(&self) -> usize {
    self.added.len()
  }

  /// Strokes in progress, in page coordinates, drawn above everything; replaces the previous wet strokes. Only what
  /// changed of them is uploaded, and of the first curve only the end is worked out again, so calling it on every input
  /// event is cheap.
  pub fn set_wet(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, strokes: &[Stroke]) {
    self.wet = !strokes.is_empty();
    self.overlay_changed = true;
    if let [s] = strokes
      && s.is_curved()
      && s.tool != InkTool::Highlighter
    {
      self
        .renderer
        .set_wet_curve(device, queue, self.wet_curve.linked(s, self.prep.straight));
      return;
    }
    let (mut ink, mut highlighter) = std::mem::take(&mut self.wet_shapes);
    ink.clear();
    highlighter.clear();
    let curve = strokes.iter().position(Stroke::is_curved);
    if curve.is_none() {
      self.wet_curve.clear();
    }
    for (i, stroke) in strokes.iter().enumerate() {
      let out = if stroke.tool == InkTool::Highlighter {
        &mut highlighter
      } else {
        &mut ink
      };
      if curve == Some(i) {
        out.extend_from_slice(self.wet_curve.shapes(stroke, self.prep.straight));
      } else {
        shape::expand_stroke(&shape::for_device(stroke, self.prep.straight), Point::ZERO, out);
      }
    }
    self.renderer.set_wet(device, queue, &mut ink, &highlighter);
    self.wet_shapes = (ink, highlighter);
  }

  /// Shows the tip of a hovering pointer above the page from the next frame on; `None` shows none. It is not part of
  /// the page: a frame that differs only in it reuses the rendered page.
  pub fn set_preview(&mut self, preview: Option<Preview>) {
    self.renderer.preview = preview;
    self.overlay_changed = true;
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

  /// Test hook: how often the places of the added strokes were worked out so far.
  #[doc(hidden)]
  pub fn places_found(&self) -> u64 {
    self.places_found
  }

  /// Test hook: how often a prepared page was taken over so far.
  #[doc(hidden)]
  pub fn prepares(&self) -> u64 {
    self.prepares
  }

  /// Test hook: full page renders so far (frames not drawn from the page cache).
  #[doc(hidden)]
  pub fn page_renders(&self) -> u64 {
    self.renderer.page_renders()
  }

  /// Test hook: how often only a part was drawn into the cached page: the surroundings of moving highlighter ink, or
  /// what came into sight when the target grew.
  #[doc(hidden)]
  pub fn page_patches(&self) -> u64 {
    self.renderer.page_patches()
  }

  /// Test hook: how often the cached page was drawn onto a target, with what lies above it.
  #[doc(hidden)]
  pub fn composites(&self) -> u64 {
    self.renderer.composites()
  }

  /// Test hook: how often a cached page that was not drawn was read into one pixel, on a software adapter only.
  #[doc(hidden)]
  pub fn warmed(&self) -> u64 {
    self.renderer.warmed()
  }

  /// Pixels drawn for those parts.
  pub fn patched_px(&self) -> u64 {
    self.renderer.patched_px()
  }

  /// What the last frame did, for traces.
  pub fn frame_stats(&self) -> FrameStats {
    self.renderer.frame
  }

  /// PDF tiles the last frame that loads asked for, also those for later.
  pub fn pdf_tiles_pending(&self) -> usize {
    self.plan.as_ref().map_or(0, |p| p.asked.0)
  }

  /// Images the last frame that loads asked for, also those for later.
  pub fn images_requested(&self) -> usize {
    self.plan.as_ref().map_or(0, |p| p.asked.1)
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
    let shapes = |a: &Added| if a.hidden || a.highlighter { 0 } else { a.shapes.len() };
    let mut ink = Vec::with_capacity(self.added.iter().map(shapes).sum());
    let mut highlighter = Vec::new();
    for a in self.added.iter().filter(|a| !a.hidden) {
      if a.highlighter {
        highlighter.extend_from_slice(&a.shapes);
      } else {
        ink.extend_from_slice(&a.shapes);
      }
    }
    self.renderer.places = self.places();
    self.renderer.set_delta(device, queue, &mut ink, &highlighter, area);
  }

  /// Draw the page. PDF pages draw from tiles the host renders: after a frame, [`Canvas::take_pdf_requests`] lists
  /// missing ones; until they arrive a page shows the best tiles at hand, its preview or a placeholder.
  pub fn render(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::TextureView, view: &View) {
    let begun = std::mem::take(&mut self.begun);
    let input = std::mem::take(&mut self.overlay_changed) && !begun;
    let same = |p: &Plan| p.view == *view && p.shown == self.shown;
    let load = if input && self.plan.as_ref().is_some_and(same) {
      None
    } else {
      Some(self.load(device, queue, view))
    };
    let (pdf, images, pictures) = self
      .plan
      .as_ref()
      .map_or((&[][..], &[][..], 0), |p| (&p.pdf, &p.images, p.pictures));
    self.renderer.render(
      device,
      queue,
      target,
      view,
      self.scene.as_ref(),
      &mut self.fonts,
      pdf,
      images,
      pictures,
      load,
    );
    if load.is_some() {
      self.renderer.evict_pdf_tiles();
      self.renderer.image_gpu.evict();
    }
  }

  /// Uploads what the host handed in, plans what `view` draws and lists what is missing. Returns the areas whose ink is
  /// loaded: the one on screen, then the one ahead.
  fn load(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, view: &View) -> (Rect, Rect) {
    let moved = self.plan.as_ref().is_some_and(|p| p.view != *view);
    self.still_frames = match self.plan.as_ref().is_some_and(|p| p.view == *view) {
      true => self.still_frames.saturating_add(1),
      false => 0,
    };
    let part = self.shown.filter(|_| self.still_frames < REST_FRAMES);
    self.renderer.part = part;
    let on_screen = View {
      size_px: part.map_or(view.size_px, |(w, h)| (w.min(view.size_px.0), h.min(view.size_px.1))),
      ..*view
    };
    let visible = on_screen.visible();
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
    // frames of a moving view or of a stroke in progress stay short
    let calm = !moved && !self.wet && self.lifted.is_empty();
    let budget = if calm {
      self.upload_budget
    } else {
      self.upload_budget / 2
    };
    let limits = self.upload_limits(calm);
    let motion = self.speed.next(&on_screen, self.scroll_velocity);
    self.renderer.scrolling = self.speed.moving();
    let slots = self.scene.as_ref().map_or(&[][..], |s| &s.pdf);
    let k = view.px_per_pt();
    self.renderer.pdf_tiles.budget = self.pdf_budget.unwrap_or_else(|| pdf::budget_for(view.size_px));
    let uploads = if std::mem::take(&mut self.image_held) {
      Vec::new()
    } else {
      self.renderer.pdf_tiles.take_uploads(slots, k, &motion, limits)
    };
    let sent = uploads.iter().map(|u| u.bytes()).sum();
    for upload in uploads {
      self.renderer.upload_tile(device, queue, upload);
    }
    let pdf = self.renderer.pdf_tiles.frame(slots, k, &motion);
    self.zoom_held = pdf.held;
    let pdf = pdf.draws;
    let images = self.load_images(device, queue, view, &motion, sent, budget);
    let pictures = self.renderer.pictures(&pdf, &images);
    self.plan = Some(Plan {
      view: *view,
      shown: self.shown,
      visible,
      pdf,
      images,
      pictures,
      asked: (self.renderer.pdf_tiles.requested(), self.image_requests.len()),
    });
    self.missing_listed = true;
    (visible, nav::prefetch_rect(motion.visible, motion.velocity()))
  }

  fn upload_limits(&self, calm: bool) -> UploadLimits {
    let (all, tiles) = (self.upload_budget, &self.renderer.pdf_tiles);
    if tiles.staged() {
      // the GPU copies 4 MiB in about 0.2 ms
      let behind = tiles.upload_bytes_waiting() >= MAX_WAITING_BYTES;
      let near = if behind { all } else { all / 2 };
      let in_view = if calm { u64::MAX } else { near };
      return UploadLimits {
        bare: in_view,
        in_view,
        near,
      };
    }
    let strip = all / 8;
    UploadLimits {
      bare: all,
      in_view: if calm { all } else { strip },
      near: strip,
    }
  }

  /// Uploads delivered on-demand images, then picks the decode each one in view draws and asks for what is missing
  /// in view or near it. Returns the decode per `Scene::images` entry.
  ///
  /// Decoding costs the same at every size, so an image is asked for once, at the size it is shown at.
  fn load_images(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    view: &View,
    motion: &Motion,
    pdf_bytes: u64,
    budget: u64,
  ) -> Vec<Option<ImageKey>> {
    self.rank_delivered_images(motion);
    self.renderer.upload_delivered(device, queue, budget, pdf_bytes);
    self.image_held = pdf_bytes > 0 && self.image_waits_in_view(motion);
    self.image_requests.clear();
    let arrived: HashSet<ImageKey> = self.renderer.pending_image_uploads.iter().map(|(k, _)| *k).collect();
    let gpu = &mut self.renderer.image_gpu;
    gpu.begin_frame();
    let Some(scene) = &self.scene else {
      return Vec::new();
    };
    if scene.images.iter().all(|q| q.texture.is_some()) {
      return Vec::new();
    }
    let visible = motion.visible;
    let near = motion.reach(IMAGES_AHEAD_SECS, IMAGES_AHEAD_VIEWPORTS);
    let k = view.px_per_pt();
    let side_of = |q: &scene::ImageQuad| tier_side_for(q.rect.size.width.max(q.rect.size.height) * k, q.max_side);
    let key = |q: &scene::ImageQuad, max_side| ImageKey { hash: q.hash, max_side };
    let mut draws = vec![None; scene.images.len()];
    let mut marks = Vec::new();
    let mut wanted: Vec<(u8, f32, ImageKey, AssetId)> = Vec::new();
    // images in view first: they are drawn, so they stay even above the budget
    let mut used = 0u64;
    let mut ahead = Vec::new();
    for (i, q) in scene.images.iter().enumerate() {
      if q.texture.is_some() {
        continue;
      }
      if !render::intersects(q.rect, visible) {
        if render::intersects(q.rect, near) && !q.pending_size && !self.failed_images.contains(&q.hash) {
          ahead.push((motion.eta(q.rect), q));
        }
        continue;
      }
      let mark = if self.failed_images.contains(&q.hash) {
        ImageMark::Failed
      } else if q.pending_size {
        ImageMark::Loading
      } else {
        let side = side_of(q);
        let resident = gpu.best(&q.hash, side, true);
        used += resident.and_then(|r| gpu.bytes_of(&r)).unwrap_or(0);
        if resident.is_none_or(|r| r.max_side < side) {
          let priority = if resident.is_none() { 0 } else { 1 };
          wanted.push((priority, motion.distance(q.rect), key(q, side), q.asset));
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
    ahead.sort_by(|(a, _), (b, _)| a.total_cmp(b));
    for (eta, q) in ahead {
      let side = side_of(q);
      let resident = gpu.best(&q.hash, side, false).filter(|r| r.max_side >= side);
      let cost = resident.map_or_else(|| estimated_bytes(q, side), |r| gpu.bytes_of(&r).unwrap_or(0));
      if cost > room {
        continue;
      }
      room -= cost;
      match resident {
        Some(r) => gpu.keep(&r),
        None => {
          // shown until its new size is there
          let smaller = gpu.best(&q.hash, side, false);
          smaller.inspect(|r| gpu.keep(r));
          // the next frames may need another size: only what would show nothing is loaded
          if motion.zooming() && smaller.is_some() {
            self.zoom_held = true;
          } else {
            wanted.push((3, eta, key(q, side), q.asset));
          }
        }
      }
    }
    wanted.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut asked = arrived;
    let srgb = self.prep.srgb;
    self.image_requests = wanted
      .into_iter()
      .filter(|(_, _, key, _)| asked.insert(*key))
      .map(|(priority, _, key, asset)| ImageRequest {
        key,
        asset,
        priority,
        srgb,
      })
      .collect();
    self.renderer.mark_images(queue, scene, &marks);
    draws
  }

  /// Whether the next image to upload is in view.
  fn image_waits_in_view(&self, motion: &Motion) -> bool {
    let (Some((next, _)), Some(scene)) = (self.renderer.pending_image_uploads.front(), &self.scene) else {
      return false;
    };
    let shows = |q: &scene::ImageQuad| q.hash == next.hash && motion.eta(q.rect) <= 0.0;
    scene.images.iter().any(shows)
  }

  /// Puts the images handed in that are seen soonest first and drops those no longer near the view.
  fn rank_delivered_images(&mut self, motion: &Motion) {
    let waiting = &mut self.renderer.pending_image_uploads;
    if waiting.is_empty() {
      return;
    }
    let reach = motion.reach(2.0 * IMAGES_AHEAD_SECS, IMAGES_AHEAD_VIEWPORTS);
    let mut due: HashMap<ContentHash, f32> = HashMap::new();
    for q in self.scene.iter().flat_map(|s| &s.images) {
      if render::intersects(q.rect, reach) {
        let eta = due.entry(q.hash).or_insert(f32::MAX);
        *eta = eta.min(motion.eta(q.rect));
      }
    }
    waiting.retain(|(key, _)| due.contains_key(&key.hash));
    waiting
      .make_contiguous()
      .sort_by(|(a, _), (b, _)| due[&a.hash].total_cmp(&due[&b.hash]));
  }

  /// PDF tiles the last `render` was missing in view or near it, most urgent first. Render each with the host's PDF
  /// library (`oxnote_pdf::PdfFile::render(index, RenderRequest { scale, region: Some(region), .. })`), off the UI
  /// thread, and hand it back with [`Canvas::set_pdf_tile`] or [`Canvas::pdf_tile_failed`]. Every frame lists what it
  /// still misses, so the list replaces the one before ([`schedule::WorkQueue`]).
  pub fn take_pdf_requests(&mut self) -> Vec<PdfTileRequest> {
    self.renderer.pdf_tiles.take_requests()
  }

  /// A rendered tile: premultiplied RGBA8 rows of `size` pixels, uploaded in one of the next frames. Ask for a redraw
  /// afterwards.
  pub fn set_pdf_tile(&mut self, key: PdfTileKey, size: (u32, u32), rgba: Vec<u8>) {
    if size.0 == 0 || size.1 == 0 || rgba.len() as u64 != u64::from(size.0) * u64::from(size.1) * 4 {
      log_error("set_pdf_tile: bitmap size does not match its pixels");
      self.pdf_tile_failed(key);
      return;
    }
    self
      .renderer
      .pdf_tiles
      .arrive(Arrived::new(key, size, Pixels::Rgba(rgba)));
  }

  /// As [`Canvas::set_pdf_tile`], for pixels the host holds: `write` writes rows of them into the tile's texture.
  pub fn set_pdf_tile_rows(&mut self, key: PdfTileKey, size: (u32, u32), write: stage::RowWriter) {
    if size.0 == 0 || size.1 == 0 {
      self.pdf_tile_failed(key);
      return;
    }
    self
      .renderer
      .pdf_tiles
      .arrive(Arrived::new(key, size, Pixels::Host(write)));
  }

  /// Bytes of the tile textures and staging buffers kept for the next tiles.
  pub fn spare_bytes(&self) -> (u64, u64) {
    self.renderer.spare.bytes()
  }

  /// Prepares tiles for [`Canvas::set_staged_pdf_tile`] on worker threads.
  pub fn tile_stager(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> TileStager {
    TileStager::new(device, queue, self.renderer.tile_format(), &self.renderer.spare)
  }

  /// As [`Canvas::set_pdf_tile`], for a tile a [`TileStager`] of this canvas prepared: its frame only has the GPU copy
  /// it.
  pub fn set_staged_pdf_tile(&mut self, key: PdfTileKey, tile: StagedTile) {
    let size = tile.size;
    self
      .renderer
      .pdf_tiles
      .arrive(Arrived::new(key, size, Pixels::Staged(tile)));
  }

  /// The PDF's bytes are not there yet (a sync client is still delivering them): the PDF's pages show their previews
  /// meanwhile ([`Canvas::take_prepare_request`]). The next frames list the tile again.
  pub fn pdf_tile_unavailable(&mut self, key: PdfTileKey) {
    self.fall_back_to_previews(key.asset);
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

  /// Whether a new page would put added strokes at their places that are on top until then. Showing it takes a longer
  /// frame, so the host prepares it, and shows it, only while no input came for a while.
  pub fn calm_request(&self) -> bool {
    self.places_wanted
  }

  /// [`Canvas::calm_request`], answered by the page the host prepares now: not told again until a page is shown.
  pub fn take_calm_request(&mut self) -> bool {
    std::mem::take(&mut self.places_wanted)
  }

  /// Texture memory for PDF tiles; least recently drawn tiles beyond it are dropped. Default [`pdf::budget_for`] the
  /// view.
  pub fn set_pdf_budget(&mut self, bytes: u64) {
    self.pdf_budget = Some(bytes);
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
  /// A standalone CPU-only preparer (no GPU device needed), e.g. for tests and benchmarks that read laid-out bounds
  /// or text lines without rendering.
  pub fn without_gpu(options: CanvasOptions) -> Self {
    Self {
      fonts: Fonts::new(options.system_fonts),
      prep: Prep {
        max_side: MAX_TEXTURE_SIDE,
        srgb: false,
        header_date: options.header_date,
        ink_tile_threshold: INK_TILE_THRESHOLD_SHAPES,
        straight: false,
        prefer_pdf_tiles: options.prefer_pdf_tiles,
        async_images: options.async_images,
      },
      images: ImageCpuCache::new(DEFAULT_IMAGE_CPU_BUDGET),
      pdf_fallback: Arc::new(Mutex::new(HashSet::new())),
    }
  }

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

  /// Page rectangle of every top-level block of the prepared page, as laid out.
  pub fn block_rects(&self) -> &HashMap<BlockId, Rect> {
    &self.scene.blocks
  }

  /// Laid-out visual lines of text block `block` in block-local points (M18-11).
  pub fn text_lines(&self, block: BlockId, band: Option<(f32, f32)>) -> Option<oxnote_core::TextBlockLines> {
    self.scene.text_lines(block, band)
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
  straight: bool,
  prefer_pdf_tiles: bool,
  async_images: bool,
}

impl Prep {
  /// The largest side to decode a picture at that is shown with its longest side at `side` points.
  fn cap(&self, side: Option<f32>) -> u32 {
    side.map_or(self.max_side, |s| {
      ((s * DECODE_PX_PER_PT).ceil() as u32).clamp(1, self.max_side)
    })
  }
}

/// What a page needs besides its content.
#[derive(Default)]
struct Gathered {
  infos: HashMap<AssetId, ImageInfo>,
  missing: HashSet<AssetId>,
  decoded: Vec<Decoded>,
}

impl Gathered {
  fn page(self, mut scene: Scene, fonts_key: u64) -> PreparedPage {
    (scene.image_infos, scene.images_missing) = (self.infos, self.missing);
    PreparedPage {
      scene,
      decoded: self.decoded,
      fonts_key,
    }
  }
}

/// A page being prepared bit by bit ([`Canvas::start_page`]).
pub struct PageWork {
  page: Page,
  resources: PageResources,
  gathered: Gathered,
  layout: Layout,
}

impl PageWork {
  /// As [`Canvas::images_waiting_for_size`] once the page is shown.
  pub fn images_waiting_for_size(&self) -> impl Iterator<Item = ContentHash> {
    let infos = self.gathered.infos.values();
    infos.filter(|i| i.pending_size).map(|i| i.hash)
  }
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
  let gathered = gather(prep, page, context, assets, cache, pdf_fallback);
  let scene = Scene::build(
    page,
    context,
    fonts,
    &gathered.infos,
    prep.header_date,
    prep.ink_tile_threshold,
    prep.straight,
  );
  gathered.page(scene, fonts.key)
}

/// Decodes the pictures of a page, or on demand only finds out which there are.
fn gather(
  prep: Prep,
  page: &Page,
  context: &dyn PageContext,
  assets: &dyn AssetSource,
  cache: &mut ImageCpuCache,
  pdf_fallback: &HashSet<AssetId>,
) -> Gathered {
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
  let mut missing: HashSet<AssetId> = shown.iter().map(|(a, _)| *a).collect();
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
        max_side: prep.cap(side),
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
        max_side: prep.cap(side),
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
  missing.retain(|a| !infos.contains_key(a));
  Gathered {
    infos,
    missing,
    decoded,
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

/// Every image asset of a page with the longest side it is shown at in points, if known: the image's or the block's
/// size, inline images at most the wrap width of their text block (as the scene lays them out).
fn image_assets(page: &Page, keep_preview: &dyn Fn(&PdfPageContent) -> bool) -> Vec<(AssetId, Option<f32>)> {
  let mut out = Vec::new();
  for block in &page.blocks {
    block_images(block, keep_preview, &mut out);
  }
  out
}

/// As [`image_assets`], of one block: image blocks, inline images, PDF page previews.
fn block_images(block: &Block, keep_preview: &dyn Fn(&PdfPageContent) -> bool, out: &mut Vec<(AssetId, Option<f32>)>) {
  let longest = |s: Option<Size>| {
    s.filter(|s| s.width > 0.0 && s.height > 0.0)
      .map(|s| s.width.max(s.height))
  };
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

/// Offscreen helper for tests and headless hosts: renders `view` and returns tightly packed RGBA8 rows
/// (`size_px.0 * size_px.1 * 4` bytes). The canvas format must be an 8-bit RGBA or BGRA format.
pub fn render_to_rgba(device: &wgpu::Device, queue: &wgpu::Queue, canvas: &mut Canvas, view: &View) -> Vec<u8> {
  // headless callers want the finished page, not the first frame of a progressive load
  let budget = std::mem::replace(&mut canvas.upload_budget, u64::MAX);
  let first = HashSet::new();
  while canvas.renderer.upload_images(device, queue, u64::MAX, &first) {}
  let ink = std::mem::replace(&mut canvas.renderer.ink_upload_budget, u64::MAX);
  canvas.begun = true;
  let out = readback(device, queue, canvas, view, false);
  canvas.renderer.ink_upload_budget = ink;
  canvas.upload_budget = budget;
  out
}

/// Like [`render_to_rgba`], but one frame as a window draws it, within the upload budgets: for a host that shows frames
/// this way.
pub fn render_step_to_rgba(device: &wgpu::Device, queue: &wgpu::Queue, canvas: &mut Canvas, view: &View) -> Vec<u8> {
  readback(device, queue, canvas, view, false)
}

/// As [`render_step_to_rgba`], with BGRA8 pixels.
pub fn render_step_to_bgra(device: &wgpu::Device, queue: &wgpu::Queue, canvas: &mut Canvas, view: &View) -> Vec<u8> {
  readback(device, queue, canvas, view, true)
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

#[cfg(not(target_os = "linux"))]
fn readback_workers(_: &wgpu::Device, _: usize) -> usize {
  1
}

/// What the pixels of a picture need on the way out of the buffer.
#[derive(Clone, Copy, Default)]
struct Change {
  /// Red and blue change places.
  swap: bool,
  /// The page cache keeps something else in its alpha.
  opaque: bool,
}

impl Change {
  fn copy(self, from: &[u8], to: &mut [u8]) {
    match (self.swap, self.opaque) {
      (false, false) => to.copy_from_slice(from),
      (true, false) => Self::each(from, to, |[r, g, b, a]| [b, g, r, a]),
      (false, true) => Self::each(from, to, |[r, g, b, _]| [r, g, b, 255]),
      (true, true) => Self::each(from, to, |[r, g, b, _]| [b, g, r, 255]),
    }
  }

  fn each(from: &[u8], to: &mut [u8], f: impl Fn([u8; 4]) -> [u8; 4]) {
    for (from, to) in from.as_chunks().0.iter().zip(to.as_chunks_mut().0) {
      *to = f(*from);
    }
  }
}

fn copy_rows(src: &[u8], stride: usize, dst: &mut [u8], width: usize, workers: usize, change: Change) {
  let copy = |src: &[u8], dst: &mut [u8]| {
    for (from, to) in src.chunks_exact(stride).zip(dst.chunks_exact_mut(width)) {
      change.copy(&from[..width], to);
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

#[test]
fn readback_preserves_rows_across_worker_boundaries() {
  let src: Vec<_> = (0..13 * 16).map(|i| i as u8).collect();
  for (width, swap, opaque) in [12, 16]
    .into_iter()
    .flat_map(|w| [(w, false, false), (w, true, false), (w, false, true), (w, true, true)])
  {
    let mut expected: Vec<_> = src
      .as_chunks::<16>()
      .0
      .iter()
      .flat_map(|row| &row[..width])
      .copied()
      .collect();
    for px in expected.as_chunks_mut::<4>().0 {
      if swap {
        px.swap(0, 2);
      }
      if opaque {
        px[3] = 255;
      }
    }
    for workers in [1, 2, 8, 16] {
      let mut dst = vec![0; expected.len()];
      copy_rows(&src, 16, &mut dst, width, workers, Change { swap, opaque });
      assert_eq!(dst, expected);
    }
  }
}

impl Readback {
  fn pixels(&self, data: &[u8], change: Change) -> Vec<u8> {
    let width = self.size.0 as usize * 4;
    let mut out = vec![0; width * self.size.1 as usize];
    copy_rows(data, self.row as usize, &mut out, width, self.workers, change);
    out
  }
}

fn readback(device: &wgpu::Device, queue: &wgpu::Queue, canvas: &mut Canvas, view: &View, to_bgra: bool) -> Vec<u8> {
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
      workers: readback_workers(device, w as usize * h as usize * 4),
      texture,
      buffer,
      size: (w, h),
      row,
    });
  }
  let rb = canvas.readback.take().expect("readback resources");
  canvas.renderer.read_back = true;
  canvas.render(device, queue, &rb.texture.create_view(&Default::default()), &view);
  canvas.renderer.read_back = false;
  let bare = canvas.renderer.bare_page();
  let change = Change {
    swap: bgra != to_bgra,
    opaque: bare.is_some(),
  };
  let (texture, buffer, row) = (bare.unwrap_or(&rb.texture), &rb.buffer, rb.row);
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
  let out = rb.pixels(&slice.get_mapped_range().expect("readback buffer mapped"), change);
  buffer.unmap();
  canvas.readback = Some(rb);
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
      straight: false,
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
