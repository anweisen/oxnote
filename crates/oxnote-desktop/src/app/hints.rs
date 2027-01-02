//! Tooltips and key caps, the only ones of the app. When and where a tooltip shows and the measures are shared
//! (`oxnote_ui::hint`), the keys come from the table of shortcuts.

use std::cell::Cell;

use gpui::{AnyElement, AvailableSpace, DispatchPhase, Stateful, Task};
use oxnote_editor::shortcuts::{Action, Combo, Group, SHORTCUTS};
use oxnote_ui::hint::{By, Hints, SHOW_MS, Side, look, place};
use oxnote_ui::motion;
use oxnote_ui::values::size;

use super::*;

const MAC: bool = cfg!(target_os = "macos");

/// A control: what it is and which of its kind.
type ControlId = (&'static str, usize);

#[derive(Clone, Debug, PartialEq)]
struct Tooltip {
  name: SharedString,
  keys: Option<Combo>,
  side: Side,
  control: Bounds<Pixels>,
}

/// What can cover the controls or move them away under the pointer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Scene {
  settings: bool,
  more: bool,
  sync: bool,
  card: card::CardKind,
  nav: bool,
  dock: Dock,
  size: [f32; 2],
  page: Option<PageId>,
}

/// The last event of a pointer in the window.
#[derive(Clone, Copy, Default)]
struct Pointed {
  at: gpui::Point<Pixels>,
  /// How often `at` changed.
  moves: u32,
  by: By,
  pressed: bool,
}

#[derive(Default)]
pub(super) struct Tooltips {
  hints: Hints<ControlId>,
  /// The one of the control under the pointer.
  tooltip: Option<Tooltip>,
  /// Waits for the pause of the pointer.
  pause: Option<Task<()>>,
  /// Waits for a finger long press on a cut-off title.
  pub(super) long_press: Option<Task<()>>,
  long_pressed: bool,
  pub(super) long_origin: Option<gpui::Point<Pixels>>,
  scene: Scene,
  /// Kept, as GPUI also tells of a hover while it paints, when the system has no pointer event at hand.
  pointer: Rc<Cell<Pointed>>,
  /// Where it was last drawn.
  #[cfg(gui_test)]
  drawn: Rc<Cell<Option<Bounds<Pixels>>>>,
  /// Where the controls are.
  #[cfg(gui_test)]
  controls: std::collections::BTreeMap<ControlId, Bounds<Pixels>>,
}

pub(super) fn keys_of(action: Action) -> Option<Combo> {
  action.combo()
}

/// Tells screen readers the keys.
pub(super) fn says_keys(control: Stateful<gpui::Div>, keys: Option<Combo>) -> Stateful<gpui::Div> {
  control.when_some(keys.and_then(|k| k.aria(MAC)), |d, keys| d.aria_keyshortcuts(keys))
}

/// The tooltip of a control: its name, and the keys of `action` as key caps. `border` is the width of its border.
pub(super) fn hinted(
  control: Stateful<gpui::Div>,
  id: ControlId,
  name: impl Into<SharedString>,
  action: Option<Action>,
  (side, border): (Side, f32),
  cx: &Context<Viewer>,
) -> Stateful<gpui::Div> {
  let bounds = Rc::new(Cell::new(Bounds::default()));
  let keys = action.and_then(keys_of);
  let name = SharedString::from(sentence(&name.into()));
  let at = bounds.clone();
  #[cfg(gui_test)]
  let control = super::automation::layout::button(
    control,
    format!("{}:{}", id.0, id.1),
    border,
    super::automation::layout::Text::Told,
  );
  #[cfg(gui_test)]
  let viewer = cx.entity();
  says_keys(control, keys)
    .child(
      canvas(
        move |b, _, _cx| {
          at.set(b);
          #[cfg(gui_test)]
          viewer.update(_cx, |v, _| v.tooltips.controls.insert(id, b));
        },
        |_, _, _, _| {},
      )
      .absolute()
      .inset(px(-border)),
    )
    .on_hover(cx.listener(move |this, over: &bool, window, cx| {
      let tooltip = || Tooltip {
        name: name.clone(),
        keys,
        side,
        control: bounds.get(),
      };
      this.hover_control(id, over.then(tooltip), window, cx);
    }))
}

/// Whether `text` drawn in Noto Sans at `font_size` and `weight` does not fit in `room`.
pub(super) fn text_cut(text: &str, font_size: f32, weight: gpui::FontWeight, room: Pixels, window: &Window) -> bool {
  if text.is_empty() || room <= px(0.) {
    return false;
  }
  let mut font = window.text_style().font();
  font.family = SharedString::new_static("Noto Sans"); // i18n-ok: font family
  font.weight = weight;
  let run = gpui::TextRun {
    len: text.len(),
    font,
    ..Default::default()
  };
  let line = window
    .text_system()
    .layout_line(SharedString::from(text.to_owned()), px(font_size), &[run], None);
  line.width > room + px(1.)
}

/// A title whose full text shows as a tooltip only when cut off: on hover with a mouse or pen, and on a long press with
/// a finger. `room_of`: container bounds when the title sits inside a wider drag area.
pub(super) fn hinted_cut(
  control: Stateful<gpui::Div>,
  id: ControlId,
  name: impl Into<SharedString>,
  weight: gpui::FontWeight,
  (side, border): (Side, f32),
  room_of: Option<Rc<RefCell<Option<Bounds<Pixels>>>>>,
  cx: &Context<Viewer>,
) -> Stateful<gpui::Div> {
  let bounds = Rc::new(Cell::new(Bounds::default()));
  let name: SharedString = name.into();
  let at = bounds.clone();
  #[cfg(gui_test)]
  let viewer = cx.entity();
  let hover_name = name.clone();
  let hover_bounds = bounds.clone();
  let hover_room = room_of.clone();
  let press_bounds = bounds;
  control
    .child(
      canvas(
        move |b, _, _cx| {
          at.set(b);
          #[cfg(gui_test)]
          viewer.update(_cx, |v, _| v.tooltips.controls.insert(id, b));
        },
        |_, _, _, _| {},
      )
      .absolute()
      .inset(px(-border)),
    )
    .on_hover(cx.listener(move |this, over: &bool, window, cx| {
      if !*over {
        return this.hover_control(id, None, window, cx);
      }
      let b = hover_bounds.get();
      let room = hover_room
        .as_ref()
        .and_then(|r| *r.borrow())
        .map_or(b.size.width - px(2. * border), |r| r.size.width);
      let font_size = size::TEXT * (f32::from(window.rem_size()) / 16.);
      let tip = text_cut(&hover_name, font_size, weight, room, window).then(|| Tooltip {
        name: hover_name.clone(),
        keys: None,
        side,
        control: b,
      });
      this.hover_control(id, tip, window, cx);
    }))
    .on_mouse_down(
      MouseButton::Left,
      cx.listener(move |this, e: &gpui::MouseDownEvent, window, cx| {
        if super::pointed_by(window) != By::Finger {
          return;
        }
        let b = press_bounds.get();
        let room = room_of
          .as_ref()
          .and_then(|r| *r.borrow())
          .map_or(b.size.width - px(2. * border), |r| r.size.width);
        let font_size = size::TEXT * (f32::from(window.rem_size()) / 16.);
        if !text_cut(&name, font_size, weight, room, window) {
          return;
        }
        let tip = Tooltip {
          name: name.clone(),
          keys: None,
          side,
          control: b,
        };
        this.begin_hint_long_press(id, tip, e.position, cx);
      }),
    )
    .on_mouse_up(
      MouseButton::Left,
      cx.listener(|this, _, _, _| this.cancel_hint_long_press()),
    )
    .on_mouse_up_out(
      MouseButton::Left,
      cx.listener(|this, _, _, _| this.cancel_hint_long_press()),
    )
}

/// Names of colours and window buttons stand in the middle of sentences elsewhere.
fn sentence(name: &str) -> String {
  let mut chars = name.chars();
  chars
    .next()
    .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

impl Palette {
  fn key_cap(self, text: impl Into<SharedString>) -> gpui::Div {
    let s = self.text_scale;
    div()
      .flex_none()
      .flex()
      .items_center()
      .justify_center()
      .h(px(look::CAP_HEIGHT * s))
      .min_w(px(look::CAP_MIN_WIDTH * s))
      .px(px(look::CAP_PAD_X * s))
      .rounded(px(look::CAP_RADIUS))
      .border_1()
      .border_color(rgb(self.line))
      .bg(rgb(self.rail))
      .text_size(px(look::CAP_TEXT * s))
      .font_weight(gpui::FontWeight::NORMAL)
      .text_color(rgb(self.text))
      .whitespace_nowrap()
      .child(text.into())
  }

  /// A combination as key caps, the same in tooltips, menus and settings.
  pub fn key_caps(self, lang: Lang, combo: Combo) -> gpui::Div {
    div()
      .flex()
      .flex_none()
      .items_center()
      .gap(px(look::CAP_GAP * self.text_scale))
      .children(combo.caps().map(|cap| self.key_cap(format::key(lang, MAC, cap))))
  }

  /// The text of key caps, and the width of what is around it.
  #[cfg(gui_test)]
  pub fn caps_text(lang: Lang, combo: Combo, scale: f32) -> (String, f32) {
    let caps: Vec<_> = combo.caps().map(|cap| format::key(lang, MAC, cap)).collect();
    let around = 2. * (look::CAP_PAD_X * scale + 1.) + look::CAP_GAP * scale;
    (caps.concat(), caps.len() as f32 * around)
  }

  fn tooltip(self, lang: Lang, t: &Tooltip, max_width: f32) -> AnyElement {
    let s = self.text_scale;
    div()
      .max_w(px(max_width))
      .flex()
      .items_center()
      .gap(px(look::NAME_GAP * s))
      .px(px(look::PAD_X * s))
      .py(px(look::PAD_Y * s))
      .min_h(px((look::CAP_HEIGHT + 2. * look::PAD_Y) * s))
      .rounded(px(look::RADIUS))
      .border_1()
      .border_color(rgb(self.line))
      .bg(rgb(self.panel))
      .font_family("Noto Sans")
      .text_size(px(look::TEXT * s))
      .text_color(rgb(self.text))
      .child(div().min_w_0().child(t.name.clone()))
      .children(t.keys.map(|k| self.key_caps(lang, k)))
      .into_any_element()
  }
}

impl Viewer {
  fn hint_ms(&self) -> u32 {
    self.started.elapsed().as_millis() as u32
  }

  fn hover_control(&mut self, id: ControlId, tooltip: Option<Tooltip>, _: &Window, cx: &mut Context<Self>) {
    let now = self.hint_ms();
    let drags = self.inking || self.mouse.is_some() || self.drag.is_some();
    let tips = &mut self.tooltips;
    let pointed = tips.pointer.get();
    let Some(tooltip) = tooltip else {
      if tips.hints.left(id, now) {
        cx.notify();
      }
      return;
    };
    let busy = drags || pointed.pressed;
    let Some(wait) = tips.hints.over(id, pointed.by, busy, pointed.moves, now) else {
      return;
    };
    tips.tooltip = Some(tooltip);
    if wait == 0 {
      cx.notify();
      return;
    }
    tips.pause = Some(cx.spawn(async move |this, cx| {
      let pause = Duration::from_millis(u64::from(SHOW_MS) + 1);
      cx.background_executor().timer(pause).await;
      let _ = this.update(cx, |this, cx| {
        let now = this.hint_ms();
        if this.tooltips.hints.due(now) {
          cx.notify();
        }
      });
    }));
  }

  /// A press, a key or a scroll.
  pub(super) fn dismiss_tooltip(&mut self, cx: &mut Context<Self>) {
    self.tooltips.pause = None;
    self.tooltips.long_press = None;
    self.tooltips.long_origin = None;
    self.tooltips.long_pressed = false;
    if self.tooltips.hints.dismiss(self.tooltips.pointer.get().moves) {
      cx.notify();
    }
  }

  fn begin_hint_long_press(
    &mut self,
    id: ControlId,
    tooltip: Tooltip,
    position: gpui::Point<Pixels>,
    cx: &mut Context<Self>,
  ) {
    self.tooltips.long_press = None;
    self.tooltips.long_pressed = false;
    self.tooltips.long_origin = Some(position);
    let delay = Duration::from_millis(u64::from(motion::LONG_PRESS_MS));
    self.tooltips.long_press = Some(cx.spawn(async move |this, cx| {
      cx.background_executor().timer(delay).await;
      let _ = this.update(cx, |this, cx| {
        this.tooltips.long_press = None;
        this.tooltips.long_origin = None;
        let busy = this.inking || this.mouse.is_some() || this.drag.is_some() || this.card.is_open();
        if this.tooltips.hints.long_press(id, busy) {
          this.tooltips.tooltip = Some(tooltip);
          this.tooltips.long_pressed = true;
          this.title_drag.set(false);
          cx.notify();
        }
      });
    }));
  }

  pub(super) fn cancel_hint_long_press(&mut self) {
    self.tooltips.long_press = None;
    self.tooltips.long_origin = None;
  }

  pub(super) fn take_hint_long_pressed(&mut self) -> bool {
    std::mem::take(&mut self.tooltips.long_pressed)
  }

  /// The tooltip above everything else, and what makes it go wherever the pointer is.
  pub(super) fn tooltip_layer(&mut self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
    let scene = Scene {
      settings: self.settings_open,
      more: self.more,
      sync: self.around.sync,
      card: self.card.kind,
      nav: self.around.plan.list.shown(),
      dock: self.settings_file.appearance.dock,
      size: [window.viewport_size().width, window.viewport_size().height].map(f32::from),
      page: self.selected,
    };
    let tips = &mut self.tooltips;
    if std::mem::replace(&mut tips.scene, scene) != scene {
      tips.pause = None;
      tips.hints.dismiss(tips.pointer.get().moves);
    }
    let shown = tips.tooltip.clone().filter(|_| tips.hints.shown().is_some());
    #[cfg(gui_test)]
    let drawn = {
      tips.drawn.set(None);
      tips.drawn.clone()
    };
    let (p, lang) = (self.palette(), self.lang);
    let (viewer, scrolled) = (cx.entity(), cx.weak_entity());
    let pointer = self.tooltips.pointer.clone();
    let pressed = pointer.clone();
    canvas(
      move |_, window, cx| {
        let t = shown?;
        let (c, all) = (t.control, window.viewport_size());
        let max_width = (look::MAX_WIDTH * p.text_scale).min(f32::from(all.width) - 2. * look::MARGIN);
        let mut element = p.tooltip(lang, &t, max_width);
        let free = gpui::size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
        let size = element.layout_as_root(free, window, cx);
        let [x, y] = place(
          [c.origin.x, c.origin.y, c.size.width, c.size.height].map(f32::from),
          [size.width, size.height].map(f32::from),
          [all.width, all.height].map(f32::from),
          t.side,
        )?;
        let bounds = Bounds::new(point(px(x), px(y)), size);
        #[cfg(gui_test)]
        drawn.set(Some(bounds));
        lies_over(&viewer, bounds, Over::Lets, window, cx);
        element.prepaint_at(bounds.origin, window, cx);
        Some(element)
      },
      move |_, element, window, cx| {
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, _| {
          if phase == DispatchPhase::Capture {
            let last = pointer.get();
            pointer.set(Pointed {
              at: e.position,
              moves: last.moves.wrapping_add(u32::from(last.at != e.position)),
              by: super::pointed_by(window),
              pressed: e.pressed_button.is_some(),
            });
          }
        });
        // a finger that touches where the mouse is moves nothing
        window.on_mouse_event(move |_: &MouseDownEvent, phase, window, _| {
          if phase == DispatchPhase::Capture {
            let by = super::pointed_by(window);
            pressed.set(Pointed { by, ..pressed.get() });
          }
        });
        window.on_mouse_event(move |_: &ScrollEvent, phase, _, cx| {
          if phase == DispatchPhase::Capture {
            let _ = scrolled.update(cx, |this, cx| this.dismiss_tooltip(cx));
          }
        });
        if let Some(mut element) = element {
          element.paint(window, cx);
        }
      },
    )
    .absolute()
    .size_0()
  }

  /// All shortcuts of the desktop, in the settings.
  pub(super) fn shortcut_list(&self) -> impl IntoElement {
    let (p, lang) = (self.palette(), self.lang);
    let group = |group: Group| {
      let rows = SHORTCUTS
        .iter()
        .filter(move |s| s.group == Some(group) && s.on_desktop());
      div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
          div()
            .text_color(rgb(p.muted))
            .child(format::shortcut_group(lang, group)),
        )
        .when(group == Group::Tools, |d| {
          d.child(div().text_xs().child(msg::tool_keys_hint(lang)))
        })
        .children(rows.map(|s| {
          let mut keys = Vec::new();
          for (i, combo) in s.shown().enumerate() {
            if i > 0 {
              keys.push(div().text_color(rgb(p.muted)).child(msg::keys_or(lang)));
            }
            keys.push(p.key_caps(lang, combo));
          }
          div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(div().flex_none().child(format::shortcut(lang, s.action())))
            .child(
              div()
                .min_w_0()
                .flex()
                .flex_wrap()
                .justify_end()
                .items_center()
                .gap(px(look::CAP_GAP))
                .children(keys),
            )
        }))
    };
    div()
      .flex()
      .flex_none()
      .flex_col()
      .gap_2()
      .child(
        div()
          .font_weight(gpui::FontWeight::SEMIBOLD)
          .child(msg::shortcuts(lang)),
      )
      .child(group(Group::Tools))
      .child(group(Group::General))
  }

  #[cfg(gui_test)]
  pub(super) fn control_bounds(&self) -> serde_json::Value {
    let rect = |b: &Bounds<Pixels>| [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
    let controls = self.tooltips.controls.iter();
    controls
      .map(|((name, i), b)| (format!("{name}:{i}"), rect(b)))
      .collect()
  }

  #[cfg(gui_test)]
  pub(super) fn tooltip_state(&self) -> serde_json::Value {
    let tips = &self.tooltips;
    let shown = tips.tooltip.as_ref().filter(|_| tips.hints.shown().is_some());
    let rect = |b: Bounds<Pixels>| [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
    shown.map_or(serde_json::Value::Null, |t| {
      let keys = t
        .keys
        .map(|k| k.caps().map(|c| format::key(self.lang, MAC, c)).collect::<Vec<_>>());
      serde_json::json!({
        "name": t.name.as_ref() as &str,
        "keys": keys,
        "control": rect(t.control),
        "bounds": tips.drawn.get().map(rect),
      })
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn names_begin_like_sentences() {
    assert_eq!(sentence("dark grey"), "Dark grey");
    assert_eq!(sentence("ändern"), "Ändern");
    assert_eq!(sentence("0.5 mm"), "0.5 mm");
    assert_eq!(sentence(""), "");
  }
}
