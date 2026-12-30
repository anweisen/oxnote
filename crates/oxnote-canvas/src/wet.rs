//! The stroke in progress as instances: the curve through its samples, as it is stored when the pen lifts. The end is
//! the last sample, and a new one changes only the last two spans before it, so the rest stays as it was worked out.

use oxnote_core::{Color, InkPoint, InkTool, Point, Stroke};

use crate::shape::{self, Shape};

/// Samples at one place.
struct Knot {
  at: [f32; 2],
  /// The first sample there.
  sample: usize,
  /// The instances up to there: the next one shows this place's own widths or the way on.
  shapes: usize,
}

#[derive(Default)]
pub(crate) struct WetCurve {
  look: Option<(InkTool, Color, f32, bool)>,
  places: Vec<[f32; 2]>,
  grid: Vec<[f32; 2]>,
  factors: Vec<f32>,
  changed: usize,
  linked: bool,
  knots: Vec<Knot>,
  shapes: Vec<Shape>,
  now: Vec<f32>,
  new: Vec<Shape>,
  /// Samples whose spans were worked out last time.
  #[cfg(test)]
  worked_out: usize,
}

impl WetCurve {
  pub fn clear(&mut self) {
    self.look = None;
    self.grid.clear();
    self.linked = false;
    self.changed = 0;
    self.places.clear();
    self.factors.clear();
    self.knots.clear();
    self.shapes.clear();
  }

  /// A single pen stroke can keep its own neighbour links up to the changed tail.
  pub fn linked(&mut self, stroke: &Stroke, straight: bool) -> (&[Shape], usize) {
    let linked = self.linked;
    self.shapes(stroke, straight);
    let first = if linked {
      self.changed.saturating_sub(crate::owners::NEIGHBOURS as usize)
    } else {
      0
    };
    crate::owners::link_stroke_from(&mut self.shapes, first);
    self.linked = true;
    (&self.shapes, first)
  }

  /// The instances of `stroke`, a curve, as [`shape::expand_stroke`] makes them.
  pub fn shapes(&mut self, stroke: &Stroke, straight: bool) -> &[Shape] {
    self.linked = false;
    let look = Some((stroke.tool, stroke.color, stroke.width, straight));
    let xy = stroke.points.xy();
    if self.look != look || !shape::drawable(stroke) {
      self.clear();
      if !shape::drawable(stroke) {
        return &[];
      }
      self.look = look;
    }
    self.now.resize(xy.len(), 0.0);
    stroke.points.factors(0, &mut self.now);
    let old = self.places.iter().zip(&self.factors);
    let same = old.zip(xy.iter().zip(&self.now)).take_while(|(a, b)| a == b).count();
    if same == xy.len() && same == self.places.len() {
      self.changed = self.shapes.len();
      return &self.shapes;
    }
    self.places.truncate(same);
    self.places.extend_from_slice(&xy[same..]);
    self.grid.truncate(same);
    self
      .grid
      .extend(xy[same..].iter().map(|&[x, y]| InkPoint::new(x, y).grid_position()));
    let xy = &self.grid;
    self.factors.truncate(same);
    self.factors.extend_from_slice(&self.now[same..]);

    // The knot of the last sample that stays may get wider, and the direction there changes: work out the spans on
    // both sides of the one before it again. The knot before those only gives its place.
    let stay = self.knots.partition_point(|k| k.sample < same);
    let (from, keep) = match stay {
      0..=2 => {
        self.knots.clear();
        self.shapes.clear();
        (0, 0)
      }
      _ => {
        self.knots.truncate(stay - 1);
        self.shapes.truncate(self.knots[stay - 2].shapes);
        (self.knots[stay - 3].sample, stay - 1)
      }
    };
    #[cfg(test)]
    {
      self.worked_out = xy.len() - from;
    }
    let new = &mut self.new;
    new.clear();
    if !straight && xy.len() - from >= 2 && xy[from..].windows(2).all(|p| p[0] != p[1]) {
      // The usual tail needs no temporary stroke or batch of spline coefficients.
      let mut emit = shape::emit_piece(stroke, Point::ZERO, new);
      let mut buf = [oxnote_core::curve::Piece::default(); oxnote_core::curve::MAX_PIECES];
      for i in from..xy.len() - 1 {
        let neighbours = [
          i.checked_sub(1).filter(|&j| j >= from).map(|j| xy[j]),
          xy.get(i + 2).copied(),
        ];
        let factors = [self.now[i], self.now[i + 1]];
        for piece in oxnote_core::curve::span(neighbours, [xy[i], xy[i + 1]], factors, &mut buf) {
          emit(piece);
        }
      }
    } else {
      let points = (from..xy.len())
        .map(|i| InkPoint {
          width_factor: Some(self.now[i]),
          ..InkPoint::new(xy[i][0], xy[i][1])
        })
        .collect();
      let tail = Stroke { points, ..*stroke };
      shape::expand_stroke(&shape::for_device(&tail, straight), Point::ZERO, new);
    }
    let arrives = |s: &Shape, at: [f32; 2]| s.a != s.b && s.b == at;
    let drop = match self.knots.last() {
      Some(k) => new.iter().position(|s| arrives(s, k.at)).map_or(0, |i| i + 1),
      None => 0,
    };
    let first = self.shapes.len();
    self.changed = first;
    self.shapes.extend_from_slice(&new[drop..]);
    let start = self.knots.last().map_or(0, |k| k.sample);
    for (sample, at) in xy.iter().enumerate().skip(start) {
      if self.knots.last().is_none_or(|k| k.at != *at) {
        self.knots.push(Knot {
          at: *at,
          sample,
          shapes: first,
        });
      }
    }
    let mut next = keep.max(1);
    for (i, s) in self.shapes.iter().enumerate().skip(first) {
      if let Some(k) = self.knots.get_mut(next).filter(|k| arrives(s, k.at)) {
        k.shapes = i + 1;
        next += 1;
      }
    }
    &self.shapes
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::StrokeId;
  use oxnote_core::synthetic::Rng;

  fn stroke(points: &[InkPoint]) -> Stroke {
    Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 1.5,
      fit_to_curve: true,
      flat_ends: false,
      points: points.into(),
    }
  }

  fn whole(s: &Stroke, straight: bool) -> Vec<Shape> {
    let mut out = Vec::new();
    let points = s
      .points
      .iter()
      .map(|mut p| {
        [p.x, p.y] = p.grid_position();
        p
      })
      .collect();
    let snapped = Stroke { points, ..*s };
    shape::expand_stroke(&shape::for_device(&snapped, straight), Point::ZERO, &mut out);
    out
  }

  /// Samples one by one, several at once, predicted ones taken back, rests with changing pressure and returns.
  #[test]
  fn a_growing_curve_is_the_same_as_a_whole_one() {
    for seed in 0..300 {
      let mut rng = Rng::new(seed);
      let mut wet = WetCurve::default();
      let mut points: Vec<InkPoint> = Vec::new();
      let straight = seed % 2 == 0;
      let scale = [0.3, 4.0, 15.0, 40.0][seed as usize / 2 % 4];
      for step in 0..80 {
        if rng.range(0.0, 1.0) < 0.2 {
          points.truncate(points.len().saturating_sub(rng.range(0.0, 4.0) as usize));
        }
        for _ in 0..1 + rng.range(0.0, 3.0) as usize {
          let (x, y) = points.last().map_or((100.0, 100.0), |p| (p.x, p.y));
          let (dx, dy) = match rng.range(0.0, 1.0) {
            r if r < 0.25 => (0.0, 0.0),
            _ => (rng.range(-scale, scale), rng.range(-scale, scale)),
          };
          points.push(InkPoint::with_pressure(x + dx, y + dy, rng.range(0.0, 1.0)));
        }
        let s = stroke(&points);
        let mut expected = whole(&s, straight);
        crate::owners::link_strokes(&mut expected);
        let old = wet.shapes.clone();
        let (actual, unchanged) = wet.linked(&s, straight);
        assert_eq!(actual[..unchanged], old[..unchanged], "seed {seed}, step {step}");
        assert_eq!(actual, expected, "seed {seed}, step {step}");
      }
    }
  }

  #[test]
  fn a_sub_grid_pause_uses_the_same_knots_as_the_lift() {
    let pts = [(0., 0.), (24., 12.), (23.999, 12.001), (24., 16.)].map(|(x, y)| InkPoint::new(x, y));
    let stored = stroke(&pts.map(InkPoint::canonical));
    for straight in [false, true] {
      let mut wet = WetCurve::default();
      for i in 1..pts.len() {
        wet.shapes(&stroke(&pts[..i]), straight);
      }
      assert_eq!(wet.shapes(&stroke(&pts), straight), whole(&stored, straight));
    }
  }

  #[test]
  fn only_the_end_of_a_long_stroke_is_worked_out_again() {
    let points: Vec<_> = (0..600)
      .map(|i| i as f32 * 0.3)
      .map(|a| InkPoint::new(a * 20.0, 40.0 * a.sin()))
      .collect();
    let mut wet = WetCurve::default();
    wet.shapes(&stroke(&points[..500]), false);
    for n in 501..600 {
      wet.shapes(&stroke(&points[..n]), false);
      assert!(wet.worked_out <= 4, "{} samples", wet.worked_out);
    }
  }
}
