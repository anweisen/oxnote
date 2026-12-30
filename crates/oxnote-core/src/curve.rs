//! The shape of drawn ink. The points of a fit-to-curve stroke are the knots of a centripetal Catmull-Rom spline (no
//! cusps or loops inside a span, unlike the uniform one), and each span is drawn as one or a few [`Piece`]s: parabolas,
//! which the canvas draws as one instance each, smooth at every zoom. Other strokes are straight between their points.
//! Everything that asks for the shape of a stroke (canvas, hit tests, bounds, exports) takes it from here.

use crate::ink::StrokePoints;

/// Farthest the pieces of a span may lie from its spline, in points.
const PIECE_TOLERANCE: f32 = 0.05;
/// Farthest a corner between two pieces may stand out from the spline, in points.
const PIECE_CORNER: f32 = 0.05;
/// Farthest a way stands out beside a turn by 90 degrees or more, in points: a fast finger has few samples, and between
/// far ones the plain spline bulges by up to 7 % of the way at a corner. Turns up to 60 degrees keep all of it, as a
/// circle of six samples needs.
const CORNER: f32 = 0.5;
/// Most pieces per span.
pub const MAX_PIECES: usize = 8;
/// Bends below the grid that points are stored on are drawn straight.
const MIN_BEND: f32 = 1.0 / 256.0;

type V = [f32; 2];

fn sub(a: V, b: V) -> V {
  [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: V, b: V) -> f32 {
  a[0] * b[0] + a[1] * b[1]
}

fn length(a: V) -> f32 {
  dot(a, a).sqrt()
}

fn cross(a: V, b: V) -> f32 {
  a[0] * b[1] - a[1] * b[0]
}

/// Drawn ink from `a` to `b`: a quadratic Bezier curve, whose control point lies `bend` beside the middle of `a..b`.
/// The width goes evenly from `factors[0]` to `factors[1]` (times the stroke's).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Piece {
  pub a: V,
  pub b: V,
  pub factors: [f32; 2],
  pub bend: V,
}

impl Piece {
  pub fn is_straight(&self) -> bool {
    self.bend == [0.0; 2]
  }

  /// The point at `t` (0..=1) of the way.
  pub fn at(&self, t: f32) -> V {
    let k = 2.0 * t * (1.0 - t);
    [0, 1].map(|i| self.a[i] + (self.b[i] - self.a[i]) * t + self.bend[i] * k)
  }

  pub fn control(&self) -> V {
    [0, 1].map(|i| 0.5 * (self.a[i] + self.b[i]) + self.bend[i])
  }

  pub fn factor_at(&self, t: f32) -> f32 {
    self.factors[0] + (self.factors[1] - self.factors[0]) * t
  }

  /// Into how many straight lines the piece has to be cut to stay within `tolerance`.
  pub fn steps(&self, tolerance: f32) -> usize {
    let b2 = dot(self.bend, self.bend);
    if b2 <= 4.0 * tolerance * tolerance {
      return 1;
    }
    (0.5 * b2.sqrt() / tolerance).sqrt().ceil().clamp(1.0, 64.0) as usize
  }

  /// The place on the piece nearest to `p` and its distance, as the shader finds it (`shapes.wgsl`): the place that
  /// lies as far along the chord as `p`, then two steps of Newton's method.
  pub fn nearest(&self, p: V) -> (f32, f32) {
    let (d, q) = (sub(self.b, self.a), sub(p, self.a));
    let h = dot(d, d);
    if h == 0.0 {
      return (0.0, length(q));
    }
    let mut t = (dot(q, d) / h).clamp(0.0, 1.0);
    let off = |t: f32| [0, 1].map(|i| q[i] - d[i] * t - self.bend[i] * (2.0 * t * (1.0 - t)));
    if !self.is_straight() {
      let k = dot(self.bend, d) / h;
      let m = 1.0 + 2.0 * k;
      t = 2.0 * t / (m + (m * m - 8.0 * k * t).max(0.0).sqrt());
      for _ in 0..2 {
        let off = off(t);
        let along = [0, 1].map(|i| d[i] + self.bend[i] * (2.0 - 4.0 * t));
        let step = dot(off, along) / (dot(along, along) + 4.0 * dot(off, self.bend)).max(0.25 * h);
        t = (t + step).clamp(0.0, 1.0);
      }
      let residual = off(t);
      let mut dist2 = dot(residual, residual);
      if dot(residual, self.bend) < 0.0 {
        for (u, delta) in [(0.0, q), (1.0, sub(p, self.b))] {
          let d2 = dot(delta, delta);
          if d2 < dist2 {
            (t, dist2) = (u, d2);
          }
        }
      }
      return (t, dist2.sqrt());
    }
    (t, length(off(t)))
  }

  /// `x0, y0, x1, y1` around the line, without its width.
  #[inline]
  pub fn bounds(&self) -> [f32; 4] {
    let (a, b) = (self.a, self.b);
    let mut out = [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])];
    if !self.is_straight() {
      for k in 0..2 {
        let bk = self.bend[k];
        if (b[k] - a[k]).abs() < 2.0 * bk.abs() {
          // where the curve turns back on this axis, directly from `bend` to avoid cancellation near `COORD_MAX`
          let t = 0.5 + (b[k] - a[k]) / (4.0 * bk);
          if t > 0.0 && t < 1.0 {
            let v = self.at(t)[k];
            out[k] = out[k].min(v);
            out[k + 2] = out[k + 2].max(v);
          }
        }
      }
    }
    out
  }
}

/// The square root of the way `e` and `e` over it, as centripetal splines use them.
#[inline(always)]
fn way(e: V) -> (f32, V) {
  let d = length(e).max(f32::MIN_POSITIVE).sqrt();
  let over = 1.0 / d;
  (d, [e[0] * over, e[1] * over])
}

/// The velocity of the spline at a knot between two ways (Barry and Goldman), less at a sharp turn: [`CORNER`].
#[inline(always)]
fn velocity([e0, e1]: [V; 2], [(d0, u0), (d1, u1)]: [(f32, V); 2]) -> V {
  let over = 1.0 / (d0 + d1);
  // Both ends can pull the same way. Their Hermite weights add to t(1-t), at most 1/4.
  let across = cross(u0, u1).abs() * d0.max(d1) * over;
  let most = 4.0 * (CORNER - PIECE_TOLERANCE);
  let v = [0, 1].map(|k| u0[k] - (e0[k] + e1[k]) * over + u1[k]);
  if across <= most {
    return v;
  }
  // none up to 60 degrees, all from 90 on
  let both = d0 * d1;
  let sharp = ((both - 2.0 * dot(u0, u1)) / both).clamp(0.0, 1.0);
  let slower = 1.0 - sharp * (1.0 - most / across);
  [slower * v[0], slower * v[1]]
}

/// The bend of the piece that stands for a curve along `e` through `middle`, which starts and ends in the directions
/// `start` and `end`, and whether it is close enough. Without branches: [`pieces`] does many at once.
#[inline(always)]
fn bend(e: V, middle: V, start: V, end: V) -> (V, bool) {
  let chord = dot(e, e);
  let half = [0.5 * e[0], 0.5 * e[1]];
  // where the two directions meet, if they do between the ends
  let denom = cross(start, end);
  let mut bent = false;
  let mut b = [0.0; 2];
  if denom != 0.0 && dot(start, end) > 0.0 {
    let over = 1.0 / denom;
    let (along, back) = (cross(e, end) * over, cross(start, e) * over);
    if along > 0.0 && back > 0.0 {
      let control = [start[0] * along, start[1] * along];
      let between = dot(control, e);
      if between >= 0.2 * chord && between <= 0.8 * chord {
        bent = true;
        b = [control[0] - half[0], control[1] - half[1]];
      }
    }
  }
  let close = if bent {
    // beside the curve in its middle, where they are farthest apart
    let off = cross([0, 1].map(|k| half[k] + 0.5 * b[k] - middle[k]), e);
    off * off <= PIECE_TOLERANCE * PIECE_TOLERANCE * chord
  } else {
    // else a line that bends both ways, or not at all, through the middle: a corner stays where the next piece starts
    let through = 2.0 * cross(e, middle) / chord;
    b = [-e[1] * through, e[0] * through];
    let corner = |direction: V, side: f32| {
      let own = [0, 1].map(|k| e[k] + side * b[k]);
      let turn = cross(own, direction);
      turn * turn * chord <= 16.0 * PIECE_CORNER * PIECE_CORNER * dot(own, own) * dot(direction, direction)
    };
    corner(start, 2.0) && corner(end, -2.0)
  };
  let beside = cross(b, e);
  // no more than a turn by 90 degrees
  let curved = (beside * beside > MIN_BEND * MIN_BEND * chord) & (dot(b, b) <= 0.36 * chord);
  (if curved { b } else { [0.0; 2] }, close)
}

/// [`bend`] of a whole span from its velocities.
#[inline(always)]
fn whole(e: V, d: f32, start: V, end: V) -> (V, bool) {
  let middle = [0, 1].map(|k| 0.5 * e[k] + 0.125 * d * (start[k] - end[k]));
  bend(e, middle, start, end)
}

/// The pieces from knot `p1` to `p2`, other places than each other, between the knots `p0` and `p3` (the next other
/// places, `None` at the ends of the stroke), with the widths `factors` at `p1` and `p2`.
pub fn span(
  [p0, p3]: [Option<V>; 2],
  [p1, p2]: [V; 2],
  factors: [f32; 2],
  out: &mut [Piece; MAX_PIECES],
) -> &mut [Piece] {
  let e = sub(p2, p1);
  let w = way(e);
  let start = p0.map_or(w.1, |p| velocity([sub(p1, p), e], [way(sub(p1, p)), w]));
  let end = p3.map_or(w.1, |p| velocity([e, sub(p, p2)], [w, way(sub(p, p2))]));
  span_from_ways([p1, p2], e, w.0, start, end, factors, out)
}

/// Reuses a chord and its end velocity when checking consecutive spans from the pen lift back to the start.
#[derive(Default)]
pub struct ReverseSpans {
  prior: Option<PreviousSpan>,
}

struct PreviousSpan {
  points: [V; 3],
  way: (f32, V),
  end: V,
}

impl ReverseSpans {
  /// The span `p1..p2` between the places `p0` and `p3`, to be drawn as [`span`] does.
  #[inline]
  pub fn look(&mut self, [p0, p3]: [Option<V>; 2], [p1, p2]: [V; 2]) -> Look {
    let e = sub(p2, p1);
    let (w, end) = if let Some(prev) = &self.prior
      && Some(prev.points) == p3.map(|p| [p1, p2, p])
    {
      (prev.way, prev.end)
    } else {
      let w = way(e);
      (w, p3.map_or(w.1, |p| velocity([e, sub(p, p2)], [w, way(sub(p, p2))])))
    };
    let start = if let Some(p) = p0 {
      let d = sub(p1, p);
      let before = way(d);
      let start = velocity([d, e], [before, w]);
      self.prior = Some(PreviousSpan {
        points: [p, p1, p2],
        way: before,
        end: start,
      });
      start
    } else {
      w.1
    };
    let (bend, close) = whole(e, w.0, start, end);
    let count = match close {
      true => 1,
      false => count_cut(e, w.0, [start, end]),
    };
    Look {
      count,
      bend,
      way: w.0,
      ends: [start, end],
    }
  }
}

/// What a span will be drawn as, before its pieces are worked out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
  /// The number of its pieces, 3 for more than two.
  pub count: u32,
  bend: V,
  way: f32,
  ends: [V; 2],
}

impl Look {
  /// Between two knots at one place.
  pub const PAUSE: Look = Look {
    count: 1,
    bend: [0.0; 2],
    way: 0.0,
    ends: [[0.0; 2]; 2],
  };

  /// The pieces of [`span`] with factors 0 and 1, so a sample's factor is its position along the whole span.
  #[inline]
  pub fn pieces<'a>(&self, [p1, p2]: [V; 2], out: &'a mut [Piece; MAX_PIECES]) -> &'a mut [Piece] {
    match self.count {
      1 => {
        out[0] = Piece {
          a: p1,
          b: p2,
          factors: [0., 1.],
          bend: self.bend,
        };
        &mut out[..1]
      }
      2 => cut_two([p1, p2], self.way, self.ends, out),
      _ => cut([p1, p2], self.way, self.ends, [0., 1.], out),
    }
  }

  /// The place in the middle of the curve.
  pub fn middle(&self, [p1, p2]: [V; 2]) -> V {
    let [start, end] = self.ends;
    [0, 1].map(|k| 0.5 * (p1[k] + p2[k]) + 0.125 * self.way * (start[k] - end[k]))
  }
}

#[inline]
fn span_from_ways(
  [p1, p2]: [V; 2],
  e: V,
  d: f32,
  start: V,
  end: V,
  factors: [f32; 2],
  out: &mut [Piece; MAX_PIECES],
) -> &mut [Piece] {
  let (bend, close) = whole(e, d, start, end);
  if close {
    out[0] = Piece {
      a: p1,
      b: p2,
      factors,
      bend,
    };
    return &mut out[..1];
  }
  cut([p1, p2], d, [start, end], factors, out)
}

/// 2 if two pieces are close enough to a span that one is not, as [`cut`] finds it, else 3.
fn count_cut(e: V, d: f32, [v1, v2]: [V; 2]) -> u32 {
  let c1 = v1.map(|v| d * v);
  let c2 = [0, 1].map(|k| 3.0 * e[k] - d * (2.0 * v1[k] + v2[k]));
  let c3 = [0, 1].map(|k| d * (v1[k] + v2[k]) - 2.0 * e[k]);
  let at = |t: f32| [0, 1].map(|k| ((c3[k] * t + c2[k]) * t + c1[k]) * t);
  let direction = |t: f32| [0, 1].map(|k| (3.0 * c3[k] * t + 2.0 * c2[k]) * t + c1[k]);
  let (b, turn) = (at(0.5), direction(0.5));
  if bend(b, at(0.25), c1, turn).1 && bend(sub(e, b), sub(at(0.75), b), turn, v2).1 {
    2
  } else {
    3
  }
}

/// Exact two-piece split when [`count_cut`] already confirmed two halves suffice.
#[inline]
fn cut_two([p1, p2]: [V; 2], d: f32, [v1, v2]: [V; 2], out: &mut [Piece; MAX_PIECES]) -> &mut [Piece] {
  let e = sub(p2, p1);
  let c1 = v1.map(|v| d * v);
  let c2 = [0, 1].map(|k| 3.0 * e[k] - d * (2.0 * v1[k] + v2[k]));
  let c3 = [0, 1].map(|k| d * (v1[k] + v2[k]) - 2.0 * e[k]);
  let at = |t: f32| [0, 1].map(|k| ((c3[k] * t + c2[k]) * t + c1[k]) * t);
  let direction = |t: f32| [0, 1].map(|k| (3.0 * c3[k] * t + 2.0 * c2[k]) * t + c1[k]);
  let (b, turn) = (at(0.5), direction(0.5));
  let mid = [p1[0] + b[0], p1[1] + b[1]];
  let make = |a: V, b_pt: V, bnd: V, factors: [f32; 2]| {
    let apart = sub(b_pt, a);
    Piece {
      a,
      b: b_pt,
      factors,
      bend: if dot(bnd, bnd) <= 0.4 * dot(apart, apart) {
        bnd
      } else {
        [0.0; 2]
      },
    }
  };
  let b0 = bend(b, at(0.25), c1, turn).0;
  let b1 = bend(sub(e, b), sub(at(0.75), b), turn, v2).0;
  out[0] = make(p1, mid, b0, [0.0, 0.5]);
  out[1] = make(mid, p2, b1, [0.5, 1.0]);
  &mut out[..2]
}

/// A span that one piece is not close enough to, as few pieces as are.
#[cold]
fn cut([p1, p2]: [V; 2], d: f32, [v1, v2]: [V; 2], factors: [f32; 2], out: &mut [Piece; MAX_PIECES]) -> &mut [Piece] {
  // the curve as a polynomial relative to p1
  let e = sub(p2, p1);
  let c1 = v1.map(|v| d * v);
  let c2 = [0, 1].map(|k| 3.0 * e[k] - d * (2.0 * v1[k] + v2[k]));
  let c3 = [0, 1].map(|k| d * (v1[k] + v2[k]) - 2.0 * e[k]);
  let at = |t: f32| [0, 1].map(|k| ((c3[k] * t + c2[k]) * t + c1[k]) * t);
  let direction = |t: f32| [0, 1].map(|k| (3.0 * c3[k] * t + 2.0 * c2[k]) * t + c1[k]);
  let mut n = 2;
  loop {
    let step = 1.0 / n as f32;
    let mut good = true;
    let (mut a, mut start) = ([0.0; 2], c1);
    for (i, piece) in out[..n].iter_mut().enumerate() {
      let (from, to) = (i as f32 * step, (i + 1) as f32 * step);
      let (b, end) = if i + 1 == n { (e, v2) } else { (at(to), direction(to)) };
      let (bend, close) = bend(sub(b, a), sub(at(from + 0.5 * step), a), start, end);
      good &= close;
      let ends = [a, b].map(|p| [p1[0] + p[0], p1[1] + p[1]]);
      let apart = sub(ends[1], ends[0]);
      *piece = Piece {
        a: ends[0],
        b: ends[1],
        factors: [from, to].map(|t| factors[0] + (factors[1] - factors[0]) * t),
        // unless the ends were rounded onto each other
        bend: if dot(bend, bend) <= 0.4 * dot(apart, apart) {
          bend
        } else {
          [0.0; 2]
        },
      };
      (a, start) = (b, end);
    }
    if good || n == MAX_PIECES {
      break;
    }
    n = (n + n.div_ceil(2)).min(MAX_PIECES);
  }
  out[n - 1].b = p2;
  out[n - 1].factors[1] = factors[1];
  &mut out[..n]
}

/// Knots looked at together: enough to work on several at once, few enough to stay in the first cache.
const BATCH: usize = 32;

/// Consecutive points at one place are one knot, which the spans before and after reach as wide as its `first` and its
/// `last` one.
#[derive(Clone, Copy, Default)]
struct Knot {
  at: V,
  first: f32,
  last: f32,
  widest: f32,
}

impl Knot {
  /// What the spans leave out of a pause: its widest place, as pieces without length.
  #[inline(always)]
  fn dots(&self, f: &mut impl FnMut(&Piece)) {
    let mut dot = |from: f32, to: f32| {
      f(&Piece {
        a: self.at,
        b: self.at,
        factors: [from, to],
        bend: [0.0; 2],
      });
    };
    if self.widest > self.first && self.widest > self.last {
      dot(self.first, self.widest);
      dot(self.widest, self.last);
    } else if self.first != self.last {
      dot(self.first, self.last);
    }
  }
}

/// Calls `f` with the pieces of the spline through `points`, in order: the same ones as [`span`]. Consecutive points at
/// one place are drawn as wide as the widest of them. Straight lines with only one place, or a coordinate that is not
/// finite.
pub fn pieces(points: &StrokePoints, mut f: impl FnMut(&Piece)) {
  let xy = points.xy();
  let largest = xy
    .as_flattened()
    .iter()
    .fold(0, |m, v| (v.to_bits() & 0x7fff_ffff).max(m));
  if largest >= f32::INFINITY.to_bits() || xy.iter().all(|p| *p == xy[0]) {
    lines(points, f);
    return;
  }
  let mut knots = [Knot::default(); BATCH];
  let mut factors = [0.0; BATCH];
  // points taken, knots there
  let (mut next, mut n) = (0, 0);
  let mut first = true;
  loop {
    while n < BATCH && next < xy.len() {
      let take = (BATCH - n).min(xy.len() - next);
      points.factors(next, &mut factors[..take]);
      for (p, factor) in xy[next..next + take].iter().zip(&factors[..take]) {
        if n > 0 && knots[n - 1].at == *p {
          let k = &mut knots[n - 1];
          (k.last, k.widest) = (*factor, k.widest.max(*factor));
        } else {
          knots[n] = Knot {
            at: *p,
            first: *factor,
            last: *factor,
            widest: *factor,
          };
          n += 1;
        }
      }
      next += take;
    }
    let done = next == xy.len();
    // the points to come may be at the last knot, too
    let known = if done { n } else { n - 1 };
    spans(&knots[..known], first, done, &mut f);
    if done {
      return;
    }
    // the next span to draw, the knot before it and those after it
    knots.copy_within(n - 4.., 0);
    n = 4;
    first = false;
  }
}

/// The spans between `knots`: from the first one if the stroke starts there, else from the second one, which the first
/// one is only there to shape, and up to the last one if the stroke is `done`, else up to the one before.
#[inline(always)]
fn spans(knots: &[Knot], first: bool, done: bool, f: &mut impl FnMut(&Piece)) {
  let n = knots.len();
  // one array per number, so that several are worked out at once
  let [
    mut x,
    mut y,
    mut ex,
    mut ey,
    mut d,
    mut ux,
    mut uy,
    mut vx,
    mut vy,
    mut bx,
    mut by,
  ] = [[0.0f32; BATCH]; 11];
  let mut close = [0u32; BATCH];
  for (i, k) in knots.iter().enumerate() {
    [x[i], y[i]] = k.at;
  }
  for i in 0..n - 1 {
    [ex[i], ey[i]] = [x[i + 1] - x[i], y[i + 1] - y[i]];
    (d[i], [ux[i], uy[i]]) = way([ex[i], ey[i]]);
  }
  for i in 1..n - 1 {
    let j = i - 1;
    [vx[i], vy[i]] = velocity(
      [[ex[j], ey[j]], [ex[i], ey[i]]],
      [(d[j], [ux[j], uy[j]]), (d[i], [ux[i], uy[i]])],
    );
  }
  (vx[0], vy[0], vx[n - 1], vy[n - 1]) = (ux[0], uy[0], ux[n - 2], uy[n - 2]);
  for i in 0..n - 1 {
    let (bend, good) = whole([ex[i], ey[i]], d[i], [vx[i], vy[i]], [vx[i + 1], vy[i + 1]]);
    ([bx[i], by[i]], close[i]) = (bend, u32::from(good));
  }
  let mut buf = [Piece::default(); MAX_PIECES];
  for i in usize::from(!first)..if done { n - 1 } else { n - 2 } {
    let (a, b) = (&knots[i], &knots[i + 1]);
    a.dots(f);
    let factors = [a.last, b.first];
    if close[i] != 0 {
      f(&Piece {
        a: a.at,
        b: b.at,
        factors,
        bend: [bx[i], by[i]],
      });
    } else {
      let velocities = [[vx[i], vy[i]], [vx[i + 1], vy[i + 1]]];
      cut([a.at, b.at], d[i], velocities, factors, &mut buf)
        .iter()
        .for_each(&mut *f);
    }
  }
  if done {
    knots[n - 1].dots(f);
  }
}

/// Conservative reach of a span beside its chord. max + 0.42 min bounds the chord length.
#[inline]
pub fn chord_reach(dx: f32, dy: f32) -> f32 {
  let (x, y) = (dx.abs(), dy.abs());
  0.31 * (x.max(y) + 0.42 * x.min(y))
}

/// Around the spline through `points` like [`bounds`], up to half of the longest way between two of them too large: for
/// looking through many strokes.
pub fn area(points: &StrokePoints) -> Option<[f32; 4]> {
  let xy = points.xy();
  let first = xy.first()?;
  let mut area = [[first[0], first[1], first[0], first[1]]; 4];
  let mut take = |lane: usize, a: V, b: V| {
    let far = chord_reach(b[0] - a[0], b[1] - a[1]);
    let out = &mut area[lane];
    for k in 0..2 {
      let (lo, hi) = if a[k] < b[k] { (a[k], b[k]) } else { (b[k], a[k]) };
      out[k] = if lo - far < out[k] { lo - far } else { out[k] };
      out[k + 2] = if hi + far > out[k + 2] { hi + far } else { out[k + 2] };
    }
  };
  let fours = xy.windows(5).step_by(4);
  let rest = fours.len() * 4;
  for w in fours {
    (0..4).for_each(|i| take(i, w[i], w[i + 1]));
  }
  xy[rest..].windows(2).for_each(|w| take(0, w[0], w[1]));
  area
    .into_iter()
    .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

/// `x0, y0, x1, y1` around the spline through `points`, without its width.
pub fn bounds(points: &StrokePoints) -> Option<[f32; 4]> {
  let xy = points.xy();
  let first = *xy.first()?;
  let (mut x0, mut y0, mut x1, mut y1) = (first[0], first[1], first[0], first[1]);
  let mut largest = 0u32;
  for &[x, y] in xy {
    largest = largest.max(x.to_bits() & 0x7fff_ffff).max(y.to_bits() & 0x7fff_ffff);
    x0 = x0.min(x);
    y0 = y0.min(y);
    x1 = x1.max(x);
    y1 = y1.max(y);
  }
  if largest >= f32::INFINITY.to_bits() || xy.len() < 3 {
    return Some([x0, y0, x1, y1]);
  }
  let mut all = [x0, y0, x1, y1];
  let around = |a: [f32; 4], b: [f32; 4]| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
  pieces(points, |p| {
    let outside = (0..2).any(|k| {
      let (lo, hi) = (p.a[k].min(p.b[k]), p.a[k].max(p.b[k]));
      lo + (0.5 * p.bend[k]).min(0.0) < all[k] || hi + (0.5 * p.bend[k]).max(0.0) > all[k + 2]
    });
    if outside {
      all = around(all, p.bounds());
    }
  });
  Some(all)
}

/// Calls `f` with the straight lines between `points`; a single one is a piece without length.
pub fn lines(points: &StrokePoints, mut f: impl FnMut(&Piece)) {
  let xy = points.xy();
  for i in 0..xy.len().saturating_sub(1).max(usize::from(!xy.is_empty())) {
    let j = (i + 1).min(xy.len() - 1);
    f(&Piece {
      a: xy[i],
      b: xy[j],
      factors: [points.factor_at(i), points.factor_at(j)],
      bend: [0.0; 2],
    });
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::InkPoint;
  use crate::ink::quant::COORD_MAX;
  use crate::synthetic::Rng;

  /// Random strokes of 1-40 points: random walks at scales from a hundredth of a point to a page, sometimes with
  /// repeated points or sharp reversals, some near the coordinate limit, some with pressure.
  fn random_strokes(seed: u64, count: usize) -> Vec<Vec<InkPoint>> {
    let mut rng = Rng::new(seed);
    let mut pick = move |n: u32| rng.range(0.0, n as f32) as u32;
    let mut rng = Rng::new(!seed);
    (0..count)
      .map(|_| {
        let scale = [0.01, 0.5, 3.0, 40.0, 600.0][pick(5) as usize];
        let (mut x, mut y) = match pick(8) {
          0 => (COORD_MAX - 1000.0, -COORD_MAX + 1000.0),
          _ => (rng.range(0.0, 1000.0), rng.range(0.0, 1000.0)),
        };
        let pressure = pick(2) == 0;
        let mut out: Vec<InkPoint> = Vec::new();
        for i in 0..1 + pick(40) as usize {
          match pick(10) {
            0 => {}
            1 if i > 1 => (x, y) = (out[i - 2].x, out[i - 2].y),
            _ => {
              x += rng.range(-scale, scale);
              y += rng.range(-scale, scale);
            }
          }
          out.push(InkPoint {
            pressure: pressure.then(|| rng.range(0.0, 1.0)),
            ..InkPoint::new(x, y)
          });
        }
        out
      })
      .collect()
  }

  fn of(points: &[InkPoint]) -> Vec<Piece> {
    let mut out = Vec::new();
    pieces(&StrokePoints::from(points), |p| out.push(*p));
    out
  }

  fn places(points: &[InkPoint]) -> Vec<V> {
    let mut out: Vec<V> = points.iter().map(|p| [p.x, p.y]).collect();
    out.dedup();
    out
  }

  /// The spline in f64 as Barry and Goldman wrote it, between `p[1]` and `p[2]`, slowed down at sharp turns.
  fn spline(p: [V; 4], t: f64) -> [f64; 2] {
    let p = p.map(|v| v.map(f64::from));
    let knot = |a: [f64; 2], b: [f64; 2]| (b[0] - a[0]).hypot(b[1] - a[1]).sqrt();
    let t1 = knot(p[0], p[1]);
    let t2 = t1 + knot(p[1], p[2]);
    let t3 = t2 + knot(p[2], p[3]);
    let t = t1 + (t2 - t1) * t;
    let mix =
      |a: [f64; 2], b: [f64; 2], ta: f64, tb: f64| [0, 1].map(|k| (a[k] * (tb - t) + b[k] * (t - ta)) / (tb - ta));
    let (a1, a2, a3) = (
      mix(p[0], p[1], 0.0, t1),
      mix(p[1], p[2], t1, t2),
      mix(p[2], p[3], t2, t3),
    );
    let plain = mix(mix(a1, a2, 0.0, t2), mix(a2, a3, t1, t3), t1, t2);
    // what the velocity at each end loses, as Hermite wrote the same curve
    let (d, t) = (t2 - t1, (t - t1) / (t2 - t1));
    let lost = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
      let (e, f) = ([b[0] - a[0], b[1] - a[1]], [c[0] - b[0], c[1] - b[1]]);
      let (de, df) = (knot(a, b), knot(b, c));
      let v = [0, 1].map(|k| e[k] / de - (e[k] + f[k]) / (de + df) + f[k] / df);
      let turn = (e[0] * f[0] + e[1] * f[1]) / (de * df).powi(2);
      let from = |e: [f64; 2], d: f64| 0.25 * (v[0] * e[1] - v[1] * e[0]).abs() / d;
      let out = from(e, de).max(from(f, df)).max(f64::from(CORNER - PIECE_TOLERANCE));
      let less = (1.0 - 2.0 * turn).clamp(0.0, 1.0) * (1.0 - f64::from(CORNER - PIECE_TOLERANCE) / out);
      v.map(|v| v * less)
    };
    let (start, end) = (lost(p[0], p[1], p[2]), lost(p[1], p[2], p[3]));
    [0, 1].map(|k| plain[k] - d * t * (1.0 - t) * ((1.0 - t) * start[k] - t * end[k]))
  }

  /// Straight ways of `far` points that turn by `degrees`: how far the curve leaves them.
  fn bulge(degrees: f32, far: f32) -> f32 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let at = [
      [-2.0 * far, 0.0],
      [-far, 0.0],
      [0.0; 2],
      [far * cos, far * sin],
      [2.0 * far * cos, 2.0 * far * sin],
    ];
    let line = of(&at.map(|[x, y]| InkPoint::new(500.0 + x, 500.0 + y)));
    let before = line.iter().take_while(|p| p.a != [500.0; 2]);
    let places = before.flat_map(|p| (0..=16).map(|i| p.at(i as f32 / 16.0)));
    places.map(|p| (p[1] - 500.0).abs()).fold(0.0, f32::max)
  }

  #[test]
  fn adjoining_corners_share_the_deviation_limit() {
    for length in [8., 12., 24., 100.] {
      for (left, right) in [(length, length), (length, -length), (1., length), (length, 0.5)] {
        let mut buf = [Piece::default(); MAX_PIECES];
        let line = span(
          [Some([0., left]), Some([length, right])],
          [[0., 0.], [length, 0.]],
          [1.; 2],
          &mut buf,
        );
        for p in line {
          for t in 0..=64 {
            assert!(
              p.at(t as f32 / 64.)[1].abs() <= CORNER,
              "{length} {left} {right}: {p:?}"
            );
          }
        }
      }
    }
  }

  /// A fast finger can turn sharply or follow a round stroke that needs all its bend.
  #[test]
  fn corners_between_far_points_bulge_little() {
    for far in [5.0, 12.0, 20.0, 35.0, 200.0] {
      for degrees in [90.0, 100.0, 120.0, 150.0, 175.0] {
        let out = bulge(degrees, far);
        assert!(out <= 0.56, "{degrees} degrees, {far} pt: {out} pt");
      }
      for degrees in [20.0, 45.0, 60.0] {
        let sin = f32::to_radians(degrees).sin();
        assert!(
          (bulge(degrees, far) - 2.0 / 27.0 * far * sin).abs() <= 0.06,
          "{degrees} degrees, {far} pt"
        );
      }
    }
  }

  #[test]
  fn pieces_join_and_pass_through_every_point() {
    for points in random_strokes(1, 10_000) {
      let out = of(&points);
      let places = places(&points);
      assert!(out.len() <= MAX_PIECES * places.len() + 2 * points.len());
      for w in out.windows(2) {
        assert_eq!((w[0].b, w[0].factors[1]), (w[1].a, w[1].factors[0]), "{points:?}");
      }
      let mut ends = [out[0].a].into_iter().chain(out.iter().map(|p| p.b));
      for p in &places {
        assert!(ends.any(|q| q == *p), "{p:?} missing in order from {out:?}");
      }
      assert_eq!(out.last().map(|p| p.b), places.last().copied());
      assert!(out.iter().all(|p| p.control().iter().all(|v| v.is_finite())));
      let far = out
        .iter()
        .map(|p| 0.5 * length(p.bend) / length(sub(p.b, p.a)).max(1e-9))
        .fold(0.0, f32::max);
      assert!(far <= 0.5, "bent by {far} of the chord: {points:?}");
    }
  }

  #[test]
  fn pieces_follow_the_spline() {
    let mut worst = 0.0f32;
    for points in random_strokes(2, 1_000) {
      let p = places(&points);
      // the grid is finer than the tolerance only away from the limit, and few pieces cannot follow a huge turn
      if p.len() < 4 || p[0][0] > 1e6 || p.windows(2).any(|w| length(sub(w[1], w[0])) > 60.0) {
        continue;
      }
      let mut buf = [Piece::default(); MAX_PIECES];
      for w in p.windows(4) {
        let out = span([Some(w[0]), Some(w[3])], [w[1], w[2]], [1.0; 2], &mut buf);
        for i in 0..=40 {
          let [x, y] = spline([w[0], w[1], w[2], w[3]], f64::from(i) / 40.0).map(|v| v as f32);
          let d = out.iter().map(|q| q.nearest([x, y]).1).fold(f32::INFINITY, f32::min);
          worst = worst.max(d - 0.003 * length(sub(w[2], w[1])));
        }
      }
    }
    assert!(worst < 0.06, "{worst} pt off, besides 0.3 % of the span");
  }

  #[test]
  fn straight_lines_stay_exactly_straight() {
    let mut rng = Rng::new(4);
    for _ in 0..2_000 {
      let c = rng.range(-500.0, 500.0);
      let ts: Vec<f32> = (0..12).map(|_| rng.range(-500.0, 500.0)).collect();
      for line in [
        |t, c| InkPoint::new(t, c),
        |t, c| InkPoint::new(c, t),
        |t: f32, _| InkPoint::new(t, t),
      ] {
        let line: Vec<_> = ts.iter().map(|t| line(*t, c)).collect();
        assert!(of(&line).iter().all(Piece::is_straight), "{line:?}");
      }
    }
  }

  #[test]
  fn few_places_and_huge_steps() {
    let dot = [InkPoint::with_pressure(3.0, 4.0, 0.5)];
    assert_eq!(of(&dot).len(), 1);
    assert_eq!(of(&[]), []);
    let two = of(&[InkPoint::new(0.0, 0.0), InkPoint::new(5.0, 1.0)]);
    assert_eq!((two.len(), two[0].bend), (1, [0.0; 2]));
    assert!(of(&[InkPoint::new(2.0, 2.0); 5]).iter().all(|p| p.a == p.b));
    let m = COORD_MAX;
    for far in [
      [InkPoint::new(m, m), InkPoint::new(-m, m), InkPoint::new(m, -m)],
      [
        InkPoint::new(m, m),
        InkPoint::new(m - 1.0, m),
        InkPoint::new(m, m - 1.0),
      ],
      [InkPoint::new(m, 0.0), InkPoint::new(-m, 0.0), InkPoint::new(m, 0.0)],
    ] {
      assert!(
        of(&far).iter().all(|p| p.at(0.5).iter().all(|v| v.is_finite())),
        "{far:?}"
      );
    }
    let broken = [
      InkPoint::new(0.0, 0.0),
      InkPoint::new(f32::NAN, 1.0),
      InkPoint::new(5.0, 5.0),
    ];
    assert_eq!(of(&broken).len(), 2);
  }

  /// A pause mid-stroke: the peak shows as its own disc, and the spans next to it go to the samples beside it.
  #[test]
  fn a_pressure_peak_at_a_pause_does_not_widen_the_spans() {
    let at = |x: f32, y: f32, factor: f32| InkPoint {
      width_factor: Some(factor),
      ..InkPoint::new(x, y)
    };
    let out = of(&[
      at(0.0, 0.0, 1.0),
      at(10.0, 0.0, 1.0),
      at(10.0, 0.0, 1.7),
      at(10.0, 0.0, 0.5),
      at(20.0, 3.0, 0.5),
    ]);
    let widths: Vec<_> = out.iter().filter(|p| p.a == p.b).map(|p| p.factors).collect();
    assert_eq!(widths, [[1.0, 1.7], [1.7, 0.5]]);
    let spans = out.iter().filter(|p| p.a != p.b);
    assert!(spans.flat_map(|p| p.factors).all(|f| f == 1.0 || f == 0.5));
  }

  #[test]
  fn nearest_is_nearest() {
    let mut rng = Rng::new(6);
    let mut worst = 0.0f32;
    for _ in 0..4_000 {
      let len = rng.range(0.2, 20.0);
      let turn = rng.range(0.0, std::f32::consts::TAU);
      let piece = Piece {
        a: [5.0, 7.0],
        b: [5.0 + len * turn.cos(), 7.0 + len * turn.sin()],
        factors: [1.0; 2],
        bend: [rng.range(-0.2, 0.2) * len, rng.range(-0.2, 0.2) * len],
      };
      let q = piece.at(rng.range(0.0, 1.0));
      // where the outline of a pen a tenth to a half as wide as the piece is long runs
      let r = len * 0.25;
      let p = [q[0] + rng.range(-r, r), q[1] + rng.range(-r, r)];
      let best = (0..=2000)
        .map(|i| length(sub(p, piece.at(i as f32 / 2000.0))))
        .fold(f32::INFINITY, f32::min);
      let (t, d) = piece.nearest(p);
      assert!((length(sub(p, piece.at(t))) - d).abs() < 1e-3 * len);
      worst = worst.max((d - best) / len);
    }
    assert!(worst < 0.005, "{worst} of the length");
  }

  #[test]
  fn bounds_are_those_of_the_pieces() {
    for points in random_strokes(5, 3_000) {
      let [x0, y0, x1, y1] = bounds(&StrokePoints::from(&points[..])).expect("points");
      let mut seen = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
      for p in of(&points) {
        let b = p.bounds();
        seen = [
          seen[0].min(b[0]),
          seen[1].min(b[1]),
          seen[2].max(b[2]),
          seen[3].max(b[3]),
        ];
        for i in 0..=8 {
          let [x, y] = p.at(i as f32 / 8.0);
          let slack = 1e-3 + 4.0 * f32::EPSILON * x.abs().max(y.abs());
          assert!(x >= x0 - slack && y >= y0 - slack && x <= x1 + slack && y <= y1 + slack);
        }
      }
      assert_eq!([x0, y0, x1, y1], seen, "{points:?}");
      let [ax0, ay0, ax1, ay1] = area(&StrokePoints::from(&points[..])).expect("points");
      let slack = 2.0 * f32::EPSILON * x0.abs().max(x1.abs()).max(y0.abs()).max(y1.abs());
      assert!(ax0 <= x0 + slack && ay0 <= y0 + slack && ax1 >= x1 - slack && ay1 >= y1 - slack);
    }
    assert!(bounds(&StrokePoints::new()).is_none());
  }

  #[test]
  fn reverse_walk_matches_independent_spans() {
    let mut walk = ReverseSpans::default();
    let mut cached = [Piece::default(); MAX_PIECES];
    let mut plain = cached;
    for points in random_strokes(37, 300) {
      let p = places(&points);
      for i in (0..p.len().saturating_sub(1)).rev() {
        let neighbours = [i.checked_sub(1).map(|k| p[k]), p.get(i + 2).copied()];
        let ends = [p[i], p[i + 1]];
        assert_eq!(
          walk.look(neighbours, ends).pieces(ends, &mut cached),
          span(neighbours, ends, [0., 1.], &mut plain)
        );
      }
    }
  }

  /// The pieces are worked out many at a time, a single span for the hit tests: both are the same ink.
  #[test]
  fn pieces_are_those_of_their_spans() {
    let long = random_strokes(6, 600);
    for points in long.chunks(6).map(|s| s.concat()) {
      let p = places(&points);
      let mut buf = [Piece::default(); MAX_PIECES];
      let mut want = Vec::new();
      for i in 0..p.len() - 1 {
        let ends = [i.checked_sub(1).map(|i| p[i]), p.get(i + 2).copied()];
        want.extend(
          span(ends, [p[i], p[i + 1]], [1.0; 2], &mut buf)
            .iter()
            .map(|q| (q.a, q.b, q.bend)),
        );
      }
      let mut got: Vec<_> = of(&points).iter().map(|q| (q.a, q.b, q.bend)).collect();
      // pauses
      got.retain(|q| q.0 != q.1);
      want.retain(|q| q.0 != q.1);
      assert_eq!(got, want);
    }
  }

  /// `Piece::bounds` near `COORD_MAX` must not lose precision to `a - 2*c + b` cancellation.
  #[test]
  fn piece_bounds_near_coord_max() {
    let base = COORD_MAX - 100.0;
    let p = Piece {
      a: [base, base],
      b: [base + 4.0, base + 0.5],
      factors: [1.0; 2],
      bend: [0.0, 0.75],
    };
    let b = p.bounds();
    let expected = p.at(0.5 + 0.5 / (4.0 * 0.75))[1];
    assert!((b[3] - expected).abs() < 1e-2, "{b:?} vs {expected}");
  }
}

#[test]
fn nearest_checks_endpoints_on_the_concave_side() {
  let p = Piece {
    a: [0., 0.],
    b: [1., 0.],
    bend: [0., 0.6],
    factors: [1.; 2],
  };
  assert!(p.nearest([0.5, -1.]).1 <= 1.25_f32.sqrt());
}
