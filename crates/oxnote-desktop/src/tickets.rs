//! When the swap chain takes another frame, asked without waiting for it.

use std::time::{Duration, Instant};

/// Draw anyway after this long: the display may never answer, for example for a hidden window.
const PATIENCE: Duration = Duration::from_millis(250);

/// A swap chain hands out a ticket per frame it can queue. Waiting for one blocks the window's thread for as long as the
/// GPU and the compositor are behind (up to a second), so nobody waits: without a ticket the frame is owed and
/// tried again.
#[derive(Debug, Default)]
pub struct Tickets {
  held: bool,
  /// The first refusal since the last frame.
  refused: Option<Instant>,
}

impl Tickets {
  /// `Ok`: draw and present now; `Err`: not yet. Either with how long the frame has been owed. `poll` takes a ticket
  /// if there is one.
  pub fn take(&mut self, now: Instant, poll: impl FnOnce() -> bool) -> Result<Duration, Duration> {
    let owed = self.refused.map_or(Duration::ZERO, |t| now.duration_since(t));
    if self.held || poll() || owed >= PATIENCE {
      self.held = true;
      return Ok(owed);
    }
    self.refused.get_or_insert(now);
    Err(owed)
  }

  /// The frame was presented, or the swap chain is a new one.
  pub fn spent(&mut self) {
    *self = Self::default();
  }

  pub fn owes_frame(&self) -> bool {
    self.refused.is_some()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_busy_swap_chain_never_blocks_and_the_frame_stays_owed() {
    let t = Instant::now();
    let ms = Duration::from_millis;
    let mut tickets = Tickets::default();
    assert_eq!(tickets.take(t, || true), Ok(ms(0)));
    tickets.spent();
    assert!(!tickets.owes_frame());
    assert_eq!(tickets.take(t, || false), Err(ms(0)));
    assert_eq!(tickets.take(t + ms(9), || false), Err(ms(9)));
    assert!(tickets.owes_frame());
    assert_eq!(tickets.take(t + ms(20), || true), Ok(ms(20)));
    assert_eq!(
      tickets.take(t + ms(21), || panic!("asks for a second ticket")),
      Ok(ms(21)),
      "a frame that could not be had keeps its ticket"
    );
    tickets.spent();
    assert!(!tickets.owes_frame());
  }

  #[test]
  fn a_display_that_never_answers_still_gets_frames() {
    let t = Instant::now();
    let mut tickets = Tickets::default();
    assert!(tickets.take(t, || false).is_err());
    assert_eq!(tickets.take(t + PATIENCE, || false), Ok(PATIENCE));
    tickets.spent();
    assert!(tickets.take(t + PATIENCE, || false).is_err(), "each time anew");
  }
}
