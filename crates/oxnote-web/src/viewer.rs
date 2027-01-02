//! The browser side: a wgpu surface on a `<canvas>`, the oxnote canvas, and the calls `web/main.js` makes.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use oxnote_canvas::nav::{FRAME_MS, NOTCH_MIN_PX, Navigator, PINCH_PX, ZOOM_PX, line_notch, pixel_notch};
use oxnote_canvas::schedule::WorkQueue;
use oxnote_canvas::{
  BlockChange, BuildPhase, Canvas, CanvasBuilder, HeaderDate, PageWork, PdfTileKey, PdfTileRequest, PlacedBlock,
  Preview, StrokeEvent, TipPace, View,
};
use oxnote_core::{
  AssetId, BlockId, Color, ContentHash, InkPoint, InkTool, PageId, PageResources, Point, Rect, Stroke, StrokeId,
};
use oxnote_editor::pen::{PenButtons, PenStep, PenTip};
use oxnote_editor::route::{Button, Device, InputRouter, Palm, Press, Route, TouchMode};
use oxnote_editor::settings::{PRESSURE_OPTIONS, parse_response};
use oxnote_editor::shortcuts::{Action, Key, all_of};
use oxnote_editor::{
  CommandHost, CommandQueue, Dropped, Editor, EditorError, KeyGroup, Motion, PointerKind, Presets, Sample, Settings,
  TextLinesRequest, TextPointer, TextPos, TextSteps, Tool, ToolKeys, ToolSettings, UndoBatch,
};
use oxnote_i18n::Lang;
use oxnote_pdf::PageLines;
use oxnote_store::Store;
use serde_json::Value;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::js_sys::{Function, Promise, Uint8Array, Uint8ClampedArray};
use web_sys::{HtmlCanvasElement, OffscreenCanvas};

use crate::how::{How, Kept as KeptHow, tool_named};
use crate::keys::{TextKey, text_key};
use crate::lazy::{LazyAssets, Next};
use crate::notebook::{
  AssetFetch, FolderNews, HeldLocks, Inserted, Opened, PageStorage, TreeRefusal, lock_candidates, open_files,
  tree_from_index,
};
use crate::pen;
use crate::said::{self, Reason, Why, read_only_sync_json, sync_json, touch_menu_json};
use crate::scroll;
use crate::settings::merge;
use crate::shortcuts;
use crate::tiles::{Rendering, Strips, TicketBook, TileRenderer, may_start};

/// Time between two displayed frames.
const DISPLAY_MS: f64 = 1000.0 / 60.0;
/// Time per frame for rendering PDF tiles on the main thread; the rest waits for the next frame.
const PDF_BUDGET_MS: f64 = 8.0;
/// Time per frame for decoding images (at least one per frame); the rest waits for the next frame.
const IMAGE_BUDGET_MS: f64 = 8.0;
/// Time per frame for draining queued multi-step undo/redo bursts.
const COMMAND_BUDGET_MS: f64 = 8.0;
/// How long the page is prepared in the call that asks for it: most pages are done by then and show in the next frame.
const PREPARE_FIRST_MS: f64 = 8.0;
/// Rows of a tile rendered at once on the main thread: a tile blocks the page a quarter as long.
const INLINE_ROWS: u32 = 256;
const FIT_MARGIN_PT: f32 = 18.0;
/// Wheel scrolling per line (`WheelEvent.deltaMode` 1), in CSS pixels.
const LINE_PX: f32 = 40.0;
/// A CSS pixel is 1/96 inch.
const MM_PER_CSS_PX: f32 = 25.4 / 96.0;

/// What [`Viewer::route_down`] and [`Viewer::route_on`] answer.
fn route_code(r: Route) -> u8 {
  match r {
    Route::Pointer | Route::CancelThenPointer | Route::EndThenPointer => 1,
    Route::Pan => 2,
    Route::Gesture | Route::View { .. } | Route::Release => 3,
    Route::Ignore => 0,
  }
}

/// The tools as [`Viewer::tools`] numbers them, in the order of the toolbar (`tools` in `web/main.js`).
fn tool_code(tool: Option<Tool>) -> u32 {
  match tool {
    None => 0,
    Some(Tool::Pen) => 1,
    Some(Tool::Pencil) => 2,
    Some(Tool::Highlighter) => 3,
    Some(Tool::Eraser) => 4,
    Some(Tool::Lasso) => 5,
    Some(Tool::Text) => 6,
  }
}

/// Pointer samples that fit into [`Viewer::samples`], six numbers each: x, y, pressure, tilt, azimuth, time.
const SAMPLES: usize = 64;

/// Everything a key (`KeyboardEvent.key`) does, whatever is held with it.
fn actions_of(key: &str) -> impl Iterator<Item = Action> {
  Key::named(key).into_iter().flat_map(all_of)
}

fn now_ms() -> f64 {
  web_sys::window().and_then(|w| w.performance()).map_or(0.0, |p| p.now())
}

/// The editor's clock: wall-clock ms (the log's `time`), monotonic within the page.
fn wall_ms() -> i64 {
  web_sys::window()
    .and_then(|w| w.performance())
    .map_or(0.0, |p| p.time_origin() + p.now()) as i64
}

#[wasm_bindgen]
extern "C" {
  type Date;
  #[wasm_bindgen(constructor)]
  fn new(ms: f64) -> Date;
  #[wasm_bindgen(method, js_name = toLocaleDateString)]
  fn to_locale_date_string(this: &Date, locales: &JsValue, options: &JsValue) -> String;
  #[wasm_bindgen(method, js_name = toLocaleTimeString)]
  fn to_locale_time_string(this: &Date, locales: &JsValue, options: &JsValue) -> String;
  #[wasm_bindgen(js_namespace = JSON, js_name = parse)]
  fn json_parse(text: &str) -> JsValue;

  #[wasm_bindgen(js_name = Error)]
  type CodedError;
  #[wasm_bindgen(constructor, js_class = "Error")]
  fn new(message: &str) -> CodedError;
  #[wasm_bindgen(method, setter)]
  fn set_code(this: &CodedError, code: &str);
  #[wasm_bindgen(method, setter)]
  fn set_said(this: &CodedError, said: &str);
}

/// The page header's date in the browser's locale and time zone: the long date and the short time.
fn format_header_date(created_ms: i64) -> HeaderDate {
  let date = Date::new(created_ms as f64);
  let long = json_parse(r#"{"weekday":"long","year":"numeric","month":"long","day":"numeric"}"#);
  let short = json_parse(r#"{"hour":"2-digit","minute":"2-digit"}"#);
  HeaderDate {
    date: date.to_locale_date_string(&JsValue::UNDEFINED, &long),
    time: date.to_locale_time_string(&JsValue::UNDEFINED, &short),
  }
}

/// An `Error` with a `code` if there is one ([`TreeRefusal::code`]).
fn refusal(why: TreeRefusal) -> JsValue {
  let error = CodedError::new(&why.why.to_string());
  error.set_said(&why.why.said());
  if let Some(code) = why.code {
    error.set_code(code);
  }
  error.into()
}

/// An `Error` whose `said` has the text in every language.
fn thrown(why: impl Into<Why>) -> JsValue {
  refusal(TreeRefusal::from(why.into()))
}

fn js_err(e: impl std::fmt::Display) -> JsValue {
  JsValue::from_str(&e.to_string())
}

#[wasm_bindgen]
pub struct Viewer {
  surface: wgpu::Surface<'static>,
  device: wgpu::Device,
  queue: wgpu::Queue,
  config: wgpu::SurfaceConfiguration,
  canvas: Canvas,
  view: View,
  backend: String,
  webgl: bool,
  files: Vec<(String, Vec<u8>)>,
  unreadable: Vec<(String, String)>,
  /// What the next [`Self::follow`] takes, apart from the files of a notebook that is being opened meanwhile.
  news: FolderNews,
  installation: oxnote_store::MemoryInstallation,
  opened: Option<Opened>,
  pages: Vec<oxnote_core::PageId>,
  bounds: Option<Rect>,
  /// PDF tiles the last frame missed.
  tile_queue: WorkQueue<PdfTileKey, PdfTileRequest>,
  /// Tiles uploaded that the GPU has not finished with.
  uploading: Arc<AtomicU64>,
  /// A tile being rendered in `frame`, a part at a time.
  strips: Option<Strips>,
  /// PDFs opened for inline tiles, by asset id.
  pdf: TileRenderer,
  /// Tiles the PDF worker renders (`set_pdf_worker(true)`), by ticket.
  tickets: TicketBook,
  pdf_worker: bool,
  tiles_inline: u32,
  /// `None`: the hand.
  tool: Option<Tool>,
  /// The keys of the tools, tapped or held.
  keys: ToolKeys,
  text: TextPointer,
  /// A finger has pressed with the text tool: whether it opens a text box shows when it lifts.
  text_finger: bool,
  /// See [`Self::text_quiet`].
  text_quiet: bool,
  title_changed: bool,
  title_language: Lang,
  /// Its key is held: the hand, whatever is selected.
  space: bool,
  /// What the buttons of the pen mean.
  pen: PenButtons,
  /// The pen hovers or draws as an eraser: shown as the tool.
  pen_erases: bool,
  /// The pointer whose stroke is in progress is a pen: its buttons may change what it does.
  pen_draws: bool,
  /// Written by the page ([`Self::samples`]), and the same as they are read.
  samples: Box<[f64; SAMPLES * 6]>,
  moved: Vec<PointerAt>,
  /// The memory for them on the page.
  on_page: Vec<Sample>,
  /// What the last `pointer_down` draws with.
  how: How,
  error: Option<Why>,
  /// The selection is being dragged: its strokes are lifted on the canvas.
  dragging: bool,
  /// Which pointer draws, pans or zooms (fingers pan once a pen was seen).
  router: InputRouter,
  settings: Settings,
  /// What this tab last saw in the browser's storage.
  stored_settings: Settings,
  /// Scroll bounds, the wheel zoom animation and the touch fling.
  nav: Navigator,
  version: scroll::ViewVersion,
  /// The mouse pointer dragging the view (`Route::Pan`): its moves never fling.
  mouse_pan: Option<u32>,
  /// Assets of the notebook to open, listed by size (`add_asset_meta`): their bytes are read when needed.
  asset_meta: Vec<(String, u64)>,
  /// Assets to read, and the images and PDF tiles waiting for them.
  lazy: LazyAssets,
  images_decoded: u32,
  /// When the last pointer sample came (`performance.now()`): a held pointer may send nothing.
  sampled: f64,
  /// The hovering pointer, in canvas pixels.
  hover: Option<(PointerKind, Point)>,
  /// The last frame shows its tip.
  previewing: bool,
  pace: TipPace,
  /// Hide the tip while frames are slow; tests on a software GPU turn it off.
  paced: bool,
  device_lost: Arc<AtomicBool>,
  pulse: Pulse,
  /// Repeatable keyboard commands coalesced until the next animation frame.
  commands: CommandQueue,
  /// Whether `frame()` drained queued commands (the page then refreshes toolbar/status/focus).
  commands_ran: bool,
  preparing: Option<Preparing>,
  /// Oldest first, all for the page that is open.
  held: Vec<Held>,
  /// See [`Viewer::take_dropped`]; without what the editor has.
  dropped: Dropped,
  /// The canvas does not have the overlay as it is now ([`Self::show_wet`]).
  wet_due: bool,
  /// Counts whatever [`Switch`] has to lay the page out again for.
  changes: u64,
  switch: Option<Switch>,
  /// The GPU side given up, until [`Self::drop_retired`].
  retired: Option<Switch>,
  /// Lost conflicts marked as seen for the open notebook on this device.
  seen_conflicts: oxnote_store::SeenConflicts,
  writes: oxnote_store::WriteTracker,
}

/// A canvas element and its device.
#[wasm_bindgen]
pub struct Gpu {
  surface: wgpu::Surface<'static>,
  device: wgpu::Device,
  queue: wgpu::Queue,
  config: wgpu::SurfaceConfiguration,
  backend: String,
  webgl: bool,
  device_lost: Arc<AtomicBool>,
}

/// All a [`Viewer`] has for one canvas element: exchanged as a whole ([`Viewer::swap`]).
struct Side {
  gpu: Gpu,
  canvas: Canvas,
  tile_queue: WorkQueue<PdfTileKey, PdfTileRequest>,
  uploading: Arc<AtomicU64>,
  strips: Option<Strips>,
  tickets: TicketBook,
  lazy: LazyAssets,
  previewing: bool,
  wet_due: bool,
  pulse: Pulse,
}

/// Whether the GPU still shows what it is given. A browser may stop doing so without saying that the device is lost.
#[derive(Default)]
struct Pulse {
  /// Frames in a row without a texture to draw into.
  blank: u32,
  /// Set once the GPU is done with what it had when it was asked; `None`: not asked.
  answered: Option<Arc<AtomicBool>>,
  asked: f64,
  /// Time of frames without the answer.
  silent: f64,
  last: f64,
}

/// So many frames in a row without a texture, or so long without an answer from the GPU: the device counts as lost.
const BLANK_FRAMES: u32 = 60;
const SILENT_MS: f64 = 4000.0;
/// The GPU is asked no more often.
const PULSE_MS: f64 = 1000.0;

fn tell_lost() {
  if let (Some(window), Ok(event)) = (web_sys::window(), web_sys::Event::new("oxnote-device-lost")) {
    let _ = window.dispatch_event(&event);
  }
}

/// The canvas element that is to take over, made ready in short steps ([`Viewer::step_switch`]) while the one on the
/// page goes on.
enum Switch {
  Build(Box<(Gpu, CanvasBuilder)>),
  Fill(Box<Fill>),
}

struct Fill {
  side: Side,
  /// [`Viewer::changes`] the page was laid out with; `None` before.
  changes: Option<u64>,
  work: Option<PageWork>,
  /// The view of the picture in it; `None` if that has to be drawn again.
  drawn: Option<View>,
  /// Set once the GPU was done with a picture of the page: it can be drawn to.
  shown: Option<Arc<AtomicBool>>,
  /// Nothing that is here waits for another frame.
  complete: bool,
}

/// The open page while it is laid out in short steps ([`Viewer::prepare_some`]), and the edits it does not have.
struct Preparing {
  work: PageWork,
  /// The page on screen is another one: it takes no edits.
  switch: bool,
  /// It only puts strokes at their places: laid out and shown in pauses ([`Viewer::places_some`]).
  for_pause: bool,
  /// It is out of date and has to be prepared once more.
  again: bool,
  strokes: Vec<StrokeEvent>,
  blocks: Vec<BlockId>,
  /// What the user did since a switch began, in order: done when the page is there, dropped with it if another one is
  /// opened.
  kept: Vec<Kept>,
  /// A kept click opens a text box: keys go to it.
  typing: bool,
  /// Whether any kept action edits the notebook (not navigation, focus or repeat cancellation).
  has_edits: bool,
  /// What of it would be missed.
  made: Dropped,
}

/// Input for the page that is being opened.
enum Kept {
  /// Moves of the pointer, and when the last one came.
  Moves(Vec<PointerAt>, f64),
  /// Chosen in the toolbar: these stay when the rest is dropped.
  Tool(Option<Tool>),
  Settings(Settings),
  Do(Box<dyn FnOnce(&mut Viewer)>),
}

/// What was drawn and typed for a page while it was being opened, if edits were paused when it was there: done once they
/// go on, seen through the view it was made for.
struct Held {
  page: PageId,
  view: View,
  kept: Vec<Kept>,
  made: Dropped,
}

/// A pointer as the page gives it ([`Viewer::pointer_down`]), in canvas pixels.
#[derive(Clone, Copy)]
struct PointerAt {
  x: f32,
  y: f32,
  pressure: f32,
  tilt: f32,
  azimuth: f32,
  t_ms: f64,
}

#[wasm_bindgen]
impl Gpu {
  /// Sets up WebGPU, or WebGL2 where the browser has no WebGPU or `webgl` is set, on `canvas`. `rest` returns a promise,
  /// awaited between the parts of the work.
  pub async fn of_canvas(canvas: HtmlCanvasElement, webgl: bool, rest: Option<Function>) -> Result<Gpu, JsValue> {
    let size = (canvas.width(), canvas.height());
    Self::of(|| wgpu::SurfaceTarget::Canvas(canvas.clone()), size, webgl, rest).await
  }

  /// Sets up WebGL2 on a canvas that is on no page.
  pub async fn of_offscreen(canvas: OffscreenCanvas, rest: Option<Function>) -> Result<Gpu, JsValue> {
    let size = (canvas.width(), canvas.height());
    Self::of(
      || wgpu::SurfaceTarget::OffscreenCanvas(canvas.clone()),
      size,
      true,
      rest,
    )
    .await
  }
}

impl Gpu {
  async fn of(
    target: impl Fn() -> wgpu::SurfaceTarget<'static>,
    (w, h): (u32, u32),
    webgl: bool,
    rest: Option<Function>,
  ) -> Result<Gpu, JsValue> {
    let rest = async || match &rest {
      Some(rest) => JsFuture::from(Promise::resolve(&rest.call0(&JsValue::NULL)?))
        .await
        .map(|_| ()),
      None => Ok(()),
    };
    // a panic otherwise shows as a bare `unreachable` trap
    std::panic::set_hook(Box::new(|info| {
      web_sys::console::error_1(&JsValue::from_str(&info.to_string()))
    }));
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = if webgl {
      wgpu::Backends::GL
    } else {
      wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL
    };
    let instance = wgpu::util::new_instance_with_webgpu_detection(desc).await;
    let mut surface = instance.create_surface(target()).map_err(js_err)?;
    rest().await?;
    let first = instance
      .request_adapter(&wgpu::RequestAdapterOptions {
        compatible_surface: Some(&surface),
        ..Default::default()
      })
      .await;
    let adapter = match first {
      Ok(a) => a,
      Err(_) => {
        // some browsers report WebGPU but hand out no adapter (headless, blocklisted GPUs): WebGL2 then
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::GL;
        let gl = wgpu::Instance::new(desc);
        surface = gl.create_surface(target()).map_err(js_err)?;
        gl.request_adapter(&wgpu::RequestAdapterOptions {
          compatible_surface: Some(&surface),
          ..Default::default()
        })
        .await
        .map_err(js_err)?
      }
    };
    let info = adapter.get_info();
    rest().await?;
    let (device, queue) = adapter
      .request_device(&wgpu::DeviceDescriptor {
        label: Some("oxnote web"),
        required_limits: adapter.limits(),
        ..Default::default()
      })
      .await
      .map_err(js_err)?;
    rest().await?;
    let device_lost = Arc::new(AtomicBool::new(false));
    let lost = device_lost.clone();
    device.set_device_lost_callback(move |_, _| {
      lost.store(true, Ordering::Relaxed);
      tell_lost();
    });
    if info.backend == wgpu::Backend::Gl {
      // wgpu panics otherwise, which ends the viewer: a lost context makes any call fail
      let lost = device_lost.clone();
      device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
        if !lost.load(Ordering::Relaxed) {
          web_sys::console::error_1(&JsValue::from_str(&e.to_string()));
        }
      }));
    }
    let config = surface
      .get_default_config(&adapter, w.max(1), h.max(1))
      .ok_or_else(|| js_err("the canvas surface is not supported by this adapter"))?; // i18n-ok: diagnostic
    surface.configure(&device, &config);
    Ok(Gpu {
      surface,
      device,
      queue,
      config,
      backend: format!("{:?} ({})", info.backend, info.name),
      webgl: info.backend == wgpu::Backend::Gl,
      device_lost,
    })
  }
}

#[wasm_bindgen]
impl Viewer {
  /// See [`Gpu::of_canvas`].
  pub async fn create(canvas: HtmlCanvasElement, webgl: bool) -> Result<Viewer, JsValue> {
    let Gpu {
      surface,
      device,
      queue,
      config,
      backend,
      webgl,
      device_lost,
    } = Gpu::of_canvas(canvas, webgl, None).await?;
    let canvas = Canvas::with_options(
      &device,
      &queue,
      config.format,
      crate::canvas_options(format_header_date),
    );
    Ok(Viewer {
      view: View::new((config.width, config.height), 1.0),
      surface,
      device,
      queue,
      config,
      canvas,
      backend,
      webgl,
      files: Vec::new(),
      unreadable: Vec::new(),
      news: FolderNews::default(),
      installation: oxnote_store::MemoryInstallation::default(),
      opened: None,
      pages: Vec::new(),
      bounds: None,
      tile_queue: WorkQueue::default(),
      uploading: Arc::default(),
      strips: None,
      pdf: TileRenderer::default(),
      tickets: TicketBook::default(),
      pdf_worker: false,
      tiles_inline: 0,
      tool: None,
      keys: ToolKeys::default(),
      text: TextPointer::default(),
      text_finger: false,
      text_quiet: false,
      title_changed: false,
      title_language: Lang::En,
      space: false,
      pen: PenButtons::default(),
      pen_erases: false,
      pen_draws: false,
      samples: Box::new([0.0; SAMPLES * 6]),
      moved: Vec::with_capacity(SAMPLES),
      on_page: Vec::with_capacity(SAMPLES),
      how: How {
        tool: Tool::Pen,
        settings: Settings::default(),
      },
      router: InputRouter::default(),
      settings: Settings::default(),
      stored_settings: Settings::default(),
      nav: Navigator::default(),
      version: scroll::ViewVersion::default(),
      mouse_pan: None,
      error: None,
      dragging: false,
      asset_meta: Vec::new(),
      lazy: LazyAssets::default(),
      images_decoded: 0,
      sampled: 0.0,
      hover: None,
      previewing: false,
      pace: TipPace::default(),
      paced: true,
      device_lost,
      pulse: Pulse::default(),
      commands: CommandQueue::new(),
      commands_ran: false,
      preparing: None,
      held: Vec::new(),
      dropped: Dropped::default(),
      wet_due: false,
      changes: 0,
      switch: None,
      retired: None,
      seen_conflicts: oxnote_store::SeenConflicts::default(),
      writes: oxnote_store::WriteTracker::default(),
    })
  }

  /// See [`Canvas::finish_late`].
  pub fn finish_late(&mut self) {
    self.canvas.finish_late(&self.device);
  }

  /// Starts to make `gpu` ready to take over; go on with [`Self::step_switch`].
  pub fn begin_switch(&mut self, gpu: Gpu) {
    let options = crate::canvas_options(format_header_date);
    let builder = CanvasBuilder::new(&gpu.device, gpu.config.format, options, Some(&self.canvas));
    self.switch = Some(Switch::Build(Box::new((gpu, builder))));
  }

  /// One short step, layout for about `ms`. Says what it did: "pipelines", "warmup", "layout", "picture", "decode",
  /// "wait" with nothing to do until something arrives, "ready" once [`Self::commit_switch`] shows the page as it is
  /// now, "none" if it cannot go on.
  pub fn step_switch(&mut self, ms: f64) -> String {
    let end = now_ms() + ms;
    let lost = |gpu: &Gpu| gpu.device_lost.load(Ordering::Relaxed);
    let phase = match self.switch.take() {
      Some(Switch::Build(build)) if !lost(&build.0) => {
        let (gpu, mut builder) = *build;
        let phase = builder.step(&gpu.device, &gpu.queue, true);
        self.switch = Some(match phase {
          BuildPhase::Done => Switch::Fill(Box::new(Fill {
            side: Side {
              canvas: builder.finish(&gpu.device, &gpu.queue),
              gpu,
              tile_queue: WorkQueue::default(),
              uploading: Arc::default(),
              strips: None,
              tickets: self.tickets.other(),
              lazy: LazyAssets::default(),
              previewing: false,
              wet_due: false,
              pulse: Pulse::default(),
            },
            changes: None,
            work: None,
            drawn: None,
            shown: None,
            complete: false,
          })),
          _ => Switch::Build(Box::new((gpu, builder))),
        });
        match phase {
          BuildPhase::Pipelines => "pipelines",
          _ => "warmup",
        }
      }
      Some(Switch::Fill(mut fill)) if !lost(&fill.side.gpu) => {
        let phase = self.fill(&mut fill, end);
        self.switch = Some(Switch::Fill(fill));
        phase
      }
      lost => {
        self.retired = lost;
        "none"
      }
    };
    phase.into()
  }

  /// Whether the new canvas may take over: it has a picture of the page as it is now, and nothing that is on screen is
  /// missing in it or less sharp. `anyhow`: the one on screen is lost, so it is enough that the page is laid out and that
  /// a picture was drawn; the rest comes with the next frames.
  pub fn switch_ready(&self, anyhow: bool) -> bool {
    let fill = match &self.switch {
      Some(Switch::Fill(fill)) => fill,
      _ => return false,
    };
    let laid_out = fill.changes == Some(self.changes)
      && fill.work.is_none()
      && !self.opening()
      && self.preparing.as_ref().is_none_or(|p| p.for_pause);
    laid_out
      && !fill.side.gpu.device_lost.load(Ordering::Relaxed)
      && fill.shown.as_ref().is_some_and(|s| s.load(Ordering::Relaxed))
      && (anyhow
        || fill.complete
          && fill.drawn == Some(self.view)
          && !self.dragging
          && fill.side.canvas.shows_all_of(&self.canvas))
  }

  /// The picture was taken out of the new canvas: the next step draws it again.
  pub fn switch_taken(&mut self) {
    if let Some(Switch::Fill(fill)) = &mut self.switch {
      fill.drawn = None;
    }
  }

  /// Goes over to the new canvas; false, with nothing changed, if it is not ready.
  pub fn commit_switch(&mut self, anyhow: bool) -> bool {
    if !self.switch_ready(anyhow) {
      return false;
    }
    let Some(Switch::Fill(mut fill)) = self.switch.take() else {
      return false;
    };
    self.swap(&mut fill.side);
    // of the canvas before, only to put strokes at the places they have here
    self.preparing = None;
    self.retire(Switch::Fill(fill));
    if self.dragging
      && let Some(editor) = self.opened.as_mut().map(|o| &mut o.editor)
      && let Some(offset) = editor.drag_offset()
    {
      let strokes = editor.selected_strokes().unwrap_or_default();
      self.canvas.lift(&self.device, &self.queue, &strokes);
      self.canvas.set_lift_offset(&self.queue, offset);
    }
    self.show_wet();
    true
  }

  /// Whether nothing drawn into the canvas shows any more: its device or context is gone.
  pub fn lost(&self) -> bool {
    self.device_lost.load(Ordering::Relaxed)
  }

  /// The page knows that it is lost: nothing is drawn until another canvas takes over. Edits go on and still lay the
  /// page out; a destroyed device takes no calls for that, which a lost WebGL2 context may answer in ways that panic.
  pub fn lose(&mut self) {
    self.device_lost.store(true, Ordering::Relaxed);
    self.device.destroy();
  }

  pub fn cancel_switch(&mut self) {
    if let Some(switch) = self.switch.take() {
      self.retire(switch);
    }
  }

  /// Frees what a switch left behind, which can take longer than a frame has.
  pub fn drop_retired(&mut self) {
    self.retired = None;
  }

  /// The graphics backend in use, for the status line.
  pub fn backend(&self) -> String {
    self.backend.clone()
  }

  /// One file of what the user picked or dropped; `path` relative to the picked folder.
  pub fn add_file(&mut self, path: String, bytes: Vec<u8>) {
    self.files.push((path, bytes));
  }

  /// An asset of a notebook folder (`<notebook>/assets/...`) by its size only: its bytes are asked for with
  /// `take_asset_requests` when a page needs them.
  pub fn add_asset_meta(&mut self, path: String, size: f64) {
    self.asset_meta.push((path, size as u64));
  }

  /// Assets to read for the open notebook, as JSON `["path", ...]` (paths as picked): hand each to `provide_asset`,
  /// or to `asset_unavailable` if it cannot be read. Each is asked for once until then.
  pub fn take_asset_requests(&mut self) -> String {
    let mut paths = self.lazy.take_requests();
    self.on_other(|v| paths.extend(v.lazy.take_requests()));
    serde_json::to_string(&paths).unwrap_or_else(|_| "[]".into())
  }

  /// The bytes of an asset from `take_asset_requests`: what waited for it is drawn in the next frames.
  pub fn provide_asset(&mut self, path: &str, bytes: Vec<u8>) {
    let Some(opened) = &mut self.opened else { return };
    opened.provide_asset(path, bytes);
    self.on_both(|v| {
      for key in v.lazy.provided(path) {
        v.tile_queue.done(&key);
      }
    });
    if self.waits_for_size(path) {
      self.prepare();
    }
  }

  /// An asset from `take_asset_requests` could not be read: it shows as missing and is listed in the sync status.
  pub fn asset_unavailable(&mut self, path: &str, error: Option<String>) {
    let Some(opened) = &mut self.opened else { return };
    opened.asset_unavailable(path, error.map_or(Reason::NotInFolder, Reason::Other));
    self.on_both(|v| {
      let Some(opened) = &mut v.opened else { return };
      let (tiles, images) = v.lazy.unavailable(path, opened);
      for key in tiles {
        v.fail_tile(key);
      }
      for r in images {
        v.canvas.image_failed(r.key);
      }
    });
    if self.waits_for_size(path) {
      self.prepare();
    }
  }

  /// Images decoded so far (tests).
  pub fn images_decoded(&self) -> u32 {
    self.images_decoded
  }

  /// Frames that drew the whole page so far (tests).
  pub fn page_renders(&self) -> u32 {
    self.canvas.page_renders() as u32
  }

  /// Frames that drew a patch of the page so far (tests).
  pub fn page_patches(&self) -> u32 {
    self.canvas.page_patches() as u32
  }

  /// How often the page was prepared so far (tests).
  pub fn prepares(&self) -> u32 {
    self.canvas.prepares() as u32
  }

  /// Bytes of prepared page geometry sent to the GPU so far (tests).
  pub fn geometry_bytes(&self) -> f64 {
    self.canvas.geometry_bytes() as f64
  }

  /// A file the browser could not read (`File.arrayBuffer` failed, a cloud file not downloaded), with the error.
  pub fn add_unreadable(&mut self, path: String, error: String) {
    self.unreadable.push((path, error));
  }

  /// Takes back the added files whose path starts with `prefix`: they are read again.
  pub fn drop_files(&mut self, prefix: &str) {
    self.files.retain(|(p, _)| !p.starts_with(prefix));
    self.unreadable.retain(|(p, _)| !p.starts_with(prefix));
    self.asset_meta.retain(|(p, _)| !p.starts_with(prefix));
  }

  /// A file of the open notebook as it is in the folder now, for [`Self::follow`].
  pub fn news_file(&mut self, path: String, bytes: Vec<u8>) {
    self.news.files.push((path, bytes));
  }

  pub fn news_unreadable(&mut self, path: String, error: String) {
    self.news.unreadable.push((path, error));
  }

  pub fn news_asset(&mut self, path: String, size: f64) {
    self.news.assets.push((path, size as u64));
  }

  pub fn news_gone(&mut self, path: String) {
    self.news.gone.push(path);
  }

  /// Whether these are the bytes of `path` this page last read or wrote.
  pub fn is_saved(&self, path: &str, bytes: &[u8]) -> bool {
    self.opened.as_ref().is_some_and(|o| o.is_saved(path, bytes))
  }

  /// The folder cannot be read now: edits pause until a [`Self::follow`] can. `said`: the error's text in every
  /// language, if it is one of ours.
  pub fn pause(&mut self, reason: &str, said: Option<String>) {
    self.flush_commands(None);
    if let Some(opened) = &mut self.opened {
      opened.pause(said.map_or_else(|| Reason::from(reason), Reason::Said));
      self.apply_delta();
    }
  }

  /// This browser's device id and how far the logs go that it wrote, as the page keeps them in `localStorage` (empty:
  /// none yet; `None`: it has no storage). To be set before every `open`, which may take a new id. The page must not
  /// parse and write it again: it holds numbers that JavaScript rounds.
  pub fn set_installation(&mut self, stored: Option<String>) {
    let stored = stored.unwrap_or_else(|| {
      let last = self.opened.as_ref().map_or(&self.installation, |o| o.installation());
      last.to_json()
    });
    // the open notebook keeps its own until another one is open
    self.installation = Default::default();
    self.installation.load_json(&stored);
  }

  /// The ids whose locks to take before the notebook with this `oxnote.json` is read, as JSON `{notebook, devices}`.
  pub fn lock_candidates(&self, header: Vec<u8>, stored: &str) -> Option<String> {
    let (notebook, devices) = lock_candidates(header, stored)?;
    Some(serde_json::json!({ "notebook": notebook, "devices": devices }).to_string())
  }

  /// The locks the page holds, as JSON `{notebook, devices, spare}`: for the notebook that is opened next
  /// (`open_now`: for the open one). Without this call every id can be written as.
  pub fn set_locks(&mut self, json: &str, open_now: bool) -> Result<(), JsValue> {
    let locks: HeldLocks = serde_json::from_str(json).map_err(js_err)?;
    match (&self.opened, open_now) {
      (Some(o), true) => locks.give(o.installation()),
      _ => locks.give(&self.installation),
    }
    Ok(())
  }

  /// Who writes the open notebook folder, as JSON `{notebook, device, spare, read_only}`.
  pub fn writer(&self) -> Option<String> {
    serde_json::to_string(&self.opened.as_ref()?.writer()?).ok()
  }

  /// What the paths of this device's log start with.
  pub fn own_log(&self) -> Option<String> {
    self.opened.as_ref()?.own_log()
  }

  /// Whether another tab gave up the id this one writes as.
  pub fn id_lost(&self, stored: &str) -> bool {
    self.opened.as_ref().is_some_and(|o| o.id_lost(stored))
  }

  /// Takes the news as what changed in the folder of the open notebook ([`Opened::follow`]); not while a pointer
  /// draws. Returns JSON `{rows, page, page_away, installation}`: the tree, the index of the open page in it, whether that
  /// page stays open although the tree does not have it now (the canvas keeps showing it, and what is typed and drawn is
  /// kept), and what to store if that changed. A page that is deleted closes. The news needs `oxnote.json` too: with
  /// another format or notebook in it, this throws and edits pause until it is as before.
  pub fn follow(&mut self, stored: Option<String>) -> Result<String, JsValue> {
    let news = std::mem::take(&mut self.news);
    self.flush_commands(None);
    let Some(opened) = &mut self.opened else {
      return Err(js_err("no notebook is open")); // i18n-ok: the page does not call without one
    };
    let installation = opened.follow(news, stored.as_deref()).map_err(thrown);
    let (rows, pages) = tree_from_index(&opened.editor.index());
    let page = opened.editor.page_id();
    self.pages = pages;
    self.apply_delta();
    self.do_held();
    let (page, away) = self.place(page);
    let json = serde_json::json!({ "rows": rows, "page": page, "page_away": away, "installation": installation? });
    Ok(json.to_string())
  }

  /// Creates, renames, moves or deletes a page, section or group (`command`: JSON, see `TreeCommand`). Returns JSON
  /// `{rows, page, id}`: the tree, the index of the page that is open now, and the entry that was created or changed. A
  /// new page is not opened; the neighbour of a deleted open page is. Text and a stroke in progress are stored first, also
  /// those for a page that is still being opened; if that fails or edits are paused, the command is not done. `page_away`
  /// as in [`Self::follow`]. Throws an `Error`, with `code` "changed" for a delete whose `expect` is not what
  /// [`Self::tree_facts`] says now: nothing was deleted then, but text and a stroke are stored.
  pub fn tree_edit(&mut self, command: &str) -> Result<String, JsValue> {
    self.before_tree().map_err(|why| refusal(why.into()))?;
    let Some(opened) = &mut self.opened else {
      return Err(js_err("no notebook is open")); // i18n-ok: the page does not call without one
    };
    let before = opened.editor.page_id();
    let done = opened.tree_edit(command, wall_ms());
    let page = opened.editor.page_id();
    let tree = done.map(|id| (id, tree_from_index(&opened.editor.index())));
    let tree = tree.map(|(id, (rows, pages))| {
      self.pages = pages;
      (id, rows)
    });
    if page.is_some() && page != before {
      self.page_opened();
    } else {
      // also after a refusal: the text box may be closed
      self.apply_delta();
    }
    let (id, rows) = tree.map_err(refusal)?;
    let (page, away) = self.place(page);
    Ok(serde_json::json!({ "rows": rows, "page": page, "page_away": away, "id": id }).to_string())
  }

  /// The index of the open page in the tree, and whether it is open although the tree does not have it: a file of
  /// another device is away for the moment, or groups were moved into each other.
  fn place(&self, open: Option<PageId>) -> (Option<usize>, bool) {
    let page = self.pages.iter().position(|p| Some(*p) == open);
    (page, page.is_none() && open.is_some())
  }

  /// Has what was typed and drawn done, which a command on the tree comes after. Fails, with what waits left waiting,
  /// while edits are paused.
  fn before_tree(&mut self) -> Result<(), Why> {
    match self.refusal_why() {
      Some(why) => Err(why),
      None => self.settle_input(false),
    }
  }

  /// What deleting a page, section or group takes away, itself included: JSON `{pages, strokes, sections, revision}`,
  /// `revision` being the `expect` of the delete. Text and a stroke in progress are stored first, as for
  /// [`Self::tree_edit`]. Reads no page.
  pub fn tree_facts(&mut self, id: &str) -> Result<String, JsValue> {
    self.before_tree().map_err(thrown)?;
    let opened = self.opened.as_mut().ok_or_else(|| js_err("no notebook is open"))?; // i18n-ok: the page does not call without one
    let facts = opened.tree_facts(id, wall_ms()).map_err(thrown);
    self.apply_delta();
    facts
  }

  /// Whether the page, section or group with this id or something around it was deleted. `false` if nothing is known of
  /// it, or if it is only missing for the moment.
  pub fn entry_deleted(&self, id: &str) -> bool {
    self.opened.as_ref().is_some_and(|o| o.entry_deleted(id))
  }

  /// How many strokes and texts are gone since the last call although they were made while edits were possible: another
  /// device deleted their text box or page before they could be stored. Nothing else tells it. To be asked after each
  /// [`Self::follow`], also one that throws. Erases and moves whose target is gone do not count.
  pub fn take_dropped(&mut self) -> usize {
    let editor = self.opened.as_mut().map(|o| o.editor.take_dropped());
    std::mem::take(&mut self.dropped).count() + editor.unwrap_or_default().count()
  }

  /// Whether [`Self::tree_edit`] can write now ([`Opened::tree_writable`]).
  pub fn tree_writable(&self) -> bool {
    self.opened.as_ref().is_some_and(Opened::tree_writable)
  }

  /// To be stored after `open` if the notebook can be saved.
  pub fn installation(&self) -> String {
    self.installation.to_json()
  }

  /// The browser remembers `json` now ([`Opened::note_stored`]).
  pub fn installation_stored(&mut self, json: &str) {
    if let Some(opened) = &mut self.opened {
      opened.note_stored(json);
    }
  }

  /// To be stored in place of `stored` before the changed files are written back.
  pub fn installation_before_saving(&self, stored: &str) -> Option<String> {
    self.opened.as_ref()?.remembered(stored)
  }

  /// To be stored in place of `stored` after the changed files were written back and marked as saved.
  pub fn installation_after_saving(&mut self, stored: &str) -> Option<String> {
    self.opened.as_mut()?.remembered_after_saving(stored)
  }

  /// Opens the added files and shows the first page; returns the tree as JSON (`[{id, kind, depth, label,
  /// page, color}]`).
  pub fn open(&mut self) -> Result<String, JsValue> {
    let files = std::mem::take(&mut self.files);
    let lazy = std::mem::take(&mut self.asset_meta);
    let mut opened =
      open_files(files, std::mem::take(&mut self.unreadable), &self.installation, lazy).map_err(thrown)?;
    self.settings.apply(&mut opened.editor);
    // the toolbar keeps its tool, the new editor starts with the pen
    if let Some(tool) = self.tool {
      opened.editor.set_tool(tool).map_err(thrown)?;
    }
    let (rows, pages) = tree_from_index(&opened.editor.index());
    self.opened = Some(opened);
    self.commands.clear();
    self.commands_ran = false;
    self.pages = pages;
    self.pdf = TileRenderer::default();
    // the next frame lists what it misses again; late replies of the worker are ignored
    self.tickets.clear();
    self.tile_queue.clear();
    self.strips = None;
    self.canvas.clear_notebook();
    self.preparing = None;
    self.held.clear();
    self.dropped = Dropped::default();
    self.lazy = LazyAssets::default();
    self.changes += 1;
    self.on_other(|v| {
      v.canvas.clear_notebook();
      v.tickets.clear();
      v.tile_queue.clear();
      v.strips = None;
      v.lazy = LazyAssets::default();
    });
    if std::mem::take(&mut self.dragging) {
      self.canvas.unlift(&self.device, &self.queue, true);
    }
    self.pen.ends();
    self.pen_draws = false;
    self.pen_shows(PointerKind::Pen);
    if !self.pages.is_empty() {
      self.show_page(0);
    }
    serde_json::to_string(&rows).map_err(js_err)
  }

  pub fn warnings(&self) -> usize {
    self.opened.as_ref().map_or(0, |o| o.warnings.len())
  }

  /// Whether the page at `index` is the open one, also while it is being laid out.
  pub fn page_is_open(&self, index: usize) -> bool {
    let open = self.opened.as_ref().and_then(|o| o.editor.page_id());
    open.is_some() && open == self.pages.get(index).copied()
  }

  /// What was drawn or typed for a page that is still being opened is stored there first.
  /// Returns whether that page is open now; if not, [`Self::take_error`] says why: something on the page before could not
  /// be stored and would be lost.
  pub fn show_page(&mut self, index: usize) -> bool {
    if self.preparing.as_ref().is_some_and(|p| p.has_edits) {
      self.finish_switch();
    }
    self.flush_commands(None);
    let (Some(opened), Some(id)) = (&mut self.opened, self.pages.get(index)) else {
      return false;
    };
    // what is held is for the page that is open
    let held = !self.held.is_empty() && opened.editor.page_id().is_some_and(|open| open != *id);
    let why = match held.then(|| opened.edit_refusal()).flatten() {
      Some(why) => Err(Why::from(why)),
      None => opened.editor.open_page(*id).map_err(Why::from),
    };
    match why {
      Ok(()) => self.page_opened(),
      Err(why) => self.note_error(why),
    }
    self.opened.as_ref().and_then(|o| o.editor.page_id()) == self.pages.get(index).copied()
  }

  /// The editor has another page open: lays it out and shows it.
  fn page_opened(&mut self) {
    self.changes += 1;
    if let Some(opened) = &mut self.opened {
      // it asks for what is done below
      self.title_changed |= opened.editor.take_delta().title_changed;
    }
    self.drop_preparing();
    // a press on the page before is not the first of two here
    self.text.cancel();
    if std::mem::take(&mut self.dragging) {
      self.canvas.unlift(&self.device, &self.queue, true);
    }
    self.nav.stop();
    self.start_prepare(true);
  }

  /// Gives up the page being laid out; what was chosen in the toolbar meanwhile stays.
  fn drop_preparing(&mut self) {
    let (Some(dropped), Some(opened)) = (self.preparing.take(), &mut self.opened) else {
      return;
    };
    for kept in &dropped.kept {
      let _ = match kept {
        Kept::Tool(Some(t)) => opened.editor.set_tool(*t),
        Kept::Settings(settings) => {
          settings.apply(&mut opened.editor);
          Ok(())
        }
        _ => Ok(()),
      };
    }
    self.drop_made(dropped.made);
    // the page asks again whether a text box is open
    self.commands_ran |= !dropped.kept.is_empty();
  }

  /// Whether the page is still being laid out: the caller goes on with [`Self::prepare_some`] in tasks of its own, so
  /// that input and frames come in between. Until then the page on screen stays.
  pub fn preparing(&self) -> bool {
    self.preparing.as_ref().is_some_and(|p| !p.for_pause)
  }

  /// Whether strokes are on top that belong between others: the caller goes on with [`Self::places_some`] in tasks of
  /// its own, but only while no input comes, because the frame that shows them at their places is a long one.
  pub fn places_waiting(&self) -> bool {
    let waiting = || self.opened.is_some() && self.canvas.calm_request();
    self.preparing.as_ref().map_or_else(waiting, |p| p.for_pause)
  }

  /// Lays out more of the page with those strokes at their places for about `ms`; true once it is on the canvas.
  pub fn places_some(&mut self, ms: f64) -> bool {
    if self.preparing.is_none() && self.canvas.take_calm_request() {
      self.begin_page(false, true);
    }
    self.places_waiting() && self.prepare_some(ms)
  }

  /// Whether a page that was opened is not on screen yet: what the user does is kept for it, and no frame shows it
  /// before.
  pub fn opening(&self) -> bool {
    self.preparing.as_ref().is_some_and(|p| p.switch)
  }

  /// Lays out more of the page for about `ms`; true once it is on the canvas, to be drawn with the next frame.
  pub fn prepare_some(&mut self, ms: f64) -> bool {
    let Some(p) = &mut self.preparing else { return false };
    let end = now_ms() + ms;
    let Some(page) = self.canvas.go_on(&mut p.work, &mut || now_ms() >= end) else {
      return false;
    };
    let Some(p) = self.preparing.take() else { return false };
    self.canvas.set_prepared(&self.device, &self.queue, page);
    self.shown(p);
    true
  }

  /// Whether the eraser or the lasso has strokes left to look up slowly: the caller goes on with [`Self::hits_some`]
  /// in tasks of its own. Not before the page is there.
  pub fn hits_waiting(&self) -> bool {
    let Some(opened) = self.opened.as_ref().filter(|_| !self.preparing()) else {
      return false;
    };
    let ed = &opened.editor;
    let chosen = matches!(self.tool, Some(Tool::Eraser | Tool::Lasso)) && !ed.is_read_only();
    ed.hits_waiting() || chosen && ed.page_id().is_some() && !ed.has_hit_index()
  }

  /// Makes more strokes quick to look up, for about `ms`.
  pub fn hits_some(&mut self, ms: f64) {
    let end = now_ms() + ms;
    if let Some(o) = &mut self.opened {
      let ed = &mut o.editor;
      // an error comes up again, and is shown, with the touch that needs them
      let _ = ed.start_hits().and_then(|_| ed.go_on_hits(&mut || now_ms() >= end));
    }
  }

  pub fn write_notebook(&mut self, temporary: bool) {
    self.writes.open(temporary);
  }

  pub fn write_close(&mut self) {
    self.writes.close();
  }

  pub fn write_dirty(&mut self, dirty: bool, now_ms: f64) -> bool {
    self.writes.set_dirty(dirty, now_ms.max(0.0) as u64)
  }

  pub fn write_inking(&mut self, inking: bool, now_ms: f64) -> bool {
    self.writes.set_inking(inking, now_ms.max(0.0) as u64)
  }

  pub fn write_succeeded(&mut self, still_dirty: bool, now_ms: f64) -> bool {
    self.writes.write_succeeded(still_dirty, now_ms.max(0.0) as u64)
  }

  pub fn write_failed(&mut self, reason: String, still_dirty: bool, now_ms: f64) -> bool {
    self.writes.write_failed(reason, still_dirty, now_ms.max(0.0) as u64)
  }

  pub fn write_next_check_ms(&self, now_ms: f64) -> Option<u32> {
    self.writes.next_check_ms(now_ms.max(0.0) as u64)
  }

  /// Resolved state, copy, shared actions and details, or None without a notebook.
  pub fn sync_status(
    &self,
    lang: &str,
    blocked: bool,
    failure: Option<String>,
    mac: bool,
    compact: bool,
  ) -> Option<String> {
    let opened = self.opened.as_ref()?;
    let lang = said::language(lang);
    let Some(status) = opened.sync_report(!compact) else {
      return Some(read_only_sync_json(lang));
    };
    let header = opened.editor.store().and_then(Store::header_error);
    let none = Default::default();
    let reasons = opened.unreadable().unwrap_or(&none);
    let write = self.writes.state(now_ms().max(0.0) as u64);
    let host = oxnote_store::SyncHost {
      no_destination: blocked,
      write,
      ..Default::default()
    };
    let access = said::Access {
      compact,
      host,
      failure: failure.as_deref().or_else(|| self.writes.failure().map(String::as_str)),
      mac,
    };
    Some(sync_json(
      lang,
      status,
      header.as_ref(),
      reasons,
      &self.seen_conflicts,
      access,
    ))
  }

  /// The open notebook's stable UUID string (for per-notebook browser storage), `None` for imports or when closed.
  pub fn notebook_id(&self) -> Option<String> {
    self
      .opened
      .as_ref()
      .and_then(|o| o.editor.store())
      .map(|s| s.notebook_id().0.to_string())
  }

  /// Loads lost conflicts already marked as seen for the open notebook from browser storage JSON.
  pub fn set_seen_conflicts(&mut self, json: &str) {
    self.seen_conflicts = oxnote_store::SeenConflicts::parse_json(json);
  }

  pub fn presented_conflicts(&self) -> String {
    self
      .opened
      .as_ref()
      .and_then(|o| o.sync_status())
      .map(|s| oxnote_store::SeenConflicts::presented(&s).to_json())
      .unwrap_or_default()
  }

  /// Joins any number of serialized `SeenConflicts` JSON strings (passed as a JSON array of strings).
  /// Unreadable entries count as empty and never discard valid ones.
  pub fn join_conflicts(&self, chunks: &str) -> String {
    let mut joined = oxnote_store::SeenConflicts::default();
    if let Ok(parts) = serde_json::from_str::<Vec<String>>(chunks) {
      for part in parts {
        joined.join(&oxnote_store::SeenConflicts::parse_json(&part));
      }
    }
    joined.to_json()
  }

  /// Joins stored `SeenConflicts` JSON chunks with `presented` and drops inactive IDs when the notebook has nothing
  /// missing or unreadable.
  pub fn mark_conflicts_seen(&self, chunks: &str, presented: &str) -> String {
    let mut joined = oxnote_store::SeenConflicts::parse_json(&self.join_conflicts(chunks));
    joined.join(&oxnote_store::SeenConflicts::parse_json(presented));
    if let Some(status) = self.opened.as_ref().and_then(|o| o.sync_report(false)) {
      joined.prune(&status);
    }
    joined.to_json()
  }

  /// Touch switch tooltip, active mode and shared menu entries as JSON in `lang`.
  pub fn touch_menu(&self, lang: &str) -> String {
    touch_menu_json(said::language(lang), self.router.mode(), self.router.touch_draws())
  }

  /// How many operations the open notebook folder has: while that stays, no edit changed the sync status.
  pub fn op_count(&self) -> f64 {
    let store = self.opened.as_ref().and_then(|o| o.editor.store());
    store.map_or(0.0, |s| s.op_count() as f64)
  }

  /// Why edits are refused before they start (this device's log cannot be read), in every language; `None` while they
  /// may start.
  pub fn paused(&self) -> Option<String> {
    Some(self.refusal_why()?.said())
  }

  /// Whether the open notebook can be edited (a notebook folder, not OneNote files).
  pub fn editable(&self) -> bool {
    self.opened.as_ref().is_some_and(|o| !o.editor.is_read_only())
  }

  /// `hand`, `pen`, `pencil`, `marker`, `eraser`, `lasso`, `text`; anything else is the hand (mouse and fingers pan, the pen
  /// keeps writing with the last other tool, the pen tool after the text tool).
  pub fn set_tool(&mut self, name: &str) {
    self.keys.chosen();
    self.select(tool_named(name));
  }

  /// The key of a tool (`action`: its name in the table of shortcuts) went down at `t_ms`, not as a repeat: tapped it
  /// selects the tool, held it lends it, and the hand is only lent. Returns whether `action` was a tool key.
  pub fn tool_key(&mut self, action: &str, t_ms: f64) -> bool {
    match shortcuts::named(action) {
      Some(Action::Hand) => {
        self.lend_hand(true);
        true
      }
      Some(action) if let Some(tool) = action.tool() => {
        let keeps = self.keeps_tool();
        if let Some(tool) = self.keys.press(tool, self.tool, keeps, t_ms as u32) {
          self.select(Some(tool));
        }
        true
      }
      _ => false,
    }
  }

  /// Whether the key is that of a tool and has not been let go: its repeats do nothing, in a text box that was opened
  /// meanwhile neither.
  pub fn holds_key(&self, key: &str) -> bool {
    actions_of(key).any(|a| match a {
      Action::Hand => self.space,
      a => a.tool().is_some_and(|tool| self.keys.holds(tool)),
    })
  }

  /// A key (`KeyboardEvent.key`) was let go at `t_ms`: a tool that it lent goes, and so do the repeats that wait.
  pub fn key_up(&mut self, key: &str, t_ms: f64) {
    for action in actions_of(key) {
      if action == Action::Hand {
        self.lend_hand(false);
      } else if let Some(tool) = action.tool() {
        let keeps = self.keeps_tool();
        if let Some(back) = self.keys.release(tool, t_ms as u32, keeps) {
          self.select(back);
        }
      }
    }
    self.cancel_key_repeats(key);
  }

  /// The page lost the focus or is hidden: no key that is let go is seen any more.
  pub fn keys_lost(&mut self) {
    self.lend_hand(false);
    let keeps = self.keeps_tool();
    if let Some(back) = self.keys.blur(keeps) {
      self.select(back);
    }
    self.cancel_all_key_repeats();
  }

  /// The tool the toolbar highlights (the eraser while the pen erases or hovers as one), and from bit 8 on the selected
  /// one: 0 the hand, then the others in the order of the toolbar. Bit 16: a key lends the hand.
  pub fn tools(&self) -> u32 {
    let erases = self.pen_erases || self.opened.as_ref().is_some_and(|o| o.editor.erasing());
    let shown = if erases { Some(Tool::Eraser) } else { self.tool };
    tool_code(shown) | tool_code(self.tool) << 8 | u32::from(self.space) << 16
  }

  /// Whether pointer input goes to the editor (a tool other than the hand on an editable notebook).
  pub fn inking(&self) -> bool {
    self.tool.is_some() && self.editable()
  }

  /// A pointer goes down at canvas pixel (`x`, `y`). `device`: 0 mouse, 1 pen, 2 touch; `buttons` as
  /// `PointerEvent.buttons`; pressure 0..1 (or negative for none), tilt and azimuth in radians (NaN for none), `t_ms`
  /// as `PointerEvent.timeStamp`; `shift` held: a selection of text goes on up to there.
  #[allow(clippy::too_many_arguments)]
  pub fn pointer_down(
    &mut self,
    device: u8,
    buttons: u16,
    x: f32,
    y: f32,
    pressure: f32,
    tilt: f32,
    azimuth: f32,
    t_ms: f64,
    shift: Option<bool>,
  ) {
    let at = PointerAt {
      x,
      y,
      pressure,
      tilt,
      azimuth,
      t_ms,
    };
    // one that is in contact without a press, as a pen with its button held comes
    self.leave_picked(self.pointer_kind(device, buttons), Point::new(x, y));
    let kind = self.pointer_kind(device, buttons);
    self.keys.used();
    self.pen_draws = pen::device(device) == Device::Pen;
    if self.pen_draws {
      self.pen.step(kind, PenTip::Lands, t_ms as u32);
      self.pen_shows(kind);
    } else {
      self.pen_shows(PointerKind::Pen);
    }
    self.begin(kind, at, shift.unwrap_or(false));
  }

  /// What the stroke in progress draws with, for [`Viewer::pointer_on`] once it has ended.
  pub fn pointer_how(&self) -> String {
    let opening = self.preparing.as_ref().is_some_and(|p| p.switch);
    let editor = self.opened.as_ref().filter(|_| !opening).map(|o| &o.editor);
    serde_json::to_string(&KeptHow::new(&self.how, editor)).unwrap_or_default()
  }

  /// A stroke that was ended too early goes on, as a new one, from (`x`, `y`): with the tool, colour and width in `how`
  /// ([`Viewer::pointer_how`]), whatever is selected by now. If a button of the pen changed meanwhile, it is another
  /// stroke, with what is selected now. The rest as for `pointer_down`.
  #[allow(clippy::too_many_arguments)]
  pub fn pointer_on(
    &mut self,
    device: u8,
    buttons: u16,
    how: &str,
    x: f32,
    y: f32,
    pressure: f32,
    tilt: f32,
    azimuth: f32,
    t_ms: f64,
  ) {
    let Ok(kept) = serde_json::from_str::<KeptHow>(how) else {
      return;
    };
    let at = PointerAt {
      x,
      y,
      pressure,
      tilt,
      azimuth,
      t_ms,
    };
    let (kind, now) = (self.pointer_kind(device, buttons), now_ms());
    self.pen_draws = pen::device(device) == Device::Pen;
    if self.pen_draws {
      self.pen_shows(kind);
      if self.pen.step(kind, PenTip::On, t_ms as u32) != PenStep::GoesOn {
        return self.begin(kind, at, false);
      }
    } else {
      self.pen_shows(PointerKind::Pen);
    }
    self.how = kept.how();
    let ink = self.how.tool.ink().is_some();
    if let Some(p) = self.preparing.as_mut().filter(|p| p.switch && ink) {
      p.made.strokes += 1;
    }
    let go_on = move |v: &mut Viewer| {
      v.flush_commands(None);
      if kept.how().tool == Tool::Text {
        // its press has opened the text box
        return v.text.resume();
      }
      v.text.cancel();
      if v.refuse_paused() {
        return;
      }
      let s = v.sample(&at);
      v.sampled = now;
      let (pixel, settings) = (1.0 / v.view.px_per_pt(), v.settings);
      if let Some(o) = &mut v.opened {
        o.editor.set_pen_pixel(Some(pixel));
      }
      if kind == PointerKind::Eraser || kept.how().tool == Tool::Eraser {
        v.sync_text_lines(|e| e.text_lines_for_eraser(&[s]));
      }
      v.edit(|e| kept.go_on(e, kind, s, &settings));
    };
    match self.preparing.as_ref().is_some_and(|p| p.switch) {
      true => drop(self.keep(true, None, go_on)),
      false => go_on(self),
    }
  }

  /// How long until a stroke held still from now on snaps to a shape (ms), `undefined` while there is none to wait
  /// for: the page then calls `hold`.
  pub fn hold_due(&self) -> Option<f64> {
    let due = self.opened.as_ref()?.editor.hold_due()?;
    Some((f64::from(due) - (now_ms() - self.sampled)).max(0.0))
  }

  /// Snaps the stroke in progress if the pointer has rested long enough; false: nothing changed, no frame is needed.
  pub fn hold(&mut self) -> bool {
    let rested = (now_ms() - self.sampled) as u32;
    let due = self.opened.as_ref().and_then(|o| o.editor.hold_due());
    let held = due.is_some_and(|due| rested >= due);
    if held {
      self.edit(|e| e.pointer_rested(rested));
    }
    held
  }

  /// Whether the stroke in progress shows as a clean shape.
  pub fn snapped(&self) -> bool {
    self.opened.as_ref().is_some_and(|o| o.editor.snapped())
  }

  /// Where the page writes samples for [`Viewer::pointer_moves`]: an address in the memory of the module, for
  /// [`Viewer::samples_max`] times six `f64`: x, y, pressure, tilt, azimuth and time, as for `pointer_down`. It stays
  /// while this viewer lives.
  pub fn samples(&self) -> *const f64 {
    self.samples.as_ptr()
  }

  pub fn samples_max(&self) -> usize {
    SAMPLES
  }

  /// The pointer that draws moved: the first `n` of [`Viewer::samples`], in order, all of one event with `buttons` at
  /// `t_ms`. A button of the pen that changed ends the stroke there, and another one with the other tool goes on.
  pub fn pointer_moves(&mut self, n: usize, buttons: u16, t_ms: f64) {
    let mut moves = std::mem::take(&mut self.moved);
    moves.clear();
    moves.extend(self.samples.as_chunks::<6>().0.iter().take(n).map(|s| PointerAt {
      x: s[0] as f32,
      y: s[1] as f32,
      pressure: s[2] as f32,
      tilt: s[3] as f32,
      azimuth: s[4] as f32,
      t_ms: s[5],
    }));
    self.go_on(&moves, buttons, t_ms);
    self.moved = moves;
  }

  /// The pointer lifted at `t_ms` (`PointerEvent.timeStamp`, NaN if unknown); a touch stroke counts from then when a
  /// pen arrives.
  pub fn pointer_up(&mut self, t_ms: f64) {
    let types = std::mem::take(&mut self.text_finger).then_some(true);
    if self.keep(true, types, move |v| v.pointer_up(t_ms)) {
      return;
    }
    // undo pressed before the lift runs before the stroke is recorded, never after
    self.flush_commands(None);
    if self.text.is_down() {
      let steps = self.text.up();
      return self.select_text(&steps);
    }
    self.sync_text_lines(|e| e.text_lines_for_lift());
    match t_ms.is_finite() && t_ms >= 0.0 {
      true => self.edit(|e| e.pointer_up_at(t_ms as u32)),
      false => self.edit(|e| e.pointer_up()),
    }
  }

  /// Drops the stroke in progress (the browser cancelled the pointer).
  pub fn pointer_cancel(&mut self) {
    if self.keep(false, None, |v| v.pointer_cancel()) {
      self.keeps_one_less();
      return;
    }
    if self.text.is_down() {
      return self.text.cancel();
    }
    self.edit(|e| e.pointer_cancel());
  }

  /// Drops the touch gesture in progress as if it never happened (a palm, or the first of two fingers).
  fn palm_cancel(&mut self) {
    if self.keep(false, None, |v| v.palm_cancel()) {
      self.keeps_one_less();
      return;
    }
    let held = self.text.is_held();
    self.text.cancel();
    if !held {
      self.edit(|e| e.palm_cancel());
    }
  }

  /// A touch contact now measures `width` by `height` CSS pixels: grown into a palm, its stroke is dropped (true:
  /// end it without `pointer_up`) and it no longer pans.
  pub fn touch_size(&mut self, id: u32, width: f32, height: f32) -> bool {
    self.router.touch_size(id, Some(width.max(height) * MM_PER_CSS_PX));
    let cancel = self.router.take_palm().cancel;
    if cancel {
      self.palm_cancel();
    }
    cancel
  }

  /// The settings of this browser as `settings` gave them; whatever is missing or invalid gets its default.
  pub fn set_settings(&mut self, json: &str) {
    self.settings = Settings::parse(json);
    self.stored_settings = self.settings;
    self.router = InputRouter::new(self.settings.touch, self.settings.pen_seen);
    if let Some(o) = &mut self.opened {
      self.settings.apply(&mut o.editor);
    }
  }

  /// The settings to keep in this browser: the writing tools' presets, what touch does, whether a pen was seen.
  pub fn settings(&self) -> String {
    self.current_settings().to_json()
  }

  fn current_settings(&self) -> Settings {
    Settings {
      touch: self.router.mode(),
      pen_seen: self.router.pen_seen(),
      ..self.settings
    }
  }

  /// `tag`: a language of the page's texts, anything else follows the browser.
  pub fn set_language(&mut self, tag: &str) {
    oxnote_i18n::set_choice(&mut self.settings, Lang::from_tag(tag));
  }

  /// Takes over what another tab stored (`stored`, the document of the settings), keeping what was chosen here and is not
  /// stored yet, field by field. Returns the document to store. A tool's presets apply from its next stroke on.
  pub fn merge_settings(&mut self, stored: &str) -> String {
    let current = self.current_settings();
    let document = serde_json::from_str::<Value>(stored).ok().filter(Value::is_object);
    let (merged, stored) = merge(&self.stored_settings, &current, document);
    let settings = Settings::from_value(&merged);
    let router = (current.touch, current.pen_seen) != (settings.touch, settings.pen_seen);
    self.settings = settings;
    self.stored_settings = stored;
    if router {
      self.router = InputRouter::new(settings.touch, settings.pen_seen);
    }
    self.apply_settings();
    merged.to_string()
  }

  /// The document that [`Self::merge_settings`] gave is stored.
  pub fn settings_stored(&mut self) {
    self.stored_settings = self.current_settings();
  }

  /// What the selected writing tool offers and has chosen, as JSON `{colors: [{name, css, on}], widths: [{mm, dot,
  /// name, on}]}` (`dot`: size relative to the widest; `name` in `lang`); `None` for the other tools.
  pub fn pen_row(&self, lang: &str) -> Option<String> {
    let lang = said::language(lang);
    let tool = self.tool?.ink()?;
    let (presets, chosen) = (Presets::of(tool), self.settings.tool(tool));
    let colors = presets.colors.iter();
    let widths = presets.widths_mm.iter();
    let row = serde_json::json!({
      "colors": colors
        .map(|c| serde_json::json!({"name": c.name, "css": c.color.hex_rgb(), "on": *c == chosen.color}))
        .collect::<Vec<_>>(),
      "widths": widths
        .map(|w| serde_json::json!({"mm": w.to_string().parse::<f64>().ok(), "name": oxnote_i18n::format::width(lang, *w), "dot": presets.dot(*w), "on": *w == chosen.width_mm}))
        .collect::<Vec<_>>(),
    });
    Some(row.to_string())
  }

  /// Pen pressure choices for the Settings panel, as JSON `[{name, on}]`: the page has their texts.
  pub fn pressure_options(&self) -> String {
    let current = self.settings.pressure_response();
    let options: Vec<_> = PRESSURE_OPTIONS
      .iter()
      .map(|o| {
        serde_json::json!({
          "name": o.name,
          "on": o.response == current,
        })
      })
      .collect();
    serde_json::Value::Array(options).to_string()
  }

  /// Chooses from `pen_row` for the selected writing tool, from its next stroke on; anything else changes nothing.
  pub fn choose_color(&mut self, name: &str) {
    self.choose(|presets, t| t.color = presets.color(name).unwrap_or(t.color));
  }

  pub fn choose_width(&mut self, mm: f64) {
    self.choose(|presets, t| t.width_mm = presets.width(mm).unwrap_or(t.width_mm));
  }

  /// Sets pen pressure for pen and pencil from the Settings panel, regardless of the active tool.
  pub fn choose_response(&mut self, name: &str) {
    let Some(response) = parse_response(name) else {
      return;
    };
    self.settings.set_pressure_response(response);
    self.apply_settings();
  }

  fn choose(&mut self, change: impl FnOnce(Presets, &mut ToolSettings)) {
    let Some(tool) = self.tool.and_then(Tool::ink) else {
      return;
    };
    change(Presets::of(tool), self.settings.tool_mut(tool));
    self.apply_settings();
  }

  fn apply_settings(&mut self) {
    let settings = self.settings;
    if let Some(p) = self.preparing.as_mut().filter(|p| p.switch) {
      p.kept.push(Kept::Settings(settings));
    } else if let Some(o) = &mut self.opened {
      settings.apply(&mut o.editor);
    }
  }

  pub fn toggle_touch(&mut self) {
    self.router.set_mode(self.router.toggled_touch());
  }

  pub fn set_touch_mode(&mut self, mode: &str) {
    self.router.set_mode(TouchMode::parse(mode).unwrap_or_default());
  }

  /// An action of the user's own: finger strokes before it are not a palm. The page calls it for any press or key
  /// outside the drawing stage (toolbar, page list, panels).
  pub fn keep_touch_strokes(&mut self) {
    if self.keep(false, None, |v| v.keep_touch_strokes()) {
      return;
    }
    if let Some(o) = &mut self.opened {
      o.editor.keep_touch_strokes();
    }
  }

  /// Whether fingers draw with a tool selected (else they pan and zoom).
  pub fn touch_draws(&self) -> bool {
    self.router.touch_draws()
  }

  pub fn pen_seen(&self) -> bool {
    self.router.pen_seen()
  }

  /// The pen hovers at `t_ms` (`PointerEvent.timeStamp`) with `buttons`. Returns the sum of what applies: 1 (the first
  /// pen seen), 2 (the touch stroke in progress was a palm and is dropped: end it without `pointer_up`), 4 (finger
  /// strokes from just before were a palm and are gone), 8 ([`Viewer::tools`] shows another one).
  pub fn pen_hover(&mut self, buttons: u16, t_ms: f64) -> u8 {
    let shows = self.pen_air(buttons, t_ms);
    let first = self.router.pen_hover(t_ms);
    let palm = self.apply_palm();
    u8::from(first) | u8::from(palm.cancel) << 1 | u8::from(palm.retract_since.is_some()) << 2 | u8::from(shows) << 3
  }

  /// A pointer (`device` and `buttons` as in `pointer_down`) hovers at canvas pixel (`x`, `y`): the frames from now on
  /// show what it would do there. Whether the next one differs.
  pub fn hover(&mut self, device: u8, buttons: u16, x: f32, y: f32) -> bool {
    self.hover = Some((self.pointer_kind(device, buttons), Point::new(x, y)));
    if self.opening() {
      // the tip comes with the page, until then there is the cursor
      return false;
    }
    self.preview() != self.canvas.preview()
      || self.paced && self.wanted_preview().is_some() && self.pace.probe_due(now_ms())
  }

  /// Whether the system cursor takes over from the tip while frames are slow (it does by default).
  pub fn pace_tip(&mut self, on: bool) {
    self.paced = on;
  }

  /// No pointer hovers any more. Whether the next frame differs.
  pub fn hover_end(&mut self) -> bool {
    self.hover = None;
    !self.opening() && self.canvas.preview().is_some()
  }

  /// Whether the frame on screen shows the hovering tip: the page hides the cursor exactly then. Not while a page is
  /// being opened: no frame follows the pointer then.
  pub fn previewing(&self) -> bool {
    self.previewing && !self.opening() && !self.device_lost.load(Ordering::Relaxed)
  }

  /// Applies what the pen arriving did to touch strokes ([`Palm`]).
  fn apply_palm(&mut self) -> Palm {
    let palm = self.router.take_palm();
    if palm.cancel {
      self.palm_cancel();
    }
    if let Some(since) = palm.retract_since {
      let retract = move |v: &mut Viewer| v.edit(|e| e.retract_touch(since).map(drop));
      match self.keep(true, None, retract) {
        true => self.keeps_one_less(),
        false => retract(self),
      }
    }
    palm
  }

  /// The pen is out of range. Whether [`Viewer::tools`] shows another one.
  pub fn pen_leave(&mut self) -> bool {
    self.router.pen_leave();
    self.pen_shows(PointerKind::Pen)
  }

  /// A pointer (`device`: 0 mouse, 1 pen, 2 touch) goes down at canvas pixel (`x`, `y`): 0 it is ignored, 1 it draws
  /// (to `pointer_down`), 2 it drags the view, 3 it is part of a touch pan or zoom (the stroke of the first finger, if
  /// it had begun one, is dropped: end it without `pointer_up`).
  /// `button` as `PointerEvent.button` (0 left, 1 middle, 2 right), `ctrl`: Ctrl or Cmd held (a left drag pans); a pen
  /// draws with any of them. A read-only notebook pans with mouse and finger as the hand does. `width`, `height`: the contact
  /// size in CSS pixels (`PointerEvent.width`, `height`; 1 where the browser does not know it): a touch larger than a
  /// finger is a palm and ignored. A pen touching down may take back finger strokes from just before (a palm).
  #[allow(clippy::too_many_arguments)]
  pub fn route_down(
    &mut self,
    id: u32,
    device: u8,
    x: f32,
    y: f32,
    t_ms: f64,
    button: i16,
    ctrl: bool,
    width: f32,
    height: f32,
  ) -> u8 {
    let device = pen::device(device);
    let button = match button {
      _ if device == Device::Pen => Button::Primary,
      1 => Button::Middle,
      2..=4 => Button::Secondary,
      _ => Button::Primary,
    };
    let device = match device {
      // with the hand the pen would write
      Device::Pen if self.space => Device::Mouse,
      device => device,
    };
    self.leave_picked(pen::kind(device), Point::new(x, y));
    let press = Press {
      hand: self.pans_at(self.tool, Point::new(x, y)),
      button,
      ctrl: ctrl && device != Device::Pen,
      contact_mm: (device == Device::Touch).then(|| width.max(height) * MM_PER_CSS_PX),
    };
    self.route(id, device, (x, y), t_ms, press)
  }

  /// Whether a finger that is held at canvas pixel (`x`, `y`) asks for a menu: where it would only move the page, and with
  /// the text tool on typed text. Elsewhere it draws, and holds still for a shape.
  pub fn holds_at(&mut self, x: f32, y: f32) -> bool {
    let (px, p) = (Point::new(x, y), self.view.to_page(Point::new(x, y)));
    let inside = self
      .opened
      .as_mut()
      .is_some_and(|o| o.editor.typing_at(p) || o.editor.editing_title() && self.canvas.title_hit(p, 0.0).is_some());
    let tool = self.keys.tool_for(self.tool, PointerKind::Touch, inside);
    if !self.router.touch_draws() || self.pans_at(tool, px) {
      return true;
    }
    let canvas = &self.canvas;
    let picks = |o: &mut Opened| {
      o.editor.can_edit_title() && canvas.title_hit(p, 0.0).is_some()
        || o.editor.text_picks(p, |block, p| canvas.text_hit(block, p))
    };
    tool == Some(Tool::Text) && !self.opening() && self.opened.as_mut().is_some_and(picks)
  }

  /// Whether a press at `px` moves the page with `tool`, where a mouse and a finger would draw.
  fn pans_at(&mut self, tool: Option<Tool>, px: Point) -> bool {
    self.space || tool.is_none() || !self.editable() && !(tool == Some(Tool::Text) && self.has_text_at(px))
  }

  fn has_text_at(&mut self, px: Point) -> bool {
    let p = self.view.to_page(px);
    !self.opening() && self.opened.as_mut().is_some_and(|o| o.editor.has_text_at(p))
  }

  /// `route_down` for a pointer whose stroke goes on ([`Viewer::pointer_on`]): it draws, whatever is selected by now.
  #[allow(clippy::too_many_arguments)]
  pub fn route_on(&mut self, id: u32, device: u8, x: f32, y: f32, t_ms: f64, width: f32, height: f32) -> u8 {
    let device = pen::device(device);
    let press = Press {
      contact_mm: (device == Device::Touch).then(|| width.max(height) * MM_PER_CSS_PX),
      ..Default::default()
    };
    let mode = self.router.mode();
    if device == Device::Touch && !self.router.touch_draws() {
      self.router.set_mode(TouchMode::Draw);
    }
    let route = self.route(id, device, (x, y), t_ms, press);
    if self.router.mode() != mode {
      self.router.set_mode(mode);
    }
    route
  }

  /// A pointer moves at `t_ms` (`PointerEvent.timeStamp`): whether a touch gesture or a drag moved the view (redraw).
  pub fn route_move(&mut self, id: u32, x: f32, y: f32, t_ms: f64) -> bool {
    let route = self.router.moved(id, (x, y));
    if let Route::View { dx, dy, factor, at } = route {
      let mouse = self.mouse_pan == Some(id);
      let drag = move |v: &mut Viewer| {
        if mouse {
          v.nav.pan(&mut v.view, dx, dy);
        } else if factor == 1.0 {
          v.nav.touch_pan(&mut v.view, dx, dy, t_ms);
        } else {
          v.nav.pan(&mut v.view, dx, dy);
          v.nav.zoom_by(&mut v.view, factor, Point::new(at.0, at.1));
        }
      };
      if !self.keep(false, None, drag) {
        drag(self);
      }
      return true;
    }
    false
  }

  /// A pointer lifts or is cancelled at `t_ms`, for certain. The sum of what applies: 1 (the last finger of a touch
  /// gesture that moved: the page flings on, `frame` animates it), 2 ([`Viewer::tools`] shows another one).
  pub fn lift(&mut self, id: u32, device: u8, buttons: u16, t_ms: f64) -> u8 {
    let shows = pen::device(device) == Device::Pen && self.pen_air(buttons, t_ms);
    u8::from(self.route_up(id, t_ms)) | u8::from(shows) << 1
  }

  /// A pointer counts as lifted at `t_ms`: whether the page flings on ([`Viewer::lift`]). If the page only guesses so,
  /// the buttons of the pen do not hear of it.
  pub fn route_up(&mut self, id: u32, t_ms: f64) -> bool {
    if self.mouse_pan == Some(id) {
      self.mouse_pan = None;
    }
    let route = self.router.up(id);
    if route == Route::Release && !self.keep(false, None, move |v| v.nav.release(t_ms)) {
      self.nav.release(t_ms);
    }
    route == Route::Release
  }

  /// A wheel or touchpad event (`WheelEvent` deltas and `deltaMode`) at canvas pixel (`x`, `y`): scrolls, Shift
  /// scrolls sideways, Ctrl zooms (a notch animated, precise deltas at once); `pinch`: a touchpad pinch, which
  /// browsers report as Ctrl + wheel; `ticks`: `wheelDelta` of the event, 120 per notch of a mouse wheel, which then
  /// glides. False during a stroke, which it leaves alone: no frame is needed. Reads its own clock, the one `frame` animates with.
  #[allow(clippy::too_many_arguments)]
  pub fn wheel(
    &mut self,
    dx: f32,
    dy: f32,
    delta_mode: u32,
    ctrl: bool,
    shift: bool,
    pinch: bool,
    x: f32,
    y: f32,
    ticks: f32,
  ) -> bool {
    if self.opened.as_ref().is_some_and(|o| o.editor.in_gesture()) {
      return false;
    }
    let kept = self.keep(false, None, move |v| {
      v.wheel(dx, dy, delta_mode, ctrl, shift, pinch, x, y, ticks);
    });
    if kept {
      return false;
    }
    self.wheel_view(dx, dy, delta_mode, ctrl, shift, pinch, Point::new(x, y), ticks)
  }

  /// Stops a wheel glide or fling where the view is now; a zoom animation goes on (a key).
  pub fn stop_scroll(&mut self) {
    if self.keep(false, None, |v| v.stop_scroll()) {
      return;
    }
    self.nav.stop_scroll();
  }

  /// Stops a glide, fling or zoom animation where the view is now (any pointer going down).
  pub fn stop_motion(&mut self) {
    if self.keep(false, None, |v| v.stop_motion()) {
      return;
    }
    self.nav.stop();
  }

  /// `prefers-reduced-motion: reduce`: wheel notches jump, touch pans do not fling.
  pub fn set_reduced_motion(&mut self, on: bool) {
    self.nav.set_reduced_motion(on);
  }

  /// The view as JSON `{"zoom", "x", "y", "animating"}`: `x`, `y` the page point at the top left (points).
  pub fn view_state(&self) -> String {
    serde_json::json!({
      "zoom": self.view.zoom,
      "x": self.view.origin.x,
      "y": self.view.origin.y,
      "animating": self.nav.animating(),
    })
    .to_string()
  }

  /// Another number whenever [`Self::view_state`] or [`Self::view_extent`] would say something else.
  pub fn view_version(&mut self) -> u32 {
    self.version.of(&self.view, self.bounds, self.nav.animating())
  }

  /// The visible area and how far the page scrolls, for scroll bars: [`crate::scroll::view_extent`].
  pub fn view_extent(&self) -> String {
    scroll::view_extent(&self.view, self.bounds)
  }

  /// Puts the top left of the view at page point (`x`, `y`), as far as the page scrolls. False, with nothing done or kept
  /// for later, during a stroke and while another page is being opened: the bar still shows the one before.
  pub fn scroll_to(&mut self, x: f32, y: f32) -> bool {
    if self.opening() || self.opened.as_ref().is_some_and(|o| o.editor.in_gesture()) {
      return false;
    }
    self.nav.stop();
    scroll::scroll_to(&mut self.view, self.bounds, Point::new(x, y));
    true
  }

  /// Whether `delete_selection` has something to delete.
  pub fn has_selection(&self) -> bool {
    self.opened.as_ref().is_some_and(|o| !o.editor.selection().is_empty())
  }

  pub fn can_undo(&self) -> bool {
    self.opened.as_ref().is_some_and(|o| o.editor.can_undo())
  }

  pub fn can_redo(&self) -> bool {
    self.opened.as_ref().is_some_and(|o| o.editor.can_redo())
  }

  /// Selects all of the open text box, if there is one.
  pub fn text_select_all(&mut self) {
    if self.keep(false, None, |v| v.text_select_all()) {
      return;
    }
    self.flush_commands(None);
    if self.editing_text() {
      self.edit(|e| e.text_select_all());
    }
  }

  /// A menu is asked for at canvas pixel (`x`, `y`), by a `finger` that is held there or the right button: where typed
  /// text shows, its box is open afterwards with the word selected, whatever the tool, which comes back once the box
  /// closes. A selection that it is in stays. False, with nothing changed, anywhere else.
  pub fn text_pick(&mut self, x: f32, y: f32, finger: bool) -> bool {
    if finger {
      // it is the menu's now, also where the text went away under it: its lift is no tap
      self.text_ignore();
    }
    if self.opening() {
      return false;
    }
    self.flush_commands(None);
    let typing = self.editing_text();
    let at = self.view.to_page(Point::new(x, y));
    let mut picked = false;
    self.run_on_canvas(|e, canvas| {
      picked = match canvas.title_hit(at, 0.0) {
        Some(hit) => e.title_pick(at, hit)?,
        None => e.text_pick(at, |block, p| canvas.text_hit(block, p))?,
      };
      Ok(())
    });
    if picked {
      self.text.ignore();
      self.text_quiet = finger && (!typing || self.text_quiet);
      if let Some(text) = self.keys.picked(self.tool) {
        self.select(Some(text));
      }
    }
    self.apply_delta();
    picked
  }

  /// The finger that picked text goes on to canvas pixel (`x`, `y`): more of its words are selected.
  pub fn text_pick_on(&mut self, x: f32, y: f32) {
    if !self.opening() {
      self.drag_text(self.view.to_page(Point::new(x, y)));
    }
  }

  /// The open text box is there to select in: no screen keyboard for it. A tap with the text tool asks for one.
  pub fn text_quiet(&self) -> bool {
    self.text_quiet && self.editing_text()
  }

  /// A press of the text tool at canvas pixel (`x`, `y`) goes into text that is there: that needs no edit.
  pub fn selects_at(&mut self, x: f32, y: f32) -> bool {
    self.tool == Some(Tool::Text) && self.has_text_at(Point::new(x, y))
  }

  /// Escape: nothing comes of a finger that is down with the text tool and has not done anything yet.
  pub fn text_ignore(&mut self) {
    self.router.cancel_tap();
    if self.text.is_held() {
      self.text.ignore();
    }
  }

  pub fn title_locale(&mut self, tag: &str) {
    self.title_language = said::language(tag);
  }

  pub fn take_title_rows(&mut self) -> Option<String> {
    if !std::mem::take(&mut self.title_changed) {
      return None;
    }
    let editor = &self.opened.as_ref()?.editor;
    let (rows, _) = tree_from_index(&editor.index());
    let (page, away) = self.place(editor.page_id());
    Some(serde_json::json!({"rows":rows, "page":page, "page_away":away}).to_string())
  }

  pub fn title_cursor(&self, x: f32, y: f32) -> Option<bool> {
    if self.space || self.opening() || !matches!(self.tool, None | Some(Tool::Text)) {
      return None;
    }
    self.canvas.title_hit(self.view.to_page(Point::new(x, y)), 0.0)?;
    Some(self.opened.as_ref()?.editor.can_edit_title())
  }

  pub fn title_tap(&mut self, id: u32, time: f64) -> bool {
    let Some((device, (x, y))) = self.router.tap(id) else {
      return false;
    };
    if self.space || self.opening() || !self.opened.as_ref().is_some_and(|o| o.editor.can_edit_title()) {
      return false;
    }
    let p = self.view.to_page(Point::new(x, y));
    let Some(press) = self
      .text
      .title_tap(self.tool, pen::kind(device), p, time as u32, self.view.zoom)
    else {
      return false;
    };
    if self
      .canvas
      .title_hit(p, self.text.title_height(self.view.zoom))
      .is_none()
    {
      return false;
    }
    if let Some(text) = self.keys.picked(self.tool) {
      self.select(Some(text));
    }
    self.select_text(&TextSteps {
      press: Some(press),
      drag: None,
    });
    true
  }

  pub fn undo(&mut self) {
    if self.keep(true, Some(false), |v| v.undo()) {
      return;
    }
    self.flush_commands(None);
    let Some(o) = &mut self.opened else { return };
    self.commands.pressed(&o.editor);
    if let Err(why) = o.undo(wall_ms()) {
      self.note_error(why);
    }
    self.apply_delta();
  }

  pub fn redo(&mut self) {
    if self.keep(true, Some(false), |v| v.redo()) {
      return;
    }
    self.flush_commands(None);
    if self.refuse_paused() {
      return;
    }
    if let Some(o) = &self.opened {
      self.commands.pressed(&o.editor);
    }
    self.edit(|e| e.redo().map(|_| ()));
  }

  pub fn delete_selection(&mut self) {
    if self.keep(true, None, |v| v.delete_selection()) {
      return;
    }
    self.flush_commands(None);
    if self.refuse_paused() {
      return;
    }
    self.edit(|e| e.delete_selection());
  }

  /// Queues an undo step for the next animation frame, coalesced with any other repeats.
  /// Whether it needs that frame.
  pub fn queue_undo(&mut self, repeat: bool) -> bool {
    if self.keep(true, Some(false), move |v| {
      v.queue_undo(repeat);
    }) {
      return false;
    }
    let opened = self.opened.as_ref();
    opened.is_some_and(|o| self.commands.push_undo_for(repeat, &o.editor))
  }

  /// Queues a redo step for the next animation frame, coalesced with any other repeats.
  /// Whether it needs that frame.
  pub fn queue_redo(&mut self, repeat: bool) -> bool {
    if self.keep(true, Some(false), move |v| {
      v.queue_redo(repeat);
    }) {
      return false;
    }
    let opened = self.opened.as_ref();
    opened.is_some_and(|o| self.commands.push_redo_for(repeat, &o.editor))
  }

  /// Queues deleting the selection for the next animation frame.
  pub fn queue_delete_selection(&mut self, repeat: bool) {
    if self.keep(true, None, move |v| v.queue_delete_selection(repeat)) {
      return;
    }
    self.commands.push_delete_selection(repeat);
  }

  /// Queues a text-box key (`KeyboardEvent.key`) for the next animation frame; returns whether the key was used.
  pub fn queue_text_key(&mut self, key: &str, held: u8, repeat: bool) -> bool {
    if !self.editing_text() {
      return false;
    }
    if let Some(action) = self.opened.as_ref().and_then(|o| o.editor.title_key(key)) {
      match action {
        oxnote_editor::TitleKey::Keep => {
          self.commands.push_text_blur();
          return true;
        }
        oxnote_editor::TitleKey::Cancel => {
          self.flush_commands(None);
          self.edit(|e| {
            e.discard_title();
            Ok(())
          });
          self.give_tool_back();
          return true;
        }
      }
    }
    let Some(k) = text_key(key, shortcuts::held(held)) else {
      return false;
    };
    if self.opening() {
      let key = key.to_owned();
      let writes = !matches!(
        k,
        TextKey::Move(..) | TextKey::Vertical { .. } | TextKey::SelectAll | TextKey::Blur
      );
      return self.keep(writes, Some(k != TextKey::Blur), move |v| {
        v.queue_text_key(&key, held, repeat);
      });
    }
    match k {
      TextKey::Enter => self.commands.push_text_enter(repeat),
      TextKey::Backspace => self.commands.push_text_backspace(repeat),
      TextKey::Delete => self.commands.push_text_delete(repeat),
      TextKey::Move(m, extend) => self.commands.push_text_move(m, extend, repeat),
      TextKey::Vertical { down, extend } => self.commands.push_text_vertical(down, extend, repeat),
      TextKey::Blur => self.commands.push_text_blur(),
      TextKey::SelectAll => self.commands.push_text_select_all(),
      TextKey::Bold => {
        if !repeat {
          self.commands.push_text_toggle_bold();
        }
      }
      TextKey::Italic => {
        if !repeat {
          self.commands.push_text_toggle_italic();
        }
      }
    }
    true
  }

  /// Queues typed characters for the open text box until the next animation frame.
  pub fn queue_text_input(&mut self, s: &str, repeat: bool) {
    let s: String = s.chars().filter(|c| *c == '\n' || !c.is_control()).collect();
    if s.is_empty() || !self.editing_text() {
      return;
    }
    if self.opening() {
      self.keep(true, None, move |v| v.queue_text_input(&s, repeat));
      if let Some(p) = &mut self.preparing {
        p.made.texts = 1;
      }
      return;
    }
    self.commands.push_text_insert(&s, repeat);
  }

  /// Queues a Fit width zoom for the next animation frame.
  pub fn queue_fit_width(&mut self) {
    if self.keep(false, None, |v| v.queue_fit_width()) {
      return;
    }
    self.commands.push_fit_width();
  }

  /// Drops pending key-repeat backlog when `key` (`KeyboardEvent.key`) is released.
  fn cancel_key_repeats(&mut self, key: &str) {
    if self.opening() {
      let key = key.to_owned();
      self.keep(false, None, move |v| v.cancel_key_repeats(&key));
      return;
    }
    let mut groups: Vec<_> = actions_of(key)
      .filter_map(|a| match a {
        Action::Undo => Some(KeyGroup::Undo),
        Action::Redo => Some(KeyGroup::Redo),
        Action::DeleteSelection => Some(KeyGroup::Delete),
        Action::FitWidth => Some(KeyGroup::Zoom),
        _ => None,
      })
      .collect();
    match key {
      "Control" | "Meta" => groups.extend([KeyGroup::Undo, KeyGroup::Redo]),
      "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End" => groups.push(KeyGroup::TextMove),
      // held on the undo or redo button it clicks again and again
      "Enter" => groups.extend([KeyGroup::Undo, KeyGroup::Redo, KeyGroup::TextEdit]),
      _ => groups.push(KeyGroup::TextEdit),
    }
    for group in groups {
      self.commands.cancel_repeats(group);
    }
  }

  /// Drops all pending key-repeat backlog (window blur).
  fn cancel_all_key_repeats(&mut self) {
    if self.keep(false, None, |v| v.cancel_all_key_repeats()) {
      return;
    }
    self.commands.cancel_all_repeats();
  }

  /// Whether the last `frame()` executed queued commands (cleared when read).
  pub fn take_commands_ran(&mut self) -> bool {
    std::mem::take(&mut self.commands_ran)
  }

  /// Inserts an image or a PDF on the open page at the top left of the visible area, images at most 80 % of its
  /// width; returns `pdf` or `image`.
  pub fn insert_file(&mut self, name: String, bytes: Vec<u8>) -> Result<String, JsValue> {
    self.flush_commands(None);
    self.finish_switch();
    let opened = self.opened.as_mut().ok_or_else(|| js_err("no notebook is open"))?; // i18n-ok: the page does not call without one
    let left = self.view.to_page(Point::ZERO);
    let right = self.view.to_page(Point::new(self.view.size_px.0 as f32, 0.0));
    let at = Point::new(left.x + 24.0, left.y + 24.0);
    let inserted = opened.insert_file(&name, &bytes, at, (right.x - left.x) * 0.8);
    let _ = opened.editor.take_delta();
    self.prepare();
    self.show_wet();
    match inserted.map_err(thrown)? {
      Inserted::Pdf(_) => Ok("pdf".into()),
      Inserted::Image(_) => Ok("image".into()),
    }
  }

  /// Whether a text box is open (the page then sends keys and typed text to `text_key` and `text_input`).
  pub fn editing_text(&self) -> bool {
    if let Some(p) = self.preparing.as_ref().filter(|p| p.switch) {
      return p.typing;
    }
    self.opened.as_ref().is_some_and(|o| o.editor.text_caret().is_some()) && !self.commands.closes_text_box()
  }

  /// Typed or IME-committed text for the open text box.
  pub fn text_input(&mut self, s: &str) {
    if self.opening() {
      let edits = s.chars().any(|c| c == '\n' || !c.is_control());
      let s = s.to_owned();
      self.keep(edits, None, move |v| v.text_input(&s));
      return;
    }
    let s: String = s.chars().filter(|c| *c == '\n' || !c.is_control()).collect();
    if !s.is_empty() && self.editing_text() && !self.refuse_paused() {
      self.edit(|e| e.text_insert(&s));
    }
  }

  /// The selected text of the open box, for the clipboard.
  pub fn text_copy(&mut self) -> Option<String> {
    self.flush_commands(None);
    self.opened.as_ref()?.editor.text_copy()
  }

  /// What a cut or paste asked for now is for, to be given to it once the clipboard answered; `None` without a text box
  /// and if what was typed before could not be written ([`Self::take_error`] says why).
  pub fn text_target(&mut self) -> Option<String> {
    if !self.settled() {
      return None;
    }
    self.opened.as_ref()?.text_target()
  }

  /// Whether the open text box, its text and its selection are still what [`Self::text_target`] said.
  fn is_target(&mut self, target: Option<String>) -> bool {
    target.is_none_or(|t| self.text_target() == Some(t))
  }

  /// Removes the selected text of the open box and returns it, for the clipboard. False, with nothing changed, if
  /// `target` ([`Self::text_target`]) is not what is there any more.
  pub fn text_cut(&mut self, target: Option<String>) -> JsValue {
    if !self.is_target(target) {
      return JsValue::FALSE;
    }
    self.cut().map_or(JsValue::UNDEFINED, |s| JsValue::from_str(&s))
  }

  fn cut(&mut self) -> Option<String> {
    let mut cut = None;
    if !self.settled() || self.refuse_paused() {
      return None;
    }
    self.edit(|e| {
      cut = e.text_cut()?;
      Ok(())
    });
    cut
  }

  /// False, with nothing changed, if `target` ([`Self::text_target`]) is not what is there any more.
  pub fn text_paste(&mut self, s: &str, target: Option<String>) -> bool {
    if !self.is_target(target) {
      return false;
    }
    if self.opening() {
      let edits = !s.is_empty();
      let s = s.to_owned();
      return self.keep(edits, None, move |v| _ = v.text_paste(&s, None));
    }
    self.flush_commands(None);
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    if !s.is_empty() && self.editing_text() && !self.refuse_paused() {
      self.edit(|e| e.text_paste(&s));
    }
    true
  }

  /// Closes the open text box, writing what was typed (Save does this first).
  pub fn text_blur(&mut self) {
    if self.keep(false, Some(false), |v| v.text_blur()) {
      return;
    }
    self.flush_commands(None);
    if self.editing_text() {
      self.edit(|e| e.text_blur());
    }
  }

  /// Whether typed text waits to be written: the page then calls `tick` until it does not.
  pub fn tick_due(&self) -> bool {
    self.opened.as_ref().is_some_and(|o| o.editor.tick_due())
  }

  pub fn needs_tick(&self) -> bool {
    self.opened.as_ref().is_some_and(|o| o.editor.needs_tick())
  }

  /// Advances the editor clock (text is written after a pause in typing); returns `needs_tick`.
  pub fn tick(&mut self) -> bool {
    if self.needs_tick() {
      self.edit(|_| Ok(()));
    }
    self.needs_tick()
  }

  /// Files to write back into the picked folder (paths as picked): this device's log and new assets.
  pub fn changed_files(&self) -> Vec<String> {
    self.opened.as_ref().map_or_else(Vec::new, |o| o.changed_files())
  }

  /// Whether edits would be lost with this page: what is not in the folder, and queued editing input that is not an edit
  /// yet ([`Opened::unsaved`]).
  pub fn unsaved(&self) -> bool {
    let queued =
      self.commands.has_edits() || self.preparing.as_ref().is_some_and(|p| p.has_edits) || !self.held.is_empty();
    self.opened.as_ref().is_some_and(|o| o.unsaved(queued))
  }

  /// How many changes to text the user made ([`oxnote_editor::Editor::text_edits`]), those that wait for the page being
  /// opened among them: another number after a question than before it means that the answer was not about all of them.
  pub fn text_edits(&mut self) -> f64 {
    self.settled();
    self.opened.as_ref().map_or(0.0, |o| o.editor.text_edits() as f64)
  }

  /// The page wrote the first `len` bytes of `path` (from `changed_files`, bytes from `file_bytes`) into the folder.
  pub fn mark_saved(&mut self, path: &str, len: usize) {
    if let Some(o) = &mut self.opened {
      o.mark_saved(path, len);
    }
  }

  pub fn file_bytes(&self, path: &str) -> Option<Vec<u8>> {
    self.opened.as_ref()?.file(path)
  }

  /// The canvas element's size in device pixels and the device pixel ratio.
  pub fn resize(&mut self, width_px: u32, height_px: u32, device_pixel_ratio: f32) {
    let max = self.device.limits().max_texture_dimension_2d;
    self.config.width = width_px.clamp(1, max);
    self.config.height = height_px.clamp(1, max);
    self.surface.configure(&self.device, &self.config);
    self.view.size_px = (self.config.width, self.config.height);
    self.view.scale = device_pixel_ratio.max(0.1) * oxnote_canvas::PX_PER_PT;
  }

  pub fn pan(&mut self, dx_px: f32, dy_px: f32) {
    if self.keep(false, None, move |v| v.pan(dx_px, dy_px)) {
      return;
    }
    self.nav.pan(&mut self.view, dx_px, dy_px);
  }

  pub fn zoom_at(&mut self, factor: f32, x_px: f32, y_px: f32) {
    if self.keep(false, None, move |v| v.zoom_at(factor, x_px, y_px)) {
      return;
    }
    self.nav.zoom_by(&mut self.view, factor, Point::new(x_px, y_px));
  }

  pub fn fit_width(&mut self) {
    if self.keep(false, None, |v| v.fit_width()) {
      return;
    }
    self.nav.stop();
    if let Some(b) = self.bounds {
      self.view.fit_width(b, FIT_MARGIN_PT);
    }
    oxnote_canvas::nav::clamp(&mut self.view, self.bounds);
  }

  pub fn zoom(&self) -> f32 {
    self.view.zoom
  }

  /// No frame was drawn for some seconds: frees the PDF tiles that are not near the view.
  pub fn rest(&mut self) {
    self.canvas.rest();
  }

  /// The last editing error, if any (cleared when read), in every language.
  pub fn take_error(&mut self) -> Option<String> {
    self.error.take().map(|why| why.said())
  }

  /// Steps queued commands, the zoom animation, glide and fling, then draws a frame. `start_ms`: the browser's time
  /// of this frame (`document.timeline.currentTime`), as even as the refreshes, unlike the time this call gets its
  /// turn. `waited_ms` is the time since the frame was asked for. Returns true while it wants another one (queued
  /// commands remain, the view still moves, PDF tiles or images still coming).
  pub fn frame(&mut self, start_ms: f64, waited_ms: f64) -> bool {
    self.flush_commands(Some(COMMAND_BUDGET_MS));
    self.give_tool_back();
    // edits are not part of what the tip lags behind
    let start = now_ms();
    self.uploads_done();
    if self.canvas.take_prepare_request() {
      // a PDF could not be rendered and its pages get their preview images back
      self.prepare();
    }
    let start_ms = if start_ms.is_finite() { start_ms } else { now_ms() };
    let moving = self.nav.step(&mut self.view, start_ms + FRAME_MS);
    if !self.draw() {
      // without a device the page goes on, and asks for no frames that show nothing
      return moving || !self.commands.is_empty() || !self.lost();
    }
    // the browser delays animation frames while the GPU is behind; the display's rate is not known
    let end = now_ms();
    self.feel_pulse(end);
    self
      .pace
      .frame(end, (end - start).max(waited_ms - DISPLAY_MS), DISPLAY_MS);
    self.queue_missing();
    let more_images = self.decode_images();
    let more_cmds = !self.commands.is_empty();
    let more_tiles = !self.pdf_worker && self.render_pdf_tiles();
    // the next tiles start once the GPU is done with the last ones, which a frame finds out
    let held = crate::tiles::tiles_held(
      self.uploading.load(Ordering::Relaxed),
      self.tile_queue.waiting(),
      self.strips.is_some(),
    );
    more_cmds || moving || more_images || more_tiles || held || self.canvas.wants_frame()
  }

  /// Whether ink that no frame needs yet still waits: [`Self::send_ink`] once per animation frame without a
  /// [`Self::frame`].
  pub fn ink_waiting(&self) -> bool {
    self.canvas.ink_waiting() && !self.lost()
  }

  /// Sends some of it. The canvas stays as it is, so the browser has nothing to draw.
  pub fn send_ink(&mut self) {
    if !self.lost() {
      self.canvas.send_ink(&self.queue);
    }
  }
}

impl Viewer {
  #[allow(clippy::too_many_arguments)]
  fn wheel_view(
    &mut self,
    dx: f32,
    dy: f32,
    delta_mode: u32,
    ctrl: bool,
    shift: bool,
    pinch: bool,
    at: Point,
    ticks: f32,
  ) -> bool {
    if ctrl {
      if dy == 0.0 || !dy.is_finite() {
        return false;
      }
      if pinch && delta_mode == 0 && dy.abs() < NOTCH_MIN_PX {
        self.nav.zoom_by(&mut self.view, (-dy / PINCH_PX).exp(), at);
        return true;
      }
      let notches = match delta_mode {
        1 => Some(-dy / 3.0),
        2 => Some(-dy),
        _ if dy.abs() >= NOTCH_MIN_PX => Some(-dy.signum() * (dy.abs() / 100.0).round().max(1.0)),
        _ => None,
      };
      match notches {
        Some(n) => self.nav.wheel_zoom(&mut self.view, n, at, now_ms()),
        None => self.nav.zoom_by(&mut self.view, (-dy / ZOOM_PX).exp(), at),
      }
      return true;
    }
    if dx == 0.0 && dy == 0.0 {
      return false;
    }
    let notch = match delta_mode {
      1 | 2 => [dx, dy].iter().all(|d| *d == 0.0 || line_notch(*d, ticks)),
      _ => (dx == 0.0 || dy == 0.0) && pixel_notch(dx + dy, ticks),
    };
    let (mut dx, mut dy) = (dx, dy);
    if shift && dx == 0.0 {
      (dx, dy) = (dy, 0.0);
    }
    let dpr = self.view.scale / oxnote_canvas::PX_PER_PT;
    let (sx, sy) = match delta_mode {
      1 => (LINE_PX * dpr, LINE_PX * dpr),
      2 => (self.view.size_px.0 as f32, self.view.size_px.1 as f32),
      _ => (dpr, dpr),
    };
    self.nav.scroll(&mut self.view, -dx * sx, -dy * sy, notch, now_ms());
    true
  }

  /// The tip to show for the hovering pointer; none while it would lag.
  fn preview(&self) -> Option<Preview> {
    self.wanted_preview().filter(|_| !self.paced || self.pace.keeps_up())
  }

  /// The tip where the pointer would do something on the page.
  fn wanted_preview(&self) -> Option<Preview> {
    let (kind, at) = self.hover.filter(|_| !self.space)?;
    let opened = self.opened.as_ref()?;
    if !self.editable()
      || opened.edit_refusal().is_some()
      || self.tool == Some(Tool::Text) && kind != PointerKind::Eraser
    {
      return None;
    }
    let tip = opened.editor.hover_tip(kind, self.tool)?;
    Some(Preview { tip, at })
  }

  fn refusal_why(&self) -> Option<Why> {
    self.opened.as_ref()?.edit_refusal().map(Why::from)
  }

  /// True (and the reason is the next `take_error`) while edits are paused: an edit started now could not be saved.
  fn refuse_paused(&mut self) -> bool {
    let Some(why) = self.refusal_why() else { return false };
    self.note_error(why);
    true
  }

  fn sample(&self, at: &PointerAt) -> Sample {
    let p = self.view.to_page(Point::new(at.x, at.y));
    let mut s = Sample::new(p.x, p.y, at.t_ms as u32);
    s.pressure = (at.pressure >= 0.0).then_some(at.pressure.min(1.0));
    s.tilt = at.tilt.is_finite().then_some(at.tilt);
    s.azimuth = at.azimuth.is_finite().then_some(at.azimuth);
    s
  }

  fn route(&mut self, id: u32, device: Device, at: (f32, f32), t_ms: f64, press: Press) -> u8 {
    if device == Device::Mouse {
      self.keep_touch_strokes();
    }
    let route = self.router.down(id, device, at, t_ms, press);
    // the touch stroke a pen takes over from is a palm: dropped before earlier ones are taken back
    if route == Route::CancelThenPointer {
      self.palm_cancel();
    }
    self.apply_palm();
    match route {
      Route::Pan => self.mouse_pan = Some(id),
      Route::Pointer | Route::CancelThenPointer | Route::EndThenPointer => self.mouse_pan = None,
      _ => {}
    }
    route_code(route)
  }

  /// What a pen writes with while the hand is selected: also what was chosen while the page is being opened.
  fn writing_tool(&self) -> Tool {
    let kept = self.preparing.iter().flat_map(|p| p.kept.iter().rev());
    let chosen = kept.filter_map(|k| match k {
      Kept::Tool(tool) => *tool,
      _ => None,
    });
    let chosen = chosen.filter(|tool| *tool != Tool::Text);
    chosen
      .chain(self.opened.iter().map(|o| o.editor.pen_tool()))
      .next()
      .unwrap_or(Tool::Pen)
  }

  /// Keeps what the user does for the page that is being opened; false: there is none, it is to be done now. `edits`:
  /// whether it can change the notebook. `types`: whether a text box is open after it, `None` for as before.
  fn keep(&mut self, edits: bool, types: Option<bool>, f: impl FnOnce(&mut Viewer) + 'static) -> bool {
    let Some(p) = self.preparing.as_mut().filter(|p| p.switch) else {
      return false;
    };
    p.has_edits |= edits;
    p.typing = types.unwrap_or(p.typing);
    p.kept.push(Kept::Do(Box::new(f)));
    true
  }

  /// The last stroke that is kept was no stroke.
  fn keeps_one_less(&mut self) {
    if let Some(p) = &mut self.preparing {
      p.made.strokes = p.made.strokes.saturating_sub(1);
    }
  }

  fn drop_made(&mut self, made: Dropped) {
    self.dropped.texts += made.texts;
    self.dropped.strokes += made.strokes;
  }

  fn do_kept(&mut self, kept: Kept) {
    match kept {
      Kept::Moves(moves, last) => self.moves(&moves, last),
      Kept::Tool(tool) => self.use_tool(tool),
      Kept::Settings(settings) => {
        if let Some(o) = &mut self.opened {
          settings.apply(&mut o.editor);
        }
      }
      Kept::Do(f) => f(self),
    }
  }

  fn select(&mut self, tool: Option<Tool>) {
    self.tool = tool;
    match &mut self.preparing {
      Some(p) if p.switch => {
        p.typing &= tool == Some(Tool::Text);
        p.kept.push(Kept::Tool(tool));
      }
      _ => self.use_tool(tool),
    }
  }

  /// Whether another tool would end what is being done: it closes a text box and lets go of a dragged selection.
  fn keeps_tool(&self) -> bool {
    let drags = |o: &Opened| o.editor.in_gesture() && o.editor.drag_offset().is_some();
    self.editing_text() || self.opened.as_ref().is_some_and(drags)
  }

  /// The tool from before a held key, once nothing keeps the other one any more.
  fn give_tool_back(&mut self) {
    if self.keys.waits()
      && !self.keeps_tool()
      && let Some(back) = self.keys.freed()
    {
      self.select(back);
      self.commands_ran = true;
    }
  }

  fn lend_hand(&mut self, on: bool) {
    self.space = on;
    if on {
      self.pen_shows(PointerKind::Pen);
    }
  }

  /// What the pointer does, by the rule for the buttons of the pen.
  fn pointer_kind(&self, device: u8, buttons: u16) -> PointerKind {
    match pen::device(device) {
      Device::Pen => self.pen.kind(pen::flags(buttons)),
      other => pen::kind(other),
    }
  }

  /// The pen does not touch. Whether another tool is shown.
  fn pen_air(&mut self, buttons: u16, t_ms: f64) -> bool {
    let kind = self.pen.kind(pen::flags(buttons));
    self.pen.step(kind, PenTip::Air, t_ms as u32);
    self.pen_shows(kind)
  }

  fn pen_shows(&mut self, kind: PointerKind) -> bool {
    let shows = self.pen.shows(kind, self.editable() && !self.space);
    self.pen_erases = shows.unwrap_or(self.pen_erases);
    shows.is_some()
  }

  /// A stroke begins with the selected tool.
  fn begin(&mut self, kind: PointerKind, at: PointerAt, extend: bool) {
    let (tool, now) = (self.tool, now_ms());
    self.how = How {
      tool: match kind {
        PointerKind::Eraser => Tool::Eraser,
        _ => tool.unwrap_or_else(|| self.writing_tool()),
      },
      settings: self.settings,
    };
    let types = tool == Some(Tool::Text) && kind != PointerKind::Eraser && self.editable();
    let edits = self.paused().is_none();
    let draws = kind != PointerKind::Eraser && tool.is_some_and(|t| t.ink().is_some());
    if edits
      && draws
      && let Some(p) = self.preparing.as_mut().filter(|p| p.switch)
    {
      p.made.strokes += 1;
    }
    self.text_finger = types && kind == PointerKind::Touch;
    let opens = (!self.text_finger).then_some(types);
    if !self.keep(edits, opens, move |v| v.press(kind, tool, at, now, extend)) {
      self.press(kind, tool, at, now, extend);
    }
  }

  fn go_on(&mut self, moves: &[PointerAt], buttons: u16, t_ms: f64) {
    let Some(&first) = moves.first() else { return };
    let mut moves = moves;
    if self.pen_draws {
      let kind = self.pen.kind(pen::flags(buttons));
      let step = self.pen.step(kind, PenTip::On, t_ms as u32);
      match step {
        PenStep::Restarts => self.pointer_cancel(),
        PenStep::Switches => self.pointer_up(t_ms),
        _ => {}
      }
      if step != PenStep::GoesOn {
        self.pen_shows(kind);
        self.begin(kind, first, false);
        moves = &moves[1..];
      }
    }
    if moves.is_empty() {
      return;
    }
    let now = now_ms();
    let Some(p) = self.preparing.as_mut().filter(|p| p.switch) else {
      return self.moves(moves, now);
    };
    match p.kept.last_mut() {
      Some(Kept::Moves(kept, last)) => {
        kept.extend_from_slice(moves);
        *last = now;
      }
      _ => p.kept.push(Kept::Moves(moves.to_vec(), now)),
    }
  }

  /// A pointer goes down with `tool` selected, `None` for the hand; it came at `now`.
  fn press(&mut self, kind: PointerKind, tool: Option<Tool>, at: PointerAt, now: f64, extend: bool) {
    self.flush_commands(None);
    let s = self.sample(&at);
    if tool == Some(Tool::Text) && kind != PointerKind::Eraser {
      let steps = self.text.down(kind, &s, extend, self.view.zoom);
      return self.select_text(&steps);
    }
    self.text.cancel();
    if self.refuse_paused() {
      return;
    }
    self.sampled = now;
    // browsers on Windows round pen positions to whole pixels
    let pixel = 1.0 / self.view.px_per_pt();
    if let Some(o) = &mut self.opened {
      o.editor.set_pen_pixel(Some(pixel));
    }
    let hand = tool.is_none();
    let erasing = kind == PointerKind::Eraser
      || tool == Some(Tool::Eraser)
      || (hand
        && self
          .opened
          .as_ref()
          .is_some_and(|o| o.editor.pen_tool() == Tool::Eraser));
    if erasing {
      self.sync_text_lines(|e| e.text_lines_for_eraser(&[s]));
    }
    self.edit(|e| {
      // with the hand only the pen gets here: it writes with the editor's tool, the pen tool after the text tool
      if hand && e.tool() != e.pen_tool() {
        e.set_tool(e.pen_tool())?;
      }
      e.pointer_down(kind, s)
    });
  }

  /// Hands the editor the laid-out lines of typed text that it asks for (M18-11).
  fn sync_text_lines(
    &mut self,
    wanted: impl FnOnce(&mut Editor<PageStorage>) -> Result<Vec<TextLinesRequest>, EditorError>,
  ) {
    let Some(opened) = &mut self.opened else { return };
    for (id, band) in wanted(&mut opened.editor).unwrap_or_default() {
      if let Some(lines) = self.canvas.text_lines(id, band) {
        opened.editor.set_text_lines(id, lines);
      }
    }
  }

  /// The pointer moved on, the last time at `now`.
  fn moves(&mut self, moves: &[PointerAt], now: f64) {
    let mut samples = std::mem::take(&mut self.on_page);
    samples.clear();
    samples.extend(moves.iter().map(|at| self.sample(at)));
    self.sampled = now;
    if self.text.is_down() {
      let steps = self.text.moved(&samples, self.view.px_per_pt());
      self.select_text(&steps);
    } else {
      self.sync_text_lines(|e| e.text_lines_for_eraser(&samples));
      self.edit(|e| e.pointer_move(&samples));
    }
    self.on_page = samples;
  }

  fn use_tool(&mut self, tool: Option<Tool>) {
    self.flush_commands(None);
    match tool {
      Some(t) if self.editable() => self.edit(|e| e.set_tool(t)),
      Some(Tool::Text) => {}
      // the hand closes an open text box, as every tool but the text tool does
      _ => self.edit(|e| e.text_blur()),
    }
  }

  /// The content bounds as the canvas has them now; scrolling stops at them from now on.
  fn set_bounds(&mut self) {
    self.bounds = self.canvas.page_bounds();
    self.nav.set_content(self.bounds);
  }

  /// Draws the page into the canvas; false if that has no picture to draw into.
  fn draw(&mut self) -> bool {
    if self.lost() {
      self.previewing = false;
      return false;
    }
    self.send_wet();
    self.canvas.begin_frame(self.nav.velocity_pt_per_s(&self.view));
    let frame = match self.surface.get_current_texture() {
      wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
      _ => {
        self.surface.configure(&self.device, &self.config);
        self.previewing = false;
        self.pulse.blank += 1;
        if self.pulse.blank >= BLANK_FRAMES {
          self.found_lost();
        }
        return false;
      }
    };
    let preview = self.preview().filter(|_| !self.opening());
    self.canvas.set_preview(preview);
    let target = frame.texture.create_view(&Default::default());
    self.canvas.render(&self.device, &self.queue, &target, &self.view);
    self.track_uploads(self.canvas.frame_stats().pdf_upload_bytes);
    self.queue.present(frame);
    self.previewing = preview.is_some();
    self.pulse.blank = 0;
    true
  }

  fn found_lost(&mut self) {
    self.lose();
    tell_lost();
  }

  /// Asks the GPU now and then whether it is done, and counts the frames without an answer. A lost context of WebGL2 is
  /// always told.
  fn feel_pulse(&mut self, now: f64) {
    if self.webgl {
      return;
    }
    let pulse = &mut self.pulse;
    // a page that was hidden or rested did not wait
    let passed = (now - pulse.last).min(50.0);
    pulse.last = now;
    match &pulse.answered {
      Some(answered) if !answered.load(Ordering::Relaxed) => {
        pulse.silent += passed;
        if pulse.silent > SILENT_MS {
          self.found_lost();
        }
      }
      Some(_) if now - pulse.asked < PULSE_MS => {}
      _ => {
        let answered = Arc::new(AtomicBool::new(false));
        let (done, lost) = (answered.clone(), self.device_lost.clone());
        // not the callback of wgpu: it is called for a promise that was refused, too
        if let Some(queue) = self.queue.as_webgpu() {
          let promise = JsFuture::from(queue.on_submitted_work_done());
          wasm_bindgen_futures::spawn_local(async move {
            if promise.await.is_ok() {
              done.store(true, Ordering::Relaxed);
            } else {
              lost.store(true, Ordering::Relaxed);
              tell_lost();
            }
          });
        }
        (pulse.answered, pulse.asked, pulse.silent) = (Some(answered), now, 0.0);
      }
    }
  }

  /// Exchanges the canvas and what belongs to it.
  fn swap(&mut self, side: &mut Side) {
    use std::mem::swap;
    swap(&mut self.surface, &mut side.gpu.surface);
    swap(&mut self.device, &mut side.gpu.device);
    swap(&mut self.queue, &mut side.gpu.queue);
    swap(&mut self.config, &mut side.gpu.config);
    swap(&mut self.backend, &mut side.gpu.backend);
    swap(&mut self.webgl, &mut side.gpu.webgl);
    swap(&mut self.device_lost, &mut side.gpu.device_lost);
    swap(&mut self.canvas, &mut side.canvas);
    swap(&mut self.tile_queue, &mut side.tile_queue);
    swap(&mut self.uploading, &mut side.uploading);
    swap(&mut self.strips, &mut side.strips);
    swap(&mut self.tickets, &mut side.tickets);
    swap(&mut self.lazy, &mut side.lazy);
    swap(&mut self.previewing, &mut side.previewing);
    swap(&mut self.wet_due, &mut side.wet_due);
    swap(&mut self.pulse, &mut side.pulse);
  }

  /// Has `f` see the canvas that is to take over, if there is one, in place of the one on the page.
  fn on_other<R>(&mut self, f: impl FnOnce(&mut Viewer) -> R) -> Option<R> {
    let Some(Switch::Fill(mut fill)) = self.switch.take_if(|s| matches!(s, Switch::Fill(_))) else {
      return None;
    };
    self.swap(&mut fill.side);
    let result = f(self);
    self.swap(&mut fill.side);
    self.switch = Some(Switch::Fill(fill));
    Some(result)
  }

  /// Something arrived that either canvas may wait for.
  fn on_both(&mut self, mut f: impl FnMut(&mut Viewer)) {
    f(self);
    self.on_other(f);
    self.switch_taken();
  }

  /// The tile of `ticket` was answered, for the canvas that asked for it. Whether that is the one on screen.
  fn answered(&mut self, ticket: u32, f: impl FnOnce(&mut Viewer, PdfTileKey)) -> bool {
    if let Some(key) = self.tickets.take(ticket) {
      f(self, key);
      return true;
    }
    let known = self.on_other(|v| v.tickets.take(ticket).map(|key| f(v, key)));
    if known.flatten().is_some() {
      self.switch_taken();
    }
    false
  }

  /// Frees `switch` later, but lets go of the files it waits for now.
  fn retire(&mut self, mut switch: Switch) {
    if let (Switch::Fill(fill), Some(opened)) = (&mut switch, &mut self.opened) {
      fill.side.lazy.replace_images(Vec::new(), opened);
    }
    self.retired = Some(switch);
  }

  /// See [`Self::step_switch`]: lays the page out, then draws it until nothing is missing. Pictures and tiles come the
  /// way they do for the canvas on the page.
  fn fill(&mut self, fill: &mut Fill, end: f64) -> &'static str {
    let Fill {
      side,
      changes,
      work,
      drawn,
      shown,
      complete,
    } = fill;
    if *changes != Some(self.changes) {
      (*changes, *drawn) = (Some(self.changes), None);
      self.swap(side);
      *work = self.start_page_work();
      if work.is_none() {
        self.canvas.clear_page();
      }
      self.swap(side);
      return "layout";
    }
    if let Some(w) = work {
      if let Some(page) = side.canvas.go_on(w, &mut || now_ms() >= end) {
        side.canvas.set_prepared(&side.gpu.device, &side.gpu.queue, page);
        *work = None;
      }
      return "layout";
    }
    if self.opening() {
      return "wait";
    }
    self.swap(side);
    self.uploads_done();
    let phase = if *drawn != Some(self.view) || self.canvas.wants_frame() {
      let size = self.view.size_px;
      if (self.config.width, self.config.height) != size {
        (self.config.width, self.config.height) = size;
        self.surface.configure(&self.device, &self.config);
      }
      self.show_wet();
      // it is not enough that this one was drawn: it goes over once the GPU has said so
      self.pulse.answered = None;
      let done = self.draw();
      if done {
        self.feel_pulse(now_ms());
        let answered = self.pulse.answered.clone();
        shown.get_or_insert_with(|| answered.unwrap_or_else(|| Arc::new(AtomicBool::new(true))));
      }
      self.queue_missing();
      *drawn = done.then_some(self.view);
      *complete = done && !self.canvas.wants_frame();
      "picture"
    } else if *complete && self.canvas.shows_all_of(&side.canvas) {
      let answered = self.pulse.answered.as_ref();
      if self.webgl || answered.is_some_and(|a| a.load(Ordering::Relaxed)) {
        "ready"
      } else {
        "wait"
      }
    } else if self.lazy.has_images() {
      self.decode_images();
      *drawn = None;
      "decode"
    } else if !self.pdf_worker && self.render_pdf_tiles() {
      *drawn = None;
      "decode"
    } else {
      "wait"
    };
    self.swap(side);
    phase
  }

  /// Lays the open page out as the editor has it, or once more after the one on its way.
  fn prepare(&mut self) {
    self.changes += 1;
    if self.opened.as_ref().is_some_and(|o| o.editor.page_id().is_none()) {
      // deleted, or by another device
      self.drop_preparing();
      self.canvas.clear_page();
      self.set_bounds();
      return;
    }
    match &mut self.preparing {
      Some(p) if !p.for_pause => p.again = true,
      _ => self.start_prepare(false),
    }
  }

  fn start_prepare(&mut self, switch: bool) {
    let start = now_ms();
    self.begin_page(switch, false);
    self.prepare_some(PREPARE_FIRST_MS - (now_ms() - start));
  }

  fn start_page_work(&mut self) -> Option<PageWork> {
    let opened = self.opened.as_ref()?;
    let page = opened.editor.page_snapshot()?;
    let meta = opened.editor.meta();
    let resources = PageResources {
      assets: meta.assets.clone(),
      documents: meta.documents.clone(),
    };
    Some(self.canvas.start_page(page.into_page(), resources, opened.assets()))
  }

  fn begin_page(&mut self, switch: bool, for_pause: bool) {
    self.preparing = None;
    let Some(work) = self.start_page_work() else { return };
    self.preparing = Some(Preparing {
      work,
      switch,
      for_pause,
      again: false,
      strokes: Vec::new(),
      blocks: Vec::new(),
      kept: Vec::new(),
      typing: false,
      has_edits: false,
      made: Dropped::default(),
    });
  }

  /// Shows the page that was opened now, for what cannot be kept until it is there.
  fn finish_switch(&mut self) {
    while self.opening() {
      self.prepare_some(f64::INFINITY);
    }
  }

  /// Has everything done that was typed or drawn until now, also for a page that is still being opened, or says why
  /// something of it could not be. That page has to be laid out for it, at once, so without `caret` only for what edits
  /// it; with it also for what opens a text box or moves in it.
  fn settle_input(&mut self, caret: bool) -> Result<(), Why> {
    let before = self.error.take();
    let waits = |p: &Preparing| p.has_edits || caret && !p.kept.is_empty();
    if self.preparing.as_ref().is_some_and(waits) {
      self.finish_switch();
    }
    self.flush_commands(None);
    std::mem::replace(&mut self.error, before).map_or(Ok(()), Err)
  }

  /// [`Self::settle_input`] for the caret; a failure is there for [`Self::take_error`].
  fn settled(&mut self) -> bool {
    let done = self.settle_input(true);
    let settled = done.is_ok();
    done.unwrap_or_else(|why| self.note_error(why));
    settled
  }

  /// For [`Self::take_error`], which gets the first of several: the others can come from it.
  fn note_error(&mut self, why: Why) {
    self.error.get_or_insert(why);
  }

  /// Shows strokes that came or went, at their places.
  fn tell_strokes(&mut self, events: &[StrokeEvent]) {
    let Some(opened) = &mut self.opened else { return };
    let below = opened.editor.stroke_below(StrokeEvent::blocks(events));
    let changes = events.iter().map(StrokeEvent::change);
    self
      .canvas
      .update_strokes(&self.device, &self.queue, Some(&below), changes);
  }

  /// The canvas has the page of `p`, without the edits made since it began.
  fn shown(&mut self, p: Preparing) {
    self.tell_strokes(&p.strokes);
    let mut again = p.again;
    // images without a stored size are laid out once their bytes are here
    if let Some(opened) = &self.opened {
      for hash in self.canvas.images_waiting_for_size() {
        if let AssetFetch::Lazy(path) = opened.asset_fetch(&hash) {
          self.lazy.ask(path);
        }
      }
    }
    if let Some(rects) = self.canvas.block_rects().cloned()
      && let Some(o) = &mut self.opened
    {
      o.editor.set_block_bounds(rects);
    }
    again |= self.lay_out(&p.blocks);
    if self.opened.as_ref().is_some_and(|o| o.editor.title_open()) {
      self.update_header();
    }
    self.set_bounds();
    if p.switch {
      self.nav.stop();
      self.view.show_start(self.bounds);
    }
    self.show_wet();
    if again {
      self.start_prepare(false);
    }
    // the page updates its toolbar and focus
    self.commands_ran |= !p.kept.is_empty();
    if p.has_edits
      && self.opened.as_ref().is_some_and(|o| o.stores_edits())
      && let Some(why) = self.refusal_why()
      && let Some(page) = self.opened.as_ref().and_then(|o| o.editor.page_id())
    {
      self.note_error(why);
      let view = self.view;
      self.held.push(Held {
        page,
        view,
        kept: p.kept,
        made: p.made,
      });
      self.use_toolbar();
      return;
    }
    for kept in p.kept {
      self.do_kept(kept);
    }
  }

  /// Does what [`Held`] has, unless edits are still paused.
  fn do_held(&mut self) {
    if self.opening() || self.paused().is_some() {
      return;
    }
    if self.held.is_empty() {
      return;
    }
    for held in std::mem::take(&mut self.held) {
      if self.opened.as_ref().and_then(|o| o.editor.page_id()) != Some(held.page) {
        self.drop_made(held.made);
        continue;
      }
      let view = std::mem::replace(&mut self.view, held.view);
      for kept in held.kept {
        self.do_kept(kept);
      }
      self.flush_commands(None);
      self.view = view;
    }
    // chosen since then
    self.use_toolbar();
    self.commands_ran = true;
  }

  /// Gives the editor the tool and the settings that the toolbar shows.
  fn use_toolbar(&mut self) {
    if let Some(o) = &mut self.opened {
      self.settings.apply(&mut o.editor);
    }
    self.use_tool(self.tool);
  }

  /// Whether the open page has an image waiting for the bytes of `path` (as picked) to be laid out.
  fn waits_for_size(&self, path: &str) -> bool {
    let mut waiting = self.canvas.images_waiting_for_size();
    if let Some(p) = &self.preparing {
      waiting.extend(p.work.images_waiting_for_size());
    }
    waiting
      .iter()
      .any(|h: &ContentHash| path.ends_with(&oxnote_store::asset_path(h)))
  }

  /// `bytes` of tiles were uploaded with the frame just submitted.
  fn track_uploads(&mut self, bytes: u64) {
    if bytes > 0 {
      self.uploading.fetch_add(bytes, Ordering::Relaxed);
      let uploading = self.uploading.clone();
      self.queue.on_submitted_work_done(move || {
        uploading.fetch_sub(bytes, Ordering::Relaxed);
      });
    }
  }

  /// WebGL tells only when asked that it is done with an upload.
  fn uploads_done(&self) {
    if self.uploading.load(Ordering::Relaxed) > 0 {
      let _ = self.device.poll(wgpu::PollType::Poll);
    }
  }

  /// Of rendered tiles whose pixels are still in memory.
  fn tile_bytes_held(&self) -> u64 {
    self.canvas.pdf_upload_bytes_waiting() + self.uploading.load(Ordering::Relaxed)
  }

  /// Puts what the last frame misses in place of what still waits.
  fn queue_missing(&mut self) {
    let Some((tiles, images)) = self.canvas.take_missing() else {
      return;
    };
    self.tile_queue.replace(tiles.into_iter().map(|r| (r.key, r)));
    if let Some(opened) = &mut self.opened {
      self.lazy.replace_images(images, opened);
    }
  }

  /// Decodes the images the canvas asked for, most urgent first, until the time budget is used; asks for the bytes
  /// of those not read yet. Returns whether some wait for the next frame.
  fn decode_images(&mut self) -> bool {
    let Some(opened) = &mut self.opened else {
      return false;
    };
    let start = now_ms();
    let mut decoded_any = false;
    while !(decoded_any && now_ms() - start > IMAGE_BUDGET_MS) {
      let Some(next) = self.lazy.next_image(opened) else {
        break;
      };
      match next {
        Next::Decode(r, bytes) => {
          decoded_any = true;
          self.images_decoded = self.images_decoded.wrapping_add(1);
          match oxnote_canvas::decode_image(&bytes, r.key.max_side, r.srgb) {
            Some(d) => self.canvas.set_image(r.key, d),
            None => self.canvas.image_failed(r.key),
          }
        }
        Next::Failed(r) => self.canvas.image_failed(r.key),
      }
    }
    self.lazy.has_images()
  }

  /// Where the bytes of PDF asset `asset` (a uuid) are.
  fn pdf_fetch(&self, asset: &str) -> AssetFetch {
    let Some(opened) = &self.opened else {
      return AssetFetch::Missing;
    };
    let id = uuid::Uuid::parse_str(asset).ok().map(AssetId);
    match id.and_then(|id| opened.editor.meta().assets.get(&id)) {
      Some(a) => opened.asset_fetch(&a.hash),
      None => AssetFetch::Missing,
    }
  }

  fn tile_arrived(&mut self, key: PdfTileKey, size: (u32, u32), rgba: &Uint8Array) {
    if u64::from(rgba.length()) != u64::from(size.0) * u64::from(size.1) * 4 {
      self.fail_tile(key);
      return;
    }
    // WebGPU takes them from wasm memory without another copy
    if !self.webgl {
      return self.set_rendered(key, size, rgba.to_vec());
    }
    self.tile_queue.done(&key);
    self.canvas.set_pdf_tile_rows(key, size, image_rows(size.0, rgba));
  }

  fn fail_tile(&mut self, key: PdfTileKey) {
    self.tile_queue.done(&key);
    self.canvas.pdf_tile_failed(key);
  }

  fn set_rendered(&mut self, key: PdfTileKey, size: (u32, u32), rgba: Vec<u8>) {
    self.tile_queue.done(&key);
    self.canvas.set_pdf_tile(key, size, rgba);
  }

  /// Tile `key` of PDF `asset` cannot be rendered without its bytes: it waits for them if they are still to be read,
  /// else it fails (the PDF is not in the folder) and its pages show their previews.
  fn tile_without_bytes_of(&mut self, key: PdfTileKey, asset: &str) {
    match self.pdf_fetch(asset) {
      AssetFetch::Lazy(path) => self.lazy.wait_tile(path, key),
      AssetFetch::Here(_) => self.tile_queue.done(&key),
      AssetFetch::Missing => self.fail_tile(key),
    }
  }

  /// Drains queued repeatable commands in one coalesced batch (at most one canvas update / prepare per frame).
  fn flush_commands(&mut self, budget_ms: Option<f64>) {
    self.do_held();
    if self.commands.is_empty() {
      return;
    }
    let start = now_ms();
    let mut commands = std::mem::take(&mut self.commands);
    let mut host = WebCommandHost { viewer: self };
    let res = match budget_ms {
      Some(b) => commands.flush(&mut host, || ((b - (now_ms() - start)).max(0.0) * 1000.0) as u64),
      None => commands.flush_before_input(&mut host),
    };
    self.commands = commands;
    if res.ran {
      self.commands_ran = true;
    }
    if res.touched_editor {
      self.apply_delta();
    }
  }

  fn run_editor_no_delta(&mut self, f: impl FnOnce(&mut Editor<PageStorage>) -> Result<(), EditorError>) {
    self.run_on_canvas(|e, _| f(e));
  }

  /// [`Self::run_editor_no_delta`] for what asks the canvas where things are.
  fn run_on_canvas(&mut self, f: impl FnOnce(&mut Editor<PageStorage>, &Canvas) -> Result<(), EditorError>) {
    let Some(opened) = &mut self.opened else { return };
    let canvas = &self.canvas;
    let now = wall_ms();
    opened.editor.set_zoom(self.view.zoom);
    if let Err(e) = opened.edit(now, |e| f(e, canvas)) {
      self.note_error(e.into());
    }
  }

  /// Shows blocks as they are now; whether the page has to be prepared again for them.
  fn lay_out(&mut self, changed: &[BlockId]) -> bool {
    let Some(opened) = self.opened.as_mut().filter(|_| !changed.is_empty()) else {
      return false;
    };
    let Some(page) = opened.editor.page_id() else {
      return false;
    };
    let changed = [changed, &self.canvas.added_blocks()].concat();
    let blocks = opened.editor.shown_blocks(&changed);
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
    let context = opened.editor.page_context();
    let prepare = self
      .canvas
      .update_blocks(&self.device, &self.queue, page, &context, &changes);
    let rects = self.canvas.block_rects();
    let rect = |id: &BlockId| rects.and_then(|r| r.get(id)).copied();
    opened
      .editor
      .update_block_bounds(blocks.iter().map(|(id, _)| (*id, rect(id))));
    prepare
  }

  /// Runs an editor command and shows what changed: strokes and changed blocks directly on the canvas, the rest by
  /// preparing the page again, in steps (the browser has one thread for us). A drag lifts the selected strokes at its
  /// start and only moves them on the GPU until the drop.
  fn edit(&mut self, f: impl FnOnce(&mut Editor<PageStorage>) -> Result<(), EditorError>) {
    self.run_editor_no_delta(f);
    self.apply_delta();
  }

  fn update_header(&mut self) {
    if let Some(o) = &self.opened
      && let Some(h) = o.editor.header()
    {
      self.canvas.update_header(
        &self.device,
        &self.queue,
        &o.editor.page_context(),
        &h,
        oxnote_i18n::msg::untitled(self.title_language),
      );
    }
  }

  fn apply_delta(&mut self) {
    let Some(opened) = &mut self.opened else { return };
    let delta = opened.editor.take_delta();
    self.title_changed |= delta.title_changed;
    // a stroke in progress or a drag is not on the page yet
    if !delta.is_empty() {
      self.changes += 1;
    }
    let drag = opened.editor.drag_offset();
    let lift = match drag.is_some() && !self.dragging {
      true => Some(opened.editor.selected_strokes().unwrap_or_default()),
      false => None,
    };
    if self.dragging && drag.is_none() {
      // a drop that replaced every lifted stroke skips restoring the originals; anything else (zero move, read-only,
      // cancel, partial undo, delete) restores them before the delta replays
      let added_keys: Vec<_> = delta.added_strokes.iter().map(|(b, _, s)| (*b, s.id)).collect();
      let restore = !self.canvas.lift_covered_by(&added_keys);
      self.canvas.unlift(&self.device, &self.queue, restore);
    }
    self.dragging = drag.is_some();
    let removed = delta.removed_strokes.into_iter().map(StrokeEvent::Remove);
    let added = delta
      .added_strokes
      .into_iter()
      .map(|(block, origin, stroke)| StrokeEvent::Add(block, origin, stroke));
    let events: Vec<_> = removed.chain(added).collect();
    let on_screen = !self.opening();
    let mut prepare = delta.reload;
    if on_screen {
      if delta.header || delta.title_changed {
        self.update_header();
      }
      self.tell_strokes(&events);
      prepare |= self.lay_out(&delta.changed_blocks);
      // added strokes grow the content, and with it how far the page scrolls
      self.set_bounds();
    }
    if let Some(p) = &mut self.preparing {
      p.strokes.extend(events);
      p.blocks.extend(delta.changed_blocks);
    }
    if let Some(strokes) = &lift {
      self.canvas.lift(&self.device, &self.queue, strokes);
    }
    if let Some(offset) = drag {
      self.canvas.set_lift_offset(&self.queue, offset);
    }
    if prepare {
      self.prepare();
    }
    self.show_wet();
  }

  /// Has the next frame show the overlay as it is by then.
  fn show_wet(&mut self) {
    self.wet_due = true;
    self.switch_taken();
  }

  /// The overlay on top of the page: the stroke in progress, lasso, selection frame and the text caret. Once per frame:
  /// each time sends all of it, and a pen has several events per frame.
  fn send_wet(&mut self) {
    if !(self.wet_due || self.canvas.text_marks_end(&self.view)) || self.opening() {
      return;
    }
    self.wet_due = false;
    let Some(opened) = &mut self.opened else { return };
    let mut wet = overlay(&mut opened.editor);
    let at = |p: TextPos| (p.item, p.offset);
    let caret = opened.editor.text_caret();
    let marks = caret.map(|c| (c.block, at(c.caret), c.anchor.map(at)));
    wet.extend(self.canvas.text_marks(marks, &self.view));
    self.canvas.set_wet(&self.device, &self.queue, &wet);
  }

  /// What the pointer does with the text tool, at the places that the canvas knows.
  fn select_text(&mut self, steps: &TextSteps) {
    if let Some(press) = &steps.press {
      let reads = self.opened.as_mut().is_some_and(|o| o.editor.has_text_at(press.at));
      if !reads && self.refuse_paused() {
        return self.text.ignore();
      }
      self.text_quiet = false;
      let height = self.text.title_height(self.view.zoom);
      self.run_on_canvas(|e, canvas| match canvas.title_hit(press.at, height) {
        Some(hit) => e.title_press(press, hit, false),
        None => e.text_press(press, |block, p| canvas.text_hit(block, p)),
      });
      self.apply_delta();
    }
    if let Some(to) = steps.drag {
      self.drag_text(to);
    }
  }

  fn drag_text(&mut self, to: Point) {
    let mut moved = false;
    self.run_on_canvas(|e, canvas| {
      moved = e.text_drag(to, |block, p| canvas.text_hit(block, p))?;
      Ok(())
    });
    if moved {
      self.show_wet();
    }
  }

  /// A press at `px` that is not for text that was picked for a menu closes its box: it is for the tool from before. In a
  /// notebook that can only be read, where a press beside the text opens no other box, the text tool closes it as well.
  fn leave_picked(&mut self, kind: PointerKind, px: Point) {
    if self.opening() || !self.editing_text() {
      return;
    }
    let p = self.view.to_page(px);
    let inside = self
      .opened
      .as_mut()
      .is_some_and(|o| o.editor.typing_at(p) || o.editor.editing_title() && self.canvas.title_hit(p, 0.0).is_some());
    let stays = self.keys.tool_for(self.tool, kind, inside) == self.tool;
    if stays
      && (self.editable() || self.has_text_at(px))
      && (inside || !self.opened.as_ref().is_some_and(|o| o.editor.editing_title()))
    {
      return;
    }
    self.flush_commands(None);
    self.edit(|e| e.text_blur());
    self.give_tool_back();
  }

  /// Up and down need the layout: the caret moves to the point one line above or below.
  fn text_vertical_no_delta(&mut self, down: bool, extend: bool) {
    let Some(tc) = self.opened.as_ref().and_then(|o| o.editor.text_caret()) else {
      return;
    };
    let Some(r) = self.canvas.caret_rect(tc.block, tc.caret.item, tc.caret.offset) else {
      return;
    };
    let y = if down {
      r.origin.y + r.size.height * 1.5
    } else {
      r.origin.y - r.size.height * 0.5
    };
    if let Some(hit) = self.canvas.text_hit(tc.block, Point::new(r.origin.x, y)) {
      self.run_editor_no_delta(|e| e.text_set_caret(TextPos::new(hit.item, hit.offset), extend));
    }
  }
}

/// The stroke in progress, the lasso path and the selection frame, drawn on top.
fn overlay(editor: &mut Editor<PageStorage>) -> Vec<Stroke> {
  let guide = |points: Vec<InkPoint>| Stroke {
    id: StrokeId(uuid::Uuid::nil()),
    tool: InkTool::Pen,
    color: Color::rgba(60, 110, 210, 220),
    width: 1.0,
    fit_to_curve: false,
    flat_ends: false,
    points: points.into(),
  };
  let mut out = Vec::new();
  if let Some(w) = editor.wet() {
    out.push(Stroke {
      id: StrokeId(uuid::Uuid::nil()),
      tool: w.style.tool,
      color: w.style.color,
      width: w.style.width,
      fit_to_curve: w.curve,
      flat_ends: false,
      points: w.points.as_slice().into(),
    });
  }
  if let Some(path) = editor.lasso_path() {
    out.push(guide(path.iter().map(|p| InkPoint::new(p.x, p.y)).collect()));
  }
  if let Ok(Some(r)) = editor.selection_bounds() {
    let d = editor.drag_offset().unwrap_or(Point::ZERO);
    let (x0, y0, x1, y1) = (
      r.origin.x + d.x - 3.0,
      r.origin.y + d.y - 3.0,
      r.right() + d.x + 3.0,
      r.bottom() + d.y + 3.0,
    );
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)];
    out.push(guide(corners.into_iter().map(|(x, y)| InkPoint::new(x, y)).collect()));
  }
  out
}

/// Uploads rows of `rgba`, `width` pixels wide, from where the browser has them: through wasm memory WebGL would copy
/// them three times more.
fn image_rows(width: u32, rgba: &Uint8Array) -> oxnote_canvas::stage::RowWriter {
  let (buffer, start) = (rgba.buffer(), rgba.byte_offset());
  Box::new(move |queue, texture, rows| {
    let (at, len) = (4 * width * rows.start, 4 * width * rows.len() as u32);
    let part = Uint8ClampedArray::new_with_byte_offset_and_length(&buffer, start + at, len);
    let Ok(image) = web_sys::ImageData::new_with_js_u8_clamped_array_and_sh(&part, width, rows.len() as u32) else {
      // no memory for it in the browser: the slower way through wasm memory
      oxnote_canvas::stage::write_rows(queue, texture, width, rows.start, &part.to_vec());
      return;
    };
    queue.copy_external_image_to_texture(
      &wgpu::CopyExternalImageSourceInfo {
        source: wgpu::ExternalImageSource::ImageData(image),
        origin: wgpu::Origin2d::ZERO,
        flip_y: false,
      },
      wgpu::CopyExternalImageDestInfo {
        texture,
        mip_level: 0,
        origin: wgpu::Origin3d {
          x: 0,
          y: rows.start,
          z: 0,
        },
        aspect: wgpu::TextureAspect::All,
        color_space: wgpu::PredefinedColorSpace::Srgb,
        premultiplied_alpha: false,
      },
      wgpu::Extent3d {
        width,
        height: rows.len() as u32,
        depth_or_array_layers: 1,
      },
    );
  })
}

/// One tile for the PDF worker (`take_tile_requests`).
#[derive(serde::Serialize)]
struct TileJob {
  ticket: u32,
  asset: String,
  index: u32,
  scale: f32,
  x: f32,
  y: f32,
  w: f32,
  h: f32,
}

/// PDF tiles: inline within a time budget per frame, or handed to a Web Worker (`web/pdf-worker.js`) by ticket.
#[wasm_bindgen]
impl Viewer {
  /// Whether PDF tiles go to the page's worker (`take_tile_requests`) instead of being rendered in `frame`.
  pub fn set_pdf_worker(&mut self, on: bool) {
    self.pdf_worker = on;
  }

  /// The next tiles for the worker, as JSON `[{ticket, asset, index, scale, x, y, w, h}]`: the most urgent of those the
  /// last frame was missing, as far as [`may_start`] goes. Call it after each frame and each answer, until it is empty.
  pub fn take_tile_requests(&mut self) -> String {
    let mut jobs = self.tile_jobs();
    // the canvas on the page first
    if jobs.is_empty() && self.tickets.rendering().tiles == 0 {
      jobs = self.on_other(Self::tile_jobs).unwrap_or_default();
    }
    serde_json::to_string(&jobs).unwrap_or_else(|_| "[]".into())
  }

  /// The bytes of asset `asset` (a uuid) of the open notebook, if they are here; else call `tile_without_bytes`.
  pub fn pdf_bytes(&self, asset: &str) -> Option<Vec<u8>> {
    match self.pdf_fetch(asset) {
      AssetFetch::Here(bytes) => Some(bytes),
      _ => None,
    }
  }

  /// `ticket`'s PDF has no bytes (`pdf_bytes` was `None`): the tile waits for them if they are still to be read
  /// (`take_asset_requests`), else it fails as one the worker could not render.
  pub fn tile_without_bytes(&mut self, ticket: u32, asset: &str) {
    self.answered(ticket, |v, key| v.tile_without_bytes_of(key, asset));
  }

  /// The worker rendered `ticket`: RGBA8 rows of `width` x `height` pixels. Unknown tickets are ignored. Whether the
  /// canvas on screen waited for it.
  pub fn set_tile(&mut self, ticket: u32, width: u32, height: u32, rgba: &Uint8Array) -> bool {
    self.answered(ticket, |v, key| v.tile_arrived(key, (width, height), rgba))
  }

  /// The worker could not render `ticket`; the tile is not asked for again.
  pub fn tile_failed(&mut self, ticket: u32) {
    self.answered(ticket, Self::fail_tile);
  }

  /// `ticket` could not be rendered yet (the worker does not have its PDF open, or it was reset or replaced); the tile
  /// is asked for again in a later frame.
  pub fn tile_unavailable(&mut self, ticket: u32) {
    self.answered(ticket, |v, key| v.tile_queue.done(&key));
  }

  /// PDF pages in view whose text lines the highlighter needs, as JSON `[{asset, index}]`: the worker reads them, each
  /// is answered with `set_pdf_lines` or `pdf_lines_later`. Only asked for with a worker: a page is read in one go,
  /// which can take longer than a frame, so without one highlights on PDF text stay as drawn.
  pub fn take_line_requests(&mut self) -> String {
    let visible = self.view.visible();
    let wanted = match &mut self.opened {
      Some(o) => o.editor.pdf_lines_wanted(visible).unwrap_or_default(),
      None => Vec::new(),
    };
    let jobs: Vec<_> = (wanted.iter())
      .map(|(asset, index)| serde_json::json!({ "asset": asset.to_string(), "index": index }))
      .collect();
    serde_json::to_string(&jobs).unwrap_or_else(|_| "[]".into())
  }

  /// The text lines of a page as `PdfRenderer.lines` gives them; empty for a page that cannot be read.
  pub fn set_pdf_lines(&mut self, asset: &str, index: u32, lines: &[f32]) {
    if let (Some(o), Ok(id)) = (&mut self.opened, uuid::Uuid::parse_str(asset)) {
      let lines = PageLines::from_numbers(lines).unwrap_or_default();
      o.editor.set_pdf_lines(AssetId(id), index, lines);
    }
  }

  /// The worker does not have the PDF (yet): the page is asked for again in a later frame.
  pub fn pdf_lines_later(&mut self, asset: &str, index: u32) {
    if let (Some(o), Ok(id)) = (&mut self.opened, uuid::Uuid::parse_str(asset)) {
      o.editor.pdf_lines_later(AssetId(id), index);
    }
  }

  /// The worker is gone with what it was asked.
  pub fn pdf_lines_lost(&mut self) {
    if let Some(o) = &mut self.opened {
      o.editor.pdf_lines_lost();
    }
  }

  /// Bytes the text lines of PDF pages take (tests).
  pub fn pdf_lines_bytes(&self) -> usize {
    self.opened.as_ref().map_or(0, |o| o.editor.pdf_lines_bytes())
  }

  /// Tiles rendered on the main thread so far (tests).
  pub fn tiles_rendered_inline(&self) -> u32 {
    self.tiles_inline
  }
}

impl Viewer {
  fn tile_jobs(&mut self) -> Vec<TileJob> {
    let mut jobs = Vec::new();
    self.uploads_done();
    while may_start(self.tickets.rendering(), self.tile_bytes_held())
      && let Some((_, r)) = self.tile_queue.pop()
    {
      jobs.push(TileJob {
        ticket: self.tickets.issue(r),
        asset: r.asset.to_string(),
        index: r.index,
        scale: r.scale,
        x: r.region.origin.x,
        y: r.region.origin.y,
        w: r.region.size.width,
        h: r.region.size.height,
      });
    }
    jobs
  }

  /// Renders the most urgent tiles the last frame was missing until the time budget is used; returns whether another
  /// frame is needed.
  fn render_pdf_tiles(&mut self) -> bool {
    let start = now_ms();
    let mut any = false;
    while !(any && now_ms() - start > PDF_BUDGET_MS)
      && may_start(Rendering::default(), self.tile_bytes_held())
      && let Some(mut strips) = self
        .strips
        .take()
        .or_else(|| self.tile_queue.pop().map(|(_, r)| Strips::new(r, INLINE_ROWS)))
    {
      any = true;
      let r = *strips.request();
      let (key, asset) = (r.key, r.asset.to_string());
      if !self.pdf.has(&asset) {
        let Some(bytes) = self.pdf_bytes(&asset) else {
          self.tile_without_bytes_of(key, &asset);
          continue;
        };
        self.pdf.open(&asset, bytes);
      }
      match self.pdf.render(&asset, r.index, r.scale, strips.region()) {
        Ok(b) => match strips.push(b) {
          Some(b) => {
            self.set_rendered(key, (b.width, b.height), b.rgba);
            self.tiles_inline = self.tiles_inline.wrapping_add(1);
          }
          None => self.strips = Some(strips),
        },
        Err(_) => self.fail_tile(key),
      }
    }
    any
  }
}

/// Renders PDF tiles off the main thread: `web/pdf-worker.js` holds one.
#[wasm_bindgen]
pub struct PdfRenderer(TileRenderer);

#[wasm_bindgen]
pub struct RenderedTile(oxnote_pdf::Bitmap);

#[wasm_bindgen]
impl RenderedTile {
  pub fn width(&self) -> u32 {
    self.0.width
  }

  pub fn height(&self) -> u32 {
    self.0.height
  }

  pub fn rgba(&self) -> Vec<u8> {
    self.0.rgba.clone()
  }
}

#[wasm_bindgen]
impl PdfRenderer {
  #[wasm_bindgen(constructor)]
  #[allow(clippy::new_without_default)]
  pub fn new() -> PdfRenderer {
    PdfRenderer(TileRenderer::default())
  }

  /// Opens `bytes` as the PDF of `asset`; false if they are not readable.
  pub fn open(&mut self, asset: &str, bytes: Vec<u8>) -> bool {
    self.0.open(asset, bytes)
  }

  pub fn has(&self, asset: &str) -> bool {
    self.0.has(asset)
  }

  /// Page `index` of `asset`, the PDF-point region (`x`, `y`, `w`, `h`) at `scale` pixels per point. Errors are
  /// `not open` or `failed`.
  #[allow(clippy::too_many_arguments)]
  pub fn render(
    &mut self,
    asset: &str,
    index: u32,
    scale: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
  ) -> Result<RenderedTile, JsValue> {
    self
      .0
      .render(asset, index, scale, Rect::new(x, y, w, h))
      .map(RenderedTile)
      .map_err(|e| JsValue::from_str(e.as_str()))
  }

  /// The text lines of page `index` of `asset` as numbers for `Viewer.set_pdf_lines`. Errors as for `render`.
  pub fn lines(&mut self, asset: &str, index: u32) -> Result<Vec<f32>, JsValue> {
    (self.0.lines(asset, index))
      .map(|l| l.to_numbers())
      .map_err(|e| JsValue::from_str(e.as_str()))
  }
}

struct WebCommandHost<'a> {
  viewer: &'a mut Viewer,
}

impl CommandHost for WebCommandHost<'_> {
  fn refuse_paused(&mut self) -> bool {
    self.viewer.refuse_paused()
  }

  fn undoes_waiting(&self) -> bool {
    self.viewer.opened.as_ref().is_some_and(|o| o.editor.undoes_waiting())
  }

  fn undo_many(
    &mut self,
    count: usize,
    remaining_budget_us: &mut dyn FnMut() -> u64,
  ) -> Option<Result<UndoBatch, EditorError>> {
    let opened = self.viewer.opened.as_mut()?;
    let now = wall_ms();
    opened.editor.set_zoom(self.viewer.view.zoom);
    Some(opened.step(now, |e| e.undo_many_budget(count, remaining_budget_us)))
  }

  fn redo_many(
    &mut self,
    count: usize,
    remaining_budget_us: &mut dyn FnMut() -> u64,
  ) -> Option<Result<UndoBatch, EditorError>> {
    let opened = self.viewer.opened.as_mut()?;
    let now = wall_ms();
    opened.editor.set_zoom(self.viewer.view.zoom);
    Some(opened.step(now, |e| e.redo_many_budget(count, remaining_budget_us)))
  }

  fn delete_selection(&mut self) -> bool {
    let has_selection = self
      .viewer
      .opened
      .as_ref()
      .is_some_and(|o| !o.editor.selection().is_empty());
    if has_selection {
      self.viewer.run_editor_no_delta(|e| e.delete_selection());
      true
    } else {
      false
    }
  }

  fn text_insert(&mut self, text: &str) -> bool {
    self.viewer.run_editor_no_delta(|e| e.text_insert(text));
    true
  }

  fn text_enter(&mut self, count: usize) -> bool {
    self.viewer.run_editor_no_delta(|e| {
      for _ in 0..count {
        e.text_enter()?;
      }
      Ok(())
    });
    true
  }

  fn text_backspace(&mut self, count: usize) -> bool {
    self.viewer.run_editor_no_delta(|e| {
      for _ in 0..count {
        e.text_backspace()?;
      }
      Ok(())
    });
    true
  }

  fn text_delete(&mut self, count: usize) -> bool {
    self.viewer.run_editor_no_delta(|e| {
      for _ in 0..count {
        e.text_delete()?;
      }
      Ok(())
    });
    true
  }

  fn text_move(&mut self, motion: Motion, extend: bool, count: usize) -> bool {
    self.viewer.run_editor_no_delta(|e| {
      for _ in 0..count {
        e.text_move(motion, extend)?;
      }
      Ok(())
    });
    true
  }

  fn refresh_text_layout(&mut self) {
    self.viewer.apply_delta();
  }

  fn text_vertical(&mut self, down: bool, extend: bool) {
    self.viewer.text_vertical_no_delta(down, extend);
  }

  fn text_toggle_bold(&mut self) -> bool {
    self.viewer.run_editor_no_delta(|e| e.text_toggle_bold());
    true
  }

  fn text_toggle_italic(&mut self) -> bool {
    self.viewer.run_editor_no_delta(|e| e.text_toggle_italic());
    true
  }

  fn text_blur(&mut self) -> bool {
    self.viewer.run_editor_no_delta(|e| e.text_blur());
    true
  }

  fn fit_width(&mut self) {
    self.viewer.fit_width();
  }

  fn record_result(&mut self, res: Result<(), EditorError>) {
    if let Err(e) = res {
      self.viewer.note_error(e.into());
    }
  }
}
