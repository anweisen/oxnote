//! Floating card / menu for the sync icon (click, right click, long press) and touch switch (right click, long press).
//! Anchored beside its button, uses the shared entries from `oxnote_editor::menus`, and registers its bounds in
//! `Viewer::overlays` so the Windows child HWND cuts out around it.

use std::cell::Cell;
use std::time::{Duration, Instant};

use gpui::{
  AnyElement, AvailableSpace, Bounds, DispatchPhase, MouseButton, MouseDownEvent, Pixels, canvas, div, point, px, rgb,
  rgba, svg,
};
use oxnote_editor::menus::{SyncAction, SyncMenuCaps, TouchMenuEntry, sync_menu_actions, touch_menu_entries};
use oxnote_editor::motion;
use oxnote_editor::route::TouchMode;
use oxnote_i18n::{Lang, format};

use super::chrome::Palette;
use super::glyph::{static_sync_glyph, static_touch_glyph};
use super::*;

const CARD_WIDTH: f32 = 304.0;
const CARD_GAP: f32 = 6.0;
const CARD_MARGIN: f32 = 8.0;

const TICK_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12l5 5L19 7"/></svg>"#;
const INFO_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 11v6M12 7.5v.1"/></svg>"#;
const RETRY_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M21 5v6h-6M3 19v-6h6M4 8a9 9 0 0 1 17 3M3 13a9 9 0 0 0 17 3"/></svg>"#;
const FOLDER_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M2 19V5h7l3 3h8v3M2 19l3-8h17l-3 8z"/></svg>"#;
const COPY_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M9 9h12v12H9zM5 15H3V3h12v2"/></svg>"#;
const MENU_GEAR_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M10 2h4l1 3 2 1 3-.5 2 3.5-2 2v2l2 2-2 3.5-3-.5-2 1-1 3h-4l-1-3-2-1-3 .5L2 15l2-2v-2L2 9l2-3.5L7 6l2-1zM15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 1 1 7 0"/></svg>"#;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CardKind {
  #[default]
  None,
  Sync,
  Touch,
}

#[cfg(gui_test)]
impl CardKind {
  pub const fn as_str(self) -> Option<&'static str> {
    match self {
      Self::None => None,
      Self::Sync => Some("sync"),
      Self::Touch => Some("touch"),
    }
  }
}

pub(super) struct CardState {
  pub kind: CardKind,
  pub opened_at: Instant,
  pub bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
  pub items: Rc<RefCell<NamedBounds>>,
  pub long_press: Option<gpui::Task<()>>,
  pub long_pressed: bool,
  pub origin: Option<gpui::Point<Pixels>>,
  back: Option<FocusHandle>,
}

impl Default for CardState {
  fn default() -> Self {
    Self {
      kind: CardKind::None,
      opened_at: Instant::now(),
      bounds: Rc::new(Cell::new(None)),
      items: Rc::new(RefCell::new(NamedBounds::default())),
      long_press: None,
      long_pressed: false,
      origin: None,
      back: None,
    }
  }
}

impl CardState {
  pub fn is_open(&self) -> bool {
    self.kind != CardKind::None
  }

  pub fn open(&mut self, kind: CardKind) {
    self.kind = kind;
    self.opened_at = Instant::now();
  }

  pub fn close(&mut self) -> bool {
    if self.kind == CardKind::None {
      return false;
    }
    self.kind = CardKind::None;
    self.bounds.set(None);
    self.items.borrow_mut().clear();
    true
  }

  pub fn opening_alpha(&self, reduced_motion: bool, now: Instant) -> Option<f32> {
    if !self.is_open() || reduced_motion {
      return None;
    }
    let dur = Duration::from_millis(u64::from(motion::MENU_OPEN_MS));
    let elapsed = now.saturating_duration_since(self.opened_at);
    if elapsed >= dur {
      return None;
    }
    let t = (elapsed.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0);
    Some(motion::ease_out(t))
  }
}

fn action_svg(action: SyncAction) -> &'static str {
  match action {
    SyncAction::MarkSeen => TICK_SVG,
    SyncAction::Retry => RETRY_SVG,
    SyncAction::KeepInFolder => FOLDER_SVG,
    SyncAction::ExportCopy => COPY_SVG,
    SyncAction::ShowDetails => INFO_SVG,
  }
}

fn card_row(
  (p, scale): (Palette, f32),
  [id, key]: [&'static str; 2],
  leading: AnyElement,
  label: &'static str,
  more: Option<&'static str>,
  ticked: bool,
  items: Rc<RefCell<NamedBounds>>,
) -> gpui::Stateful<gpui::Div> {
  let scaled = move |v: f32| px(v * scale);
  div()
    .id(id)
    .role(gpui::Role::Button)
    .aria_label(label)
    .flex()
    .items_center()
    .gap(scaled(9.0))
    .w_full()
    .min_h(scaled(32.0))
    .px(scaled(9.0))
    .py(scaled(if more.is_some() { 5.0 } else { 4.0 }))
    .rounded(scaled(6.0))
    .cursor_pointer()
    .text_color(rgb(p.text))
    .focus_visible(move |d| d.bg(rgb(p.selected)))
    .hover(move |d| d.bg(rgb(p.hover)))
    .active(move |d| d.bg(rgb(p.selected)))
    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
    .relative()
    .child(
      canvas(
        move |b, _, _| {
          items.borrow_mut().push((key.to_string(), b));
        },
        |_, _, _, _| {},
      )
      .absolute()
      .inset_0(),
    )
    .child(leading)
    .child(
      div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().child(label))
        .when_some(more, |d, why| {
          d.child(div().text_size(scaled(12.0)).text_color(rgb(p.muted)).child(why))
        }),
    )
    .when(ticked, |d| {
      d.child(
        svg()
          .data(TICK_SVG.as_bytes())
          .size(scaled(16.0))
          .text_color(rgb(p.accent))
          .flex_none(),
      )
    })
}

impl Viewer {
  pub(super) fn card_key(&mut self, k: &gpui::Keystroke, window: &mut Window, cx: &mut Context<Self>) {
    let n = self.card.items.borrow().len().min(self.card_focus.len());
    if n == 0 {
      return;
    }
    let at = self.card_focus.iter().position(|f| f.is_focused(window)).unwrap_or(0);
    if matches!(k.key.as_str(), "escape" | "tab") {
      return self.dismiss_card(window, cx);
    }
    let Some(next) = choice_index(&k.key, at, n) else {
      return;
    };
    window.focus(&self.card_focus[next], cx);
    cx.notify();
  }

  fn dismiss_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    self.close_card(cx);
    if let Some(back) = self.card.back.take() {
      window.focus(&back, cx);
    }
  }

  pub(super) fn begin_card_long_press(
    &mut self,
    kind: CardKind,
    position: gpui::Point<Pixels>,
    window: &Window,
    cx: &mut Context<Self>,
  ) {
    self.card.long_press = None;
    self.card.long_pressed = false;
    self.glyphs.set_gpui_reduce_motion(cx.reduce_motion());
    if !self.inking && !self.glyphs.reduced_motion() {
      self.glyphs.press(kind, Instant::now());
      cx.notify();
    }
    if super::pointed_by(window) != oxnote_editor::hint::By::Finger {
      return;
    }
    self.card.origin = Some(position);
    cx.notify();
    let delay = Duration::from_millis(u64::from(motion::LONG_PRESS_MS));
    self.card.long_press = Some(cx.spawn(async move |this, cx| {
      cx.background_executor().timer(delay).await;
      let _ = this.update(cx, |this, cx| {
        this.card.long_press = None;
        this.card.long_pressed = true;
        match kind {
          CardKind::Sync => this.open_sync_card(cx),
          CardKind::Touch => this.open_touch_card(cx),
          CardKind::None => {}
        }
      });
    }));
  }

  pub(super) fn end_card_press(&mut self, cx: &mut Context<Self>) {
    self.cancel_card_long_press();
    if self.glyphs.release(Instant::now()) {
      cx.notify();
    }
  }

  pub(super) fn cancel_card_long_press(&mut self) {
    self.card.origin = None;
    self.card.long_press = None;
  }

  pub(super) fn take_card_long_pressed(&mut self) -> bool {
    std::mem::take(&mut self.card.long_pressed)
  }

  pub(super) fn open_sync_card(&mut self, cx: &mut Context<Self>) {
    self.dismiss_tooltip(cx);
    if self.card.kind == CardKind::Sync {
      self.card.close();
    } else {
      self.dismiss_settings();
      self.update_sync();
      self.present_losses();
      self.card.open(CardKind::Sync);
    }
    cx.notify();
  }

  pub(super) fn open_touch_card(&mut self, cx: &mut Context<Self>) {
    self.dismiss_tooltip(cx);
    if self.card.kind == CardKind::Touch {
      self.card.close();
    } else {
      self.card.open(CardKind::Touch);
    }
    cx.notify();
  }

  pub(super) fn close_card(&mut self, cx: &mut Context<Self>) -> bool {
    if self.card.close() {
      cx.notify();
      true
    } else {
      false
    }
  }

  pub(super) fn sync_actions(&self) -> Vec<SyncAction> {
    let state = self.shown_sync_state();
    let caps = SyncMenuCaps {
      can_mark_seen: self.sync_label.can_mark_seen,
      can_retry: self.doc.as_ref().is_some_and(|d| d.editor.store().is_some())
        && (state != oxnote_store::SyncState::Waiting || self.sync_label.write == oxnote_store::WriteState::Failed),
      can_folder: false,
      can_export: false,
    };
    sync_menu_actions(state, caps)
  }

  fn build_sync_card(&self, lang: Lang, p: Palette, scale: f32, cx: &Context<Self>) -> AnyElement {
    let state = self.shown_sync_state();
    let failure = self
      .writes
      .failure()
      .or_else(|| self.waiting.as_ref().map(|(why, _)| why))
      .map(|why| why.get(lang));
    let mut copy = format::sync_copy(lang, state, self.sync_label.write, failure.as_deref(), None);
    let actions = self.sync_actions();
    if state == oxnote_store::SyncState::LostEdits && !actions.contains(&SyncAction::MarkSeen) {
      copy.todo = None;
    }
    let scaled = move |v: f32| px(v * scale);
    let items = self.card.items.clone();
    div()
      .id("sync-card")
      .w(scaled(CARD_WIDTH))
      .p(scaled(4.0))
      .rounded(scaled(9.0))
      .border_1()
      .border_color(rgb(p.line))
      .bg(rgb(p.panel))
      .font_family("Noto Sans")
      .text_size(scaled(13.0))
      .text_color(rgb(p.text))
      .shadow_lg()
      .flex()
      .flex_col()
      .child(
        div()
          .px(scaled(10.0))
          .py(scaled(8.0))
          .flex()
          .items_start()
          .gap(scaled(10.0))
          .child(static_sync_glyph(state, p))
          .child(
            div()
              .flex_1()
              .min_w_0()
              .flex()
              .flex_col()
              .gap(scaled(3.0))
              .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(copy.name))
              .child(div().text_color(rgb(p.muted)).child(copy.means))
              .when_some(copy.todo, |d, todo| d.child(div().text_color(rgb(p.muted)).child(todo))),
          ),
      )
      .child(div().h(scaled(1.0)).mx(scaled(8.0)).my(scaled(4.0)).bg(rgb(p.line)))
      .children(actions.into_iter().enumerate().map(|(i, action)| {
        let (id, key) = match action {
          SyncAction::MarkSeen => ("card-mark-seen", "mark_seen"),
          SyncAction::Retry => ("card-retry", "retry"),
          SyncAction::KeepInFolder => ("card-folder", "keep_in_folder"),
          SyncAction::ExportCopy => ("card-export", "export_copy"),
          SyncAction::ShowDetails => ("card-details", "show_details"),
        };
        let icon = svg()
          .data(action_svg(action).as_bytes())
          .size(scaled(18.0))
          .text_color(rgb(p.muted))
          .flex_none()
          .into_any_element();
        card_row(
          (p, scale),
          [id, key],
          icon,
          format::sync_action(lang, action),
          None,
          false,
          items.clone(),
        )
        .track_focus(&self.card_focus[i])
        .on_click(cx.listener(move |this, _, window, cx| {
          this.dismiss_card(window, cx);
          match action {
            SyncAction::MarkSeen => this.mark_conflicts_seen(cx),
            SyncAction::Retry => this.retry_sync_now(cx),
            SyncAction::ShowDetails => this.open_sync_panel(window, cx),
            SyncAction::KeepInFolder | SyncAction::ExportCopy => {}
          }
          cx.notify();
        }))
      }))
      .into_any_element()
  }

  fn build_touch_card(&self, lang: Lang, p: Palette, scale: f32, cx: &Context<Self>) -> AnyElement {
    let mode = self
      .host
      .pen_input()
      .map_or(self.settings.touch, |pen| pen.router.borrow().mode());
    let entries = touch_menu_entries(mode);
    let scaled = move |v: f32| px(v * scale);
    let items = self.card.items.clone();
    let mut box_el = div()
      .id("touch-card")
      .w(scaled(CARD_WIDTH))
      .p(scaled(4.0))
      .rounded(scaled(9.0))
      .border_1()
      .border_color(rgb(p.line))
      .bg(rgb(p.panel))
      .font_family("Noto Sans")
      .text_size(scaled(13.0))
      .text_color(rgb(p.text))
      .shadow_lg()
      .flex()
      .flex_col()
      .child(
        div()
          .px(scaled(10.0))
          .py(scaled(8.0))
          .text_color(rgb(p.muted))
          .child(format::touch_menu_say(lang)),
      )
      .child(div().h(scaled(1.0)).mx(scaled(8.0)).my(scaled(4.0)).bg(rgb(p.line)));

    for (i, entry) in entries.into_iter().enumerate() {
      match entry {
        TouchMenuEntry::Mode {
          mode: choice,
          selected,
          has_description,
        } => {
          let (id, key) = match choice {
            TouchMode::Auto => ("card-touch-auto", "auto"),
            TouchMode::Draw => ("card-touch-draw", "draw"),
            TouchMode::Pan => ("card-touch-pan", "pan"),
          };
          let glyph = static_touch_glyph(choice, if selected { p.accent } else { p.muted });
          let why = has_description.then(|| format::touch_mode_why(lang, choice)).flatten();
          box_el = box_el.child(
            card_row(
              (p, scale),
              [id, key],
              glyph,
              format::touch_mode_label(lang, choice),
              why,
              selected,
              items.clone(),
            )
            .track_focus(&self.card_focus[i])
            .role(gpui::Role::MenuItemRadio)
            .aria_toggled(selected.into())
            .on_click(cx.listener(move |this, _, window, cx| {
              this.dismiss_card(window, cx);
              this.set_touch_mode(choice, cx);
            })),
          );
        }
        TouchMenuEntry::OpenSettings => {
          let gear = svg()
            .data(MENU_GEAR_SVG.as_bytes())
            .size(scaled(18.0))
            .text_color(rgb(p.muted))
            .flex_none()
            .into_any_element();
          box_el = box_el
            .child(div().h(scaled(1.0)).mx(scaled(8.0)).my(scaled(4.0)).bg(rgb(p.line)))
            .child(
              card_row(
                (p, scale),
                ["card-touch-settings", "settings"],
                gear,
                format::open_in_settings(lang),
                None,
                false,
                items.clone(),
              )
              .track_focus(&self.card_focus[i])
              .on_click(cx.listener(|this, _, window, cx| {
                this.dismiss_card(window, cx);
                if !this.settings_open {
                  this.toggle_settings(false, window, cx);
                }
              })),
            );
        }
      }
    }
    box_el.into_any_element()
  }

  /// Floating card overlay (sync card or touch menu). Click outside closes it cleanly.
  pub(super) fn card_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let kind = self.card.kind;
    if kind == CardKind::None {
      if let Some(back) = self.card.back.take()
        && self.card_focus.iter().any(|f| f.is_focused(window))
      {
        window.focus(&back, cx);
      }
      return div().into_any_element();
    }
    if self.card.back.is_none() {
      self.card.back = Some(window.focused(cx).unwrap_or_else(|| self.focus.clone()));
      window.focus(&self.card_focus[0], cx);
    }
    let anchor = match kind {
      CardKind::Sync => *self.sync_button.borrow(),
      CardKind::Touch => *self.touch_button.borrow(),
      CardKind::None => None,
    };
    let Some(anchor) = anchor else {
      self.card.close();
      return div().into_any_element();
    };
    let now = Instant::now();
    let alpha = self.card.opening_alpha(self.glyphs.reduced_motion(), now);
    let scale = motion::MENU_START_SCALE + (1. - motion::MENU_START_SCALE) * alpha.unwrap_or(1.);
    if alpha.is_some() {
      window.request_animation_frame();
    }
    self.card.items.borrow_mut().clear();
    let p = self.palette();
    let mut element = match kind {
      CardKind::Sync => self.build_sync_card(self.lang, p, scale, cx),
      CardKind::Touch => self.build_touch_card(self.lang, p, scale, cx),
      CardKind::None => unreachable!(),
    };
    if let Some(a) = alpha {
      element = div().opacity(a).child(element).into_any_element();
    }
    let card_bounds_slot = self.card.bounds.clone();
    let viewer = cx.entity();
    let dismiss = cx.weak_entity();
    let anchor_slot = match kind {
      CardKind::Sync => self.sync_button.clone(),
      CardKind::Touch => self.touch_button.clone(),
      CardKind::None => unreachable!(),
    };
    canvas(
      move |_, window, cx| {
        let all = window.viewport_size();
        let free = gpui::size(
          AvailableSpace::Definite(px(CARD_WIDTH * scale)),
          AvailableSpace::MaxContent,
        );
        let sz = element.layout_as_root(free, window, cx);
        let w = f32::from(all.width);
        let h = f32::from(all.height);
        let cw = f32::from(sz.width);
        let ch = f32::from(sz.height);
        let ax = f32::from(anchor.origin.x);
        let ay = f32::from(anchor.origin.y);
        let ah = f32::from(anchor.size.height);
        let left = ax.min(w - cw - CARD_MARGIN).max(CARD_MARGIN);
        let top = if ay + ah + CARD_GAP + ch <= h - CARD_MARGIN {
          ay + ah + CARD_GAP
        } else {
          (ay - CARD_GAP - ch).max(CARD_MARGIN)
        };
        let bounds = Bounds::new(point(px(left), px(top)), sz);
        card_bounds_slot.set(Some(bounds));
        viewer.update(cx, |v, _| v.overlays.push(bounds));
        element.prepaint_at(bounds.origin, window, cx);
        (element, bounds)
      },
      move |_, (mut element, bounds), window, cx| {
        let card_rect = bounds;
        let btn_slot = anchor_slot.clone();
        let dismiss_weak = dismiss.clone();
        window.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
          if phase == DispatchPhase::Capture {
            let in_card = card_rect.contains(&e.position);
            let in_btn = btn_slot.borrow().is_some_and(|b| b.contains(&e.position));
            if !in_card && !in_btn {
              let _ = dismiss_weak.update(cx, |this, cx| {
                this.close_card(cx);
              });
            }
          }
        });
        element.paint(window, cx);
      },
    )
    .absolute()
    .size_0()
    .into_any_element()
  }
}

#[allow(dead_code)]
fn _keep_rgba() -> gpui::Rgba {
  rgba(0)
}
