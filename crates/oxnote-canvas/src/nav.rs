//! Canvas navigation: scroll bounds, eased zoom animation, wheel glide and kinetic touch fling. Pure state over [`View`].

use std::collections::VecDeque;
use std::ops::RangeInclusive;

use oxnote_core::{Point, Rect};

use crate::View;

pub const MIN_ZOOM: f32 = 0.05;
pub const MAX_ZOOM: f32 = 16.0;
pub const ZOOM_PER_NOTCH: f32 = 1.2;
pub const NOTCH_PX: f32 = 120.0;
/// `NOTCH_PX / ln(ZOOM_PER_NOTCH)`, so one notch of precise wheel delta scales by `ZOOM_PER_NOTCH`.
pub const ZOOM_PX: f32 = (NOTCH_PX as f64 / 0.182_321_556_793_954_6) as f32;
/// Time constant with which [`Navigator::pinch_zoom`] follows the fingers.
const PINCH_FOLLOW_MS: f64 = 45.0;
/// Distance to the target (as a logarithm of the zoom) at which it is reached.
const PINCH_DONE: f32 = 1e-3;
/// Wheel lines of one notch.
pub const LINES_PER_NOTCH: f32 = 3.0;
/// Pixels of a browser's pinch wheel event (`deltaY` with Ctrl not held) per factor e.
pub const PINCH_PX: f32 = 100.0;

/// Whether a wheel delta in lines comes from a notched wheel. Touchpad pinches arrive as Ctrl + wheel with any delta:
/// animating the large ones as notches between direct small ones makes the zoom jump.
pub fn whole_notches(lines: f32) -> bool {
  notches_of(lines, LINES_PER_NOTCH)
}

/// Whether a wheel delta is one or more whole notches of `per_notch` (lines, characters) each.
pub fn notches_of(delta: f32, per_notch: f32) -> bool {
  let notches = delta / per_notch;
  notches.is_finite() && notches.abs() > 0.5 && (notches - notches.round()).abs() < 1e-3
}

/// A browser's pixel wheel delta at least this large (CSS pixels) may be a notch of a mouse wheel.
pub const NOTCH_MIN_PX: f32 = 50.0;

/// Whether a browser's wheel event in pixels is a notch of a mouse wheel: large, and its `wheelDelta` (120 per notch)
/// is whole notches. Fast touchpad scrolling is as large, but its `wheelDelta` follows the pixels. Unknown: no notch.
pub fn pixel_notch(delta_px: f32, wheel_delta: f32) -> bool {
  delta_px.abs() >= NOTCH_MIN_PX && notches_of(wheel_delta, 120.0)
}

/// The same for an event in lines or pages, which only wheels send: whole ones, unless `wheelDelta` tells of a part of
/// a notch.
pub fn line_notch(delta: f32, wheel_delta: f32) -> bool {
  notches_of(delta, 1.0) && (wheel_delta.is_nan() || wheel_delta == 0.0 || notches_of(wheel_delta, 120.0))
}

/// How long a wheel notch glides.
pub const GLIDE_MS: f64 = 250.0;
/// A notch added to a glide speeds it up over this time.
const GLIDE_RAMP_MS: f64 = 32.0;
/// The first frame of a glide or fling shows this much of it, less on displays with more frames.
pub const FRAME_MS: f64 = 16.0;
/// Deltas this soon after one finer than a notch belong to the same touchpad or high-resolution wheel.
const PRECISE_STREAM_MS: f64 = 100.0;

/// A notch added after a stall is charged at most this much of it.
const STALL_MS: f64 = 34.0;

/// When frames are seen, for animations: even steps from uneven frame starts, never backwards.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameClock {
  /// Start and answer of the latest frame.
  last: Option<(f64, f64)>,
}

impl FrameClock {
  /// When a frame that starts at `now_ms` is seen: at the coming refresh, or the one after if it is too late for that.
  /// `refresh`: time since some refresh (negative before one) and the refresh period, in ms; `now_ms` if unknown.
  pub fn shown_ms(&mut self, now_ms: f64, refresh: Option<(f64, f64)>) -> f64 {
    let due = match refresh {
      Some((since, period)) if since.is_finite() && (1.0..=100.0).contains(&period) => {
        // starts cluster around a refresh, some just before it: those cannot make it either
        let lead = period / 4.0;
        now_ms + lead - (since + lead).rem_euclid(period) + period
      }
      _ => match self.last {
        // a brief gap in compositor timing keeps the previous presentation offset instead of stalling a frame
        Some((at, shown)) if (0.0..=100.0).contains(&(now_ms - at)) => shown + (now_ms - at),
        _ => now_ms,
      },
    };
    let shown = match self.last {
      // two frames for one refresh: the display is faster than reported, or its timing was unknown for a moment
      Some((at, shown)) if due <= shown => shown + (now_ms - at).max(0.0),
      _ => due,
    };
    self.last = Some((now_ms, shown));
    shown
  }
}
pub const ZOOM_ANIM_MS: f64 = 120.0;
pub const SCROLL_MARGIN_PT: f32 = 24.0;
pub const SCROLL_EXTRA: f32 = 1.0;
pub const FLING_WINDOW_MS: f64 = 100.0;
pub const FLING_STALE_MS: f64 = 50.0;
pub const FLING_TAU_MS: f64 = 325.0;
pub const FLING_MIN_SPEED: f32 = 0.15;
pub const FLING_STOP_SPEED: f32 = 0.01;
pub const FLING_MAX_SPEED: f32 = 8.0;
/// Content near the view is loaded ahead: a quarter of the viewport on every side while still.
pub const PREFETCH_MARGIN_FRAC: f32 = 0.25;
/// In motion, the leading side reaches as far as the view moves in this time...
pub const PREFETCH_LOOKAHEAD_SECS: f32 = 0.35;
/// ...but at most this many viewports.
pub const PREFETCH_MAX_FRAC: f32 = 1.5;

/// The area worth loading ahead around `visible` (page points) for a view moving at `velocity_pt_per_s` (origin
/// velocity): [`PREFETCH_MARGIN_FRAC`] of the viewport on every side, the side it moves towards extended by
/// [`PREFETCH_LOOKAHEAD_SECS`] of motion, at most [`PREFETCH_MAX_FRAC`] viewports.
pub fn prefetch_rect(visible: Rect, velocity_pt_per_s: Point) -> Rect {
  let axis = |extent: f32, v: f32| {
    let margin = extent * PREFETCH_MARGIN_FRAC;
    let ahead = if v.is_nan() {
      0.0
    } else {
      (v.abs() * PREFETCH_LOOKAHEAD_SECS).min(extent * PREFETCH_MAX_FRAC)
    };
    let lead = margin.max(ahead);
    if v < 0.0 { (lead, margin) } else { (margin, lead) }
  };
  let (left, right) = axis(visible.size.width, velocity_pt_per_s.x);
  let (top, bottom) = axis(visible.size.height, velocity_pt_per_s.y);
  Rect::new(
    visible.origin.x - left,
    visible.origin.y - top,
    visible.size.width + left + right,
    visible.size.height + top + bottom,
  )
}

fn axis_range(min_content: f32, max_content: f32, viewport: f32) -> RangeInclusive<f32> {
  let lo = min_content.min(0.0) - SCROLL_MARGIN_PT;
  let hi = lo.max(max_content + SCROLL_EXTRA * viewport - viewport);
  lo..=hi
}

/// Allowed `(origin.x, origin.y)` ranges in points for `view` and page `content`.
pub fn scroll_range(view: &View, content: Option<Rect>) -> (RangeInclusive<f32>, RangeInclusive<f32>) {
  let k = view.px_per_pt();
  let (vw, vh) = if k > 0.0 && k.is_finite() {
    (view.size_px.0 as f32 / k, view.size_px.1 as f32 / k)
  } else {
    (0.0, 0.0)
  };
  let (min_x, max_x, min_y, max_y) = content.map_or((0.0, 0.0, 0.0, 0.0), |c| {
    (c.origin.x, c.right(), c.origin.y, c.bottom())
  });
  (axis_range(min_x, max_x, vw), axis_range(min_y, max_y, vh))
}

/// Clamp `view.origin` into [`scroll_range`].
pub fn clamp(view: &mut View, content: Option<Rect>) {
  let (rx, ry) = scroll_range(view, content);
  view.origin.x = view.origin.x.clamp(*rx.start(), *rx.end());
  view.origin.y = view.origin.y.clamp(*ry.start(), *ry.end());
}

/// Moves the page along with a finger by this many pixels, as far as `content` goes.
pub fn drag_by(view: &mut View, dx_px: f32, dy_px: f32, content: Option<Rect>) {
  view.pan_px(dx_px, dy_px);
  clamp(view, content);
}

fn zoom_to(view: &mut View, target: f32, anchor_px: Point) {
  let target = target.clamp(MIN_ZOOM, MAX_ZOOM);
  let anchored = anchor_px.x.is_finite() && anchor_px.y.is_finite();
  if anchored && target != view.zoom && view.zoom > 0.0 && view.zoom.is_finite() {
    view.zoom_at(target / view.zoom, anchor_px);
  }
  view.zoom = target;
}

#[derive(Clone, Copy, Debug)]
struct ZoomAnim {
  from: f32,
  target: f32,
  start_ms: f64,
  anchor_px: Point,
  /// Follows the target (a pinch) instead of easing to it from `from`; `start_ms` is then the last step.
  follow: bool,
}

#[derive(Clone, Copy, Debug)]
struct Sample {
  t_ms: f64,
  dx_px: f32,
  dy_px: f32,
}

#[derive(Clone, Copy, Debug)]
struct Fling {
  vx: f32,
  vy: f32,
  /// Start of the decay on the frame clock: one frame before the first `step`, which already moves on.
  start_ms: Option<f64>,
  /// Frame clock timestamp of the latest `step`.
  last_now_ms: Option<f64>,
  applied_x: f64,
  applied_y: f64,
}

/// One axis of the view's origin gliding to `target` after wheel notches, in points and ms: the speed goes from `v0` to
/// `peak` within `ramp`, then falls to zero at `len` (cubic ease-out).
#[derive(Clone, Copy, Debug)]
struct Glide {
  target: f32,
  distance: f64,
  v0: f64,
  peak: f64,
  ramp: f64,
  len: f64,
  start_ms: Option<f64>,
  /// Goes on from another glide, no `step` yet.
  resumes: bool,
  /// Time into the glide of the latest `step`.
  t: f64,
}

impl Glide {
  /// Over `distance` to `target`, going on from the speed `v0` (zero at rest: starts at full speed).
  fn new(target: f32, distance: f64, v0: f64, start_ms: Option<f64>) -> Self {
    let (peak, ramp, len) = if v0 == 0.0 {
      (3.0 * distance / GLIDE_MS, 0.0, GLIDE_MS)
    } else if v0 / distance * GLIDE_MS >= 3.0 {
      // fast enough to arrive by slowing down alone
      (v0, 0.0, 3.0 * distance / v0)
    } else {
      let peak = (distance - v0 * GLIDE_RAMP_MS / 2.0) / (GLIDE_RAMP_MS / 2.0 + (GLIDE_MS - GLIDE_RAMP_MS) / 3.0);
      (peak, GLIDE_RAMP_MS, GLIDE_MS)
    };
    Glide {
      target,
      distance,
      v0,
      peak,
      ramp,
      len,
      start_ms,
      resumes: start_ms.is_some(),
      t: 0.0,
    }
  }

  /// Share of the slowing down still ahead.
  fn left(&self) -> f64 {
    ((self.len - self.t) / (self.len - self.ramp)).clamp(0.0, 1.0)
  }

  fn remaining(&self) -> f64 {
    if self.t < self.ramp {
      self.distance - self.t * (self.v0 + (self.peak - self.v0) * self.t / (2.0 * self.ramp))
    } else {
      self.peak * (self.len - self.ramp) / 3.0 * self.left().powi(3)
    }
  }

  /// Points per ms, zero before the first step.
  fn speed(&self) -> f64 {
    if self.start_ms.is_none() {
      0.0
    } else if self.t < self.ramp {
      self.v0 + (self.peak - self.v0) * self.t / self.ramp
    } else {
      self.peak * self.left().powi(2)
    }
  }

  /// Moves to `now_ms`; the new origin, and whether it goes on. `frame_ms`: how much the first frame shows.
  fn step(&mut self, now_ms: f64, frame_ms: f64) -> (f32, bool) {
    let start = self.start_ms.get_or_insert(now_ms - frame_ms);
    if std::mem::take(&mut self.resumes) {
      *start = start.max(now_ms - STALL_MS);
    }
    self.t = now_ms - *start;
    if self.t >= self.len {
      return (self.target, false);
    }
    ((f64::from(self.target) - self.remaining()) as f32, true)
  }
}

/// Lets the axis at `origin` glide to `target`, going on at its present speed unless that leads away from it.
fn aim(glide: &mut Option<Glide>, origin: f32, target: f32) {
  let distance = f64::from(target) - f64::from(origin);
  let (v0, start_ms) = match glide {
    Some(g) if g.speed() * distance > 0.0 => (g.speed(), g.start_ms.map(|s| s + g.t)),
    _ => (0.0, None),
  };
  *glide = (distance.is_finite() && distance != 0.0).then(|| Glide::new(target, distance, v0, start_ms));
}

#[derive(Clone, Debug, Default)]
pub struct Navigator {
  content: Option<Rect>,
  reduced_motion: bool,
  zoom: Option<ZoomAnim>,
  fling: Option<Fling>,
  glide_x: Option<Glide>,
  glide_y: Option<Glide>,
  /// When a wheel or touchpad delta finer than a notch came last.
  precise_ms: Option<f64>,
  /// Time of the latest `step`, and the usual time between two.
  stepped_ms: Option<f64>,
  frame_ms: Option<f64>,
  samples: VecDeque<Sample>,
}

impl Navigator {
  pub fn set_content(&mut self, content: Option<Rect>) {
    self.content = content;
  }

  pub fn set_reduced_motion(&mut self, reduced: bool) {
    self.reduced_motion = reduced;
    if reduced {
      self.stop_scroll();
    }
  }

  /// Scrolls by a wheel or touchpad delta. Whole notches of a mouse wheel (`notch`) glide there with the next frames,
  /// adding up; anything finer follows the fingers, moves the view at once and ends a glide where it is.
  pub fn scroll(&mut self, view: &mut View, dx_px: f32, dy_px: f32, notch: bool, now_ms: f64) {
    self.stop_fling();
    let k = view.px_per_pt();
    if !(dx_px.is_finite() && dy_px.is_finite() && k.is_finite() && k > 0.0) {
      return;
    }
    let streaming = (self.precise_ms).is_some_and(|t| (0.0..=PRECISE_STREAM_MS).contains(&(now_ms - t)));
    // during a zoom animation, which moves the origin itself, there is nothing to glide on
    let glides = notch && !streaming && !self.reduced_motion && self.zoom.is_none();
    if !glides {
      if !notch || streaming {
        self.precise_ms = Some(now_ms);
      }
      return self.pan(view, dx_px, dy_px);
    }
    let from = view.origin;
    let mut to = *view;
    to.pan_px(dx_px, dy_px);
    let (dx, dy) = (to.origin.x - from.x, to.origin.y - from.y);
    let ahead = |glide: &Option<Glide>, origin: f32, d: f32| match glide {
      // turning back drops what is left of the way there
      Some(g) if (g.target - origin) * d >= 0.0 => g.target + d,
      _ => origin + d,
    };
    let mut target = *view;
    target.origin = Point::new(ahead(&self.glide_x, from.x, dx), ahead(&self.glide_y, from.y, dy));
    clamp(&mut target, self.content);
    aim(&mut self.glide_x, view.origin.x, target.origin.x);
    aim(&mut self.glide_y, view.origin.y, target.origin.y);
  }

  pub fn pan(&mut self, view: &mut View, dx_px: f32, dy_px: f32) {
    self.stop_scroll();
    if !(dx_px.is_finite() && dy_px.is_finite()) {
      return;
    }
    view.pan_px(dx_px, dy_px);
    clamp(view, self.content);
  }

  pub fn touch_pan(&mut self, view: &mut View, dx_px: f32, dy_px: f32, t_ms: f64) {
    self.fling = None;
    self.stop_glide();
    drag_by(view, dx_px, dy_px, self.content);
    if !self.reduced_motion {
      let cutoff = t_ms - FLING_WINDOW_MS;
      while self.samples.front().is_some_and(|s| s.t_ms < cutoff) {
        self.samples.pop_front();
      }
      self.samples.push_back(Sample { t_ms, dx_px, dy_px });
    }
  }

  pub fn zoom_by(&mut self, view: &mut View, factor: f32, at_px: Point) {
    self.stop();
    if factor.is_finite() && factor > 0.0 {
      let target = (view.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
      zoom_to(view, target, at_px);
    }
    clamp(view, self.content);
  }

  pub fn wheel_zoom(&mut self, view: &mut View, notches: f32, at_px: Point, now_ms: f64) {
    self.stop_scroll();
    if !notches.is_finite() || notches == 0.0 {
      clamp(view, self.content);
      return;
    }
    let base = self.zoom.map_or(view.zoom, |a| a.target);
    let target = (base * ZOOM_PER_NOTCH.powf(notches)).clamp(MIN_ZOOM, MAX_ZOOM);
    if self.reduced_motion || (target - view.zoom).abs() <= f32::EPSILON {
      self.zoom = None;
      zoom_to(view, target, at_px);
      clamp(view, self.content);
      return;
    }
    self.zoom = Some(ZoomAnim {
      from: view.zoom,
      target,
      start_ms: now_ms,
      anchor_px: at_px,
      follow: false,
    });
  }

  /// Zooms by `factor`, gliding after the pinch: touchpads whose pinches arrive as wheel messages send them in uneven
  /// steps, which show as jumps when applied as they come.
  pub fn pinch_zoom(&mut self, view: &mut View, factor: f32, at_px: Point, now_ms: f64) {
    if self.reduced_motion || !factor.is_finite() || factor <= 0.0 {
      return self.zoom_by(view, factor, at_px);
    }
    self.stop_scroll();
    let base = self.zoom.map_or(view.zoom, |a| a.target);
    self.zoom = Some(ZoomAnim {
      from: view.zoom,
      target: (base * factor).clamp(MIN_ZOOM, MAX_ZOOM),
      start_ms: self.zoom.filter(|a| a.follow).map_or(now_ms, |a| a.start_ms),
      anchor_px: at_px,
      follow: true,
    });
  }

  pub fn release(&mut self, t_ms: f64) {
    let samples = std::mem::take(&mut self.samples);
    if self.reduced_motion {
      return;
    }
    let Some(&last) = samples.back() else {
      return;
    };
    if t_ms - last.t_ms > FLING_STALE_MS {
      return;
    }
    let cutoff = t_ms.max(last.t_ms) - FLING_WINDOW_MS;
    let mut iter = samples.into_iter().filter(|s| s.t_ms >= cutoff);
    let Some(first) = iter.next() else {
      return;
    };
    let span = last.t_ms - first.t_ms;
    if span <= 0.0 || !span.is_finite() {
      return;
    }
    // `first` gives the start timestamp of the interval; subsequent deltas span `(first.t_ms, last.t_ms]`
    let (mut sum_x, mut sum_y) = (0.0_f64, 0.0_f64);
    for s in iter {
      sum_x += f64::from(s.dx_px);
      sum_y += f64::from(s.dy_px);
    }
    let mut vx = (sum_x / span) as f32;
    let mut vy = (sum_y / span) as f32;
    let speed = vx.hypot(vy);
    if !speed.is_finite() || speed < FLING_MIN_SPEED {
      return;
    }
    if speed > FLING_MAX_SPEED {
      let scale = FLING_MAX_SPEED / speed;
      vx *= scale;
      vy *= scale;
    }
    self.fling = Some(Fling {
      vx,
      vy,
      start_ms: None,
      last_now_ms: None,
      applied_x: 0.0,
      applied_y: 0.0,
    });
  }

  /// Stop any running glide, fling or zoom animation at the current view and drop recorded touch samples.
  pub fn stop(&mut self) {
    self.zoom = None;
    self.stop_scroll();
  }

  /// Stops a wheel glide or fling where the view is now; a zoom animation goes on.
  pub fn stop_scroll(&mut self) {
    self.stop_fling();
    self.stop_glide();
  }

  fn stop_glide(&mut self) {
    (self.glide_x, self.glide_y) = (None, None);
  }

  fn stop_fling(&mut self) {
    self.fling = None;
    self.samples.clear();
  }

  /// Tells the navigator the display's refresh period in ms (e.g. from the compositor), so the first glide or fling
  /// frame matches the display rate immediately.
  pub fn set_frame_ms(&mut self, period_ms: f64) {
    if (1.0..=100.0).contains(&period_ms) {
      self.frame_ms = Some(period_ms);
    }
  }

  /// Moves the view on to `now_ms` ([`FrameClock::shown_ms`]); a time before the latest one counts as that one.
  /// Whether the view still moves.
  pub fn step(&mut self, view: &mut View, now_ms: f64) -> bool {
    if !self.animating() {
      return false;
    }
    let now_ms = self.stepped_ms.map_or(now_ms, |t| now_ms.max(t));
    let since = now_ms - self.stepped_ms.replace(now_ms).unwrap_or(now_ms);
    let usual = self.frame_ms.unwrap_or(FRAME_MS);
    // not two frames for one refresh, nor a pause
    if (2.0..=STALL_MS).contains(&since) {
      self.frame_ms = Some(usual + (since - usual) / 4.0);
    }
    let first_ms = self.frame_ms.unwrap_or(FRAME_MS).min(FRAME_MS);
    if let Some(anim) = &mut self.zoom
      && anim.follow
    {
      let dt = (now_ms - anim.start_ms).max(0.0);
      anim.start_ms = now_ms;
      let left = (anim.target / view.zoom).ln() * (-dt / PINCH_FOLLOW_MS).exp() as f32;
      let (target, at) = (anim.target, anim.anchor_px);
      let done = left.abs() < PINCH_DONE || !left.is_finite();
      if done {
        self.zoom = None;
      }
      zoom_to(view, if done { target } else { target * (-left).exp() }, at);
      clamp(view, self.content);
      return !done;
    }
    if let Some(anim) = self.zoom {
      let s = if self.reduced_motion {
        1.0
      } else {
        ((now_ms - anim.start_ms) / ZOOM_ANIM_MS).clamp(0.0, 1.0)
      };
      let z = if s >= 1.0 {
        anim.target
      } else {
        let ease = (1.0 - (1.0 - s).powi(3)) as f32;
        if anim.from > 0.0 {
          anim.from * (anim.target / anim.from).powf(ease)
        } else {
          anim.from + (anim.target - anim.from) * ease
        }
      };
      zoom_to(view, z, anim.anchor_px);
      clamp(view, self.content);
      if s >= 1.0 {
        self.zoom = None;
      }
    }

    if self.glide_x.is_some() || self.glide_y.is_some() {
      for (glide, origin) in [
        (&mut self.glide_x, &mut view.origin.x),
        (&mut self.glide_y, &mut view.origin.y),
      ] {
        if let Some(g) = glide {
          let (to, more) = g.step(now_ms, first_ms);
          *origin = to;
          if !more {
            *glide = None;
          }
        }
      }
      clamp(view, self.content);
    }

    if let Some(mut fling) = self.fling {
      let start_ms = *fling.start_ms.get_or_insert(now_ms - first_ms);
      fling.last_now_ms = Some(now_ms);
      let t = (now_ms - start_ms).max(0.0);
      let decay = (-t / FLING_TAU_MS).exp();
      let factor = FLING_TAU_MS * (1.0 - decay);
      let target_x = f64::from(fling.vx) * factor;
      let target_y = f64::from(fling.vy) * factor;
      let dx = (target_x - fling.applied_x) as f32;
      let dy = (target_y - fling.applied_y) as f32;
      fling.applied_x = target_x;
      fling.applied_y = target_y;

      if dx != 0.0 || dy != 0.0 {
        view.pan_px(dx, dy);
        let unclamped = view.origin;
        clamp(view, self.content);
        if dx != 0.0 && view.origin.x != unclamped.x {
          fling.vx = 0.0;
          fling.applied_x = 0.0;
        }
        if dy != 0.0 && view.origin.y != unclamped.y {
          fling.vy = 0.0;
          fling.applied_y = 0.0;
        }
      }

      let speed = f64::from(fling.vx.hypot(fling.vy)) * decay;
      if speed < f64::from(FLING_STOP_SPEED) {
        self.fling = None;
      } else {
        self.fling = Some(fling);
      }
    }

    self.animating()
  }

  /// How fast a glide or fling moves the view's origin now, in page points per second (`Point::ZERO` without one): the
  /// direction to load content ahead in ([`prefetch_rect`]).
  pub fn velocity_pt_per_s(&self, view: &View) -> Point {
    let Some(f) = &self.fling else {
      let speed = |g: &Option<Glide>| g.map_or(0.0, |g| g.speed() * 1000.0) as f32;
      return Point::new(speed(&self.glide_x), speed(&self.glide_y));
    };
    let k = view.px_per_pt();
    if !(k > 0.0 && k.is_finite()) {
      return Point::ZERO;
    }
    let elapsed = match (f.start_ms, f.last_now_ms) {
      (Some(start), Some(now)) => (now - start).max(0.0),
      _ => 0.0,
    };
    // panning by (dx, dy) pixels moves the origin by (-dx, -dy) / k
    let s = ((-elapsed / FLING_TAU_MS).exp() * 1000.0) as f32 / k;
    Point::new(-f.vx * s, -f.vy * s)
  }

  pub fn animating(&self) -> bool {
    self.zoom.is_some() || self.fling.is_some() || self.glide_x.is_some() || self.glide_y.is_some()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn default_view() -> View {
    View::new((1000, 800), 1.0)
  }

  fn default_content() -> Rect {
    Rect::new(0.0, 0.0, 2000.0, 3000.0)
  }

  fn default_nav() -> Navigator {
    let mut nav = Navigator::default();
    nav.set_content(Some(default_content()));
    nav
  }

  fn assert_close(a: f32, b: f32, eps: f32) {
    assert!((a - b).abs() <= eps, "expected {a} to be within {eps} of {b}");
  }

  fn assert_point_close(a: Point, b: Point, eps: f32) {
    assert!(
      (a.x - b.x).abs() <= eps && (a.y - b.y).abs() <= eps,
      "expected ({}, {}) to be within {eps} of ({}, {})",
      a.x,
      a.y,
      b.x,
      b.y
    );
  }

  fn step_to_end(nav: &mut Navigator, view: &mut View, start_ms: f64, dt: f64) -> f64 {
    let mut t = start_ms;
    for _ in 0..1000 {
      if !nav.step(view, t) {
        return t;
      }
      t += dt;
    }
    panic!("animation did not end within 1000 steps (t={t})");
  }

  #[test]
  fn cannot_scroll_above_or_left_of_origin_beyond_margin() {
    let mut view = default_view();
    let mut nav = default_nav();
    nav.pan(&mut view, 100_000.0, 100_000.0);
    assert_point_close(view.origin, Point::new(-24.0, -24.0), 1e-4);
  }

  #[test]
  fn right_and_down_limited_to_one_viewport_past_the_content() {
    let mut view = default_view();
    let mut nav = default_nav();
    nav.pan(&mut view, -100_000.0, -100_000.0);
    // the content's right and bottom edges reach the view's left and top edges
    assert_point_close(view.origin, Point::new(2000.0, 3000.0), 1e-3);
  }

  #[test]
  fn content_left_of_origin_extends_range() {
    let view = default_view();
    let (rx, ry) = scroll_range(&view, Some(Rect::new(-300.0, -50.0, 400.0, 400.0)));
    assert_close(*rx.start(), -324.0, 1e-4);
    assert_close(*ry.start(), -74.0, 1e-4);
  }

  #[test]
  fn empty_page_range() {
    let mut view = default_view();
    let (rx, _ry) = scroll_range(&view, None);
    assert_close(*rx.start(), -24.0, 1e-4);
    assert_close(*rx.end(), 0.0, 1e-4);

    let mut nav = Navigator::default();
    nav.set_content(None);
    nav.pan(&mut view, 50_000.0, 50_000.0);
    assert!(rx.contains(&view.origin.x));
    nav.pan(&mut view, -50_000.0, -50_000.0);
    assert!(rx.contains(&view.origin.x));
  }

  #[test]
  fn zoom_out_pins_small_content() {
    let mut view = default_view();
    let mut nav = default_nav();
    nav.zoom_by(&mut view, MIN_ZOOM, Point::new(500.0, 400.0));
    assert_close(view.zoom, MIN_ZOOM, 1e-6);
    assert_point_close(view.origin, Point::new(-24.0, -24.0), 1e-4);
  }

  #[test]
  fn writing_near_edge_extends() {
    let mut view = default_view();
    let mut nav = default_nav();
    nav.pan(&mut view, 0.0, -100_000.0);
    let max_y = view.origin.y;
    nav.set_content(Some(Rect::new(0.0, 0.0, 2000.0, 3500.0)));
    nav.pan(&mut view, 0.0, -100_000.0);
    assert_close(view.origin.y, max_y + 500.0, 1e-3);
  }

  #[test]
  fn content_shrink_does_not_move_view() {
    let mut view = default_view();
    let mut nav = default_nav();
    nav.pan(&mut view, 0.0, -100_000.0);
    let max_y = view.origin.y;
    nav.set_content(Some(Rect::new(0.0, 0.0, 2000.0, 1500.0)));
    assert_eq!(view.origin.y, max_y);
    nav.pan(&mut view, 0.0, 0.0);
    assert!(view.origin.y < max_y);
  }

  #[test]
  fn notch_animation_same_end_for_any_frame_rate() {
    let anchor = Point::new(300.0, 200.0);
    for dt in [4.0, 16.7, 33.0] {
      let mut view = default_view();
      let mut nav = default_nav();
      let start_pt = view.to_page(anchor);
      nav.wheel_zoom(&mut view, 1.0, anchor, 0.0);
      assert!(nav.animating());
      let mut t = 0.0;
      loop {
        t += dt;
        let running = nav.step(&mut view, t);
        if !running {
          break;
        }
        assert!(t < 500.0, "animation did not finish for dt={dt}");
      }
      assert!(!nav.animating());
      assert_close(view.zoom, 1.2, 1e-4);
      assert_point_close(view.to_page(anchor), start_pt, 1e-3);
      assert!(
        t <= ZOOM_ANIM_MS + dt + 1e-6,
        "dt={dt} finished at {t}, expected <= {}",
        ZOOM_ANIM_MS + dt
      );
    }
  }

  #[test]
  fn anchor_stays_under_cursor_every_frame() {
    let anchor = Point::new(300.0, 200.0);
    let mut view = default_view();
    view.origin = Point::new(500.0, 500.0);
    let mut nav = Navigator::default();
    nav.set_content(Some(Rect::new(-10_000.0, -10_000.0, 20_000.0, 20_000.0)));
    let start_pt = view.to_page(anchor);
    nav.wheel_zoom(&mut view, 1.0, anchor, 0.0);
    let mut t = 0.0;
    let mut steps = 0;
    loop {
      t += 8.0;
      steps += 1;
      assert!(steps <= 1000, "zoom animation did not end");
      let running = nav.step(&mut view, t);
      assert_point_close(view.to_page(anchor), start_pt, 1e-3);
      if !running {
        break;
      }
    }
  }

  #[test]
  fn input_without_a_position_leaves_the_page_in_view() {
    // an older main.js from the browser's cache calling a newer wasm module left out the last argument
    let (mut nav, mut view) = (default_nav(), default_view());
    let nowhere = Point::new(300.0, f32::NAN);
    nav.zoom_by(&mut view, 1.5, nowhere);
    nav.wheel_zoom(&mut view, 1.0, nowhere, 0.0);
    nav.step(&mut view, 1000.0);
    nav.pan(&mut view, 10.0, f32::NAN);
    assert!(
      view.origin.x.is_finite() && view.origin.y.is_finite(),
      "{:?}",
      view.origin
    );
    assert_close(view.zoom, 1.5 * ZOOM_PER_NOTCH, 1e-3);
  }

  #[test]
  fn an_uneven_pinch_zooms_evenly() {
    let (mut nav, mut view) = (default_nav(), default_view());
    let (start, at) = (view.zoom, Point::new(300.0, 200.0));
    let page = view.to_page(at);
    // every third frame a step of 1.12, as wheel messages of a touchpad arrive
    let (mut last, mut ratios) = (view.zoom, Vec::new());
    for frame in 0..40 {
      let now = f64::from(frame) * 16.0;
      if frame % 3 == 0 && frame < 30 {
        nav.pinch_zoom(&mut view, 1.12, at, now);
      }
      nav.step(&mut view, now);
      ratios.push(view.zoom / last);
      last = view.zoom;
    }
    let steady = &ratios[9..30];
    let (min, max) = steady
      .iter()
      .fold((f32::MAX, 0.0f32), |(a, b), r| (a.min(*r), b.max(*r)));
    assert!(
      min > 1.015 && max < 1.065,
      "no frame stands still or jumps: {min}..{max}"
    );
    for frame in 40..80 {
      nav.step(&mut view, f64::from(frame) * 16.0);
    }
    assert!(
      (view.zoom / (start * 1.12f32.powi(10)) - 1.0).abs() < 2e-3,
      "{}",
      view.zoom
    );
    assert!(!nav.animating(), "settled");
    let moved = view.to_page(at);
    assert!(
      (moved.x - page.x).abs() < 0.1 && (moved.y - page.y).abs() < 0.1,
      "around the fingers"
    );
  }

  #[test]
  fn only_whole_notches_animate() {
    for lines in [3.0, -3.0, 6.0, -9.0] {
      assert!(whole_notches(lines), "{lines}");
    }
    // a fast touchpad pinch: more than a line per event, no notch
    for lines in [0.0, 0.3, 1.0, -1.7, 2.5, 4.0, f32::NAN, f32::INFINITY] {
      assert!(!whole_notches(lines), "{lines}");
    }
  }

  #[test]
  fn retarget_mid_animation_accumulates() {
    let anchor = Point::new(300.0, 200.0);
    let mut view = default_view();
    let mut nav = default_nav();
    nav.wheel_zoom(&mut view, 1.0, anchor, 0.0);
    let mut prev = view.zoom;
    for i in 1..=6 {
      let t = (i * 10) as f64;
      assert!(nav.step(&mut view, t));
      assert!(view.zoom >= prev, "zoom decreased at t={t}: {} < {prev}", view.zoom);
      prev = view.zoom;
    }
    nav.wheel_zoom(&mut view, 1.0, anchor, 60.0);
    for i in 7..18 {
      let t = (i * 10) as f64;
      assert!(nav.step(&mut view, t), "expected still animating at t={t}");
      assert!(view.zoom >= prev, "zoom decreased at t={t}: {} < {prev}", view.zoom);
      prev = view.zoom;
    }
    assert!(!nav.step(&mut view, 180.0));
    assert!(view.zoom >= prev);
    assert_close(view.zoom, 1.44, 1e-4);
  }

  #[test]
  fn notch_beyond_limit_keeps_anchor() {
    let anchor = Point::new(300.0, 200.0);
    // upper limit (1600 %)
    let mut view = default_view();
    view.zoom = 15.0;
    view.origin = Point::new(200.0, 200.0);
    let mut nav = default_nav();
    let start_pt = view.to_page(anchor);
    nav.wheel_zoom(&mut view, 5.0, anchor, 0.0);
    step_to_end(&mut nav, &mut view, 0.0, 16.0);
    assert_close(view.zoom, MAX_ZOOM, 1e-4);
    assert_point_close(view.to_page(anchor), start_pt, 1e-3);
    nav.wheel_zoom(&mut view, 1.0, anchor, 200.0);
    assert!(!nav.animating());
    assert_close(view.zoom, MAX_ZOOM, 1e-4);
    assert_point_close(view.to_page(anchor), start_pt, 1e-3);

    // lower limit (5 %): large content so scroll bounds do not mask anchor drift
    let mut view = default_view();
    view.zoom = 0.06;
    view.origin = Point::new(5_000.0, 5_000.0);
    let mut nav = Navigator::default();
    nav.set_content(Some(Rect::new(-50_000.0, -50_000.0, 100_000.0, 100_000.0)));
    let start_pt = view.to_page(anchor);
    nav.wheel_zoom(&mut view, -5.0, anchor, 0.0);
    step_to_end(&mut nav, &mut view, 0.0, 16.0);
    assert_close(view.zoom, MIN_ZOOM, 1e-5);
    assert_point_close(view.to_page(anchor), start_pt, 1e-3);
    nav.wheel_zoom(&mut view, -1.0, anchor, 200.0);
    assert!(!nav.animating());
    assert_close(view.zoom, MIN_ZOOM, 1e-5);
    assert_point_close(view.to_page(anchor), start_pt, 1e-3);
  }

  #[test]
  fn precise_zoom_is_direct() {
    let mut view = default_view();
    let mut nav = default_nav();
    nav.zoom_by(&mut view, (NOTCH_PX / ZOOM_PX).exp(), Point::new(300.0, 200.0));
    assert_close(view.zoom, 1.2, 1e-5);
    assert!(!nav.animating());
  }

  #[test]
  fn fling_distance_independent_of_frame_rate() {
    let mut distances = Vec::new();
    let mut stop_times = Vec::new();
    let expected = 2.0_f32 * FLING_TAU_MS as f32;

    for dt in [8.0, 16.7, 33.0] {
      let mut view = default_view();
      let mut nav = default_nav();
      let mut t_in = 0.0;
      for _ in 0..=12 {
        nav.touch_pan(&mut view, 0.0, -16.0, t_in);
        t_in += 8.0;
      }
      let start_y = view.origin.y;
      nav.release(96.0);
      assert!(nav.animating());

      // frame clock is independent of input clock
      let frame_base = 5_000.0;
      let mut elapsed = 0.0;
      assert!(nav.step(&mut view, frame_base));
      loop {
        elapsed += dt;
        let running = nav.step(&mut view, frame_base + elapsed);
        if !running {
          break;
        }
        assert!(elapsed < 10_000.0, "fling did not stop for dt={dt}");
      }
      let dist_px = (view.origin.y - start_y) * view.px_per_pt();
      assert!(
        (dist_px - expected).abs() <= expected * 0.01,
        "dt={dt}: dist {dist_px} not within 1% of {expected}"
      );
      distances.push(dist_px);
      stop_times.push(elapsed);
    }

    let max_d = distances.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let min_d = distances.iter().copied().fold(f32::INFINITY, f32::min);
    assert!(max_d - min_d <= 0.5, "distance spread {} > 0.5 px", max_d - min_d);

    let max_t = stop_times.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min_t = stop_times.iter().copied().fold(f64::INFINITY, f64::min);
    assert!(
      max_t - min_t <= 33.0 + 1e-6,
      "stop time spread {} > 33 ms",
      max_t - min_t
    );
  }

  #[test]
  fn fling_needs_recent_motion() {
    let mut view = default_view();
    let mut nav = default_nav();
    for i in 0..=12 {
      nav.touch_pan(&mut view, 0.0, -16.0, (i * 8) as f64);
    }
    nav.release(96.0 + 60.0);
    assert!(!nav.animating());
    assert!(!nav.step(&mut view, 1000.0));

    // too slow: 0.1 px/ms
    let mut view = default_view();
    let mut nav = default_nav();
    for i in 0..=12 {
      nav.touch_pan(&mut view, 0.0, -0.8, (i * 8) as f64);
    }
    nav.release(96.0);
    assert!(!nav.animating());
    assert!(!nav.step(&mut view, 1000.0));
  }

  #[test]
  fn fling_speed_capped() {
    let mut view = default_view();
    let mut nav = Navigator::default();
    nav.set_content(Some(Rect::new(0.0, 0.0, 20_000.0, 20_000.0)));
    for i in 0..=12 {
      nav.touch_pan(&mut view, 0.0, -400.0, (i * 8) as f64);
    }
    let start_y = view.origin.y;
    nav.release(96.0);
    assert!(nav.animating());
    step_to_end(&mut nav, &mut view, 0.0, 16.0);
    let dist_px = (view.origin.y - start_y) * view.px_per_pt();
    let cap = FLING_MAX_SPEED * FLING_TAU_MS as f32;
    assert!(dist_px <= cap + 1.0, "dist {dist_px} exceeded cap {cap} + 1");
    assert!(dist_px >= cap * 0.95, "dist {dist_px} too small for capped fling {cap}");
  }

  #[test]
  fn fling_stops_at_bounds() {
    let mut view = default_view();
    view.origin = Point::new(200.0, 150.0);
    let mut nav = default_nav();
    for i in 0..=5 {
      // drag left (scrolls right slowly) and down (scrolls up fast toward top bound -24)
      nav.touch_pan(&mut view, -4.0, 24.0, (i * 8) as f64);
    }
    assert!(view.origin.y > -24.0, "y must still be above the bound before fling");
    nav.release(40.0);
    assert!(nav.animating());

    let mut y_hit_top = false;
    let mut x_at_y_stop = 0.0;
    let mut t = 0.0;
    let mut steps = 0;
    while nav.step(&mut view, t) {
      steps += 1;
      assert!(steps <= 1000, "fling did not stop");
      if !y_hit_top && (view.origin.y + 24.0).abs() < 1e-4 {
        y_hit_top = true;
        x_at_y_stop = view.origin.x;
        let fling = nav.fling.expect("x should still be flinging");
        assert_eq!(fling.vy, 0.0, "blocked y axis must zero its velocity");
        assert!(fling.vx != 0.0, "unblocked x axis must keep its velocity");
      }
      t += 16.0;
    }
    assert!(y_hit_top, "y should have hit the top bound");
    assert_close(view.origin.y, -24.0, 1e-4);
    assert!(
      view.origin.x > x_at_y_stop + 10.0,
      "x should keep flinging after y stops"
    );

    // pure y fling into the top bound stops as soon as the bound clamps it
    let mut view = default_view();
    view.origin = Point::new(200.0, 100.0);
    let mut nav = default_nav();
    for i in 0..=5 {
      nav.touch_pan(&mut view, 0.0, 16.0, (i * 8) as f64);
    }
    nav.release(40.0);
    let stop_t = step_to_end(&mut nav, &mut view, 0.0, 16.0);
    assert_close(view.origin.y, -24.0, 1e-4);
    assert!(
      stop_t < 200.0,
      "y-only fling into bound should stop immediately, ran for {stop_t} ms"
    );
  }

  #[test]
  fn pointer_down_stops_fling() {
    let mut view = default_view();
    let mut nav = default_nav();
    for i in 0..=12 {
      nav.touch_pan(&mut view, 0.0, -16.0, (i * 8) as f64);
    }
    nav.release(96.0);
    assert!(nav.step(&mut view, 0.0));
    assert!(nav.step(&mut view, 16.0));
    let paused = view.origin;
    nav.stop();
    assert!(!nav.animating());
    assert!(!nav.step(&mut view, 32.0));
    assert_eq!(view.origin, paused);
  }

  #[test]
  fn pointer_down_stops_zoom_animation() {
    let anchor = Point::new(300.0, 200.0);
    let mut view = default_view();
    let mut nav = default_nav();
    nav.wheel_zoom(&mut view, 2.0, anchor, 0.0);
    assert!(nav.step(&mut view, 40.0));
    let frozen_zoom = view.zoom;
    let frozen_origin = view.origin;
    assert!(frozen_zoom > 1.0 && frozen_zoom < 1.44);

    nav.stop();
    assert!(!nav.animating());
    assert!(!nav.step(&mut view, 80.0));
    assert!(!nav.step(&mut view, 200.0));
    assert_eq!(view.zoom, frozen_zoom);
    assert_eq!(view.origin, frozen_origin);

    // queued notches were cleared: a later notch starts from the frozen zoom, not 1.44
    nav.wheel_zoom(&mut view, 1.0, anchor, 200.0);
    step_to_end(&mut nav, &mut view, 200.0, 16.0);
    assert_close(view.zoom, frozen_zoom * ZOOM_PER_NOTCH, 1e-4);
  }

  #[test]
  fn pinch_never_flings() {
    let mut view = default_view();
    let mut nav = default_nav();
    for i in 0..=12 {
      nav.touch_pan(&mut view, 0.0, -16.0, (i * 8) as f64);
    }
    nav.zoom_by(&mut view, 1.1, Point::new(300.0, 200.0));
    nav.release(104.0);
    assert!(!nav.animating());
    assert!(!nav.step(&mut view, 0.0));
  }

  #[test]
  fn zoom_during_fling_stops_it() {
    let mut view = default_view();
    let mut nav = default_nav();
    for i in 0..=12 {
      nav.touch_pan(&mut view, 0.0, -16.0, (i * 8) as f64);
    }
    nav.release(96.0);
    assert!(nav.step(&mut view, 0.0));
    assert!(nav.step(&mut view, 16.0));
    nav.zoom_by(&mut view, 1.1, Point::new(300.0, 200.0));
    let after_zoom = view.origin;
    assert!(!nav.animating());
    assert!(!nav.step(&mut view, 32.0));
    assert_eq!(view.origin, after_zoom);

    // wheel_zoom also stops a fling
    let mut view = default_view();
    let mut nav = default_nav();
    for i in 0..=12 {
      nav.touch_pan(&mut view, 0.0, -16.0, (i * 8) as f64);
    }
    nav.release(96.0);
    assert!(nav.step(&mut view, 0.0));
    assert!(nav.step(&mut view, 16.0));
    let anchor = Point::new(300.0, 200.0);
    let fixed = view.to_page(anchor);
    nav.wheel_zoom(&mut view, 1.0, anchor, 16.0);
    // run until zoom animation ends; if fling had kept running, anchor point would have drifted
    step_to_end(&mut nav, &mut view, 16.0, 16.0);
    assert_point_close(view.to_page(anchor), fixed, 1e-3);
  }

  #[test]
  fn reduced_motion_jumps_and_never_flings() {
    let mut view = default_view();
    let mut nav = default_nav();
    nav.set_reduced_motion(true);
    let anchor = Point::new(300.0, 200.0);
    let fixed = view.to_page(anchor);
    nav.wheel_zoom(&mut view, 1.0, anchor, 0.0);
    assert_close(view.zoom, 1.2, 1e-5);
    assert_point_close(view.to_page(anchor), fixed, 1e-3);
    assert!(!nav.animating());

    for i in 0..=12 {
      nav.touch_pan(&mut view, 0.0, -16.0, (i * 8) as f64);
    }
    nav.release(96.0);
    assert!(!nav.animating());
    assert!(!nav.step(&mut view, 0.0));
  }

  #[test]
  fn prefetch_rect_expands_symmetrically_when_still() {
    let visible = Rect::new(100.0, 200.0, 400.0, 300.0);
    let r = prefetch_rect(visible, Point::ZERO);
    assert_eq!(r, Rect::new(0.0, 125.0, 600.0, 450.0));
  }

  #[test]
  fn prefetch_rect_extends_leading_edge_with_velocity_and_clamps() {
    let visible = Rect::new(0.0, 0.0, 400.0, 300.0);
    // 1000 pt/s down: 350 pt ahead in 0.35 s, the trailing and side margins stay a quarter
    let down = prefetch_rect(visible, Point::new(0.0, 1000.0));
    assert_close(down.origin.y, -75.0, 1e-3);
    assert_close(down.bottom(), 300.0 + 350.0, 1e-3);
    assert_close(down.origin.x, -100.0, 1e-3);
    assert_close(down.right(), 500.0, 1e-3);
    // slow: never less than the still margin
    let slow = prefetch_rect(visible, Point::new(0.0, 10.0));
    assert_eq!(slow, prefetch_rect(visible, Point::ZERO));
    // very fast left: at most 1.5 viewports ahead
    let left = prefetch_rect(visible, Point::new(-1e6, 0.0));
    assert_close(left.origin.x, -600.0, 1e-3);
    assert_close(left.right(), 500.0, 1e-3);
    assert_close(left.origin.y, -75.0, 1e-3);
    let nan = prefetch_rect(visible, Point::new(f32::NAN, f32::INFINITY));
    assert_close(nan.bottom(), 300.0 + 450.0, 1e-3);
    assert_close(nan.origin.x, -100.0, 1e-3);
  }

  #[test]
  fn navigator_velocity_sign_and_decay() {
    let mut view = default_view();
    view.origin = Point::new(0.0, 500.0);
    let mut nav = default_nav();
    assert_eq!(nav.velocity_pt_per_s(&view), Point::ZERO);
    // an upward finger swipe moves the view down the page
    for i in 0..=12 {
      nav.touch_pan(&mut view, 0.0, -20.0, (i * 8) as f64);
    }
    assert_eq!(
      nav.velocity_pt_per_s(&view),
      Point::ZERO,
      "no fling while the finger is down"
    );
    nav.release(96.0);
    let y = view.origin.y;
    assert!(nav.step(&mut view, 100.0));
    assert!(nav.step(&mut view, 116.0));
    assert!(view.origin.y > y);
    let v1 = nav.velocity_pt_per_s(&view);
    // 2.5 px/ms, after 16 ms of decay and those of the first frame
    let expected = 2500.0 * (-(16.0 + FRAME_MS) / FLING_TAU_MS).exp() as f32 / view.px_per_pt();
    assert_close(v1.y, expected, 1.0);
    assert_close(v1.x, 0.0, 1e-6);
    assert!(nav.step(&mut view, 116.0 + FLING_TAU_MS));
    let v2 = nav.velocity_pt_per_s(&view);
    assert_close(v2.y / v1.y, (-1.0f32).exp(), 1e-3);
    // twice the zoom: half the points per second
    let mut zoomed = view;
    zoomed.zoom *= 2.0;
    assert_close(nav.velocity_pt_per_s(&zoomed).y, v2.y / 2.0, 1e-2);
    let visible = view.visible();
    let ahead = prefetch_rect(visible, v1);
    assert!(ahead.bottom() > visible.bottom() + visible.size.height * 0.25 + 1.0);
    assert_close(ahead.origin.y, visible.origin.y - visible.size.height * 0.25, 1e-2);
    nav.stop();
    assert_eq!(nav.velocity_pt_per_s(&view), Point::ZERO);
  }

  /// Distance of one wheel notch at `default_view`, in points.
  fn notch_pt(view: &View) -> f32 {
    NOTCH_PX / view.px_per_pt()
  }

  fn notch_down(nav: &mut Navigator, view: &mut View, now_ms: f64) {
    nav.scroll(view, 0.0, -NOTCH_PX, true, now_ms);
  }

  #[test]
  fn a_notch_glides_the_same_way_at_any_frame_rate() {
    for dt in [2.0, 4.0, 6.9, 8.0, 16.7, 33.0] {
      let (mut nav, mut view) = (default_nav(), default_view());
      notch_down(&mut nav, &mut view, 0.0);
      assert_eq!(view.origin, Point::ZERO, "moved by frames only");
      let mut now = 1000.0;
      while nav.step(&mut view, now) {
        // wherever a frame falls, it shows the same curve
        let left = 1.0 - (now - 1000.0 + FRAME_MS) / GLIDE_MS;
        assert_close(view.origin.y, notch_pt(&view) * (1.0 - left.powi(3)) as f32, 1e-2);
        now += dt;
      }
      assert_close(view.origin.y, notch_pt(&view), 1e-3);
      assert_eq!(view.origin.x, 0.0);
      let took = now - 1000.0 + FRAME_MS;
      assert!((GLIDE_MS..GLIDE_MS + dt).contains(&took), "dt={dt} took {took}");
      assert!(!nav.animating());
      assert!(!nav.step(&mut view, now + dt), "nothing moves after the end");
    }
  }

  #[test]
  fn the_first_frame_after_a_notch_moves_most() {
    let (mut nav, mut view) = (default_nav(), default_view());
    notch_down(&mut nav, &mut view, 0.0);
    let (mut last, mut steps) = (0.0, Vec::new());
    for frame in 0..15 {
      nav.step(&mut view, 500.0 + f64::from(frame) * 16.0);
      steps.push(view.origin.y - last);
      last = view.origin.y;
    }
    let share = steps[0] / notch_pt(&view);
    assert!((0.15..0.25).contains(&share), "first frame shows {share}");
    assert!(
      steps.windows(2).all(|w| w[1] < w[0]),
      "slows down all the way: {steps:?}"
    );
  }

  #[test]
  fn added_notches_keep_the_speed_and_add_up() {
    // a second notch at every point of the first glide
    for at in 1..=58 {
      let (mut nav, mut view) = (default_nav(), default_view());
      notch_down(&mut nav, &mut view, 0.0);
      let mut now = 0.0;
      for _ in 0..at {
        nav.step(&mut view, now);
        now += 4.0;
      }
      let before = nav.velocity_pt_per_s(&view).y;
      notch_down(&mut nav, &mut view, now);
      assert_close(nav.velocity_pt_per_s(&view).y, before, before.abs() * 1e-3 + 1e-3);
      let (mut y, mut speed) = (view.origin.y, before);
      let most = 3000.0 * notch_pt(&view) / GLIDE_MS as f32;
      now -= 4.0;
      loop {
        now += 1.0;
        let more = nav.step(&mut view, now);
        assert!(view.origin.y >= y - 1e-3, "never back");
        let v = nav.velocity_pt_per_s(&view).y;
        assert!(
          (v - speed).abs() < most * 0.1,
          "speed jumps from {speed} to {v} (at {at})"
        );
        (y, speed) = (view.origin.y, v);
        if !more {
          break;
        }
      }
      assert_close(view.origin.y, 2.0 * notch_pt(&view), 1e-2);
    }
  }

  #[test]
  fn a_spinning_wheel_never_stands_still() {
    let (mut nav, mut view) = (default_nav(), default_view());
    let (mut last, mut steps) = (0.0, Vec::new());
    for frame in 0..60 {
      let now = f64::from(frame) * 8.0;
      if frame % 6 == 0 && frame < 48 {
        notch_down(&mut nav, &mut view, now);
      }
      nav.step(&mut view, now);
      steps.push(view.origin.y - last);
      last = view.origin.y;
    }
    let steady = &steps[12..46];
    let (min, max) = (steady.iter()).fold((f32::MAX, 0.0f32), |(a, b), s| (a.min(*s), b.max(*s)));
    assert!(min > 0.5 * max, "{min}..{max}");
    step_to_end(&mut nav, &mut view, 480.0, 8.0);
    assert_close(view.origin.y, 8.0 * notch_pt(&view), 1e-2);
  }

  #[test]
  fn notches_before_a_frame_count_as_one() {
    let (mut nav, mut view) = (default_nav(), default_view());
    notch_down(&mut nav, &mut view, 0.0);
    notch_down(&mut nav, &mut view, 1.0);
    nav.step(&mut view, 10.0);
    let two = view.origin.y;
    let (mut nav, mut view) = (default_nav(), default_view());
    nav.scroll(&mut view, 0.0, -2.0 * NOTCH_PX, true, 0.0);
    nav.step(&mut view, 10.0);
    assert_close(two, view.origin.y, 1e-3);
  }

  #[test]
  fn turning_the_wheel_back_turns_the_page_at_once() {
    let (mut nav, mut view) = (default_nav(), default_view());
    for i in 0..5 {
      notch_down(&mut nav, &mut view, f64::from(i));
    }
    nav.step(&mut view, 16.0);
    nav.step(&mut view, 32.0);
    let turned = view.origin.y;
    nav.scroll(&mut view, 0.0, NOTCH_PX, true, 40.0);
    nav.step(&mut view, 48.0);
    assert!(
      view.origin.y < turned - 0.15 * notch_pt(&view),
      "{} from {turned}",
      view.origin.y
    );
    step_to_end(&mut nav, &mut view, 64.0, 16.0);
    assert_close(view.origin.y, turned - notch_pt(&view), 1e-2);
  }

  #[test]
  fn a_glide_eases_into_the_bounds() {
    let (mut nav, mut view) = (default_nav(), default_view());
    nav.scroll(&mut view, 0.0, NOTCH_PX * 10.0, true, 0.0);
    assert!(nav.step(&mut view, 0.0));
    assert!(view.origin.y > -SCROLL_MARGIN_PT, "{}", view.origin.y);
    step_to_end(&mut nav, &mut view, 16.0, 16.0);
    assert_close(view.origin.y, -SCROLL_MARGIN_PT, 1e-4);
    nav.scroll(&mut view, 0.0, NOTCH_PX, true, 600.0);
    assert!(!nav.animating(), "nothing to draw at the bound");
  }

  #[test]
  fn sideways_and_down_glide_side_by_side() {
    let (mut nav, mut view) = (default_nav(), default_view());
    notch_down(&mut nav, &mut view, 0.0);
    nav.step(&mut view, 0.0);
    nav.scroll(&mut view, -NOTCH_PX, 0.0, true, 10.0);
    step_to_end(&mut nav, &mut view, 16.0, 16.0);
    assert_point_close(view.origin, Point::new(notch_pt(&view), notch_pt(&view)), 1e-2);
  }

  #[test]
  fn precise_scrolling_is_not_eased() {
    let (mut nav, mut view) = (default_nav(), default_view());
    nav.scroll(&mut view, 0.0, -30.0, false, 0.0);
    assert_close(view.origin.y, 30.0 / view.px_per_pt(), 1e-4);
    assert!(!nav.animating());
    // a step of a touchpad's stream that happens to have the size of a notch
    nav.scroll(&mut view, 0.0, -NOTCH_PX, true, 16.0);
    assert_close(view.origin.y, 150.0 / view.px_per_pt(), 1e-4);
    assert!(!nav.animating());
    // the wheel, later
    notch_down(&mut nav, &mut view, 16.0 + PRECISE_STREAM_MS + 1.0);
    assert!(nav.animating());
  }

  #[test]
  fn precise_scrolling_stops_a_glide_where_it_is() {
    for (dx, dy) in [(0.0, -30.0), (0.0, 30.0), (-30.0, 0.0)] {
      let (mut nav, mut view) = (default_nav(), default_view());
      view.origin = Point::new(200.0, 200.0);
      notch_down(&mut nav, &mut view, 0.0);
      nav.step(&mut view, 0.0);
      let (at, k) = (view.origin, view.px_per_pt());
      nav.scroll(&mut view, dx, dy, false, 8.0);
      // what was left of the glide is dropped
      assert_point_close(view.origin, Point::new(at.x - dx / k, at.y - dy / k), 1e-3);
      assert!(!nav.animating());
      let there = view.origin;
      assert!(!nav.step(&mut view, 16.0));
      assert_eq!(view.origin, there);
    }
  }

  #[test]
  fn a_stall_does_not_use_up_a_notch() {
    for stall in [100.0, 300.0] {
      let (mut nav, mut view) = (default_nav(), default_view());
      notch_down(&mut nav, &mut view, 0.0);
      nav.step(&mut view, 0.0);
      nav.step(&mut view, 16.0);
      let y = view.origin.y;
      notch_down(&mut nav, &mut view, 16.0 + stall);
      nav.step(&mut view, 20.0 + stall);
      let share = (view.origin.y - y) / (2.0 * notch_pt(&view) - y);
      assert!((0.05..0.4).contains(&share), "{share} at once after {stall} ms");
      step_to_end(&mut nav, &mut view, 36.0 + stall, 16.0);
      assert_close(view.origin.y, 2.0 * notch_pt(&view), 1e-2);
    }
  }

  #[test]
  fn time_never_runs_backwards() {
    let glide: fn(&mut Navigator, &mut View) = |n, v| notch_down(n, v, 0.0);
    let zoom: fn(&mut Navigator, &mut View) = |n, v| n.wheel_zoom(v, 1.0, Point::new(300.0, 200.0), 0.0);
    let pinch: fn(&mut Navigator, &mut View) = |n, v| n.pinch_zoom(v, 1.2, Point::new(300.0, 200.0), 0.0);
    let fling: fn(&mut Navigator, &mut View) = |n, v| {
      for i in 0..=12 {
        n.touch_pan(v, 0.0, -16.0, f64::from(i * 8));
      }
      n.release(96.0);
    };
    for (name, start) in [("glide", glide), ("zoom", zoom), ("pinch", pinch), ("fling", fling)] {
      let (mut nav, mut view) = (default_nav(), default_view());
      start(&mut nav, &mut view);
      nav.step(&mut view, 16.0);
      nav.step(&mut view, 48.0);
      let at = (view.origin, view.zoom);
      let (mut even, mut same) = (nav.clone(), view);
      assert!(nav.step(&mut view, 40.0), "{name}");
      assert_eq!((view.origin, view.zoom), at, "{name} stays");
      nav.step(&mut view, 56.0);
      even.step(&mut same, 56.0);
      assert_ne!((view.origin, view.zoom), at, "{name} goes on");
      assert_eq!((view.origin, view.zoom), (same.origin, same.zoom), "{name}");
    }
  }

  #[test]
  fn the_first_frame_moves_no_further_than_the_next_ones_allow() {
    for hz in [60.0, 120.0, 240.0] {
      let dt = 1000.0 / hz;
      // learned from a prior animation on hosts without compositor period reporting
      let (mut nav, mut view) = (default_nav(), default_view());
      notch_down(&mut nav, &mut view, 0.0);
      let mut now = 0.0;
      while nav.step(&mut view, now) {
        now += dt;
      }
      now += 100.0;
      let start_y = view.origin.y;
      notch_down(&mut nav, &mut view, now);
      nav.step(&mut view, now);
      let first = view.origin.y - start_y;
      nav.step(&mut view, now + dt);
      let second = view.origin.y - start_y - first;
      assert!(
        (1.0..1.3).contains(&(first / second)),
        "{hz} Hz learned: {first}, then {second}"
      );

      // seeded directly from compositor refresh period on the very first glide
      let (mut seeded, mut sview) = (default_nav(), default_view());
      seeded.set_frame_ms(dt);
      notch_down(&mut seeded, &mut sview, 0.0);
      seeded.step(&mut sview, 0.0);
      let first = sview.origin.y;
      seeded.step(&mut sview, dt);
      let second = sview.origin.y - first;
      assert!(
        (1.0..1.3).contains(&(first / second)),
        "{hz} Hz seeded: {first}, then {second}"
      );
    }
  }

  #[test]
  fn a_view_without_a_scale_does_not_glide() {
    let (mut nav, mut view) = (default_nav(), default_view());
    view.scale = 0.0;
    notch_down(&mut nav, &mut view, 0.0);
    assert!(!nav.animating());
    assert_eq!(view.origin, Point::ZERO);
  }

  #[test]
  fn other_input_stops_a_glide() {
    let at = Point::new(300.0, 200.0);
    type Input = fn(&mut Navigator, &mut View, Point);
    let inputs: [(&str, Input); 6] = [
      ("contact", |n, _, _| n.stop()),
      ("key", |n, _, _| n.stop_scroll()),
      ("drag", |n, v, _| n.pan(v, 0.0, 0.0)),
      ("finger", |n, v, _| n.touch_pan(v, 0.0, 0.0, 20.0)),
      ("pinch", |n, v, at| n.zoom_by(v, 1.0, at)),
      ("reduced motion", |n, _, _| n.set_reduced_motion(true)),
    ];
    for (name, input) in inputs {
      let (mut nav, mut view) = (default_nav(), default_view());
      notch_down(&mut nav, &mut view, 0.0);
      nav.step(&mut view, 16.0);
      let y = view.origin.y;
      input(&mut nav, &mut view, at);
      assert!(!nav.animating(), "{name}");
      assert!(!nav.step(&mut view, 32.0));
      assert_eq!(view.origin.y, y, "{name}");
      assert_eq!(nav.velocity_pt_per_s(&view), Point::ZERO, "{name}");
    }
    let (mut nav, mut view) = (default_nav(), default_view());
    notch_down(&mut nav, &mut view, 0.0);
    nav.step(&mut view, 16.0);
    let fixed = view.to_page(at);
    nav.wheel_zoom(&mut view, 1.0, at, 20.0);
    step_to_end(&mut nav, &mut view, 32.0, 16.0);
    assert_point_close(view.to_page(at), fixed, 1e-3);
  }

  #[test]
  fn reduced_motion_scrolls_at_once() {
    let (mut nav, mut view) = (default_nav(), default_view());
    nav.set_reduced_motion(true);
    notch_down(&mut nav, &mut view, 0.0);
    assert_close(view.origin.y, notch_pt(&view), 1e-4);
    assert!(!nav.animating());
  }

  #[test]
  fn a_glide_tells_its_speed() {
    let (mut nav, mut view) = (default_nav(), default_view());
    notch_down(&mut nav, &mut view, 0.0);
    nav.step(&mut view, 0.0);
    let (y, v) = (view.origin.y, nav.velocity_pt_per_s(&view));
    nav.step(&mut view, 1.0);
    assert_close(v.y, (view.origin.y - y) * 1000.0, v.y * 0.02);
    assert_eq!(v.x, 0.0);
  }

  #[test]
  fn a_fling_goes_on_with_its_first_frame() {
    let (mut nav, mut view) = (default_nav(), default_view());
    for i in 0..=12 {
      nav.touch_pan(&mut view, 0.0, -16.0, f64::from(i * 8));
    }
    nav.release(96.0);
    let y = view.origin.y;
    nav.step(&mut view, 5000.0);
    // 2 px/ms: the page does not stop for a frame when the finger lifts
    let moved = (view.origin.y - y) * view.px_per_pt();
    assert!((28.0..=32.0).contains(&moved), "{moved} px");
  }

  #[test]
  fn uneven_frame_starts_give_even_motion() {
    // starts from just before to 6 ms after the refresh they were asked for, one refresh missed
    let period = 1000.0 / 60.0;
    let starts = [
      (0, 0.5),
      (1, -0.1),
      (2, 0.1),
      (3, 6.0),
      (4, 0.0),
      (5, -2.0),
      (7, 0.7),
      (8, 5.0),
    ];
    // the refresh last reported may be a few back, or the coming one
    for reported in [-3.0, 0.0, 1.0] {
      let mut clock = FrameClock::default();
      for (refresh, late) in starts {
        let now = 700.0 + f64::from(refresh) * period + late;
        let shown = clock.shown_ms(now, Some((late - reported * period, period)));
        let want = 700.0 + f64::from(refresh + 1) * period;
        assert!((shown - want).abs() < 1e-6, "{shown}, want {want}");
      }
    }
    for unknown in [None, Some((1.0, 0.0)), Some((1.0, f64::NAN)), Some((f64::NAN, period))] {
      assert_eq!(FrameClock::default().shown_ms(5.0, unknown), 5.0);
    }
  }

  #[test]
  fn idle_steps_do_not_shrink_the_first_glide_frame() {
    let (mut nav, mut view) = (default_nav(), default_view());
    let (mut baseline, mut base_view) = (default_nav(), default_view());
    for i in 1..=40 {
      assert!(!nav.step(&mut view, f64::from(i) * 3.0));
    }
    notch_down(&mut nav, &mut view, 200.0);
    notch_down(&mut baseline, &mut base_view, 200.0);
    nav.step(&mut view, 200.0);
    baseline.step(&mut base_view, 200.0);
    assert_close(view.origin.y, base_view.origin.y, 1e-4);
  }

  #[test]
  fn every_frame_is_shown_later_than_the_one_before() {
    let period = 1000.0 / 60.0;
    // a transient None at 60 Hz must not stall a frame and double the next one
    let mut clock60 = FrameClock::default();
    let s0 = clock60.shown_ms(0.0, Some((0.0, period)));
    let s1 = clock60.shown_ms(period + 0.5, None);
    let s2 = clock60.shown_ms(2.0 * period + 0.1, Some((0.1, period)));
    assert!((12.0..=22.0).contains(&(s1 - s0)), "60 Hz gap: {} -> {}", s0, s1);
    assert!((12.0..=22.0).contains(&(s2 - s1)), "60 Hz recovery: {} -> {}", s1, s2);
    // a second display at 144 Hz; the timing is unknown now and then
    let mut clock = FrameClock::default();
    let mut last = 0.0;
    for frame in 1..200 {
      let now = f64::from(frame) * 1000.0 / 144.0;
      let shown = clock.shown_ms(now, (frame % 7 != 0).then_some((now, period)));
      assert!(shown > last + 1.0, "frame {frame}: {last} to {shown}");
      assert!((-1e-6..=1.5 * period).contains(&(shown - now)), "{shown} at {now}");
      last = shown;
    }
    // the clock itself steps back
    assert!(clock.shown_ms(3.0, None) >= last);
  }

  #[test]
  fn browser_notches() {
    // delta in CSS pixels, wheelDelta: Chrome on Windows and Linux, Firefox, two at once
    for (px, ticks) in [(100.0, -120.0), (-120.0, 120.0), (57.0, -120.0), (200.0, -240.0)] {
      assert!(pixel_notch(px, ticks), "{px} {ticks}");
    }
    // touchpads (1 or 3 per pixel), a wheel finer than notches, no wheelDelta (an older main.js, no browser value)
    for (px, ticks) in [
      (64.0, -64.0),
      (53.0, -159.0),
      (50.0, -60.0),
      (4.0, -12.0),
      (40.0, -120.0),
      (100.0, 0.0),
    ] {
      assert!(!pixel_notch(px, ticks), "{px} {ticks}");
    }
    assert!(!pixel_notch(100.0, f32::NAN));
  }

  #[test]
  fn browser_notches_in_lines() {
    for (lines, ticks) in [(3.0, -120.0), (-1.0, 120.0), (3.0, 0.0), (3.0, f32::NAN)] {
      assert!(line_notch(lines, ticks), "{lines} {ticks}");
    }
    // a third of a notch of a high-resolution wheel
    for (lines, ticks) in [(1.0, -40.0), (0.5, 0.0), (0.0, 0.0)] {
      assert!(!line_notch(lines, ticks), "{lines} {ticks}");
    }
  }

  #[test]
  fn notches_follow_the_system_wheel_setting() {
    for (delta, per_notch) in [(3.0, 3.0), (-5.0, 5.0), (1.0, 1.0), (-2.0, 1.0)] {
      assert!(notches_of(delta, per_notch), "{delta} at {per_notch}");
    }
    for (delta, per_notch) in [(3.0, 5.0), (0.25, 1.0), (0.0, 3.0), (3.0, 0.0)] {
      assert!(!notches_of(delta, per_notch), "{delta} at {per_notch}");
    }
  }
}
