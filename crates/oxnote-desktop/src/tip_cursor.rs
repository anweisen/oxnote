//! The hovering tip as the system's cursor: it moves without a frame of ours and without waiting for the screen to be
//! composed. What decides between it and the tip drawn on the canvas; the Windows host makes and sets the cursors.
#![cfg_attr(not(windows), allow(dead_code, reason = "only the Windows host sets cursors"))]

use std::time::{Duration, Instant};

use oxnote_canvas::TipLook;

/// `drawn`: the canvas draws the tip. `cursor`: the cursor shows it, whatever the system says about it.
pub const ENV: &str = "OXNOTE_HOVER_TIP";

/// The system has to refuse the cursor for this long: it also does so for a moment when the pen comes after a finger.
const REFUSED: Duration = Duration::from_millis(100);
/// So many times the pen may come into range with the cursor before it stays drawn: each costs [`REFUSED`] without tip.
const TRIES: u8 = 3;
/// Cursors kept: those of pen, eraser and mouse, and a few zooms to come back to.
const KEEP: usize = 8;

/// Who shows the tip. The documentation leaves open whether Windows shows a program's cursor under a hovering pen, and
/// users can turn it off: it is asked while the pen hovers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Way {
  #[default]
  Drawn,
  Cursor(Watch),
  /// Not asked.
  Forced,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Watch {
  /// The cursor has been missing under the pen since then.
  missing: Option<Instant>,
  /// The pen in range has it.
  confirmed: bool,
  drawn: bool,
  failed: u8,
}

impl Way {
  /// From [`ENV`].
  pub fn parse(value: Option<&str>) -> Self {
    match value {
      Some("drawn") => Self::Drawn,
      Some("cursor") => Self::Forced,
      _ => Self::Cursor(Watch::default()),
    }
  }

  /// Whether the cursor shows the tip of a pen (or its eraser), else of the mouse.
  pub fn cursor(&self, pen: bool) -> bool {
    match self {
      Self::Drawn => false,
      Self::Cursor(w) => !(pen && w.drawn),
      Self::Forced => true,
    }
  }

  /// The pen left: the next one gets another try.
  pub fn pen_left(&mut self) {
    if let Self::Cursor(w) = self {
      *w = Watch {
        drawn: w.failed >= TRIES,
        failed: w.failed,
        ..Watch::default()
      };
    }
  }

  /// The pen is no longer hovering (touched down, cancelled, or window inactive): stop counting missing time.
  pub fn pen_stopped(&mut self) {
    if let Self::Cursor(w) = self {
      w.missing = None;
    }
  }

  /// Whether to ask the system about the cursor under a pen.
  pub fn asks(&self) -> bool {
    matches!(self, Self::Cursor(w) if !w.drawn && !w.confirmed)
  }

  /// How long to wait before asking the system again if no pointer move comes; `None` once settled or off.
  pub fn ask_wait(&self, now: Instant) -> Option<Duration> {
    let Self::Cursor(w) = self else { return None };
    if w.drawn || w.confirmed {
      return None;
    }
    Some(match w.missing {
      Some(since) => REFUSED.saturating_sub(now.duration_since(since)),
      None => Duration::from_millis(25),
    })
  }

  /// The system says whether it `shows` the cursor under the pen; the answer that settles it, if this one does.
  pub fn answer(&mut self, shows: bool, now: Instant) -> Option<bool> {
    let Self::Cursor(w) = self else { return None };
    if w.confirmed || w.drawn {
      return None;
    }
    if shows {
      w.confirmed = true;
      w.missing = None;
      return Some(true);
    }
    if now.duration_since(*w.missing.get_or_insert(now)) < REFUSED {
      return None;
    }
    w.drawn = true;
    w.missing = None;
    w.failed += 1;
    Some(false)
  }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Pointer {
  /// As the system and GPUI have it.
  #[default]
  System,
  #[cfg(windows)]
  Text,
  /// The frame on screen has the tip.
  Hidden,
  Tip(TipLook),
}

/// The cursor for a tip wanted as a cursor (`look`) or `drawn`, while the frame on screen has a tip or not: never both.
pub fn pointer(look: Option<TipLook>, drawn: bool, on_screen: bool) -> Pointer {
  match (look, on_screen) {
    (Some(look), false) => Pointer::Tip(look),
    (Some(_), true) => Pointer::Hidden,
    // a drawn tip that lags behind, or that no pointer has any more, leaves with the next frame
    (None, true) if drawn => Pointer::Hidden,
    (None, _) => Pointer::System,
  }
}

/// Cursors made so far, the last used at the end.
#[derive(Debug)]
pub struct Cursors<T>(Vec<(TipLook, T)>);

impl<T> Default for Cursors<T> {
  fn default() -> Self {
    Self(Vec::new())
  }
}

impl<T: Copy> Cursors<T> {
  /// The cursor of `look`, and one to destroy once this one is set. `None` if it could not be made.
  pub fn get(&mut self, look: TipLook, make: impl FnOnce(&TipLook) -> Option<T>) -> Option<(T, Option<T>)> {
    let cursor = match self.0.iter().position(|(l, _)| *l == look) {
      Some(i) => self.0.remove(i).1,
      None => make(&look)?,
    };
    self.0.push((look, cursor));
    let old = (self.0.len() > KEEP).then(|| self.0.remove(0).1);
    Some((cursor, old))
  }

  pub fn take(&mut self) -> Vec<T> {
    std::mem::take(&mut self.0).into_iter().map(|(_, c)| c).collect()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_canvas::View;
  use oxnote_editor::Tip;

  fn look(radius: f32) -> TipLook {
    TipLook::new(Tip::Eraser { radius }, &View::new((800, 600), 1.0)).unwrap()
  }

  #[test]
  fn never_both_and_the_cursor_comes_back() {
    let tip = look(3.0);
    assert_eq!(pointer(Some(tip), false, false), Pointer::Tip(tip));
    assert_eq!(
      pointer(Some(tip), false, true),
      Pointer::Hidden,
      "the drawn one is still there"
    );
    assert_eq!(pointer(None, true, true), Pointer::Hidden);
    assert_eq!(pointer(None, true, false), Pointer::System, "not drawn yet");
    for on_screen in [false, true] {
      assert_eq!(pointer(None, false, on_screen), Pointer::System, "left, or lags");
    }
  }

  #[test]
  fn a_cursor_the_system_hides_under_the_pen_gives_way_to_the_drawn_tip() {
    let ms = Duration::from_millis;
    let t = Instant::now();
    let mut way = Way::parse(None);
    assert!(way.cursor(true) && way.cursor(false) && way.asks());
    // a finger was last: hidden for a moment
    assert_eq!(way.answer(false, t), None);
    assert_eq!(way.answer(true, t + ms(40)), Some(true));
    assert!(way.cursor(true) && !way.asks(), "asked no more while this pen is there");

    let mut now = t + ms(1000);
    for attempt in 1..=TRIES {
      way.pen_left();
      assert!(way.cursor(true) && way.asks(), "try {attempt}");
      assert_eq!(way.answer(false, now), None);
      assert_eq!(way.answer(false, now + ms(99)), None);
      assert!(way.cursor(true));
      assert_eq!(way.answer(false, now + ms(100)), Some(false));
      assert!(!way.cursor(true) && way.cursor(false), "the mouse keeps its cursor");
      now += ms(1000);
    }
    way.pen_left();
    assert!(!way.cursor(true) && !way.asks(), "for good");
  }

  #[test]
  fn the_way_can_be_set() {
    let mut forced = Way::parse(Some("cursor"));
    let t = Instant::now();
    assert!(!forced.asks());
    assert_eq!(forced.answer(false, t), None);
    assert_eq!(forced.answer(false, t + REFUSED * 2), None);
    assert!(forced.cursor(true));
    let drawn = Way::parse(Some("drawn"));
    assert!(!drawn.cursor(true) && !drawn.cursor(false) && !drawn.asks());
    assert_eq!(forced.ask_wait(t), None);
    assert_eq!(drawn.ask_wait(t), None);
  }

  #[test]
  fn pen_contact_clears_missing_time_and_ask_wait_stops_once_settled() {
    let ms = Duration::from_millis;
    let t = Instant::now();
    let mut way = Way::parse(None);
    assert_eq!(way.ask_wait(t), Some(ms(25)));
    assert_eq!(way.answer(false, t), None);
    assert_eq!(way.ask_wait(t + ms(40)), Some(ms(60)));
    // pen touches down and writes for 1 s: missing timer resets
    way.pen_stopped();
    assert_eq!(way.ask_wait(t + ms(1010)), Some(ms(25)));
    assert_eq!(way.answer(false, t + ms(1010)), None);
    assert_eq!(way.answer(false, t + ms(1109)), None);
    assert_eq!(way.ask_wait(t + ms(1109)), Some(ms(1)));
    assert_eq!(way.answer(false, t + ms(1110)), Some(false));
    assert_eq!(way.ask_wait(t + ms(1110)), None, "no timer after falling back");
    way.pen_left();
    assert_eq!(way.answer(true, t + ms(2000)), Some(true));
    assert_eq!(way.ask_wait(t + ms(2000)), None, "no timer after confirmed");
  }

  #[test]
  fn a_cursor_is_made_once_and_never_destroyed_while_it_is_shown() {
    let mut cursors = Cursors::default();
    let mut made = 0;
    let mut get = |cursors: &mut Cursors<i32>, radius: usize| {
      cursors.get(look(radius as f32), |_| {
        made += 1;
        Some(made)
      })
    };
    // pen and eraser in turn, a thousand moves
    for i in 0..1000 {
      assert_eq!(get(&mut cursors, 1 + i % 2), Some((1 + (i % 2) as i32, None)));
    }
    let mut shown = 2;
    let mut destroyed = Vec::new();
    for radius in 3..=20 {
      let (now, old) = get(&mut cursors, radius).unwrap();
      assert!(old.is_none_or(|o| o != shown && o != now && !destroyed.contains(&o)));
      destroyed.extend(old);
      shown = now;
    }
    assert_eq!(made, 20);
    destroyed.extend(cursors.take());
    destroyed.sort_unstable();
    assert_eq!(destroyed, (1..=20).collect::<Vec<_>>(), "each destroyed once");
    assert!(cursors.get(look(1.0), |_| None).is_none());
  }
}
