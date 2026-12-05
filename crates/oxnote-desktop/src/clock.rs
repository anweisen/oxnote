//! The editor's clock: wall-clock ms for the log's `time` (spec m2-store), monotonic while the app runs.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub struct EditClock {
  started: Instant,
  /// Wall-clock ms at `started`.
  wall_at_start: i64,
}

impl EditClock {
  pub fn new(started: Instant) -> Self {
    let wall = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .map_or(0, |d| d.as_millis() as i64);
    Self {
      started,
      wall_at_start: wall - started.elapsed().as_millis() as i64,
    }
  }

  pub fn now_ms(&self) -> i64 {
    self.wall_at_start + self.started.elapsed().as_millis() as i64
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn now_is_wall_clock_ms() {
    let clock = EditClock::new(Instant::now());
    let wall = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;
    let now = clock.now_ms();
    assert!((now - wall).abs() < 1000, "{now} is not near the wall clock {wall}");
    assert!(clock.now_ms() >= now);
  }
}
