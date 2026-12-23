//! What to load first: how soon content may come into view, and the queue between a canvas and a host's workers.
//! Plain logic without threads or clocks, shared by the desktop app and the web viewer.

use std::collections::HashSet;
use std::hash::Hash;

use oxnote_core::{Point, Rect};

use crate::View;

/// A view at rest is expected to move by a viewport in this time, in any direction.
const REST_SECS: f32 = 2.0;

/// Where the view is and how fast it moves, to tell how soon something else may be seen.
#[derive(Clone, Copy, Debug)]
pub struct Motion {
  pub visible: Rect,
  /// Of the view's origin, in points per second.
  velocity: Point,
  /// The scale changes from frame to frame.
  zooming: bool,
}

impl Motion {
  pub fn new(visible: Rect, velocity_pt_per_s: Point) -> Self {
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    Self {
      visible,
      velocity: Point::new(finite(velocity_pt_per_s.x), finite(velocity_pt_per_s.y)),
      zooming: false,
    }
  }

  pub fn zooming(&self) -> bool {
    self.zooming
  }

  pub fn velocity(&self) -> Point {
    self.velocity
  }

  /// Seconds until `rect` may come into view: 0 in view, by the distance and the speed towards it.
  pub fn eta(&self, rect: Rect) -> f32 {
    let v = self.visible;
    let axis = |lo: f32, hi: f32, start: f32, end: f32, speed: f32| {
      if lo >= end {
        (lo - end) / towards(end - start, speed)
      } else if hi <= start {
        (start - hi) / towards(end - start, -speed)
      } else {
        0.0
      }
    };
    axis(rect.origin.x, rect.right(), v.origin.x, v.right(), self.velocity.x)
      + axis(rect.origin.y, rect.bottom(), v.origin.y, v.bottom(), self.velocity.y)
  }

  /// How far `rect` is from where the view looks: its middle, shifted towards where it moves.
  pub fn distance(&self, rect: Rect) -> f32 {
    let v = self.visible;
    let axis =
      |start: f32, extent: f32, speed: f32| start + extent / 2.0 + (speed * 0.15).clamp(-extent / 2.0, extent / 2.0);
    let dx = rect.origin.x + rect.size.width / 2.0 - axis(v.origin.x, v.size.width, self.velocity.x);
    let dy = rect.origin.y + rect.size.height / 2.0 - axis(v.origin.y, v.size.height, self.velocity.y);
    dx.hypot(dy)
  }

  /// The area that may come into view within `secs`, at most `viewports` beyond each side.
  pub fn reach(&self, secs: f32, viewports: f32) -> Rect {
    let v = self.visible;
    let side = |extent: f32, speed: f32| (towards(extent, speed) * secs).min(extent * viewports);
    let (left, right) = (
      side(v.size.width, -self.velocity.x),
      side(v.size.width, self.velocity.x),
    );
    let (top, bottom) = (
      side(v.size.height, -self.velocity.y),
      side(v.size.height, self.velocity.y),
    );
    Rect::new(
      v.origin.x - left,
      v.origin.y - top,
      v.size.width + left + right,
      v.size.height + top + bottom,
    )
  }
}

/// The speed content is expected to come from a side at, for a view moving towards it at `speed` (negative: away).
fn towards(extent: f32, speed: f32) -> f32 {
  let rest = extent.max(1.0) / REST_SECS;
  if speed < -rest { rest / 4.0 } else { speed.max(rest) }
}

/// Frames per second assumed where the view's speed is read from two frames.
const ASSUMED_FRAME_HZ: f32 = 60.0;
/// How much of a change of that speed counts at once.
const VELOCITY_EASE: f32 = 0.2;

/// How fast the view moves, read from the frames drawn.
#[derive(Debug, Default)]
pub struct Speed {
  last: Option<View>,
  /// Smoothed: wheel notches move the view in single frames with still ones between.
  seen: Point,
  moving: bool,
}

impl Speed {
  /// Where the next frame's `view` looks and how fast it moves: as `given` by the host, else as seen.
  pub fn next(&mut self, view: &View, given: Point) -> Motion {
    let visible = view.visible();
    let last = self.last.replace(*view);
    let zooming = last.is_some_and(|last| last.px_per_pt() != view.px_per_pt());
    let seen = match last {
      Some(last) if last.zoom == view.zoom && last.scale == view.scale => {
        let (dx, dy) = (view.origin.x - last.origin.x, view.origin.y - last.origin.y);
        // a jump of a viewport or more is no scroll
        (dx.abs() < visible.size.width && dy.abs() < visible.size.height)
          .then(|| Point::new(dx * ASSUMED_FRAME_HZ, dy * ASSUMED_FRAME_HZ))
      }
      _ => None,
    };
    self.moving = given != Point::ZERO || seen.is_some_and(|v| v != Point::ZERO);
    let ease = |from: f32, to: f32| {
      if (to - from).abs() < 1.0 {
        to
      } else {
        from + (to - from) * VELOCITY_EASE
      }
    };
    self.seen = seen.map_or(Point::ZERO, |v| {
      Point::new(ease(self.seen.x, v.x), ease(self.seen.y, v.y))
    });
    Motion {
      zooming,
      ..Motion::new(visible, if given == Point::ZERO { self.seen } else { given })
    }
  }

  /// Whether the view scrolled in the last frame, or is about to.
  pub fn moving(&self) -> bool {
    self.moving
  }

  /// The view has not moved for a while.
  pub fn rest(&mut self) {
    self.seen = Point::ZERO;
  }
}

/// The work a host's workers take from. The canvas lists everything the last frame is missing, most urgent first, and
/// each list replaces the one before: what is no longer near the view is dropped before it starts, and the queue never
/// grows beyond one frame's needs.
pub struct WorkQueue<K, R> {
  waiting: Vec<(K, R)>,
  /// Taken and not answered yet.
  active: HashSet<K>,
}

impl<K, R> Default for WorkQueue<K, R> {
  fn default() -> Self {
    Self {
      waiting: Vec::new(),
      active: HashSet::new(),
    }
  }
}

impl<K: Copy + Eq + Hash, R> WorkQueue<K, R> {
  /// Replaces what waits by `wanted`, without what is being worked on.
  pub fn replace(&mut self, wanted: impl IntoIterator<Item = (K, R)>) {
    self.waiting = wanted.into_iter().filter(|(k, _)| !self.active.contains(k)).collect();
    self.waiting.reverse();
  }

  /// The most urgent request, or an equally urgent one that is `cheaper` for the worker asking (the PDF it has open).
  pub fn take(&mut self, same_urgency: impl Fn(&R, &R) -> bool, cheaper: impl Fn(&R) -> bool) -> Option<(K, R)> {
    let first = &self.waiting.last()?.1;
    let i = self
      .waiting
      .iter()
      .rposition(|(_, r)| cheaper(r) && same_urgency(first, r))
      .unwrap_or(self.waiting.len() - 1);
    let (key, request) = self.waiting.remove(i);
    self.active.insert(key);
    Some((key, request))
  }

  /// The most urgent request.
  pub fn pop(&mut self) -> Option<(K, R)> {
    self.take(|_, _| false, |_| false)
  }

  /// `key` was answered: if a frame still misses it, it may be taken again.
  pub fn done(&mut self, key: &K) {
    self.active.remove(key);
  }

  pub fn waiting(&self) -> usize {
    self.waiting.len()
  }

  pub fn active(&self) -> usize {
    self.active.len()
  }

  /// Forgets everything, also what is being worked on.
  pub fn clear(&mut self) {
    self.waiting.clear();
    self.active.clear();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const VIEW: Rect = Rect {
    origin: Point { x: 0.0, y: 1000.0 },
    size: oxnote_core::Size {
      width: 400.0,
      height: 200.0,
    },
  };

  fn at(y: f32) -> Rect {
    Rect::new(0.0, y, 400.0, 50.0)
  }

  #[test]
  fn what_the_view_moves_towards_comes_first() {
    let still = Motion::new(VIEW, Point::ZERO);
    assert_eq!(still.eta(at(1100.0)), 0.0);
    assert_eq!(still.eta(at(1400.0)), 2.0, "a viewport below, at rest");
    assert_eq!(still.eta(at(750.0)), 2.0, "the same above");
    let down = Motion::new(VIEW, Point::new(0.0, 2000.0));
    assert_eq!(down.eta(at(1400.0)), 0.1);
    assert!(down.eta(at(750.0)) > still.eta(at(750.0)), "moving away from it");
    assert_eq!(
      Motion::new(VIEW, Point::new(f32::NAN, f32::INFINITY)).eta(at(1400.0)),
      2.0
    );
  }

  #[test]
  fn reach_follows_the_motion_within_its_limit() {
    let still = Motion::new(VIEW, Point::ZERO).reach(1.0, 5.0);
    assert_eq!((still.origin.y, still.bottom()), (900.0, 1300.0));
    let down = Motion::new(VIEW, Point::new(0.0, 500.0)).reach(1.0, 5.0);
    assert_eq!((down.origin.y, down.bottom()), (975.0, 1700.0));
    let fast = Motion::new(VIEW, Point::new(0.0, 1e6)).reach(1.0, 5.0);
    assert_eq!(fast.bottom(), 2200.0);
  }

  #[test]
  fn a_new_list_drops_what_did_not_start() {
    let mut q = WorkQueue::<u32, u32>::default();
    q.replace([(1, 0), (2, 0), (3, 0)]);
    assert_eq!(q.pop(), Some((1, 0)));
    q.replace([(1, 0), (4, 0)]);
    assert_eq!(
      (q.waiting(), q.active()),
      (1, 1),
      "1 is being worked on, 2 and 3 are gone"
    );
    assert_eq!(q.pop(), Some((4, 0)));
    assert_eq!(q.pop(), None);
    q.done(&1);
    q.replace([(1, 0), (4, 0)]);
    assert_eq!(q.pop(), Some((1, 0)), "answered but still missing");
  }

  #[test]
  fn a_worker_stays_with_its_file_only_among_equals() {
    let mut q = WorkQueue::<u32, (u8, char)>::default();
    let same = |a: &(u8, char), b: &(u8, char)| a.0 == b.0;
    q.replace([(1, (0, 'a')), (2, (0, 'b')), (3, (1, 'b'))]);
    assert_eq!(q.take(same, |r| r.1 == 'b').unwrap().0, 2);
    assert_eq!(q.take(same, |r| r.1 == 'b').unwrap().0, 1, "3 is less urgent");
    assert_eq!(q.take(same, |r| r.1 == 'b').unwrap().0, 3);
  }
}
