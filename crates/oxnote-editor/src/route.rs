//! Which pointer does what, before anything reaches the editor: once a pen has been seen, fingers pan (one) and zoom
//! (two) while the pen draws; without a pen the mouse and one finger draw with the tool, and two fingers that land
//! together pan and zoom. A finger or palm touching while the pen is near or down is ignored. Pure state, fed by the
//! hosts' pointer events (Windows `WM_POINTER`, browser `PointerEvent`) in pixels and milliseconds. Where touch draws,
//! a palm that lands before the pen comes into range is taken back when the pen arrives ([`Palm`]).

/// A pen that reported hovering this recently (ms) still counts as near: a palm landing then is ignored.
pub const PEN_NEAR_MS: f64 = 300.0;

/// Touch strokes that ended this shortly (ms) before the pen arrives (hover or contact) are a palm and taken back.
/// Palm strokes seen on Windows lasted 0.04-2.2 s and ended as the hand came down to write, the pen coming into hover
/// range (about 10 mm above the screen) a few hundred ms later. Timing alone cannot tell a palm from a finger stroke
/// made on purpose just before picking up the pen: that is taken back too, unless an action of the user's own (a tool
/// or touch mode change, a mouse press, another edit, a page switch) came in between.
pub const PALM_RETRACT_MS: f64 = 1000.0;

/// A touch contact whose larger side exceeds this (mm) is a palm, not a finger, and is ignored. Fingertip contacts
/// are about 8-12 mm (a flat thumb up to about 16 mm); the side of a resting hand is several centimetres.
pub const PALM_CONTACT_MM: f32 = 20.0;

/// A second finger landing this soon (ms) after the first one makes the two pan and zoom, and what the first one drew
/// goes. The fingers of a pinch land some 10 to 150 ms apart.
pub const TWO_FINGERS_MS: f64 = 300.0;

/// Later it does so only while the first finger has stayed this close (canvas pixels) to where it landed: a dot at
/// most. A stroke that went on longer and further stays, whatever else touches the screen.
pub const TWO_FINGERS_PX: f32 = 16.0;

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
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Press {
  pub hand: bool,
  pub button: Button,
  pub ctrl: bool,
  /// Larger side of a touch contact in mm, where the platform reports it.
  pub contact_mm: Option<f32>,
}

/// What a pen arriving does to touch strokes from just before it (a palm that landed first), or a second finger to the
/// stroke of the first one; see [`InputRouter::take_palm`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Palm {
  /// The touch stroke in progress is cancelled (at pen contact this comes as [`Route::CancelThenPointer`] instead).
  pub cancel: bool,
  /// Finished touch strokes that lifted at or after this time (ms, the clock of the input events) are taken
  /// back: removed without an undo step.
  pub retract_since: Option<f64>,
}

/// What touch does with a drawing tool selected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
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
  /// Not used: a palm, a finger beside the pen or a stroke, a third finger, the right mouse button.
  Ignore,
  /// The pointer acts on the page with the active tool.
  Pointer,
  /// The pen takes over: the touch stroke in progress (a palm that landed first) is cancelled, then as `Pointer`.
  CancelThenPointer,
  /// The mouse or previous same-id pen gesture in progress ends, then as `Pointer`.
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

/// The finger that draws.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Drawing {
  /// When and where it landed.
  since: f64,
  start: (f32, f32),
  at: (f32, f32),
  /// It was further than [`TWO_FINGERS_PX`] from there.
  far: bool,
}

#[derive(Clone, Debug, Default)]
pub struct InputRouter {
  tap: Option<(u32, Device, (f32, f32))>,
  mode: TouchMode,
  pen_seen: bool,
  pen_expected: bool,
  /// When the pen last reported hovering; `None` once it left.
  pen_near: Option<f64>,
  /// The active non-touch-gesture pointer (drawing or panning).
  primary: Option<Primary>,
  /// Of a `primary` that is a finger.
  drawing: Drawing,
  /// Fingers of the pan/zoom gesture, at most two.
  fingers: Vec<Finger>,
  /// Whether the current touch gesture has produced at least one `View`.
  gesture_moved: bool,
  /// Whether two fingers were down during the current touch gesture: its lift never flings.
  gesture_pinched: bool,
  /// A touch contact drew since the pen last reported: the pen arriving takes it back.
  touch_drew: bool,
  palm: Palm,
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

  /// Hosts also tell the editor to keep earlier touch strokes ([`crate::Editor::keep_touch_strokes`]), as for a mouse
  /// press.
  pub fn set_mode(&mut self, mode: TouchMode) {
    self.mode = mode;
    self.touch_drew = false;
  }

  /// Adopt another window's preferences without resetting hover or device detection.
  pub fn apply_touch_settings(&mut self, mode: TouchMode, pen_seen: bool) {
    if self.mode != mode {
      self.set_mode(mode);
    }
    self.pen_seen = pen_seen;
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

  pub fn toggled_touch(&self) -> TouchMode {
    if self.touch_draws() {
      TouchMode::Pan
    } else {
      TouchMode::Draw
    }
  }

  /// Whether fingers pan and zoom instead of drawing (`!touch_draws()`).
  pub fn pen_mode(&self) -> bool {
    !self.touch_draws()
  }

  /// The pen hovers in range at `t` (ms); true if this is the first pen seen. A touch stroke in progress is cancelled
  /// and recent ones are taken back ([`InputRouter::take_palm`]).
  pub fn pen_hover(&mut self, t: f64) -> bool {
    if let Some(Primary {
      device: Device::Touch,
      pan_at: None,
      ..
    }) = self.primary
    {
      self.primary = None;
      self.palm.cancel = true;
    }
    // a hand already resting on the page stops panning or zooming
    self.end_gesture();
    self.pen_arrives(t);
    self.pen_near = Some(t);
    !std::mem::replace(&mut self.pen_seen, true)
  }

  /// What the pen arriving or a second finger did to touch strokes since the last call ([`Palm`]); hosts apply it after
  /// every pen and touch event.
  pub fn take_palm(&mut self) -> Palm {
    std::mem::take(&mut self.palm)
  }

  /// A touch contact `id` now measures `contact_mm` (larger side): grown past [`PALM_CONTACT_MM`] it is a palm. Its
  /// stroke in progress is cancelled ([`Palm::cancel`], see [`InputRouter::take_palm`]), or the pan or zoom it is part
  /// of ends without a fling; its later moves and lift are ignored.
  pub fn touch_size(&mut self, id: u32, contact_mm: Option<f32>) {
    if !contact_mm.is_some_and(|mm| mm > PALM_CONTACT_MM) {
      return;
    }
    match self.primary {
      Some(Primary {
        id: p,
        device: Device::Touch,
        ..
      }) if p == id => {
        self.primary = None;
        self.palm.cancel = true;
      }
      _ if self.fingers.iter().any(|f| f.id == id) => self.end_gesture(),
      _ => {}
    }
  }

  fn end_gesture(&mut self) {
    self.fingers.clear();
    self.gesture_moved = false;
    self.gesture_pinched = false;
  }

  fn pen_arrives(&mut self, t: f64) {
    if std::mem::take(&mut self.touch_drew) {
      self.palm.retract_since = Some(t - PALM_RETRACT_MS);
    }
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

  /// Whether a pointer that draws, pans or zooms is down.
  pub fn pressed(&self) -> bool {
    self.primary.is_some() || !self.fingers.is_empty()
  }

  /// A pointer goes down at pixel `at`.
  pub fn down(&mut self, id: u32, device: Device, at: (f32, f32), t: f64, press: Press) -> Route {
    self.tap = None;
    match device {
      Device::Pen => {
        self.pen_arrives(t);
        self.pen_seen = true;
        self.pen_near = Some(t);
        // fingers on the page now are a resting hand: their pan stops
        self.end_gesture();
        let route = match self.primary {
          Some(Primary {
            id: old,
            device: Device::Pen,
            ..
          }) if old == id => Route::EndThenPointer,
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
        self.touch_drew = false;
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
            if !press.ctrl {
              self.tap = Some((id, device, at));
            }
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
        let palm = press.contact_mm.is_some_and(|mm| mm > PALM_CONTACT_MM);
        if self.pen_near(t) || palm {
          return Route::Ignore;
        }
        if let Some(first) = self.primary {
          let d = self.drawing;
          let together = !d.far || (0.0..=TWO_FINGERS_MS).contains(&(t - d.since));
          if first.device != Device::Touch || first.id == id || !together {
            return Route::Ignore;
          }
          self.primary = None;
          self.palm.cancel = true;
          self.gesture_moved = false;
          self.gesture_pinched = false;
          self.fingers.push(Finger { id: first.id, at: d.at });
        }
        if !press.hand && self.touch_draws() && self.fingers.is_empty() {
          self.touch_drew = true;
          self.primary = Some(Primary {
            id,
            device,
            pan_at: None,
          });
          self.drawing = Drawing {
            since: t,
            start: at,
            at,
            far: false,
          };
          return Route::Pointer;
        }
        if self.fingers.len() >= 2 {
          return Route::Ignore;
        }
        if self.fingers.is_empty() {
          self.gesture_moved = false;
          self.gesture_pinched = false;
        }
        if self.fingers.is_empty() {
          self.tap = Some((id, device, at));
        }
        self.fingers.push(Finger { id, at });
        self.gesture_pinched |= self.fingers.len() == 2;
        Route::Gesture
      }
    }
  }

  /// A pointer moves to pixel `at`.
  pub fn moved(&mut self, id: u32, at: (f32, f32)) -> Route {
    if let Some((pointer, _, start)) = self.tap
      && pointer == id
      && start != at
    {
      self.tap = None;
    }
    if let Some(p) = &mut self.primary
      && p.id == id
    {
      if p.device == Device::Touch {
        self.drawing.at = at;
        self.drawing.far |= dist(self.drawing.start, at) > TWO_FINGERS_PX;
      }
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

  /// Before a real lift only. A second contact, a drag or a context menu rules out a tap.
  pub fn tap(&self, id: u32) -> Option<(Device, (f32, f32))> {
    let (pointer, device, at) = self.tap?;
    (pointer == id && (self.primary.is_some_and(|p| p.id == id) || self.fingers.iter().any(|f| f.id == id)))
      .then_some((device, at))
  }

  pub fn cancel_tap(&mut self) {
    self.tap = None;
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
  fn a_single_still_hand_contact_can_edit_a_title() {
    for device in [Device::Touch, Device::Mouse] {
      let mut r = InputRouter::default();
      r.down(1, device, (10.0, 15.0), 0.0, hand_press());
      assert_eq!(r.tap(1), Some((device, (10.0, 15.0))));
      r.moved(1, (15.0, 15.0));
      r.moved(1, (10.0, 15.0));
      assert_eq!(r.tap(1), None);
    }
    let mut r = InputRouter::default();
    r.down(1, Device::Touch, (10.0, 15.0), 0.0, hand_press());
    r.down(2, Device::Touch, (20.0, 15.0), 0.0, hand_press());
    assert!(r.tap(1).is_none() && r.tap(2).is_none());
  }

  #[test]
  fn a_pointer_is_pressed_until_the_last_one_lifts() {
    let mut r = InputRouter::new(TouchMode::Pan, false);
    assert!(!r.pressed());
    for press in [draw_press(), hand_press()] {
      r.down(MOUSE, Device::Mouse, (0.0, 0.0), 0.0, press);
      assert!(r.pressed());
      r.up(MOUSE);
      assert!(!r.pressed());
    }
    r.down(F1, Device::Touch, (10.0, 10.0), 10.0, draw_press());
    r.down(F2, Device::Touch, (50.0, 50.0), 11.0, draw_press());
    r.up(F1);
    assert!(r.pressed(), "a finger rests");
    r.up(F2);
    assert!(!r.pressed());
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
    assert_eq!(r.moved(F1, (40.0, 10.0)), Route::Pointer);
    assert_eq!(
      r.down(F2, Device::Touch, (50.0, 50.0), 1000.0, draw_press()),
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
  fn a_second_finger_turns_a_stroke_that_has_just_begun_into_pan_and_zoom() {
    for mode in [TouchMode::Auto, TouchMode::Draw] {
      let mut r = InputRouter::new(mode, false);
      assert_eq!(
        r.down(F1, Device::Touch, (80.0, 100.0), 1000.0, draw_press()),
        Route::Pointer
      );
      assert_eq!(r.moved(F1, (100.0, 100.0)), Route::Pointer);
      let t = 1000.0 + TWO_FINGERS_MS;
      assert_eq!(
        r.down(F2, Device::Touch, (200.0, 100.0), t, draw_press()),
        Route::Gesture
      );
      assert_eq!(
        r.take_palm(),
        Palm {
          cancel: true,
          retract_since: None,
        },
        "what the first one drew goes"
      );
      // from where the first finger is now
      assert_eq!(
        r.moved(F1, (50.0, 100.0)),
        Route::View {
          dx: -25.0,
          dy: 0.0,
          factor: 1.5,
          at: (125.0, 100.0)
        }
      );
      assert_eq!(
        r.down(F3, Device::Touch, (0.0, 0.0), t + 1.0, draw_press()),
        Route::Ignore,
        "a third finger"
      );
      assert_eq!(r.up(F3), Route::Ignore);
      // one lifts: the other goes on panning, and draws nothing
      assert_eq!(r.up(F1), Route::Gesture);
      assert!(matches!(r.moved(F2, (210.0, 100.0)), Route::View { factor: 1.0, .. }));
      assert_eq!(r.up(F2), Route::Gesture, "no fling");
      assert_eq!(r.take_palm(), Palm::default());
      assert_eq!(
        r.down(F1, Device::Touch, (0.0, 0.0), t + 500.0, draw_press()),
        Route::Pointer,
        "the next finger draws"
      );
    }
  }

  #[test]
  fn a_second_finger_leaves_a_stroke_drawn_for_a_while_alone() {
    let late = 1000.0 + TWO_FINGERS_MS + 1.0;
    let mut r = InputRouter::new(TouchMode::Draw, true);
    r.down(F1, Device::Touch, (100.0, 100.0), 1000.0, draw_press());
    r.moved(F1, (100.0 + TWO_FINGERS_PX + 1.0, 100.0));
    // back at its start, as with a circle
    r.moved(F1, (100.0, 100.0));
    assert_eq!(
      r.down(F2, Device::Touch, (300.0, 100.0), late, draw_press()),
      Route::Ignore
    );
    assert_eq!(r.take_palm(), Palm::default());
    assert_eq!(r.moved(F2, (320.0, 100.0)), Route::Ignore);
    assert_eq!(r.up(F2), Route::Ignore);
    assert_eq!(r.moved(F1, (90.0, 100.0)), Route::Pointer);
    assert_eq!(r.up(F1), Route::Pointer);

    // a finger that rests has drawn a dot at most: it waits for the other one
    r.down(F1, Device::Touch, (100.0, 100.0), 5000.0, draw_press());
    r.moved(F1, (100.0 + TWO_FINGERS_PX / 2.0, 100.0));
    assert_eq!(
      r.down(F2, Device::Touch, (300.0, 100.0), 7000.0, draw_press()),
      Route::Gesture
    );
    assert!(r.take_palm().cancel);
  }

  #[test]
  fn a_second_contact_that_is_a_palm_or_beside_the_pen_takes_no_stroke() {
    let mut r = InputRouter::new(TouchMode::Draw, true);
    r.down(F1, Device::Touch, (100.0, 100.0), 1000.0, draw_press());
    let palm = Press {
      contact_mm: Some(PALM_CONTACT_MM + 5.0),
      ..Default::default()
    };
    assert_eq!(r.down(F2, Device::Touch, (300.0, 100.0), 1010.0, palm), Route::Ignore);
    assert_eq!(r.take_palm(), Palm::default());
    assert_eq!(r.up(F1), Route::Pointer);

    // the pen is down: no finger moves the page, one or two
    let mut r = InputRouter::new(TouchMode::Draw, true);
    r.down(PEN, Device::Pen, (0.0, 0.0), 2000.0, draw_press());
    for f in [F1, F2] {
      assert_eq!(
        r.down(f, Device::Touch, (100.0, 100.0), 2010.0, draw_press()),
        Route::Ignore
      );
    }
    assert_eq!(r.take_palm(), Palm::default());
    assert_eq!(r.moved(PEN, (5.0, 0.0)), Route::Pointer);
    // nor does the mouse make way
    r.up(PEN);
    r.pen_leave();
    r.down(MOUSE, Device::Mouse, (0.0, 0.0), 3000.0, draw_press());
    assert_eq!(
      r.down(F1, Device::Touch, (100.0, 100.0), 3010.0, draw_press()),
      Route::Ignore
    );
  }

  #[test]
  fn the_pen_ends_a_pinch_that_began_as_a_stroke() {
    let mut r = InputRouter::new(TouchMode::Draw, true);
    r.down(F1, Device::Touch, (100.0, 100.0), 1000.0, draw_press());
    r.down(F2, Device::Touch, (200.0, 100.0), 1050.0, draw_press());
    r.take_palm();
    assert_eq!(
      r.down(PEN, Device::Pen, (0.0, 0.0), 1100.0, draw_press()),
      Route::Pointer
    );
    assert_eq!(r.moved(F1, (50.0, 100.0)), Route::Ignore);
    assert_eq!(r.moved(PEN, (5.0, 0.0)), Route::Pointer);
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
  fn same_pen_down_after_missed_lift_ends_previous_and_begins_new() {
    let mut r = InputRouter::default();
    assert_eq!(
      r.down(PEN, Device::Pen, (10.0, 10.0), 0.0, draw_press()),
      Route::Pointer
    );
    assert_eq!(r.moved(PEN, (20.0, 10.0)), Route::Pointer);
    // missed lift: the same pen id lands again -> ends the previous contact and starts a fresh one
    assert_eq!(
      r.down(PEN, Device::Pen, (50.0, 50.0), 500.0, draw_press()),
      Route::EndThenPointer
    );
    assert_eq!(r.moved(PEN, (60.0, 50.0)), Route::Pointer);
    // a different pen is still ignored
    assert_eq!(
      r.down(PEN + 1, Device::Pen, (70.0, 50.0), 510.0, draw_press()),
      Route::Ignore
    );
    assert_eq!(r.up(PEN), Route::Pointer);
    assert!(!r.pressed());
  }

  #[test]
  fn a_touch_stroke_in_progress_is_cancelled_when_the_pen_hovers() {
    let mut r = InputRouter::new(TouchMode::Draw, true);
    assert_eq!(r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press()), Route::Pointer);
    assert_eq!(r.moved(F1, (10.0, 0.0)), Route::Pointer);
    r.pen_hover(400.0);
    assert_eq!(
      r.take_palm(),
      Palm {
        cancel: true,
        retract_since: Some(400.0 - PALM_RETRACT_MS),
      }
    );
    assert_eq!(r.take_palm(), Palm::default(), "taken once");
    assert_eq!(r.moved(F1, (20.0, 0.0)), Route::Ignore, "the palm draws no more");
    assert_eq!(r.up(F1), Route::Ignore);
    assert_eq!(
      r.down(PEN, Device::Pen, (5.0, 5.0), 450.0, draw_press()),
      Route::Pointer
    );
    assert_eq!(r.take_palm(), Palm::default());
  }

  #[test]
  fn a_touch_stroke_in_progress_is_cancelled_when_the_pen_touches() {
    let mut r = InputRouter::new(TouchMode::Draw, true);
    assert_eq!(r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press()), Route::Pointer);
    assert_eq!(
      r.down(PEN, Device::Pen, (5.0, 5.0), 300.0, draw_press()),
      Route::CancelThenPointer
    );
    assert_eq!(
      r.take_palm(),
      Palm {
        cancel: false,
        retract_since: Some(300.0 - PALM_RETRACT_MS),
      }
    );
    assert_eq!(r.moved(F1, (10.0, 0.0)), Route::Ignore);
  }

  #[test]
  fn touch_strokes_ended_just_before_the_pen_are_taken_back() {
    let arrivals: [fn(&mut InputRouter, f64); 2] = [
      |r, t| {
        r.pen_hover(t);
      },
      |r, t| {
        r.down(PEN, Device::Pen, (0.0, 0.0), t, draw_press());
      },
    ];
    for pen_at in arrivals {
      let mut r = InputRouter::new(TouchMode::Draw, true);
      assert_eq!(r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press()), Route::Pointer);
      assert_eq!(r.up(F1), Route::Pointer);
      assert_eq!(r.take_palm(), Palm::default(), "nothing before the pen");
      pen_at(&mut r, 2000.0);
      // the editor decides by the lift: one that lifted at 1000 or later goes, one that lifted earlier stays
      assert_eq!(
        r.take_palm(),
        Palm {
          cancel: false,
          retract_since: Some(2000.0 - PALM_RETRACT_MS),
        }
      );
      pen_at(&mut r, 2100.0);
      assert_eq!(r.take_palm(), Palm::default(), "taken back once");
    }
  }

  #[test]
  fn pen_mouse_and_panning_finger_strokes_are_never_taken_back() {
    let mut r = InputRouter::new(TouchMode::Draw, true);
    r.down(PEN, Device::Pen, (0.0, 0.0), 0.0, draw_press());
    r.up(PEN);
    r.pen_leave();
    r.down(MOUSE, Device::Mouse, (0.0, 0.0), 1000.0, draw_press());
    r.up(MOUSE);
    r.pen_hover(1100.0);
    assert_eq!(r.take_palm(), Palm::default());

    // the mouse in between is the user's own action: the finger stroke before it stays
    r.pen_leave();
    r.down(F1, Device::Touch, (0.0, 0.0), 2000.0, draw_press());
    r.up(F1);
    r.down(MOUSE, Device::Mouse, (0.0, 0.0), 2100.0, draw_press());
    r.up(MOUSE);
    r.pen_hover(2200.0);
    assert_eq!(r.take_palm(), Palm::default());

    // fingers that pan draw nothing to take back
    let mut r = InputRouter::new(TouchMode::Pan, true);
    assert_eq!(r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press()), Route::Gesture);
    r.moved(F1, (10.0, 0.0));
    r.up(F1);
    r.pen_hover(100.0);
    assert_eq!(r.take_palm(), Palm::default());
  }

  #[test]
  fn a_contact_larger_than_a_finger_neither_draws_nor_pans() {
    let contact = |mm| Press {
      contact_mm: Some(mm),
      ..Default::default()
    };
    for mode in [TouchMode::Draw, TouchMode::Pan] {
      let mut r = InputRouter::new(mode, true);
      assert_eq!(r.down(F1, Device::Touch, (0.0, 0.0), 0.0, contact(35.0)), Route::Ignore);
      assert_eq!(r.moved(F1, (50.0, 0.0)), Route::Ignore);
      assert_eq!(r.up(F1), Route::Ignore);
      assert_ne!(
        r.down(F1, Device::Touch, (0.0, 0.0), 10.0, contact(11.0)),
        Route::Ignore,
        "a fingertip"
      );
    }
  }

  #[test]
  fn a_resting_hand_neither_pans_nor_flings_once_the_pen_hovers() {
    for second in [false, true] {
      let mut r = InputRouter::new(TouchMode::Pan, true);
      assert_eq!(r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press()), Route::Gesture);
      if second {
        assert_eq!(
          r.down(F2, Device::Touch, (50.0, 0.0), 1.0, draw_press()),
          Route::Gesture
        );
      }
      assert!(matches!(r.moved(F1, (10.0, 0.0)), Route::View { .. }));
      r.pen_hover(100.0);
      assert_eq!(r.moved(F1, (40.0, 30.0)), Route::Ignore, "pinch partner {second}");
      assert_eq!(r.moved(F2, (90.0, 30.0)), Route::Ignore);
      assert_eq!(r.up(F1), Route::Ignore, "no fling");
      assert_eq!(r.up(F2), Route::Ignore);
    }
  }

  #[test]
  fn a_contact_that_grows_into_a_palm_stops() {
    let big = Some(PALM_CONTACT_MM + 5.0);
    let mut r = InputRouter::new(TouchMode::Draw, true);
    assert_eq!(r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press()), Route::Pointer);
    r.touch_size(F1, Some(12.0));
    assert_eq!(r.take_palm(), Palm::default(), "a fingertip");
    assert_eq!(r.moved(F1, (5.0, 0.0)), Route::Pointer);
    r.touch_size(F1, big);
    assert!(r.take_palm().cancel, "the stroke is dropped");
    assert_eq!(r.moved(F1, (10.0, 0.0)), Route::Ignore);
    assert_eq!(r.up(F1), Route::Ignore);

    let mut r = InputRouter::new(TouchMode::Pan, true);
    r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press());
    assert!(matches!(r.moved(F1, (10.0, 0.0)), Route::View { .. }));
    r.touch_size(F1, big);
    assert_eq!(r.take_palm(), Palm::default());
    assert_eq!(r.moved(F1, (40.0, 0.0)), Route::Ignore, "the view stays");
    assert_eq!(r.up(F1), Route::Ignore, "no fling");
  }

  #[test]
  fn a_touch_mode_change_keeps_earlier_finger_strokes() {
    let mut r = InputRouter::new(TouchMode::Draw, true);
    r.down(F1, Device::Touch, (0.0, 0.0), 0.0, draw_press());
    r.up(F1);
    r.set_mode(TouchMode::Pan);
    r.pen_hover(100.0);
    assert_eq!(r.take_palm(), Palm::default());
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
        ..Default::default()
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
