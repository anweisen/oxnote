//! Tooltips: when they show, where, and their measures, with those of the key caps in tooltips, menus and settings. The
//! hosts say what the pointer does and draw. Colours are those of the theme: the tooltip has the fill of a panel, the
//! line and the text colour; a key cap the fill of the rail and the line.

/// The pointer rests on a control this long before its tooltip shows (ms).
pub const SHOW_MS: u32 = 400;
/// This soon after one was left (ms), that of the next control shows at once.
pub const NEXT_MS: u32 = 300;

/// What points at a control.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum By {
  #[default]
  Mouse,
  /// In the air: it hovers like a mouse.
  Pen,
  /// Never shows a tooltip.
  Finger,
}

/// Logical pixels.
pub mod look {
  /// Between the control and its tooltip.
  pub const GAP: f32 = 6.;
  /// Kept free at the edges of the window.
  pub const MARGIN: f32 = 4.;
  pub const TEXT: f32 = 12.;
  /// Longer names wrap.
  pub const MAX_WIDTH: f32 = 320.;
  pub const PAD_X: f32 = 8.;
  pub const PAD_Y: f32 = 4.;
  pub const RADIUS: f32 = 5.;
  /// Between the name and its keys.
  pub const NAME_GAP: f32 = 8.;
  pub const CAP_TEXT: f32 = 12.;
  pub const CAP_HEIGHT: f32 = 20.;
  pub const CAP_MIN_WIDTH: f32 = 20.;
  pub const CAP_PAD_X: f32 = 6.;
  pub const CAP_RADIUS: f32 = 4.;
  /// Between two caps.
  pub const CAP_GAP: f32 = 4.;
}

/// Which tooltip shows; `K` names a control.
#[derive(Clone, Copy, Debug)]
pub struct Hints<K> {
  over: Option<K>,
  /// When the pointer came, or when the tooltip was asked for.
  since: u32,
  shown: bool,
  /// When a tooltip that showed was left.
  left: Option<u32>,
  /// How often the pointer had moved when a tooltip was dismissed.
  dismissed: Option<u32>,
}

impl<K> Default for Hints<K> {
  fn default() -> Self {
    Self {
      over: None,
      since: 0,
      shown: false,
      left: None,
      dismissed: None,
    }
  }
}

impl<K: Copy + PartialEq> Hints<K> {
  /// A pointer came onto a control. `busy`: something is pressed, drawn or dragged. `moves` counts how often the place
  /// of the pointer in the window changed. Answers when to ask [`Hints::due`], in ms; 0: it shows now; `None`: none
  /// shows, for a finger, while busy, or as the pointer has not moved since one was dismissed. A window that opens and
  /// closes above a still pointer, as a file dialog does, makes it leave and come.
  pub fn over(&mut self, control: K, by: By, busy: bool, moves: u32, t_ms: u32) -> Option<u32> {
    if by == By::Finger || busy || self.dismissed == Some(moves) {
      return None;
    }
    // the next control may be told before the last one is left
    let next = self.shown || self.left.is_some_and(|left| t_ms.wrapping_sub(left) <= NEXT_MS);
    *self = Self {
      over: Some(control),
      since: t_ms,
      shown: next,
      left: None,
      dismissed: None,
    };
    Some(if next { 0 } else { SHOW_MS })
  }

  /// The pointer left a control. Whether its tooltip goes.
  pub fn left(&mut self, control: K, t_ms: u32) -> bool {
    if self.over != Some(control) {
      return false;
    }
    let shown = self.shown;
    *self = Self {
      left: shown.then_some(t_ms),
      ..Self::default()
    };
    shown
  }

  /// Time went on: whether a tooltip shows now that did not before.
  pub fn due(&mut self, t_ms: u32) -> bool {
    let due = self.over.is_some() && !self.shown && t_ms.wrapping_sub(self.since) >= SHOW_MS;
    self.shown |= due;
    due
  }

  /// A press, a key, a scroll, or a menu or dialog that opened: none shows before the pointer comes onto a control
  /// again. `moves` as in [`Hints::over`]. Whether one goes.
  pub fn dismiss(&mut self, moves: u32) -> bool {
    let shown = self.shown;
    *self = Self {
      dismissed: Some(moves),
      ..Self::default()
    };
    shown
  }

  /// A long press on a cut-off title with a finger: shows its tooltip at once unless busy.
  pub fn long_press(&mut self, control: K, busy: bool) -> bool {
    if busy {
      return false;
    }
    *self = Self {
      over: Some(control),
      since: 0,
      shown: true,
      left: None,
      dismissed: None,
    };
    true
  }

  /// The control whose tooltip shows.
  pub fn shown(&self) -> Option<K> {
    self.over.filter(|_| self.shown)
  }
}

/// The side of its control a tooltip prefers: away from the edge of the window that the bar is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Side {
  Below,
  Above,
  Right,
  Left,
}

/// The top left corner of a tooltip of `size` for the `control` (x, y, width, height) in a window of `window`: inside the
/// window and beside the control. One that fits on no side, such as a long title in a low window, lies over the control
/// from the side with more room. `None` if it is wider than the window; a higher one shows its beginning.
pub fn place(control: [f32; 4], size: [f32; 2], window: [f32; 2], side: Side) -> Option<[f32; 2]> {
  use look::{GAP, MARGIN};
  let [x, y, w, h] = control;
  let order = match side {
    Side::Below => [Side::Below, Side::Above, Side::Right, Side::Left],
    Side::Above => [Side::Above, Side::Below, Side::Right, Side::Left],
    Side::Right => [Side::Right, Side::Left, Side::Below, Side::Above],
    Side::Left => [Side::Left, Side::Right, Side::Below, Side::Above],
  };
  let room = [window[0] - size[0] - MARGIN, window[1] - size[1] - MARGIN];
  if room[0] < MARGIN {
    return None;
  }
  if room[1] < MARGIN {
    return Some([(x + (w - size[0]) / 2.).clamp(MARGIN, room[0]), MARGIN]);
  }
  let middle = [
    (x + (w - size[0]) / 2.).clamp(MARGIN, room[0]),
    (y + (h - size[1]) / 2.).clamp(MARGIN, room[1]),
  ];
  let beside = order.into_iter().find_map(|side| {
    let at = match side {
      Side::Below => [middle[0], y + h + GAP],
      Side::Above => [middle[0], y - GAP - size[1]],
      Side::Right => [x + w + GAP, middle[1]],
      Side::Left => [x - GAP - size[0], middle[1]],
    };
    let inside = (0..2).all(|i| (MARGIN..=room[i]).contains(&at[i]));
    inside.then_some(at)
  });
  let over = if y > window[1] - y - h { MARGIN } else { room[1] };
  Some(beside.unwrap_or([middle[0], over]))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn shows_after_a_pause_and_the_next_one_at_once() {
    let mut hints = Hints::default();
    assert_eq!(hints.over('a', By::Mouse, false, 1, 1000), Some(SHOW_MS));
    assert!(!hints.due(1000 + SHOW_MS - 1));
    assert_eq!(hints.shown(), None);
    assert!(hints.due(1000 + SHOW_MS));
    assert!(!hints.due(1000 + SHOW_MS + 100), "told once");
    assert_eq!(hints.shown(), Some('a'));
    // the next one is told before the last is left, or after
    assert_eq!(hints.over('b', By::Mouse, false, 2, 2000), Some(0));
    assert!(!hints.left('a', 2000));
    assert_eq!(hints.shown(), Some('b'));
    assert!(hints.left('b', 2100));
    assert_eq!(hints.shown(), None);
    assert_eq!(hints.over('c', By::Mouse, false, 3, 2100 + NEXT_MS), Some(0));
    assert!(hints.left('c', 3000));
    assert_eq!(
      hints.over('d', By::Mouse, false, 4, 3001 + NEXT_MS),
      Some(SHOW_MS),
      "too late"
    );
  }

  #[test]
  fn one_that_was_only_passed_does_not_count() {
    let mut hints = Hints::default();
    hints.over('a', By::Mouse, false, 5, 0);
    assert!(!hints.left('a', 100));
    assert_eq!(hints.over('b', By::Mouse, false, 6, 110), Some(SHOW_MS));
    assert!(!hints.due(110 + SHOW_MS - 10), "the pause begins anew");
    assert!(hints.due(110 + SHOW_MS));
  }

  #[test]
  fn goes_with_a_press_until_the_pointer_comes_again() {
    let mut hints = Hints::default();
    hints.over('a', By::Mouse, false, 7, 0);
    hints.due(500);
    assert!(hints.dismiss(7));
    assert!(!hints.due(5000));
    assert!(!hints.left('a', 5100));
    assert_eq!(hints.over('b', By::Mouse, false, 8, 5110), Some(SHOW_MS));
    // pressed before it showed
    assert!(!hints.dismiss(7));
    assert!(!hints.due(9000));
    assert_eq!(hints.shown(), None);
  }

  #[test]
  fn a_window_above_a_still_pointer_does_not_bring_a_dismissed_one_back() {
    let mut hints = Hints::default();
    hints.over('a', By::Mouse, false, 1, 0);
    hints.due(500);
    assert!(hints.dismiss(4));
    for t in [600, 2000, 3000] {
      assert!(!hints.left('a', t));
      assert_eq!(hints.over('a', By::Mouse, false, 4, t + 100), None);
      assert!(!hints.due(t + 900));
      assert!(!hints.dismiss(4), "another key changes nothing");
    }
    assert_eq!(
      hints.over('a', By::Mouse, false, 5, 4100),
      Some(SHOW_MS),
      "the pointer moved"
    );
    // one that was not dismissed comes back
    assert!(hints.due(4600));
    assert!(hints.left('a', 5000));
    assert_eq!(hints.over('a', By::Mouse, false, 5, 6000), Some(SHOW_MS));
  }

  #[test]
  fn a_hovering_pen_is_like_a_mouse_a_finger_and_a_drag_show_none() {
    let mut hints = Hints::default();
    assert_eq!(hints.over('a', By::Finger, false, 1, 0), None);
    assert_eq!(hints.over('a', By::Mouse, true, 2, 10), None);
    assert_eq!(hints.over('a', By::Pen, true, 3, 20), None);
    assert!(!hints.due(5000));
    assert_eq!(hints.over('a', By::Pen, false, 4, 5000), Some(SHOW_MS));
    assert!(hints.due(5500));
  }

  #[test]
  fn a_long_press_shows_unless_busy_and_dismisses_normally() {
    let mut hints = Hints::default();
    assert!(!hints.long_press('a', true));
    assert_eq!(hints.shown(), None);
    assert!(hints.long_press('a', false));
    assert_eq!(hints.shown(), Some('a'));
    assert!(hints.dismiss(2));
    assert_eq!(hints.shown(), None);
    assert_eq!(hints.over('b', By::Mouse, false, 2, 100), None);
    assert_eq!(hints.over('b', By::Mouse, false, 3, 200), Some(SHOW_MS));
  }

  #[test]
  fn a_control_that_a_key_brings_under_a_still_pointer_shows_none() {
    let mut hints = Hints::default();
    assert!(!hints.dismiss(5), "nothing showed");
    assert_eq!(hints.over('a', By::Mouse, false, 5, 100), None);
    assert_eq!(hints.over('a', By::Mouse, false, 6, 200), Some(SHOW_MS));
  }

  #[test]
  fn never_on_its_control_and_inside_the_window() {
    let window = [400., 300.];
    let size = [90., 28.];
    for side in [Side::Below, Side::Above, Side::Right, Side::Left] {
      for x in (0..=370).step_by(10) {
        for y in (0..=270).step_by(10) {
          let c = [x as f32, y as f32, 30., 30.];
          let [px, py] = place(c, size, window, side).unwrap();
          assert!(px >= 0. && py >= 0. && px + size[0] <= window[0] && py + size[1] <= window[1]);
          let apart = px >= c[0] + c[2] || px + size[0] <= c[0] || py >= c[1] + c[3] || py + size[1] <= c[1];
          assert!(apart, "{c:?} {side:?} {px} {py}");
        }
      }
    }
    assert_eq!(place([100., 0., 30., 30.], size, window, Side::Below), Some([70., 36.]));
    assert_eq!(
      place([0., 100., 30., 30.], size, window, Side::Right),
      Some([36., 101.])
    );
    assert_eq!(
      place([370., 100., 30., 30.], size, window, Side::Right),
      Some([274., 101.])
    );
    assert_eq!(place([0., 0., 30., 30.], [500., 20.], window, Side::Below), None);
  }

  #[test]
  fn a_long_title_in_a_low_window_shows_all_the_same() {
    let window = [390., 320.];
    let size = [320., 144.];
    for side in [Side::Below, Side::Above, Side::Right, Side::Left] {
      for (y, top) in [(140., 320. - 144. - look::MARGIN), (150., look::MARGIN)] {
        let [px, py] = place([6., y, 236., 26.], size, window, side).unwrap();
        assert!(px >= look::MARGIN && px + size[0] <= window[0] - look::MARGIN);
        assert_eq!(py, top, "{side:?} {y}");
      }
      let [_, py] = place([6., 130., 236., 26.], [320., 400.], window, side).unwrap();
      assert_eq!(py, look::MARGIN, "from its beginning");
    }
  }
}
