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

// A second hand, written independently of the one the constants were first tuned on: noise per sample or as a slow
// wobble in px, uneven speed, ends that overshoot or stop short.

type Curve = Box<dyn Fn(f64) -> Vec2 + Sync>;
type Paths = Vec<Curve>;

struct Hand(u64);

impl Hand {
  fn new(seed: u64) -> Self {
    let mut hand = Self(0x9E37_79B9_7F4A_7C15 ^ (seed * 7919 + 13));
    hand.range(0., 1.);
    hand
  }

  fn range(&mut self, a: f64, b: f64) -> f64 {
    self.0 ^= self.0 << 13;
    self.0 ^= self.0 >> 7;
    self.0 ^= self.0 << 17;
    a + (b - a) * (self.0 >> 11) as f64 / (1u64 << 53) as f64
  }

  fn normal(&mut self) -> f64 {
    (-2. * (1. - self.range(0., 1.)).ln()).sqrt() * self.range(0., TAU).cos()
  }

  fn within(&mut self, reach: f64) -> Vec2 {
    vec2(self.range(-reach, reach), self.range(-reach, reach))
  }

  /// `spacing` is the usual distance between samples; `white` noise is independent per sample.
  fn draw(&mut self, paths: &Paths, noise: f64, white: bool, spacing: f64) -> Vec<InkPoint> {
    let mut points: Vec<InkPoint> = Vec::new();
    let (mut wobble, mut clock) = (vec2(0., 0.), 0.);
    let mut put = |hand: &mut Self, p: Vec2, noise: f64| {
      wobble = wobble * 0.9 + vec2(hand.normal(), hand.normal()) * 0.436;
      let slow = vec2(wobble.x.clamp(-2., 2.), wobble.y.clamp(-2., 2.)) * (noise * 0.5);
      points.push(InkPoint {
        t_ms: Some(clock as u32),
        ..ink(p + if white { hand.within(noise) } else { slow })
      });
      clock += hand.range(3., 5.);
    };
    for path in paths {
      let ideal: Vec<_> = (0..=200).map(|i| path(i as f64 / 200.)).collect();
      let along = distances(&ideal);
      let length = along[200];
      let (waves, phase) = (self.range(1., 3.), self.range(0., TAU));
      let mut s = 0.;
      while s < length {
        let i = along.partition_point(|&d| d <= s).clamp(1, 200);
        let k = (s - along[i - 1]) / (along[i] - along[i - 1]).max(1e-12);
        put(self, ideal[i - 1] + (ideal[i] - ideal[i - 1]) * k, noise);
        let q = s / length;
        let edge = (q.min(1. - q) * 8.).clamp(0.2, 1.);
        s += spacing * edge * (1. + 0.5 * (waves * TAU * q + phase).sin());
      }
    }
    let rest = paths[paths.len() - 1](1.);
    for _ in 0..self.range(30., 60.) as usize {
      put(self, rest, noise.min(1.5));
    }
    points
  }
}

fn lines(vertices: &[Vec2]) -> Paths {
  let sides = vertices.windows(2).map(|w| (w[0], w[1]));
  sides
    .map(|(a, b)| Box::new(move |t: f64| a + (b - a) * t) as _)
    .collect()
}

fn bow(center: Vec2, u: Vec2, v: Vec2, from: f64, sweep: f64) -> Curve {
  Box::new(move |t| center + u * (from + sweep * t).cos() + v * (from + sweep * t).sin())
}

/// What a person would draw for `name`, about `size` across, never quite right.
fn sloppy(name: &str, size: f64, hand: &mut Hand) -> Paths {
  let tilt = unit(hand.range(0., TAU));
  let zero = vec2(0., 0.);
  match name {
    "line" => {
      let sag = hand.range(-0.02, 0.02) * size;
      vec![Box::new(move |t| vec2(t * size, sag * (PI * t).sin()).turned(tilt))]
    }
    "angle" => lines(&[zero, vec2(size, 0.), vec2(size, size * 0.7)].map(|p| p.turned(tilt))),
    "rectangle" => {
      let (w, h) = (size, size * hand.range(0.45, 0.9));
      let [a, b, c, d] = [zero, vec2(w, 0.), vec2(w, h), vec2(0., h)].map(|p| p + hand.within(0.02 * size));
      let end = a + vec2(hand.range(-0.02, 0.02), hand.range(-0.06, 0.05)) * size;
      lines(&[a, b, c, d, end])
    }
    "triangle" => {
      let [a, b, c] = [0., 1., 2.].map(|i| unit(TAU * i / 3. + hand.range(-0.25, 0.25)).turned(tilt) * (0.55 * size));
      lines(&[a, b, c, a + (a - c) * hand.range(-0.05, 0.06)])
    }
    "circle" | "ellipse" => {
      let flat = if name == "circle" {
        hand.range(0.94, 1.)
      } else {
        hand.range(0.45, 0.75)
      };
      let (from, sweep, drift) = (
        hand.range(0., TAU),
        TAU + hand.range(-0.35, 0.5),
        hand.range(-0.05, 0.05),
      );
      let round = bow(zero, tilt * 0.5, tilt.normal() * (0.5 * flat), from, sweep);
      vec![Box::new(move |t| round(t) * (size * (1. + drift * (t - 0.5))))]
    }
    "arc" => vec![bow(
      zero,
      tilt * (0.5 * size),
      tilt.normal() * (0.5 * size),
      0.,
      hand.range(1.2, 3.8),
    )],
    _ => unreachable!("{name}"),
  }
}

/// One letter per segment: L for a line, C for a circular and E for an elliptic arc, B for a cubic; then o if closed.
fn kinds(shape: &Shape) -> String {
  let kind = |s: &Segment| match s.kind {
    SegmentKind::Line => 'L',
    SegmentKind::Arc { u, v, .. } if (u.len() - v.len()).abs() < 1e-6 * u.len() => 'C',
    SegmentKind::Arc { .. } => 'E',
    SegmentKind::Cubic { .. } => 'B',
  };
  let closed = shape.closed.then_some('o');
  shape.segments.iter().map(kind).chain(closed).collect()
}

const SHAPES: [(&str, &str); 7] = [
  ("line", "L"),
  ("angle", "LL"),
  ("rectangle", "LLLLo"),
  ("triangle", "LLLo"),
  ("circle", "Co"),
  ("ellipse", "Eo"),
  ("arc", "C"),
];

/// Digits, letters and a cloud made of arcs and lines, 1.4 high (the cloud 2.2), that share parts with shapes.
fn glyphs() -> Vec<(&'static str, Paths)> {
  let bend = |x: f64, y: f64, rx: f64, ry: f64, from: f64, to: f64| -> Paths {
    let (from, sweep) = (from.to_radians(), (to - from).to_radians());
    vec![bow(vec2(x, y), vec2(rx, 0.), vec2(0., ry), from, sweep)]
  };
  let lines = |points: &[(f64, f64)]| lines(&points.iter().map(|&(x, y)| vec2(x, y)).collect::<Vec<_>>());
  let puff = |i: usize| {
    let at = 360. / 7. * i as f64;
    let center = unit(at.to_radians());
    bend(center.x, 0.7 * center.y, 0.45, 0.4, at - 75., at + 75.)
  };
  let glyphs = vec![
    (
      "2",
      vec![
        bend(0.5, 0.35, 0.4, 0.35, 180., 390.),
        lines(&[(0.85, 0.52), (0.1, 1.4), (0.95, 1.4)]),
      ],
    ),
    (
      "3",
      vec![
        bend(0.4, 0.35, 0.4, 0.35, 200., 440.),
        bend(0.4, 1.05, 0.45, 0.38, 280., 510.),
      ],
    ),
    (
      "5",
      vec![
        lines(&[(0.8, 0.), (0.15, 0.), (0.1, 0.6)]),
        bend(0.4, 0.95, 0.42, 0.42, 225., 500.),
      ],
    ),
    (
      "6",
      vec![
        bend(0.8, 0.8, 0.75, 0.8, 270., 180.),
        bend(0.42, 1., 0.37, 0.37, 180., -170.),
      ],
    ),
    (
      "9",
      vec![bend(0.4, 0.4, 0.38, 0.38, 0., -360.), lines(&[(0.78, 0.4), (0.7, 1.4)])],
    ),
    (
      "e",
      vec![
        lines(&[(0.1, 0.5), (0.85, 0.45)]),
        bend(0.48, 0.5, 0.4, 0.45, -5., -310.),
      ],
    ),
    (
      "a",
      vec![
        bend(0.4, 0.5, 0.4, 0.45, -30., -350.),
        lines(&[(0.78, 0.45), (0.8, 0.95), (1., 0.9)]),
      ],
    ),
    (
      "J",
      vec![lines(&[(0.6, 0.), (0.6, 1.)]), bend(0.3, 1., 0.3, 0.3, 0., 170.)],
    ),
    (
      "D",
      vec![lines(&[(0., 0.), (0., 1.4)]), bend(0., 0.7, 0.8, 0.7, 90., -90.)],
    ),
    (
      "B",
      vec![
        lines(&[(0., 1.4), (0., 0.)]),
        bend(0., 0.35, 0.6, 0.35, -90., 90.),
        bend(0., 1.05, 0.7, 0.35, -90., 90.),
      ],
    ),
    (
      "U",
      vec![
        lines(&[(0., 0.), (0., 0.8)]),
        bend(0.35, 0.8, 0.35, 0.4, 180., 0.),
        lines(&[(0.7, 0.8), (0.7, 0.)]),
      ],
    ),
    ("cloud", (0..7).map(puff).collect()),
  ];
  let joined = |(name, parts): (_, Vec<Paths>)| (name, parts.into_iter().flatten().collect());
  glyphs.into_iter().map(joined).collect()
}

/// A glyph `size` px high (the letters' x height is 1), a little slanted and stretched.
fn write(glyph: &Paths, size: f64, hand: &mut Hand) -> Vec<InkPoint> {
  let (slant, stretch) = (hand.range(-0.25, 0.1), hand.range(0.85, 1.15));
  let place = |p: Vec2| vec2(p.x * stretch - slant * p.y, p.y) * (size / 1.4);
  let placed = glyph.iter().map(|path| {
    let ideal: Vec<_> = (0..=200).map(|i| place(path(i as f64 / 200.))).collect();
    Box::new(move |t: f64| ideal[(t * 200.).round() as usize]) as _
  });
  hand.draw(&placed.collect(), 0.8, false, 2.)
}

/// Share in % of strokes recognised as drawn and as something else.
fn rates(right: &str, runs: u64, stroke: impl Fn(u64) -> Vec<InkPoint> + Sync) -> (u64, u64, String) {
  let (mut ok, mut other) = (0, std::collections::BTreeMap::<String, u64>::new());
  for seed in 0..runs {
    match fit(&stroke(seed), 2., 1.).as_ref().map(kinds) {
      Some(kinds) if kinds == right => ok += 1,
      Some(kinds) => *other.entry(kinds).or_default() += 1,
      None => {}
    }
  }
  (
    ok * 100 / runs,
    other.values().sum::<u64>() * 100 / runs,
    format!("{other:?}"),
  )
}

#[test]
fn dense_and_noisy_strokes_fit() {
  for (size, noise, white, spacing) in [
    (60., 1., true, 1.2),
    (150., 1., true, 1.2),
    (150., 2., true, 1.2),
    (150., 3., false, 1.2),
    (150., 2., true, 4.),
    (400., 3., true, 1.2),
    (400., 1., false, 4.),
  ] {
    for (name, right) in SHAPES {
      let (ok, wrong, how) = rates(right, 100, |seed| {
        let mut hand = Hand::new(seed);
        let paths = sloppy(name, size, &mut hand);
        hand.draw(&paths, noise, white, spacing)
      });
      assert!(
        ok >= 85 && wrong <= 10,
        "{name} {size} px, noise {noise} {white} every {spacing}: {ok} % right, {how}"
      );
    }
  }
}

/// Averaging away the noise must not average away the ink: fast shading leaves few samples per swing.
#[test]
fn fast_shading_stays() {
  for per_swing in [2.3, 3., 3.7, 4., 5., 9.] {
    for height in [0.05, 0.1, 0.2, 0.4] {
      for size in [60., 200.] {
        for seed in 0..20 {
          let mut noise = Noise(seed);
          let n = ((8 + seed) as f64 * per_swing) as usize;
          let points: Vec<_> = (0..n)
            .map(|i| {
              let swing = (TAU * i as f64 / per_swing).sin();
              let jitter = vec2(noise.next(), noise.next()) * 0.3;
              ink(vec2(i as f64 / n as f64, height * swing) * size + jitter)
            })
            .collect();
          rejected(&format!("shading {per_swing} {height} {size}"), &points);
        }
      }
    }
  }
}

#[test]
fn a_noisy_oval_is_no_patchwork() {
  for (noise, spacing) in [(3., 4.), (2., 1.2), (3., 1.2)] {
    for name in ["circle", "ellipse"] {
      for seed in 0..300 {
        let mut hand = Hand::new(seed);
        let paths = sloppy(name, 60., &mut hand);
        let shape = fit(&hand.draw(&paths, noise, false, spacing), 2., 1.);
        if let Some(shape) = shape.filter(|shape| shape.closed && shape.segments.len() > 2) {
          let curves = shape.segments.iter().filter(|s| s.kind != SegmentKind::Line).count();
          assert!(curves < 2, "{name} {seed}: {}", kinds(&shape));
        }
      }
    }
  }
}

#[test]
fn a_small_wobbly_circle_is_no_ellipse() {
  let (ok, wrong, how) = rates("Co", 300, |seed| {
    let mut hand = Hand::new(seed);
    let paths = sloppy("circle", 60., &mut hand);
    hand.draw(&paths, 3., false, 4.)
  });
  assert!(ok >= 75 && wrong <= 5, "{ok} % right, {how}");
}

#[test]
fn small_letters_with_curves_stay() {
  for (name, glyph) in glyphs() {
    for size in [20., 30., 40.] {
      let (_, fits, how) = rates("", 100, |seed| write(&glyph, size, &mut Hand::new(seed)));
      // At 30 px the hook of a J is 13 px wide and passes for a short line.
      let allowed = if name == "J" { 12 } else { 0 };
      assert!(fits <= allowed, "{name} at {size}: {how}");
    }
  }
}

#[test]
fn curved_shapes_of_sixty_pixels_fit() {
  let half_disc: Paths = vec![
    Box::new(|t| vec2(60. * t, 30.)),
    bow(vec2(30., 30.), vec2(30., 0.), vec2(0., 30.), 0., -PI),
  ];
  let wave: Paths = vec![Box::new(|t| vec2(60. * t, 10. * (t * TAU).sin()))];
  let bump: Paths = vec![
    Box::new(|t| vec2(40. * t, 0.)),
    bow(vec2(55., 0.), vec2(15., 0.), vec2(0., 15.), PI, PI),
  ];
  let sector: Paths = vec![
    Box::new(|t| vec2(50. * t, 0.)),
    bow(vec2(0., 0.), vec2(50., 0.), vec2(0., 50.), 0., FRAC_PI_2),
    Box::new(|t| vec2(0., 50. - 50. * t)),
  ];
  for (name, paths) in [
    ("half disc", half_disc),
    ("wave", wave),
    ("bump", bump),
    ("sector", sector),
  ] {
    let (_, fits, how) = rates("", 100, |seed| Hand::new(seed).draw(&paths, 0.8, false, 2.));
    assert!(fits >= 90, "{name}: {fits} {how}");
  }
}

#[test]
fn a_single_line_turns_about_the_point_where_the_pen_came_down() {
  // The far end moves by 14, 42 and 52 px.
  for (length, drawn, snaps) in [(160., 5., true), (800., 3., true), (1000., 3., false)] {
    let start = vec2(37., 21.);
    for seed in 0..10 {
      let end = start + unit(f64::to_radians(drawn)) * length;
      let points = polyline(&[start, end], 0., seed);
      let shape = fitted(&points);
      let [line] = shape.segments[..] else {
        panic!("{shape:?}")
      };
      assert_eq!(line.start, position(&points[0]));
      assert_eq!(line.start.y == line.end.y, snaps, "{length} {line:?}");
      assert!((line.end.x - end.x).abs() < 1.);
    }
  }
}

/// Turning a side about its middle moves the corners half as far, but only up to the same limit on screen.
#[test]
fn long_sides_stay_as_drawn_when_the_corner_would_jump() {
  for (length, snaps) in [(800., true), (1300., false)] {
    let corner = unit(f64::to_radians(5.)) * length;
    let points = polyline(&[vec2(0., 0.), corner, corner + vec2(0., length)], 0., 3);
    for zoom in [0.5, 1., 4.] {
      let shape = fit(&scaled(&points, zoom), 2., zoom).expect("fits");
      assert_eq!(shape.segments.len(), 2);
      let first = &shape.segments[0];
      assert_eq!(first.start.y == first.end.y, snaps, "{length} at {zoom}: {first:?}");
    }
  }
}

#[test]
#[ignore = "table: cargo test --release -p oxnote-ink shape::tests::recognition_table -- --ignored --nocapture"]
fn recognition_table() {
  const RUNS: u64 = 300;
  let header = SHAPES.map(|(name, _)| format!("{name:>9}")).concat();
  let row = |what: String, stroke: &(dyn Fn(&str, u64) -> Vec<InkPoint> + Sync)| {
    let cells = std::thread::scope(|scope| {
      let cell = |(name, right)| scope.spawn(move || rates(right, RUNS, |seed| stroke(name, seed)));
      SHAPES.map(cell).map(|cell| cell.join().expect("rates"))
    });
    let cells = cells.map(|(ok, wrong, _)| format!("{:>9}", format!("{ok}/{wrong}")));
    eprintln!("{what:34}{}", cells.concat());
  };
  eprintln!("right/wrong in %, the rest stays ink\n{:34}{header}", "");
  for size in [60., 100., 150., 400.] {
    for sway in [0.01, 0.02, 0.03] {
      row(format!("first hand, {size} px, sway {sway}"), &|name, seed| {
        let paths = sloppy(name, size, &mut Hand::new(seed));
        let paths: Vec<Path> = paths.iter().map(|path| path.as_ref() as Path).collect();
        draw(&paths, sway * size, 60, seed as u32)
      });
    }
  }
  for (spacing, white) in [(4., false), (1.2, false), (4., true), (1.2, true)] {
    for size in [60., 150., 400.] {
      for noise in [1., 2., 3.] {
        let kind = if white { "white" } else { "slow" };
        row(
          format!("second, {size} px, {kind} {noise}, every {spacing}"),
          &|name, seed| {
            let mut hand = Hand::new(seed);
            let paths = sloppy(name, size, &mut hand);
            hand.draw(&paths, noise, white, spacing)
          },
        );
      }
    }
  }
  eprintln!("glyphs that became a shape, in % per height in px");
  for (name, glyph) in glyphs() {
    let cells = [20., 30., 40., 60., 85., 120., 170.].map(|size| {
      let (_, fits, how) = rates("", 200, |seed| write(&glyph, size, &mut Hand::new(seed)));
      format!("{size}: {fits} {}", if fits > 0 { how } else { String::new() })
    });
    eprintln!("{name:6} {}", cells.join("  "));
  }
}
