//! When the app may take silence for a pointer at rest (hold to snap, M18-1).

use std::time::{Duration, Instant};

/// Between a first look that finds the pointer silent for long enough and the one that believes it.
const LOOK_AGAIN: Duration = Duration::from_millis(10);

/// Waits for a pointer that sends nothing. After a stall the timer can come before input that is already waiting, and
/// the mouse has no event times that would tell later: so the timer looks twice, and the event loop runs in between.
pub struct RestTimer {
  /// When the last sample reached the editor.
  sampled: Instant,
  /// `sampled` at a look that found the rest long enough.
  seen: Option<Instant>,
}

impl RestTimer {
  pub fn new(now: Instant) -> Self {
    Self {
      sampled: now,
      seen: None,
    }
  }

  pub fn sample(&mut self, now: Instant) {
    self.sampled = now;
  }

  /// How long until the next look at a stroke that snaps `due` ms after its last sample.
  pub fn wait(&self, due: u32, now: Instant) -> Duration {
    Duration::from_millis(due.into())
      .saturating_sub(now - self.sampled)
      .max(LOOK_AGAIN)
  }

  /// How long the pointer has rested (ms), once that is `due` and certain; `waiting`: input is still queued.
  pub fn look(&mut self, due: u32, waiting: bool, now: Instant) -> Option<u32> {
    let rested = (now - self.sampled).as_millis() as u32;
    if rested < due {
      return None;
    }
    let again = self.seen.replace(self.sampled) == Some(self.sampled);
    (again && !waiting).then_some(rested)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn waiting_input_goes_before_a_rest() {
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let mut t = RestTimer::new(start);
    t.sample(at(100));
    assert_eq!(t.wait(450, at(150)), Duration::from_millis(400));
    assert_eq!(t.look(450, false, at(540)), None, "too early");
    // a real rest: silent at both looks
    assert_eq!(t.look(450, false, at(550)), None, "first look");
    assert_eq!(t.wait(450, at(550)), LOOK_AGAIN);
    assert_eq!(t.look(450, false, at(560)), Some(460));

    // a stall: the timer comes first, the sample that waited is handled before the second look
    t.sample(at(1000));
    assert_eq!(t.look(450, false, at(1900)), None);
    t.sample(at(1901));
    assert_eq!(t.look(450, false, at(1911)), None);
    assert_eq!(t.look(450, false, at(2360)), None, "a first look again");
    // it stalled again in between: the system still has input for us
    assert_eq!(t.look(450, true, at(2900)), None);
    assert_eq!(t.look(450, false, at(2910)), Some(1009));
  }
}
