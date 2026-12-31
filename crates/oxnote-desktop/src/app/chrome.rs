use super::hints::hinted;
use super::*;
use gpui::WindowControlArea;

/// Room for the thickest stroke sample and its outline: the dock keeps its size whatever the pen is.
pub(super) const SAMPLE_HEIGHT: f32 = 13.;

#[derive(Clone, Copy)]
pub(super) struct Palette {
  pub panel: u32,
  pub rail: u32,
  pub text: u32,
  pub muted: u32,
  pub hover: u32,
  pub line: u32,
  pub accent: u32,
  pub selected: u32,
  pub warning: u32,
  pub bad: u32,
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
  nav: bool,
  compact: bool,
  more: bool,
  name: SharedString,
  sync: Option<SyncButton>,
  sync_open: bool,
  sync_card_open: bool,
  sync_anim_tick: u64,
  settings_open: bool,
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
  pub place: Dock,
  pub width: f32,
  pub tool: Option<Tool>,
  pub shown: Option<Tool>,
  pub pen: Option<(InkTool, ToolSettings)>,
  /// Whether a finger draws and the active touch mode, when pen/touch input is present.
  pub touch: Option<(bool, TouchMode)>,
  pub touch_anim_tick: u64,
}

const TITLE_HEIGHT: f32 = 36.;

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

fn tree_width(window: f32) -> f32 {
  (window * 0.32).clamp(156., 240.)
}

impl PartState for TitleState {
  fn size(&self) -> gpui::StyleRefinement {
    gpui::StyleRefinement::default()
      .flex_none()
      .w_full()
      .h(px(TITLE_HEIGHT))
  }
}

impl PartState for TreeState {
  fn size(&self) -> gpui::StyleRefinement {
    gpui::StyleRefinement::default()
      .flex_none()
      .h_full()
      .w(px(tree_width(self.width)))
  }
}

impl DockState {
  /// Its width beside the canvas, its height above it.
  pub fn thickness(&self) -> f32 {
    match self.place {
      Dock::Top if self.width < 1050. => 78.,
      Dock::Top => 40.,
      _ => 96.,
    }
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

fn icon(id: &str, color: u32) -> Option<gpui::Svg> {
  macro_rules! path { ($d:literal)=>{concat!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d=""#,$d,r#""/></svg>"#)}; }
  let data = match id {
    "navigation" => path!("M3 4H21V20H3ZM9 4V20"),
    "t-hand" => path!(
      "M6 13V6Q7.5 3 9 6V11 4Q10.5 1 12 4V11 5Q13.5 2 15 5V11 7Q17 5 18 7L19 14Q19 21 13 21H11Q8 21 6 18L2 12Q3 10 6 13Z"
    ),
    "t-pen" => {
      path!("M3 21 6 9 14 6 18 10 15 18ZM3 21 9 15M9 13a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0M13 5 16 2 22 8 19 11Z")
    }
    "t-pencil" => path!("M3 21 4 16 17 3Q18 2 20 4T21 7L8 20ZM4 16 8 20M14 6 18 10"),
    "t-marker" => path!("M3 21H10M5 18 8 15 6 13 16 3 22 9 12 19 10 17 8 19ZM9 10 15 16"),
    "t-eraser" => path!("M8 20 2 14 13 3 21 11 12 20ZM7 9 15 17M12 20H22"),
    "t-lasso" => {
      path!("M9 17C15 19 22 15 22 10S16 3 12 3 2 6 2 10Q2 14 5 15M5 16a2 2 0 1 0 4 0a2 2 0 1 0-4 0M7 18Q10 24 16 20")
    }
    "t-text" => path!("M4 7V4H20V7M12 4V20M8 20H16"),
    "undo" => path!("M3 10 9 4M3 10 9 16M3 10H14Q21 10 21 19"),
    "redo" => path!("M21 10 15 4M21 10 15 16M21 10H10Q3 10 3 19"),
    "fit" => path!("M3 4V20M21 4V20M6 12H18M9 9 6 12 9 15M15 9 18 12 15 15"),
    "open-folder" => path!("M2 19V5H9L11 8H22V19ZM2 10H22"),
    "open-file" => path!("M5 3H14L19 8V21H5ZM14 3V8H19M8 12H16M8 16H14"),
    "sync" => path!("M7 18H6A4.5 4.5 0 0 1 5 9A7 7 0 0 1 18.5 10A4 4 0 0 1 18 18H17M9 15 11.5 17.5 16 13"),
    "insert" => path!("M4 12H20M12 4V20"),
    "minimize" => path!("M4 12H20"),
    "maximize" => path!("M4 4H20V20H4Z"),
    "close" => path!("M5 5 19 19M19 5 5 19"),
    _ => return None,
  };
  Some(
    svg()
      .text_color(rgb(color))
      .data(data.as_bytes())
      .size(px(17.))
      .flex_none(),
  )
}

impl Palette {
  pub fn new(light: bool) -> Self {
    if light {
      Self {
        panel: 0xffffff,
        rail: 0xf4f6fa,
        text: 0x20293b,
        muted: 0x566479,
        hover: 0xe6ebf3,
        line: 0xdce1ea,
        accent: 0x2456b8,
        selected: 0xdae7ff,
        warning: 0x97410e,
        bad: 0xb3261e,
      }
    } else {
      Self {
        panel: 0x202632,
        rail: 0x181d25,
        text: 0xedf2fa,
        muted: 0xafbbcc,
        hover: 0x313b4a,
        line: 0x394352,
        accent: 0xb4d2ff,
        selected: 0x284776,
        warning: 0xffc893,
        bad: 0xff9b91,
      }
    }
  }
  pub fn button(self, id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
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
      .w(px(42.))
      .h(px((width_mm * 3.78).clamp(1., SAMPLE_HEIGHT - 2.) + 2.))
      .border_1()
      .border_color(rgb(self.muted))
      .bg(rgb(u32::from_be_bytes([0, color.r, color.g, color.b])))
  }

  fn control(self, id: &'static str, label: &'static str, selected: bool) -> gpui::Stateful<gpui::Div> {
    let [base, hover] = self.fills(selected);
    div()
      .id(id)
      .role(gpui::Role::Button)
      .aria_label(label)
      .tab_index(10)
      .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
      .flex_none()
      .flex()
      .items_center()
      .justify_center()
      .h(px(32.))
      .px(px(7.))
      .whitespace_nowrap()
      .rounded(px(5.))
      .cursor_pointer()
      .border_2()
      .border_color(rgba(0))
      .bg(base)
      .hover(move |d| d.bg(hover))
      .active(move |d| d.bg(rgb(self.selected)))
      .focus_visible(move |s| s.border_color(rgb(self.accent)))
      .gap(px(5.))
      .children(icon(id, if selected { self.accent } else { self.text }))
      .when(id != "navigation" && !label.is_empty(), |d| d.child(label))
  }
  /// What happened, below the canvas, until it is dismissed.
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
          .button(dismiss, msg::dismiss(lang))
          .map(|d| {
            #[cfg(gui_test)]
            let d = super::automation::layout::button(d, dismiss, 2., super::automation::layout::Text::Told);
            d
          })
          .on_press(dismiss, on_dismiss),
      )
  }

  pub fn toggle(self, id: &'static str, label: &'static str, selected: bool) -> gpui::Stateful<gpui::Div> {
    self
      .control(id, label, selected)
      .aria_selected(selected)
      .when(selected, |d| {
        d.text_color(rgb(self.accent))
          .relative()
          .child(div().absolute().bottom_0().h(px(2.)).w(px(14.)).bg(rgb(self.accent)))
      })
  }
}

impl Viewer {
  pub(super) fn title_state(&self, nav: bool, compact: bool, window: &Window) -> TitleState {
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
      nav,
      compact,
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

  pub(super) fn dock_state(&self, width: f32) -> DockState {
    let pen = self.tool.and_then(Tool::ink);
    let touch = self.host.pen_input().map(|p| {
      let router = p.router.borrow();
      (router.touch_draws(), router.mode())
    });
    DockState {
      lang: self.lang,
      light: self.settings_file.appearance.light,
      place: self.settings_file.appearance.dock,
      width,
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
    let p = Palette::new(s.light);
    let s = &s;
    div()
      .w_full()
      .h(px(TITLE_HEIGHT))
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
      .when(s.compact, |d| {
        d.child(hinted(
          p.toggle("more", msg::more(s.lang), s.more).on_press(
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
      .when(!s.compact, |d| d.child(self.commands(false, cx)))
      .child(self.drag_area(&s.name))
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
          .flex_none()
          .flex()
          .items_center()
          .justify_center()
          .size(px(32.))
          .rounded(px(5.))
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
          .relative()
          .track_focus(&self.settings_button_focus)
          .size(px(28.0))
          .px_0()
          .when(s.gear_focused, |d| d.border_color(rgb(p.accent)))
          .aria_label(msg::settings(s.lang))
          .aria_expanded(s.settings_open)
          .child(bounds_probe(gear_bounds))
          .child(svg().data(GEAR_SVG.as_bytes()).size(px(16.0)).text_color(rgb(p.text)))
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
    let p = Palette::new(s.light);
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
      .w(px(tree_width(s.width)))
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
      .child(
        uniform_list(
          "tree",
          s.rows,
          cx.processor(|this, range: std::ops::Range<usize>, window, cx| this.rows(range, window, cx)),
        )
        .track_scroll(&self.tree_scroll)
        .flex_1()
        .min_h_0()
        .w_full(),
      )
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

  pub(super) fn palette(&self) -> Palette {
    Palette::new(self.settings_file.appearance.light)
  }

  pub(super) fn appearance_controls(&self, cx: &Context<Self>) -> impl IntoElement {
    let p = self.palette();
    let prefs = self.settings_file.appearance;
    div()
      .flex()
      .flex_col()
      .flex_none()
      .gap_2()
      .child(msg::appearance(self.lang))
      .child(
        div().flex().gap_1().children(
          [
            ("dark", msg::dark(self.lang), false),
            ("light", msg::light(self.lang), true),
          ]
          .map(|(key, label, light)| {
            p.toggle(label, label, prefs.light == light)
              .map(|d| {
                #[cfg(gui_test)]
                let d =
                  { super::automation::layout::button(d, key, 2., super::automation::layout::Text::Line(label, 14.)) };
                d
              })
              .relative()
              .child(bounds_probe(self.choices[usize::from(light)].clone()))
              .tab_index(5)
              .flex_1()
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
        div().flex().gap_1().children(
          [
            ("top", msg::top(self.lang), Dock::Top),
            ("left", msg::left(self.lang), Dock::Left),
            ("right", msg::right(self.lang), Dock::Right),
          ]
          .map(|(key, label, dock)| {
            p.toggle(label, label, prefs.dock == dock)
              .map(|d| {
                #[cfg(gui_test)]
                let d = {
                  let text = super::automation::layout::Text::Line(label, 14.);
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
              .flex_1()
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
    let (p, maximized) = (Palette::new(s.light), s.maximized);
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
            .w(px(38.))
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
                let svg = icon(id, p.text).map(|svg| {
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

  fn drag_area(&self, name: &str) -> impl IntoElement + use<> {
    let name = name.to_owned();
    div()
      .id("drag")
      .flex_1()
      .min_w(px(44.))
      .h_full()
      .flex()
      .items_center()
      .justify_center()
      .overflow_hidden()
      .relative()
      .child(bounds_probe(self.caption[0].clone()))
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
      .child(div().truncate().font_weight(gpui::FontWeight::SEMIBOLD).child(name))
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
      let p = Palette::new(light);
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
    for p in [true, false].map(Palette::new) {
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
    for p in [true, false].map(Palette::new) {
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
