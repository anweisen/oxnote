use super::hints::hinted;
use super::*;
use gpui::{ScrollHandle, Transformation, WindowControlArea, radians};
use oxnote_ui::icons::{self, Icon};
use oxnote_ui::targets::Targets;
use oxnote_ui::values::{DARK, LIGHT, size};

/// Room for the thickest stroke sample and its outline: the dock keeps its size whatever the pen is.
pub(super) const SAMPLE_HEIGHT: f32 = 13.;

/// How much is left of what is in a button that is off, as on the web.
pub(super) const OFF: f32 = 0.48;

#[derive(Clone, Copy)]
pub(super) struct Palette {
  pub panel: u32,
  pub rail: u32,
  /// Ground of menus.
  pub raised: u32,
  pub text: u32,
  pub muted: u32,
  pub hover: u32,
  pub line: u32,
  /// Outline of a control that nothing else shows.
  pub edge: u32,
  pub accent: u32,
  pub selected: u32,
  /// Text and icons on `selected`.
  pub on: u32,
  pub warning: u32,
  pub bad: u32,
  /// Smallest side of a control at 100 % text in logical pixels (mouse or finger).
  pub base_target: f32,
  /// Smallest side of a control in logical pixels (mouse or finger), scaled with text size.
  pub target: f32,
  /// Interface text scale (1.0 = 100 %).
  pub text_scale: f32,
  /// Icon side in logical pixels, scaled with text size.
  pub icon: f32,
}

/// A piece of the window that is built again only when its state changes, else shown as it was. What it draws comes
/// from that state alone; focus and the pointer reach it by themselves.
pub(super) struct Part<S> {
  view: gpui::Entity<PartView>,
  shown: Option<S>,
  /// What it was last built from.
  #[cfg(gui_test)]
  pub drawn: Option<S>,
  #[cfg(gui_test)]
  pub built: u64,
}

type Draw = fn(&mut Viewer, &mut Window, &mut Context<Viewer>) -> gpui::AnyElement;

struct PartView {
  viewer: gpui::WeakEntity<Viewer>,
  draw: Draw,
}

impl Render for PartView {
  fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
    let drawn = self.viewer.update(cx, |viewer, cx| {
      viewer.chrome_built += 1;
      (self.draw)(viewer, window, cx)
    });
    drawn.unwrap_or_else(|_| div().into_any_element())
  }
}

/// Built again only when GPUI draws the whole window without its caches, as after a change of the focus or when the
/// pointer enters: what the pieces are built for then is no fault of theirs.
#[cfg(gui_test)]
pub(super) struct Refreshes(pub u64);

#[cfg(gui_test)]
impl Refreshes {
  pub fn size() -> gpui::StyleRefinement {
    gpui::StyleRefinement::default().absolute().size_0()
  }
}

#[cfg(gui_test)]
impl Render for Refreshes {
  fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
    self.0 += 1;
    div()
  }
}

pub(super) trait PartState: Clone + PartialEq + 'static {
  /// The size of what is drawn: it is laid out without being built.
  fn size(&self) -> gpui::StyleRefinement;
}

impl<S: PartState> Part<S> {
  pub fn new(draw: Draw, cx: &mut Context<Viewer>) -> Self {
    let viewer = cx.weak_entity();
    Self {
      view: cx.new(|_| PartView { viewer, draw }),
      shown: None,
      #[cfg(gui_test)]
      drawn: None,
      #[cfg(gui_test)]
      built: 0,
    }
  }

  pub fn show(&mut self, state: S, window: &Window) -> gpui::AnyElement {
    #[cfg(gui_test)]
    if super::automation::layout::active() {
      self.shown = None;
    }
    // GPUI collects the accessibility tree while building: a piece that is not built is missing in it
    if self.shown.as_ref() == Some(&state) && !window.is_a11y_active() {
      return self.view.clone().cached(state.size()).into_any_element();
    }
    // A frame has begun, too late for a notify. Without the cache it is built in any case.
    self.shown = Some(state);
    self.view.clone().into_any_element()
  }

  /// Built again in the next frame.
  pub fn notify(&self, cx: &mut App) {
    self.view.update(cx, |_, cx| cx.notify());
  }

  fn state(&mut self) -> Option<S> {
    #[cfg(gui_test)]
    {
      self.drawn.clone_from(&self.shown);
      self.built += 1;
    }
    self.shown.clone()
  }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct SyncButton {
  pub state: oxnote_store::SyncState,
  pub tooltip: SharedString,
  pub can_mark_seen: bool,
  pub write: oxnote_store::WriteState,
}

impl SyncButton {
  /// `None` is an explicit OneNote read-only import. Uses the shared `SyncState::resolve` rule.
  pub fn of(
    lang: Lang,
    status: Option<&SyncStatus>,
    seen: &oxnote_store::SeenConflicts,
    mut host: oxnote_store::SyncHost,
  ) -> Self {
    let has_unseen_lost = status.is_some_and(|s| s.has_unseen_lost(seen));
    host.lost_seen = !has_unseen_lost;
    let state = oxnote_store::SyncState::resolve(status, host);
    Self {
      state,
      write: host.write,
      tooltip: format::sync_copy(lang, state, host.write, None, None).tooltip.into(),
      can_mark_seen: has_unseen_lost,
    }
  }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct TitleState {
  pub lang: Lang,
  light: bool,
  touch: bool,
  text_size: crate::settings::TextSize,
  nav: bool,
  /// Only what is said there of the commands.
  plan: Plan,
  more: bool,
  name: SharedString,
  sync: Option<SyncButton>,
  sync_open: bool,
  sync_card_open: bool,
  sync_anim_tick: u64,
  settings_open: bool,
  /// Whether there is something to undo and to redo.
  history: [bool; 2],
  gear_focused: bool,
  fullscreen: bool,
  maximized: bool,
  /// The app draws the window's buttons.
  controls: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct TreeState {
  pub lang: Lang,
  light: bool,
  touch: bool,
  text_size: crate::settings::TextSize,
  width: f32,
  open: bool,
  /// Which tree, and what it was changed to last.
  revision: u64,
  rows: usize,
  cursor: usize,
  focused: bool,
  selected: Option<PageId>,
  /// Which load is on its way.
  loading: Option<u64>,
  status: SharedString,
  zoom_percent: i32,
  last_switch_ms: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct DockState {
  pub lang: Lang,
  pub light: bool,
  pub finger: bool,
  pub text_size: crate::settings::TextSize,
  pub place: Dock,
  /// Of the tools.
  pub labels: Labels,
  /// They do not fit and have the buttons that scroll them.
  pub scrolls: bool,
  /// Which of them has the focus, in the order of [`Strip::focus`].
  pub focused: Option<usize>,
  pub tool: Option<Tool>,
  pub shown: Option<Tool>,
  pub pen: Option<(InkTool, ToolSettings)>,
  /// Whether a finger draws and the active touch mode, when pen/touch input is present.
  pub touch: Option<(bool, TouchMode)>,
  pub touch_anim_tick: u64,
}

/// The row of the tools.
pub(super) struct Strip {
  pub scroll: ScrollHandle,
  /// Of the tools, then of the colours and widths.
  pub focus: Vec<FocusHandle>,
  /// The one that was scrolled into view.
  focused: Option<usize>,
  scrolls: Rc<Cell<bool>>,
  measured: Rc<Cell<[Option<Measured>; 2]>>,
}

/// The row of the tools in the last frame, along its direction.
#[derive(Clone, Copy)]
struct Measured {
  side: bool,
  labels: Labels,
  text_size: crate::settings::TextSize,
  /// Of all of it, seen or not.
  length: Pixels,
  /// What of the window it does not get.
  beside: Pixels,
}

impl Strip {
  pub fn new(cx: &App) -> Self {
    let of_pen = |tool| {
      let presets = Presets::of(tool);
      presets.colors.len() + presets.widths_mm.len()
    };
    let most = [InkTool::Pen, InkTool::Pencil, InkTool::Highlighter].map(of_pen);
    let all = TOOLS.len() + most.into_iter().max().unwrap_or(0);
    Self {
      scroll: ScrollHandle::new(),
      focus: (0..all)
        .map(|i| {
          cx.focus_handle()
            .tab_stop(true)
            .tab_index(if i < TOOLS.len() { 10 } else { 12 })
        })
        .collect(),
      focused: None,
      scrolls: Rc::default(),
      measured: Rc::default(),
    }
  }

  /// Whether the row has to scroll in a window of this size. Known before it is drawn while only the size is new: to
  /// find out from the picture costs a second one.
  fn scrolls(
    &self,
    side: bool,
    labels: Labels,
    touch: bool,
    text_size: crate::settings::TextSize,
    window: gpui::Size<Pixels>,
  ) -> bool {
    let measured = self.measured.get()[usize::from(touch)];
    if let Some(m) = measured.filter(|m| (m.side, m.labels, m.text_size) == (side, labels, text_size)) {
      let all = if side { window.height } else { window.width };
      self.scrolls.set(m.length > all - m.beside);
    }
    self.scrolls.get()
  }

  /// Measures the row in the dock, in which it is the first child. Another answer than the one drawn changes the next
  /// frame.
  pub fn probe(
    &self,
    side: bool,
    labels: Labels,
    touch: bool,
    text_size: crate::settings::TextSize,
    cx: &Context<Viewer>,
  ) -> impl IntoElement + use<> {
    let (scroll, scrolls, viewer) = (self.scroll.clone(), self.scrolls.clone(), cx.weak_entity());
    let measured = self.measured.clone();
    canvas(
      move |dock, window, _| {
        let last = (0..).map_while(|i| scroll.bounds_for_item(i)).last();
        let (Some(first), Some(last)) = (scroll.bounds_for_item(0), last) else {
          return;
        };
        let all = window.viewport_size();
        // without the padding of the dock
        let (length, room, all) = match side {
          true => (last.bottom() - first.top(), dock.size.height - px(8.), all.height),
          false => (last.right() - first.left(), dock.size.width - px(16.), all.width),
        };
        let mut slots = measured.get();
        slots[usize::from(touch)] = Some(Measured {
          side,
          labels,
          text_size,
          length,
          beside: all - room,
        });
        measured.set(slots);
        let more = length > room;
        if scrolls.replace(more) != more {
          window.on_next_frame(move |_, cx| {
            let _ = viewer.update(cx, |_, cx| cx.notify());
          });
        }
      },
      |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
  }
}

/// Tooltips open towards the page.
pub(super) fn hint_side(dock: Dock) -> Side {
  match dock {
    Dock::Top => Side::Below,
    Dock::Left => Side::Right,
    Dock::Right => Side::Left,
  }
}

/// The rest of the title bar moves the window.
const CAPTION: [WindowControlArea; 4] = [
  WindowControlArea::Drag,
  WindowControlArea::Min,
  WindowControlArea::Max,
  WindowControlArea::Close,
];

/// Of the tools: their width beside the canvas, their height above it.
pub(super) fn dock_thickness(place: Dock, touch: bool, text: f32) -> f32 {
  match place {
    Dock::Top => Targets::new(touch).dock_height_at(text),
    _ => 96. * text,
  }
}

impl PartState for TitleState {
  fn size(&self) -> gpui::StyleRefinement {
    gpui::StyleRefinement::default()
      .flex_none()
      .w_full()
      .h(px(Targets::new(self.touch).title_height_at(self.text_size.scale())))
  }
}

impl PartState for TreeState {
  fn size(&self) -> gpui::StyleRefinement {
    gpui::StyleRefinement::default().flex_none().h_full().w(px(self.width))
  }
}

impl DockState {
  pub fn thickness(&self) -> f32 {
    dock_thickness(self.place, self.finger, self.text_size.scale())
  }
}

impl PartState for DockState {
  fn size(&self) -> gpui::StyleRefinement {
    let size = gpui::StyleRefinement::default().flex_none();
    match self.place {
      Dock::Top => size.w_full().h(px(self.thickness())),
      _ => size.h_full().w(px(self.thickness())),
    }
  }
}

/// The icon of a control, if it has one.
fn icon_of(id: &str) -> Option<Icon> {
  Some(match id {
    "navigation" => Icon::Rail,
    "open-file" => Icon::File,
    "open-folder" => Icon::Folder,
    "fit" => Icon::Fit,
    "insert" => Icon::Insert,
    "replace-pdf" => Icon::Replace,
    "more" => Icon::More,
    "undo" => Icon::Undo,
    "redo" => Icon::Redo,
    "settings" => Icon::Gear,
    "t-hand" => Icon::Hand,
    "t-pen" => Icon::Pen,
    "t-pencil" => Icon::Pencil,
    "t-marker" => Icon::Marker,
    "t-eraser" => Icon::Eraser,
    "t-lasso" => Icon::Lasso,
    "t-text" => Icon::Text,
    "close" | "close-sync" => Icon::Close,
    _ => return None,
  })
}

fn icon(id: &str, color: u32, icon_size: f32) -> Option<gpui::Svg> {
  let data = match id {
    "minimize" => glyph::static_svg_bytes(icons::WINDOW_MINIMIZE),
    "maximize" => glyph::static_svg_bytes(icons::WINDOW_MAXIMIZE),
    _ => glyph::static_icon_svg_bytes(icon_of(id)?),
  };
  Some(svg().text_color(rgb(color)).data(data).size(px(icon_size)).flex_none())
}

impl Palette {
  pub fn new(light: bool, touch: bool, text: f32) -> Self {
    let c = if light { LIGHT } else { DARK };
    let targets = Targets::new(touch);
    Self {
      panel: c.panel.rgb(),
      rail: c.rail.rgb(),
      raised: c.raised.rgb(),
      text: c.fg.rgb(),
      muted: c.dim.rgb(),
      hover: c.hover.rgb(),
      line: c.line.rgb(),
      edge: c.edge.rgb(),
      accent: c.accent.rgb(),
      selected: c.sel.rgb(),
      on: c.on.rgb(),
      warning: c.warn.rgb(),
      bad: c.bad.rgb(),
      base_target: targets.target(),
      target: targets.target_at(text),
      text_scale: text,
      icon: size::ICON * text,
    }
  }

  pub fn button(self, id: &'static str, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    self.control(id, label, false)
  }
  /// The fill of a control and the one under the pointer, which rests on it after a tap: it must look selected there
  /// too.
  pub fn fills(self, selected: bool) -> [gpui::Rgba; 2] {
    match selected {
      true => [rgb(self.selected); 2],
      false => [rgba(0), rgb(self.hover)],
    }
  }

  /// Fill and glyph of a window button under the pointer and pressed, as Windows 11 has them.
  fn caption_fills(self, close: bool) -> [[gpui::Rgba; 2]; 2] {
    match close {
      true => [[rgb(0xc42b1c), rgb(0xffffff)], [rgba(0xc42b1ce6), rgba(0xffffffb3)]],
      false => [
        [rgb(self.hover), rgb(self.text)],
        [rgba(self.hover << 8 | 0x99), rgb(self.muted)],
      ],
    }
  }

  /// A stroke as the pen would draw it now, outlined because any ink colour can be close to that of the dock.
  pub fn stroke_sample(self, color: Color, width_mm: f32) -> gpui::Div {
    div()
      .rounded_full()
      .w(px(42. * self.text_scale))
      .h(px(
        ((width_mm * 3.78).clamp(1., SAMPLE_HEIGHT - 2.) + 2.) * self.text_scale,
      ))
      .border_1()
      .border_color(rgb(self.muted))
      .bg(rgb(u32::from_be_bytes([0, color.r, color.g, color.b])))
  }

  fn control(self, id: &'static str, label: impl Into<SharedString>, selected: bool) -> gpui::Stateful<gpui::Div> {
    let [base, hover] = self.fills(selected);
    self
      .shape(id, label, selected, 1.)
      .tab_index(10)
      .cursor_pointer()
      .bg(base)
      .hover(move |d| d.bg(hover))
      .active(move |d| d.bg(rgb(self.selected)))
      .focus_visible(move |s| s.border_color(rgb(self.accent)))
  }

  /// A button that does nothing now: it looks like that, and Tab passes it.
  pub fn off(self, id: &'static str, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    self.shape(id, label, false, OFF)
  }

  /// `shows`: how much of the icon and the name is seen.
  fn shape(
    self,
    id: &'static str,
    label: impl Into<SharedString>,
    selected: bool,
    shows: f32,
  ) -> gpui::Stateful<gpui::Div> {
    let label: SharedString = label.into();
    let says = id != "navigation" && !label.is_empty();
    div()
      .id(id)
      .role(gpui::Role::Button)
      .aria_label(label.clone())
      .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
      .flex_none()
      .flex()
      .items_center()
      .justify_center()
      .min_w(px(self.target))
      .h(px(self.target))
      .px(px(if says { 7. } else { 6. }))
      .whitespace_nowrap()
      .rounded(px(size::RADIUS))
      .border_2()
      .border_color(rgba(0))
      .gap(px(4.))
      .children(icon(id, if selected { self.on } else { self.muted }, self.icon).map(|icon| icon.opacity(shows)))
      .when(selected, |d| d.text_color(rgb(self.on)))
      .when(says && shows == 1., |d| d.child(label.clone()))
      .when(says && shows < 1., |d| d.child(div().opacity(shows).child(label)))
  }
  /// A button whose label goes on in a second line where it is wider than its place.
  pub fn wraps(self, d: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    d.whitespace_normal()
      .h_auto()
      .min_w(px(self.target))
      .min_h(px(self.target))
      .max_w_full()
  }

  /// What happened, until it is dismissed.
  pub fn banner(
    self,
    lang: Lang,
    [id, dismiss]: [&'static str; 2],
    Message { text, more }: Message,
    bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    on_dismiss: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
  ) -> gpui::Div {
    div()
      .flex()
      .flex_none()
      .items_start()
      .gap_2()
      .px_2()
      .child(
        div()
          .id(id)
          .role(gpui::Role::Alert)
          .aria_label(text.clone())
          .relative()
          .flex_1()
          .min_w_0()
          .py(px(7.))
          .text_color(rgb(self.warning))
          .child(text)
          .child(bounds_probe(bounds)),
      )
      .when(!more.is_empty(), |d| {
        d.child(div().flex_none().py(px(7.)).text_color(rgb(self.muted)).child(more))
      })
      .child(
        self
          .wraps(self.button(dismiss, msg::dismiss(lang)))
          .map(|d| {
            #[cfg(gui_test)]
            let d = super::automation::layout::button(d, dismiss, 2., super::automation::layout::Text::Told);
            d
          })
          .on_press(dismiss, on_dismiss),
      )
  }

  pub fn toggle(self, id: &'static str, label: impl Into<SharedString>, selected: bool) -> gpui::Stateful<gpui::Div> {
    self.control(id, label, selected).aria_selected(selected)
  }
}

impl Viewer {
  pub(super) fn title_state(&self, window: &Window) -> TitleState {
    let fullscreen = window.is_fullscreen();
    #[cfg_attr(not(gui_test), allow(unused_mut, reason = "tests ask for the buttons"))]
    let mut client = matches!(window.window_decorations(), gpui::Decorations::Client { .. });
    #[cfg(gui_test)]
    {
      client |= std::env::var_os("OXNOTE_CAPTION").is_some();
    }
    #[cfg_attr(not(gui_test), allow(unused_mut, reason = "preview overrides state in gui_test"))]
    let mut sync = self.doc.is_some().then(|| self.sync_label.clone());
    #[cfg(gui_test)]
    if let (Some(btn), Some(preview)) = (&mut sync, self.glyphs.sync_preview) {
      btn.state = preview;
      btn.tooltip = format::sync_tooltip(self.lang, preview).into();
    }
    TitleState {
      lang: self.lang,
      light: self.settings_file.appearance.light,
      touch: self.targets.touch(),
      text_size: self.text_size(),
      nav: self.around.plan.list.shown(),
      plan: Plan {
        commands: self.around.plan.commands,
        history: self.around.plan.history,
        ..Plan::default()
      },
      more: self.more,
      name: match &self.doc {
        Some(d) => d.title.clone(),
        None => SharedString::new_static("oxnote"),
      },
      sync,
      sync_open: self.sync_open,
      sync_card_open: self.card.kind == card::CardKind::Sync,
      sync_anim_tick: if self.glyphs.sync_morph.is_some()
        || self.glyphs.sync_confirm.is_some()
        || self.glyphs.pressing(card::CardKind::Sync)
      {
        self.glyphs.frame
      } else {
        0
      },
      settings_open: self.settings_open,
      history: self.history(),
      gear_focused: self.settings_button_focus.is_focused(window),
      fullscreen,
      maximized: window.is_maximized(),
      controls: !fullscreen && (cfg!(windows) || client && cfg!(target_os = "linux")),
    }
  }

  pub(super) fn tree_state(&self, width: f32, window: &Window) -> TreeState {
    let tree = self.doc.as_ref().map(|d| &d.tree);
    TreeState {
      lang: self.lang,
      light: self.settings_file.appearance.light,
      touch: self.targets.touch(),
      text_size: self.text_size(),
      width,
      open: tree.is_some(),
      revision: tree.map_or(0, |t| t.revision()),
      rows: tree.map_or(0, |t| t.visible.len()),
      cursor: tree.map_or(0, |t| t.cursor),
      focused: self.tree_focus.is_focused(window),
      selected: self.selected,
      loading: self.loading.current(),
      status: self.status(),
      zoom_percent: (self.view.zoom * 100.0).round() as i32,
      last_switch_ms: self.last_switch_ms,
    }
  }

  pub(super) fn dock_state(&mut self, labels: Labels, window: &Window) -> DockState {
    let focused = self.strip.focus.iter().position(|f| f.is_focused(window));
    if std::mem::replace(&mut self.strip.focused, focused) != focused
      && let Some(i) = focused
    {
      // behind the tools there are a line, and the touch switch with one
      let beside = if i < TOOLS.len() {
        0
      } else {
        1 + 2 * usize::from(self.host.pen_input().is_some())
      };
      self.strip.scroll.scroll_to_item(i + beside);
    }
    let place = self.settings_file.appearance.dock;
    let pen = self.tool.and_then(Tool::ink);
    let touch = self.host.pen_input().map(|p| {
      let router = p.router.borrow();
      (router.touch_draws(), router.mode())
    });
    // at a side there is always room for the names
    let labels = if place == Dock::Top { labels } else { Labels::Named };
    let finger = self.targets.touch();
    let text_size = self.text_size();
    DockState {
      lang: self.lang,
      light: self.settings_file.appearance.light,
      finger,
      text_size,
      place,
      labels,
      scrolls: self
        .strip
        .scrolls(place != Dock::Top, labels, finger, text_size, window.viewport_size()),
      focused,
      tool: self.tool,
      shown: self.shown_tool(),
      pen: pen.map(|t| (t, *self.settings.tool(t))),
      touch,
      touch_anim_tick: if self.glyphs.touch_morph.is_some() || self.glyphs.pressing(card::CardKind::Touch) {
        self.glyphs.frame
      } else {
        0
      },
    }
  }

  pub(super) fn draw_title_bar(&mut self, _: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
    let Some(s) = self.title_bar.state() else {
      return div().into_any_element();
    };
    let scale = s.text_size.scale();
    let p = Palette::new(s.light, s.touch, scale);
    let s = &s;
    div()
      .w_full()
      .h(px(Targets::new(s.touch).title_height_at(scale)))
      .flex()
      .flex_none()
      .items_center()
      .bg(rgb(p.rail))
      .border_b_1()
      .border_color(rgb(p.line))
      .pl(px(if cfg!(target_os = "macos") && !s.fullscreen {
        82.
      } else {
        6.
      }))
      .child(hinted(
        p.toggle("navigation", msg::notebook_navigation(s.lang), s.nav)
          .flex_initial()
          .w(px(p.target))
          .min_w(px(p.base_target))
          .h(px(p.target))
          .px_0()
          .relative()
          .track_focus(&self.nav_focus)
          .child(bounds_probe(self.nav_button.clone()))
          .aria_expanded(s.nav)
          .on_press(
            "navigation:0",
            cx.listener(|this, _, window, cx| this.toggle_navigation(window, cx)),
          ),
        ("navigation", 0),
        msg::notebook_navigation(s.lang),
        None,
        (Side::Below, 2.),
        cx,
      ))
      .when(s.plan.commands == Labels::More, |d| {
        d.child(hinted(
          p.toggle("more", "", s.more)
            .flex_initial()
            .w(px(p.target))
            .min_w(px(p.base_target))
            .h(px(p.target))
            .px_0()
            .aria_label(msg::more(s.lang))
            .aria_expanded(s.more)
            .on_press(
              "more:0",
              cx.listener(|this, _, window, cx| this.toggle_more(window, cx)),
            ),
          ("more", 0),
          msg::more(s.lang),
          None,
          (Side::Below, 2.),
          cx,
        ))
      })
      .child(self.commands(&s.plan, None, s.history, cx))
      .child(self.drag_area(&s.name, cx))
      .when_some(s.sync.as_ref(), |d, sync| {
        let now = Instant::now();
        let glyph = glyph::sync_glyph(
          sync.state,
          self.glyphs.sync_morph.as_ref(),
          self.glyphs.sync_confirm,
          self.glyphs.press_scale(card::CardKind::Sync, now),
          p,
          now,
        );
        let [base, hover] = p.fills(s.sync_open || s.sync_card_open);
        let btn = div()
          .id("sync")
          .role(gpui::Role::Button)
          .aria_label(sync.tooltip.clone())
          .aria_expanded(s.sync_open || s.sync_card_open)
          .track_focus(&self.sync_focus)
          .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
              window.prevent_default();
              this.begin_card_long_press(card::CardKind::Sync, e.position, window, cx);
            }),
          )
          .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_card_press(cx)))
          .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_card_press(cx)))
          .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, _, window, cx| {
              window.prevent_default();
              this.open_sync_card(cx);
            }),
          )
          .flex_initial()
          .flex()
          .items_center()
          .justify_center()
          .w(px(p.target))
          .min_w(px(p.base_target))
          .h(px(p.target))
          .rounded(px(size::RADIUS))
          .cursor_pointer()
          .border_2()
          .border_color(rgba(0))
          .bg(base)
          .hover(move |d| d.bg(hover))
          .active(move |d| d.bg(rgb(p.selected)))
          .focus_visible(move |s| s.border_color(rgb(p.accent)))
          .relative()
          .child(bounds_probe(self.sync_button.clone()))
          .child(glyph)
          .on_press(
            "sync:0",
            cx.listener(|this, _, window, cx| {
              if !this.take_card_long_pressed() {
                this.click_sync(window, cx);
              }
            }),
          );
        d.child(hinted(
          btn,
          ("sync", 0),
          sync.tooltip.clone(),
          None,
          (Side::Below, 2.),
          cx,
        ))
      })
      .child({
        let gear_bounds = self.settings_button.clone();
        let gear = p
          .toggle("settings", "", s.settings_open)
          .flex_initial()
          .w(px(p.target))
          .min_w(px(p.base_target))
          .h(px(p.target))
          .px_0()
          .relative()
          .track_focus(&self.settings_button_focus)
          .when(s.gear_focused, |d| d.border_color(rgb(p.accent)))
          .aria_label(msg::settings(s.lang))
          .aria_expanded(s.settings_open)
          .child(bounds_probe(gear_bounds))
          .on_press(
            "settings:0",
            cx.listener(|this, _, window, cx| this.toggle_settings(true, window, cx)),
          );
        let name = msg::settings(s.lang);
        hinted(
          gear,
          ("settings", 0),
          name,
          Some(Action::Settings),
          (Side::Below, 2.),
          cx,
        )
      })
      .child(self.caption(s, cx))
      .into_any_element()
  }

  pub(super) fn draw_tree_pane(&mut self, _: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
    let Some(s) = self.tree_pane.state() else {
      return div().into_any_element();
    };
    let p = Palette::new(s.light, s.touch, s.text_size.scale());
    let status = &s.status;
    let host = self.host.name(s.lang);
    let zoom = s.zoom_percent as u64;
    let info = match s.last_switch_ms {
      None => msg::view_info(s.lang, msg::ViewInfo { status, host, zoom }),
      Some(ms) => msg::view_switch(
        s.lang,
        msg::ViewSwitch {
          status,
          host,
          zoom,
          ms: &format!("{ms:.1}"),
        },
      ),
    };
    div()
      .id("navigation-pane")
      .bg(rgb(p.rail))
      .when(s.rows > 0, |d| {
        d.track_focus(&self.tree_focus)
          .role(gpui::Role::Tree)
          .aria_label(msg::notebook(s.lang))
          .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
      })
      .flex()
      .flex_col()
      .relative()
      .w(px(s.width))
      .flex_none()
      .h_full()
      .border_r_1()
      .border_color(rgb(p.line))
      .py_1()
      .px_1()
      .when(s.open, |d| {
        d.child(div().px_2().py_1().truncate().text_color(rgb(p.muted)).child(info))
      })
      // builds only the rows in view: a frame must not cost more in a larger notebook
      .child({
        let width = s.width;
        uniform_list(
          "tree",
          s.rows,
          cx.processor(move |this, range: std::ops::Range<usize>, window, cx| this.rows(range, width, window, cx)),
        )
        .track_scroll(&self.tree_scroll)
        .flex_1()
        .min_h_0()
        .w_full()
      })
      .when(s.rows == 0, |d| {
        let hint = match self.loading.path().filter(|_| s.loading.is_some()) {
          Some(path) => msg::loading_file(s.lang, &path.file_name().unwrap_or(path.as_os_str()).to_string_lossy()),
          None if s.open => msg::no_pages(s.lang).to_owned(),
          None => {
            let [file, folder] = [Action::OpenFile, Action::OpenFolder].map(|a| crate::language::keys(s.lang, a));
            msg::open_hint(
              s.lang,
              msg::OpenHint {
                file: &file,
                folder: &folder,
              },
            )
          }
        };
        d.child(
          div()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .p_3()
            .text_color(rgb(p.muted))
            .child(hint),
        )
      })
      .into_any_element()
  }

  pub(super) fn draw_dock(&mut self, _: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
    match self.dock.state() {
      Some(s) => self.pen_row(&s, cx).into_any_element(),
      None => div().into_any_element(),
    }
  }

  /// A button that scrolls the tools by what is seen of them.
  pub(super) fn strip_arrow(&self, id: &'static str, s: &DockState, cx: &Context<Self>) -> impl IntoElement + use<> {
    let (p, side, back) = (
      Palette::new(s.light, s.finger, s.text_size.scale()),
      s.place != Dock::Top,
      id == "previous",
    );
    let name = if back {
      msg::previous_tools(s.lang)
    } else {
      msg::more_tools(s.lang)
    };
    let turn = f32::from(u8::from(back)) * 180. + if side { 90. } else { 0. };
    let arrow = svg()
      .text_color(rgb(p.muted))
      .data(glyph::static_icon_svg_bytes(Icon::Arrow))
      .size(px(p.icon))
      .flex_none()
      .with_transformation(Transformation::rotate(radians(turn.to_radians())));
    let button = p
      .button(id, "")
      .aria_label(name)
      .tab_index(14)
      .size(px(p.target))
      .px_0()
      .child(arrow)
      .on_press(
        format_args!("{id}:0"), // i18n-ok: control id
        cx.listener(move |this, _, _, cx| {
          let scroll = &this.strip.scroll;
          let (seen, most, mut at) = (scroll.bounds().size, scroll.max_offset(), scroll.offset());
          let by = if back { 1. } else { -1. };
          if side {
            at.y = (at.y + seen.height * by).clamp(-most.y, px(0.));
          } else {
            at.x = (at.x + seen.width * by).clamp(-most.x, px(0.));
          }
          scroll.set_offset(at);
          this.dock.notify(cx);
        }),
      );
    hinted(button, (id, 0), name, None, (hint_side(s.place), 2.), cx)
  }

  pub(super) fn palette(&self) -> Palette {
    Palette::new(
      self.settings_file.appearance.light,
      self.targets.touch(),
      self.text_scale(),
    )
  }

  pub(super) fn appearance_controls(&self, cx: &Context<Self>) -> impl IntoElement {
    let p = self.palette();
    let prefs = self.settings_file.appearance;
    let text_size = self.text_size();
    div()
      .flex()
      .flex_col()
      .flex_none()
      .gap_2()
      .child(msg::appearance(self.lang))
      .child(
        div().flex().flex_wrap().gap_1().children(
          [
            ("dark", msg::dark(self.lang), false),
            ("light", msg::light(self.lang), true),
          ]
          .map(|(key, label, light)| {
            p.wraps(p.toggle(label, label, prefs.light == light))
              .map(|d| {
                #[cfg(gui_test)]
                let d = {
                  let text = super::automation::layout::Text::Wraps(label, 14., 1.);
                  super::automation::layout::button(d, key, 2., text)
                };
                d
              })
              .relative()
              .child(bounds_probe(self.choices[usize::from(light)].clone()))
              .tab_index(5)
              .on_press(
                key,
                cx.listener(move |this, _, _, cx| {
                  this.settings_file.appearance.light = light;
                  this.settings_file.save(&this.settings);
                  cx.notify();
                }),
              )
          }),
        ),
      )
      .child(div().mt_2().child(msg::pen_dock(self.lang)))
      .child(
        div().flex().flex_wrap().gap_1().children(
          [
            ("top", msg::top(self.lang), Dock::Top),
            ("left", msg::left(self.lang), Dock::Left),
            ("right", msg::right(self.lang), Dock::Right),
          ]
          .map(|(key, label, dock)| {
            p.wraps(p.toggle(label, label, prefs.dock == dock))
              .map(|d| {
                #[cfg(gui_test)]
                let d = {
                  let text = super::automation::layout::Text::Wraps(label, 14., 1.);
                  super::automation::layout::button(d, key, 2., text)
                };
                d
              })
              .relative()
              .child(bounds_probe(
                self.choices[match dock {
                  Dock::Top => 2,
                  Dock::Left => 3,
                  Dock::Right => 4,
                }]
                .clone(),
              ))
              .tab_index(6)
              .on_press(
                key,
                cx.listener(move |this, _, window, cx| {
                  this.lay_out_by(window, cx, move |this, _, cx| {
                    this.settings_file.appearance.dock = dock;
                    this.settings_file.save(&this.settings);
                    this.redraw = true;
                    cx.notify();
                  })
                }),
              )
          }),
        ),
      )
      .child(div().mt_2().child(msg::text_size(self.lang)))
      .child(
        div().flex().flex_wrap().gap_1().children(
          ["text-size-100", "text-size-125", "text-size-150", "text-size-200"]
            .into_iter()
            .zip(crate::settings::TextSize::ALL)
            .enumerate()
            .map(|(i, (id, size))| {
              let label = msg::text_size_percent(self.lang, u64::from(size.percent()));
              p.wraps(p.toggle(id, label.clone(), text_size == size))
                .map(|d| {
                  #[cfg(gui_test)]
                  let d = {
                    let key = format!("text-size:{i}"); // i18n-ok: control id
                    let text = super::automation::layout::Text::Wraps(&label, 14., 1.);
                    super::automation::layout::button(d, key, 2., text)
                  };
                  d
                })
                .relative()
                .child(bounds_probe(self.choices[5 + i].clone()))
                .tab_index(6)
                .on_press(
                  format_args!("text-size:{i}"), // i18n-ok: control id
                  cx.listener(move |this, _, window, cx| {
                    this.lay_out_by(window, cx, move |this, _, cx| {
                      this.settings_file.appearance.text_size = size;
                      this.settings_file.save(&this.settings);
                      this.redraw = true;
                      cx.notify();
                    })
                  }),
                )
            }),
        ),
      )
  }
  fn minimize(&mut self, window: &mut Window) {
    if !self.asks("minimize") {
      window.minimize_window();
    }
  }

  fn maximize(&mut self, window: &mut Window) {
    if !self.asks("maximize") {
      window.zoom_window();
    }
  }

  fn caption(&self, s: &TitleState, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let (p, maximized) = (Palette::new(s.light, s.touch, s.text_size.scale()), s.maximized);
    let caption_w = Targets::new(s.touch).caption_width();
    div().flex().items_center().flex_none().h_full().when(s.controls, |d| {
      d.children(
        [
          ("minimize", "−", 1),
          ("maximize", if maximized { "❐" } else { "□" }, 2),
          ("close", "×", 3),
        ]
        .map(|(id, label, i)| {
          let [hover, pressed] = p.caption_fills(id == "close");
          let look = |[fill, text]: [gpui::Rgba; 2]| move |s: gpui::StyleRefinement| s.bg(fill).text_color(text);
          let glyph = |[_, text]: [gpui::Rgba; 2]| move |s: gpui::StyleRefinement| s.text_color(text);
          let name = match id {
            "minimize" => msg::minimize(s.lang), // i18n-ok: control id
            "maximize" => msg::maximize(s.lang),
            _ => msg::close(s.lang),
          };
          div()
            .id(id)
            .group(id)
            .role(gpui::Role::Button)
            .aria_label(name)
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .w(px(caption_w))
            .h_full()
            .text_size(px(16.))
            .relative()
            .child(bounds_probe(self.caption[i].clone()))
            .hover(look(hover))
            .active(look(pressed))
            .when(!cfg!(windows), |d| {
              d.on_press(
                format_args!("{id}:0"),
                cx.listener(move |this, _, w, cx| match id {
                  "minimize" => this.minimize(w),
                  "maximize" => this.maximize(w),
                  _ => {
                    this.try_shutdown(w, cx);
                  }
                }),
              )
            })
            .map(|d| {
              if id == "maximize" && maximized {
                d.child(label)
              } else {
                let svg = icon(id, p.text, size::ICON).map(|svg| {
                  svg
                    .id("glyph")
                    .group_hover(id, glyph(hover))
                    .group_active(id, glyph(pressed))
                });
                d.children(svg)
              }
            })
            .map(|d| hinted(d, (id, 0), name, None, (Side::Below, 0.), cx))
        }),
      )
    })
  }
  /// Tells GPUI which parts of the window Windows takes for its title bar and its buttons. GPUI forgets that with every
  /// frame and does not repeat it for a view it keeps, so it cannot be part of the title bar.
  pub(super) fn caption_areas(&self, _cx: &Context<Self>) -> impl IntoElement + use<> {
    let buttons = self.title_bar.shown.as_ref().is_some_and(|s| s.controls);
    let n = if buttons { CAPTION.len() } else { 1 };
    let slots = self.caption.clone();
    #[cfg(gui_test)]
    let viewer = _cx.entity();
    canvas(
      move |_, window, _| {
        std::array::from_fn::<_, 4, _>(|i| {
          let bounds = (*slots[i].borrow()).filter(|_| i < n)?;
          Some((CAPTION[i], window.insert_hitbox(bounds, HitboxBehavior::Normal)))
        })
      },
      move |_, told, window, _cx| {
        #[cfg(gui_test)]
        viewer.update(_cx, |this, _| {
          this.caption_told = told.iter().flatten().cloned().collect()
        });
        for (area, hitbox) in told.into_iter().flatten() {
          window.insert_window_control_hitbox(area, hitbox);
        }
      },
    )
    .absolute()
    .size_0()
  }

  fn drag_area(&self, name: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let name: SharedString = name.to_owned().into();
    let title = hints::hinted_cut(
      div()
        .id("title-text")
        .max_w_full()
        .truncate()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(name.clone()),
      ("title", 0),
      name,
      gpui::FontWeight::SEMIBOLD,
      (Side::Below, 0.),
      Some(self.caption[0].clone()),
      cx,
    );
    div()
      .id("drag")
      .flex_1()
      .min_w_0()
      .h_full()
      .flex()
      .items_center()
      .justify_center()
      .overflow_hidden()
      .relative()
      .child(bounds_probe(self.caption[0].clone()))
      .map(|d| {
        #[cfg(windows)]
        let d = d.on_mouse_up(MouseButton::Right, |e, w, cx| {
          crate::host::system_menu(w, e.position, cx)
        });
        d
      })
      .when(!cfg!(windows), |d| {
        let dragging = self.title_drag.clone();
        let pressed = dragging.clone();
        let released = dragging.clone();
        d.on_mouse_up(MouseButton::Left, move |_, _, _| released.set(false))
          .on_mouse_down(MouseButton::Left, move |_, _, _| pressed.set(true))
          .on_mouse_move(move |e, w, _| {
            if dragging.replace(false) && e.pressed_button == Some(MouseButton::Left) {
              w.start_window_move()
            }
          })
          .on_mouse_down(MouseButton::Right, |e, w, _| w.show_window_menu(e.position))
          .on_click(|e, w, _| {
            if e.click_count() == 2 {
              if cfg!(target_os = "macos") {
                w.titlebar_double_click()
              } else {
                w.zoom_window()
              }
            }
          })
      })
      .child(title)
  }
}

pub(super) fn resize_edges(window: &Window) -> Vec<gpui::Div> {
  use gpui::ResizeEdge::*;
  if !cfg!(target_os = "linux")
    || window.is_maximized()
    || window.is_fullscreen()
    || !matches!(window.window_decorations(), gpui::Decorations::Client { .. })
  {
    return Vec::new();
  }
  [Top, Bottom, Left, Right, TopLeft, TopRight, BottomLeft, BottomRight]
    .into_iter()
    .map(|edge| {
      let d = div()
        .absolute()
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, w, _| w.start_window_resize(edge));
      let corner = px(8.);
      let thickness = px(4.);
      match edge {
        Top => d
          .top_0()
          .left_0()
          .w_full()
          .h(thickness)
          .cursor(CursorStyle::ResizeUpDown),
        Bottom => d
          .bottom_0()
          .left_0()
          .w_full()
          .h(thickness)
          .cursor(CursorStyle::ResizeUpDown),
        Left => d
          .left_0()
          .top_0()
          .h_full()
          .w(thickness)
          .cursor(CursorStyle::ResizeLeftRight),
        Right => d
          .right_0()
          .top_0()
          .h_full()
          .w(thickness)
          .cursor(CursorStyle::ResizeLeftRight),
        TopLeft => d
          .top_0()
          .left_0()
          .size(corner)
          .cursor(CursorStyle::ResizeUpLeftDownRight),
        TopRight => d
          .top_0()
          .right_0()
          .size(corner)
          .cursor(CursorStyle::ResizeUpRightDownLeft),
        BottomLeft => d
          .bottom_0()
          .left_0()
          .size(corner)
          .cursor(CursorStyle::ResizeUpRightDownLeft),
        BottomRight => d
          .bottom_0()
          .right_0()
          .size(corner)
          .cursor(CursorStyle::ResizeUpLeftDownRight),
      }
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use gpui::{AbsoluteLength, DefiniteLength, Length};

  use super::*;

  #[test]
  fn window_buttons_look_pressed_and_the_cross_shows_on_red() {
    for light in [false, true] {
      let p = Palette::new(light, false, 1.);
      for close in [false, true] {
        let [hover, pressed] = p.caption_fills(close);
        assert_ne!(hover, pressed);
        for [fill, glyph] in [hover, pressed] {
          let luma = |c: gpui::Rgba| 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
          assert!((luma(fill) - luma(glyph)).abs() > 0.4, "light: {light}, close: {close}");
        }
      }
    }
  }

  #[test]
  fn the_sync_button_resolves_shared_state_and_seen_conflicts() {
    use oxnote_store::{ConflictId, ConflictKind, MemoryStorage, OrderKey, SeenConflicts, SyncState};
    let nb = oxnote_core::Notebook::new("N");
    let store = Store::create(MemoryStorage::new(), nb.id, uuid::Uuid::from_u128(1)).unwrap();
    let mut status = store.sync_status();
    let empty = SeenConflicts::default();
    let state =
      |s: &SyncStatus, seen: &SeenConflicts| SyncButton::of(Lang::En, Some(s), seen, Default::default()).state;
    assert_eq!(state(&status, &empty), SyncState::InSync);
    (status.conflict_count, status.merged_count) = (2, 2);
    assert_eq!(state(&status, &empty), SyncState::InSync);
    let key = |d: u128, seq: u64| OrderKey {
      clock: seq,
      device: uuid::Uuid::from_u128(d),
      seq,
    };
    let cid = ConflictId::of(
      ConflictKind::Overwritten,
      uuid::Uuid::from_u128(9),
      Some("title"),
      key(1, 2),
      key(2, 1),
    );
    status.conflict_count = 3;
    status.lost_ids = vec![cid].into();
    assert_eq!(state(&status, &empty), SyncState::LostEdits);
    let mut seen = SeenConflicts::default();
    seen.join(&oxnote_store::SeenConflicts::presented(&status));
    assert_eq!(state(&status, &seen), SyncState::InSync);
    status.writable = false;
    assert_eq!(state(&status, &seen), SyncState::Paused);
    assert_eq!(
      SyncButton::of(Lang::En, None, &empty, Default::default()).state,
      SyncState::ReadOnly
    );
    assert_eq!(
      SyncButton::of(Lang::En, None, &empty, Default::default()).tooltip,
      "Sync: View only"
    );
  }

  fn contrast(a: gpui::Rgba, b: gpui::Rgba) -> f32 {
    let light = |c: gpui::Rgba| {
      let [r, g, b] = [c.r, c.g, c.b].map(|v| match v <= 0.04045 {
        true => v / 12.92,
        false => ((v + 0.055) / 1.055).powf(2.4),
      });
      0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
  }

  #[test]
  fn a_selected_control_looks_selected_under_the_pointer() {
    for p in [true, false].map(|light| Palette::new(light, false, 1.)) {
      let ([_, hovered], [selected, selected_hovered]) = (p.fills(false), p.fills(true));
      assert_eq!(selected_hovered, selected);
      assert_ne!(selected_hovered, hovered);
      for behind in [p.panel, p.rail] {
        assert_ne!(selected, rgb(behind));
      }
    }
  }

  #[test]
  fn the_stroke_sample_shows_in_every_colour_and_keeps_its_place() {
    for p in [true, false].map(|light| Palette::new(light, false, 1.)) {
      for tool in [InkTool::Pen, InkTool::Pencil, InkTool::Highlighter] {
        let presets = Presets::of(tool);
        for (color, width) in (presets.colors.iter()).flat_map(|c| presets.widths_mm.iter().map(move |w| (c, *w))) {
          let mut sample = p.stroke_sample(color.color, width);
          let style = sample.style();
          let fill = style
            .background
            .as_ref()
            .and_then(gpui::Fill::color)
            .and_then(|b| b.as_solid());
          let edge = style.border_color.or(fill).unwrap();
          let seen = contrast(edge.into(), rgb(p.panel));
          assert!(seen >= 3.0, "{} at {seen:.2}:1", color.name);
          let Some(Length::Definite(DefiniteLength::Absolute(AbsoluteLength::Pixels(height)))) = style.size.height
          else {
            panic!("a fixed height");
          };
          assert!(height <= px(SAMPLE_HEIGHT), "{width} mm: {height:?}");
        }
      }
    }
  }
}
