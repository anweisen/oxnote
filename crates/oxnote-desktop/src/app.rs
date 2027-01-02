//! The GPUI window: notebook tree on the left, canvas on the right.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::language;
use chrome::Palette;
use gestures::{Gestures, Pad};
use gpui::{
  App, Bounds, ClipboardItem, Context, CursorStyle, Entity, ExternalPaths, FocusHandle, HitboxBehavior, KeyDownEvent,
  KeyUpEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathPromptOptions, PinchEvent, Pixels,
  ScrollDelta, ScrollEvent, SharedString, Window, WindowBounds, WindowOptions, canvas, div, point, prelude::*, px, rgb,
  rgba, size, svg, uniform_list,
};
use messages::{Message, Messages, Text};
use oxnote_core::{
  AssetSource, BlockContent, BlockId, Color, DocumentId, InkPoint, InkTool, NotebookIndex, PageId, PageResources,
  Stroke, StrokeId,
};
use oxnote_editor::route::{Button, Device, InputRouter, Press, Route, TouchMode};
use oxnote_editor::shortcuts::{self, Action, Key, Place as KeyPlace};
use oxnote_editor::{
  CommandHost, CommandQueue, EditorError, Item, KeyGroup, Motion, PRESSURE_OPTIONS, PdfInsert, PointerKind, Presets,
  Response, Sample, Settings, TextCaret, TextLinesRequest, TextPointer, TextPos, TextSteps, Tip, Tool, ToolKeys,
  ToolSettings, UndoBatch,
};
use oxnote_i18n::{LANGUAGES, Lang, choice, format, msg, set_choice};
use oxnote_store::{FsStorage, Store, StoreError, SyncStatus};
use oxnote_ui::bars::Command;
use oxnote_ui::focus::{Event, Goes, goes};
use oxnote_ui::hint::Side;
use oxnote_ui::layout::{self, Labels, List, Place as Spot, Plan};
use oxnote_ui::targets::Targets;
use oxnote_ui::values::size;
use press::OnPress;

use crate::clock::EditClock;
use crate::host::{Host, default_host};
use crate::hover;
use crate::image_worker::{Image, ImageWorker};
use crate::load::{Claim, Claims, FlushBackoff, Loaded, Loads, NotebookEditor, is_store, load};
use crate::pdf_tiles::{PdfTiles, Tile};
use crate::pen::{Lasso, PadGesture, PenEvent, PenInput, guide};
use crate::rest::RestTimer;
use crate::settings::SettingsFile;
use crate::stats::Samples;
use crate::sync_panel;
use crate::trace;
use crate::tree::{self, RowKind, Tree};
use oxnote_canvas::nav::{FrameClock, LINES_PER_NOTCH, ZOOM_PX, notches_of, whole_notches};
use oxnote_canvas::schedule::WorkQueue;
use oxnote_canvas::{
  BlockChange, ImageKey, ImageRequest, Navigator, PagePreparer, PdfTileKey, PlacedBlock, PreparedPage, StrokeEvent,
  View,
};

mod around;
mod automation;
mod card;
mod chrome;
mod gestures;
mod glyph;
mod hints;
mod messages;
mod press;
use crate::settings::Dock;

pub struct Options {
  pub path: Option<PathBuf>,
  pub readback: bool,
  /// Open the page with the most ink segments.
  pub largest: bool,
  /// Measure page switches and pan/zoom frames on the largest page, print the results and quit.
  pub bench: bool,
  /// Start with the pen tool instead of the hand.
  pub pen: bool,
  /// Process start, for the time to the first page.
  pub started: Instant,
  /// The automation channel, already listening (`--automation`).
  pub automation: Option<automation::Channel>,
}

struct Doc {
  /// The tree the sidebar shows: as loaded, then as other devices changed it.
  index: NotebookIndex,
  tree: Tree,
  page_title: String,
  /// For the title bar: the page and the notebook.
  title: SharedString,
  /// Shared with the page-prepare and PDF workers.
  assets: Arc<dyn AssetSource + Send + Sync>,
  editor: NotebookEditor,
  saving: Option<gpui::Task<oxnote_store::SavedSnapshot>>,
  save_again: bool,
  /// Dropped after the editor, whose store holds the writer lock; `None` for a OneNote import.
  claim: Option<Claim>,
}

impl Doc {
  /// A page that is away for the moment keeps its title.
  fn title_for(&mut self, lang: Lang, selected: Option<PageId>) {
    match selected.map(|id| self.index.page(id)) {
      Some(Some(page)) => self.page_title = page.title.clone(),
      Some(None) => {}
      None => self.page_title.clear(),
    }
    self.title = match selected {
      None => self.index.name.clone().into(),
      Some(_) => format!("{}  ·  {}", language::title(lang, &self.page_title), self.index.name).into(),
    };
  }

  /// Keep the writer lock and the spill directory alive until the last index replacement.
  async fn finish_writes(&mut self) {
    let Some(store) = self.editor.store_mut() else { return };
    if let Some(task) = self.saving.take()
      && let Err(e) = store.finish_snapshot(task.await)
    {
      eprintln!("writing the snapshot cache: {e}");
    }
    if store.needs_snapshot()
      && let Err(e) = store.write_snapshot()
    {
      eprintln!("writing the snapshot cache: {e}");
    }
    store.end_session();
  }
}

/// After this long without an edit, the folder watch writes the snapshot cache if anything changed; tests set
/// `OXNOTE_IDLE_FLUSH_MS`.
fn idle_flush() -> Duration {
  static AFTER: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
  *AFTER.get_or_init(|| {
    let ms = std::env::var("OXNOTE_IDLE_FLUSH_MS").ok().and_then(|v| v.parse().ok());
    Duration::from_millis(ms.unwrap_or(5_000))
  })
}

/// How often the notebook folder is looked at.
const LOOK: Duration = Duration::from_secs(2);
/// A look that a stroke put off follows right after it if the last one took less than this. On a slow share it waits for
/// its turn, but not longer than [`LOOK_AT_LATEST`].
const QUICK_LOOK: Duration = Duration::from_millis(1);
const LOOK_AT_LATEST: Duration = Duration::from_secs(6);

/// [`QUICK_LOOK`]; the test build decides by `OXNOTE_QUICK_LOOK_MS` what is quick, not by how fast it is.
fn quick_look() -> Duration {
  #[cfg(gui_test)]
  if let Some(ms) = std::env::var("OXNOTE_QUICK_LOOK_MS").ok().and_then(|v| v.parse().ok()) {
    return Duration::from_millis(ms);
  }
  QUICK_LOOK
}

/// So much longer the comparison of the files with what was read takes, as on a slow share: tests set
/// `OXNOTE_COMPARE_DELAY_MS`.
fn compare_delay() -> Option<Duration> {
  let ms = std::env::var("OXNOTE_COMPARE_DELAY_MS").ok()?.parse().ok()?;
  Some(Duration::from_millis(ms))
}

struct Bench {
  largest: PageId,
  other: PageId,
  switches: u32,
  frames: u32,
  switch_ms: Samples,
  prepare_ms: Samples,
  render_ms: Samples,
  interval_ms: Samples,
  last_frame: Option<Instant>,
}

const BENCH_SWITCHES: u32 = 10;
const BENCH_FRAMES: u32 = 300;
/// Image decode jobs running at once: enough to keep a few cores busy, few enough that page preparing and PDF tiles
/// still get background threads.
const IMAGE_JOBS: usize = 4;
/// Per-frame UI-thread budget for draining multi-step undo/redo bursts, leaving headroom for painting and pointer
/// input so a huge queued burst never stalls the cursor.
const COMMAND_BUDGET: Duration = Duration::from_millis(8);
/// After this long without scrolling, zooming or another page, PDF tiles that are not near the view are freed.
const TRIM_AFTER: Duration = Duration::from_secs(5);
/// How long the strokes of the page are made ready for the eraser and the lasso at a time, and the time left to input and
/// frames in between.
const HITS_STEP: Duration = Duration::from_millis(1);
const HITS_PAUSE: Duration = Duration::from_millis(4);
/// So long after a frame the next step does not wait for another one, and a page that only puts strokes at their places
/// may be prepared and shown.
const HITS_CALM: Duration = Duration::from_millis(100);
/// How often to look for such a pause while only that page waits.
const PAUSE_LOOK: Duration = Duration::from_millis(25);

/// In lower windows the caps of the keys would take a row of the canvas: the controls there have tooltips.
const MENU_KEYS_MIN_HEIGHT: f32 = 480.;
/// In the order of the dock.
const TOOLS: [Option<Tool>; 7] = [
  None,
  Some(Tool::Pen),
  Some(Tool::Pencil),
  Some(Tool::Highlighter),
  Some(Tool::Eraser),
  Some(Tool::Lasso),
  Some(Tool::Text),
];

type NamedBounds = Vec<(String, Bounds<Pixels>)>;

struct ModifierState(Option<gpui::ModifiersChangedEvent>);

impl ModifierState {
  fn activation_changed(&mut self, active: bool, current: gpui::ModifiersChangedEvent) {
    // On Windows GPUI sends a modifier snapshot before reporting activation. Forget the old
    // baseline on blur so only that snapshot, not any subsequent press, seeds the new one.
    self.0 = active.then_some(current);
  }

  fn pressed(&mut self, event: &gpui::ModifiersChangedEvent) -> bool {
    // GPUI reports standalone modifiers separately. A release can leave other keys held.
    self
      .0
      .replace(event.clone())
      .is_some_and(|old| (old.modifiers | event.modifiers) != old.modifiers || old.capslock != event.capslock)
  }
}

#[test]
fn windows_refocus_snapshot_is_not_a_modifier_press() {
  let mut state = ModifierState(Some(Default::default()));
  state.activation_changed(false, Default::default());
  let mut shift = gpui::ModifiersChangedEvent::default();
  shift.modifiers.shift = true;
  assert!(!state.pressed(&shift));
  let mut both = shift.clone();
  both.modifiers.control = true;
  assert!(state.pressed(&both));
  state.activation_changed(true, both);
  assert!(!state.pressed(&shift));
  assert!(!state.pressed(&Default::default()));
  assert!(state.pressed(&shift));
}

/// Whether the page on its way or in `Viewer::ready` waits for a pause.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum ForPause {
  #[default]
  No,
  Waits,
  /// Shown in the next paint, unless something happens before that.
  Due,
}

/// What lies around the canvas and can come or go by itself, as it is laid out.
#[derive(Default)]
struct Around {
  notice: Option<Message>,
  failure: Option<Message>,
  close_error: Option<SharedString>,
  trace_note: Option<SharedString>,
  sync: bool,
  plan: Plan,
}

impl Around {
  fn messages(&self) -> bool {
    self.trace_note.is_some() || self.close_error.is_some() || self.failure.is_some() || self.notice.is_some()
  }
}

type LayoutCommand = Box<dyn FnOnce(&mut Viewer, &mut Window, &mut Context<Viewer>)>;

struct Viewer {
  title_drag: Rc<std::cell::Cell<bool>>,
  tree_focus: FocusHandle,
  nav_focus: FocusHandle,
  tree_scroll: gpui::UniformListScrollHandle,
  /// The page list as the user left it; its width is in the settings.
  list: List,
  /// Where in the edge of the page list the mouse holds it, while it is dragged.
  list_edge: Option<Pixels>,
  /// What the layout was asked with last.
  around_page: layout::Input,
  /// Active control sizes (mouse/pen vs finger) and deferred switches while pressed.
  targets: Targets,
  /// Any mouse or touch button currently down in the GPUI window.
  mouse_pressed: bool,
  title_cursor: bool,
  sync_button: Rc<RefCell<Option<Bounds<Pixels>>>>,
  nav_button: Rc<RefCell<Option<Bounds<Pixels>>>>,
  /// The page list where it was drawn last.
  list_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
  /// The messages over the page, for automation.
  messages_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
  choices: [Rc<RefCell<Option<Bounds<Pixels>>>>; 9],
  more: bool,
  focus: FocusHandle,
  last_modifiers: ModifierState,
  started: Instant,
  clock: EditClock,
  /// Open the page with the most ink when a notebook finishes loading.
  largest: bool,
  bench_requested: bool,
  doc: Option<Doc>,
  /// The notebook being opened in the background; only the newest load is applied.
  loading: Loads,
  claims: Claims,
  /// Replaced documents still being saved in the background.
  draining: Vec<gpui::Task<()>>,
  /// No page of the open notebook is on the canvas yet: it is empty, says so and takes no input.
  blank: bool,
  selected: Option<PageId>,
  /// Bumped on every page selection; a prepared page from an older generation is dropped.
  generation: u64,
  /// The generation the worker should still prepare (read on the worker to skip stale requests).
  wanted: Arc<AtomicU64>,
  /// Generation of the last prepare request sent to the worker.
  requested: u64,
  preparer: Option<Arc<Mutex<PagePreparer>>>,
  /// A page prepared on the worker, waiting for upload in the next paint.
  ready: Option<(PreparedPage, Duration)>,
  /// The page on its way or in `ready` only puts strokes at their places: showing it makes a long frame, so it is shown
  /// in a pause.
  for_pause: ForPause,
  /// Window title to set in the next paint (loading finishes outside a window context).
  title: Option<String>,
  /// Set when the canvas has to render again.
  redraw: bool,
  /// Pan and zoom; size and scale are refreshed in every paint.
  view: View,
  nav: Navigator,
  frame_clock: FrameClock,
  /// The zoom the last render showed (toolbar and badge).
  shown_zoom: f32,
  page_bounds: Option<oxnote_core::Rect>,
  host: Box<dyn Host>,
  canvas_bounds: Bounds<Pixels>,
  /// Names and bounds of the pen row's controls, for automation.
  pen_row: Rc<RefCell<NamedBounds>>,
  strip: chrome::Strip,
  lang: Lang,
  system_lang: Lang,
  activation: u64,
  language_items: Option<Rc<RefCell<Vec<Bounds<Pixels>>>>>,
  settings: Settings,
  settings_file: SettingsFile,
  settings_open: bool,
  /// A press beside the canvas closes Settings with its release.
  settings_closing: bool,
  settings_button: Rc<RefCell<Option<Bounds<Pixels>>>>,
  settings_panel: Rc<RefCell<Option<Bounds<Pixels>>>>,
  settings_items: Rc<RefCell<NamedBounds>>,
  sync_focus: FocusHandle,
  sync_close_focus: FocusHandle,
  sync_panel_focus: FocusHandle,
  touch_focus: FocusHandle,
  card_focus: [FocusHandle; 4],
  settings_button_focus: FocusHandle,
  settings_option_focus: [FocusHandle; 3],
  /// Of the whole panel: something in it has the focus.
  settings_focus: FocusHandle,
  settings_return_focus: Option<FocusHandle>,
  overlays: Vec<Bounds<Pixels>>,
  /// The overlays of the last paint: no preview over them.
  shown_overlays: Vec<Bounds<Pixels>>,
  /// Whether the last frame built says that a page is coming.
  #[cfg(gui_test)]
  said_loading: bool,
  /// Space + left drag pans the view (outside the router).
  drag: Option<gpui::Point<Pixels>>,
  space: bool,
  /// Ctrl or Cmd is held: the mouse pans.
  ctrl: bool,
  /// Routes mouse and automation pointers when the host has no pen input of its own (everywhere but the Windows
  /// Fallback pen/router state when the host does not own native pen input (used by mouse and automation).
  fallback_pen: Rc<PenInput>,
  /// The router pointer id of the mouse button held over the canvas.
  mouse: Option<u32>,
  notices: Messages,
  /// What went wrong and was not dismissed yet: other feedback does not take its place.
  failures: Messages,
  around: Around,
  settle_scheduled: bool,
  /// Waiting for [`Viewer::settle_later`], in order.
  layout_commands: Vec<LayoutCommand>,
  gestures: Gestures,
  /// The error of the last look at the notebook folder: shown once, not with every look.
  refresh_error: Option<Text>,
  /// Why something waits to be stored, and the message about it, until nothing does.
  waiting: Option<(Text, Text)>,
  closing: Option<Closing>,
  /// [`Viewer::made`] when the user was asked whether to lose what is not saved, `None` once it is saved.
  at_stake: Option<Made>,
  /// Gestures begun, undo steps and files accepted, to tell later ones from those the user was asked about.
  made: u64,
  /// Files accepted for the open notebook and not read yet: the number and names of each request.
  reading: Vec<(u64, Text)>,
  /// How often something the user made was not stored.
  losses: u64,
  /// How many looks at the folder a gesture put off, and how long the last one that brought something had waited.
  #[cfg(gui_test)]
  looks: (u32, Duration),
  /// What the notebook was opened with, or that it is read-only.
  summary: SharedString,
  opened: Option<(usize, usize, u64)>,
  /// Why edits are paused, as `sync` says that they are.
  paused: Option<SharedString>,
  /// One was refused since then.
  refused: bool,
  /// The notebook on its way, for as long as `loading` has one.
  loading_line: SharedString,
  close_error: Option<Text>,
  #[cfg(gui_test)]
  hold_close_error: bool,
  /// Where a frame trace goes or went.
  trace_note: Option<Text>,
  /// Stopped trace writers kept so `shutdown` waits for their final flush.
  trace_writers: Vec<std::thread::JoinHandle<()>>,
  /// Rows of the page list built so far (automation stats).
  tree_rows_built: u64,
  /// The areas of [`chrome::CAPTION`].
  caption: [Rc<RefCell<Option<Bounds<Pixels>>>>; 4],
  /// Those told to GPUI for the last frame.
  #[cfg(gui_test)]
  caption_told: Vec<(gpui::WindowControlArea, gpui::Hitbox)>,
  /// What the system would have been asked for, if a test catches that.
  #[cfg(gui_test)]
  asked: Option<Vec<&'static str>>,
  #[cfg(gui_test)]
  notch_queries: u64,
  #[cfg(gui_test)]
  refreshes: gpui::Entity<chrome::Refreshes>,
  /// The texts of the failure and the notice.
  banners: [Rc<RefCell<Option<Bounds<Pixels>>>>; 2],
  give_up_button: Rc<RefCell<Option<Bounds<Pixels>>>>,
  title_bar: chrome::Part<chrome::TitleState>,
  tree_pane: chrome::Part<chrome::TreeState>,
  dock: chrome::Part<chrome::DockState>,
  /// Title bars, page lists and pen docks built so far (automation stats).
  chrome_built: u64,
  page_switch: Option<Instant>,
  last_switch_ms: Option<f64>,
  window_ms: Option<f64>,
  first_page_ms: Option<f64>,
  bench: Option<Bench>,
  /// Open PDFs of the notebook and the threads rendering their tiles.
  pdf_tiles: PdfTiles,
  /// `None`: the hand (left drag pans).
  tool: Option<Tool>,
  tool_keys: ToolKeys,
  /// Set by tests in place of the clock.
  #[cfg(gui_test)]
  key_time: Option<u32>,
  tooltips: hints::Tooltips,
  /// A left-button gesture is going to the editor.
  inking: bool,
  text: TextPointer,
  /// Shift is held: a pen or finger says nothing of it.
  shift: bool,
  /// Focus the viewer on the next render (e.g. after a touch tap opens a text box).
  focus_canvas: bool,
  /// The selection is being dragged: its strokes are lifted on the canvas.
  dragging: bool,
  /// Show the page at 100 % from its origin when the prepared page arrives (page switch, not an edit).
  reset_view: bool,
  /// Stroke changes shown while a page is being prepared, replayed onto it.
  since_prepare: Vec<StrokeEvent>,
  /// Blocks changed meanwhile: that page has them as they were.
  changed_since: Vec<BlockId>,
  /// The pen hovers with its side button or eraser end active.
  pen_erases: bool,
  tick_scheduled: bool,
  /// A held pointer may send nothing: see [`Viewer::schedule_hold`].
  rest: RestTimer,
  hold_scheduled: bool,
  /// Bumped when a notebook is opened and when it is closed; its folder watch stops, and jobs it started change nothing.
  watch: u64,
  /// The view as last drawn and since when, to free what was loaded for scrolling once it rests ([`TRIM_AFTER`]).
  still: Option<(View, Instant)>,
  trim_scheduled: bool,
  /// [`Viewer::work_in_pauses`] goes on by itself.
  hits_scheduled: bool,
  /// When the last frame was painted, and whether the strokes had their step after it.
  painted: Instant,
  hits_after_paint: bool,
  /// Steps so far, for tests.
  hits_steps: u64,
  /// Sync status of the open notebook folder; `None` for a OneNote import.
  sync: Option<SyncStatus>,
  sync_label: chrome::SyncButton,
  writes: oxnote_store::WriteTracker<Text>,
  pending_timer: Option<gpui::Task<()>>,
  sync_open: bool,
  seen_conflicts: oxnote_store::SeenConflicts,
  presented: oxnote_store::SeenConflicts,
  glyphs: glyph::Glyphs,
  card: card::CardState,
  touch_button: Rc<RefCell<Option<Bounds<Pixels>>>>,
  /// Generation of the last prepared page the worker returned.
  prepared: u64,
  /// Jobs reading PDF text lines on the background executor.
  pdf_jobs: usize,
  /// Decodes images the canvas asks for, with its thumbnail cache.
  image_worker: ImageWorker,
  /// Images to decode; those whose bytes are missing count as worked on until they are looked for again.
  image_queue: WorkQueue<ImageKey, ImageRequest>,
  /// Image decode jobs on the background executor, at most [`IMAGE_JOBS`].
  image_jobs: usize,
  /// Decode jobs started so far (automation stats).
  image_decodes: u64,
  /// Neighbour pages being read from the snapshot cache on the background executor.
  prefetch_jobs: usize,
  /// The last editor command, for the idle snapshot write.
  last_edit: Instant,
  /// Pauses the idle snapshot write after it failed.
  flush_backoff: FlushBackoff,
  /// The view of the last paint, for automation pointers and screenshots.
  last_view: Option<View>,
  /// Repeatable keyboard commands coalesced between frames (undo, redo, delete, text keys, zoom keys).
  commands: CommandQueue,
  /// The last frame's budget left some of them for the next one.
  commands_left: bool,
  automation: Option<automation::Automation>,
}

/// What is held with a key. On Windows AltGr is Ctrl and Alt, and GPUI says whether they make another character.
fn mods_of(e: &KeyDownEvent) -> u8 {
  let m = &e.keystroke.modifiers;
  let types = e.prefer_character_input && (m.control || m.alt);
  shortcuts::mods(m.control, m.platform, m.alt, m.shift, types)
}

/// What the current input event came from: Windows `GetMessageExtraInfo` (or test override), else GPUI's
/// touch modality when the platform backend reports `PlatformInput::Touch`.
pub(super) fn pointed_by(window: &Window) -> oxnote_ui::hint::By {
  match crate::pen::pointed_by() {
    oxnote_ui::hint::By::Mouse if window.last_input_was_touch() => oxnote_ui::hint::By::Finger,
    other => other,
  }
}

/// What the table of shortcuts has for a key at `place`.
fn choice_index(key: &str, at: usize, n: usize) -> Option<usize> {
  match key {
    "down" | "right" => Some((at + 1) % n),
    "up" | "left" => Some((at + n - 1) % n),
    "home" => Some(0),
    "end" => Some(n - 1),
    _ => None,
  }
}

fn action_of(e: &KeyDownEvent, place: KeyPlace) -> Option<Action> {
  shortcuts::find(place, mods_of(e), Key::named(&e.keystroke.key)?, true)
}

/// The tool whose key this is, whatever is held with it by now.
fn tool_of(k: &gpui::Keystroke) -> Option<Tool> {
  shortcuts::find(KeyPlace::Page, 0, Key::named(&k.key)?, true)?.tool()
}

/// Router pointer id and button of a mouse button: left, middle and right are ids 1, 2 and 3 above a base far from
/// `WM_POINTER` ids, which share the router on Windows.
fn mouse_pointer(button: MouseButton) -> Option<(u32, Button)> {
  const BASE: u32 = 0xb000_0000;
  match button {
    MouseButton::Left => Some((BASE + 1, Button::Primary)),
    MouseButton::Middle => Some((BASE + 2, Button::Middle)),
    MouseButton::Right => Some((BASE + 3, Button::Secondary)),
    _ => None,
  }
}

/// Physical pixels per point at zoom 1.
fn points_scale(window: &Window) -> f32 {
  window.scale_factor() * oxnote_canvas::PX_PER_PT
}

type TextHits<'a> = dyn FnMut(BlockId, oxnote_core::Point) -> Option<oxnote_core::TextHit> + 'a;

/// What an error of the editor means for what the user just did.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Failed {
  /// Edits are paused. What was made waits in the editor.
  Paused,
  /// Something was not stored.
  Unstored,
  /// It did not work, and nothing is lost by that.
  Failure,
  /// It cannot be done here.
  Notice,
}

/// Every error by name: a new one has to be decided here.
fn failed(e: &EditorError) -> Failed {
  use EditorError::*;
  match e {
    Store(e) if e.is_pause() => Failed::Paused,
    // the page or block of the edit was deleted on another device
    Store(_) | Key(_) | NoPage | NoSuchBlock(_) | NotStored => Failed::Unstored,
    Pdf(_) | NoSuchPage(_) | NoSuchDocument(_) | MissingAsset(_) | StalePlan => Failed::Failure,
    ReadOnly | NoText | NoSuchEntry(_) | EmptyName | CannotIndent | CannotOutdent | TooDeep | Changed => Failed::Notice,
  }
}

type Failure<'a> = &'a dyn Fn(Lang, &str) -> String;

/// Why the same write may go through later: without the file, which every try can change.
fn cause(lang: Lang, e: &EditorError) -> String {
  match e {
    EditorError::Store(StoreError::Io { source, .. }) => source.to_string(),
    e => format::editor_error(lang, e),
  }
}

/// What closes the notebook, to go on with it once the user gives up what is not saved.
#[derive(Clone)]
enum Closing {
  Window,
  Open(PathBuf),
}

use crate::consent::{GiveUpHost, Made, decide_give_up};

/// Where an edit was asked for that has to wait, for a dialog or a file: it must not land anywhere else.
#[derive(Clone, Copy, PartialEq)]
struct Place {
  watch: u64,
  page: Option<PageId>,
}

fn read_input(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
  #[cfg(gui_test)]
  {
    let waiting = path.with_extension("waiting");
    let start = std::time::Instant::now();
    while waiting.exists() && start.elapsed().as_secs() < 15 {
      std::thread::sleep(std::time::Duration::from_millis(10));
    }
  }
  std::fs::read(path)
}

fn file_name(path: &std::path::Path) -> String {
  path
    .file_name()
    .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// The first ones by name.
fn file_names(lang: Lang, paths: &[PathBuf]) -> String {
  let mut names: Vec<_> = paths.iter().take(3).map(|p| file_name(p)).collect();
  if let more @ 1.. = paths.len() - names.len() {
    names.push(msg::more_count(lang, more as u64));
  }
  names.join(", ")
}

/// The page with the most ink points, from the page summaries (no page is read).
fn largest_page(index: &NotebookIndex) -> Option<PageId> {
  tree::pages(index)
    .into_iter()
    .max_by_key(|id| tree::page(index, *id).map_or(0, |p| p.ink_points))
}

impl Viewer {
  /// Loads or imports `path` on a background thread; the window stays responsive meanwhile.
  fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
    // already on its way: a second load would find the first one's writer lock and open read-only
    if self.loading.is_loading(&path) {
      return;
    }
    // the same notebook again: this window lets go of it first, or the new copy would wait for it forever
    if self
      .doc
      .as_ref()
      .and_then(|d| d.claim.as_ref())
      .is_some_and(|c| c.is(&path))
    {
      if !self.close_for_open(path.clone(), cx) {
        return;
      }
      self.selected = None;
    }
    self.loading_line = msg::loading_path(self.lang, &path.to_string_lossy()).into();
    let id = self.loading.start(path.clone());
    let claims = self.claims.clone();
    let t = Instant::now();
    cx.spawn(async move |this, cx| {
      let claim = match is_store(&path) {
        true => Some(claims.claim(&path).await),
        false => None,
      };
      if !matches!(this.update(cx, |this, _| this.loading.is_current(id)), Ok(true)) {
        return;
      }
      let from = path.clone();
      let result = cx.background_executor().spawn(async move { load(&from) }).await;
      let _ = this.update(cx, |this, cx| {
        // a later open replaced this one: dropped, and it answers no automation request
        if this.loading.finish(id) && (result.is_err() || this.close_for_open(path, cx)) {
          this.loaded(result, claim, t.elapsed(), cx);
        } else {
          // the writer lock goes before the claim on it
          drop(result);
          drop(claim);
        }
        cx.notify();
      });
    })
    .detach();
  }

  fn loaded(
    &mut self,
    result: Result<(Loaded, NotebookEditor), crate::load::LoadError>,
    claim: Option<Claim>,
    took: Duration,
    cx: &mut Context<Self>,
  ) {
    let (loaded, mut editor) = match result {
      Ok(opened) => opened,
      Err(e) => {
        let why = e.message(Lang::En);
        eprintln!("{why}");
        self.fail(Text::new(|l| e.message(l)));
        if let Some(a) = &mut self.automation {
          a.opened(crate::automation::protocol::Response::err(why));
        }
        return;
      }
    };
    self.settings.apply(&mut editor);
    // the toolbar keeps its tool, the new editor starts with the pen
    if let Some(tool) = self.tool
      && let Err(e) = editor.set_tool(tool)
    {
      eprintln!("{e}");
    }
    let index = editor.index();
    let pages = tree::pages(&index);
    self.notices = Messages::new(self.lang);
    self.failures.clear();
    self.refresh_error = None;
    self.refused = false;
    self.opened = Some((pages.len(), loaded.warnings.len(), took.as_millis() as u64));
    self.update_summary(editor.store().is_some_and(|s| s.is_read_only()));
    for w in &loaded.warnings {
      eprintln!("warning: {w}");
    }
    let first = if self.largest {
      largest_page(&index)
    } else {
      pages.first().copied()
    };
    if self.bench_requested
      && let Some(largest) = first
      && let Some(other) = pages.iter().find(|r| **r != largest).copied()
    {
      self.bench = Some(Bench {
        largest,
        other,
        switches: 0,
        frames: 0,
        switch_ms: Samples::default(),
        prepare_ms: Samples::default(),
        render_ms: Samples::default(),
        interval_ms: Samples::default(),
        last_frame: None,
      });
    }
    self.title = Some(crate::window_title(Some(&index.name)));
    self.commands.clear();
    self.seen_conflicts = editor
      .store()
      .map(|s| oxnote_store::local::load_seen_conflicts(s.notebook_id()))
      .unwrap_or_default();
    self.card.close();
    self.presented = Default::default();
    self.glyphs.cancel_for_stroke();
    self.doc = Some(Doc {
      tree: Tree::new(&index),
      page_title: String::new(),
      title: SharedString::default(),
      index,
      assets: Arc::from(loaded.assets),
      editor,
      claim,
      saving: None,
      save_again: false,
    });
    self.writes.open(false);
    self.pending_timer = None;
    self.update_sync();
    self.glyphs.cancel_for_stroke();
    self.watch_folder(cx);
    self.deliver_pdf_tiles(cx);
    self.select(first, cx);
    if let Some(a) = &mut self.automation {
      a.opened(crate::automation::protocol::Response::ok_with(
        serde_json::json!({"pages": pages.len(), "warnings": loaded.warnings.len()}),
      ));
    }
  }

  /// Shows `page` once it is prepared; the current page stays visible until then.
  fn select(&mut self, page: Option<PageId>, cx: &mut Context<Self>) {
    // the stroke in progress is stored with all of it
    self.drain_pen(cx);
    self.flush_commands(None, None, cx);
    if !trace::on() {
      self.trace_note = None;
    }
    self.pen_state().forget_stroke();
    self.cancel_text();
    self.inking = false;
    if let (Some(doc), Some(id)) = (&mut self.doc, page) {
      match doc.editor.open_page(id) {
        // it asks for what is done below
        Ok(()) => {
          if doc.editor.take_delta().title_changed {
            doc.index = doc.editor.index();
            doc.tree.rebuild(&doc.index);
          }
        }
        Err(e) => {
          let stays = doc.editor.page_id().is_some();
          self.edit_failed(&e, Some(&msg::page_not_opened));
          // what could not be saved stays in sight, on its page
          if stays {
            self.apply_delta(cx);
            return;
          }
        }
      }
    }
    self.selected = page;
    if let Some(doc) = &mut self.doc {
      doc.title_for(self.lang, page);
    }
    self.reset_view = true;
    self.nav.stop();
    self.since_prepare.clear();
    self.changed_since.clear();
    if std::mem::take(&mut self.dragging) {
      self
        .host
        .with_canvas(&mut |device, queue, canvas| canvas.unlift(device, queue, true));
    }
    self.flush_snapshot(cx);
    self.generation += 1;
    self.wanted.store(self.generation, Ordering::Relaxed);
    self.drop_for_pause();
    self.ready = None;
    self.page_switch = Some(Instant::now());
    // the next paint sends the request (the preparer needs the window for the GPU setup)
    cx.notify();
  }

  /// Sends the selected page to the worker if it has not been requested yet.
  /// Without a window only once there is a preparer.
  fn request_prepare(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
    if self.requested == self.generation {
      return;
    }
    let Some(doc) = &self.doc else { return };
    let Some(snapshot) = doc.editor.page_snapshot() else {
      // Keep the displayed page while its log is away. Its return triggers a fresh reload.
      self.requested = self.generation;
      self.prepared = self.generation;
      self.for_pause = ForPause::No;
      return;
    };
    // the page as edited, with only what preparing it reads from the notebook
    let meta = doc.editor.meta();
    let resources = PageResources {
      assets: meta.assets.clone(),
      documents: meta.documents.clone(),
    };
    let assets = doc.assets.clone();
    let preparer = match (&self.preparer, window) {
      (Some(p), _) => p.clone(),
      (None, Some(window)) => self
        .preparer
        .insert(Arc::new(Mutex::new(self.host.preparer(window))))
        .clone(),
      (None, None) => return,
    };
    self.requested = self.generation;
    self.since_prepare.clear();
    self.changed_since.clear();
    let (generation, wanted) = (self.generation, self.wanted.clone());
    let job = cx.background_executor().spawn(async move {
      if wanted.load(Ordering::Relaxed) != generation {
        return None;
      }
      // Materialize and drop the `Arc<BlockState>` snapshot before waiting on the preparer lock so UI-thread edits
      // rarely share a reference with the worker.
      let t = Instant::now();
      let page = snapshot.into_page();
      let mut preparer = preparer.lock().unwrap_or_else(|e| e.into_inner());
      // the user may have moved on while this waited for the preparer
      if wanted.load(Ordering::Relaxed) != generation {
        return None;
      }
      let prepared = preparer.prepare(&page, &resources, assets.as_ref());
      Some((prepared, t.elapsed()))
    });
    cx.spawn(async move |this, cx| {
      let result = job.await;
      let _ = this.update(cx, |this, cx| {
        this.prepared = this.prepared.max(generation);
        if this.generation == generation
          && let Some(ready) = result
        {
          this.ready = Some(ready);
          this.page_arrived(cx);
          match this.for_pause {
            ForPause::No => cx.notify(),
            _ => this.work_in_pauses(cx),
          }
        }
      });
    })
    .detach();
  }

  fn prompt_open(&mut self, directories: bool, cx: &mut Context<Self>) {
    if self.asks(if directories { "open-folder" } else { "open-file" }) {
      return;
    }
    let paths = cx.prompt_for_paths(PathPromptOptions {
      files: !directories,
      directories,
      multiple: false,
      prompt: None,
    });
    cx.spawn(async move |this, cx| {
      let Ok(Ok(Some(mut paths))) = paths.await else { return };
      let Some(path) = paths.pop() else { return };
      let _ = this.update(cx, |this, cx| {
        this.largest = false;
        this.open(path, cx);
        cx.notify();
      });
    })
    .detach();
  }

  /// Whether a test catches what the system is asked for here: the last thing before the system, behind the app's own
  /// conditions.
  #[cfg(gui_test)]
  fn asks(&mut self, what: &'static str) -> bool {
    self.asked.as_mut().map(|asked| asked.push(what)).is_some()
  }

  #[cfg(not(gui_test))]
  const fn asks(&self, _: &'static str) -> bool {
    false
  }

  fn to_canvas(&self, p: gpui::Point<Pixels>, window: &Window) -> (f32, f32) {
    let s = window.scale_factor();
    (
      (f32::from(p.x) - f32::from(self.canvas_bounds.origin.x)) * s,
      (f32::from(p.y) - f32::from(self.canvas_bounds.origin.y)) * s,
    )
  }

  fn fit_width(&mut self, window: &Window) {
    self.set_view_size(self.canvas_bounds, window);
    self.nav.stop();
    crate::view::fit_width(&mut self.view, self.page_bounds);
    oxnote_canvas::nav::clamp(&mut self.view, self.page_bounds);
    self.redraw = true;
  }

  fn set_view_size(&mut self, bounds: Bounds<Pixels>, window: &Window) {
    let scale = window.scale_factor();
    self.view.size_px = (
      (f32::from(bounds.size.width) * scale).round().max(1.0) as u32,
      (f32::from(bounds.size.height) * scale).round().max(1.0) as u32,
    );
    self.view.scale = points_scale(window);
  }

  /// The clock of navigation animations, in ms.
  fn nav_ms(&self) -> f64 {
    self.started.elapsed().as_secs_f64() * 1000.0
  }

  /// The content bounds changed: scrolling is bounded by them from now on.
  fn set_page_bounds(&mut self, bounds: Option<oxnote_core::Rect>) {
    self.page_bounds = bounds;
    self.nav.set_content(bounds);
    if let Some(pen) = self.host.pen_input() {
      pen.set_content(bounds);
    }
  }

  /// Called from the canvas element's paint: steps navigation animations, uploads a new page, then lets the host
  /// show the canvas.
  fn paint_canvas(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
    trace::gpui_paints(trace::Queues {
      image_queue: self.image_queue.waiting(),
      image_jobs: self.image_jobs,
      pdf_jobs: self.pdf_jobs + if trace::on() { self.pdf_tiles.pending() } else { 0 },
    });
    self.canvas_bounds = bounds;
    self.set_view_size(bounds, window);
    let touchpad = self.host.step_touchpad();
    self.gestures.host(touchpad, Instant::now());
    if touchpad {
      window.request_animation_frame();
    }
    // a pen or finger that touched since the last frame stops the animation before it moves the view again
    self.drain_pen(cx);
    // drain keyboard commands queued since the last frame in one coalesced batch
    let zoom_before_cmds = self.view.zoom;
    self.flush_commands(Some(window), Some(COMMAND_BUDGET), cx);
    if !self.commands.is_empty() || self.view.zoom != zoom_before_cmds {
      window.request_animation_frame();
    }
    let was = self.nav.animating();
    let zoom = self.view.zoom;
    let more = if was {
      // asked before the time is read: the answer may take a moment
      let refresh = crate::refresh::last();
      if let Some((_, period)) = refresh {
        self.nav.set_frame_ms(period);
      }
      let shown = self.frame_clock.shown_ms(self.nav_ms(), refresh);
      self.nav.step(&mut self.view, shown)
    } else {
      false
    };
    if was {
      // the last step moved the view too
      self.redraw = true;
    }
    // one more frame after the last step shows its zoom in the toolbar and badge, rendered before this paint
    if more || self.view.zoom != zoom {
      window.request_animation_frame();
    }
    let t0 = Instant::now();
    if let Some(title) = self.title.take() {
      window.set_window_title(&title);
    }
    self
      .window_ms
      .get_or_insert_with(|| self.started.elapsed().as_secs_f64() * 1000.0);
    let mut prepare = None;
    let show = match self.for_pause {
      ForPause::No => true,
      ForPause::Waits => false,
      ForPause::Due => self.undisturbed(),
    };
    if self.for_pause == ForPause::Due {
      self.for_pause = ForPause::Waits;
    }
    if let Some((page, took)) = self.ready.take_if(|_| show) {
      self.for_pause = ForPause::No;
      if std::mem::take(&mut self.blank) {
        // this frame was built with the notice that a page is coming
        window.request_animation_frame();
      }
      self.still = None;
      let mut page_bounds = self.host.set_prepared(window, page);
      if self.doc.as_ref().is_some_and(|d| d.editor.title_open()) {
        self.update_header();
      }
      prepare = Some(took);
      self.redraw = true;
      // before the next page is asked for: that starts these anew
      let events = std::mem::take(&mut self.since_prepare);
      let changed = std::mem::take(&mut self.changed_since);
      let mut wet = self
        .doc
        .as_mut()
        .map(|d| wet_strokes(&mut d.editor))
        .unwrap_or_default();
      let caret = self.doc.as_ref().and_then(|d| d.editor.text_caret());
      let own = wet.len();
      let mut rects = None;
      let mut again = replay(&events, self.doc.as_mut().map(|d| &mut d.editor), &mut *self.host);
      self.host.with_canvas(&mut |device, queue, canvas| {
        wet.extend(text_marks(caret.as_ref(), canvas, &self.view));
        canvas.set_wet(device, queue, &wet);
        rects = canvas.block_rects().cloned();
        page_bounds = canvas.page_bounds();
      });
      if let (Some(doc), Some(rects)) = (&mut self.doc, rects) {
        doc.editor.set_block_bounds(rects);
      }
      if !changed.is_empty() {
        again |= self.lay_out(&changed);
        self.host.with_canvas(&mut |device, queue, canvas| {
          wet.truncate(own);
          wet.extend(text_marks(caret.as_ref(), canvas, &self.view));
          canvas.set_wet(device, queue, &wet);
          page_bounds = canvas.page_bounds();
        });
      }
      if again {
        self.prepare_again();
      }
      self.set_page_bounds(page_bounds);
      if std::mem::take(&mut self.reset_view) {
        self.nav.stop();
        self.view.show_start(self.page_bounds);
      }
      self.prefetch_neighbours(cx);
    }
    self.request_prepare(Some(window), cx);
    let view = self.view;
    self.last_view = Some(view);
    // a glide or fling loads ahead in its direction; other motion is read from the frames by the canvas
    let velocity = self.nav.velocity_pt_per_s(&view);
    self.host.with_canvas(&mut |_, _, canvas| canvas.begin_frame(velocity));
    self.sync_pen();
    let overlays = std::mem::take(&mut self.overlays);
    let redraw = std::mem::take(&mut self.redraw);
    if redraw {
      self.mark_more_text();
    }
    let rendered = self.host.paint(window, bounds, &view, &overlays, redraw);
    self.host.hover().begins(None);
    if self.host.owes_frame() {
      self.redraw = true;
      window.request_animation_frame();
    }
    self.shown_overlays = overlays;
    if let Some(took) = rendered {
      self.frame_drawn(took);
    }
    self.after_paint(rendered.is_some(), window, cx);
    if let Some(took) = prepare
      && let Some(start) = self.page_switch.take()
    {
      // only measurements wait for the GPU
      if self.bench.is_some() || self.automation.is_some() {
        self.host.wait_gpu();
      }
      let ms = start.elapsed().as_secs_f64() * 1000.0;
      self.last_switch_ms = Some(ms);
      self
        .first_page_ms
        .get_or_insert_with(|| self.started.elapsed().as_secs_f64() * 1000.0);
      if let Some(b) = &mut self.bench {
        if b.switches > 0 && self.selected == Some(b.largest) {
          b.switch_ms.push(ms);
          b.prepare_ms.push(took.as_secs_f64() * 1000.0);
        }
        if b.switches < BENCH_SWITCHES * 2 {
          b.switches += 1;
          let next = if b.switches % 2 == 1 { b.other } else { b.largest };
          self.select(Some(next), cx);
          // a notify during paint does not schedule a frame; the next paint sends the prepare request
          window.request_animation_frame();
          return;
        }
      }
    }
    if self.bench.as_ref().is_some_and(|b| b.switches >= BENCH_SWITCHES * 2) && self.page_switch.is_none() {
      self.bench_step(t0, rendered, window, cx);
    }
  }

  /// Hands what the last frame misses to the PDF tile workers and the image decoder, in place of what still waited
  /// there, and keeps frames coming while tiles and images upload.
  fn after_paint(&mut self, drawn: bool, window: &mut Window, cx: &mut Context<Self>) {
    let (mut missing, mut loading, mut waiting, mut uploaded) = (None, false, 0, 0);
    self.host.with_canvas(&mut |device, queue, canvas| {
      if !self.pdf_tiles.has_stager() {
        self.pdf_tiles.set_stager(canvas.tile_stager(device, queue));
      }
      missing = canvas.take_missing();
      loading = canvas.is_loading();
      waiting = canvas.pdf_upload_bytes_waiting();
      let stats = canvas.frame_stats();
      uploaded = stats.pdf_upload_bytes + stats.image_upload_bytes;
    });
    // else these are still the numbers of the frame before
    if drawn && let Some(a) = &mut self.automation {
      a.uploaded(uploaded);
    }
    // nothing loads in frames that are not drawn
    if loading && !self.host.covered() {
      self.redraw = true;
      window.request_animation_frame();
    }
    if let (Some(doc), Some((tiles, images))) = (&self.doc, missing) {
      let state = &doc.editor.meta().assets;
      let hash = |asset| state.get(&asset).map(|a| a.hash);
      self.pdf_tiles.replace(tiles, hash, &doc.assets, waiting);
      self.image_queue.replace(images.into_iter().map(|r| (r.key, r)));
      self.decode_images(cx);
    }
    self.read_pdf_lines(cx);
    self.painted = Instant::now();
    self.hits_after_paint = true;
    self.work_in_pauses(cx);
    self.trim_when_still(cx);
  }

  /// Frees the PDF tiles loaded for scrolling once the view has not moved for [`TRIM_AFTER`].
  fn trim_when_still(&mut self, cx: &mut Context<Self>) {
    if self.still.is_some_and(|(view, _)| view == self.view) {
      return;
    }
    self.still = Some((self.view, Instant::now()));
    if std::mem::replace(&mut self.trim_scheduled, true) {
      return;
    }
    cx.spawn(async move |this, cx| {
      let mut wait = TRIM_AFTER;
      while !wait.is_zero() {
        cx.background_executor().timer(wait).await;
        let left = this.update(cx, |this, _| {
          let since = this.still.map_or(TRIM_AFTER, |(_, at)| at.elapsed());
          let left = TRIM_AFTER.saturating_sub(since);
          if left.is_zero() {
            this.trim_scheduled = false;
            this.host.with_canvas(&mut |_, _, canvas| canvas.rest());
          }
          left
        });
        wait = left.unwrap_or_default();
      }
    })
    .detach();
  }

  /// Passes finished tiles to the canvas until another notebook opens.
  fn deliver_pdf_tiles(&mut self, cx: &mut Context<Self>) {
    let watch = self.watch;
    let results = self.pdf_tiles.results();
    cx.spawn(async move |this, cx| {
      while let Some(tiles) = results.next().await {
        let keep = this.update(cx, |this, cx| {
          if this.watch != watch {
            return false;
          }
          this.show_pdf_tiles(tiles, cx);
          true
        });
        if !matches!(keep, Ok(true)) {
          return;
        }
      }
    })
    .detach();
  }

  fn show_pdf_tiles(&mut self, mut tiles: Vec<(PdfTileKey, Tile)>, cx: &mut Context<Self>) {
    let mut waiting = Vec::new();
    for (key, tile) in &tiles {
      match tile {
        Tile::Unavailable => waiting.push(*key),
        _ => self.pdf_tiles.delivered(key),
      }
    }
    let mut prepare = false;
    self.host.with_canvas(&mut |_, _, canvas| {
      for (key, tile) in tiles.drain(..) {
        match tile {
          Tile::Staged(t) => canvas.set_staged_pdf_tile(key, t),
          Tile::Rendered(b) => canvas.set_pdf_tile(key, (b.width, b.height), b.rgba),
          Tile::Unavailable => canvas.pdf_tile_unavailable(key),
          Tile::Failed => canvas.pdf_tile_failed(key),
        }
      }
      prepare = canvas.take_prepare_request();
    });
    if prepare {
      // the PDF cannot be shown: its pages get their preview images back
      self.prepare_again();
    }
    self.redraw = true;
    cx.notify();
    if !waiting.is_empty() {
      // look again once the sync client had time to deliver the file
      let watch = self.watch;
      cx.spawn(async move |this, cx| {
        cx.background_executor().timer(Duration::from_secs(2)).await;
        let _ = this.update(cx, |this, cx| {
          if this.watch != watch {
            return;
          }
          for key in &waiting {
            this.pdf_tiles.delivered(key);
          }
          this.redraw = true;
          cx.notify();
        });
      })
      .detach();
    }
  }

  /// Reads the text lines a highlighter needs on the PDF pages in view, on the background executor.
  fn read_pdf_lines(&mut self, cx: &mut Context<Self>) {
    let visible = self.view.visible();
    let Some(doc) = &mut self.doc else { return };
    let wanted = doc.editor.pdf_lines_wanted(visible).unwrap_or_default();
    if wanted.is_empty() {
      return;
    }
    let state = &doc.editor.meta().assets;
    let wanted: Vec<_> = (wanted.into_iter())
      .map(|(asset, index)| (asset, index, state.get(&asset).map(|a| a.hash)))
      .collect();
    let (assets, files) = (doc.assets.clone(), self.pdf_tiles.files());
    let job = cx.background_executor().spawn(async move {
      let lines = |(asset, index, hash): (_, _, Option<_>)| {
        let lines = files.lines(asset, index, hash.as_ref(), assets.as_ref());
        (asset, index, lines)
      };
      wanted.into_iter().map(lines).collect::<Vec<_>>()
    });
    self.pdf_jobs += 1;
    cx.spawn(async move |this, cx| {
      let read = job.await;
      let _ = this.update(cx, |this, _| {
        this.pdf_jobs -= 1;
        let Some(doc) = &mut this.doc else { return };
        for (asset, index, lines) in read {
          match lines {
            Some(lines) => doc.editor.set_pdf_lines(asset, index, lines),
            None => doc.editor.pdf_lines_later(asset, index),
          }
        }
      });
    })
    .detach();
  }

  /// Starts decode jobs for queued image requests, up to [`IMAGE_JOBS`] at a time; each delivers its image to the
  /// canvas and starts the next.
  fn decode_images(&mut self, cx: &mut Context<Self>) {
    let Some(doc) = &self.doc else { return };
    let watch = self.watch;
    let mut waiting = 0;
    self
      .host
      .with_canvas(&mut |_, _, canvas| waiting = canvas.image_uploads_waiting());
    // decoded images wait in memory for their upload: no more than a second round of jobs
    while self.image_jobs < IMAGE_JOBS
      && self.image_jobs + waiting < 2 * IMAGE_JOBS
      && let Some((_, request)) = self.image_queue.pop()
    {
      let (assets, worker) = (doc.assets.clone(), self.image_worker.clone());
      let job = cx
        .background_executor()
        .spawn(async move { worker.decode(&request, assets.as_ref()) });
      self.image_jobs += 1;
      self.image_decodes += 1;
      cx.spawn(async move |this, cx| {
        let mut image = Some(job.await);
        let waiting = matches!(image, Some(Image::Unavailable));
        let _ = this.update(cx, |this, cx| {
          this.image_jobs -= 1;
          this.decode_images(cx);
          if waiting || this.watch != watch {
            return;
          }
          this.image_queue.done(&request.key);
          this.host.with_canvas(&mut |_, _, canvas| match image.take() {
            Some(Image::Decoded(d)) => canvas.set_image(request.key, d),
            Some(Image::Failed) => canvas.image_failed(request.key),
            Some(Image::Unavailable) | None => {}
          });
          this.redraw = true;
          cx.notify();
        });
        if waiting {
          // Keep the request pending through intervening paints while the sync client delivers the file.
          cx.background_executor().timer(Duration::from_secs(2)).await;
          let _ = this.update(cx, |this, cx| {
            if this.watch != watch {
              return;
            }
            this.image_queue.done(&request.key);
            this.redraw = true;
            cx.notify();
          });
        }
      })
      .detach();
    }
  }

  // ---- editing

  fn now_ms(&self) -> i64 {
    self.clock.now_ms()
  }

  fn sample(&self, p: gpui::Point<Pixels>, window: &Window) -> Sample {
    let (x, y) = self.to_canvas(p, window);
    let at = self.view.to_page(oxnote_core::Point::new(x, y));
    let t = self.started.elapsed().as_millis() as u32;
    Sample::new(at.x, at.y, t)
  }

  /// Takes the place of the last one, but not of one that waits for its turn.
  fn feedback(&mut self, message: Text) {
    if let Some(seen) = &self.around.notice {
      self.notices.remove(&seen.text);
    }
    self.notices.push(message);
  }

  fn fail(&mut self, message: Text) {
    let gone = self.failures.push(message);
    // pushed out, not dismissed: the next look tells it again
    if gone.is_some() && gone.as_deref() == self.refresh_error.as_ref().map(|e| e.get(self.lang)).as_deref() {
      self.refresh_error = None;
    }
  }

  /// Something the user made was not stored: told until it is dismissed.
  fn lose(&mut self, message: Text) {
    self.losses += 1;
    self.failures.push_lost(message);
  }

  /// Tells `e`, the end of any call into the editor. `undone`: what a command did not do, `None` for a gesture, typing
  /// and what stores them, which the editor keeps if it can and stores later.
  fn edit_failed(&mut self, e: &EditorError, undone: Option<Failure<'_>>) {
    let failed = failed(e);
    let kept = undone.is_none() && self.doc.as_ref().is_some_and(|d| d.editor.has_pending_input());
    match (failed, undone) {
      (Failed::Notice, _) => self.feedback(Text::new(|l| format::editor_error(l, e))),
      (Failed::Failure, None) => self.fail(Text::new(|l| format::editor_error(l, e))),
      (Failed::Failure, Some(undone)) => self.fail(Text::new(|l| undone(l, &format::editor_error(l, e)))),
      (_, Some(undone)) => self.lose(Text::new(|l| undone(l, &cause(l, e)))),
      (Failed::Unstored, None) if kept => self.wait_for(Text::new(|l| cause(l, e))),
      (Failed::Unstored, None) => {
        self.lose(Text::new(|l| msg::last_change(l, &format::editor_error(l, e))));
      }
      (Failed::Paused, None) => {}
    }
    if failed == Failed::Paused {
      // told once: unsaved text is tried again and again, and the panel may have been closed since
      match self.refused {
        true => self.update_sync(),
        false => self.show_paused(),
      }
    }
  }

  /// Once for each cause: it is tried again and again.
  fn wait_for(&mut self, cause: Text) {
    if self.waiting.as_ref().is_some_and(|(told, _)| told == &cause) {
      return;
    }
    self.waits_no_more();
    let text = Text::new(|l| msg::save_retrying(l, &cause.get(l)));
    self.failures.push_lost(text.clone());
    self.waiting = Some((cause, text));
  }

  fn waits_no_more(&mut self) {
    if let Some((_, text)) = self.waiting.take() {
      self.failures.remove(&text.get(self.lang));
    }
  }

  /// Takes away what was told about unsaved changes once they are saved.
  fn look_what_waits(&mut self) {
    if self.waiting.is_none() && self.close_error.is_none() {
      return;
    }
    let editor = self.doc.as_ref().map(|d| &d.editor);
    let pending = editor.is_some_and(|e| e.has_pending_input());
    // a gesture that only runs keeps nothing from closing
    let unsaved = editor.is_some_and(|e| e.has_waiting() || e.needs_tick()) || !self.reading.is_empty();
    if !pending {
      self.waits_no_more();
    }
    #[cfg(gui_test)]
    let unsaved = unsaved || self.hold_close_error;
    if !unsaved {
      self.close_error = None;
      self.at_stake = None;
    }
  }

  /// The state of the notebook. Messages have their own place and are not repeated here: they would outlive it.
  fn status(&self) -> SharedString {
    if let Some(why) = self.paused.as_ref().filter(|_| self.refused) {
      why.clone()
    } else if self.loading.path().is_some() {
      self.loading_line.clone()
    } else if self.close_error.is_some() {
      SharedString::new_static(msg::kept_open(self.lang))
    } else {
      self.summary.clone()
    }
  }

  /// Lays out what came or went around the canvas, but not while the canvas is touched: it would shrink or move under
  /// the pointer, or something would lie down on what is drawn.
  fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    self.targets.settle(self.pointer_pressed());
    let now = self.around_page(window);
    self.list = layout::kept(now);
    self.around_page = now;
    let plan = layout::plan(now);
    let a = &self.around;
    let changed = (
      a.notice.as_ref(),
      a.failure.as_ref(),
      a.close_error.as_ref(),
      a.trace_note.as_ref(),
      a.sync,
    ) != (
      self.notices.newest(),
      self.failures.newest(),
      self.close_error.as_ref().map(|t| t.at(self.lang)),
      self.trace_note.as_ref().map(|t| t.at(self.lang)),
      self.sync_open,
    );
    if !changed && a.plan == plan {
      return;
    }
    if self.touched() {
      return self.settle_later(window, cx);
    }
    self.around = Around {
      notice: self.notices.newest().cloned(),
      failure: self.failures.newest().cloned(),
      close_error: self.close_error.as_ref().map(|t| t.get(self.lang)),
      trace_note: self.trace_note.as_ref().map(|t| t.get(self.lang)),
      sync: self.sync_open,
      plan,
    };
    self.redraw |= changed;
  }

  /// Runs `command`, which moves or resizes the canvas, once nothing touches the canvas any more.
  fn lay_out_by(
    &mut self,
    window: &mut Window,
    cx: &mut Context<Self>,
    command: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
  ) {
    if !self.touched() && self.layout_commands.is_empty() {
      return command(self, window, cx);
    }
    self.layout_commands.push(Box::new(command));
    self.settle_later(window, cx);
  }

  /// Not every end of a touch draws a frame.
  fn settle_later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    if std::mem::replace(&mut self.settle_scheduled, true) {
      return;
    }
    cx.spawn_in(window, async move |this, cx| {
      loop {
        cx.background_executor().timer(PAUSE_LOOK).await;
        let touched = this.update_in(cx, |this, window, cx| {
          this.settle_scheduled = this.touched();
          if !this.settle_scheduled {
            this.targets.settle(this.pointer_pressed());
            for command in std::mem::take(&mut this.layout_commands) {
              command(this, window, cx);
            }
            cx.notify();
          }
          this.settle_scheduled
        });
        if !matches!(touched, Ok(true)) {
          return;
        }
      }
    })
    .detach();
  }

  fn edit_ended(&mut self, result: EditResult, undone: Option<Failure<'_>>) {
    match result {
      Ok(()) => self.look_what_waits(),
      Err(e) => {
        self.edit_failed(&e, undone);
        self.update_sync();
      }
    }
  }

  /// Enqueues a repeatable keyboard command to run on the next frame, coalesced with any other repeats.
  fn queue_command(&mut self, f: impl FnOnce(&mut CommandQueue), cx: &mut Context<Self>) {
    // a lift from before the key counts first
    self.drain_pen(cx);
    f(&mut self.commands);
    trace::input("key");
    cx.notify();
  }

  fn queue_undo(&mut self, repeat: bool, cx: &mut Context<Self>) {
    self.drain_pen(cx);
    let doc = self.doc.as_ref();
    if doc.is_some_and(|doc| self.commands.push_undo_for(repeat, &doc.editor)) {
      trace::input("key");
      cx.notify();
    }
  }

  fn queue_redo(&mut self, repeat: bool, cx: &mut Context<Self>) {
    self.drain_pen(cx);
    let doc = self.doc.as_ref();
    if doc.is_some_and(|doc| self.commands.push_redo_for(repeat, &doc.editor)) {
      trace::input("key");
      cx.notify();
    }
  }

  /// Drains queued repeatable commands in one coalesced batch, producing at most one canvas update and one redraw.
  /// When `budget` is `None` (before pointer/pen down, page switch, insert, tool change, clipboard or close), drops
  /// held-key repeat backlog first so newer input is never delayed and nothing stays queued.
  fn flush_commands(&mut self, window: Option<&Window>, budget: Option<Duration>, cx: &mut Context<Self>) {
    if self.commands.is_empty() {
      return;
    }
    let started = Instant::now();
    if std::mem::take(&mut self.commands_left) {
      trace::input("key");
    }
    let mut commands = std::mem::take(&mut self.commands);
    let mut host = DesktopCommandHost {
      failure: msg::not_undone,
      viewer: self,
      window,
      cx,
    };
    let res = match budget {
      Some(b) => commands.flush(&mut host, || b.saturating_sub(started.elapsed()).as_micros() as u64),
      None => commands.flush_before_input(&mut host),
    };
    self.commands_left = !commands.is_empty();
    self.commands = commands;
    if res.touched_editor {
      self.apply_delta(cx);
      self.schedule_tick(cx);
      self.schedule_hold(cx);
    } else if res.needs_redraw {
      cx.notify();
    }
  }

  /// Text typed before that cannot be written now does not stop `f`: the editor keeps it.
  fn with_editor<T>(
    &mut self,
    f: impl FnOnce(&mut NotebookEditor) -> Result<T, EditorError>,
  ) -> Option<Result<T, EditorError>> {
    self.with_text_layout(|ed, _| f(ed))
  }

  /// [`Viewer::with_editor`] for what asks the canvas where in a text block a point is.
  fn with_text_layout<T>(
    &mut self,
    f: impl FnOnce(&mut NotebookEditor, &mut TextHits<'_>) -> Result<T, EditorError>,
  ) -> Option<Result<T, EditorError>> {
    let now = self.now_ms();
    let doc = self.doc.as_mut()?;
    self.last_edit = Instant::now();
    doc.editor.set_zoom(self.view.zoom);
    if let Err(e) = doc.editor.tick(now) {
      self.edit_ended(Err(e), None);
    }
    let host = &mut self.host;
    Some(f(&mut self.doc.as_mut()?.editor, &mut |block, p| {
      let mut hit = None;
      host.with_canvas(&mut |_, _, canvas| hit = canvas.text_hit(block, p));
      hit
    }))
  }

  fn run_editor_no_delta(&mut self, f: impl FnOnce(&mut NotebookEditor) -> EditResult) {
    if let Some(result) = self.with_editor(f) {
      self.edit_ended(result, None);
    }
  }

  /// Runs an editor command, then shows what it changed; errors go to the status line.
  fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut NotebookEditor) -> EditResult) {
    self.run_editor_no_delta(f);
    self.edited(cx);
  }

  /// [`Viewer::edit`] for what the editor does not keep if it fails: whether it was done, else says that it is `undone`.
  fn command(
    &mut self,
    cx: &mut Context<Self>,
    undone: impl Fn(Lang, &str) -> String,
    f: impl FnOnce(&mut NotebookEditor) -> EditResult,
  ) -> bool {
    let Some(result) = self.with_editor(f) else {
      return false;
    };
    let done = result.is_ok();
    self.edit_ended(result, Some(&undone));
    self.edited(cx);
    done
  }

  fn edited(&mut self, cx: &mut Context<Self>) {
    self.apply_delta(cx);
    self.schedule_tick(cx);
    self.schedule_hold(cx);
    // the end of a stroke may change nothing on screen, so no paint goes on with it
    self.work_in_pauses(cx);
  }

  /// [`Viewer::edit`] for a command that writes: refused before it starts while edits are paused.
  fn write(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut NotebookEditor) -> EditResult) {
    if !self.refuse_paused(cx) {
      self.edit(cx, f);
    }
  }

  /// True (and says why) while the store has paused edits: an edit started now could not be saved, so a
  /// stroke would vanish at pointer-up. Asks the store, not the cached status, which polls only every 2 s. Also true
  /// while the canvas is blank, which shows by itself.
  fn refuse_paused(&mut self, cx: &mut Context<Self>) -> bool {
    if self.blank {
      return true;
    }
    if sync_panel::edit_refusal(self.lang, self.doc.as_ref().and_then(|d| d.editor.store())).is_none() {
      return false;
    }
    self.show_paused();
    // this touch does nothing, so it says why at once
    self.around.sync = true;
    self.around_page.panel = true;
    self.around.plan = layout::plan(self.around_page);
    cx.notify();
    true
  }

  /// The header has little room for the status line, so paused edits also open the sync panel, which says why.
  fn show_paused(&mut self) {
    self.refused = true;
    let opening = !self.sync_open;
    self.sync_open = true;
    self.dismiss_settings();
    self.redraw = true;
    self.update_sync();
    if opening {
      self.present_losses();
    }
  }

  /// A page that only puts strokes at their places is not needed any more: another one with all of them follows.
  fn drop_for_pause(&mut self) {
    if std::mem::take(&mut self.for_pause) != ForPause::No {
      self.ready = None;
    }
  }

  /// Has the page prepared again, in the background.
  fn prepare_again(&mut self) {
    self.drop_for_pause();
    self.generation += 1;
    self.wanted.store(self.generation, Ordering::Relaxed);
  }

  /// Shows blocks as they are now; whether the page has to be prepared again for them.
  fn lay_out(&mut self, changed: &[BlockId]) -> bool {
    let Some(doc) = self.doc.as_mut().filter(|_| !changed.is_empty()) else {
      return false;
    };
    let Some(page) = doc.editor.page_id() else { return false };
    let mut changed = changed.to_vec();
    self
      .host
      .with_canvas(&mut |_, _, canvas| changed.extend(canvas.added_blocks()));
    let blocks = doc.editor.shown_blocks(&changed);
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
    let context = doc.editor.page_context();
    let (mut prepare, mut rects) = (false, Vec::new());
    self.host.with_canvas(&mut |device, queue, canvas| {
      prepare = canvas.update_blocks(device, queue, page, &context, &changes);
      let all = canvas.block_rects();
      rects = blocks
        .iter()
        .map(|(id, _)| (*id, all.and_then(|r| r.get(id)).copied()))
        .collect();
    });
    doc.editor.update_block_bounds(rects);
    prepare
  }

  fn update_header(&mut self) {
    if let Some(doc) = &self.doc
      && let Some(h) = doc.editor.header()
    {
      let context = doc.editor.page_context();
      self.host.with_canvas(&mut |device, queue, canvas| {
        canvas.update_header(device, queue, &context, &h, msg::untitled(self.lang));
      });
    }
  }

  /// Hands the editor's changes to the canvas: strokes and changed blocks directly, the rest by preparing the page
  /// again. A drag lifts the selected strokes at its start and only moves them on the GPU until the drop.
  fn apply_delta(&mut self, cx: &mut Context<Self>) {
    let Some(doc) = &mut self.doc else { return };
    let delta = doc.editor.take_delta();
    let drag = doc.editor.drag_offset();
    let lift = match drag.is_some() && !self.dragging {
      true => Some(doc.editor.selected_strokes().unwrap_or_default()),
      false => None,
    };
    // a drop that replaced every lifted stroke skips restoring the originals; anything else (zero move, read-only,
    // cancel, partial undo, delete) restores them before the delta replays
    let drop = self.dragging && drag.is_none();
    let added_keys: Vec<_> = if drop {
      delta.added_strokes.iter().map(|(b, _, s)| (*b, s.id)).collect()
    } else {
      Vec::new()
    };
    self.dragging = drag.is_some();
    let mut wet = wet_strokes(&mut doc.editor);
    let snapped = doc.editor.snapped().then(|| wet[0].clone());
    let caret = doc.editor.text_caret();
    let mut events: Vec<StrokeEvent> = delta.removed_strokes.iter().map(|k| StrokeEvent::Remove(*k)).collect();
    for (block, origin, stroke) in delta.added_strokes {
      events.push(StrokeEvent::Add(block, origin, stroke));
    }
    let mut page_bounds = None;
    self.host.with_canvas(&mut |device, queue, canvas| {
      if drop {
        let restore = !canvas.lift_covered_by(&added_keys);
        canvas.unlift(device, queue, restore);
      }
    });
    let mut prepare = replay(&events, Some(&mut doc.editor), &mut *self.host) || delta.reload;
    if delta.header || delta.title_changed {
      self.update_header();
    }
    if delta.title_changed {
      self.rebuild_tree(cx);
    }
    if !delta.reload {
      prepare |= self.lay_out(&delta.changed_blocks);
    }
    self.host.with_canvas(&mut |device, queue, canvas| {
      if let Some(strokes) = &lift {
        canvas.lift(device, queue, strokes);
      }
      if let Some(offset) = drag {
        canvas.set_lift_offset(queue, offset);
      }
      wet.extend(text_marks(caret.as_ref(), canvas, &self.view));
      canvas.set_wet(device, queue, &wet);
      page_bounds = Some(canvas.page_bounds());
    });
    if let Some(bounds) = page_bounds {
      self.set_page_bounds(bounds);
    }
    if let (Some(doc), Some(pen)) = (&mut self.doc, self.host.pen_input()) {
      let routed = !self.space && !self.blank;
      pen.sync_after_edit(&mut doc.editor, self.tool, routed, snapped);
    }
    // one that was asked for and is not shown yet
    if self.requested > self.prepared || self.ready.is_some() {
      self.since_prepare.extend(events);
      self.changed_since.extend(delta.changed_blocks);
    }
    if prepare {
      self.prepare_again();
    }
    self.redraw = true;
    cx.notify();
  }

  fn set_tool(&mut self, tool: Option<Tool>, cx: &mut Context<Self>) {
    // a lift that waits belongs to the old tool
    self.drain_pen(cx);
    self.flush_commands(None, None, cx);
    self.cancel_text();
    self.title_cursor = false;
    self.host.hover().title.set(false);
    self.tool = tool;
    match tool {
      Some(t) => self.edit(cx, |e| e.set_tool(t)),
      None => self.edit(cx, |e| e.set_tool(e.pen_tool())),
    }
    // the window procedure may see the pen before the next paint
    self.sync_pen();
    // `edit` does nothing without a notebook; the toolbar still shows the new tool
    cx.notify();
  }

  /// A tool chosen in the toolbar: it stays, also while the key of another one is held.
  fn choose_tool(&mut self, tool: Option<Tool>, cx: &mut Context<Self>) {
    self.tool_keys.chosen();
    self.set_tool(tool, cx);
  }

  /// Whether another tool would end what is being done: it closes a text box and lets go of a dragged selection.
  fn keeps_tool(&self) -> bool {
    let drags = |d: &Doc| d.editor.in_gesture() && d.editor.drag_offset().is_some();
    self.editing_text() || self.doc.as_ref().is_some_and(drags)
  }

  fn tool_key_down(&mut self, tool: Tool, cx: &mut Context<Self>) {
    // what the pen did before the key counts first
    self.drain_pen(cx);
    let (t, keeps) = (self.key_ms(), self.keeps_tool());
    if let Some(tool) = self.tool_keys.press(tool, self.tool, keeps, t) {
      self.set_tool(Some(tool), cx);
    }
  }

  fn tool_key_up(&mut self, tool: Tool, cx: &mut Context<Self>) {
    if !self.tool_keys.holds(tool) {
      return;
    }
    self.drain_pen(cx);
    let (t, keeps) = (self.key_ms(), self.keeps_tool());
    if let Some(back) = self.tool_keys.release(tool, t, keeps) {
      self.set_tool(back, cx);
    }
  }

  /// The tool from before a held key, once nothing keeps the other one any more.
  fn give_tool_back(&mut self, cx: &mut Context<Self>) {
    if self.tool_keys.waits()
      && !self.keeps_tool()
      && let Some(back) = self.tool_keys.freed()
    {
      self.set_tool(back, cx);
    }
  }

  /// When the key that is handled now was pressed or let go.
  fn key_ms(&self) -> u32 {
    #[cfg(gui_test)]
    if let Some(t) = self.key_time {
      return t;
    }
    crate::clock::message_ms().unwrap_or_else(|| self.started.elapsed().as_millis() as u32)
  }

  /// Changes the settings of a writing tool: they hold from the next stroke on, also after a restart.
  fn set_tool_settings(&mut self, tool: InkTool, change: impl FnOnce(&mut ToolSettings), cx: &mut Context<Self>) {
    change(self.settings.tool_mut(tool));
    if let Some(doc) = &mut self.doc {
      self.settings.apply(&mut doc.editor);
    }
    self.sync_pen();
    self.settings_file.save(&self.settings);
    cx.notify();
  }

  /// Remembers what touch does here and whether a pen was seen.
  fn save_touch(&mut self) {
    let Some(pen) = self.host.pen_input() else { return };
    let router = pen.router.borrow();
    self.settings.touch = router.mode();
    self.settings.pen_seen = router.pen_seen();
    self.settings_file.save(&self.settings);
  }

  /// Whether the eraser or the lasso has strokes left to look up slowly.
  fn hits_waiting(&self) -> bool {
    let Some(ed) = self.doc.as_ref().map(|d| &d.editor) else {
      return false;
    };
    let chosen = matches!(self.shown_tool(), Some(Tool::Eraser | Tool::Lasso)) && !ed.is_read_only();
    ed.hits_waiting() || chosen && ed.page_id().is_some() && !ed.has_hit_index()
  }

  /// Whether the strokes may be made ready: not before the page is there and not during a stroke.
  fn hits_wanted(&self) -> bool {
    let shown =
      !self.blank && (self.for_pause != ForPause::No || self.prepared == self.generation && self.ready.is_none());
    shown && !self.inking && self.hits_waiting()
  }

  /// Whether the page is to be prepared for the next pause: strokes are on top that belong between others.
  fn places_waiting(&mut self) -> bool {
    let mut waiting = false;
    self
      .host
      .with_canvas(&mut |_, _, canvas| waiting = canvas.calm_request());
    waiting
  }

  /// Whether a pause has something to do for them: prepare that page, or show it.
  fn places_wanted(&mut self) -> bool {
    if self.blank || self.inking {
      return false;
    }
    match self.for_pause {
      ForPause::Due => false,
      ForPause::Waits => self.ready.is_some(),
      ForPause::No => self.prepared == self.generation && self.ready.is_none() && self.places_waiting(),
    }
  }

  /// Whether a pen, finger or mouse button is down on the canvas, or fingers on a trackpad move it.
  fn touched(&self) -> bool {
    let pressed = self.pen_state().router.borrow().pressed();
    pressed || self.inking || self.drag.is_some() || self.gestures.active(Instant::now())
  }

  /// Whether any pointer is currently pressed anywhere in the window.
  pub(super) fn pointer_pressed(&self) -> bool {
    self.mouse_pressed || self.touched() || self.list_edge.is_some()
  }

  fn see_pointer(&mut self, by: oxnote_ui::hint::By, pressed: bool, cx: &mut Context<Self>) {
    if self.targets.see(by, pressed) {
      cx.notify();
    }
  }

  fn settle_targets(&mut self, cx: &mut Context<Self>) {
    if self.targets.settle(self.pointer_pressed()) {
      cx.notify();
    }
  }

  /// Whether nothing is being done to the page or the view, nor waits for the next paint.
  fn undisturbed(&self) -> bool {
    let moves = self.touched() || self.nav.animating();
    !moves && !self.redraw && self.commands.is_empty() && self.host.hover().rests(HITS_CALM, Instant::now())
  }

  /// Makes the page's strokes quick to look up for the eraser and the lasso, a little at a time: once after a frame,
  /// steadily when none came for a while. Then prepares and shows the page that puts strokes at their places.
  fn work_in_pauses(&mut self, cx: &mut Context<Self>) {
    if self.hits_scheduled || !(self.hits_wanted() || self.places_wanted()) {
      return;
    }
    self.hits_scheduled = true;
    cx.spawn(async move |this, cx| {
      let mut wait = HITS_PAUSE;
      loop {
        cx.background_executor().timer(wait).await;
        let more = this.update(cx, |this, cx| {
          let hits = this.hits_wanted();
          let left = HITS_CALM.saturating_sub(this.painted.elapsed());
          let now = std::mem::take(&mut this.hits_after_paint) || left.is_zero();
          if hits
            && now
            && let Some(doc) = &mut this.doc
          {
            this.hits_steps += 1;
            let (ed, start) = (&mut doc.editor, Instant::now());
            // an error comes up again, and is shown, with the touch that needs them
            let _ = ed
              .start_hits()
              .and_then(|_| ed.go_on_hits(&mut || start.elapsed() >= HITS_STEP));
          }
          if !hits && left.is_zero() && this.places_wanted() && this.undisturbed() {
            this.use_pause(cx);
          }
          this.hits_scheduled = hits || this.places_wanted();
          this
            .hits_scheduled
            .then_some(if hits { HITS_PAUSE } else { PAUSE_LOOK })
        });
        match more {
          Ok(Some(next)) => wait = next,
          _ => return,
        }
      }
    })
    .detach();
  }

  /// Has the page that puts strokes at their places prepared, or shown if it is there.
  fn use_pause(&mut self, cx: &mut Context<Self>) {
    if self.for_pause != ForPause::No {
      self.for_pause = ForPause::Due;
      cx.notify();
      return;
    }
    self.host.with_canvas(&mut |_, _, canvas| {
      canvas.take_calm_request();
    });
    self.prepare_again();
    self.for_pause = ForPause::Waits;
    self.request_prepare(None, cx);
  }

  /// The tool the toolbar highlights: the eraser while the pen erases, else the selected one.
  fn shown_tool(&self) -> Option<Tool> {
    if self.pen_erases || self.doc.as_ref().is_some_and(|d| d.editor.erasing()) {
      Some(Tool::Eraser)
    } else {
      self.tool
    }
  }

  /// The host's pen state when it sees pointers itself, else the viewer's own (shared by mouse and automation).
  pub(super) fn pen_state(&self) -> Rc<PenInput> {
    self.host.pen_input().unwrap_or_else(|| self.fallback_pen.clone())
  }

  /// The host's router when it has pen input (pointers from the window, the mouse and automation meet there), else
  /// the viewer's own.
  fn with_router<R>(&mut self, f: impl FnOnce(&mut InputRouter) -> R) -> R {
    f(&mut self.pen_state().router.borrow_mut())
  }

  /// An action of the user's own: finger strokes before it are not a palm.
  fn keep_touch_strokes(&mut self) {
    if let Some(doc) = &mut self.doc {
      doc.editor.keep_touch_strokes();
    }
  }

  /// The mouse hovers at `at` over the canvas, or no longer (`None`). A frame only where that changes the preview.
  fn hover(&mut self, at: Option<gpui::Point<Pixels>>, window: &Window, cx: &mut Context<Self>) {
    let title = at.is_some_and(|pos| {
      if self.space
        || self.blank
        || !matches!(self.tool, None | Some(Tool::Text))
        || !self.doc.as_ref().is_some_and(|d| d.editor.can_edit_title())
      {
        return false;
      }
      let s = self.sample(pos, window);
      self.title_hit(oxnote_core::Point::new(s.x, s.y), 0.0).is_some()
    });
    if title != self.title_cursor {
      self.title_cursor = title;
      self.host.hover().title.set(title);
      cx.notify();
    }
    if self.host.sees_pointer() {
      return;
    }
    let at = at.filter(|p| !self.inking && !self.shown_overlays.iter().any(|b| b.contains(p)));
    let hover = self.host.hover();
    let was = hover.preview();
    hover.point(at.map(|p| (PointerKind::Mouse, self.to_canvas(p, window))));
    let probe = hover.probe_due(Instant::now());
    if hover.preview() != was || probe {
      trace::input("mouse");
      self.redraw |= probe;
      cx.notify();
    }
  }

  /// A key that turns drawing into panning was pressed or released.
  fn pan_keys(&mut self, space: bool, ctrl: bool, cx: &mut Context<Self>) {
    if (self.space, self.ctrl) != (space, ctrl) {
      (self.space, self.ctrl) = (space, ctrl);
      self.sync_pen();
      cx.notify();
    }
  }

  /// A mouse button over the canvas, through the router.
  fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
    self.flush_commands(Some(window), None, cx);
    window.focus(&self.focus, cx);
    self.nav.stop();
    self.hover(None, window, cx);
    if self.space && e.button == MouseButton::Left {
      self.drag = Some(e.position);
      return;
    }
    let Some((id, button)) = mouse_pointer(e.button) else {
      return;
    };
    if self.mouse.is_some() {
      return;
    }
    let sample = self.sample(e.position, window);
    let p = oxnote_core::Point::new(sample.x, sample.y);
    self.leave_picked(PointerKind::Mouse, p, cx);
    if button == Button::Secondary && !self.blank && !self.inking {
      return self.pick_text(p, cx);
    }
    let at = self.to_canvas(e.position, window);
    let press = Press {
      hand: self.tool.is_none(),
      button,
      ctrl: e.modifiers.control || e.modifiers.platform,
      contact_mm: None,
    };
    let t = self.started.elapsed().as_secs_f64() * 1000.0;
    match self.with_router(|r| r.down(id, Device::Mouse, at, t, press)) {
      Route::Ignore => {}
      Route::Pan => self.mouse = Some(id),
      _ => {
        self.mouse = Some(id);
        self.pointer_down(e, window, cx);
      }
    }
  }

  fn mouse_move(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
    if let Some(last) = self.drag {
      if e.pressed_button.is_none() {
        self.drag = None;
        return;
      }
      self.mark_input("pan");
      let s = window.scale_factor();
      self.nav.pan(
        &mut self.view,
        f32::from(e.position.x - last.x) * s,
        f32::from(e.position.y - last.y) * s,
      );
      self.drag = Some(e.position);
      self.redraw = true;
      cx.notify();
      return;
    }
    let Some(id) = self.mouse else {
      self.pan_keys(self.space, e.modifiers.control || e.modifiers.platform, cx);
      self.hover(e.pressed_button.is_none().then_some(e.position), window, cx);
      return;
    };
    if e.pressed_button.is_none() {
      // released outside the window
      self.mouse_up(id, cx);
      return;
    }
    let at = self.to_canvas(e.position, window);
    match self.with_router(|r| r.moved(id, at)) {
      Route::View { dx, dy, factor, at } => {
        self.view_input(dx, dy, factor, at, None);
        cx.notify();
      }
      Route::Pointer if self.text.is_down() => {
        let sample = self.sample(e.position, window);
        let steps = self.text.moved(&[sample], self.view.px_per_pt());
        self.select_text(&steps, cx);
      }
      Route::Pointer if self.inking => self.pointer_move(e, window, cx),
      _ => {}
    }
  }

  fn mouse_release(&mut self, e: &MouseUpEvent, cx: &mut Context<Self>) {
    if e.button == MouseButton::Left {
      self.drag = None;
    }
    if let Some((id, _)) = mouse_pointer(e.button) {
      let tap = self.with_router(|r| r.tap(id));
      self.mouse_up(id, cx);
      if let Some((_, at)) = tap {
        self.title_tap(PointerKind::Mouse, at, cx);
      }
    }
  }

  fn mouse_up(&mut self, id: u32, cx: &mut Context<Self>) {
    if self.mouse != Some(id) {
      return;
    }
    self.mouse = None;
    // `Ignore`: a pen took over, its gesture is not the mouse's to end
    if self.with_router(|r| r.up(id)) == Route::Pointer {
      self.text.up();
      self.pointer_up(cx);
    }
  }

  /// The window or the app lost the focus: what the mouse, its keys and the trackpad began here ends, as their
  /// releases may go elsewhere. A pen or finger ends by itself.
  fn activation_changed(&mut self, active: bool, window: &Window, cx: &mut Context<Self>) {
    if !active {
      self.end_card_press(cx);
      self.close_card(cx);
      if let Some(id) = self.mouse {
        self.mouse_up(id, cx);
      }
      self.drag = None;
      self.gestures.clear();
      self.cancel_text();
      self.shift = false;
      self.dismiss_tooltip(cx);
      let keeps = self.keeps_tool();
      if let Some(back) = self.tool_keys.blur(keeps) {
        self.set_tool(back, cx);
      }
    }
    self.host.hover().set_active(active);
    let ctrl = window.modifiers().control || window.modifiers().platform;
    self.pan_keys(self.space && active, ctrl, cx);
    cx.notify();
  }

  /// Whether a wheel moved by whole notches. X11 reports fingers on a trackpad in lines too, but in parts of a notch.
  /// Windows is asked for the user's setting, but only where scrolling needs it.
  #[cfg_attr(not(gui_test), allow(clippy::unused_self, reason = "tests count what is asked"))]
  fn is_notch(&mut self, delta: ScrollDelta, ctrl: bool) -> bool {
    let ScrollDelta::Lines(l) = delta else { return false };
    let (lines, chars) = if ctrl || self.inking {
      (LINES_PER_NOTCH, LINES_PER_NOTCH)
    } else {
      #[cfg(gui_test)]
      {
        self.notch_queries += 1;
      }
      crate::refresh::wheel_notch()
    };
    (l.x == 0.0 || notches_of(l.x, chars)) && (l.y == 0.0 || notches_of(l.y, lines))
  }

  /// Wheel or touchpad scroll at `at` (canvas pixels): scrolls, Ctrl zooms (a notch animated, precise deltas
  /// directly); Shift scrolls sideways where the platform does not already do it. Nothing during a stroke.
  /// `phase` tells how long fingers go on; automation has none.
  fn wheel(
    &mut self,
    delta: ScrollDelta,
    phase: Option<gpui::TouchPhase>,
    at: (f32, f32),
    m: gpui::Modifiers,
    window: &Window,
    cx: &mut Context<Self>,
  ) {
    // a pen that touched just before draws already
    self.drain_pen(cx);
    let (ctrl, shift) = (m.control || m.platform, m.shift);
    let notch = self.is_notch(delta, ctrl);
    if let Some(phase) = phase {
      self.gestures.event(Pad::Scroll, phase, !notch, Instant::now());
    }
    if self.inking || matches!(delta, ScrollDelta::Pixels(p) if p == point(px(0.0), px(0.0))) {
      return;
    }
    self.mark_input("wheel");
    let anchor = oxnote_core::Point::new(at.0, at.1);
    let mut d = delta.pixel_delta(px(40.0));
    match delta {
      ScrollDelta::Lines(l) if ctrl && whole_notches(l.y) => {
        let now = self.nav_ms();
        self.nav.wheel_zoom(&mut self.view, l.y / LINES_PER_NOTCH, anchor, now);
      }
      // a wheel finer than notches still comes in steps; pixels follow the fingers already
      ScrollDelta::Lines(_) if ctrl => {
        let now = self.nav_ms();
        self
          .nav
          .pinch_zoom(&mut self.view, (f32::from(d.y) / ZOOM_PX).exp(), anchor, now);
      }
      _ if ctrl => self
        .nav
        .zoom_by(&mut self.view, (f32::from(d.y) / ZOOM_PX).exp(), anchor),
      _ => {
        if shift && d.x == px(0.0) {
          d = point(d.y, px(0.0));
        }
        let (s, now) = (window.scale_factor(), self.nav_ms());
        self
          .nav
          .scroll(&mut self.view, f32::from(d.x) * s, f32::from(d.y) * s, notch, now);
      }
    }
    self.redraw = true;
    cx.notify();
  }

  /// A pan by (`dx`, `dy`) pixels, then a zoom by `factor` at `at`, from a drag or a touch gesture; a one-finger
  /// touch pan (`touch_ms`, its input time) may fling when the finger lifts.
  fn view_input(&mut self, dx: f32, dy: f32, factor: f32, at: (f32, f32), touch_ms: Option<f64>) {
    match touch_ms {
      Some(t) if factor == 1.0 => self.nav.touch_pan(&mut self.view, dx, dy, t),
      _ => {
        self.nav.pan(&mut self.view, dx, dy);
        if factor != 1.0 {
          self
            .nav
            .zoom_by(&mut self.view, factor, oxnote_core::Point::new(at.0, at.1));
        }
      }
    }
    if touch_ms.is_none() {
      self.view_moved();
    }
  }

  /// The view is another one: a frame for it, unless the host was faster.
  fn view_moved(&mut self) {
    if !self.host.shows(&self.view) {
      self.mark_input("pan");
      self.redraw = true;
    }
  }

  /// What the pointer does with the text tool, at the places that the canvas knows.
  fn title_hit(&mut self, p: oxnote_core::Point, height: f32) -> Option<oxnote_core::TextHit> {
    let mut hit = None;
    self
      .host
      .with_canvas(&mut |_, _, canvas| hit = canvas.title_hit(p, height));
    hit
  }

  fn title_tap(&mut self, kind: PointerKind, at: (f32, f32), cx: &mut Context<Self>) {
    if self.space || self.blank || !self.doc.as_ref().is_some_and(|d| d.editor.can_edit_title()) {
      return;
    }
    let p = self.view.to_page(oxnote_core::Point::new(at.0, at.1));
    let now = self.started.elapsed().as_millis() as u32;
    let Some(press) = self.text.title_tap(self.tool, kind, p, now, self.view.zoom) else {
      return;
    };
    if self.title_hit(p, self.text.title_height(self.view.zoom)).is_none() {
      return;
    }
    self.select_text(
      &TextSteps {
        press: Some(press),
        drag: None,
      },
      cx,
    );
    if let Some(text) = self.tool_keys.picked(self.tool) {
      self.tool = Some(text);
      self.edit(cx, |e| e.set_tool(text));
      self.sync_pen();
    }
  }

  fn select_text(&mut self, steps: &TextSteps, cx: &mut Context<Self>) {
    if let Some(press) = &steps.press {
      let reads = self.doc.as_mut().is_some_and(|d| d.editor.has_text_at(press.at));
      if !reads && self.refuse_paused(cx) {
        self.text.ignore();
        self.inking = false;
        return;
      }
      self.focus_canvas = true;
      let title = self.title_hit(press.at, self.text.title_height(self.view.zoom));
      if let Some(result) = self.with_text_layout(|ed, hit| match title {
        Some(h) => ed.title_press(press, h, false),
        None => ed.text_press(press, hit),
      }) {
        self.edit_ended(result, None);
      }
      self.edited(cx);
    }
    if let Some(to) = steps.drag
      && let Some(result) = self.with_text_layout(|ed, hit| ed.text_drag(to, hit))
    {
      let moved = !matches!(result, Ok(false));
      self.edit_ended(result.map(drop), None);
      if moved {
        self.edited(cx);
      }
    }
  }

  /// The right button on typed text, whatever the tool: its box is open afterwards with the word selected, and the tool
  /// comes back once it closes.
  fn pick_text(&mut self, p: oxnote_core::Point, cx: &mut Context<Self>) {
    let title = self.title_hit(p, 0.0);
    let Some(result) = self.with_text_layout(|ed, hit| match title {
      Some(h) => ed.title_pick(p, h),
      None => ed.text_pick(p, hit),
    }) else {
      return;
    };
    let picked = matches!(result, Ok(true));
    self.edit_ended(result.map(drop), None);
    if picked {
      if let Some(text) = self.tool_keys.picked(self.tool) {
        self.set_tool(Some(text), cx);
      }
      self.edited(cx);
    }
  }

  /// A press that is not for text that was picked closes its box: it is for the tool from before. In a notebook that can
  /// only be read, where a press beside the text opens no other box, the text tool closes it as well.
  fn leave_picked(&mut self, kind: PointerKind, p: oxnote_core::Point, cx: &mut Context<Self>) {
    let Some(editor) = self.doc.as_mut().map(|d| &mut d.editor) else {
      return;
    };
    let title = editor.editing_title();
    let stays_open = !editor.is_read_only() || editor.text_caret().is_none() || editor.has_text_at(p);
    let inside = editor.typing_at(p) || title && self.title_hit(p, 0.0).is_some();
    let stays = self.tool_keys.tool_for(self.tool, kind, inside) == self.tool;
    if stays && stays_open && (!title || inside) {
      return;
    }
    self.edit(cx, |ed| ed.text_blur());
    self.give_tool_back(cx);
  }

  /// The view moved on to lines of a selected text that are not marked yet.
  fn mark_more_text(&mut self) {
    let Some(doc) = &mut self.doc else { return };
    let caret = doc.editor.text_caret();
    if caret.as_ref().is_none_or(|c| c.anchor.is_none()) {
      return;
    }
    self.host.with_canvas(&mut |device, queue, canvas| {
      if canvas.text_marks_end(&self.view) {
        let mut wet = wet_strokes(&mut doc.editor);
        wet.extend(text_marks(caret.as_ref(), canvas, &self.view));
        canvas.set_wet(device, queue, &wet);
      }
    });
  }

  /// A press of the text tool ends where it is; what it selected stays.
  fn cancel_text(&mut self) {
    if self.text.is_down() {
      if !self.text.is_held() {
        self.pen_state().silence_contact();
      }
      self.inking = false;
    }
    // also the press before, which is on another page or for another tool
    self.text.cancel();
  }

  fn ignore_held_text(&mut self) {
    if self.text.is_held() {
      self.text.ignore();
      self.inking = false;
    }
  }

  fn pointer_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
    let sample = self.sample(e.position, window);
    if self.tool == Some(Tool::Text) && !self.blank {
      self.tool_keys.used();
      let steps = self
        .text
        .down(PointerKind::Mouse, &sample, e.modifiers.shift, self.view.zoom);
      self.select_text(&steps, cx);
      return;
    }
    self.text.cancel();
    if self.refuse_paused(cx) {
      return;
    }
    self.tool_keys.used();
    self.inking = true;
    self.writes.set_inking(true, self.write_now_ms());
    self.pending_timer = None;
    self.glyphs.cancel_for_stroke();
    self.rest.sample(Instant::now());
    self.start_gesture(PointerKind::Mouse, sample, cx);
  }

  /// Hands the editor the laid-out lines of typed text that it asks for (M18-11).
  fn sync_text_lines(
    &mut self,
    wanted: impl FnOnce(&mut NotebookEditor) -> Result<Vec<TextLinesRequest>, EditorError>,
  ) {
    let Some(doc) = &mut self.doc else { return };
    let wanted = wanted(&mut doc.editor).unwrap_or_default();
    if wanted.is_empty() {
      return;
    }
    self.host.with_canvas(&mut |_, _, canvas| {
      for (id, band) in &wanted {
        if let Some(lines) = canvas.text_lines(*id, *band) {
          doc.editor.set_text_lines(*id, lines);
        }
      }
    });
  }

  fn start_gesture(&mut self, kind: PointerKind, sample: Sample, cx: &mut Context<Self>) {
    if kind == PointerKind::Eraser
      || self.doc.as_ref().is_some_and(|d| {
        d.editor.tool() == Tool::Eraser || (kind == PointerKind::Pen && d.editor.pen_tool() == Tool::Eraser)
      })
    {
      self.sync_text_lines(|ed| ed.text_lines_for_eraser(&[sample]));
    }
    let Some(result) = self.with_editor(|ed| ed.pointer_down(kind, sample)) else {
      return;
    };
    let editor = self.doc.as_ref().map(|d| &d.editor);
    let began = editor.is_some_and(|e| e.in_gesture());
    self.made += u64::from(began);
    let undone: Failure<'_> = match editor.map(|e| e.tool()) {
      _ if kind == PointerKind::Eraser => &msg::not_erased,
      Some(Tool::Eraser) => &msg::not_erased,
      Some(Tool::Lasso) => &msg::nothing_selected,
      Some(Tool::Text) => &msg::text_not_opened,
      _ => &msg::stroke_not_drawn,
    };
    // nothing begins while a gesture before it waits
    let refused = result.is_err() && !began;
    if refused && let Some(pen) = self.host.pen_input() {
      // silent until its lift, which then says nothing either
      pen.forget_stroke();
      self.inking = false;
    }
    self.edit_ended(result, refused.then_some(undone));
    self.edited(cx);
  }

  fn pointer_move(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
    let sample = self.sample(e.position, window);
    self.rest.sample(Instant::now());
    trace::input("draw");
    self.sync_text_lines(|ed| ed.text_lines_for_eraser(&[sample]));
    self.edit(cx, |ed| ed.pointer_move(&[sample]));
  }

  fn pointer_up(&mut self, cx: &mut Context<Self>) {
    if std::mem::take(&mut self.inking) {
      self.flush_commands(None, None, cx);
      self.sync_text_lines(|ed| ed.text_lines_for_lift());
      self.edit(cx, |ed| ed.pointer_up());
    }
  }

  /// Pen input the host received outside GPUI (Windows `WM_POINTER`), fed to the editor like the mouse.
  fn drain_pen(&mut self, cx: &mut Context<Self>) {
    let Some(pen) = self.host.pen_input() else { return };
    self.drain_pen_from(&pen, cx);
  }

  pub(super) fn drain_pen_from(&mut self, pen: &PenInput, cx: &mut Context<Self>) {
    let mut moved = false;
    let mut direct_pan = pen.direct_pan();
    for e in pen.drain() {
      if let PenEvent::View { factor, .. } = e {
        moved = true;
        direct_pan &= factor == 1.0;
      }
      if e == PenEvent::PenSeen {
        self.save_touch();
        cx.notify();
        continue;
      }
      self.pen_event(e, cx);
    }
    if moved {
      if !direct_pan {
        self.view_moved();
      } else if !self.host.shows(&self.view) {
        self.mark_input("pan");
      }
    }
  }

  /// One pen, touch or automation event for the editor or the view.
  fn pen_event(&mut self, e: PenEvent, cx: &mut Context<Self>) {
    // undo pressed before the lift runs before the stroke is recorded, never after
    if matches!(e, PenEvent::Down(..) | PenEvent::Up | PenEvent::UpAt(..)) {
      self.flush_commands(None, None, cx);
    }
    match e {
      PenEvent::Down(kind, sample) => {
        let by = match kind {
          PointerKind::Touch => oxnote_ui::hint::By::Finger,
          PointerKind::Pen | PointerKind::Eraser => oxnote_ui::hint::By::Pen,
          PointerKind::Mouse => oxnote_ui::hint::By::Mouse,
        };
        self.see_pointer(by, true, cx);
        self.tool_keys.used();
        self.dismiss_tooltip(cx);
        self.focus_canvas = true;
        if self.press_closes_drawer(cx) {
          // the rest of this gesture finds no gesture in the editor and does nothing
          return;
        }
        if self.settings_open {
          self.dismiss_for_canvas();
          cx.notify();
        }
        // a stroke during a fling or zoom draws where it touched
        self.nav.stop();
        self.leave_picked(kind, oxnote_core::Point::new(sample.x, sample.y), cx);
        if self.tool.is_none() && kind == PointerKind::Touch {
          // the hand came back with this press, which was routed as one of the text tool; a pen writes with it
          self.pen_state().forget_stroke();
          return;
        }
        if self.tool == Some(Tool::Text) && kind != PointerKind::Eraser {
          if self.blank {
            return;
          }
          self.inking = true;
          self.glyphs.cancel_for_stroke();
          self.host.hover().point(None);
          let steps = self.text.down(kind, &sample, self.shift, self.view.zoom);
          self.select_text(&steps, cx);
          return;
        }
        self.text.cancel();
        // refused: the rest of this gesture finds no gesture in the editor and does nothing
        if self.refuse_paused(cx) {
          return;
        }
        self.inking = true;
        self.writes.set_inking(true, self.write_now_ms());
        self.pending_timer = None;
        self.glyphs.cancel_for_stroke();
        self.host.hover().point(None);
        self.rest.sample(Instant::now());
        self.start_gesture(kind, sample, cx);
      }
      PenEvent::Move(samples) => {
        if self.text.is_down() {
          let steps = self.text.moved(&samples, self.view.px_per_pt());
          self.select_text(&steps, cx);
          return;
        }
        trace::input("draw");
        self.rest.sample(Instant::now());
        self.sync_text_lines(|ed| ed.text_lines_for_eraser(&samples));
        self.edit(cx, |ed| ed.pointer_move(&samples));
      }
      PenEvent::Up => {
        self.inking = false;
        self.settle_targets(cx);
        if self.text.is_down() {
          let steps = self.text.up();
          self.select_text(&steps, cx);
          return;
        }
        self.sync_text_lines(|ed| ed.text_lines_for_lift());
        self.edit(cx, |ed| ed.pointer_up());
      }
      PenEvent::UpAt(t_ms) => {
        self.inking = false;
        self.settle_targets(cx);
        if self.text.is_down() {
          let steps = self.text.up();
          self.select_text(&steps, cx);
          return;
        }
        self.sync_text_lines(|ed| ed.text_lines_for_lift());
        self.edit(cx, |ed| ed.pointer_up_at(t_ms));
      }
      PenEvent::PalmCancel => {
        self.inking = false;
        self.settle_targets(cx);
        let held = self.text.is_held();
        self.text.cancel();
        if held {
          return;
        }
        self.edit(cx, |ed| ed.palm_cancel());
      }
      PenEvent::Cancel => {
        self.inking = false;
        self.settle_targets(cx);
        if self.text.is_down() {
          self.text.cancel();
          return;
        }
        self.edit(cx, |ed| ed.pointer_cancel());
      }
      PenEvent::View {
        dx,
        dy,
        factor,
        at,
        t_ms,
      } => {
        self.see_pointer(oxnote_ui::hint::By::Finger, true, cx);
        if self.settings_open {
          self.dismiss_for_canvas();
        }
        self.view_input(dx, dy, factor, at, Some(t_ms));
        if self.host.pen_input().is_none() {
          self.view_moved();
        }
        cx.notify();
      }
      PenEvent::Release { t_ms } => {
        self.settle_targets(cx);
        self.nav.release(t_ms);
        if self.nav.animating() {
          self.mark_input("fling");
        }
        cx.notify();
      }
      PenEvent::Tap(kind, at) => self.title_tap(kind, at, cx),
      PenEvent::Contact => {
        self.dismiss_tooltip(cx);
        self.press_closes_drawer(cx);
        if self.settings_open {
          self.dismiss_for_canvas();
        }
        self.nav.stop();
        cx.notify();
      }
      PenEvent::Touchpad {
        gesture,
        at,
        ctrl,
        shift,
      } => {
        self
          .gestures
          .event(Pad::Host, gpui::TouchPhase::Moved, true, Instant::now());
        if self.inking {
          return;
        }
        self.mark_input("touchpad");
        let at = oxnote_core::Point::new(at.0, at.1);
        match gesture {
          PadGesture::Pinch(factor) => self.nav.zoom_by(&mut self.view, factor, at),
          PadGesture::Pan(_, dy) if ctrl => self.nav.zoom_by(&mut self.view, (dy / ZOOM_PX).exp(), at),
          PadGesture::Pan(dx, dy) if shift && dx == 0.0 => self.nav.pan(&mut self.view, dy, 0.0),
          PadGesture::Pan(dx, dy) => self.nav.pan(&mut self.view, dx, dy),
        }
        self.redraw = true;
        cx.notify();
      }
      PenEvent::Erases(on) => {
        self.see_pointer(oxnote_ui::hint::By::Pen, self.pointer_pressed(), cx);
        self.pen_erases = on;
        cx.notify();
      }
      PenEvent::Retract(since) => {
        self.command(cx, msg::hand_ink_not_removed, |ed| ed.retract_touch(since).map(drop));
      }
      PenEvent::PenSeen => {
        self.see_pointer(oxnote_ui::hint::By::Pen, self.pointer_pressed(), cx);
      }
    }
  }

  /// Flips between touch drawing and touch panning, remembered on this device.
  fn toggle_touch(&mut self, cx: &mut Context<Self>) {
    let Some(pen) = self.host.pen_input() else { return };
    let mode = pen.router.borrow().toggled_touch();
    self.set_touch_mode(mode, cx);
  }

  fn set_touch_mode(&mut self, mode: TouchMode, cx: &mut Context<Self>) {
    let Some(pen) = self.host.pen_input() else { return };
    let old_draws = pen.router.borrow().touch_draws();
    pen.router.borrow_mut().set_mode(mode);
    let new_draws = pen.router.borrow().touch_draws();
    self
      .glyphs
      .start_touch(old_draws, new_draws, self.inking, Instant::now());
    self.save_touch();
    cx.notify();
  }

  /// Tells the host what the pointers do now and how ink looks.
  fn sync_pen(&mut self) {
    let routed = !self.space;
    let editor = self.doc.as_ref().filter(|_| routed && !self.blank).map(|d| &d.editor);
    let (mut tips, wet) = hover::taken(editor, self.tool);
    if self.ctrl {
      tips.mouse = None;
    }
    self.host.hover().set_tips(tips);
    match self.host.pen_input() {
      Some(pen) => {
        pen.set_tool(routed, self.tool.is_some(), wet);
        pen.set_touch_routed(!self.space);
        let lasso = tips.pen == Some(Tip::Lasso);
        match self.doc.as_mut() {
          Some(doc) => pen.sync_lasso(&mut doc.editor, lasso),
          None => {
            pen.set_lasso(Lasso::Off);
            pen.set_lassoing(false);
          }
        }
      }
      None if self.automation.is_some() => self.fallback_pen.set_tool(routed, self.tool.is_some(), None),
      None => {}
    }
  }

  /// Keys while a text box is open; returns whether the key was used.
  fn text_key(&mut self, e: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) -> bool {
    let Some(doc) = &self.doc else { return false };
    if doc.editor.text_caret().is_none() || self.commands.closes_text_box() {
      return false;
    }
    let k = &e.keystroke;
    let repeat = e.is_held;
    let (mods, shift) = (mods_of(e), k.modifiers.shift);
    let ctrl = mods & (shortcuts::CTRL | shortcuts::TYPES) == shortcuts::CTRL;
    let action = action_of(e, KeyPlace::TextBox);
    if let Some(action) = doc.editor.title_key(&k.key) {
      match action {
        oxnote_editor::TitleKey::Keep => self.queue_command(|q| q.push_text_blur(), cx),
        oxnote_editor::TitleKey::Cancel => {
          self.flush_commands(Some(window), None, cx);
          self.edit(cx, |e| {
            e.discard_title();
            Ok(())
          });
          self.give_tool_back(cx);
        }
      }
      return true;
    }
    match (k.key.as_str(), ctrl) {
      ("enter", false) => self.queue_command(|q| q.push_text_enter(repeat), cx),
      // GPUI reports space without a key_char on some platforms
      ("space", false) => self.queue_command(|q| q.push_text_insert(" ", repeat), cx),
      ("backspace", false) => self.queue_command(|q| q.push_text_backspace(repeat), cx),
      ("delete", false) => self.queue_command(|q| q.push_text_delete(repeat), cx),
      ("left", _) => self.queue_command(|q| q.push_text_move(Motion::Left, shift, repeat), cx),
      ("right", _) => self.queue_command(|q| q.push_text_move(Motion::Right, shift, repeat), cx),
      ("home", _) => self.queue_command(|q| q.push_text_move(Motion::Home, shift, repeat), cx),
      ("end", _) => self.queue_command(|q| q.push_text_move(Motion::End, shift, repeat), cx),
      ("up", false) => self.queue_command(|q| q.push_text_vertical(false, shift, repeat), cx),
      ("down", false) => self.queue_command(|q| q.push_text_vertical(true, shift, repeat), cx),
      ("escape", _) => {
        self.ignore_held_text();
        self.queue_command(|q| q.push_text_blur(), cx);
      }
      _ if action == Some(Action::SelectAll) => self.queue_command(|q| q.push_text_select_all(), cx),
      _ if action == Some(Action::Bold) => {
        if !repeat {
          self.queue_command(|q| q.push_text_toggle_bold(), cx);
        }
      }
      _ if action == Some(Action::Italic) => {
        if !repeat {
          self.queue_command(|q| q.push_text_toggle_italic(), cx);
        }
      }
      _ if action == Some(Action::Copy) => {
        self.flush_commands(Some(window), None, cx);
        if let Some(s) = self.doc.as_ref().and_then(|d| d.editor.text_copy()) {
          cx.write_to_clipboard(ClipboardItem::new_string(s));
        }
      }
      _ if action == Some(Action::Cut) => {
        self.flush_commands(Some(window), None, cx);
        let mut cut = None;
        self.write(cx, |e| {
          cut = e.text_cut()?;
          Ok(())
        });
        if let Some(s) = cut {
          cx.write_to_clipboard(ClipboardItem::new_string(s));
        }
      }
      _ if action == Some(Action::Paste) => {
        self.flush_commands(Some(window), None, cx);
        if let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) {
          self.write(cx, |e| e.text_paste(&s));
        }
      }
      (_, false) => match k.key_char.as_deref() {
        Some(s) if !s.is_empty() && !s.chars().any(char::is_control) => {
          let s = s.to_string();
          self.queue_command(|q| q.push_text_insert(&s, repeat), cx);
        }
        _ => return false,
      },
      _ => return false,
    }
    true
  }

  /// Up and down need the layout, which only the canvas has: the caret moves to the point one line above or below.
  fn text_vertical_no_delta(&mut self, down: bool, extend: bool) {
    let Some(tc) = self.doc.as_ref().and_then(|d| d.editor.text_caret()) else {
      return;
    };
    let mut target = None;
    self.host.with_canvas(&mut |_, _, canvas| {
      let Some(r) = canvas.caret_rect(tc.block, tc.caret.item, tc.caret.offset) else {
        return;
      };
      let y = if down {
        r.origin.y + r.size.height * 1.5
      } else {
        r.origin.y - r.size.height * 0.5
      };
      target = canvas.text_hit(tc.block, oxnote_core::Point::new(r.origin.x, y));
    });
    if let Some(hit) = target {
      self.run_editor_no_delta(|e| e.text_set_caret(TextPos::new(hit.item, hit.offset), extend));
    }
  }

  /// The editor stores a text box after a pause; it needs its clock advanced until then.
  fn schedule_tick(&mut self, cx: &mut Context<Self>) {
    if !self.inking {
      self.track_writes(cx);
    }
    let needs = self.doc.as_ref().is_some_and(|d| d.editor.tick_due());
    if !needs || self.tick_scheduled {
      return;
    }
    self.tick_scheduled = true;
    cx.spawn(async move |this, cx| {
      cx.background_executor().timer(Duration::from_millis(250)).await;
      let _ = this.update(cx, |this, cx| {
        this.tick_scheduled = false;
        this.edit(cx, |_| Ok(()));
      });
    })
    .detach();
  }

  /// A stroke held still snaps to a shape, also when the pointer sends nothing while it rests. One timer at a time:
  /// it is not moved with every sample but looks again when it is due.
  fn schedule_hold(&mut self, cx: &mut Context<Self>) {
    let due = self.doc.as_ref().and_then(|d| d.editor.hold_due());
    let Some(due) = due.filter(|_| !self.hold_scheduled) else {
      return;
    };
    self.hold_scheduled = true;
    let wait = self.rest.wait(due, Instant::now());
    cx.spawn(async move |this, cx| {
      cx.background_executor().timer(wait).await;
      let _ = this.update(cx, |this, cx| {
        this.hold_scheduled = false;
        // samples still queued decide first
        this.drain_pen(cx);
        let due = this.doc.as_ref().and_then(|d| d.editor.hold_due());
        let rested = due.and_then(|due| this.rest.look(due, crate::pen::input_waiting(), Instant::now()));
        match rested {
          Some(rested) => this.edit(cx, |ed| ed.pointer_rested(rested)),
          None => this.schedule_hold(cx),
        }
      });
    })
    .detach();
  }

  /// Asks for an image or a PDF and places it at the top left of the visible area.
  fn prompt_insert(&mut self, cx: &mut Context<Self>) {
    if self.refuse_paused(cx) {
      return;
    }
    if self.asks("insert") {
      return;
    }
    let place = self.place();
    let paths = cx.prompt_for_paths(PathPromptOptions {
      files: true,
      directories: false,
      multiple: true,
      prompt: None,
    });
    cx.spawn(async move |this, cx| {
      let Ok(Ok(Some(paths))) = paths.await else { return };
      let _ = this.update(cx, |this, cx| this.insert_files(paths, place, cx));
    })
    .detach();
  }

  fn place(&self) -> Place {
    Place {
      watch: self.watch,
      page: self.doc.as_ref().and_then(|d| d.editor.page_id()),
    }
  }

  /// Whether files for `place` can still go there, else says that they do not.
  fn inserts_at(&mut self, place: Place, paths: &[PathBuf], cx: &mut Context<Self>) -> bool {
    if self.place() == place {
      return true;
    }
    self.lose(Text::new(|l| msg::insert_closed(l, &file_names(l, paths))));
    cx.notify();
    false
  }

  /// Reads `paths` in the background and inserts each into `place`: PDFs as stacked pages, everything else as an image.
  fn insert_files(&mut self, paths: Vec<PathBuf>, place: Place, cx: &mut Context<Self>) {
    if !self.inserts_at(place, &paths, cx) || self.refuse_paused(cx) {
      return;
    }
    let reading = self.reads(Text::new(|l| file_names(l, &paths)));
    let read = cx.background_executor().spawn(async move {
      let bytes: Vec<_> = paths.iter().map(|path| read_input(path)).collect();
      (paths, bytes)
    });
    cx.spawn(async move |this, cx| {
      let (paths, bytes) = read.await;
      let _ = this.update(cx, |this, cx| {
        this.reading.retain(|(id, _)| *id != reading);
        if this.inserts_at(place, &paths, cx) {
          for (path, bytes) in paths.iter().zip(bytes) {
            match bytes {
              Ok(bytes) => this.insert_file(path, &bytes, cx),
              Err(e) => this.fail(format!("{}: {e}", path.display()).into()),
            }
          }
        }
        this.look_what_waits();
        cx.notify();
      });
    })
    .detach();
  }

  /// Until it is taken out of [`Viewer::reading`] the notebook closes only if the user gives it up.
  fn reads(&mut self, names: Text) -> u64 {
    self.made += 1;
    self.reading.push((self.made, names));
    self.made
  }

  fn insert_file(&mut self, path: &std::path::Path, bytes: &[u8], cx: &mut Context<Self>) {
    self.flush_commands(None, None, cx);
    let name = file_name(path);
    let undone = |l, error: &str| msg::not_inserted(l, msg::NotInserted { name: &name, error });
    let at = oxnote_core::Point::new(self.view.origin.x + 24.0, self.view.origin.y + 24.0);
    if bytes.starts_with(b"%PDF") {
      let options = PdfInsert {
        file_name: Some(name.clone()),
        ..Default::default()
      };
      self.command(cx, undone, |e| e.insert_pdf(bytes, at, options).map(drop));
      return;
    }
    let Some(dims) = oxnote_canvas::image_size(bytes) else {
      self.feedback(Text::new(|l| msg::not_image_pdf(l, &path.to_string_lossy())));
      return;
    };
    // at most 80 % of the visible width
    let visible = f32::from(self.canvas_bounds.size.width) / (oxnote_canvas::PX_PER_PT * self.view.zoom.max(0.01));
    self.command(cx, undone, |e| {
      e.insert_image(bytes, dims, at, visible * 0.8, Some(name.as_str()))
        .map(drop)
    });
  }

  fn shown_sync_state(&self) -> oxnote_store::SyncState {
    #[cfg(gui_test)]
    if let Some(preview) = self.glyphs.sync_preview {
      return preview;
    }
    self.sync_label.state
  }

  fn update_sync(&mut self) {
    let details = self.sync_open || self.card.kind == card::CardKind::Sync;
    self.sync = self
      .doc
      .as_ref()
      .and_then(|d| d.editor.store())
      .map(|s| s.sync_report(details));
    self.resolve_sync();
    let why = sync_panel::edit_refusal(self.lang, self.doc.as_ref().and_then(|d| d.editor.store()));
    self.refused &= why.is_some();
    self.paused = why.map(Into::into);
  }

  fn write_now_ms(&self) -> u64 {
    self.started.elapsed().as_millis().min(u64::MAX as u128) as u64
  }

  fn write_state(&self) -> oxnote_store::WriteState {
    let mut w = self.writes.state(self.write_now_ms());
    if self.inking && w == oxnote_store::WriteState::Saved {
      w = oxnote_store::WriteState::Pending;
    }
    w
  }

  fn sync_write_timer(&mut self, cx: &mut Context<Self>) {
    let Some(wait_ms) = self.writes.next_check_ms(self.write_now_ms()) else {
      self.pending_timer = None;
      return;
    };
    if self.pending_timer.is_some() {
      return;
    }
    self.pending_timer = Some(cx.spawn(async move |this, cx| {
      cx.background_executor()
        .timer(Duration::from_millis(u64::from(wait_ms)))
        .await;
      let _ = this.update(cx, |this, cx| {
        this.pending_timer = None;
        if this.writes.next_check_ms(this.write_now_ms()).is_some() {
          this.sync_write_timer(cx);
        } else {
          this.resolve_sync();
          cx.notify();
        }
      });
    }));
  }

  fn track_writes(&mut self, cx: &mut Context<Self>) {
    let pending = self.doc.as_ref().is_some_and(|d| {
      d.editor.needs_tick() || d.editor.has_waiting() || d.editor.store().is_some_and(|s| s.has_unwritten_ops())
    });
    let now = self.write_now_ms();
    self.writes.set_inking(self.inking, now);
    if let Some((cause, _)) = &self.waiting {
      self.writes.write_failed(cause.clone(), pending, now);
    } else if !pending && self.writes.failure().is_some() {
      self.writes.write_succeeded(false, now);
    } else {
      self.writes.set_dirty(pending, now);
    }
    self.sync_write_timer(cx);
    if self.sync_label.write != self.write_state() {
      self.resolve_sync();
      cx.notify();
    }
  }

  fn resolve_sync(&mut self) {
    let prev = self.sync_label.state;
    let host = oxnote_store::SyncHost {
      write: self.write_state(),
      no_destination: self
        .doc
        .as_ref()
        .and_then(|d| d.editor.store())
        .is_some_and(|s| s.is_read_only()),
      ..Default::default()
    };
    self.sync_label = chrome::SyncButton::of(self.lang, self.sync.as_ref(), &self.seen_conflicts, host);
    if self.sync_open && self.presented.is_empty() && self.sync_label.can_mark_seen {
      self.present_losses();
    }
    if self.doc.is_some() && prev != self.sync_label.state {
      self
        .glyphs
        .start_sync(prev, self.sync_label.state, self.palette(), self.inking, Instant::now());
    }
  }

  fn mark_conflicts_seen(&mut self, cx: &mut Context<Self>) {
    let Some(nb) = self.doc.as_ref().and_then(|d| d.editor.store()).map(Store::notebook_id) else {
      return;
    };
    let active = self.sync.as_ref().and_then(|s| s.reportable_lost_ids());
    match oxnote_store::local::save_seen_conflicts(nb, &self.presented, active) {
      Ok(seen) => self.seen_conflicts = seen,
      Err(e) => {
        self.fail(Text::new(|l| msg::changes_not_saved(l, &e.to_string())));
        cx.notify();
        return;
      }
    }
    self.update_sync();
    self.present_losses();
    cx.notify();
  }

  fn present_losses(&mut self) {
    self.presented = self
      .sync
      .as_ref()
      .map(oxnote_store::SeenConflicts::presented)
      .unwrap_or_default();
  }

  fn retry_sync_now(&mut self, cx: &mut Context<Self>) {
    if self.inking || !self.commands.is_empty() {
      return;
    }
    self.asks("folder");
    self.look_at_folder(cx);
    self.update_sync();
    cx.notify();
  }

  fn click_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    if self.sync_open {
      self.toggle_sync(window, cx);
    } else {
      self.open_sync_card(cx);
    }
  }

  fn open_sync_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    if !self.sync_open {
      self.toggle_sync(window, cx);
    }
  }

  fn confirm_save(&mut self, cx: &mut Context<Self>) {
    if self.doc.is_none() {
      return;
    }
    let saved = self.save_edits();
    let now = self.write_now_ms();
    match &saved {
      Ok(()) => {
        let pending = self.doc.as_ref().is_some_and(|d| {
          d.editor.needs_tick() || d.editor.has_waiting() || d.editor.store().is_some_and(|s| s.has_unwritten_ops())
        });
        self.writes.write_succeeded(pending, now);
      }
      Err(why) => {
        self.writes.write_failed(why.clone(), true, now);
      }
    }
    self.track_writes(cx);
    self.update_sync();
    if let Err(why) = saved {
      if !self.inking {
        self.fail(why);
      }
    } else if self.sync_label.write == oxnote_store::WriteState::Saved && self.commands.is_empty() {
      self
        .glyphs
        .start_confirm(self.shown_sync_state(), self.inking, Instant::now());
    }
    cx.notify();
  }

  /// Where the focus goes after `event`: `there` is what opened or was pressed, or what had opened it.
  fn move_focus(&self, event: Event, keys: bool, there: Option<&FocusHandle>, window: &mut Window, cx: &mut App) {
    let there = there.filter(|_| goes(event, keys) != Goes::Page);
    window.focus(there.unwrap_or(&self.focus), cx);
  }

  fn toggle_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let watch = self.watch;
    let keys = window.last_input_was_keyboard();
    self.lay_out_by(window, cx, move |this, window, cx| {
      // another notebook by now
      if this.watch != watch {
        return;
      }
      this.sync_open = !this.sync_open;
      if this.sync_open {
        this.dismiss_settings();
        this.update_sync();
        this.present_losses();
        this.move_focus(Event::PanelOpens, keys, Some(&this.sync_close_focus), window, cx);
      } else {
        this.move_focus(Event::Closes, keys, Some(&this.sync_focus), window, cx);
      }
      this.redraw = true;
      cx.notify();
    });
  }

  fn toggle_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let keys = window.last_input_was_keyboard();
    self.lay_out_by(window, cx, move |this, window, cx| {
      let (list, panel) = layout::toggled(this.around_page(window));
      this.list = list;
      this.dismiss_settings();
      this.sync_open &= panel;
      if layout::plan(this.around_page(window)).list.shown() {
        let row = this.selected.map(RowKind::Page);
        let tree = this.doc.as_mut().map(|d| &mut d.tree).filter(|t| !t.visible.is_empty());
        let list = tree.map(|tree| {
          if let Some(row) = row.filter(|_| keys) {
            tree.go_to(row);
            let nearest = gpui::ScrollStrategy::Nearest;
            this.tree_scroll.scroll_to_item(tree.cursor, nearest);
          }
          &this.tree_focus
        });
        this.move_focus(Event::ListOpens, keys, list, window, cx);
      } else if keys || !this.tree_focus.is_focused(window) {
        // else it goes with the list, see `on_focus_lost`
        this.move_focus(Event::Closes, keys, Some(&this.nav_focus), window, cx);
      }
      this.redraw = true;
      cx.notify();
    });
  }

  /// Escape.
  fn close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    self.lay_out_by(window, cx, |this, window, cx| {
      if this.settings_open {
        return this.close_settings(true, window, cx);
      }
      if this.sync_open {
        this.sync_open = false;
        this.move_focus(Event::Closes, true, Some(&this.sync_focus), window, cx);
        this.redraw = true;
      } else if this.around.plan.list.is_over() {
        this.close_drawer();
        this.move_focus(Event::Closes, true, Some(&this.nav_focus), window, cx);
      } else {
        this.more = false;
      }
      cx.notify();
    });
  }

  fn toggle_more(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    self.lay_out_by(window, cx, |this, _, cx| {
      this.more = !this.more;
      cx.notify();
    });
  }

  fn pressure_index(&self) -> usize {
    let current = self.settings.pressure_response();
    PRESSURE_OPTIONS.iter().position(|o| o.response == current).unwrap_or(1)
  }

  fn focused_pressure_index(&self, window: &Window) -> Option<usize> {
    self.settings_option_focus.iter().position(|f| f.is_focused(window))
  }

  pub(super) fn focused_control_name(&self, window: &Window) -> Option<&'static str> {
    if self.sync_focus.is_focused(window) {
      return Some("sync");
    }
    if self.sync_close_focus.is_focused(window) {
      return Some("close_sync");
    }
    if self.touch_focus.is_focused(window) {
      return Some("touch");
    }
    if self.card_focus.iter().any(|f| f.is_focused(window)) {
      return Some("card");
    }
    if self.tree_focus.is_focused(window) {
      return Some("tree");
    }
    if self.settings_button_focus.is_focused(window) {
      return Some("settings_button");
    }
    if self.nav_focus.is_focused(window) {
      return Some("nav_button");
    }
    if let Some(i) = self.focused_pressure_index(window) {
      return Some(match PRESSURE_OPTIONS[i].response {
        Response::Off => "response:off",
        Response::Normal => "response:normal",
        Response::Strong => "response:strong",
      });
    }
    if self.focus.is_focused(window) {
      return Some("viewer");
    }
    None
  }

  fn dismiss_for_canvas(&mut self) {
    self.dismiss_settings();
    self.focus_canvas = true;
    self.redraw = true;
  }

  fn dismiss_settings(&mut self) {
    self.settings_open = false;
    self.settings_return_focus = None;
    *self.settings_panel.borrow_mut() = None;
    self.settings_items.borrow_mut().clear();
  }

  fn editing_text(&self) -> bool {
    self
      .doc
      .as_ref()
      .is_some_and(|d| d.editor.text_caret().is_some() && !self.commands.closes_text_box())
  }

  fn open_settings(&mut self, from_button: bool, window: &mut Window, cx: &mut Context<Self>) {
    if self.editing_text() {
      self.flush_commands(Some(window), None, cx);
      self.edit(cx, |e| e.text_blur());
    }
    self.sync_open = false;
    self.card.close();
    self.settings_open = true;
    self.settings_return_focus = if from_button {
      Some(self.settings_button_focus.clone())
    } else {
      window.focused(cx)
    };
    let first = &self.settings_option_focus[self.pressure_index()];
    self.move_focus(
      Event::SettingsOpen,
      window.last_input_was_keyboard(),
      Some(first),
      window,
      cx,
    );
    self.redraw = true;
    cx.notify();
  }

  fn close_settings(&mut self, keys: bool, window: &mut Window, cx: &mut Context<Self>) {
    let target = self.settings_return_focus.take();
    self.dismiss_settings();
    let back = target.filter(|opener| {
      // Settings can hide the tree for as long as they are open.
      if opener == &self.tree_focus {
        layout::plan(self.around_page(window)).list.shown()
          && self.doc.as_ref().is_some_and(|doc| !doc.tree.visible.is_empty())
      } else {
        opener.is_rendered(window)
      }
    });
    let back = back.as_ref().unwrap_or(&self.settings_button_focus);
    self.move_focus(Event::Closes, keys, Some(back), window, cx);
    self.redraw = true;
    cx.notify();
  }

  /// To the next control, or the one before. A panel that leaves nothing of the page beside it keeps it inside.
  fn tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
    let panel = if self.settings_open {
      &self.settings_focus
    } else {
      &self.sync_panel_focus
    };
    let covers = self.around.plan.panel == Spot::Whole && panel.is_rendered(window);
    loop {
      if back {
        window.focus_prev(cx);
      } else {
        window.focus_next(cx);
      }
      if !covers || panel.contains_focused(window, cx) {
        break;
      }
    }
    cx.notify();
  }

  /// Whether there is something to undo and to redo.
  fn history(&self) -> [bool; 2] {
    let editor = self.doc.as_ref().map(|d| &d.editor);
    editor.map_or([false; 2], |e| [e.can_undo(), e.can_redo()])
  }

  fn released_beside_canvas(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    if std::mem::take(&mut self.settings_closing) && self.settings_open {
      self.close_settings(false, window, cx);
    }
  }

  fn toggle_settings(&mut self, from_button: bool, window: &mut Window, cx: &mut Context<Self>) {
    let keys = window.last_input_was_keyboard();
    self.lay_out_by(window, cx, move |this, window, cx| {
      if this.settings_open {
        this.close_settings(keys, window, cx);
      } else {
        this.open_settings(from_button, window, cx);
      }
    });
  }

  fn set_pressure_response(&mut self, response: Response, cx: &mut Context<Self>) {
    self.settings.set_pressure_response(response);
    if let Some(doc) = &mut self.doc {
      self.settings.apply(&mut doc.editor);
    }
    self.sync_pen();
    self.settings_file.save(&self.settings);
    self.redraw = true;
    cx.notify();
  }

  fn update_summary(&mut self, read_only: bool) {
    self.summary = match self.opened {
      None => msg::no_notebook(self.lang).into(),
      Some(_) if read_only => format::store_error(self.lang, &StoreError::ReadOnly).into(),
      Some((pages, warnings, ms)) => language::loaded(self.lang, pages, warnings, ms).into(),
    };
  }

  fn set_language(&mut self, selected: Option<Lang>, window: &mut Window, cx: &mut Context<Self>) {
    self.lay_out_by(window, cx, move |this, _, cx| {
      set_choice(&mut this.settings, selected);
      this.settings_file.save(&this.settings);
      this.apply_language(cx);
    });
  }

  fn read_settings(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
    self.activation += 1;
    if !active {
      return;
    }
    let activation = self.activation;
    let revision = self.settings_file.revision;
    let read = self.settings_file.reader();
    cx.spawn_in(window, async move |this, cx| {
      let Some(prefs) = cx.background_executor().spawn(async move { read() }).await else {
        return;
      };
      let _ = this.update_in(cx, |this, window, cx| {
        if this.activation != activation {
          return;
        }
        this.lay_out_by(window, cx, move |this, window, cx| {
          if this.activation != activation {
            return;
          }
          if this.settings_file.revision != revision {
            // A local edit overtook the read. Queue a fresh one behind it.
            this.read_settings(true, window, cx);
            return;
          }
          if this.settings == prefs.settings && this.settings_file.appearance == prefs.appearance {
            return;
          }
          let language_changed = this.settings.language != prefs.settings.language;
          this.settings_file.accept(prefs);
          this.settings = prefs.settings;
          this.with_router(|router| router.apply_touch_settings(prefs.settings.touch, prefs.settings.pen_seen));
          if let Some(doc) = &mut this.doc {
            this.settings.apply(&mut doc.editor);
          }
          this.sync_pen();
          if language_changed {
            this.apply_language(cx);
          } else {
            this.redraw = true;
            cx.notify();
          }
        });
      });
    })
    .detach();
  }

  fn apply_language(&mut self, cx: &mut Context<Self>) {
    self.lang = choice(&self.settings).unwrap_or(self.system_lang);
    if let Some(doc) = &mut self.doc {
      doc.title_for(self.lang, self.selected);
    }
    if let Some(path) = self.loading.path() {
      self.loading_line = msg::loading_path(self.lang, &path.to_string_lossy()).into();
    }
    self.update_sync();
    self.update_summary(
      self
        .doc
        .as_ref()
        .and_then(|d| d.editor.store())
        .is_some_and(|s| s.is_read_only()),
    );
    self.failures.translate(self.lang);
    self.notices.translate(self.lang);
    self.redraw = true;
    cx.notify();
  }

  pub(super) fn text_size(&self) -> crate::settings::TextSize {
    #[cfg(gui_test)]
    if let Some(size) = automation::layout::text_size() {
      return size;
    }
    self.settings_file.appearance.text_size
  }

  pub(super) fn text_scale(&self) -> f32 {
    self.text_size().scale()
  }

  fn settings_panel(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
    let p = self.palette();
    let s = p.text_scale;
    let current = self.settings.pressure_response();
    let mut names = Vec::with_capacity(PRESSURE_OPTIONS.len());
    let mut options = Vec::with_capacity(PRESSURE_OPTIONS.len());
    for (i, opt) in PRESSURE_OPTIONS.iter().copied().enumerate() {
      let selected = opt.response == current;
      let focused = self.settings_option_focus[i].is_focused(window);
      names.push(format!("response:{}", opt.name));
      let [base, hover] = p.fills(selected);
      options.push(
        div()
          .id(("settings-response", i))
          .track_focus(&self.settings_option_focus[i])
          .role(gpui::Role::RadioButton)
          .aria_label(format::pressure(self.lang, opt.response))
          .aria_selected(selected)
          .w_full()
          .min_h(px(p.target))
          .px(px(10.0))
          .py(px(8.0))
          .rounded_md()
          .border_2()
          .border_color(if focused { rgb(p.accent) } else { rgba(0) })
          .bg(base)
          .hover(move |s| s.bg(hover))
          .cursor_pointer()
          .flex()
          .flex_col()
          .gap(px(2.0))
          .child(
            div()
              .flex()
              .items_center()
              .gap_2()
              .font_weight(gpui::FontWeight::SEMIBOLD)
              .child(
                div()
                  .size(px(14.0 * s))
                  .flex_none()
                  .rounded_full()
                  .border_2()
                  .border_color(rgb(if selected { p.on } else { p.muted }))
                  .flex()
                  .items_center()
                  .justify_center()
                  .when(selected, |d| {
                    d.child(div().size(px(6.0 * s)).rounded_full().bg(rgb(p.on)))
                  }),
              )
              .child(format::pressure(self.lang, opt.response)),
          )
          .child(
            div()
              .pl(px(22.0 * s))
              .text_xs()
              .text_color(rgb(if selected { p.on } else { p.muted }))
              .child(format::pressure_description(self.lang, opt.response)),
          )
          .map(|d| {
            #[cfg(gui_test)]
            let d = {
              let key = format!("response:{}", opt.name); // i18n-ok: control id
              // its name is shorter than any of its words
              let words = format::pressure_description(self.lang, opt.response);
              automation::layout::button(d, key, 2., automation::layout::Text::Wraps(words, 20. + 22. * s, 0.75))
            };
            d
          })
          .on_press(
            format_args!("response:{}", opt.name),
            cx.listener(move |this, _, window, cx| {
              this.set_pressure_response(opt.response, cx);
              window.focus(&this.settings_option_focus[i], cx);
            }),
          ),
      );
    }
    let selected = choice(&self.settings);
    let languages = std::iter::once((None, "system", msg::language_system(self.lang)))
      .chain(LANGUAGES.iter().map(|&(lang, tag, name)| (Some(lang), tag, name)));
    let buttons = languages.map(|(lang, tag, name)| {
      p.wraps(p.toggle(tag, name, lang == selected))
        .map(|d| {
          #[cfg(gui_test)]
          let d = {
            let key = format!("language:{tag}"); // i18n-ok: control id
            automation::layout::button(d, key, 2., automation::layout::Text::Wraps(name, 14., 1.))
          };
          d
        })
        .tab_index(7)
        .on_press(
          format_args!("language:{tag}"),
          cx.listener(move |this, _, window, cx| this.set_language(lang, window, cx)),
        )
    });
    let panel_bounds = self.settings_panel.clone();
    let item_bounds = self.settings_items.clone();
    div()
      .id("settings-panel")
      .track_focus(&self.settings_focus)
      .relative()
      .size_full()
      .child(bounds_probe(panel_bounds))
      .child(
        div()
          .id("settings-scroll")
          .size_full()
          .overflow_y_scroll()
          .border_l_1()
          .border_color(rgb(p.line))
          .px(px(10.0))
          .py(px(6.0))
          .flex()
          .flex_col()
          .gap_3()
          .child(
            div()
              .font_weight(gpui::FontWeight::SEMIBOLD)
              .text_size(px(16. * s))
              .child(msg::settings(self.lang)),
          )
          .child(self.appearance_controls(cx))
          .when_some(self.host.pen_input(), |d, pen| {
            let current_touch = pen.router.borrow().mode();
            d.child(
              div()
                .flex()
                .flex_none()
                .flex_col()
                .gap_1()
                .child(msg::touch(self.lang))
                .child(
                  div().flex().flex_wrap().gap_1().children(
                    [
                      (TouchMode::Auto, "settings-touch-auto"),
                      (TouchMode::Draw, "settings-touch-draw"),
                      (TouchMode::Pan, "settings-touch-pan"),
                    ]
                    .map(|(mode, id)| {
                      p.wraps(p.toggle(id, format::touch_mode_label(self.lang, mode), current_touch == mode))
                        .map(|d| {
                          #[cfg(gui_test)]
                          let d = {
                            let name = format::touch_mode_label(self.lang, mode);
                            automation::layout::button(d, id, 2., automation::layout::Text::Wraps(name, 14., 1.))
                          };
                          d
                        })
                        .tab_index(7)
                        .on_press(id, cx.listener(move |this, _, _, cx| this.set_touch_mode(mode, cx)))
                    }),
                  ),
                ),
            )
          })
          .child(
            div()
              .flex()
              .flex_col()
              .gap(px(6.0))
              .child(
                div()
                  .font_weight(gpui::FontWeight::SEMIBOLD)
                  .child(msg::pen_pressure(self.lang)),
              )
              .child(
                div()
                  .flex()
                  .flex_col()
                  .gap(px(6.0))
                  .on_children_prepainted(move |b, _, _| {
                    *item_bounds.borrow_mut() = names.iter().cloned().zip(b).collect()
                  })
                  .children(options),
              ),
          )
          .child(
            div()
              .flex()
              .flex_none()
              .flex_col()
              .gap_1()
              .child(msg::language(self.lang))
              .child(
                div()
                  .flex()
                  .flex_wrap()
                  .gap_1()
                  .when_some(self.language_items.clone(), |row, items| {
                    row.on_children_prepainted(move |bounds, _, _| *items.borrow_mut() = bounds)
                  })
                  .children(buttons),
              ),
          )
          .child(self.shortcut_list()),
      )
  }

  fn sync_panel(&self, cx: &Context<Self>) -> impl IntoElement {
    let p = self.palette();
    let failure = self
      .writes
      .failure()
      .or_else(|| self.waiting.as_ref().map(|(why, _)| why))
      .map(|why| why.get(self.lang));
    let rows = self
      .sync
      .as_ref()
      .map(|s| {
        format::sync_detail_lines(
          self.lang,
          s,
          self
            .doc
            .as_ref()
            .and_then(|d| d.editor.store())
            .and_then(|s| s.header_error())
            .as_ref(),
          self.sync_label.write,
          failure.as_deref(),
        )
      })
      .unwrap_or_default();
    let summary = self.sync.as_ref().map_or_else(
      || msg::sync_import(self.lang).to_string(),
      |s| format::sync_summary(self.lang, s),
    );
    let state = self.shown_sync_state();
    let summary = if self.sync_label.write.explains(state) || state == oxnote_store::SyncState::Paused {
      self.sync_label.tooltip.to_string()
    } else {
      summary
    };
    let actions = self.sync_actions();
    let show_seen = actions.contains(&oxnote_ui::menus::SyncAction::MarkSeen);
    let show_retry = actions.contains(&oxnote_ui::menus::SyncAction::Retry);
    div()
      .id("sync-panel")
      .track_focus(&self.sync_panel_focus)
      .map(|d| {
        #[cfg(gui_test)]
        let d = automation::layout::region(d, "sync-panel"); // i18n-ok: control id
        d
      })
      .size_full()
      .overflow_y_scroll()
      .border_l_1()
      .border_color(rgb(p.line))
      .p_2()
      .flex()
      .flex_col()
      .gap_1()
      .child(
        div()
          .flex()
          .flex_none()
          .items_center()
          .child(
            div()
              .flex_1()
              .text_size(px(16. * p.text_scale))
              .font_weight(gpui::FontWeight::SEMIBOLD)
              .child(msg::sync(self.lang)),
          )
          .child(hints::hinted(
            p.button("close-sync", "")
              .aria_label(msg::close_sync(self.lang))
              .track_focus(&self.sync_close_focus)
              .size(px(p.target))
              .px_0()
              .mt(px(-8.))
              .mr(px(-8.))
              .on_press(
                "close-sync:0",
                cx.listener(|this, _, window, cx| this.toggle_sync(window, cx)),
              ),
            ("close-sync", 0),
            msg::close_sync(self.lang),
            None,
            (Side::Below, 2.),
            cx,
          )),
      )
      .child(div().pb_1().child(summary))
      .when(show_seen || show_retry, |d| {
        d.child(
          div()
            .flex()
            .flex_wrap()
            .gap_1()
            .pb_1()
            .when(show_seen, |row| {
              row.child(
                p.wraps(p.button("sync-panel-seen", msg::sync_mark_seen(self.lang)))
                  .map(|d| {
                    #[cfg(gui_test)]
                    let d = {
                      let key = "sync-panel-seen"; // i18n-ok: control id
                      let name = msg::sync_mark_seen(self.lang);
                      automation::layout::button(d, key, 1., automation::layout::Text::Wraps(name, 14., 1.))
                    };
                    d
                  })
                  .border_1()
                  .border_color(rgb(p.line))
                  .on_press(
                    "sync-panel-seen",
                    cx.listener(|this, _, _, cx| this.mark_conflicts_seen(cx)),
                  ),
              )
            })
            .when(show_retry, |row| {
              row.child(
                p.wraps(p.button("sync-panel-retry", msg::sync_retry_now(self.lang)))
                  .map(|d| {
                    #[cfg(gui_test)]
                    let d = {
                      let key = "sync-panel-retry"; // i18n-ok: control id
                      let name = msg::sync_retry_now(self.lang);
                      automation::layout::button(d, key, 1., automation::layout::Text::Wraps(name, 14., 1.))
                    };
                    d
                  })
                  .border_1()
                  .border_color(rgb(p.line))
                  .on_press(
                    "sync-panel-retry",
                    cx.listener(|this, _, _, cx| this.retry_sync_now(cx)),
                  ),
              )
            }),
        )
      })
      .child(
        div()
          .text_color(rgb(p.muted))
          .child(self.paused.clone().unwrap_or_else(|| self.status())),
      )
      .children(rows.into_iter().map(|r| {
        div()
          .text_color(rgb(match r.level {
            oxnote_store::Level::Problem => p.warning,
            oxnote_store::Level::Ok => p.muted,
            oxnote_store::Level::Info => p.text,
          }))
          .child(r.text)
      }))
  }

  /// Reads what other devices wrote into the notebook folder (a sync client delivers their logs), every 2 s while
  /// this notebook is open; changes show like local ones. The files are compared as a whole in the background, which
  /// the next look does not wait for: a slow share can take long.
  fn watch_folder(&mut self, cx: &mut Context<Self>) {
    self.watch += 1;
    let id = self.watch;
    cx.spawn(async move |this, cx| {
      let mut comparing: Option<gpui::Task<()>> = None;
      let mut pause = LOOK;
      let (mut looked, mut took) = (Instant::now(), Duration::ZERO);
      loop {
        cx.background_executor().timer(pause).await;
        let busy = comparing.as_ref().is_some_and(|t| !t.is_ready());
        #[cfg(gui_test)]
        let waited = pause;
        pause = LOOK;
        let check = this.update(cx, |this, cx| {
          if this.watch != id {
            return None;
          }
          let doc = this.doc.as_mut()?;
          if doc.editor.is_read_only() {
            return None;
          }
          // a gesture in progress finishes first, but who writes without a pause must not put the look off for long
          if this.inking || !this.commands.is_empty() {
            if took < quick_look() || looked.elapsed() >= LOOK_AT_LATEST {
              pause = LOOK / 10;
            }
            #[cfg(gui_test)]
            {
              this.looks.0 += 1;
            }
            return Some(None);
          }
          looked = Instant::now();
          let (changed, unread) = this.look_at_folder(cx);
          took = looked.elapsed();
          #[cfg(gui_test)]
          if changed {
            this.looks.1 = waited;
          }
          let doc = this.doc.as_mut()?;
          let writable = doc.editor.store().map(|s| s.writable());
          let check = doc.editor.store().filter(|_| !busy).and_then(Store::prepare_check);
          if sync_panel::needs_update(this.sync.as_ref(), writable, changed, unread, this.sync_open) {
            this.update_sync();
            cx.notify();
          }
          if this.last_edit.elapsed() >= idle_flush() && this.flush_backoff.due(Instant::now()) {
            this.flush_snapshot(cx);
          }
          Some(check)
        });
        let Ok(Some(check)) = check else { break };
        if let Some(job) = check {
          let checked = cx.background_executor().spawn(async move {
            if let Some(delay) = compare_delay() {
              std::thread::sleep(delay);
            }
            job.run()
          });
          let this = this.clone();
          comparing = Some(cx.spawn(async move |cx| {
            let checked = checked.await;
            let _ = this.update(cx, |this, cx| {
              if this.watch == id
                && let Some(store) = this.doc.as_mut().and_then(|d| d.editor.store_mut())
                && store.finish_check(checked)
              {
                this.update_sync();
                cx.notify();
              }
            });
          }));
        }
      }
    })
    .detach();
  }

  /// Reads what others wrote and stores what waits. Whether something came, and whether it failed.
  fn look_at_folder(&mut self, cx: &mut Context<Self>) -> (bool, bool) {
    let Some(doc) = &mut self.doc else {
      return (false, false);
    };
    let kept = doc.editor.has_pending_input();
    let refreshed = doc.editor.refresh();
    let waits = doc.editor.has_pending_input();
    let dropped = self.tell_dropped();
    // an error does not tell whether reading or writing failed
    let concerns_work = waits || kept && !dropped;
    let done = (matches!(refreshed, Ok(n) if n > 0), refreshed.is_err());
    if self.waiting.is_some() || self.close_error.is_some() {
      self.look_what_waits();
      cx.notify();
    }
    match refreshed {
      Ok(n) => {
        self.refreshed(None);
        if n > 0 {
          self.rebuild_tree(cx);
          self.apply_delta(cx);
        }
      }
      Err(e) if failed(&e) == Failed::Paused => self.refreshed(None),
      Err(e) if concerns_work => {
        self.refreshed(None);
        self.edit_failed(&e, None);
      }
      Err(e) => self.refreshed(Some(Text::new(|l| format::editor_error(l, &e)))),
    }
    self.track_writes(cx);
    done
  }

  /// Says what another device deleted the text box or page of before it was stored. No call into the editor fails for it.
  fn tell_dropped(&mut self) -> bool {
    let Some(doc) = &mut self.doc else { return false };
    let dropped = doc.editor.take_dropped();
    let Some(message) = format::dropped(Lang::En, dropped) else {
      return false;
    };
    eprintln!("{message}");
    self.lose(Text::new(|l| format::dropped(l, dropped).expect("nonempty")));
    true
  }

  fn refreshed(&mut self, error: Option<Text>) {
    if self.refresh_error != error
      && let Some(e) = &error
    {
      self.fail(e.clone());
    }
    self.refresh_error = error;
  }

  /// The tree after other devices added, renamed or removed pages. The open page stays open, also while the log that has
  /// it is away; if it was deleted, the first one follows, or an empty canvas.
  fn rebuild_tree(&mut self, cx: &mut Context<Self>) {
    let Some(doc) = &mut self.doc else { return };
    doc.index = doc.editor.index();
    doc.tree.rebuild(&doc.index);
    let page = doc.editor.page_id();
    if page.is_some() {
      self.selected = page;
      doc.title_for(self.lang, page);
    } else if let Some(first) = tree::pages(&doc.index).first().copied() {
      self.select(Some(first), cx);
    } else {
      self.selected = None;
      doc.title_for(self.lang, None);
      if !self.blank {
        self.clear_canvas();
      }
    }
  }

  fn save_doc(&mut self) -> Result<(), Text> {
    let saved = self.save_edits();
    self.tell_dropped();
    if !self.reading.is_empty() {
      return Err(Text::new(|l| {
        let names = &self
          .reading
          .iter()
          .map(|(_, names)| names.get(l))
          .collect::<Vec<_>>()
          .join(", ");
        match &saved {
          Ok(()) => msg::reading(l, names),
          Err(e) => msg::save_reading(
            l,
            msg::SaveReading {
              error: &e.get(l),
              names,
            },
          ),
        }
      }));
    }
    saved?;
    self.close_error = None;
    Ok(())
  }

  fn save_edits(&mut self) -> Result<(), Text> {
    if let Some(doc) = &mut self.doc {
      if let Err(e) = doc.editor.text_blur() {
        return Err(Text::new(|l| msg::text_not_saved(l, &format::editor_error(l, &e))));
      }
      if doc.editor.has_pending_input() {
        return Err(Text::new(|l| {
          let why = sync_panel::edit_refusal(l, doc.editor.store())
            .or_else(|| self.waiting.as_ref().map(|(cause, _)| format!("{}.", cause.get(l))))
            .unwrap_or_else(|| format::editor_error(l, &EditorError::NotStored));
          msg::changes_not_saved(l, &why)
        }));
      }
    }
    Ok(())
  }

  /// Everything of the open notebook is saved, or it stays open and the user may give that up ([`Viewer::give_up`]).
  fn close_doc(&mut self, closing: Closing, cx: &mut Context<Self>) -> Result<(), String> {
    let losses = self.losses;
    // input still queued and a stroke in progress belong to the page they were made on
    self.drain_pen(cx);
    self.cancel_text();
    self.pointer_up(cx);
    self.pen_state().forget_stroke();
    self.flush_commands(None, None, cx);
    let mut saved = self.save_doc();
    if saved.is_err() {
      // it may be possible again since the last look
      self.look_at_folder(cx);
      saved = self.save_doc();
    }
    // what was made last is lost: said before the window is gone, the next try closes
    if saved.is_ok() && self.losses != losses {
      saved = Err(Text::new(|l| msg::save_failed(l).into()));
    }
    if let Err(e) = saved {
      // the editor shows the stroke that ended here; the pen may still be down
      if let Some(pen) = self.host.pen_input() {
        pen.forget_stroke();
      }
      let message = Text::new(|l| msg::close_failed(l, &e.get(l)));
      eprintln!("{}", message.get(Lang::En));
      self.closing = Some(closing);
      self.at_stake = Some(self.made_by_now());
      self.close_error = Some(message.clone());
      cx.notify();
      return Err(message.get(self.lang).to_string());
    }
    Ok(())
  }

  /// Lets go of the open notebook, which finishes its writes in the background; false if it has to stay open.
  fn close_for_open(&mut self, path: PathBuf, cx: &mut Context<Self>) -> bool {
    if let Err(message) = self.close_doc(Closing::Open(path), cx) {
      if let Some(a) = &mut self.automation {
        a.opened(crate::automation::protocol::Response::err(message));
      }
      return false;
    }
    self.release_doc(cx);
    true
  }

  fn made_by_now(&self) -> Made {
    (self.made, self.doc.as_ref().map_or(0, |d| d.editor.text_edits()))
  }

  /// The user closes the notebook all the same, and what they were asked about is lost. If they made more since then, or
  /// that is saved by now, this is one more try to close: it loses nothing without asking.
  fn give_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let Some(closing) = self.closing.take() else { return };
    if decide_give_up(&mut ViewerGiveUp { viewer: self, cx }) {
      self.close_error = None;
      self.release_doc(cx);
    }
    match closing {
      Closing::Window => {
        self.try_shutdown(window, cx);
      }
      Closing::Open(path) => self.open(path, cx),
    }
    cx.notify();
  }

  fn release_doc(&mut self, cx: &mut Context<Self>) {
    self.waits_no_more();
    self.writes.close();
    self.pending_timer = None;
    self.card.close();
    self.presented = Default::default();
    self.reading.clear();
    self.draining.retain(|task| !task.is_ready());
    if let Some(mut doc) = self.doc.take() {
      self.draining.push(cx.background_executor().spawn(async move {
        doc.finish_writes().await;
        drop(doc);
      }));
      self.clear_canvas();
      self.watch += 1;
    }
  }

  /// Whether the empty canvas says that a page is coming.
  fn awaits_page(&self) -> bool {
    // asked in every frame: not `Editor::page`, which copies all the ink
    let open = |d: &Doc| {
      d.editor
        .page_id()
        .is_some_and(|id| d.editor.meta().pages.contains_key(&id))
    };
    self.blank && (self.doc.as_ref().is_some_and(open) || self.loading.path().is_some())
  }

  /// The notebook closed or lost its last page. Release the canvas data and discard pending work.
  fn clear_canvas(&mut self) {
    self.blank = true;
    self.cancel_text();
    self.pen_state().forget_stroke();
    self.sync_pen();
    self.drop_for_pause();
    self.ready = None;
    self.since_prepare.clear();
    self.changed_since.clear();
    self.generation += 1;
    self.wanted.store(self.generation, Ordering::Relaxed);
    self.host.with_canvas(&mut |device, queue, canvas| {
      canvas.clear_notebook();
      canvas.set_wet(device, queue, &[]);
    });
    self.still = None;
    self.pdf_tiles = PdfTiles::default();
    self.image_worker = ImageWorker::default();
    self.image_queue = WorkQueue::default();
    self.set_page_bounds(None);
    self.redraw = true;
  }

  /// The task stays with its document so close can drain it even if the foreground callback never runs.
  fn flush_snapshot(&mut self, cx: &mut Context<Self>) {
    let Some(doc) = &mut self.doc else { return };
    if doc.saving.is_some() {
      doc.save_again = true;
      return;
    }
    let Some(job) = doc.editor.store().and_then(Store::prepare_snapshot) else {
      return;
    };
    doc.saving = Some(cx.background_executor().spawn(async move { job.write() }));
    let watch = self.watch;
    cx.spawn(async move |this, cx| {
      std::future::poll_fn(|waker| {
        this
          .update(cx, |this, cx| {
            use std::task::Poll;
            if this.watch != watch {
              return Poll::Ready(());
            }
            let Some(doc) = &mut this.doc else {
              return Poll::Ready(());
            };
            let Some(task) = &mut doc.saving else {
              return Poll::Ready(());
            };
            let Poll::Ready(saved) = std::pin::Pin::new(task).poll(waker) else {
              return Poll::Pending;
            };
            doc.saving = None;
            let again = std::mem::take(&mut doc.save_again);
            match doc.editor.store_mut().map_or(Ok(()), |s| s.finish_snapshot(saved)) {
              Ok(()) => {
                this.flush_backoff.succeeded();
                if again {
                  this.flush_snapshot(cx);
                }
              }
              Err(e) => {
                this.fail(Text::new(|l| msg::cache_write(l, &format::store_error(l, &e))));
                this.flush_backoff.failed(Instant::now());
              }
            }
            cx.notify();
            Poll::Ready(())
          })
          .unwrap_or(std::task::Poll::Ready(()))
      })
      .await;
    })
    .detach();
  }

  /// Reads the pages before and after the selected one from the snapshot cache on the background executor, so
  /// switching to them reads nothing on the UI thread.
  fn prefetch_neighbours(&mut self, cx: &mut Context<Self>) {
    let (Some(doc), Some(id)) = (&self.doc, self.selected) else {
      return;
    };
    let Some(root) = doc
      .editor
      .store()
      .and_then(|s| s.cache())
      .map(|c| c.root().to_path_buf())
    else {
      return;
    };
    let pages = tree::pages(&doc.index);
    let Some(i) = pages.iter().position(|p| *p == id) else {
      return;
    };
    let neighbours = [pages.get(i + 1), i.checked_sub(1).and_then(|j| pages.get(j))];
    let specs: Vec<_> = neighbours
      .into_iter()
      .flatten()
      .filter_map(|p| Some((*p, doc.editor.prefetch_page_spec(*p)?)))
      .collect();
    if specs.is_empty() {
      return;
    }
    let job = cx.background_executor().spawn(async move {
      specs
        .into_iter()
        .filter_map(|(page, (file, hash))| {
          let path = file.split('/').fold(root.clone(), |p, c| p.join(c));
          let bytes = std::fs::read(path).ok()?;
          Some((page, Store::<FsStorage, FsStorage>::decode_cached_page(&bytes, hash)?))
        })
        .collect::<Vec<_>>()
    });
    self.prefetch_jobs += 1;
    cx.spawn(async move |this, cx| {
      let read = job.await;
      let _ = this.update(cx, |this, _| {
        this.prefetch_jobs -= 1;
        if let Some(doc) = &mut this.doc {
          for (page, data) in read {
            doc.editor.insert_prefetched_page(page, data);
          }
        }
      });
    })
    .detach();
  }

  /// The selected PDF pages as (document, source index), and the rest of the selection.
  fn split_selection(&self) -> (Vec<(DocumentId, u32)>, Vec<Item>) {
    let Some(doc) = &self.doc else {
      return (Vec::new(), Vec::new());
    };
    let state = doc.editor.meta();
    let mut pages = Vec::new();
    let mut rest = Vec::new();
    for item in doc.editor.selection() {
      let page = match item {
        Item::Block(b) => doc.editor.block(*b).and_then(|b| match b.content {
          BlockContent::PdfPage(p) => Some(p.page),
          _ => None,
        }),
        Item::Stroke(..) => None,
      };
      let index = page.and_then(|r| {
        let d = state.documents.iter().find(|d| d.id == r.document)?;
        Some((d.id, d.page(r.page)?.source_index))
      });
      match index {
        Some(p) => pages.push(p),
        None => rest.push(*item),
      }
    }
    (pages, rest)
  }

  /// Delete: PDF pages are hidden with their annotations (undo shows them again), everything else is deleted.
  /// Returns whether anything was selected to delete.
  fn delete_selected_inner(&mut self, cx: &mut Context<Self>) -> bool {
    let (mut pages, rest) = self.split_selection();
    if pages.is_empty() && rest.is_empty() {
      return false;
    }
    if self.refuse_paused(cx) {
      return false;
    }
    pages.sort();
    // consecutive pages of one document become one range
    let mut ranges: Vec<(DocumentId, std::ops::Range<u32>)> = Vec::new();
    for (d, i) in pages {
      match ranges.last_mut() {
        Some((ld, r)) if *ld == d && r.end == i => r.end += 1,
        _ => ranges.push((d, i..i + 1)),
      }
    }
    let result = self.with_editor(|e| {
      e.clear_selection();
      for (d, r) in ranges {
        e.delete_pdf_pages(d, r)?;
      }
      if rest.is_empty() {
        return Ok(());
      }
      e.select(rest);
      e.delete_selection()
    });
    if let Some(result) = result {
      self.made += 1;
      self.edit_ended(result, Some(&msg::not_deleted));
    }
    true
  }

  /// Replaces the PDF of the selected PDF page with a newer version: matched pages keep their annotations, removed
  /// ones are hidden, new ones are inserted after their predecessor.
  fn prompt_replace_pdf(&mut self, cx: &mut Context<Self>) {
    if self.refuse_paused(cx) {
      return;
    }
    let Some((document, _)) = self.split_selection().0.first().copied() else {
      self.feedback(Text::new(|l| msg::select_pdf(l).into()));
      cx.notify();
      return;
    };
    if self.asks("replace-pdf") {
      return;
    }
    let watch = self.watch;
    let paths = cx.prompt_for_paths(PathPromptOptions {
      files: true,
      directories: false,
      multiple: false,
      prompt: None,
    });
    cx.spawn(async move |this, cx| {
      let Ok(Ok(Some(mut paths))) = paths.await else { return };
      let Some(path) = paths.pop() else { return };
      let _ = this.update(cx, |this, cx| this.replace_pdf_by(document, path, watch, cx));
    })
    .detach();
  }

  /// `watch`: the notebook the document is in, also if a copy of it is open by now. The page may be another one: the
  /// document stays where it is.
  fn replace_pdf_by(&mut self, document: DocumentId, path: PathBuf, watch: u64, cx: &mut Context<Self>) {
    // chosen in the dialog for a notebook that is closed by now: nothing here waits for it
    let reading = (self.watch == watch).then(|| self.reads(file_name(&path).into()));
    let read = cx.background_executor().spawn(async move {
      let bytes = read_input(&path);
      (path, bytes)
    });
    cx.spawn(async move |this, cx| {
      let (path, bytes) = read.await;
      let _ = this.update(cx, |this, cx| {
        this.reading.retain(|(id, _)| Some(*id) != reading);
        match bytes {
          _ if this.watch != watch => {
            let name = file_name(&path);
            this.lose(Text::new(|l| msg::replace_closed(l, &name)));
          }
          Ok(bytes) => this.replace_pdf(document, bytes, cx),
          Err(e) => this.fail(format!("{}: {e}", path.display()).into()),
        }
        this.look_what_waits();
        cx.notify();
      });
    })
    .detach();
  }

  fn replace_pdf(&mut self, document: DocumentId, bytes: Vec<u8>, cx: &mut Context<Self>) {
    self.flush_commands(None, None, cx);
    let Some(doc) = &self.doc else { return };
    // the plan reads both PDFs' text; fine for lecture-sized files on the UI thread, a worker later for huge ones
    let plan = match doc.editor.replace_pdf_plan(document, bytes) {
      Ok(plan) => plan,
      Err(e) => {
        self.edit_failed(&e, Some(&msg::pdf_not_replaced));
        cx.notify();
        return;
      }
    };
    let (same, changed, new, removed) = plan.plan.counts();
    if self.command(cx, msg::pdf_not_replaced, |e| e.apply_replace(&plan, true)) {
      self.feedback(Text::new(|l| {
        msg::pdf_replaced(
          l,
          msg::PdfReplaced {
            same: same as u64,
            changed: changed as u64,
            added: new as u64,
            removed: removed as u64,
          },
        )
      }));
    }
  }

  fn tool_button(&self, s: &chrome::DockState, tool: Option<Tool>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let id = match tool {
      None => "t-hand",
      Some(Tool::Pen) => "t-pen",
      Some(Tool::Pencil) => "t-pencil",
      Some(Tool::Highlighter) => "t-marker",
      Some(Tool::Eraser) => "t-eraser",
      Some(Tool::Lasso) => "t-lasso",
      Some(Tool::Text) => "t-text",
    };
    let label = format::tool(s.lang, tool);
    let compact = s.labels == Labels::Icons;
    let index = TOOLS.iter().position(|t| *t == tool).unwrap();
    let scale = s.text_size.scale();
    let button = Palette::new(s.light, s.finger, scale)
      .toggle(
        id,
        if tool == Some(Tool::Eraser) && s.shown != s.tool {
          if compact { "*" } else { msg::tool_temp(s.lang) }
        } else if compact {
          ""
        } else {
          label
        },
        s.shown == tool,
      )
      .aria_label(if tool == Some(Tool::Eraser) && s.shown != s.tool {
        msg::temporary_eraser(s.lang)
      } else {
        label
      })
      .when(tool == Some(Tool::Eraser), |d| {
        d.w(px((if compact { 44. } else { 84. }) * scale))
      })
      .when(s.place != Dock::Top, |d| d.w(px(92. * scale)))
      .track_focus(&self.strip.focus[index])
      .on_press(
        format_args!("{id}:0"),
        cx.listener(move |this, _, _, cx| this.choose_tool(tool, cx)),
      );
    let action = tool.map_or(Action::Hand, Action::of_tool);
    hints::hinted(
      button,
      (id, 0),
      label,
      Some(action),
      (chrome::hint_side(s.place), 2.),
      cx,
    )
  }

  /// The commands that `plan` puts into the title bar, or those of the row that More opens. `keys`: of that row, whether
  /// it has room for the keys at the right. Without them a tooltip tells.
  fn commands(
    &self,
    plan: &Plan,
    keys: Option<bool>,
    history: [bool; 2],
    cx: &mut Context<Self>,
  ) -> impl IntoElement + use<> {
    let all = Command::ALL.into_iter();
    let here = all.filter(|c| (plan.command(*c) == Labels::More) == keys.is_some());
    div()
      .id("commands")
      .flex()
      .flex_none()
      .when(keys.is_some(), |d| d.w_full())
      .items_center()
      .flex_wrap()
      .min_w_0()
      .children(here.filter_map(|c| {
        let named = keys.is_some() || plan.command(c) == Labels::Named;
        self.command_button(c, named, keys.is_some(), keys == Some(true), history, cx)
      }))
  }

  /// `None` for what the desktop does not have: it saves by itself.
  fn command_button(
    &self,
    command: Command,
    named: bool,
    in_more: bool,
    shows_keys: bool,
    [undo, redo]: [bool; 2],
    cx: &mut Context<Self>,
  ) -> Option<gpui::Stateful<gpui::Div>> {
    type Run = fn(&mut Viewer, &mut Window, &mut Context<Viewer>);
    let (p, lang) = (self.palette(), self.lang);
    let (id, label, action, on, run): (&'static str, &'static str, Option<Action>, bool, Run) = match command {
      Command::OpenFolder => {
        let run: Run = |this, _, cx| this.prompt_open(true, cx);
        (
          "open-folder",
          msg::cmd_open_folder(lang),
          Some(Action::OpenFolder),
          true,
          run,
        )
      }
      Command::OpenFile => {
        let run: Run = |this, _, cx| this.prompt_open(false, cx);
        ("open-file", msg::cmd_open_file(lang), Some(Action::OpenFile), true, run)
      }
      Command::Insert => ("insert", msg::cmd_insert(lang), None, true, |this, _, cx| {
        this.prompt_insert(cx)
      }),
      Command::ReplacePdf => {
        let run: Run = |this, _, cx| this.prompt_replace_pdf(cx);
        ("replace-pdf", msg::cmd_replace_pdf(lang), None, true, run)
      }
      Command::Save => return None,
      Command::Undo => {
        let run: Run = |this, _, cx| this.queue_undo(false, cx);
        ("undo", msg::cmd_undo(lang), Some(Action::Undo), undo, run)
      }
      Command::Redo => {
        let run: Run = |this, _, cx| this.queue_redo(false, cx);
        ("redo", msg::cmd_redo(lang), Some(Action::Redo), redo, run)
      }
      Command::FitWidth => {
        let run: Run = |this, window, cx| {
          this.fit_width(window);
          cx.notify();
        };
        ("fit", msg::cmd_fit_width(lang), Some(Action::FitWidth), true, run)
      }
    };
    let text = if named { label } else { "" };
    let button = if on { p.button(id, text) } else { p.off(id, text) }.aria_label(label);
    let button = if in_more { p.wraps(button) } else { button };
    let button = if shows_keys {
      let keys = action.and_then(hints::keys_of);
      let button = hints::says_keys(button, keys)
        .children(keys.map(|keys| p.key_caps(lang, keys).opacity(if on { 1. } else { chrome::OFF })));
      #[cfg(gui_test)]
      let button = {
        let key = format!("{id}:0"); // i18n-ok: control id
        let (caps, around) = keys.map_or_else(Default::default, |keys| Palette::caps_text(lang, keys, p.text_scale));
        // the padding, and the gap before the keys
        let beside = if keys.is_some() { 18. + around } else { 14. };
        let text = [label, &caps].concat();
        automation::layout::button(button, key, 2., automation::layout::Text::Line(&text, beside))
      };
      button
    } else {
      hints::hinted(button, (id, 0), label, action, (Side::Below, 2.), cx)
    };
    Some(button.when(on, |d| {
      d.on_press(
        format_args!("{id}:0"), // i18n-ok: control id
        cx.listener(move |this, _, window, cx| run(this, window, cx)),
      )
    }))
  }

  /// The tools and what the pen has to choose, in one row or column. What does not fit scrolls, by the wheel and by two
  /// buttons at its end.
  fn pen_row(&self, s: &chrome::DockState, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let scale = s.text_size.scale();
    let (p, focus) = (Palette::new(s.light, s.finger, scale), &self.strip.focus[TOOLS.len()..]);
    let side = s.place != Dock::Top;
    let tips = chrome::hint_side(s.place);
    let mut names = Vec::new();
    let mut items = Vec::new();
    if let Some((tool, chosen)) = s.pen {
      let presets = Presets::of(tool);
      for (i, color) in presets.colors.iter().copied().enumerate() {
        names.push(format!("color:{}", color.name));
        let c = color.color;
        let ring = if chosen.color == color { p.accent } else { p.panel };
        items.push(
          hints::hinted(
            div()
              .id(("color", i))
              .track_focus(&focus[i])
              .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
              .role(gpui::Role::Button)
              .aria_label(format::color(s.lang, color))
              .aria_selected(chosen.color == color)
              .flex_none()
              .size(px(p.target))
              .flex()
              .items_center()
              .justify_center()
              .rounded(px(size::RADIUS))
              .border_2()
              .border_color(rgba(0))
              .focus_visible(move |s| s.border_color(rgb(p.accent)))
              .hover(move |s| s.bg(rgb(p.hover)))
              .cursor_pointer()
              .child(
                div()
                  .p(px(2.0))
                  .border_2()
                  .border_color(rgb(ring))
                  .rounded_full()
                  .child(
                    div()
                      .size(px(18.0 * scale))
                      .rounded_full()
                      .border_1()
                      .border_color(rgb(p.edge))
                      .bg(rgb(u32::from_be_bytes([0, c.r, c.g, c.b]))),
                  ),
              )
              .on_press(
                format_args!("color:{i}"),
                cx.listener(move |this, _, _, cx| this.set_tool_settings(tool, |t| t.color = color, cx)),
              ),
            ("color", i),
            format::color(s.lang, color),
            None,
            (tips, 2.),
            cx,
          )
          .into_any_element(),
        );
      }
      for (i, width) in presets.widths_mm.iter().copied().enumerate() {
        let selected = chosen.width_mm == width;
        let [base, hover] = p.fills(selected);
        names.push(format!("width:{width}"));
        items.push(
          hints::hinted(
            div()
              .id(("width", i))
              .track_focus(&focus[presets.colors.len() + i])
              .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
              .role(gpui::Role::Button)
              .aria_label(format::width(s.lang, width))
              .aria_selected(selected)
              .flex_none()
              .border_2()
              .border_color(rgba(0))
              .focus_visible(move |s| s.border_color(rgb(p.accent)))
              .size(px(p.target))
              .flex()
              .items_center()
              .justify_center()
              .rounded_md()
              .cursor_pointer()
              .bg(base)
              .hover(move |s| s.bg(hover))
              .child(
                div()
                  .size(px(16.0 * scale * presets.dot(width)))
                  .rounded_full()
                  .bg(rgb(if selected { p.on } else { p.muted })),
              )
              .on_press(
                format_args!("width:{i}"),
                cx.listener(move |this, _, _, cx| this.set_tool_settings(tool, |t| t.width_mm = width, cx)),
              ),
            ("width", i),
            format::width(s.lang, width),
            None,
            (tips, 2.),
            cx,
          )
          .into_any_element(),
        );
      }
      items.push(
        div()
          .flex_none()
          .w(px(62. * scale))
          .flex()
          .flex_col()
          .items_center()
          .text_size(px(11. * scale))
          .child(
            div()
              .h(px(chrome::SAMPLE_HEIGHT * scale))
              .flex()
              .items_center()
              .child(p.stroke_sample(chosen.color.color, chosen.width_mm)),
          )
          .child(format::width(s.lang, chosen.width_mm))
          .into_any_element(),
      );
    }
    let gap = px(if s.labels == Labels::Named { 4. } else { 2. });
    let separator = || {
      let d = div().flex_none().bg(rgb(p.line));
      if side {
        d.w(px(20. * scale)).h(px(1.)).my(px(4.))
      } else {
        d.w(px(1.)).h(px(20. * scale)).mx(px(4.))
      }
    };
    let touch = s.touch.map(|(draws, mode)| {
      let now = Instant::now();
      let auto = matches!(mode, TouchMode::Auto);
      let label = format::touch_tooltip(s.lang, draws, auto);
      let color = if draws { p.on } else { p.muted };
      let glyph = glyph::touch_glyph(
        draws,
        self.glyphs.touch_morph.as_ref(),
        color,
        p.icon,
        self.glyphs.press_scale(card::CardKind::Touch, now),
        now,
      );
      let [base, hover] = p.fills(draws);
      let btn = div()
        .id("touch")
        .role(gpui::Role::Button)
        .aria_label(label)
        .aria_selected(draws)
        .aria_expanded(self.card.kind == card::CardKind::Touch)
        .track_focus(&self.touch_focus)
        .on_mouse_down(
          MouseButton::Left,
          cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
            window.prevent_default();
            this.begin_card_long_press(card::CardKind::Touch, e.position, window, cx);
          }),
        )
        .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_card_press(cx)))
        .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_card_press(cx)))
        .on_mouse_down(
          MouseButton::Right,
          cx.listener(|this, _, window, cx| {
            window.prevent_default();
            this.open_touch_card(cx);
          }),
        )
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(p.target))
        .rounded(px(size::RADIUS))
        .cursor_pointer()
        .border_2()
        .border_color(rgba(0))
        .bg(base)
        .hover(move |d| d.bg(hover))
        .active(move |d| d.bg(rgb(p.selected)))
        .focus_visible(move |s| s.border_color(rgb(p.accent)))
        .relative()
        .child(bounds_probe(self.touch_button.clone()))
        .child(glyph)
        .on_press(
          "touch:0",
          cx.listener(|this, _, _, cx| {
            if !this.take_card_long_pressed() {
              this.close_card(cx);
              this.dismiss_tooltip(cx);
              this.toggle_touch(cx);
            }
          }),
        );
      hints::hinted(btn, ("touch", 0), label, None, (tips, 2.), cx)
    });
    let before = TOOLS.len() + 2 * usize::from(touch.is_some());
    let (bounds, scroll) = (self.pen_row.clone(), self.strip.scroll.clone());
    // a part that scrolls tells only its handle where its children are
    let told = canvas(
      move |_, _, _| {
        let items = (before + 1..).map_while(|i| scroll.bounds_for_item(i));
        let items = items.map(|b| b + scroll.offset());
        *bounds.borrow_mut() = names.iter().cloned().zip(items).collect();
      },
      |_, (), _, _| {},
    );
    let strip = div()
      .id("strip")
      .flex()
      .flex_1()
      .items_center()
      .gap(gap)
      .map(|d| match side {
        true => d.flex_col().min_h_0().w_full().overflow_y_scroll(),
        false => d.min_w_0().h_full().overflow_x_scroll(),
      })
      .track_scroll(&self.strip.scroll)
      .children(TOOLS.map(|tool| self.tool_button(s, tool, cx)))
      .children(touch.is_some().then(separator))
      .children(touch)
      .when(!items.is_empty(), |d| d.child(separator()).children(items));
    div()
      .id("dock")
      .flex()
      .flex_none()
      .items_center()
      .gap(gap)
      .border_color(rgb(p.line))
      .map(|d| match side {
        true => d.flex_col().w(px(s.thickness())).h_full().py(px(4.)).border_x_1(),
        false => d.h(px(s.thickness())).w_full().px(px(8.)).border_b_1(),
      })
      .child(strip)
      .child(told.absolute().size_0())
      .child(self.strip.probe(side, s.labels, s.finger, s.text_size, cx))
      .when(s.scrolls, |d| {
        d.child(self.strip_arrow("previous", s, cx))
          .child(self.strip_arrow("next", s, cx))
      })
  }

  fn bench_step(&mut self, t0: Instant, rendered: Option<Duration>, window: &mut Window, cx: &mut Context<Self>) {
    if rendered.is_some() {
      self.host.wait_gpu();
      let b = self.bench.as_mut().unwrap();
      b.render_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
      let now = Instant::now();
      if let Some(last) = b.last_frame.replace(now) {
        b.interval_ms.push((now - last).as_secs_f64() * 1000.0);
      }
      b.frames += 1;
    }
    let b = self.bench.as_mut().unwrap();
    if b.frames >= BENCH_FRAMES {
      println!("host: {}", self.host.name(Lang::En));
      if let Some(doc) = &self.doc
        && let Some(page) = tree::page(&doc.index, b.largest)
      {
        let c = &page.counts;
        println!(
          "largest page: {} blocks, {} ink points",
          c.text + c.image + c.ink + c.file + c.pdf_page,
          page.ink_points
        );
      }
      let ms = |v: Option<f64>| v.map_or("-".to_string(), |v| format!("{v:.0} ms")); // i18n-ok: benchmark output
      println!(
        "since start: window painted {}, first page shown {} (incl. notebook load, GPU and font setup)",
        ms(self.window_ms),
        ms(self.first_page_ms)
      );
      b.switch_ms
        .print("page switch to largest page (click to first frame with it, GPU idle)"); // i18n-ok: benchmark output
      b.prepare_ms.print("  of which prepare on the worker"); // i18n-ok: benchmark output
      b.render_ms.print("frame: set view + render + GPU idle"); // i18n-ok: benchmark output
      b.interval_ms.print("frame interval while animating"); // i18n-ok: benchmark output
      self.bench = None;
      self.try_shutdown(window, cx);
      return;
    }
    // a slow zoom pulse while panning sideways
    let f = b.frames as f32;
    let factor = if (b.frames / 60).is_multiple_of(2) {
      1.01
    } else {
      1.0 / 1.01
    };
    let (w, h) = self.view.size_px;
    // unbounded, as measured before scrolling had bounds
    self
      .view
      .zoom_at(factor, oxnote_core::Point::new(w as f32 / 2.0, h as f32 / 2.0));
    self.view.pan_px((f * 0.05).sin() * 4.0, -2.0);
    self.redraw = true;
    window.request_animation_frame();
  }

  fn try_shutdown(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
    if self.close_doc(Closing::Window, cx).is_err() {
      return false;
    }
    self.shutdown(window, cx);
    true
  }

  fn shutdown(&mut self, window: &mut Window, cx: &mut App) {
    if self.asks("close") {
      return;
    }
    // removes the info file; a quit's answer was already written
    self.automation = None;
    self.settings_file.finish();
    if let Some((_, writer)) = trace::stop() {
      self.trace_writers.push(writer);
    }
    for writer in self.trace_writers.drain(..) {
      let _ = writer.join();
    }
    // wgpu surface and device first, then the child window, then GPUI
    self.host.shutdown(window);
    cx.quit();
  }

  /// Starts a frame trace beside the settings, or ends it (Ctrl+Shift+T).
  fn toggle_trace(&mut self, cx: &mut Context<Self>) {
    self.trace_writers.retain(|h| !h.is_finished());
    let note = match trace::stop() {
      Some((path, writer)) => {
        self.trace_writers.push(writer);
        Text::new(|l| msg::trace_saved(l, &path.to_string_lossy()))
      }
      None => {
        let secs = std::time::SystemTime::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs());
        let dir = oxnote_store::local::settings_file().unwrap_or_else(|| std::env::temp_dir().join("settings.json"));
        let path = dir.with_file_name("traces").join(format!("frames-{secs}.jsonl"));
        match trace::start(&path) {
          Ok(()) => Text::new(|l| {
            msg::trace_started(
              l,
              msg::TraceStarted {
                keys: &language::keys(l, Action::Trace),
                path: &path.to_string_lossy(),
              },
            )
          }),
          Err(e) => Text::new(|l| {
            msg::trace_failed(
              l,
              msg::TraceFailed {
                path: &path.to_string_lossy(),
                error: &e.to_string(),
              },
            )
          }),
        }
      }
    };
    self.trace_note = Some(note);
    self.redraw = true;
    cx.notify();
  }

  fn tree_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
    let over = self.around.plan.list.is_over();
    let Some(Doc { tree, .. }) = &mut self.doc else {
      return false;
    };
    let Some(&i) = tree.visible.get(tree.cursor) else {
      return false;
    };
    let row = &tree.rows[i];
    let kind = row.kind;
    let last = tree.visible.len() - 1;
    let branch = tree.rows.get(i + 1).is_some_and(|next| next.depth > row.depth);
    let open = !tree.collapsed.contains(&kind);
    match key {
      "up" => tree.cursor = tree.cursor.saturating_sub(1),
      "down" => tree.cursor = (tree.cursor + 1).min(last),
      "home" => tree.cursor = 0,
      "end" => tree.cursor = last,
      "left" if branch && open => tree.disclose(kind),
      "left" => {
        if let Some(parent) = tree.visible[..tree.cursor]
          .iter()
          .rposition(|j| tree.rows[*j].depth < row.depth)
        {
          tree.cursor = parent;
        }
      }
      "right" if branch && !open => tree.disclose(kind),
      "right" if branch => tree.cursor += 1,
      "enter" | "space" => {
        if let RowKind::Page(id) = kind {
          // the page is open and in sight: Space pans it
          if key == "space" && !over && self.selected == Some(id) {
            return false;
          }
          self.select(Some(id), cx);
          self.page_chosen(window, cx);
          return true;
        } else if branch {
          tree.disclose(kind);
        }
      }
      _ => return false,
    }
    self
      .tree_scroll
      .scroll_to_item(tree.cursor, gpui::ScrollStrategy::Nearest);
    // also where the cursor stays and only scrolls into view
    self.tree_pane.notify(cx);
    cx.notify();
    true
  }

  fn rows(
    &mut self,
    range: std::ops::Range<usize>,
    list_width: f32,
    window: &Window,
    cx: &mut Context<Self>,
  ) -> Vec<gpui::AnyElement> {
    let Some(doc) = &self.doc else { return Vec::new() };
    let scale = f32::from(window.rem_size()) / 16.;
    let rows: Vec<_> = range
      .filter_map(|i| {
        Some(
          self
            .row(
              *doc.tree.visible.get(i)?,
              &doc.tree,
              list_width,
              scale,
              i == doc.tree.cursor && self.tree_focus.is_focused(window),
              cx,
            )
            .into_any_element(),
        )
      })
      .collect();
    self.tree_rows_built += rows.len() as u64;
    rows
  }

  fn row(
    &self,
    i: usize,
    tree: &Tree,
    list_width: f32,
    scale: f32,
    focused: bool,
    cx: &mut Context<Self>,
  ) -> impl IntoElement {
    let p = self.palette();
    let row = &tree.rows[i];
    let label = row.display(self.lang);
    let kind = row.kind;
    let selected = matches!(kind, RowKind::Page(id) if Some(id) == self.selected);
    let branch = tree.rows.get(i + 1).is_some_and(|next| next.depth > row.depth);
    let expanded = !tree.collapsed.contains(&kind);
    // the arrows go on from here, unless a text box is open: it keeps the keys
    let pressed = |this: &Self, window: &mut Window, cx: &mut Context<Self>| {
      if !this.editing_text() {
        let keys = window.last_input_was_keyboard();
        this.move_focus(Event::ListPressed, keys, Some(&this.tree_focus), window, cx);
      }
    };
    let toggle = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
      if let Some(doc) = &mut this.doc {
        doc.tree.disclose(kind);
        pressed(this, window, cx);
        cx.notify();
      }
    };
    let row_h = size::TARGET_MOUSE.max(self.targets.row()) * scale;
    let expand_w = 26. * scale;
    // pane horizontal padding (8 * scale) + border (1) + row pl(4) + pr(4 * scale) + expand + label border (4)
    let room = (list_width - (9. + 12. * scale + expand_w)).max(0.);
    let indent = layout::row_indent(row.depth, room);
    div()
      .id(("row", i))
      .w_full()
      .h(px(row_h))
      .flex()
      .items_center()
      .pl(px(4. + indent))
      .pr_1()
      .rounded(px(size::RADIUS))
      .when(selected, |d| {
        d.bg(rgb(p.selected))
          .text_color(rgb(p.on))
          .font_weight(gpui::FontWeight::SEMIBOLD)
      })
      .when(!selected, |d| d.hover(move |s| s.bg(rgb(p.hover))))
      .when(!matches!(kind, RowKind::Page(_)), |d| {
        d.font_weight(gpui::FontWeight::BOLD)
      })
      .child(
        div()
          .id(("expand", i))
          .flex_none()
          .w(px(expand_w))
          .h_full()
          .flex()
          .justify_center()
          .items_center()
          .when(branch, |d| {
            d.role(gpui::Role::Button)
              .aria_expanded(expanded)
              .aria_label(msg::toggle_item(self.lang, label))
              .focus_visible(move |s| s.bg(rgb(p.selected)))
              .cursor_pointer()
              .text_color(rgb(p.muted))
              .child(if expanded { "⌄" } else { "›" })
              .on_press(
                format_args!("expand:{i}"), // i18n-ok: control id
                cx.listener(move |this, _, window, cx| toggle(this, window, cx)),
              )
              .map(|d| {
                let name = msg::toggle_item(self.lang, label);
                hints::hinted(d, ("expand", i), name, None, (Side::Below, 0.), cx)
              })
          }),
      )
      .child({
        let weight = if selected {
          gpui::FontWeight::SEMIBOLD
        } else if !matches!(kind, RowKind::Page(_)) {
          gpui::FontWeight::BOLD
        } else {
          gpui::FontWeight::NORMAL
        };
        let d = div()
          .id(("label", i))
          .flex_1()
          .min_w_0()
          .truncate()
          .line_height(px(row_h - 4.))
          .border_2()
          .border_color(if focused { rgb(p.accent) } else { rgba(0) })
          .rounded(px(4.))
          .focus_visible(move |s| s.border_color(rgb(p.accent)))
          .aria_label(label.to_owned())
          .child(label.to_owned())
          .map(|d| {
            #[cfg(gui_test)]
            let d = {
              let key = format!("row:{i}"); // i18n-ok: control id
              automation::layout::button(d, key, 2., automation::layout::Text::ToldWidth(label))
            };
            d
          })
          .when(branch || matches!(kind, RowKind::Page(_)), |d| {
            d.role(gpui::Role::TreeItem)
              .aria_selected(selected)
              .cursor_pointer()
              .on_press(
                format_args!("row:{i}"), // i18n-ok: control id
                cx.listener(move |this, _, window, cx| {
                  if this.take_hint_long_pressed() {
                    return;
                  }
                  if let RowKind::Page(id) = kind {
                    if let Some(doc) = &mut this.doc {
                      doc.tree.go_to(kind);
                    }
                    this.select(Some(id), cx);
                    if !this.page_chosen(window, cx) {
                      pressed(this, window, cx);
                    }
                  } else {
                    toggle(this, window, cx)
                  }
                }),
              )
          });
        hints::hinted_cut(d, ("row", i), label.to_owned(), weight, (Side::Below, 2.), None, cx)
      })
  }
}

/// Who gets the pointer, the wheel and the pinch over something that lies on the page.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Over {
  /// It has controls: nothing of them reaches the page.
  Takes,
  /// Only to read: a stroke begins and goes on under it.
  Lets,
}

/// All that lies over the page says so here, before its own parts are laid out. The child window host leaves the area to
/// GPUI, and GPUI gives the canvas below only what `over` lets through.
fn lies_over(viewer: &Entity<Viewer>, bounds: Bounds<Pixels>, over: Over, window: &mut Window, cx: &mut App) {
  viewer.update(cx, |v, _| v.overlays.push(bounds));
  if over == Over::Takes {
    window.insert_hitbox(bounds, HitboxBehavior::BlockMouse);
  }
}

/// Tells [`lies_over`] the bounds of the element it fills.
fn over_probe(viewer: Entity<Viewer>, over: Over) -> impl IntoElement {
  canvas(
    move |b, window, cx| lies_over(&viewer, b, over, window, cx),
    |_, _, _, _| {},
  )
  .absolute()
  .top_0()
  .left_0()
  .size_full()
}

/// Records the bounds of the element it fills into `slot` (for click-outside detection and automation).
fn bounds_probe(slot: Rc<RefCell<Option<Bounds<Pixels>>>>) -> impl IntoElement {
  canvas(move |b, _, _| *slot.borrow_mut() = Some(b), |_, _, _, _| {})
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl Render for Viewer {
  fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
    trace::gpui_begins();
    #[cfg(gui_test)]
    automation::layout::begin(window);
    let text_scale = self.text_scale();
    let rem = px(16. * text_scale);
    if window.rem_size() != rem {
      window.set_rem_size(rem);
    }
    #[cfg(gui_test)]
    self.caption_told.clear();
    self.host.hover().begins(Some(Instant::now()));
    // Non-window close paths (PenEvent::Down/Contact/View, toggle_sync, show_paused) unmount the panel: recover focus.
    if (std::mem::take(&mut self.focus_canvas) && !self.focus.is_focused(window))
      || (!self.settings_open && self.focused_pressure_index(window).is_some())
    {
      window.focus(&self.focus, cx);
    }
    self.give_tool_back(cx);
    self.settle(window, cx);
    self.glyphs.set_gpui_reduce_motion(cx.reduce_motion());
    self.nav.set_reduced_motion(self.glyphs.reduced_motion());
    if self.glyphs.tick(Instant::now()) {
      window.request_animation_frame();
    }
    self.shown_zoom = self.view.zoom;
    let entity = cx.entity();
    let p = self.palette();
    let dock = self.settings_file.appearance.dock;
    let awaits_page = self.awaits_page();
    #[cfg(gui_test)]
    {
      self.said_loading = awaits_page;
    }
    let plan = self.around.plan;
    let paint_entity = entity.clone();
    // a pen stroke draws a frame per sample, in which none of these changes
    let title_bar = self.title_bar.show(self.title_state(window), window);
    let list = self.page_list(plan.list, window, cx);
    let [list_beside, list_over] = if plan.list.is_over() {
      [None, list]
    } else {
      [list, None]
    };
    let panel = self.panel(plan.panel, window, cx);
    let [panel_beside, panel_over] = if plan.panel.is_over() {
      [None, panel]
    } else {
      [panel, None]
    };
    let tools = self.dock_state(plan.tools, window);
    let mut tools = Some(self.dock.show(tools, window));
    let mut place = |at| tools.take_if(|_| dock == at);
    let (top, left, right) = (place(Dock::Top), place(Dock::Left), place(Dock::Right));
    div()
      .track_focus(&self.focus)
      .size_full()
      .flex()
      .flex_col()
      .font_family("Noto Sans")
      .bg(rgb(p.panel))
      .text_color(rgb(p.text))
      .text_size(px(size::TEXT * text_scale))
      // any press or key anywhere in the window, chrome included, is the user's own action: finger strokes before it
      // are not a palm (pen and touch on the Windows canvas come as pointer input, not as presses here)
      .capture_any_mouse_down(cx.listener(|this, e: &MouseDownEvent, window, cx| {
        this.mouse_pressed = true;
        this.see_pointer(pointed_by(window), true, cx);
        this.title_drag.set(false);
        this.dismiss_tooltip(cx);
        // fingers that press do not pan
        this.gestures.clear();
        this.keep_touch_strokes();
        this.settings_closing = false;
        let list = [&this.list_bounds, &this.nav_button];
        if !this.card.is_open()
          && this.around.plan.list.is_over()
          && !list.iter().any(|b| b.borrow().is_some_and(|b| b.contains(&e.position)))
        {
          this.press_closes_drawer(cx);
          if this.canvas_bounds.contains(&e.position) {
            return cx.stop_propagation();
          }
        }
        // the last two close it themselves
        let own = [&this.settings_panel, &this.settings_button, &this.nav_button];
        if this.settings_open && !own.iter().any(|b| b.borrow().is_some_and(|b| b.contains(&e.position))) {
          let canvas = this.canvas_bounds;
          if canvas.contains(&e.position) {
            this.dismiss_for_canvas();
            cx.notify();
          } else if (canvas.top()..canvas.bottom()).contains(&e.position.y) {
            // a side dock moves when Settings closes, and the release has to find the same button
            this.settings_closing = true;
          } else {
            this.close_settings(false, window, cx);
          }
        }
      }))
      .capture_any_mouse_up(cx.listener(|this, _, window, cx| {
        this.mouse_pressed = false;
        this.settle_targets(cx);
        this.released_beside_canvas(window, cx);
      }))
      .on_mouse_up_out(
        MouseButton::Left,
        cx.listener(|this, _, window, cx| {
          this.mouse_pressed = false;
          this.settle_targets(cx);
          this.released_beside_canvas(window, cx);
        }),
      )
      .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
        let down = e.pressed_button.is_some();
        this.mouse_pressed = down;
        this.see_pointer(pointed_by(window), down || this.pointer_pressed(), cx);
        if this.card.long_press.is_some()
          && this
            .card
            .origin
            .is_some_and(|p| (p.x - e.position.x).abs().max((p.y - e.position.y).abs()) > px(8.))
        {
          this.cancel_card_long_press();
        }
        if this.tooltips.long_press.is_some()
          && this
            .tooltips
            .long_origin
            .is_some_and(|p| (p.x - e.position.x).abs().max((p.y - e.position.y).abs()) > px(8.))
        {
          this.cancel_hint_long_press();
        }
      }))
      .capture_key_down(cx.listener(|this, _: &KeyDownEvent, _, cx| {
        this.keep_touch_strokes();
        this.dismiss_tooltip(cx);
      }))
      .on_modifiers_changed(cx.listener(|this, e: &gpui::ModifiersChangedEvent, _, cx| {
        if this.last_modifiers.pressed(e) {
          this.keep_touch_strokes();
          this.dismiss_tooltip(cx);
        }
        this.shift = e.modifiers.shift;
        let ctrl = e.modifiers.control || e.modifiers.platform;
        if !ctrl {
          this.commands.cancel_repeats(KeyGroup::Undo);
          this.commands.cancel_repeats(KeyGroup::Redo);
        }
        this.pan_keys(this.space, ctrl, cx);
      }))
      .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
        if !e.is_held {
          this.nav.stop_scroll();
        }
        let k = &e.keystroke;
        let repeat = e.is_held;
        let ctrl = k.modifiers.control || k.modifiers.platform;
        if this.card.is_open() {
          this.card_key(k, window, cx);
          return;
        }
        if action_of(e, KeyPlace::Window) == Some(Action::ContextMenu) && !repeat {
          if this.touch_focus.is_focused(window) {
            this.open_touch_card(cx);
          } else if this.sync_focus.is_focused(window) {
            this.open_sync_card(cx);
          }
          return;
        }
        if repeat && tool_of(k).is_some_and(|tool| this.tool_keys.holds(tool)) {
          return;
        }
        if this.settings_open {
          if k.key == "escape" {
            this.close_panel(window, cx);
            return;
          }
          if let Some(i) = this.focused_pressure_index(window) {
            let n = PRESSURE_OPTIONS.len();
            let mut handled = true;
            match (k.key.as_str(), ctrl) {
              (key, false) if let Some(next) = choice_index(key, i, n) => {
                this.set_pressure_response(PRESSURE_OPTIONS[next].response, cx);
                window.focus(&this.settings_option_focus[next], cx);
              }
              ("tab", false) => this.tab(k.modifiers.shift, window, cx),
              _ => handled = false,
            }
            if handled {
              return;
            }
          }
        }
        if !ctrl && this.tree_focus.is_focused(window) && !this.editing_text() && this.tree_key(&k.key, window, cx) {
          return;
        }
        let canvas_focused = this.focus.is_focused(window);
        if canvas_focused && this.text_key(e, window, cx) {
          return;
        }
        let place = if this.settings_open && this.settings_focus.contains_focused(window, cx) {
          KeyPlace::Settings
        } else if this.editing_text() {
          KeyPlace::TextBox
        } else if canvas_focused {
          KeyPlace::Page
        } else {
          KeyPlace::Panel
        };
        match (k.key.as_str(), ctrl) {
          ("escape", false)
            if this.sync_open || this.more || this.around.plan.list.is_over() || !this.layout_commands.is_empty() =>
          {
            return this.close_panel(window, cx);
          }
          ("escape", false) => return this.ignore_held_text(),
          ("space" | "enter", false) if !canvas_focused && !this.tree_focus.is_focused(window) => return,
          ("tab", false) if place != KeyPlace::TextBox => {
            return this.tab(k.modifiers.shift, window, cx);
          }
          _ => {}
        }
        match action_of(e, place) {
          Some(Action::Hand) => this.pan_keys(true, this.ctrl, cx),
          Some(Action::Save) if !repeat => this.confirm_save(cx),
          Some(Action::Settings) if !repeat => {
            this.toggle_settings(this.settings_button_focus.is_focused(window), window, cx)
          }
          Some(Action::OpenFile) if !repeat => this.prompt_open(false, cx),
          Some(Action::OpenFolder) if !repeat => this.prompt_open(true, cx),
          Some(Action::FitWidth) => this.queue_command(|q| q.push_fit_width(), cx),
          Some(Action::Undo) => this.queue_undo(repeat, cx),
          Some(Action::Redo) => this.queue_redo(repeat, cx),
          Some(Action::Trace) => this.toggle_trace(cx),
          Some(Action::DeleteSelection) => this.queue_command(|q| q.push_delete_selection(repeat), cx),
          Some(action) if !repeat && let Some(tool) = action.tool() => this.tool_key_down(tool, cx),
          _ => {}
        }
      }))
      .on_key_up(cx.listener(|this, e: &KeyUpEvent, _, cx| {
        if let Some(tool) = tool_of(&e.keystroke) {
          this.tool_key_up(tool, cx);
        }
        for action in Key::named(&e.keystroke.key).into_iter().flat_map(shortcuts::all_of) {
          match action {
            Action::Hand => this.pan_keys(false, this.ctrl, cx),
            Action::Undo => this.commands.cancel_repeats(KeyGroup::Undo),
            Action::Redo => this.commands.cancel_repeats(KeyGroup::Redo),
            Action::DeleteSelection => this.commands.cancel_repeats(KeyGroup::Delete),
            Action::FitWidth => this.commands.cancel_repeats(KeyGroup::Zoom),
            _ => {}
          }
        }
        this.commands.cancel_repeats(match e.keystroke.key.as_str() {
          "left" | "right" | "up" | "down" | "home" | "end" => KeyGroup::TextMove,
          _ => KeyGroup::TextEdit,
        });
      }))
      .child(title_bar)
      .when(cfg!(any(windows, gui_test)), |d| d.child(self.caption_areas(cx)))
      .when(plan.commands == Labels::More && self.more, |d| {
        let vh = f32::from(window.viewport_size().height);
        let keys = vh >= MENU_KEYS_MIN_HEIGHT * text_scale;
        let top_h = if dock == Dock::Top {
          chrome::dock_thickness(dock, self.targets.touch(), text_scale)
        } else {
          0.
        };
        let max_h = (vh - self.targets.title_height_at(text_scale) - top_h - layout::PAGE_HEIGHT).max(p.target);
        d.child(
          div()
            .id("more-bar")
            .flex_none()
            .w_full()
            .max_h(px(max_h))
            .overflow_y_scroll()
            .child(self.commands(&plan, Some(keys), self.history(), cx)),
        )
      })
      .child(
        div()
          .relative()
          .flex()
          .flex_col()
          .flex_1()
          .min_h_0()
          .children(top)
          .child(
            div()
              .flex()
              .flex_1()
              .min_h_0()
              .children(list_beside)
              .children(left)
              .child(
                div()
                  .id("canvas")
                  .min_w_0()
                  .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                    this.insert_files(paths.paths().to_vec(), this.place(), cx)
                  }))
                  .flex_1()
                  .h_full()
                  .relative()
                  .on_hover(cx.listener(|this, over: &bool, window, cx| {
                    if !over {
                      this.hover(None, window, cx);
                    }
                  }))
                  .on_scroll(cx.listener(|this, e: &ScrollEvent, window, cx| {
                    let at = this.to_canvas(e.position, window);
                    this.wheel(e.delta, Some(e.touch_phase), at, e.modifiers, window, cx);
                  }))
                  .on_pinch(cx.listener(|this, e: &PinchEvent, window, cx| {
                    this.gestures.event(Pad::Pinch, e.phase, true, Instant::now());
                    this.dismiss_tooltip(cx);
                    this.drain_pen(cx);
                    if this.inking {
                      return;
                    }
                    this.mark_input("pinch");
                    let at = this.to_canvas(e.position, window);
                    this
                      .nav
                      .zoom_by(&mut this.view, 1.0 + e.delta, oxnote_core::Point::new(at.0, at.1));
                    this.redraw = true;
                    cx.notify();
                  }))
                  .on_any_mouse_down(cx.listener(|this, e: &MouseDownEvent, window, cx| this.mouse_down(e, window, cx)))
                  .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| this.mouse_move(e, window, cx)))
                  .capture_any_mouse_up(cx.listener(|this, e: &MouseUpEvent, _, cx| this.mouse_release(e, cx)))
                  .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseUpEvent, _, cx| this.mouse_release(e, cx)),
                  )
                  .on_mouse_up_out(
                    MouseButton::Middle,
                    cx.listener(|this, e: &MouseUpEvent, _, cx| this.mouse_release(e, cx)),
                  )
                  .on_mouse_up_out(
                    MouseButton::Right,
                    cx.listener(|this, e: &MouseUpEvent, _, cx| this.mouse_release(e, cx)),
                  )
                  .child(
                    canvas(
                      |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                      move |bounds, hitbox, window, cx| {
                        paint_entity.update(cx, |this, cx| {
                          this.paint_canvas(bounds, window, cx);
                          // GPUI cannot hide the cursor: a crosshair on the tip instead
                          if this.title_cursor {
                            window.set_cursor_style(CursorStyle::IBeam, &hitbox);
                          } else if !this.host.sees_pointer() && this.host.hover().preview().is_some() {
                            window.set_cursor_style(CursorStyle::Crosshair, &hitbox);
                          }
                        });
                      },
                    )
                    .size_full(),
                  )
                  .when(awaits_page, |d| {
                    d.child(
                      div()
                        .absolute()
                        .top(px(12.0))
                        .left(px(12.0))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(p.rail))
                        .child(over_probe(entity.clone(), Over::Lets))
                        .child(msg::loading(self.lang)),
                    )
                  })
                  .child(
                    div()
                      .absolute()
                      .bottom(px(12.0))
                      .right(px(12.0))
                      .px_2()
                      .py_1()
                      .rounded_md()
                      .bg(rgb(p.rail))
                      .child(over_probe(entity, Over::Lets))
                      .child(msg::zoom_level(self.lang, (self.view.zoom * 100.0).round() as u64)),
                  )
                  .children(self.messages(window, cx)),
              )
              .children(right)
              .children(panel_beside),
          )
          .children(list_over)
          .children(panel_over),
      )
      .children(chrome::resize_edges(window))
      .map(|d| {
        let d = d.children(self.list_edge.map(|edge| Self::dragging(edge, cx)));
        let d = d.child(self.card_layer(window, cx));
        let d = d.child(self.tooltip_layer(window, cx));
        #[cfg(gui_test)]
        let d = d
          .child(self.refreshes.clone().cached(chrome::Refreshes::size()))
          .when(automation::layout::active(), |d| d.child(automation::layout::corner()));
        d
      })
  }
}

/// GPUI draws 30 frames a second in a window beside the active one, which the wheel scrolls too, and in battery saver.
/// A page at rest draws none, so that would save nothing but smooth scrolling.
fn unlimited_frames() -> WindowOptions {
  WindowOptions {
    inactive_frame_interval: None,
    low_power_frame_interval: None,
    ..Default::default()
  }
}

pub fn run(mut opts: Options) {
  let automation_channel = opts.automation.take();
  #[cfg(gui_test)]
  let application = if automation_channel.is_some() && std::env::var_os("OXNOTE_TEST_CACHED_VIEWS").is_some() {
    gpui::Application::new_inaccessible(gpui_platform::current_platform(false))
  } else {
    gpui_platform::application()
  };
  #[cfg(not(gui_test))]
  let application = gpui_platform::application();
  application.run(move |cx: &mut App| {
    if let Err(err) = cx.text_system().add_fonts(vec![
      std::borrow::Cow::Borrowed(include_bytes!("../../oxnote-canvas/fonts/NotoSans-Regular.ttf")),
      std::borrow::Cow::Borrowed(include_bytes!("../../oxnote-canvas/fonts/NotoSans-Bold.ttf")),
    ]) {
      eprintln!("UI fonts: {err}");
    }
    let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
    let window = cx
      .open_window(
        WindowOptions {
          #[cfg(target_os = "linux")]
          app_id: Some("oxnote".into()),
          #[cfg(target_os = "linux")]
          icon: Some(Arc::new(
            image::load_from_memory(include_bytes!("../../../tools/icons/generated/oxnote.png"))
              .expect("generated icon")
              .into_rgba8(),
          )),
          window_bounds: Some(WindowBounds::Windowed(bounds)),
          titlebar: Some(gpui::TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: Some(point(px(12.), px(11.))),
          }),
          app_owns_titlebar_drag: true,
          window_min_size: Some(size(px(440.), px(320.))),
          window_decorations: Some(gpui::WindowDecorations::Client),
          ..unlimited_frames()
        },
        |window, cx| {
          cx.new(|cx| {
            let mut settings_file = SettingsFile::new(oxnote_store::local::settings_file());
            let settings = settings_file.load();
            let system_lang = language::system();
            let lang = choice(&settings).unwrap_or(system_lang);
            let mut v = Viewer {
              title_drag: Default::default(),
              tree_focus: cx.focus_handle().tab_stop(true).tab_index(20),
              nav_focus: cx.focus_handle().tab_stop(true).tab_index(10),
              tree_scroll: Default::default(),
              list: List::default(),
              list_edge: None,
              around_page: layout::Input::default(),
              targets: Targets::new(false),
              mouse_pressed: false,
              title_cursor: false,
              list_bounds: Rc::default(),
              messages_bounds: Rc::default(),
              sync_button: Rc::default(),
              nav_button: Rc::default(),
              choices: Default::default(),
              more: false,
              focus: cx.focus_handle().tab_stop(false),
              last_modifiers: ModifierState(Some(gpui::ModifiersChangedEvent {
                modifiers: window.modifiers(),
                capslock: window.capslock(),
              })),
              started: opts.started,
              clock: EditClock::new(opts.started),
              largest: opts.largest || opts.bench,
              bench_requested: opts.bench,
              doc: None,
              loading: Loads::default(),
              claims: Claims::default(),
              draining: Vec::new(),
              blank: true,
              selected: None,
              generation: 0,
              wanted: Arc::new(AtomicU64::new(0)),
              requested: 0,
              preparer: None,
              ready: None,
              for_pause: ForPause::No,
              title: Some(crate::window_title(None)),
              redraw: true,
              view: View::new((1, 1), 1.0),
              nav: Navigator::default(),
              frame_clock: FrameClock::default(),
              shown_zoom: 1.0,
              host: default_host(opts.readback),
              canvas_bounds: Bounds::default(),
              pen_row: Rc::default(),
              strip: chrome::Strip::new(cx),
              settings,
              lang,
              system_lang,
              activation: 0,
              language_items: automation_channel.as_ref().map(|_| Rc::default()),
              settings_file,
              settings_open: false,
              settings_closing: false,
              settings_button: Rc::default(),
              settings_panel: Rc::default(),
              settings_items: Rc::default(),
              sync_focus: cx.focus_handle().tab_stop(true).tab_index(10),
              sync_close_focus: cx.focus_handle().tab_stop(true).tab_index(10),
              sync_panel_focus: cx.focus_handle(),
              touch_focus: cx.focus_handle().tab_stop(true).tab_index(10),
              card_focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(false)),
              settings_button_focus: cx.focus_handle().tab_stop(true).tab_index(1),
              settings_focus: cx.focus_handle(),
              settings_option_focus: [2, 3, 4].map(|i| cx.focus_handle().tab_stop(true).tab_index(i)),
              settings_return_focus: None,
              overlays: Vec::new(),
              shown_overlays: Vec::new(),
              #[cfg(gui_test)]
              said_loading: false,
              drag: None,
              space: false,
              ctrl: false,
              fallback_pen: Rc::default(),
              mouse: None,
              notices: Messages::new(lang),
              failures: Messages::new(lang),
              around: Around::default(),
              settle_scheduled: false,
              layout_commands: Vec::new(),
              gestures: Gestures::default(),
              refresh_error: None,
              losses: 0,
              #[cfg(gui_test)]
              looks: Default::default(),
              waiting: None,
              closing: None,
              at_stake: None,
              made: 0,
              reading: Vec::new(),
              summary: msg::no_notebook(lang).into(),
              opened: None,
              paused: None,
              refused: false,
              loading_line: SharedString::default(),
              close_error: None,
              #[cfg(gui_test)]
              hold_close_error: false,
              trace_note: None,
              trace_writers: Vec::new(),
              tree_rows_built: 0,
              caption: Default::default(),
              #[cfg(gui_test)]
              caption_told: Vec::new(),
              #[cfg(gui_test)]
              asked: None,
              #[cfg(gui_test)]
              notch_queries: 0,
              #[cfg(gui_test)]
              refreshes: cx.new(|_| chrome::Refreshes(0)),
              banners: Default::default(),
              give_up_button: Default::default(),
              title_bar: chrome::Part::new(Viewer::draw_title_bar, cx),
              tree_pane: chrome::Part::new(Viewer::draw_tree_pane, cx),
              dock: chrome::Part::new(Viewer::draw_dock, cx),
              chrome_built: 0,
              page_switch: None,
              last_switch_ms: None,
              window_ms: None,
              first_page_ms: None,
              bench: None,
              pdf_tiles: PdfTiles::default(),
              tool: opts.pen.then_some(Tool::Pen),
              inking: false,
              text: TextPointer::default(),
              shift: false,
              focus_canvas: false,
              dragging: false,
              reset_view: false,
              since_prepare: Vec::new(),
              changed_since: Vec::new(),
              pen_erases: false,
              tick_scheduled: false,
              tool_keys: ToolKeys::default(),
              #[cfg(gui_test)]
              key_time: None,
              tooltips: Default::default(),
              rest: RestTimer::new(Instant::now()),
              hold_scheduled: false,
              watch: 0,
              still: None,
              trim_scheduled: false,
              hits_scheduled: false,
              painted: Instant::now(),
              hits_after_paint: false,
              hits_steps: 0,
              sync: None,
              sync_label: chrome::SyncButton::of(
                lang,
                None,
                &oxnote_store::SeenConflicts::default(),
                Default::default(),
              ),
              writes: oxnote_store::WriteTracker::default(),
              pending_timer: None,
              sync_open: false,
              seen_conflicts: oxnote_store::SeenConflicts::default(),
              presented: Default::default(),
              glyphs: glyph::Glyphs::default(),
              card: card::CardState::default(),
              touch_button: Rc::default(),
              page_bounds: None,
              prepared: 0,
              pdf_jobs: 0,
              image_worker: ImageWorker::default(),
              image_queue: Default::default(),
              image_jobs: 0,
              image_decodes: 0,
              prefetch_jobs: 0,
              last_edit: Instant::now(),
              flush_backoff: FlushBackoff::default(),
              last_view: None,
              commands: CommandQueue::new(),
              commands_left: false,
              automation: automation_channel.map(automation::Automation::new),
            };
            if v.automation.is_some() {
              v.host.hover().set_unpaced();
              automation::start_polling(window, cx);
            }
            if let Some(path) = opts.path.clone() {
              v.open(path, cx);
            }
            let (mode, pen_seen) = (settings.touch, settings.pen_seen);
            let expected = crate::pen::pen_expected();
            v.glyphs.set_gpui_reduce_motion(cx.reduce_motion());
            v.nav.set_reduced_motion(v.glyphs.reduced_motion());
            v.pen_state().set_touch(mode, pen_seen);
            v.pen_state().router.borrow_mut().set_pen_expected(expected);
            v.sync_pen();
            if let Some(pen) = v.host.pen_input() {
              cx.spawn(async move |this, cx| {
                loop {
                  pen.wait().await;
                  if this.update(cx, |this, cx| this.drain_pen(cx)).is_err() {
                    break;
                  }
                }
              })
              .detach();
            }
            // The focused control went away, and keys would reach nobody. Not the canvas while something is selected:
            // a Delete meant for that control would take it.
            cx.on_focus_lost(window, |this, window, cx| {
              let selected = this.doc.as_ref().is_some_and(|d| !d.editor.selection().is_empty());
              let back = if selected { &this.nav_focus } else { &this.focus };
              window.focus(back, cx);
              cx.notify();
            })
            .detach();
            // Modifier presses and releases while another app has focus bypass our listener.
            cx.observe_window_activation(window, |this, window, cx| {
              // driven windows run side by side and take the focus from each other
              let active = window.is_window_active() || this.automation.is_some();
              if !window.is_window_active() {
                this.commands.cancel_all_repeats();
                this.mouse_pressed = false;
                this.settle_targets(cx);
              }
              this.activation_changed(active, window, cx);
              if this.automation.is_none() {
                this.read_settings(active, window, cx);
              }
              trace::active(window.is_window_active());
              this.last_modifiers.activation_changed(
                window.is_window_active(),
                gpui::ModifiersChangedEvent {
                  modifiers: window.modifiers(),
                  capslock: window.capslock(),
                },
              );
            })
            .detach();
            // A platform quit can bypass window close. GPUI no longer allows a veto here.
            cx.on_app_quit(|this, _| {
              if let Err(e) = this.save_doc() {
                eprintln!("Exiting with unsaved changes: {}", e.get(Lang::En));
              }
              // blocks: GPUI gives up on a returned future after 200 ms, and a large page takes longer to save
              pollster::block_on(async {
                for task in this.draining.drain(..) {
                  task.await;
                }
                if let Some(mut doc) = this.doc.take() {
                  doc.finish_writes().await;
                }
              });
              this.settings_file.finish();
              async {}
            })
            .detach();
            window.focus(&v.focus, cx);
            v
          })
        },
      )
      .expect("open window");
    let _ = window.update(cx, |_, window, cx| {
      let viewer = cx.entity().downgrade();
      window.on_window_should_close(cx, move |window, cx| {
        if let Some(v) = viewer.upgrade() {
          return v.update(cx, |v, cx| v.try_shutdown(window, cx));
        }
        true
      });
    });
    cx.activate(true);
  });
}

type EditResult = Result<(), EditorError>;

/// Shows strokes that came or went, at their places; whether the page is to be prepared again for them.
fn replay(events: &[StrokeEvent], editor: Option<&mut NotebookEditor>, host: &mut dyn Host) -> bool {
  let Some(editor) = editor else { return false };
  let below = editor.stroke_below(StrokeEvent::blocks(events));
  let mut prepare = false;
  host.with_canvas(&mut |device, queue, canvas| {
    canvas.update_strokes(device, queue, Some(&below), events.iter().map(StrokeEvent::change));
    prepare = canvas.take_prepare_request();
  });
  prepare
}

/// What the canvas draws on top while a gesture runs: the stroke in progress, the lasso path, the selection frame.
fn wet_strokes(editor: &mut NotebookEditor) -> Vec<Stroke> {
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
    let d = editor.drag_offset().unwrap_or(oxnote_core::Point::ZERO);
    let (x0, y0) = (r.origin.x + d.x - 3.0, r.origin.y + d.y - 3.0);
    let (x1, y1) = (r.right() + d.x + 3.0, r.bottom() + d.y + 3.0);
    out.push(guide(
      [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)]
        .into_iter()
        .map(|(x, y)| InkPoint::new(x, y))
        .collect(),
    ));
  }
  out
}

/// The caret or the selection of the open text box.
fn text_marks(caret: Option<&TextCaret>, canvas: &mut oxnote_canvas::Canvas, view: &View) -> Vec<Stroke> {
  let at = |p: TextPos| (p.item, p.offset);
  canvas.text_marks(caret.map(|c| (c.block, at(c.caret), c.anchor.map(at))), view)
}

struct DesktopCommandHost<'a, 'b, 'c> {
  failure: fn(Lang, &str) -> String,
  viewer: &'a mut Viewer,
  window: Option<&'b Window>,
  cx: &'a mut Context<'c, Viewer>,
}

impl CommandHost for DesktopCommandHost<'_, '_, '_> {
  fn refuse_paused(&mut self) -> bool {
    self.viewer.refuse_paused(self.cx)
  }

  fn undoes_waiting(&self) -> bool {
    self.viewer.doc.as_ref().is_some_and(|d| d.editor.undoes_waiting())
  }

  fn undo_many(
    &mut self,
    count: usize,
    remaining_budget_us: &mut dyn FnMut() -> u64,
  ) -> Option<Result<UndoBatch, EditorError>> {
    self.failure = msg::not_undone;
    self
      .viewer
      .with_editor(|e| e.undo_many_budget(count, remaining_budget_us))
  }

  fn redo_many(
    &mut self,
    count: usize,
    remaining_budget_us: &mut dyn FnMut() -> u64,
  ) -> Option<Result<UndoBatch, EditorError>> {
    self.failure = msg::not_redone;
    self
      .viewer
      .with_editor(|e| e.redo_many_budget(count, remaining_budget_us))
  }

  fn delete_selection(&mut self) -> bool {
    self.viewer.delete_selected_inner(self.cx)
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
    self.viewer.apply_delta(self.cx);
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
    if let Some(w) = self.window {
      self.viewer.fit_width(w);
    } else {
      self.viewer.nav.stop();
      crate::view::fit_width(&mut self.viewer.view, self.viewer.page_bounds);
      oxnote_canvas::nav::clamp(&mut self.viewer.view, self.viewer.page_bounds);
      self.viewer.redraw = true;
    }
  }

  fn record_result(&mut self, res: Result<(), EditorError>) {
    self.viewer.made += 1;
    self.viewer.edit_ended(res, Some(&self.failure));
  }
}

struct ViewerGiveUp<'a, 'c> {
  viewer: &'a mut Viewer,
  cx: &'a mut Context<'c, Viewer>,
}

impl GiveUpHost for ViewerGiveUp<'_, '_> {
  fn drain_pen(&mut self) {
    self.viewer.drain_pen(self.cx);
  }
  fn flush_commands(&mut self) {
    self.viewer.flush_commands(None, None, self.cx);
  }
  fn made_by_now(&self) -> Made {
    self.viewer.made_by_now()
  }
  fn at_stake(&mut self) -> &mut Option<Made> {
    &mut self.viewer.at_stake
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn scrolling_beside_another_window_or_on_battery_has_every_frame() {
    let options = unlimited_frames();
    assert_eq!(
      (options.inactive_frame_interval, options.low_power_frame_interval),
      (None, None)
    );
  }
}
