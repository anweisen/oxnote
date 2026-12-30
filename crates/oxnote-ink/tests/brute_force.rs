//! The spatial index and lasso against brute force on random strokes.

use std::collections::BTreeSet;

use oxnote_core::{Color, InkPoint, InkTool, Point, Rect, Stroke, StrokeId};
use oxnote_ink::{StrokeIndex, lasso_selects, stroke_hits_segment};

struct Rng(u64);

impl Rng {
  fn next(&mut self) -> u64 {
    self.0 ^= self.0 << 13;
    self.0 ^= self.0 >> 7;
    self.0 ^= self.0 << 17;
    self.0
  }

  fn f(&mut self, lo: f32, hi: f32) -> f32 {
    lo + (self.next() >> 40) as f32 / (1u64 << 24) as f32 * (hi - lo)
  }
}

fn random_stroke(rng: &mut Rng) -> Stroke {
  let (mut x, mut y) = (rng.f(0.0, 400.0), rng.f(0.0, 400.0));
  let n = 1 + (rng.next() % 40) as usize;
  let pressure = rng.next() & 1 == 0;
  let points = (0..n)
    .map(|_| {
      x += rng.f(-6.0, 6.0);
      y += rng.f(-6.0, 6.0);
      let p = InkPoint {
        pressure: pressure.then(|| rng.f(0.0, 1.0)),
        ..InkPoint::new(x, y)
      };
      p.canonical()
    })
    .collect();
  Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: rng.f(0.5, 8.0),
    fit_to_curve: rng.next() & 1 == 0,
    flat_ends: false,
    points,
  }
}

fn grid(p: Point) -> Point {
  let c = InkPoint::new(p.x, p.y).canonical();
  Point::new(c.x, c.y)
}

#[test]
fn index_hits_equal_brute_force() {
  let mut rng = Rng(0x1234_5678_9abc_def1);
  let strokes: Vec<(Stroke, Point)> = (0..800)
    .map(|_| {
      let origin = Point::new((rng.next() % 50) as f32, (rng.next() % 50) as f32 - 25.0);
      (random_stroke(&mut rng), origin)
    })
    .collect();
  let mut index = StrokeIndex::new();
  for (i, (s, o)) in strokes.iter().enumerate() {
    index.insert(i, s, *o);
  }
  let mut removed = BTreeSet::new();
  let mut hits = 0;
  for round in 0..3000 {
    if round % 20 == 0 {
      let k = (rng.next() % strokes.len() as u64) as usize;
      index.remove(k);
      removed.insert(k);
    }
    let a = grid(Point::new(rng.f(-20.0, 480.0), rng.f(-40.0, 440.0)));
    let b = match round % 3 {
      0 => a,
      _ => grid(Point::new(a.x + rng.f(-30.0, 30.0), a.y + rng.f(-30.0, 30.0))),
    };
    let r = rng.f(0.0, 6.0);
    let got: BTreeSet<usize> = index.hit_segment(a, b, r).into_iter().collect();
    let want: BTreeSet<usize> = strokes
      .iter()
      .enumerate()
      .filter(|(i, (s, o))| !removed.contains(i) && stroke_hits_segment(s, *o, a, b, r))
      .map(|(i, _)| i)
      .collect();
    assert_eq!(got, want, "round {round}");
    hits += got.len();
  }
  assert!(hits > 1000, "{hits}");
}

#[test]
fn lasso_candidates_cover_brute_force() {
  let mut rng = Rng(77);
  let strokes: Vec<Stroke> = (0..500).map(|_| random_stroke(&mut rng)).collect();
  let mut index = StrokeIndex::new();
  for (i, s) in strokes.iter().enumerate() {
    index.insert(i, s, Point::ZERO);
  }
  let mut selected = 0;
  for _ in 0..200 {
    let (cx, cy, r) = (rng.f(0.0, 400.0), rng.f(0.0, 400.0), rng.f(5.0, 120.0));
    let poly: Vec<Point> = (0..24)
      .map(|i| {
        let a = i as f32 / 24.0 * std::f32::consts::TAU;
        let rr = r * rng.f(0.6, 1.0);
        Point::new(cx + a.cos() * rr, cy + a.sin() * rr)
      })
      .collect();
    let bounds = Rect::bounding(poly.iter().copied()).unwrap();
    let got: BTreeSet<usize> = index
      .in_rect(bounds)
      .into_iter()
      .filter(|&i| lasso_selects(&poly, &strokes[i], Point::ZERO))
      .collect();
    let want: BTreeSet<usize> = (0..strokes.len())
      .filter(|&i| lasso_selects(&poly, &strokes[i], Point::ZERO))
      .collect();
    assert_eq!(got, want);
    selected += got.len();
  }
  assert!(selected > 100, "{selected}");
}

#[test]
fn lasso_fraction_threshold() {
  let line = |n_in: usize, n_out: usize| Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 1.0,
    fit_to_curve: false,
    flat_ends: false,
    points: (0..n_in)
      .map(|i| InkPoint::new(1.0 + i as f32, 5.0))
      .chain((0..n_out).map(|i| InkPoint::new(20.0 + i as f32, 5.0)))
      .collect(),
  };
  let square = [
    Point::new(0.0, 0.0),
    Point::new(15.0, 0.0),
    Point::new(15.0, 10.0),
    Point::new(0.0, 10.0),
  ];
  assert!(lasso_selects(&square, &line(6, 4), Point::ZERO));
  assert!(!lasso_selects(&square, &line(5, 4), Point::ZERO));
  assert!(!lasso_selects(&square, &line(6, 4), Point::new(30.0, 0.0)));
}
