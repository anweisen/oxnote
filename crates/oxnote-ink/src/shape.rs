//! Fits a clean shape to a stroke that ended with the pen held still (M18-1): [`fit`] turns raw samples into a
//! [`Shape`], [`Shape::points`] turns that into stroke points. Pure and deterministic; when to call it, preview and
//! undo are the editor's job.
//!
//! The simplest fit within tolerance wins: line, circle or ellipse, circular arc, then the stroke is cut at its corners
//! and every part becomes a line, an arc or one cubic. Rectangles and polygons are nothing special: corners plus the
//! angle rules make them. Lines turn to the page axes and diagonals first, then the rest turn parallel or
//! perpendicular to a line that was drawn that way, compared as drawn, so the first rule cannot split a pair.
//!
//! What a plain shape and a letter share cannot be told apart here; the hold is the user's word for it. Of letters and
//! digits these fit when the pen is held: c, l, L, o, v, z, 4 drawn open and 7 from about 30 px; D, s and often 3, 5, J,
//! rarely e and U from about 60 px (rates in the M18 milestone). Smaller cornered strokes with curves stay ink, except
//! a J that passes for two lines now and then.
//!
//! # Guesses to tune on the real pen
//!
//! Every constant of the first block below is a guess checked against synthetic strokes only. Lengths in px are screen
//! pixels as passed to [`fit`], "size" is the diagonal of the stroke's bounding box.

use oxnote_core::ink::quant::COORD_MAX;
use oxnote_core::{InkPoint, StrokePoints};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};

/// Most a snapped curve may be off its lines, in points.
const MAX_FLATNESS_PT: f64 = 0.05;

/// Samples at the end within this many px of their mean are the hold: 1.5 times the proposed 3 px trigger radius,
/// since the mean itself is off by up to half of it.
const HOLD_RADIUS_PX: f64 = 4.5;
/// Fewer samples at rest are not a hold. The mean of this many last samples is where the shape ends.
const HOLD_SAMPLES: usize = 8;
/// Smaller strokes stay as drawn: at that size a shape looks like a letter.
const MIN_SIZE_PX: f64 = 30.;
/// Samples are averaged over steps this long, whichever is longest: px, part of the size, or multiples of the noise
/// from sample to sample, which otherwise adds up to false length and false corners. The noise counts only up to twice
/// the tolerance, so that shading is not averaged into a line.
const STEP_PX: f64 = 1.;
const STEP_OF_SIZE: f64 = 0.015;
const STEP_OF_SHAKE: f64 = 1.5;
/// Largest distance of a sample from the fitted shape, whichever is larger: hand tremor in px, or part of the size.
const TOLERANCE_PX: f64 = 2.;
const TOLERANCE_OF_SIZE: f64 = 0.03;
/// A line may also bow or sway by this part of its own length.
const LINE_TOLERANCE_OF_LENGTH: f64 = 0.04;
/// Round strokes with at least this many corners are polygons, however well a circle fits.
const POLYGON_CORNERS: usize = 3;
/// An ellipse with axes at least this equal is meant as a circle.
const NEARLY_ROUND: f64 = 0.88;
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
/// A closed one with more than one curve: beyond that it is a bad oval matched piece by piece, or a cloud.
const MAX_CLOSED_CURVED_PARTS: usize = 2;
/// Cornered strokes with curves and single cubics are letters below this size (3, 5, e, J up to about 40 px high).
const MIN_CURVED_SIZE_PX: f64 = 56.;
/// A cubic replaces a part at most this many times as long as its chord: an S or a wave, not a loop.
const MAX_CURVE_OF_CHORD: f64 = 2.;
/// Lines this close to a page axis, a page diagonal, or parallel or perpendicular to another line snap to it.
const SNAP_DEG: f64 = 6.;
/// No corner moves further than this part of the size by snapping. Turning a line by [`SNAP_DEG`] about its middle
/// moves its ends by 5.3 % of its length; the rest is for intersecting two turned lines. A sharp corner can need more:
/// then its lines keep their drawn direction.
const MAX_MOVE_OF_SIZE: f64 = 0.08;
/// Nor further than this on screen. A single line has only this limit: it turns about the point where the pen came
/// down, so its other end moves by up to 10.5 % of its length.
const MAX_MOVE_PX: f64 = 48.;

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
  /// than [`MAX_FLATNESS_PT`]. The points carry no pressure, so the width is constant.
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
  let size = diagonal(&path.points);
  if size < MIN_SIZE_PX * pixel || path.length() > MAX_LENGTH_OF_SIZE * size || !positive(width) {
    return None;
  }
  let (mut segments, joins, closed) = segments(path, size, pixel)?;
  snap(
    &mut segments,
    &joins,
    closed,
    MAX_MOVE_OF_SIZE * size,
    MAX_MOVE_PX * pixel,
  );
  Some(Shape {
    width,
    closed,
    segments,
    flatness: (FLATNESS_PX * pixel).min(MAX_FLATNESS_PT),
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

/// The drawn line, evenly smoothed: one point per step.
struct Path {
  points: Vec<Vec2>,
  times: Vec<Option<u32>>,
  /// Path length up to each point.
  along: Vec<f64>,
}

impl Path {
  fn new(raw: &[InkPoint], end: Vec2, pixel: f64) -> Self {
    let drawn: Vec<_> = raw.iter().map(position).collect();
    let size = diagonal(&drawn);
    // How far samples lie from the middle of their neighbours, doubled: small for any smooth motion.
    let mut shake: Vec<_> = drawn.windows(3).map(|w| (w[0] - w[1] * 2. + w[2]).len()).collect();
    shake.sort_unstable_by(f64::total_cmp);
    let shake = shake.get(shake.len() / 2).copied().unwrap_or(0.);
    let step = (STEP_OF_SHAKE * shake)
      .min(2. * tolerance(size, pixel))
      .max(STEP_OF_SIZE * size)
      .max(STEP_PX * pixel);
    let mut path = Self {
      points: Vec::new(),
      times: Vec::new(),
      along: Vec::new(),
    };
    let mut from = 0;
    while from < drawn.len() {
      let near = |p: &&Vec2| (**p - drawn[from]).len() < step;
      let count = drawn[from..].iter().take_while(near).count().max(1);
      let sum = drawn[from..from + count].iter().fold(vec2(0., 0.), |sum, &p| sum + p);
      // The pen came down where the shape starts.
      path
        .points
        .push(if from == 0 { drawn[0] } else { sum * (1. / count as f64) });
      path.times.push(raw[from + count / 2].t_ms);
      from += count;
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

  /// Position after `distance` along the path.
  fn at(&self, distance: f64) -> Vec2 {
    let i = self
      .along
      .partition_point(|&d| d <= distance)
      .clamp(1, self.points.len() - 1);
    let (from, to) = (self.along[i - 1], self.along[i]);
    self.points[i - 1]
      + (self.points[i] - self.points[i - 1]) * ((distance - from) / (to - from).max(f64::MIN_POSITIVE))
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
      let (u, v) = (points[i] - self.at(before), self.at(after) - points[i]);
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

fn tolerance(size: f64, pixel: f64) -> f64 {
  (TOLERANCE_PX * pixel).max(TOLERANCE_OF_SIZE * size)
}

/// Diagonal of the bounding box.
fn diagonal(points: &[Vec2]) -> f64 {
  extent(points, vec2(1., 0.)).1.hypot(extent(points, vec2(0., 1.)).1)
}

/// The simplest segments within tolerance, the drawn position of every join including both ends, and whether they
/// close. Lines between corners do not reach the joins yet, [`snap`] makes them meet.
fn segments(mut path: Path, size: f64, pixel: f64) -> Option<(Vec<Segment>, Vec<Vec2>, bool)> {
  let tolerance = tolerance(size, pixel);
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
  let straight = parts.iter().all(|s| s.kind == SegmentKind::Line);
  if !straight && size < MIN_CURVED_SIZE_PX * pixel {
    return None;
  }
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
  let full = |center: Vec2, u: Vec2, v: Vec2, tolerance: f64| {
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
  if let Some(circle) = full(mean + center, vec2(radius, 0.), vec2(0., radius), tolerance) {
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
  let oval = full(center, u, v, tolerance)?;
  // For half axes a and b, u and v give a b and a² + b².
  let area = u.cross(v);
  let round = 2. * area.abs() >= 2. * NEARLY_ROUND / (1. + NEARLY_ROUND * NEARLY_ROUND) * (u.dot(u) + v.dot(v));
  let radius = area.abs().sqrt();
  let circle = || full(center, vec2(radius, 0.), vec2(0., radius), 2. * tolerance);
  Some(round.then(circle).flatten().unwrap_or(oval))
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
  let curves = parts.iter().filter(|s| s.kind != SegmentKind::Line).count();
  let unfit = if closed {
    curves == 0 && parts.len() < 3 || curves > 1 && parts.len() > MAX_CLOSED_CURVED_PARTS
  } else {
    curves > 0 && parts.len() > MAX_OPEN_CURVED_PARTS
  };
  if unfit {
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
fn snap(parts: &mut [Segment], drawn: &[Vec2], closed: bool, of_size: f64, on_screen: f64) {
  struct Side {
    pivot: Vec2,
    drawn: Vec2,
    snapped: Vec2,
  }
  let n = parts.len();
  let alone = n == 1 && !closed;
  let max_move = if alone { on_screen } else { of_size.min(on_screen) };
  let near = |angle: f64, target: f64| (angle - target).abs() <= SNAP_DEG.to_radians();
  let mut sides: Vec<Option<Side>> = parts
    .iter()
    .map(|s| {
      (s.kind == SegmentKind::Line).then(|| Side {
        pivot: if alone { drawn[0] } else { (s.start + s.end) * 0.5 },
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
        [Some(a), Some(b)] => meet(a.pivot, a.snapped, b.pivot, b.snapped),
        [Some(a), None] | [None, Some(a)] => Some(foot(old, a.pivot, a.snapped)),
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
mod tests;
