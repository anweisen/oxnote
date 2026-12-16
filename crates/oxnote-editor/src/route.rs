//! Which pointer does what, before anything reaches the editor: once a pen has been seen, fingers pan (one) and zoom
//! (two) while the pen draws; without a pen the mouse and fingers draw with the tool. A finger or palm touching while
//! the pen is near or down is ignored. Pure state, fed by the hosts' pointer events (Windows `WM_POINTER`, browser
//! `PointerEvent`) in pixels and milliseconds.

/// A pen that reported hovering this recently (ms) still counts as near: a palm landing then is ignored.
pub const PEN_NEAR_MS: f64 = 300.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
  Mouse,
  Touch,
  Pen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Button {
  #[default]
  Primary,
  Middle,
  Secondary,
}

/// Pointer press context supplied to [`InputRouter::down`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Press {
  pub hand: bool,
  pub button: Button,
  pub ctrl: bool,
}

/// What touch does with a drawing tool selected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TouchMode {
  /// Draws until a pen is seen or expected, then pans and zooms.
  #[default]
  Auto,
  Draw,
  Pan,
}

impl TouchMode {
  pub fn name(self) -> &'static str {
    match self {
      TouchMode::Auto => "auto",
      TouchMode::Draw => "draw",
      TouchMode::Pan => "pan",
    }
  }

  pub fn parse(s: &str) -> Option<Self> {
    match s.trim() {
      "auto" => Some(TouchMode::Auto),
      "draw" => Some(TouchMode::Draw),
      "pan" => Some(TouchMode::Pan),
      _ => None,
    }
  }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Route {
  /// Not used: a palm, a finger beside the pen, a third finger, the right mouse button.
  Ignore,
  /// The pointer acts on the page with the active tool.
  Pointer,
  /// The pen takes over: the touch stroke in progress (a palm that landed first) is cancelled, then as `Pointer`.
  CancelThenPointer,
  /// The mouse gesture in progress ends, then as `Pointer`.
  EndThenPointer,
  /// The pointer drags the view; later `moved` returns `View`, `up` returns `Pointer`.
  Pan,
  /// Part of a touch pan/zoom; nothing to do now.
  Gesture,
  /// Part of a touch pan/zoom or `Pan` drag: pan by (`dx`, `dy`) pixels, then zoom by `factor` keeping the pixel `at`
  /// in place.
  View {
    dx: f32,
    dy: f32,
    factor: f32,
    at: (f32, f32),
  },
  /// The last finger of a touch gesture that moved the view lifted (start a fling).
  Release,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Primary {
  id: u32,
  device: Device,
  /// Last pixel position while dragging the view (`Route::Pan`); `None` for `Route::Pointer`.
  pan_at: Option<(f32, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Finger {
  id: u32,
  at: (f32, f32),
}

#[derive(Clone, Debug, Default)]
pub struct InputRouter {
  mode: TouchMode,
  pen_seen: bool,
  pen_expected: bool,
  /// When the pen last reported hovering; `None` once it left.
  pen_near: Option<f64>,
  /// The active non-touch-gesture pointer (drawing or panning).
  primary: Option<Primary>,
  /// Fingers of the pan/zoom gesture, at most two.
  fingers: Vec<Finger>,
  /// Whether the current touch gesture has produced at least one `View`.
  gesture_moved: bool,
  /// Whether two fingers were down during the current touch gesture: its lift never flings.
  gesture_pinched: bool,
}

impl InputRouter {
  pub fn new(mode: TouchMode, pen_seen: bool) -> Self {
    Self {
      mode,
      pen_seen,
      ..Default::default()
    }
  }

  pub fn mode(&self) -> TouchMode {
    self.mode
  }

  pub fn set_mode(&mut self, mode: TouchMode) {
    self.mode = mode;
  }

  pub fn pen_seen(&self) -> bool {
    self.pen_seen
  }

  /// Platform signal that a pen is available (e.g. Windows digitizer); not persisted as `pen_seen`.
  pub fn set_pen_expected(&mut self, expected: bool) {
    self.pen_expected = expected;
  }

  /// Whether touch draws with a drawing tool selected (the mode, resolved).
  pub fn touch_draws(&self) -> bool {
    match self.mode {
      TouchMode::Auto => !(self.pen_seen || self.pen_expected),
      TouchMode::Draw => true,
      TouchMode::Pan => false,
    }
  }

  /// Whether fingers pan and zoom instead of drawing (`!touch_draws()`).
  pub fn pen_mode(&self) -> bool {
    !self.touch_draws()
  }

  /// The pen hovers in range at `t` (ms); true if this is the first pen seen.
  pub fn pen_hover(&mut self, t: f64) -> bool {
    self.pen_near = Some(t);
    !std::mem::replace(&mut self.pen_seen, true)
  }

  /// The pen left the range.
  pub fn pen_leave(&mut self) {
    self.pen_near = None;
  }

  fn pen_near(&self, t: f64) -> bool {
    self
      .pen_near
      .is_some_and(|near| (0.0..=PEN_NEAR_MS).contains(&(t - near)))
  }

  /// A pointer goes down at pixel `at`.
  pub fn down(&mut self, id: u32, device: Device, at: (f32, f32), t: f64, press: Press) -> Route {
    match device {
      Device::Pen => {
        self.pen_seen = true;
        self.pen_near = Some(t);
        // fingers on the page now are a resting hand: their pan stops
        self.fingers.clear();
        self.gesture_moved = false;
        self.gesture_pinched = false;
        let route = match self.primary {
          Some(Primary {
            device: Device::Pen, ..
          }) => return Route::Ignore,
          Some(Primary {
            device: Device::Touch, ..
          }) => Route::CancelThenPointer,
          Some(Primary {
            device: Device::Mouse, ..
          }) => Route::EndThenPointer,
          None => Route::Pointer,
        };
        self.primary = Some(Primary {
          id,
          device,
          pan_at: None,
        });
        route
      }
      Device::Mouse => {
        if self.primary.is_some() {
          return Route::Ignore;
        }
        match press.button {
          Button::Secondary => Route::Ignore,
          Button::Middle => {
            self.primary = Some(Primary {
              id,
              device,
              pan_at: Some(at),
            });
            Route::Pan
          }
          Button::Primary if press.hand || press.ctrl => {
            self.primary = Some(Primary {
              id,
              device,
              pan_at: Some(at),
            });
            Route::Pan
          }
          Button::Primary => {
            self.primary = Some(Primary {
              id,
              device,
              pan_at: None,
            });
            Route::Pointer
          }
        }
      }
      Device::Touch => {
        if self.primary.is_some() || self.pen_near(t) {
          return Route::Ignore;
        }
        if !press.hand && self.touch_draws() && self.fingers.is_empty() {
          self.primary = Some(Primary {
            id,
            device,
            pan_at: None,
          });
          return Route::Pointer;
        }
        if self.fingers.len() >= 2 {
          return Route::Ignore;
        }
        if self.fingers.is_empty() {
          self.gesture_moved = false;
          self.gesture_pinched = false;
        }
        self.fingers.push(Finger { id, at });
        self.gesture_pinched |= self.fingers.len() == 2;
        Route::Gesture
      }
    }
  }

  /// A pointer moves to pixel `at`.
  pub fn moved(&mut self, id: u32, at: (f32, f32)) -> Route {
    if let Some(p) = &mut self.primary
      && p.id == id
    {
      return match &mut p.pan_at {
        Some(last) => {
          let (dx, dy) = (at.0 - last.0, at.1 - last.1);
          *last = at;
          Route::View {
            dx,
            dy,
            factor: 1.0,
            at,
          }
        }
        None => Route::Pointer,
      };
    }
    let Some(i) = self.fingers.iter().position(|f| f.id == id) else {
      return Route::Ignore;
    };
    let before = self.fingers.clone();
    self.fingers[i].at = at;
    let after = &self.fingers;
    let route = match (before.as_slice(), after.as_slice()) {
      ([a], [b]) => Route::View {
        dx: b.at.0 - a.at.0,
        dy: b.at.1 - a.at.1,
        factor: 1.0,
        at: b.at,
      },
      ([a0, a1], [b0, b1]) => {
        let (ma, mb) = (mid(a0.at, a1.at), mid(b0.at, b1.at));
        let (da, db) = (dist(a0.at, a1.at), dist(b0.at, b1.at));
        Route::View {
          dx: mb.0 - ma.0,
          dy: mb.1 - ma.1,
          factor: if da > 1.0 && db > 1.0 { db / da } else { 1.0 },
          at: mb,
        }
      }
      _ => Route::Ignore,
    };
    if matches!(route, Route::View { .. }) {
      self.gesture_moved = true;
    }
    route
  }

  /// A pointer lifts or is cancelled.
  pub fn up(&mut self, id: u32) -> Route {
    if self.primary.is_some_and(|p| p.id == id) {
      self.primary = None;
      return Route::Pointer;
    }
    match self.fingers.iter().position(|f| f.id == id) {
      Some(i) => {
        self.fingers.remove(i);
        let pinched = self.fingers.is_empty() && std::mem::take(&mut self.gesture_pinched);
        if self.fingers.is_empty() && std::mem::take(&mut self.gesture_moved) && !pinched {
          Route::Release
        } else {
          Route::Gesture
        }
      }
      None => Route::Ignore,
    }
  }
}

fn mid(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
  ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
}

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
  (a.0 - b.0).hypot(a.1 - b.1)
}

#[cfg(test)]
mod tests {
  use super::*;

  const MOUSE: u32 = 1;
  const PEN: u32 = 2;
  const F1: u32 = 10;
  const F2: u32 = 11;
  const F3: u32 = 12;

  fn draw_press() -> Press {
    Press::default()
  }

  fn hand_press() -> Press {
    Press {
      hand: true,
      ..Default::default()
    }
  }

  #[test]
  fn without_a_pen_mouse_and_finger_draw() {
    let mut r = InputRouter::default();
    assert!(r.touch_draws());
    assert!(!r.pen_mode());
    assert_eq!(
      r.down(F1, Device::Touch, (10.0, 10.0), 0.0, draw_press()),
      Route::Pointer
    );
    assert_eq!(r.moved(F1, (20.0, 10.0)), Route::Pointer);
    assert_eq!(
      r.down(F2, Device::Touch, (50.0, 50.0), 5.0, draw_press()),
      Route::Ignore,
      "one stroke at a time"
    );
    assert_eq!(r.moved(F2, (60.0, 50.0)), Route::Ignore);
    assert_eq!(r.up(F2), Route::Ignore);
    assert_eq!(r.up(F1), Route::Pointer);
    assert_eq!(
      r.down(MOUSE, Device::Mouse, (0.0, 0.0), 10.0, draw_press()),
      Route::Pointer
    );
    assert_eq!(r.up(MOUSE), Route::Pointer);
  }

  #[test]
  fn after_the_pen_one_finger_pans_and_the_pen_draws() {
    let mut r = InputRouter::default();
    assert_eq!(r.down(PEN, Device::Pen, (0.0, 0.0), 0.0, draw_press()), Route::Pointer);
    assert_eq!(r.up(PEN), Route::Pointer);
    r.pen_leave();
    assert!(!r.touch_draws());
    assert!(r.pen_mode());
    assert_eq!(
      r.down(F1, Device::Touch, (100.0, 100.0), 1000.0, draw_press()),
      Route::Gesture
    );
    assert_eq!(
      r.moved(F1, (90.0, 130.0)),
      Route::View {
        dx: -10.0,
        dy: 30.0,
        factor: 1.0,
        at: (90.0, 130.0)
      }
    );
    assert_eq!(r.up(F1), Route::Release);
    assert_eq!(r.moved(F1, (0.0, 0.0)), Route::Ignore, "a lifted finger is gone");
    // the mouse still draws
    assert_eq!(
      r.down(MOUSE, Device::Mouse, (0.0, 0.0), 1100.0, draw_press()),
      Route::Pointer
    );
  }

  #[test]
  fn two_fingers_zoom_at_their_centre() {
    let mut r = InputRouter::new(TouchMode::Pan, false);
    assert_eq!(
      r.down(F1, Device::Touch, (100.0, 100.0), 0.0, draw_press()),
      Route::Gesture
    );
    assert_eq!(
      r.down(F2, Device::Touch, (200.0, 100.0), 1.0, draw_press()),
      Route::Gesture
    );
    // spread to twice the distance around the same centre
    assert_eq!(
      r.moved(F1, (50.0, 100.0)),
      Route::View {
        dx: -25.0,
        dy: 0.0,
        factor: 1.5,
        at: (125.0, 100.0)
      }
    );
    let Route::View { factor, dx, at, .. } = r.moved(F2, (250.0, 100.0)) else {
      panic!()
    };
    assert!((factor - 200.0 / 150.0).abs() < 1e-5);
    assert_eq!((dx, at), (25.0, (150.0, 100.0)));
    assert_eq!(
      r.down(F3, Device::Touch, (0.0, 0.0), 2.0, draw_press()),
      Route::Ignore,
      "a third finger"
    );
    // one finger lifts: the other keeps panning from where it is
    assert_eq!(r.up(F1), Route::Gesture);
    assert_eq!(
      r.moved(F2, (260.0, 110.0)),
      Route::View {
        dx: 10.0,
        dy: 10.0,
        factor: 1.0,
        at: (260.0, 110.0)
      }
    );
  }

  #[test]
  fn palm_during_a_pen_stroke_is_ignored_and_does_not_end_it() {
    let mut r = InputRouter::new(TouchMode::Draw, false);
    assert_eq!(r.down(PEN, Device::Pen, (0.0, 0.0), 0.0, draw_press()), Route::Pointer);
    assert_eq!(
      r.down(F1, Device::Touch, (300.0, 300.0), 10.0, draw_press()),
      Route::Ignore
    );
    assert_eq!(r.moved(F1, (310.0, 300.0)), Route::Ignore);
    assert_eq!(r.moved(PEN, (5.0, 0.0)), Route::Pointer);
    assert_eq!(r.up(F1), Route::Ignore, "the palm lifting does not end the pen stroke");
    assert_eq!(r.moved(PEN, (6.0, 0.0)), Route::Pointer);
    assert_eq!(r.up(PEN), Route::Pointer);
  }

  #[test]
  fn palm_while_the_pen_hovers_is_ignored() {
    let mut r = InputRouter::default();
    assert!(r.pen_hover(0.0), "first pen");
    assert!(!r.pen_hover(100.0));
    assert_eq!(
      r.down(F1, Device::Touch, (0.0, 0.0), 200.0, draw_press()),
      Route::Ignore
    );
    r.up(F1);
    // hover went quiet (no leave message): fingers work again
    assert_eq!(
      r.down(F1, Device::Touch, (0.0, 0.0), 1000.0, draw_press()),
      Route::Gesture
    );
    r.up(F1);
    r.pen_hover(2000.0);
    r.pen_leave();
    assert_eq!(
      r.down(F1, Device::Touch, (0.0, 0.0), 2001.0, draw_press()),
      Route::Gesture
    );
  }

  #[test]
  fn the_pen_takes_over_from_a_palm_stroke_and_stops_a_pan() {
    let mut r = InputRouter::default();
    assert_eq!(r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press()), Route::Pointer);
    assert_eq!(
      r.down(PEN, Device::Pen, (5.0, 5.0), 1.0, draw_press()),
      Route::CancelThenPointer
    );
    assert_eq!(r.moved(F1, (1.0, 0.0)), Route::Ignore);
    assert_eq!(r.up(F1), Route::Ignore);
    assert_eq!(r.up(PEN), Route::Pointer);

    let mut r = InputRouter::new(TouchMode::Auto, true);
    r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press());
    assert_eq!(r.down(PEN, Device::Pen, (5.0, 5.0), 1.0, draw_press()), Route::Pointer);
    assert_eq!(r.moved(F1, (50.0, 0.0)), Route::Ignore, "the resting hand does not pan");

    let mut r = InputRouter::default();
    r.down(MOUSE, Device::Mouse, (0.0, 0.0), 0.0, draw_press());
    assert_eq!(
      r.down(PEN, Device::Pen, (5.0, 5.0), 1.0, draw_press()),
      Route::EndThenPointer
    );
    assert_eq!(
      r.down(PEN + 1, Device::Pen, (5.0, 5.0), 1.0, draw_press()),
      Route::Ignore
    );
  }

  #[test]
  fn modes_and_the_hand() {
    let mut r = InputRouter::new(TouchMode::Draw, true);
    assert!(r.touch_draws(), "draw overrides a seen pen");
    assert_eq!(
      r.down(F1, Device::Touch, (0.0, 0.0), 0.0, hand_press()),
      Route::Gesture,
      "the hand pans with fingers"
    );
    r.up(F1);
    r.set_mode(TouchMode::Pan);
    assert_eq!(r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press()), Route::Gesture);
    assert_eq!(TouchMode::parse(" pan\n"), Some(TouchMode::Pan));
    for m in [TouchMode::Auto, TouchMode::Draw, TouchMode::Pan] {
      assert_eq!(TouchMode::parse(m.name()), Some(m));
    }
  }

  #[test]
  fn pen_draws_with_the_hand_selected() {
    let mut r = InputRouter::default();
    assert_eq!(
      r.down(PEN, Device::Pen, (10.0, 20.0), 0.0, hand_press()),
      Route::Pointer
    );
    assert_eq!(r.moved(PEN, (15.0, 25.0)), Route::Pointer);
    assert_eq!(r.up(PEN), Route::Pointer);
  }

  #[test]
  fn ctrl_left_drag_pans_and_draws_nothing() {
    let mut r = InputRouter::default();
    let ctrl = Press {
      ctrl: true,
      ..Default::default()
    };
    assert_eq!(r.down(MOUSE, Device::Mouse, (100.0, 50.0), 0.0, ctrl), Route::Pan);
    assert_eq!(
      r.moved(MOUSE, (120.0, 40.0)),
      Route::View {
        dx: 20.0,
        dy: -10.0,
        factor: 1.0,
        at: (120.0, 40.0),
      }
    );
    assert_eq!(
      r.moved(MOUSE, (115.0, 55.0)),
      Route::View {
        dx: -5.0,
        dy: 15.0,
        factor: 1.0,
        at: (115.0, 55.0),
      }
    );
    assert_eq!(r.up(MOUSE), Route::Pointer);
    assert_eq!(r.moved(MOUSE, (0.0, 0.0)), Route::Ignore);
  }

  #[test]
  fn plain_left_drag_draws() {
    let mut r = InputRouter::default();
    assert_eq!(
      r.down(MOUSE, Device::Mouse, (10.0, 10.0), 0.0, draw_press()),
      Route::Pointer
    );
    assert_eq!(r.moved(MOUSE, (30.0, 25.0)), Route::Pointer);
    assert_eq!(r.up(MOUSE), Route::Pointer);
  }

  #[test]
  fn middle_drag_pans_with_any_tool() {
    let mut r = InputRouter::default();
    for hand in [false, true] {
      let press = Press {
        hand,
        button: Button::Middle,
        ctrl: false,
      };
      assert_eq!(r.down(MOUSE, Device::Mouse, (10.0, 10.0), 0.0, press), Route::Pan);
      assert_eq!(
        r.moved(MOUSE, (25.0, 5.0)),
        Route::View {
          dx: 15.0,
          dy: -5.0,
          factor: 1.0,
          at: (25.0, 5.0),
        }
      );
      assert_eq!(r.up(MOUSE), Route::Pointer);
    }
  }

  #[test]
  fn hand_mouse_drag_pans() {
    let mut r = InputRouter::default();
    assert_eq!(
      r.down(MOUSE, Device::Mouse, (40.0, 40.0), 0.0, hand_press()),
      Route::Pan
    );
    assert_eq!(
      r.moved(MOUSE, (30.0, 60.0)),
      Route::View {
        dx: -10.0,
        dy: 20.0,
        factor: 1.0,
        at: (30.0, 60.0),
      }
    );
    assert_eq!(r.up(MOUSE), Route::Pointer);
  }

  #[test]
  fn right_button_is_ignored() {
    let mut r = InputRouter::default();
    let right = Press {
      button: Button::Secondary,
      ..Default::default()
    };
    assert_eq!(r.down(MOUSE, Device::Mouse, (10.0, 10.0), 0.0, right), Route::Ignore);
    assert_eq!(r.moved(MOUSE, (20.0, 20.0)), Route::Ignore);
    assert_eq!(r.up(MOUSE), Route::Ignore);
    // does not block a left button drag
    assert_eq!(
      r.down(MOUSE + 1, Device::Mouse, (10.0, 10.0), 1.0, draw_press()),
      Route::Pointer
    );
    assert_eq!(r.up(MOUSE + 1), Route::Pointer);
  }

  #[test]
  fn modifier_change_mid_drag_keeps_route() {
    let mut r = InputRouter::default();
    let ctrl = Press {
      ctrl: true,
      ..Default::default()
    };
    assert_eq!(r.down(MOUSE, Device::Mouse, (0.0, 0.0), 0.0, ctrl), Route::Pan);
    assert_eq!(
      r.moved(MOUSE, (10.0, 0.0)),
      Route::View {
        dx: 10.0,
        dy: 0.0,
        factor: 1.0,
        at: (10.0, 0.0),
      }
    );
    assert_eq!(
      r.moved(MOUSE, (25.0, 5.0)),
      Route::View {
        dx: 15.0,
        dy: 5.0,
        factor: 1.0,
        at: (25.0, 5.0),
      }
    );
    assert_eq!(r.up(MOUSE), Route::Pointer);

    assert_eq!(
      r.down(MOUSE, Device::Mouse, (0.0, 0.0), 10.0, draw_press()),
      Route::Pointer
    );
    assert_eq!(r.moved(MOUSE, (10.0, 0.0)), Route::Pointer);
    assert_eq!(r.moved(MOUSE, (25.0, 5.0)), Route::Pointer);
    assert_eq!(r.up(MOUSE), Route::Pointer);
  }

  #[test]
  fn pen_expected_starts_in_pen_mode() {
    let mut r = InputRouter::default();
    r.set_pen_expected(true);
    assert!(r.pen_mode());
    assert!(!r.touch_draws());
    assert!(!r.pen_seen());
    assert_eq!(r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press()), Route::Gesture);
    assert_eq!(r.up(F1), Route::Gesture);

    r.set_mode(TouchMode::Draw);
    assert!(!r.pen_mode());
    assert!(r.touch_draws());
    assert_eq!(
      r.down(F1, Device::Touch, (0.0, 0.0), 10.0, draw_press()),
      Route::Pointer
    );
    assert_eq!(r.up(F1), Route::Pointer);
    assert!(!r.pen_seen(), "pen_expected does not mark pen_seen");
  }

  #[test]
  fn release_after_a_touch_pan() {
    let mut r = InputRouter::new(TouchMode::Pan, false);
    assert_eq!(
      r.down(F1, Device::Touch, (10.0, 10.0), 0.0, draw_press()),
      Route::Gesture
    );
    assert_eq!(
      r.moved(F1, (20.0, 10.0)),
      Route::View {
        dx: 10.0,
        dy: 0.0,
        factor: 1.0,
        at: (20.0, 10.0),
      }
    );
    assert_eq!(r.up(F1), Route::Release);

    // a tap without moves does not release a fling
    assert_eq!(
      r.down(F1, Device::Touch, (10.0, 10.0), 100.0, draw_press()),
      Route::Gesture
    );
    assert_eq!(r.up(F1), Route::Gesture);

    // two fingers never fling, also when the last one moves alone before it lifts
    assert_eq!(
      r.down(F1, Device::Touch, (10.0, 10.0), 200.0, draw_press()),
      Route::Gesture
    );
    assert_eq!(
      r.down(F2, Device::Touch, (50.0, 10.0), 201.0, draw_press()),
      Route::Gesture
    );
    assert!(matches!(r.moved(F1, (15.0, 10.0)), Route::View { .. }));
    assert_eq!(r.up(F1), Route::Gesture);
    assert!(matches!(r.moved(F2, (60.0, 10.0)), Route::View { factor: 1.0, .. }));
    assert_eq!(r.up(F2), Route::Gesture, "a pinch never flings");

    // the next one-finger pan flings again
    assert_eq!(
      r.down(F1, Device::Touch, (10.0, 10.0), 300.0, draw_press()),
      Route::Gesture
    );
    assert!(matches!(r.moved(F1, (20.0, 10.0)), Route::View { .. }));
    assert_eq!(r.up(F1), Route::Release);
  }
}
