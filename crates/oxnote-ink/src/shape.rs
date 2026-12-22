//! Fits a clean shape to a stroke that ended with the pen held still (M18-1): [`fit`] turns raw samples into a
//! [`Shape`], [`Shape::points`] turns that into stroke points. Pure and deterministic; when to call it, preview and
//! undo are the editor's job.
//!
//! The simplest fit within tolerance wins: line, circle or ellipse, circular arc, then the stroke is cut at its corners
//! and every part becomes a line, an arc or one cubic. Rectangles and polygons are nothing special: corners plus the
//! angle rules make them. Lines turn to the page axes and diagonals first, then the rest turn parallel or
//! perpendicular to a line that was drawn that way, compared as drawn, so the first rule cannot split a pair.
//!
//! What a plain shape and a letter share (c, l, o, s, v) cannot be told apart here; the hold is the user's word for it.
//!
//! # Guesses to tune on the real pen
//!
//! Every constant of the first block below is a guess checked against synthetic strokes only. Lengths in px are screen
//! pixels as passed to [`fit`], "size" is the diagonal of the stroke's bounding box.

use oxnote_core::ink::quant::COORD_MAX;
use oxnote_core::{InkPoint, StrokePoints};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};

use crate::curve::CURVE_TOLERANCE_PT;

/// Samples at the end within this many px of their mean are the hold: 1.5 times the proposed 3 px trigger radius,
/// since the mean itself is off by up to half of it.
const HOLD_RADIUS_PX: f64 = 4.5;
/// Fewer samples at rest are not a hold. The mean of this many last samples is where the shape ends.
const HOLD_SAMPLES: usize = 8;
/// Smaller strokes stay as drawn: at that size a shape looks like a letter.
const MIN_SIZE_PX: f64 = 30.;
/// Largest distance of a sample from the fitted shape, whichever is larger: hand tremor in px, or part of the size.
const TOLERANCE_PX: f64 = 2.;
const TOLERANCE_OF_SIZE: f64 = 0.03;
/// A line may also bow or sway by this part of its own length.
const LINE_TOLERANCE_OF_LENGTH: f64 = 0.04;
/// Round strokes with at least this many corners are polygons, however well a circle fits.
const POLYGON_CORNERS: usize = 3;
/// Ends closer than this part of the size are meant to meet.
const CLOSING_GAP_OF_SIZE: f64 = 0.08;
/// No part of a cornered shape is shorter than this many tolerances: shorter ones fit anything.
const MIN_PART_OF_TOLERANCE: f64 = 4.;
/// A round stroke this close to a full turn, short of it or past it, is a full circle or ellipse.
const FULL_TURN_SLACK_DEG: f64 = 40.;
/// The direction before and after a possible corner is taken over this part of the size, at least so many px.
const CORNER_WINDOW_OF_SIZE: f64 = 0.08;
const CORNER_WINDOW_PX: f64 = 4.;
/// Turning by this much within the two windows is a corner; less is enough where the pen slowed down.
const CORNER_DEG: f64 = 48.;
const SLOW_CORNER_DEG: f64 = 35.;
/// Slowed down: this many times the stroke's average time per length.
const SLOWDOWN: f64 = 2.;
/// Turning back more sharply than this is handwriting or shading (stems of h, n, r).
const HAIRPIN_DEG: f64 = 155.;
/// Two such turns in opposite directions in a row are a zigzag, not a polyline.
const ZIGZAG_DEG: f64 = 100.;
/// More parts, or more path for the size, are writing or scribbling.
const MAX_PARTS: usize = 10;
const MAX_LENGTH_OF_SIZE: f64 = 4.;
/// An open stroke with curved parts has at most this many parts: beyond that it reads as a letter (g, 2, y).
const MAX_OPEN_CURVED_PARTS: usize = 3;
/// A cubic replaces a part at most this many times as long as its chord: an S or a wave, not a loop.
const MAX_CURVE_OF_CHORD: f64 = 2.;
/// Lines this close to a page axis, a page diagonal, or parallel or perpendicular to another line snap to it.
const SNAP_DEG: f64 = 6.;
/// No corner moves further than this part of the size by snapping. Turning a line by [`SNAP_DEG`] about its middle
/// moves its ends by 5.3 % of its length; the rest is for intersecting two turned lines. A sharp corner can need more:
/// then its lines keep their drawn direction.
const MAX_MOVE_OF_SIZE: f64 = 0.08;

// Limits, not tuning: bounded work, and how closely the drawn polyline follows the fitted curves.
const MAX_SAMPLES: usize = 1 << 16;
const MAX_STEPS: f64 = 8192.;
const FLATNESS_PX: f64 = 0.25;
const CUBIC_ROUNDS: usize = 6;

/// A position or direction in page points, y down.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
  pub x: f64,
  pub y: f64,
}

const fn vec2(x: f64, y: f64) -> Vec2 {
  Vec2 { x, y }
}

impl std::ops::Add for Vec2 {
  type Output = Self;
  fn add(self, other: Self) -> Self {
    vec2(self.x + other.x, self.y + other.y)
  }
}

impl std::ops::Sub for Vec2 {
  type Output = Self;
  fn sub(self, other: Self) -> Self {
    vec2(self.x - other.x, self.y - other.y)
  }
}

impl std::ops::Mul<f64> for Vec2 {
  type Output = Self;
  fn mul(self, factor: f64) -> Self {
    vec2(self.x * factor, self.y * factor)
  }
}

impl Vec2 {
  /// Turned by a quarter from +x to +y.
  fn normal(self) -> Self {
    vec2(-self.y, self.x)
  }

  fn dot(self, other: Self) -> f64 {
    self.x * other.x + self.y * other.y
  }

  fn cross(self, other: Self) -> f64 {
    self.normal().dot(other)
  }

  fn len(self) -> f64 {
    self.x.hypot(self.y)
  }

  fn angle(self) -> f64 {
    self.y.atan2(self.x)
  }

  /// Turned and scaled the way `by` is turned and scaled from +x.
  fn turned(self, by: Self) -> Self {
    by * self.x + by.normal() * self.y
  }
}

fn unit(angle: f64) -> Vec2 {
  vec2(angle.cos(), angle.sin())
}

fn position(p: &InkPoint) -> Vec2 {
  vec2(p.x as f64, p.y as f64)
}

fn ink(p: Vec2) -> InkPoint {
  InkPoint::new(p.x as f32, p.y as f32)
}

/// A clean replacement for a stroke.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
  /// Constant width of the new stroke: the median drawn width of the raw one.
  pub width: f32,
  /// The last segment ends exactly where the first one starts.
  pub closed: bool,
  /// Never empty; each segment starts exactly where the one before it ends.
  pub segments: Vec<Segment>,
  flatness: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
  pub start: Vec2,
  pub end: Vec2,
  pub kind: SegmentKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SegmentKind {
  Line,
  /// Part of a circle or ellipse: `center + u cos(a) + v sin(a)` for `a` from 0 to `sweep` (radians, signed).
  Arc {
    center: Vec2,
    u: Vec2,
    v: Vec2,
    sweep: f64,
  },
  /// Cubic Bezier with these inner control points.
  Cubic {
    control1: Vec2,
    control2: Vec2,
  },
}

impl Segment {
  fn line(start: Vec2, end: Vec2) -> Self {
    Self {
      start,
      end,
      kind: SegmentKind::Line,
    }
  }

  /// Position at `t` in 0..=1.
  pub fn at(&self, t: f64) -> Vec2 {
    let s = 1. - t;
    match self.kind {
      SegmentKind::Line => self.start * s + self.end * t,
      SegmentKind::Arc { center, u, v, sweep } => center + u * (sweep * t).cos() + v * (sweep * t).sin(),
      SegmentKind::Cubic { control1, control2 } => {
        self.start * (s * s * s) + control1 * (3. * s * s * t) + control2 * (3. * s * t * t) + self.end * (t * t * t)
      }
    }
  }

  /// How many chords stay within `flatness`: a chord over a step h is off by at most h² max|second derivative| / 8.
  fn steps(&self, flatness: f64) -> usize {
    let second = match self.kind {
      SegmentKind::Line => 0.,
      SegmentKind::Arc { u, v, sweep, .. } => u.len().hypot(v.len()) * sweep * sweep,
      SegmentKind::Cubic { control1, control2 } => {
        let bend = |a: Vec2, b: Vec2, c: Vec2| (a - b * 2. + c).len();
        6. * bend(self.start, control1, control2).max(bend(control1, control2, self.end))
      }
    };
    (second / (8. * flatness)).sqrt().ceil().clamp(1., MAX_STEPS) as usize
  }

  /// The same segment between new ends: moved, turned and scaled as a whole, so an arc stays an arc.
  fn between(self, start: Vec2, end: Vec2) -> Self {
    if (start, end) == (self.start, self.end) {
      return self;
    }
    let (old, new) = (self.end - self.start, end - start);
    let by = vec2(old.dot(new), old.cross(new)) * (1. / old.dot(old));
    let place = |p: Vec2| start + (p - self.start).turned(by);
    let kind = match self.kind {
      SegmentKind::Line => SegmentKind::Line,
      SegmentKind::Arc { center, u, v, sweep } => SegmentKind::Arc {
        center: place(center),
        u: u.turned(by),
        v: v.turned(by),
        sweep,
      },
      SegmentKind::Cubic { control1, control2 } => SegmentKind::Cubic {
        control1: place(control1),
        control2: place(control2),
      },
    };
    Self { start, end, kind }
  }
}

impl Shape {
  /// The points of the new stroke, to be stored with [`Shape::width`] and `fit_to_curve: false`: the curve fit would
  /// round the corners, so curves are flattened here instead, within 0.25 px at the zoom of the fit and never coarser
  /// than the renderer flattens fitted ink. The points carry no pressure, so the width is constant.
  pub fn points(&self) -> StrokePoints {
    let mut points = StrokePoints::new();
    for segment in &self.segments {
      points.push(ink(segment.start));
      let steps = segment.steps(self.flatness);
      points.extend((1..steps).map(|i| ink(segment.at(i as f64 / steps as f64))));
    }
    if let Some(last) = self.segments.last() {
      points.push(ink(last.end));
    }
    points
  }
}

/// The clean shape meant by `raw`, or `None` when nothing fits with confidence. `raw` are the committed samples of one
/// stroke in page points including the hold at the end (its samples count for nothing but the end position; a device
/// that reports none at rest is fine), `width` its nominal width and `points_per_pixel` the size of a screen pixel in
/// page points at the current zoom.
pub fn fit(raw: &[InkPoint], width: f32, points_per_pixel: f32) -> Option<Shape> {
  let pixel = points_per_pixel as f64;
  let positive = |v: f32| v.is_finite() && v > 0.;
  let usable = |p: &InkPoint| p.x.abs() <= COORD_MAX && p.y.abs() <= COORD_MAX && positive(p.factor());
  if raw.len() > MAX_SAMPLES || !positive(points_per_pixel) || !positive(width) || !raw.iter().all(usable) {
    return None;
  }
  let (raw, end) = without_hold(raw, HOLD_RADIUS_PX * pixel)?;
  let width = width * median_factor(raw)?;
  let path = Path::new(raw, end, pixel);
  let size = path.size();
  if size < MIN_SIZE_PX * pixel || path.length() > MAX_LENGTH_OF_SIZE * size || !positive(width) {
    return None;
  }
  let (mut segments, joins, closed) = segments(path, size, pixel)?;
  snap(&mut segments, &joins, closed, MAX_MOVE_OF_SIZE * size);
  Some(Shape {
    width,
    closed,
    segments,
    flatness: (FLATNESS_PX * pixel).min(CURVE_TOLERANCE_PT as f64),
  })
}

/// The samples before the hold and the position the pen rests at.
fn without_hold(raw: &[InkPoint], radius: f64) -> Option<(&[InkPoint], Vec2)> {
  let last = position(raw.last()?);
  if raw.len() <= HOLD_SAMPLES {
    return Some((raw, last));
  }
  let mut sum = raw[raw.len() - HOLD_SAMPLES..]
    .iter()
    .fold(vec2(0., 0.), |sum, p| sum + position(p));
  let rest = sum * (1. / HOLD_SAMPLES as f64);
  let mut held = 0;
  for p in raw.iter().rev() {
    // Follow a slow drift of the resting hand.
    if held >= HOLD_SAMPLES {
      sum = sum + position(p);
    }
    let mean = sum * (1. / (held + 1).max(HOLD_SAMPLES) as f64);
    if (position(p) - mean).len() > radius {
      break;
    }
    held += 1;
  }
  Some(if held < HOLD_SAMPLES {
    (raw, last)
  } else {
    (&raw[..raw.len() - held], rest)
  })
}

fn median_factor(raw: &[InkPoint]) -> Option<f32> {
  let mut factors: Vec<_> = raw.iter().map(InkPoint::factor).collect();
  factors.sort_unstable_by(f32::total_cmp);
  let upper = *factors.get(factors.len() / 2)?;
  Some((upper + factors[(factors.len() - 1) / 2]) * 0.5)
}

/// The drawn line without samples closer than a pixel to the one before.
struct Path {
  points: Vec<Vec2>,
  times: Vec<Option<u32>>,
  /// Path length up to each point.
  along: Vec<f64>,
}

impl Path {
  fn new(raw: &[InkPoint], end: Vec2, pixel: f64) -> Self {
    let mut path = Self {
      points: Vec::with_capacity(raw.len() + 1),
      times: Vec::with_capacity(raw.len() + 1),
      along: Vec::new(),
    };
    for p in raw {
      if path
        .points
        .last()
        .is_none_or(|&last| (position(p) - last).len() >= pixel)
      {
        path.points.push(position(p));
        path.times.push(p.t_ms);
      }
    }
    if path.points.last() != Some(&end) {
      path.points.push(end);
      path.times.push(raw.last().and_then(|p| p.t_ms));
    }
    path.along = distances(&path.points);
    path
  }

  fn length(&self) -> f64 {
    self.along[self.along.len() - 1]
  }

  fn size(&self) -> f64 {
    extent(&self.points, vec2(1., 0.))
      .1
      .hypot(extent(&self.points, vec2(0., 1.)).1)
  }

  /// Joins the ends, cutting off what runs past the join by up to about `gap`.
  fn close(&mut self, gap: f64) {
    let nearest = |to: Vec2, range: std::ops::Range<usize>| {
      let distance = |&i: &usize| (self.points[i] - to).len();
      range.min_by(|a, b| distance(a).total_cmp(&distance(b)))
    };
    let n = self.points.len();
    let tail = self.along.partition_point(|&d| d < self.length() - 2. * gap).min(n - 1);
    let last = nearest(self.points[0], tail..n).unwrap_or(n - 1);
    let head = self.along.partition_point(|&d| d <= 2. * gap).min(tail);
    let first = nearest(self.points[last], 0..head).unwrap_or(0);
    let middle = (self.points[first] + self.points[last]) * 0.5;
    self.points[first] = middle;
    self.points[last] = middle;
    self.points = self.points[first..=last].to_vec();
    self.times = self.times[first..=last].to_vec();
    self.along = distances(&self.points);
  }

  /// Indices of the corners in order, never the last point, for an open path not the first one either.
  /// `None` when there is a hairpin or too many corners for a shape.
  fn corners(&self, closed: bool, window: f64) -> Option<Vec<usize>> {
    let (points, along, length) = (&self.points, &self.along, self.length());
    let last = points.len() - 1;
    let elapsed = |a: usize, b: usize| Some(self.times[b]?.checked_sub(self.times[a]?)? as f64);
    let average = elapsed(0, last).unwrap_or(0.) / length;
    let mut turns = Vec::new();
    for i in 0..last {
      if !closed && (along[i] < window || length - along[i] < window) {
        continue;
      }
      let before = (along[i] - window).rem_euclid(length);
      let after = (along[i] + window).rem_euclid(length);
      let a = along.partition_point(|&d| d <= before).saturating_sub(1);
      let b = along.partition_point(|&d| d < after).min(last);
      let (u, v) = (points[i] - points[a], points[b] - points[i]);
      let turn = u.cross(v).atan2(u.dot(v)).abs().to_degrees();
      let slow = a < b && elapsed(a, b).is_some_and(|t| t > SLOWDOWN * average * (along[b] - along[a]));
      if turn >= if slow { SLOW_CORNER_DEG } else { CORNER_DEG } {
        turns.push((turn, i));
      }
    }
    // Sharpest first; the turns next to a corner belong to it.
    turns.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    if turns.first().is_some_and(|&(turn, _)| turn > HAIRPIN_DEG) {
      return None;
    }
    let mut corners: Vec<usize> = Vec::new();
    for (_, i) in turns {
      let apart = |&j: &usize| {
        let gap = (along[i] - along[j]).abs();
        gap > window && (!closed || length - gap > window)
      };
      if corners.iter().all(apart) {
        corners.push(i);
        if corners.len() > MAX_PARTS {
          return None;
        }
      }
    }
    corners.sort_unstable();
    Some(corners)
  }
}

fn distances(points: &[Vec2]) -> Vec<f64> {
  let mut total = 0.;
  let mut distances = Vec::with_capacity(points.len());
  distances.push(0.);
  for w in points.windows(2) {
    total += (w[1] - w[0]).len();
    distances.push(total);
  }
  distances
}

/// Middle and length of the points' projection onto `axis`.
fn extent(points: &[Vec2], axis: Vec2) -> (f64, f64) {
  let (low, high) = points
    .iter()
    .map(|p| p.dot(axis))
    .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), d| {
      (low.min(d), high.max(d))
    });
  ((low + high) * 0.5, high - low)
}

/// The simplest segments within tolerance, the drawn position of every join including both ends, and whether they
/// close. Lines between corners do not reach the joins yet, [`snap`] makes them meet.
fn segments(mut path: Path, size: f64, pixel: f64) -> Option<(Vec<Segment>, Vec<Vec2>, bool)> {
  let tolerance = (TOLERANCE_PX * pixel).max(TOLERANCE_OF_SIZE * size);
  let points = &path.points;
  let whole = |segment: Segment, closed| (vec![segment], vec![segment.start, segment.end], closed);
  if let Some(line) = line(points, points[0], points[points.len() - 1], tolerance) {
    return Some(whole(line, false));
  }
  let window = (CORNER_WINDOW_OF_SIZE * size).max(CORNER_WINDOW_PX * pixel);
  let round = path.corners(false, window)?.len() < POLYGON_CORNERS;
  if let Some(oval) = oval(points, tolerance).filter(|_| round) {
    return Some(whole(oval, true));
  }
  if let Some(arc) = arc(points, tolerance) {
    return Some(whole(arc, false));
  }
  let gap = CLOSING_GAP_OF_SIZE * size;
  let closed = (points[0] - points[points.len() - 1]).len() <= gap;
  if closed {
    path.close(gap);
  }
  let mut cuts = path.corners(closed, window)?;
  let mut points = path.points;
  let last = points.len() - 1;
  if closed {
    // Start at a corner: where the pen started need not be one.
    let first = *cuts.first()?;
    points.pop();
    points.rotate_left(first);
    points.push(points[0]);
    for cut in &mut cuts {
      *cut -= first;
    }
  } else {
    cuts.insert(0, 0);
  }
  cuts.push(last);
  if cuts
    .windows(2)
    .any(|w| distances(&points[w[0]..=w[1]]).pop() < Some(MIN_PART_OF_TOLERANCE * tolerance))
  {
    return None;
  }
  let parts = cuts
    .windows(2)
    .map(|w| {
      let part = &points[w[0]..=w[1]];
      side(part, window, tolerance)
        .or_else(|| arc(part, tolerance))
        .or_else(|| cubic(part, tolerance))
    })
    .collect::<Option<Vec<_>>>()?;
  let joins = cuts.iter().map(|&cut| points[cut]).collect();
  is_shape(&parts, closed).then_some((parts, joins, closed))
}

/// The line from `start` to `end`, if the points follow it without going back.
fn line(points: &[Vec2], start: Vec2, end: Vec2, tolerance: f64) -> Option<Segment> {
  let length = (end - start).len();
  // NaN: a side whose points all coincide has no direction.
  if length.is_nan() || length <= 2. * tolerance {
    return None;
  }
  let tolerance = tolerance.max(LINE_TOLERANCE_OF_LENGTH * length);
  let along = (end - start) * (1. / length);
  let mut furthest: f64 = 0.;
  for &p in points {
    let x = (p - start).dot(along);
    if (p - start).cross(along).abs() > tolerance || x < furthest - tolerance || x > length + tolerance {
      return None;
    }
    furthest = furthest.max(x);
  }
  Some(Segment::line(start, end))
}

/// A line between two corners. It follows the points between the corners' windows: corners are drawn round and say
/// little about the side, and [`snap`] moves the ends to where the sides meet anyway.
fn side(points: &[Vec2], window: f64, tolerance: f64) -> Option<Segment> {
  let along = distances(points);
  let length = along[along.len() - 1];
  let trim = window.min(length * 0.25);
  let from = along.partition_point(|&d| d < trim);
  let to = along.partition_point(|&d| d <= length - trim);
  let inner = points.get(from..to).filter(|inner| inner.len() > 1).unwrap_or(points);
  let (middle, axis) = principal_axis(inner);
  let [start, end] = [points[0], points[points.len() - 1]].map(|p| foot(p, middle, axis));
  line(inner, start, end, tolerance)?;
  line(points, start, end, 2. * tolerance)
}

/// Points with the length of path each one stands for, so that slow parts do not count more.
fn weighted(points: &[Vec2]) -> impl Iterator<Item = (f64, Vec2)> + Clone + '_ {
  let last = points.len() - 1;
  points.iter().enumerate().map(move |(i, &p)| {
    let (before, after) = (points[i.saturating_sub(1)], points[(i + 1).min(last)]);
    ((p - before).len() + (after - p).len(), p)
  })
}

/// Mean and direction of largest extent.
fn principal_axis(points: &[Vec2]) -> (Vec2, Vec2) {
  let zero = vec2(0., 0.);
  let (sum, total) = weighted(points).fold((zero, 0.), |(sum, total), (w, p)| (sum + p * w, total + w));
  let mean = sum * (1. / total);
  let moment = weighted(points).fold(zero, |sum, (w, p)| {
    let p = p - mean;
    sum + vec2(p.x * p.x - p.y * p.y, 2. * p.x * p.y) * w
  });
  (mean, unit(moment.angle() * 0.5))
}

/// The circular arc through both ends. Its centre is on their bisector, which leaves one unknown to least squares.
fn arc(points: &[Vec2], tolerance: f64) -> Option<Segment> {
  let (start, end) = (points[0], points[points.len() - 1]);
  let length = (end - start).len();
  if length <= 2. * tolerance {
    return None;
  }
  let along = (end - start) * (1. / length);
  let (mut numerator, mut denominator) = (0., 0.);
  for &p in points {
    let (x, y) = ((p - start).dot(along), (p - start).dot(along.normal()));
    numerator += y * (x * (x - length) + y * y);
    denominator += 2. * y * y;
  }
  if denominator == 0. {
    return None;
  }
  let center = (start + end) * 0.5 + along.normal() * (numerator / denominator);
  let u = start - center;
  let (_, sweep) = sweep(points, center, u, u.normal(), tolerance)?;
  // The other way round the circle the points would not have fit, so only the end's jitter is left to remove.
  let to_end = u.cross(end - center).atan2(u.dot(end - center));
  let sweep = to_end + ((sweep - to_end) / TAU).round() * TAU;
  (sweep.abs() < TAU).then_some(Segment {
    start,
    end,
    kind: SegmentKind::Arc {
      center,
      u,
      v: u.normal(),
      sweep,
    },
  })
}

/// A full circle, else a full ellipse, for points that go round about once. The ends need not meet.
fn oval(points: &[Vec2], tolerance: f64) -> Option<Segment> {
  let (mean, axis) = principal_axis(points);
  let full = |center: Vec2, u: Vec2, v: Vec2| {
    if u.len().min(v.len()) < 2. * tolerance {
      return None;
    }
    let (first, sweep) = sweep(points, center, u, v, tolerance)?;
    if (sweep.abs() - TAU).abs() > FULL_TURN_SLACK_DEG.to_radians() {
      return None;
    }
    let (u, v) = (u * first.cos() + v * first.sin(), v * first.cos() - u * first.sin());
    let start = center + u;
    Some(Segment {
      start,
      end: start,
      kind: SegmentKind::Arc {
        center,
        u,
        v,
        sweep: TAU.copysign(sweep),
      },
    })
  };

  // Circle: |p|² is linear in p, the slope is twice the centre.
  let samples = || weighted(points).map(|(w, p)| (w, p - mean));
  let [constant, slope_x, slope_y] = regress(samples().map(|(w, p)| (w, p, vec2(p.dot(p), 0.))))?.map(|v| v.x);
  let center = vec2(slope_x, slope_y) * 0.5;
  let radius = (constant + center.dot(center)).max(0.).sqrt();
  if let Some(circle) = full(mean + center, vec2(radius, 0.), vec2(0., radius)) {
    return Some(circle);
  }

  // Ellipse: start from the principal axes, then fit centre and axes to the angles that gives.
  let (x, width) = extent(points, axis);
  let (y, height) = extent(points, axis.normal());
  let mut center = axis * x + axis.normal() * y;
  let (mut u, mut v) = (axis * (width * 0.5), axis.normal() * (height * 0.5));
  for _ in 0..3 {
    let angles = samples().map(|(w, p)| (w, unit(angle_on(p + mean - center, u, v)), p));
    let [middle, cosine, sine] = regress(angles)?;
    (center, u, v) = (mean + middle, cosine, sine);
  }
  full(center, u, v)
}

/// Weighted least squares for `target = constant + a * input.x + b * input.y`.
fn regress(samples: impl Iterator<Item = (f64, Vec2, Vec2)>) -> Option<[Vec2; 3]> {
  let zero = vec2(0., 0.);
  let (mut n, mut input, mut target) = (0., zero, zero);
  let (mut xx, mut xy, mut yy, mut xt, mut yt) = (0., 0., 0., zero, zero);
  for (w, i, t) in samples {
    n += w;
    input = input + i * w;
    target = target + t * w;
    xx += w * i.x * i.x;
    xy += w * i.x * i.y;
    yy += w * i.y * i.y;
    xt = xt + t * (w * i.x);
    yt = yt + t * (w * i.y);
  }
  let (input, target) = (input * (1. / n), target * (1. / n));
  xx -= n * input.x * input.x;
  xy -= n * input.x * input.y;
  yy -= n * input.y * input.y;
  xt = xt - target * (n * input.x);
  yt = yt - target * (n * input.y);
  let determinant = xx * yy - xy * xy;
  if determinant.is_nan() || determinant <= 1e-9 * xx * yy {
    return None;
  }
  let a = (xt * yy - yt * xy) * (1. / determinant);
  let b = (yt * xx - xt * xy) * (1. / determinant);
  Some([target - a * input.x - b * input.y, a, b])
}

/// The angle whose point on the ellipse with half axes `u`, `v` (any conjugate pair) lies in the direction of `p`.
fn angle_on(p: Vec2, u: Vec2, v: Vec2) -> f64 {
  let area = u.cross(v);
  (u.cross(p) / area).atan2(p.cross(v) / area)
}

/// Angle of the first point and the turn to the last one, if all points stay within `tolerance` of the ellipse and
/// go round it without turning back.
fn sweep(points: &[Vec2], center: Vec2, u: Vec2, v: Vec2, tolerance: f64) -> Option<(f64, f64)> {
  let radius = u.len().min(v.len());
  let first = angle_on(points[0] - center, u, v);
  let (mut previous, mut sweep) = (first, 0.);
  let (mut low, mut high) = (0f64, 0f64);
  for &p in points {
    let angle = angle_on(p - center, u, v);
    let off = (p - center - u * angle.cos() - v * angle.sin()).len();
    let step = (angle - previous + PI).rem_euclid(TAU) - PI;
    sweep += step;
    low = low.min(sweep);
    high = high.max(sweep);
    let back = (high - sweep).min(sweep - low) * radius;
    // Negated so that NaN fails.
    if !(off <= tolerance && step.abs() <= FRAC_PI_2 && back <= tolerance) {
      return None;
    }
    previous = angle;
  }
  Some((first, sweep))
}

/// One cubic Bezier between the ends: least squares for the inner controls, the points' parameters refined between
/// rounds by a Newton step.
fn cubic(points: &[Vec2], tolerance: f64) -> Option<Segment> {
  let (start, end) = (points[0], points[points.len() - 1]);
  let mut params = distances(points);
  let length = params[params.len() - 1];
  if points.len() < 8 || length > MAX_CURVE_OF_CHORD * (end - start).len() {
    return None;
  }
  for t in &mut params {
    *t /= length;
  }
  for _ in 0..CUBIC_ROUNDS {
    let (mut aa, mut ab, mut bb) = (0., 0., 0.);
    let (mut at, mut bt) = (vec2(0., 0.), vec2(0., 0.));
    for (&t, &p) in params.iter().zip(points) {
      let s = 1. - t;
      let (a, b) = (3. * s * s * t, 3. * s * t * t);
      let target = p - start * (s * s * s) - end * (t * t * t);
      aa += a * a;
      ab += a * b;
      bb += b * b;
      at = at + target * a;
      bt = bt + target * b;
    }
    let determinant = aa * bb - ab * ab;
    if determinant <= f64::EPSILON {
      return None;
    }
    let control1 = (at * bb - bt * ab) * (1. / determinant);
    let control2 = (bt * aa - at * ab) * (1. / determinant);
    let curve = Segment {
      start,
      end,
      kind: SegmentKind::Cubic { control1, control2 },
    };
    let (mut worst, mut previous) = (0f64, 0f64);
    for (&p, t) in points.iter().zip(&mut params) {
      let off = p - curve.at(*t);
      worst = worst.max(off.len());
      let s = 1. - *t;
      let slope =
        (control1 - start) * (3. * s * s) + (control2 - control1) * (6. * s * *t) + (end - control2) * (3. * *t * *t);
      *t = (*t + off.dot(slope) / slope.dot(slope).max(f64::EPSILON)).clamp(previous, 1.);
      previous = *t;
    }
    if worst <= tolerance {
      return Some(curve);
    }
  }
  None
}

/// Whether the parts look meant, not like writing or shading that happens to fit piece by piece.
fn is_shape(parts: &[Segment], closed: bool) -> bool {
  let chord = |s: &Segment| s.end - s.start;
  let straight = parts.iter().all(|s| s.kind == SegmentKind::Line);
  if closed && straight && parts.len() < 3 || !closed && !straight && parts.len() > MAX_OPEN_CURVED_PARTS {
    return false;
  }
  for (i, a) in parts.iter().enumerate() {
    for (j, b) in parts.iter().enumerate().skip(i + 2) {
      let neighbours = closed && i == 0 && j + 1 == parts.len();
      let splits =
        |s: &Segment, by: &Segment| chord(by).cross(s.start - by.start) * chord(by).cross(s.end - by.start) < 0.;
      if !neighbours && splits(a, b) && splits(b, a) {
        return false;
      }
    }
  }
  let turns: Vec<f64> = parts
    .windows(2)
    .map(|w| {
      let (a, b) = (chord(&w[0]), chord(&w[1]));
      a.cross(b).atan2(a.dot(b)).to_degrees()
    })
    .collect();
  let opposite = |w: &&[f64]| w[0] * w[1] < 0.;
  let zigzag = |w: &[f64]| opposite(&w) && w[0].abs() > ZIGZAG_DEG && w[1].abs() > ZIGZAG_DEG;
  !turns.windows(2).any(zigzag) && (closed || turns.windows(2).filter(opposite).count() < 2)
}

/// Turns lines to the page or to each other and moves the joins to where the turned lines meet. Curves follow their
/// ends. No join moves further than `max_move`: lines that would need that keep their drawn direction.
fn snap(parts: &mut [Segment], drawn: &[Vec2], closed: bool, max_move: f64) {
  struct Side {
    middle: Vec2,
    drawn: Vec2,
    snapped: Vec2,
  }
  let n = parts.len();
  let near = |angle: f64, target: f64| (angle - target).abs() <= SNAP_DEG.to_radians();
  let mut sides: Vec<Option<Side>> = parts
    .iter()
    .map(|s| {
      (s.kind == SegmentKind::Line).then(|| Side {
        middle: (s.start + s.end) * 0.5,
        drawn: s.end - s.start,
        snapped: s.end - s.start,
      })
    })
    .collect();

  // Longest first: a long line shows its direction best.
  let mut order: Vec<&mut Side> = sides.iter_mut().flatten().collect();
  order.sort_by(|a, b| b.drawn.len().total_cmp(&a.drawn.len()));
  // Drawn and final directions of the lines that are settled.
  let mut settled: Vec<(Vec2, Vec2)> = Vec::new();
  let mut rest = Vec::new();
  for side in order {
    let eighth = (side.drawn.angle() / FRAC_PI_4).round();
    if near(side.drawn.angle(), eighth * FRAC_PI_4) {
      const EIGHTHS: [(f64, f64); 8] = [
        (1., 0.),
        (1., 1.),
        (0., 1.),
        (-1., 1.),
        (-1., 0.),
        (-1., -1.),
        (0., -1.),
        (1., -1.),
      ];
      let (x, y) = EIGHTHS[(eighth as i32).rem_euclid(8) as usize];
      side.snapped = vec2(x, y);
      settled.push((side.drawn, side.snapped));
    } else {
      rest.push(side);
    }
  }
  for side in rest {
    let partner = settled.iter().find_map(|&(drawn, snapped)| {
      let angle = drawn.cross(side.drawn).atan2(drawn.dot(side.drawn));
      let quarters = (angle / FRAC_PI_2).round();
      near(angle, quarters * FRAC_PI_2)
        .then(|| (0..(quarters as i32).rem_euclid(4)).fold(snapped, |direction, _| direction.normal()))
    });
    side.snapped = partner.unwrap_or(side.drawn);
    settled.push((side.drawn, side.snapped));
  }

  let neighbours = |join: usize| {
    let left = if join > 0 {
      Some(join - 1)
    } else {
      closed.then(|| n - 1)
    };
    let right = if join < n { Some(join) } else { closed.then_some(0) };
    [left, right]
  };
  // Every round but the last undoes the turn of at least one line.
  let joins = 'retry: loop {
    let mut joins = Vec::with_capacity(n + 1);
    for (join, &old) in drawn.iter().enumerate() {
      let pair = neighbours(join).map(|i| i.and_then(|i| sides[i].as_ref()));
      let new = match pair {
        [Some(a), Some(b)] => meet(a.middle, a.snapped, b.middle, b.snapped),
        [Some(a), None] | [None, Some(a)] => Some(foot(old, a.middle, a.snapped)),
        [None, None] => Some(old),
      };
      if let Some(new) = new.filter(|&new| (new - old).len() <= max_move) {
        joins.push(new);
        continue;
      }
      let mut undone = false;
      for i in neighbours(join).into_iter().flatten() {
        if let Some(side) = &mut sides[i] {
          undone |= side.snapped != side.drawn;
          side.snapped = side.drawn;
        }
      }
      if undone {
        continue 'retry;
      }
      joins.push(old);
    }
    break joins;
  };
  for (part, w) in parts.iter_mut().zip(joins.windows(2)) {
    *part = part.between(w[0], w[1]);
  }
}

/// Where two lines cross. Exact in a coordinate that one of them keeps constant.
fn meet(a: Vec2, along_a: Vec2, b: Vec2, along_b: Vec2) -> Option<Vec2> {
  let determinant = along_a.cross(along_b);
  if determinant.abs() <= 1e-9 * along_a.len() * along_b.len() {
    return None;
  }
  let p = a + along_a * ((b - a).cross(along_b) / determinant);
  Some(on_axis(on_axis(p, a, along_a), b, along_b))
}

/// The nearest point to `p` on a line.
fn foot(p: Vec2, a: Vec2, along: Vec2) -> Vec2 {
  on_axis(a + along * ((p - a).dot(along) / along.dot(along)), a, along)
}

fn on_axis(p: Vec2, a: Vec2, along: Vec2) -> Vec2 {
  vec2(
    if along.x == 0. { a.x } else { p.x },
    if along.y == 0. { a.y } else { p.y },
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  struct Noise(u32);

  impl Noise {
    /// Uniform in -1..1.
    fn next(&mut self) -> f64 {
      self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
      (self.0 >> 8) as f64 / (1 << 23) as f64 - 1.
    }
  }

  type Path<'a> = &'a dyn Fn(f64) -> Vec2;

  /// Draws the paths one after the other like a hand: sensor jitter up to 0.3 on each axis, a slow wobble of
  /// `wobble`, slower at both ends of every path, then `held` samples at rest.
  fn draw(paths: &[Path], wobble: f64, held: usize, seed: u32) -> Vec<InkPoint> {
    let mut noise = Noise(seed);
    let phase = vec2(noise.next(), noise.next()) * PI;
    let mut points = Vec::new();
    let mut push = |p: Vec2, jitter: f64| {
      let p = p + vec2(noise.next(), noise.next()) * jitter;
      let t = points.len() as u32 * 4;
      points.push(InkPoint {
        t_ms: Some(t),
        ..ink(p)
      });
    };
    let mut rest = vec2(0., 0.);
    for (i, path) in paths.iter().enumerate() {
      for step in 0..=80 {
        let s = step as f64 / 80.;
        let progress = (i as f64 + s) / paths.len() as f64 * TAU;
        let sway = vec2((1.3 * progress + phase.x).sin(), (1.7 * progress + phase.y).sin()) * wobble;
        rest = path(s * 0.7 + 0.3 * s * s * (3. - 2. * s)) + sway;
        push(rest, 0.3);
      }
    }
    for _ in 0..held {
      push(rest, 0.8);
    }
    points
  }

  fn polyline(vertices: &[Vec2], wobble: f64, seed: u32) -> Vec<InkPoint> {
    let sides: Vec<_> = vertices
      .windows(2)
      .map(|w| (w[0], w[1]))
      .map(|(a, b)| move |t: f64| a + (b - a) * t)
      .collect();
    let paths: Vec<Path> = sides.iter().map(|side| side as Path).collect();
    draw(&paths, wobble, 60, seed)
  }

  fn oval_path(rx: f64, ry: f64, tilt: f64, start: f64, sweep: f64) -> impl Fn(f64) -> Vec2 {
    move |t| {
      let a = start + sweep * t;
      unit(tilt) * (rx * a.cos()) + unit(tilt).normal() * (ry * a.sin()) + vec2(200., 150.)
    }
  }

  fn fitted(points: &[InkPoint]) -> Shape {
    fit(points, 2., 1.).expect("fits")
  }

  fn degrees(s: &Segment) -> f64 {
    (s.end - s.start).angle().to_degrees()
  }

  /// Smallest difference between two directions, ignoring their sense.
  fn between(a: f64, b: f64) -> f64 {
    (a - b + 90.).rem_euclid(180.) - 90.
  }

  fn all_lines(shape: &Shape) -> bool {
    shape.segments.iter().all(|s| s.kind == SegmentKind::Line)
  }

  fn is_arc(s: &Segment) -> bool {
    matches!(s.kind, SegmentKind::Arc { .. })
  }

  fn distance_to(points: &[InkPoint], q: Vec2) -> f64 {
    let segment = |a: Vec2, b: Vec2| {
      let d = b - a;
      let t = ((q - a).dot(d) / d.dot(d).max(1e-12)).clamp(0., 1.);
      (q - a - d * t).len()
    };
    points
      .windows(2)
      .map(|w| segment(position(&w[0]), position(&w[1])))
      .fold(f64::INFINITY, f64::min)
  }

  #[test]
  fn line_snaps_to_the_page_within_six_degrees() {
    let drawn = [5., 8., 37., 40., 50., 53., 82., 85., 95., 140., 175., -175., -50., -98.];
    let snapped = [0., 8., 37., 45., 45., 53., 82., 90., 90., 135., 180., 180., -45., -98.];
    for (drawn, expected) in drawn.into_iter().zip(snapped) {
      let end = unit(f64::to_radians(drawn)) * 150.;
      let shape = fitted(&polyline(&[vec2(0., 0.), end], 0., 1));
      assert!(!shape.closed && all_lines(&shape) && shape.segments.len() == 1);
      let off = between(degrees(&shape.segments[0]), expected).abs();
      assert!(
        off < if drawn == expected { 0.5 } else { 1e-6 },
        "{drawn}: off by {off}"
      );
      assert_eq!(shape.points().len(), 2);
    }
  }

  #[test]
  fn hold_changes_neither_width_nor_end() {
    let mut points = polyline(&[vec2(0., 0.), vec2(100., 50.)], 0., 2);
    points.truncate(81);
    for p in &mut points {
      p.pressure = Some(0.5);
      p.width_factor = Some(1.25);
    }
    let mut noise = Noise(3);
    // Resting anywhere within the 3 px hold radius, pressing hard, for longer than the stroke took.
    for _ in 0..400 {
      points.push(InkPoint {
        pressure: Some(1.),
        ..ink(vec2(100., 50.) + unit(noise.next() * PI) * (3. * noise.next().abs()))
      });
    }
    let shape = fitted(&points);
    assert_eq!(shape.width, 2.5);
    assert_eq!(shape.segments.len(), 1);
    assert!((shape.segments[0].end - vec2(100., 50.)).len() < 1., "{shape:?}");
    assert!(shape.points().iter().all(|p| p.factor() == 1.));
  }

  #[test]
  fn rectangle_is_exact_and_closed() {
    // Almost closed, every side a few degrees off; the last one stops short of or runs past the start.
    for end in [vec2(4., 7.), vec2(1., -10.), vec2(0., 0.)] {
      for seed in 0..10 {
        let corners = [vec2(0., 0.), vec2(160., 6.), vec2(157., 100.), vec2(3., 97.), end];
        let shape = fitted(&polyline(&corners, 1., seed));
        assert!(shape.closed && all_lines(&shape), "{end:?} {seed} {shape:?}");
        let points = shape.points();
        let xy = points.xy();
        assert_eq!(xy.len(), 5);
        assert_eq!(xy[0], xy[4]);
        for w in xy.windows(2) {
          assert!((w[0][0] == w[1][0]) != (w[0][1] == w[1][1]), "{xy:?}");
        }
      }
    }
  }

  #[test]
  fn rotated_rectangle_has_right_angles() {
    for seed in 0..10 {
      let (u, v) = (unit(0.35), unit(0.35).normal());
      let o = vec2(200., 100.);
      let corners = [o, o + u * 150., o + u * 154. + v * 90., o + u * 5. + v * 93., o];
      let shape = fitted(&polyline(&corners, 1., seed));
      assert!(shape.closed && all_lines(&shape) && shape.segments.len() == 4);
      for (a, b) in shape.segments.iter().zip(shape.segments.iter().cycle().skip(1)) {
        assert_eq!(a.end, b.start);
        assert!((between(degrees(a), degrees(b)).abs() - 90.).abs() < 1e-6);
      }
    }
  }

  #[test]
  fn polygons_keep_their_corner_count() {
    for n in [3, 5, 6] {
      for seed in 0..10 {
        let vertices: Vec<_> = (0..=n)
          .map(|i| unit(0.3 + TAU * i as f64 / n as f64) * 90. + vec2(120., 120.))
          .collect();
        let shape = fitted(&polyline(&vertices, 1., seed));
        assert!(shape.closed && all_lines(&shape));
        assert_eq!(shape.segments.len(), n);
      }
    }
  }

  #[test]
  fn sides_become_parallel_and_perpendicular_within_six_degrees() {
    for (off, snaps) in [(5., true), (8., false)] {
      let turn = |degrees: f64| unit(degrees.to_radians());
      let a = turn(20.) * 140.;
      let b = a + turn(110. + off) * 110.;
      let c = b - turn(20. + off) * 140.;
      let shape = fitted(&polyline(&[vec2(0., 0.), a, b, c], 0., 4));
      assert_eq!(shape.segments.len(), 3);
      let [first, side, back] = [0, 1, 2].map(|i| degrees(&shape.segments[i]));
      let (parallel, square) = (between(first, back).abs(), 90. - between(first, side).abs());
      if snaps {
        assert!(parallel < 1e-6 && square.abs() < 1e-6, "{parallel} {square}");
      } else {
        assert!(
          (parallel - off).abs() < 1. && (square - off).abs() < 1.,
          "{parallel} {square}"
        );
      }
    }
  }

  /// One side is just within reach of the page axis, its parallel partner just outside: they must not come apart.
  #[test]
  fn page_axis_does_not_break_a_parallel_pair() {
    let side = |degrees: f64, length: f64| unit(degrees.to_radians()) * length;
    let a = side(5., 150.);
    let b = a + side(70., 100.);
    let c = b - side(7.5, 150.);
    let shape = fitted(&polyline(&[vec2(0., 0.), a, b, c, vec2(0., 0.)], 0., 5));
    assert_eq!(shape.segments.len(), 4);
    assert_eq!(between(degrees(&shape.segments[0]), 0.), 0.);
    assert_eq!(between(degrees(&shape.segments[2]), 0.), 0.);
  }

  /// Straightening the base would push the acute corner too far: it stays as drawn, the other side still snaps.
  #[test]
  fn a_correction_over_the_budget_is_dropped_alone() {
    let turn = |degrees: f64| unit(degrees.to_radians());
    let a = turn(5.5) * 200.;
    let b = a + turn(158.5) * 100.;
    let c = b + turn(87.) * 60.;
    let shape = fitted(&polyline(&[vec2(0., 0.), a, b, c], 0., 6));
    assert_eq!(shape.segments.len(), 3);
    assert!(between(degrees(&shape.segments[0]), 5.5).abs() < 1.);
    assert_eq!(between(degrees(&shape.segments[2]), 90.), 0.);
    for (segment, corner) in shape.segments.iter().zip([vec2(0., 0.), a, b]) {
      assert!((segment.start - corner).len() < 6., "{segment:?} {corner:?}");
    }
  }

  #[test]
  fn circles_ellipses_and_arcs() {
    for seed in 0..10 {
      // Closed, a gap of 25 degrees, an overlap of 25 degrees.
      for sweep in [360., 335., 385., -360.] {
        for (rx, ry, tilt) in [(70., 70., 0.), (70., 66., 0.4), (90., 50., 0.4), (40., 100., 0.)] {
          let path = oval_path(rx, ry, tilt, 1., f64::to_radians(sweep));
          let shape = fitted(&draw(&[&path], 1., 60, seed));
          assert!(shape.closed, "{sweep} {rx} {ry} {seed}");
          let [segment] = shape.segments[..] else {
            panic!("{shape:?}")
          };
          let SegmentKind::Arc { center, u, v, .. } = segment.kind else {
            panic!("{shape:?}")
          };
          assert!((center - vec2(200., 150.)).len() < 4., "{center:?}");
          let round = (u.len() - v.len()).abs() < 1e-9 && u.dot(v).abs() < 1e-6;
          assert_eq!(round, (rx - ry).abs() < 5.);
          assert_eq!(shape.points().first(), shape.points().last());
        }
      }
      for sweep in [60., 90., 180., 270., -200.] {
        let path = oval_path(80., 80., 0., 1., f64::to_radians(sweep));
        let shape = fitted(&draw(&[&path], 0.5, 60, seed));
        assert!(!shape.closed && shape.segments.len() == 1 && is_arc(&shape.segments[0]));
      }
    }
  }

  #[test]
  fn line_arc_curve() {
    let line = |t: f64| vec2(120. * t, 4. * t);
    let arc = |t: f64| vec2(170., 4.) - unit(-t * PI) * 50.;
    let curve = |t: f64| vec2(220. + 250. * t, 4. + 30. * (t * TAU).sin());
    for seed in 0..10 {
      let shape = fitted(&draw(&[&line, &arc, &curve], 0.5, 60, seed));
      let [a, b, c] = &shape.segments[..] else {
        panic!("{shape:?}")
      };
      assert!(a.kind == SegmentKind::Line && is_arc(b) && matches!(c.kind, SegmentKind::Cubic { .. }));
      assert!(!shape.closed && a.end == b.start && b.end == c.start);
      // The line is held by the arc at one end and still turns onto the page axis.
      assert_eq!(a.start.y, a.end.y);
    }
  }

  #[test]
  fn half_disc_closes() {
    let base = |t: f64| vec2(130. - 60. + 120. * t, 150.);
    let bow = oval_path(60., 60., 0., 0., PI);
    let bow = |t: f64| bow(t) - vec2(70., 0.);
    let shape = fitted(&draw(&[&base, &bow], 0.5, 60, 7));
    assert!(shape.closed && shape.segments.len() == 2);
    assert_eq!(shape.points().first(), shape.points().last());
  }

  /// Corners drawn round and a sway of 2 % of the size, as by a hand in a hurry.
  #[test]
  fn sloppy_shapes_still_fit() {
    for seed in 0..20 {
      let line = fitted(&polyline(&[vec2(0., 0.), vec2(250., 12.)], 5., seed));
      assert!(line.segments.len() == 1 && all_lines(&line) && line.segments[0].start.y == line.segments[0].end.y);
      let circle = fitted(&draw(&[&oval_path(125., 125., 0., 1., TAU)], 5., 60, seed));
      assert!(circle.closed && circle.segments.len() == 1 && is_arc(&circle.segments[0]));
      let bends = [(225., 150.), (25., 150.), (25., 25.), (225., 25.)];
      let mut round: Vec<_> = (0..4)
        .flat_map(|i| {
          (0..=6).map(move |j| vec2(bends[i].0, bends[i].1) + unit(FRAC_PI_2 * (i as f64 + j as f64 / 6.)) * 25.)
        })
        .collect();
      round.push(round[0]);
      let rectangle = fitted(&polyline(&round, 1.5, seed));
      assert!(
        rectangle.closed && all_lines(&rectangle) && rectangle.segments.len() == 4,
        "{seed} {rectangle:?}"
      );
    }
  }

  fn scaled(points: &[InkPoint], k: f32) -> Vec<InkPoint> {
    let scale = |p: &InkPoint| InkPoint {
      x: p.x * k,
      y: p.y * k,
      ..*p
    };
    points.iter().map(scale).collect()
  }

  fn examples() -> Vec<Vec<InkPoint>> {
    let corners = [
      vec2(0., 0.),
      vec2(160., 6.),
      vec2(157., 100.),
      vec2(3., 97.),
      vec2(0., 0.),
    ];
    let wave = |t: f64| vec2(200. * t, 40. * (t * TAU).sin());
    vec![
      polyline(&corners[..2], 1., 1),
      polyline(&corners, 1., 1),
      draw(&[&oval_path(80., 50., 0.4, 0., TAU)], 1., 60, 1),
      draw(&[&oval_path(80., 80., 0., 0., 4.)], 1., 60, 1),
      draw(&[&wave], 1., 60, 1),
    ]
  }

  #[test]
  fn same_result_at_every_zoom() {
    for points in examples() {
      let reference = fitted(&points);
      for k in [0.0625, 0.25, 4., 16.] {
        let shape = fit(&scaled(&points, k), 2. * k, k).expect("fits");
        assert_eq!(shape.closed, reference.closed);
        assert_eq!(shape.segments.len(), reference.segments.len());
        for (a, b) in shape.segments.iter().zip(&reference.segments) {
          for t in [0., 0.3, 0.7, 1.] {
            assert!((a.at(t) * (1. / k as f64) - b.at(t)).len() < 1e-3);
          }
        }
      }
    }
  }

  #[test]
  fn points_follow_the_segments() {
    for points in examples() {
      for k in [0.0625, 1., 16.] {
        let shape = fit(&scaled(&points, k), 2. * k, k).expect("fits");
        let drawn: Vec<_> = shape.points().iter().collect();
        for segment in &shape.segments {
          for i in 0..=500 {
            let off = distance_to(&drawn, segment.at(i as f64 / 500.));
            assert!(off <= 0.25 * k as f64 + 1e-4 && off <= 0.0501, "{off} at {k}");
          }
          assert!(drawn.contains(&ink(segment.start)) && drawn.contains(&ink(segment.end)));
        }
      }
    }
  }

  /// Letters as knots of a smooth curve, 1 high, y down. Letters that are plain shapes (c, l, o, s, v, z) are missing.
  const LETTERS: &[&[(f64, f64)]] = &[
    // a
    &[
      (0.8, 0.2),
      (0.4, 0.),
      (0., 0.4),
      (0.1, 0.9),
      (0.5, 1.),
      (0.8, 0.6),
      (0.8, 0.2),
      (0.85, 0.8),
      (1.05, 1.),
    ],
    // b
    &[
      (0., -0.8),
      (0., 0.3),
      (0., 1.),
      (0.05, 0.4),
      (0.4, 0.1),
      (0.7, 0.5),
      (0.5, 0.95),
      (0.1, 0.95),
    ],
    // d
    &[
      (0.7, 0.2),
      (0.3, 0.1),
      (0., 0.6),
      (0.3, 1.),
      (0.7, 0.6),
      (0.7, -0.8),
      (0.72, 0.5),
      (0.8, 1.),
    ],
    // e
    &[
      (0., 0.55),
      (0.5, 0.45),
      (0.75, 0.25),
      (0.45, 0.),
      (0.1, 0.2),
      (0., 0.6),
      (0.4, 1.),
      (0.9, 0.8),
    ],
    // g
    &[
      (0.8, 0.2),
      (0.4, 0.),
      (0., 0.4),
      (0.4, 0.9),
      (0.8, 0.3),
      (0.8, 1.2),
      (0.5, 1.8),
      (0.1, 1.6),
    ],
    // h
    &[
      (0., -0.8),
      (0., 0.2),
      (0., 1.),
      (0.05, 0.5),
      (0.35, 0.1),
      (0.6, 0.4),
      (0.6, 1.),
    ],
    // m
    &[
      (0., 0.),
      (0., 1.),
      (0.05, 0.4),
      (0.3, 0.),
      (0.5, 0.4),
      (0.5, 1.),
      (0.55, 0.4),
      (0.8, 0.),
      (1., 0.4),
      (1., 1.),
    ],
    // n
    &[(0., 0.), (0., 1.), (0.05, 0.4), (0.35, 0.), (0.6, 0.4), (0.6, 1.)],
    // r
    &[(0., 0.), (0., 0.5), (0., 1.), (0.03, 0.5), (0.2, 0.1), (0.5, 0.05)],
    // u
    &[
      (0., 0.),
      (0.05, 0.8),
      (0.4, 1.),
      (0.7, 0.5),
      (0.7, 0.),
      (0.72, 0.7),
      (0.95, 1.),
    ],
    // w
    &[(0., 0.), (0.2, 1.), (0.45, 0.2), (0.7, 1.), (0.95, 0.)],
    // y
    &[
      (0., 0.),
      (0.1, 0.7),
      (0.4, 0.8),
      (0.7, 0.),
      (0.7, 1.),
      (0.4, 1.7),
      (0., 1.5),
    ],
    // 2 with a loop, 3, 8, &
    &[
      (0., 0.2),
      (0.4, -0.2),
      (0.7, 0.2),
      (0.1, 1.),
      (0.1, 0.8),
      (0.4, 0.9),
      (0.9, 1.),
    ],
    &[
      (0., -0.1),
      (0.5, -0.3),
      (0.6, 0.1),
      (0.2, 0.35),
      (0.7, 0.6),
      (0.5, 1.),
      (0., 0.9),
    ],
    &[
      (0.6, 0.),
      (0.3, -0.2),
      (0., 0.1),
      (0.6, 0.6),
      (0.3, 1.),
      (0., 0.7),
      (0.6, 0.),
    ],
    &[
      (0.9, 1.),
      (0.2, 0.1),
      (0.4, -0.2),
      (0.6, 0.1),
      (0., 0.7),
      (0.3, 1.),
      (0.9, 0.5),
    ],
  ];

  fn smooth(knots: &[Vec2]) -> impl Fn(f64) -> Vec2 {
    let at = {
      let knots = knots.to_vec();
      move |i: isize| knots[i.clamp(0, knots.len() as isize - 1) as usize]
    };
    let spans = (knots.len() - 1) as f64;
    move |t| {
      let i = (t * spans).floor().min(spans - 1.);
      let t = t * spans - i;
      let i = i as isize;
      let (a, b, c, d) = (at(i - 1), at(i), at(i + 1), at(i + 2));
      let slope = (c - a) * t + (a * 2. - b * 5. + c * 4. - d) * (t * t) + (b * 3. - a - c * 3. + d) * (t * t * t);
      b + slope * 0.5
    }
  }

  fn rejected(what: &str, points: &[InkPoint]) {
    if let Some(shape) = fit(points, 2., 1.) {
      let kinds: Vec<_> = shape.segments.iter().map(|s| s.kind).collect();
      panic!("{what} became closed={} {kinds:?}", shape.closed);
    }
  }

  #[test]
  fn handwriting_stays() {
    for size in [15., 25., 40., 60., 100.] {
      for seed in 0..5 {
        for (i, letter) in LETTERS.iter().enumerate() {
          let knots: Vec<_> = letter.iter().map(|&(x, y)| vec2(x, y) * size).collect();
          rejected(
            &format!("letter {i} at {size}"),
            &draw(&[&smooth(&knots)], 0.01 * size, 60, seed),
          );
        }
        for word in [
          &[7usize, 3, 0][..],
          &[5, 0, 7, 2],
          &[6, 9, 6],
          &[8, 9, 7],
          &[10, 3],
          &[3, 3, 3, 3],
          &[9, 7],
        ] {
          let knots: Vec<_> = word
            .iter()
            .enumerate()
            .flat_map(|(i, &l)| LETTERS[l].iter().map(move |&(x, y)| vec2(x + 1.2 * i as f64, y) * size))
            .collect();
          let spline = smooth(&knots);
          rejected(
            &format!("word {word:?} at {size}"),
            &draw(&[&spline], 0.01 * size, 60, seed),
          );
        }
      }
    }
  }

  #[test]
  fn scribbles_stay() {
    for size in [30., 80., 200.] {
      for seed in 0..5 {
        let zigzag = |rows: usize, slant: f64| -> Vec<Vec2> {
          (0..=rows)
            .map(|i| vec2(i as f64 * slant, (i % 2) as f64) * size)
            .collect()
        };
        for rows in [3, 4, 6, 9, 20] {
          for slant in [0.08, 0.2, 0.5] {
            rejected("zigzag", &polyline(&zigzag(rows, slant), 0.5, seed));
          }
        }
        let shading = |t: f64| vec2(1.5 * t, 0.4 * (40. * t).sin()) * size;
        let coil = |t: f64| vec2(1.5 * t + 0.2 * (45. * t).sin(), 0.3 * (45. * t).cos()) * size;
        let tangle = |t: f64| vec2((27. * t).sin(), (43. * t).sin()) * size;
        let spiral = |t: f64| unit(18. * t) * (size * t);
        let short_spiral = |t: f64| unit(9. * t) * (size * (0.2 + 0.8 * t));
        let doubled = |t: f64| unit(13. * t) * (size * (1. + 0.1 * (5. * t).sin()));
        let blob = |t: f64| unit(TAU * t) * (size * (1. + 0.3 * (3. * TAU * t).sin()));
        let paths: [(&str, Path); 7] = [
          ("shading", &shading),
          ("coil", &coil),
          ("tangle", &tangle),
          ("spiral", &spiral),
          ("short spiral", &short_spiral),
          ("doubled circle", &doubled),
          ("blob", &blob),
        ];
        for (what, path) in paths {
          rejected(what, &draw(&[path], 0., 60, seed));
        }
        let hourglass = [vec2(0., 0.), vec2(1., 1.), vec2(0., 1.), vec2(1., 0.)].map(|v| v * size);
        rejected("crossing lines", &polyline(&hourglass, 0., seed));
        let back = [vec2(0., 0.), vec2(1., 0.2), vec2(0., 0.02)].map(|v| v * size);
        rejected("line drawn there and back", &polyline(&back, 0., seed));
      }
    }
  }

  /// Too small on screen to tell a shape from a letter or dot.
  #[test]
  fn tiny_strokes_stay() {
    for size in [1., 10., 20.] {
      rejected("tick", &polyline(&[vec2(0., 0.), vec2(size, size)], 0., 8));
    }
  }

  #[test]
  fn degenerate_input_is_rejected() {
    let line = polyline(&[vec2(0., 0.), vec2(100., 50.)], 0., 9);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
      for i in [0, 40, line.len() - 1] {
        let mut points = line.clone();
        points[i].x = bad;
        assert_eq!(fit(&points, 2., 1.), None);
      }
      assert_eq!(fit(&line, bad, 1.), None);
      assert_eq!(fit(&line, 2., bad), None);
    }
    for bad in [0., -1.] {
      assert_eq!(fit(&line, bad, 1.), None);
      assert_eq!(fit(&line, 2., bad), None);
    }
    assert_eq!(fit(&[], 2., 1.), None);
    assert_eq!(fit(&line[..1], 2., 1.), None);
    assert_eq!(fit(&[line[0]; 300], 2., 1.), None);
    let far = [InkPoint::new(f32::MIN, f32::MIN), InkPoint::new(f32::MAX, f32::MAX)];
    for zoom in [f32::MIN_POSITIVE, 1., f32::MAX] {
      let _ = fit(&far, 2., zoom).map(|shape| shape.points());
      let _ = fit(&line, 2., zoom).map(|shape| shape.points());
    }
  }

  #[test]
  fn any_result_is_continuous_and_close_to_the_ink() {
    let mut accepted = 0;
    for seed in 0..3000 {
      let mut noise = Noise(seed);
      let n = (seed % 300) as usize;
      let mut at = vec2(0., 0.);
      let mut heading = 0.;
      let mut bend = 0.;
      let points: Vec<_> = (0..n)
        .map(|i| {
          match seed % 4 {
            // Scattered points, a random walk, a random smooth curve, a smooth curve with corners and repeats.
            0 => at = vec2(noise.next(), noise.next()) * 200.,
            1 => at = at + vec2(noise.next(), noise.next()) * 6.,
            kind => {
              bend = bend * 0.95 + noise.next() * 0.01;
              heading += bend;
              if kind == 3 && noise.next() > 0.97 {
                heading += noise.next() * 3.;
              }
              if kind == 2 || noise.next() > -0.5 {
                at = at + unit(heading) * 2.;
              }
            }
          }
          InkPoint {
            t_ms: (seed % 3 > 0).then_some(i as u32 * (seed % 3)),
            ..ink(at)
          }
        })
        .collect();
      let shape = fit(&points, 2., 1.);
      assert_eq!(shape, fit(&points, 2., 1.));
      let Some(shape) = shape else { continue };
      accepted += 1;
      assert!(shape.width.is_finite() && !shape.segments.is_empty());
      for w in shape.segments.windows(2) {
        assert_eq!(w[0].end, w[1].start);
      }
      if shape.closed {
        assert_eq!(shape.segments[0].start, shape.segments[shape.segments.len() - 1].end);
      }
      let extent = |axis: fn(&InkPoint) -> f32| {
        let (lo, hi) = points
          .iter()
          .map(axis)
          .fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
        hi as f64 - lo as f64
      };
      let size = extent(|p| p.x).hypot(extent(|p| p.y));
      for p in shape.points().iter() {
        let off = distance_to(&points, position(&p));
        assert!(off < 0.15 * size + 4., "seed {seed}: {off} of {size}");
      }
    }
    assert!(accepted > 50, "{accepted}");
  }

  #[test]
  #[ignore = "timing: cargo test --release -p oxnote-ink shape::tests::timing -- --ignored --nocapture"]
  fn timing() {
    let resample = |path: Path| -> Vec<InkPoint> {
      let mut noise = Noise(1);
      let jitter = |t: f64, noise: &mut Noise| path(t) + vec2(noise.next(), noise.next()) * 0.3;
      (0..2000).map(|i| ink(jitter(i as f64 / 1999., &mut noise))).collect()
    };
    let side = 700.;
    let square = move |t: f64| {
      let corners = [
        vec2(0., 0.),
        vec2(side, 0.),
        vec2(side, side),
        vec2(0., side),
        vec2(0., 0.),
      ];
      let i = ((t * 4.) as usize).min(3);
      corners[i] + (corners[i + 1] - corners[i]) * (t * 4. - i as f64)
    };
    let wave = |t: f64| vec2(2000. * t, 300. * (t * TAU).sin());
    let tangle = |t: f64| vec2((3. * t).sin(), (5. * t).sin()) * 800.;
    let circle = oval_path(400., 400., 0., 0., TAU);
    for (what, path) in [
      ("circle", &circle as Path),
      ("square", &square),
      ("wave", &wave),
      ("tangle", &tangle),
    ] {
      let points = resample(path);
      let start = std::time::Instant::now();
      for _ in 0..200 {
        std::hint::black_box(fit(std::hint::black_box(&points), 2., 1.).map(|shape| shape.points()));
      }
      let fits = fit(&points, 2., 1.).is_some();
      eprintln!("{what}: fits {fits}, fit and points {:?}", start.elapsed() / 200);
    }
  }
}
