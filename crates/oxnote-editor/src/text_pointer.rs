//! What a pointer does with the text on the page: which press is a double or triple one, and when a finger begins. The
//! host reports the events and hands on the steps that come back, with the place in the text that its layout finds for
//! them ([`crate::Editor::text_press`], [`crate::Editor::text_drag`]).

use oxnote_core::Point;
use oxnote_ink::{PointerKind, Sample};

use crate::editor::PT_PER_PX;
use crate::route::{TWO_FINGERS_MS, TWO_FINGERS_PX};

/// Presses this close together in time (ms), from one going down to the next, belong together: the default of Windows.
const AGAIN_MS: u32 = 500;
/// Movement in screen pixels at 96 dpi that makes a quick swipe of a finger a selection and not a tap.
const TEXT_DRAG_PX: f32 = 6.0;

/// How close in space (screen pixels at 96 dpi, zoom included): a mouse rests, a finger lands beside itself.
fn again_px(kind: PointerKind) -> f32 {
  match kind {
    PointerKind::Mouse => 4.0,
    PointerKind::Touch => 24.0,
    _ => 12.0,
  }
}

/// What a press takes, and a drag after it goes on by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextUnit {
  #[default]
  Char,
  Word,
  Paragraph,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextPress {
  pub at: Point,
  pub unit: TextUnit,
  /// Shift: the selection goes on from where it began.
  pub extend: bool,
}

/// What to do now: the press, if any, then the drag.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextSteps {
  pub press: Option<TextPress>,
  pub drag: Option<Point>,
}

impl TextSteps {
  pub fn is_empty(&self) -> bool {
    *self == Self::default()
  }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Contact {
  /// A finger that a second one may still join to move the page: nothing has happened yet.
  Held {
    press: TextPress,
    since: u32,
    last: Point,
    far: bool,
    /// Movement in points that makes it a drag.
    drag: f32,
    dragged: bool,
  },
  Selects,
  /// Refused or cancelled: nothing until it lifts.
  Ignored,
}

#[derive(Clone, Copy, Debug)]
struct Last {
  at: Point,
  t_ms: u32,
  count: u8,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TextPointer {
  finger: bool,
  contact: Option<Contact>,
  last: Option<Last>,
}

impl TextPointer {
  /// A pointer goes down with the text tool. `extend`: Shift is held.
  pub fn down(&mut self, kind: PointerKind, s: &Sample, extend: bool, zoom: f32) -> TextSteps {
    self.finger = kind == PointerKind::Touch;
    let at = Point::new(s.x, s.y);
    let near = again_px(kind) * PT_PER_PX / zoom;
    let before = self.last.filter(|l| {
      // the clock may wrap
      s.t_ms.wrapping_sub(l.t_ms) <= AGAIN_MS && (at.x - l.at.x).hypot(at.y - l.at.y) <= near
    });
    let count = before.map_or(1, |l| (l.count + 1).min(3));
    self.last = Some(Last {
      at,
      t_ms: s.t_ms,
      count,
    });
    let unit = match count {
      1 => TextUnit::Char,
      2 => TextUnit::Word,
      _ => TextUnit::Paragraph,
    };
    let press = TextPress { at, unit, extend };
    if kind == PointerKind::Touch {
      self.contact = Some(Contact::Held {
        press,
        since: s.t_ms,
        last: at,
        far: false,
        drag: TEXT_DRAG_PX * PT_PER_PX / zoom,
        dragged: false,
      });
      return TextSteps::default();
    }
    self.contact = Some(Contact::Selects);
    TextSteps {
      press: Some(press),
      drag: None,
    }
  }

  pub fn title_height(&self, zoom: f32) -> f32 {
    if self.finger { 44.0 * PT_PER_PX / zoom } else { 0.0 }
  }

  /// A tap that could have panned the page. A drawing tool keeps its usual behaviour.
  pub fn title_tap(
    &mut self,
    tool: Option<crate::Tool>,
    kind: PointerKind,
    at: Point,
    time: u32,
    zoom: f32,
  ) -> Option<TextPress> {
    if !matches!(tool, None | Some(crate::Tool::Text)) {
      return None;
    }
    let down = self.down(kind, &Sample::new(at.x, at.y, time), false, zoom);
    down.press.or(self.up().press)
  }

  /// It moved; `px_per_pt`: canvas pixels for each point of the page.
  pub fn moved(&mut self, samples: &[Sample], px_per_pt: f32) -> TextSteps {
    let mut steps = TextSteps::default();
    let real = || samples.iter().filter(|s| !s.predicted);
    let Some(end) = real().next_back() else { return steps };
    let to = Point::new(end.x, end.y);
    match &mut self.contact {
      Some(Contact::Held {
        press,
        since,
        last,
        far,
        drag,
        dragged,
      }) => {
        for s in real() {
          let d = (s.x - press.at.x).hypot(s.y - press.at.y);
          // as the router counts it
          *far |= d * px_per_pt > TWO_FINGERS_PX;
          *dragged |= d > *drag;
        }
        *last = to;
        let held = end.t_ms.wrapping_sub(*since);
        // from here on the router makes no gesture of it any more; the clock may wrap
        if *far && held < u32::MAX / 2 && f64::from(held) > TWO_FINGERS_MS {
          steps.press = Some(*press);
          steps.drag = Some(to);
          self.contact = Some(Contact::Selects);
        }
      }
      Some(Contact::Selects) => steps.drag = Some(to),
      Some(Contact::Ignored) | None => {}
    }
    steps
  }

  pub fn up(&mut self) -> TextSteps {
    match self.contact.take() {
      Some(Contact::Held {
        press, last, dragged, ..
      }) => TextSteps {
        press: Some(press),
        drag: dragged.then_some(last),
      },
      _ => TextSteps::default(),
    }
  }

  /// The contact is gone as if it had not been, such as the first of two fingers. What it selected already stays.
  pub fn cancel(&mut self) {
    *self = Self::default();
  }

  /// A contact that was taken for lifted goes on after all.
  pub fn resume(&mut self) {
    self.contact = Some(Contact::Selects);
  }

  /// Nothing more comes of this contact, but it is still down.
  pub fn ignore(&mut self) {
    self.contact = self.contact.map(|_| Contact::Ignored);
    self.last = None;
  }

  /// A contact is down that began with the text tool.
  pub fn is_down(&self) -> bool {
    self.contact.is_some()
  }

  /// A finger is down that has not done anything yet.
  pub fn is_held(&self) -> bool {
    matches!(self.contact, Some(Contact::Held { .. }))
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use PointerKind::{Mouse, Pen, Touch};
  use TextUnit::{Char, Paragraph, Word};

  fn s(x: f32, t: u32) -> Sample {
    Sample::new(x, 50.0, t)
  }

  fn press(x: f32, unit: TextUnit) -> Option<TextPress> {
    Some(TextPress {
      at: Point::new(x, 50.0),
      unit,
      extend: false,
    })
  }

  fn units(kind: PointerKind, zoom: f32, presses: &[(f32, u32)]) -> Vec<TextUnit> {
    let mut p = TextPointer::default();
    presses
      .iter()
      .map(|(x, t)| {
        let down = p.down(kind, &s(*x, *t), false, zoom);
        down.press.or(p.up().press).unwrap().unit
      })
      .collect()
  }

  #[test]
  fn presses_that_follow_each_other_take_more() {
    for kind in [Mouse, Pen, Touch] {
      let row = [
        (10.0, 0),
        (11.0, 200),
        (10.0, 400),
        (10.0, 600),
        (10.0, 1101),
        (10.0, 1300),
      ];
      assert_eq!(
        units(kind, 1.0, &row),
        [Char, Word, Paragraph, Paragraph, Char, Word],
        "{kind:?}"
      );
    }
    assert_eq!(
      units(Mouse, 1.0, &[(10.0, u32::MAX - 50), (10.0, 100)]),
      [Char, Word],
      "the clock wraps"
    );
  }

  #[test]
  fn another_place_is_another_press() {
    assert_eq!(units(Mouse, 1.0, &[(10.0, 0), (14.0, 100)]), [Char, Char]);
    assert_eq!(units(Touch, 1.0, &[(10.0, 0), (26.0, 100)]), [Char, Word]);
    assert_eq!(units(Touch, 1.0, &[(10.0, 0), (30.0, 100)]), [Char, Char]);
    // what counts is the distance on the screen
    assert_eq!(units(Mouse, 4.0, &[(10.0, 0), (12.0, 100)]), [Char, Char]);
    assert_eq!(units(Mouse, 0.5, &[(10.0, 0), (14.0, 100)]), [Char, Word]);
  }

  #[test]
  fn a_mouse_and_a_pen_select_at_once() {
    for kind in [Mouse, Pen] {
      let mut p = TextPointer::default();
      let down = p.down(kind, &s(10.0, 0), false, 1.0);
      assert_eq!((down.press, down.drag), (press(10.0, Char), None));
      let moved = p.moved(&[s(11.0, 5), s(12.0, 8)], 1.0);
      assert_eq!((moved.press, moved.drag), (None, Some(Point::new(12.0, 50.0))));
      assert!(p.up().is_empty());
      assert!(p.moved(&[s(20.0, 20)], 1.0).is_empty(), "lifted");
    }
  }

  #[test]
  fn a_finger_waits_for_the_second_one() {
    let mut p = TextPointer::default();
    assert!(p.down(Touch, &s(10.0, 0), false, 1.0).is_empty());
    assert!(
      p.moved(&[s(40.0, 200)], 1.0).is_empty(),
      "a second finger can still come"
    );
    assert!(p.is_held());
    p.cancel();
    assert!(p.up().is_empty(), "it came");
    // and the next tap is a first one
    p.down(Touch, &s(10.0, 250), false, 1.0);
    assert_eq!(p.up().press, press(10.0, Char));

    p.down(Touch, &s(10.0, 1000), false, 1.0);
    assert!(
      p.moved(&[s(20.0, 1400)], 1.0).is_empty(),
      "near: it would still make a pinch"
    );
    let moved = p.moved(&[s(30.0, 1410)], 1.0);
    assert_eq!(
      (moved.press, moved.drag),
      (press(10.0, Char), Some(Point::new(30.0, 50.0)))
    );
    assert_eq!(p.moved(&[s(12.0, 1420)], 1.0).drag, Some(Point::new(12.0, 50.0)));
    assert!(p.up().is_empty());
  }

  #[test]
  fn a_quick_swipe_selects_when_it_lifts_and_a_tap_does_not() {
    let mut p = TextPointer::default();
    p.down(Touch, &s(10.0, 0), false, 1.0);
    p.moved(&[s(60.0, 80)], 1.0);
    let up = p.up();
    assert_eq!((up.press, up.drag), (press(10.0, Char), Some(Point::new(60.0, 50.0))));
    p.down(Touch, &s(10.0, 2000), false, 1.0);
    p.moved(&[s(13.0, 2080)], 1.0);
    let up = p.up();
    assert_eq!((up.press, up.drag), (press(10.0, Char), None));
  }

  #[test]
  fn how_far_a_drag_goes_is_measured_as_it_looks() {
    // the same swipe of 5 and of 8 pixels at 96 dpi, on screens of 100 to 300 % and two zooms
    for zoom in [1.0, 2.0] {
      for scale in [1.0, 1.25, 3.0] {
        for (px, drags) in [(5.0, false), (8.0, true)] {
          let mut p = TextPointer::default();
          p.down(Touch, &s(10.0, 0), false, zoom);
          p.moved(&[s(10.0 + px * PT_PER_PX / zoom, 80)], zoom * scale / PT_PER_PX);
          assert_eq!(p.up().drag.is_some(), drags, "{px} px at {scale} and zoom {zoom}");
        }
      }
    }
  }

  #[test]
  fn what_is_refused_stays_silent_until_it_lifts() {
    let mut p = TextPointer::default();
    p.down(Touch, &s(10.0, 0), false, 1.0);
    p.ignore();
    assert!(p.is_down());
    assert!(p.moved(&[s(60.0, 800)], 1.0).is_empty());
    assert!(p.up().is_empty());
    assert!(!p.is_down());
  }
}
