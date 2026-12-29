use std::time::{Duration, Instant};

use gpui::TouchPhase;

/// Longer without an event, the end of a gesture was lost.
const LOST: Duration = Duration::from_secs(2);
/// Some platforms report no phases for a pan: it goes on for as long as the next event is not later than this.
const UNPHASED: Duration = Duration::from_millis(150);

#[derive(Clone, Copy)]
pub enum Pad {
  Scroll,
  Pinch,
  /// What the host sees of a touchpad itself (`Host::step_touchpad`).
  Host,
}

/// Fingers that move the view on a trackpad: no button or pointer is down for them.
#[derive(Default)]
pub struct Gestures([Gesture; 3]);

#[derive(Clone, Copy, Default)]
struct Gesture {
  begun: bool,
  until: Option<Instant>,
}

impl Gesture {
  fn active(&self, now: Instant) -> bool {
    self.until.is_some_and(|t| now < t)
  }
}

impl Gestures {
  /// `precise`: pixels that follow fingers, not the steps of a wheel.
  pub fn event(&mut self, pad: Pad, phase: TouchPhase, precise: bool, now: Instant) {
    let g = &mut self.0[pad as usize];
    let begun = g.begun && g.active(now);
    match phase {
      TouchPhase::Started => {
        *g = Gesture {
          begun: true,
          until: Some(now + LOST),
        }
      }
      TouchPhase::Moved if begun => g.until = Some(now + LOST),
      TouchPhase::Moved if precise => {
        *g = Gesture {
          begun: false,
          until: Some(now + UNPHASED),
        }
      }
      TouchPhase::Moved => {}
      // a flick goes on by itself, without a phase
      TouchPhase::Ended if begun && matches!(pad, Pad::Scroll) => {
        *g = Gesture {
          begun: false,
          until: Some(now + UNPHASED),
        }
      }
      TouchPhase::Ended | TouchPhase::Cancelled => *g = Gesture::default(),
    }
  }

  /// The host's touchpad gesture may go on, or not.
  pub fn host(&mut self, more: bool, now: Instant) {
    match (more, self.0[Pad::Host as usize].begun) {
      (true, false) => self.event(Pad::Host, TouchPhase::Started, true, now),
      (true, true) => {}
      (false, _) => self.event(Pad::Host, TouchPhase::Ended, true, now),
    }
  }

  pub fn active(&self, now: Instant) -> bool {
    self.0.iter().any(|g| g.active(now))
  }

  pub fn clear(&mut self) {
    for g in &mut self.0 {
      g.until = None;
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use TouchPhase::*;

  #[test]
  fn a_gesture_lasts_until_its_end_or_until_that_is_lost() {
    let t = Instant::now();
    let at = |ms: u64| t + Duration::from_millis(ms);
    for end in [Ended, Cancelled] {
      let mut g = Gestures::default();
      g.event(Pad::Pinch, Started, true, t);
      g.event(Pad::Pinch, Moved, true, at(1500));
      assert!(g.active(at(3000)), "resting fingers");
      g.event(Pad::Scroll, Ended, true, at(3000));
      assert!(g.active(at(3000)), "the end of another one");
      g.event(Pad::Pinch, end, true, at(3100));
      assert!(!g.active(at(3100)));
    }
    let mut g = Gestures::default();
    g.event(Pad::Scroll, Started, true, t);
    assert!(!g.active(at(2000)), "the end never came");
    g.event(Pad::Scroll, Moved, false, at(2100));
    assert!(!g.active(at(2100)), "a wheel does not bring it back");
  }

  #[test]
  fn a_flick_goes_on_after_the_fingers_lift() {
    let t = Instant::now();
    let at = |ms: u64| t + Duration::from_millis(ms);
    let mut g = Gestures::default();
    g.event(Pad::Scroll, Started, true, t);
    g.event(Pad::Scroll, Ended, true, at(100));
    assert!(g.active(at(120)), "between the lift and the first event after it");
    for ms in (130..1000).step_by(16) {
      assert!(g.active(at(ms)));
      g.event(Pad::Scroll, Moved, true, at(ms));
    }
    assert!(!g.active(at(1200)));
    g.event(Pad::Scroll, Started, true, at(1300));
    g.event(Pad::Scroll, Ended, true, at(1400));
    assert!(!g.active(at(1400) + UNPHASED), "no flick");
    g.event(Pad::Scroll, Started, true, at(2000));
    g.event(Pad::Scroll, Cancelled, true, at(2010));
    assert!(!g.active(at(2010)));
  }

  #[test]
  fn only_precise_moves_without_a_start_count() {
    let t = Instant::now();
    let mut g = Gestures::default();
    g.event(Pad::Scroll, Moved, false, t);
    assert!(!g.active(t), "a wheel");
    g.event(Pad::Scroll, Moved, true, t);
    assert!(g.active(t));
    assert!(!g.active(t + UNPHASED));
  }

  #[test]
  fn a_host_gesture_that_hangs_ends_and_the_next_one_counts() {
    let t = Instant::now();
    let at = |ms: u64| t + Duration::from_millis(ms);
    let mut g = Gestures::default();
    g.host(true, t);
    g.host(true, at(1000));
    assert!(g.active(at(1000)));
    g.event(Pad::Host, Moved, true, at(1500));
    assert!(g.active(at(3000)));
    g.host(true, at(3600));
    assert!(!g.active(at(3600)), "it still says that more may come");
    g.host(false, at(4000));
    g.host(true, at(5000));
    assert!(g.active(at(5000)));
    g.clear();
    g.host(true, at(5100));
    assert!(!g.active(at(5100)), "cleared, and the same gesture goes on");
  }
}
