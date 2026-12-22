//! Whether a tip drawn on the canvas keeps up with the pointer.

/// Two slow frames in a row, or three within a few.
const SLOW_LIMIT: u8 = 4;
/// Fast frames in a row that bring the tip back.
const FAST_LIMIT: u8 = 4;
/// Time between two frames drawn only to see whether they are fast again.
const PROBE_MS: f64 = 100.0;

/// The system cursor never lags. The drawn tip does when frames take longer than the display shows them, so it goes
/// then, and comes back when they are fast again.
#[derive(Clone, Copy, Debug, Default)]
pub struct TipPace {
  slow: u8,
  fast: u8,
  off: bool,
  last_ms: Option<f64>,
}

impl TipPace {
  /// A frame that ended at `now_ms` was on its way for `took_ms`; the display shows one every `display_ms`.
  pub fn frame(&mut self, now_ms: f64, took_ms: f64, display_ms: f64) {
    self.last_ms = Some(now_ms);
    let slow = took_ms > display_ms;
    if self.off {
      self.fast = if slow { 0 } else { self.fast + 1 };
      if self.fast >= FAST_LIMIT {
        *self = Self {
          last_ms: self.last_ms,
          ..Self::default()
        };
      }
      return;
    }
    self.slow = if slow {
      self.slow + 2
    } else {
      self.slow.saturating_sub(1)
    };
    if self.slow >= SLOW_LIMIT {
      (self.off, self.fast) = (true, 0);
    }
  }

  /// Show the tip instead of the system cursor.
  pub fn keeps_up(&self) -> bool {
    !self.off
  }

  /// A pointer moves and no frame was measured for a while: draw one, without the tip.
  pub fn probe_due(&self, now_ms: f64) -> bool {
    self.off && self.last_ms.is_none_or(|t| now_ms - t >= PROBE_MS)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const DISPLAY: f64 = 1000.0 / 60.0;

  #[test]
  fn slow_frames_give_the_cursor_back_until_they_are_fast_again() {
    let mut pace = TipPace::default();
    let mut t = 0.0;
    let mut frame = |pace: &mut TipPace, took: f64| {
      t += took;
      pace.frame(t, took, DISPLAY);
      t
    };
    for _ in 0..20 {
      frame(&mut pace, 16.0);
    }
    assert!(pace.keeps_up(), "within the display's time");
    frame(&mut pace, 40.0);
    assert!(pace.keeps_up(), "one slow frame is no trend");
    let end = frame(&mut pace, 40.0);
    assert!(!pace.keeps_up());
    assert!(!pace.probe_due(end + 50.0) && pace.probe_due(end + 100.0));
    for _ in 0..3 {
      frame(&mut pace, 1.0);
    }
    frame(&mut pace, 40.0);
    for _ in 0..3 {
      frame(&mut pace, 1.0);
      assert!(!pace.keeps_up(), "not steady yet");
    }
    let end = frame(&mut pace, 1.0);
    assert!(pace.keeps_up() && !pace.probe_due(end + 1000.0));
  }

  #[test]
  fn every_other_frame_slow_is_too_slow() {
    let mut pace = TipPace::default();
    for i in 0..8 {
      pace.frame(i as f64, if i % 2 == 0 { 30.0 } else { 2.0 }, DISPLAY);
    }
    assert!(!pace.keeps_up());
  }
}
