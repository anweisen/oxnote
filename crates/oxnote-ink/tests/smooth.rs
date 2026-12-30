//! What is drawn after the pen lifts (`Stroke::pieces`) against what it wrote: M18-8.

use oxnote_core::curve::Piece;
use oxnote_core::{InkPoint, Stroke, StrokeId};
use oxnote_ink::synthetic::handwriting;
use oxnote_ink::{InkStyle, PointerKind, Sample, StrokeBuilder};

/// The points drawn while the pen is down, and the stroke stored when it lifts.
fn write(samples: &[Sample]) -> (Vec<InkPoint>, Stroke) {
  let mut pen = StrokeBuilder::new(InkStyle::pen(), PointerKind::Pen);
  samples.iter().for_each(|s| pen.push(&[*s]));
  let wet = pen.wet().points.clone();
  (wet, pen.finish(StrokeId::new()).expect("samples"))
}

fn pieces(stroke: &Stroke) -> Vec<Piece> {
  let mut out = Vec::new();
  stroke.pieces(|p| out.push(*p));
  out
}

fn lines(points: &[InkPoint]) -> Vec<Piece> {
  let mut out = Vec::new();
  oxnote_core::curve::lines(&points.into(), |p| out.push(*p));
  out
}

/// The curve shown while the pen writes.
fn shown(points: &[InkPoint]) -> Vec<Piece> {
  let mut out = Vec::new();
  oxnote_core::curve::pieces(&points.into(), |p| out.push(*p));
  out
}

fn distance(line: &[Piece], p: [f32; 2]) -> f32 {
  line.iter().map(|l| l.nearest(p).1).fold(f32::INFINITY, f32::min)
}

/// Farthest that `a` gets from `b`.
fn farthest(a: &[Piece], b: &[Piece]) -> f32 {
  let places = a.iter().flat_map(|p| (0..=8).map(|i| p.at(i as f32 / 8.0)));
  places.map(|p| distance(b, p)).fold(0.0, f32::max)
}

#[test]
fn lift_keeps_the_curve_across_uneven_gaps() {
  let mut seed = 42u32;
  let mut next = || {
    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    seed >> 16
  };
  for i in 0..500 {
    let mut samples = vec![Sample::new(0., 0., 0)];
    for _ in 0..3 + next() % 6 {
      let a = samples.last().unwrap();
      let k = [0., 0.005, 0.05, 0.3, 1., 4., 12.][next() as usize % 7];
      let mut step = || k * ((next() % 5) as f32 - 2.);
      samples.push(Sample::new(a.x + step(), a.y + step(), 0));
    }
    if i % 2 == 0 {
      samples.iter_mut().for_each(|p| p.pressure = Some(0.5));
    }
    let (wet, stroke) = write(&samples);
    let wet = shown(&wet.into_iter().map(InkPoint::canonical).collect::<Vec<_>>());
    let dry = pieces(&stroke);
    let d = farthest(&wet, &dry).max(farthest(&dry, &wet));
    assert!(d <= 0.2, "stroke {i} moves {d} pt: {samples:?}");
  }
}

#[test]
fn lift_checks_the_stored_grid() {
  let (_, stroke) = write(&[0., -8., -7.9, -7.8].map(|y| Sample::new(0., y, 0)));
  assert!(distance(&pieces(&stroke), [0., -8.]) <= 0.1);
}

fn direction(p: &Piece, end: bool) -> f32 {
  let (c, from, to) = (p.control(), p.a, p.b);
  let (a, b) = if end { (c, to) } else { (from, c) };
  (b[1] - a[1]).atan2(b[0] - a[0])
}

/// Corners between the pieces: in degrees, and how many points they stand out from a line without them.
fn corners(line: &[Piece]) -> Vec<(f32, f32)> {
  let line: Vec<_> = line.iter().filter(|p| p.a != p.b).collect();
  let turn = |w: &[&Piece]| {
    let d = direction(w[1], false) - direction(w[0], true);
    let d = d.sin().atan2(d.cos()).abs();
    let length = |p: &Piece| (p.b[0] - p.a[0]).hypot(p.b[1] - p.a[1]);
    (d.to_degrees(), length(w[0]).min(length(w[1])) * 0.5 * (d * 0.5).sin())
  };
  line.windows(2).map(turn).collect()
}

fn percentile(mut v: Vec<f32>, p: f32) -> f32 {
  v.sort_by(f32::total_cmp);
  v[((v.len() - 1) as f32 * p) as usize]
}

/// Letters 2 to 10 mm high, slow and fast.
fn letters() -> impl Iterator<Item = (u64, Vec<Sample>)> {
  let mm = oxnote_ink::mm_to_pt;
  let sizes = [mm(2.0), mm(4.0), mm(10.0)]
    .into_iter()
    .flat_map(|h| [1.0, 2.0].map(|speed| (h, speed)));
  sizes.flat_map(|(height, speed)| {
    // as many samples along a point of ink at every size
    let speed = speed * 8.0 / height;
    (0..60).map(move |n| (n, handwriting(n, (50.0, 50.0), height, speed)))
  })
}

#[test]
fn the_stroke_does_not_move_when_the_pen_lifts() {
  for (n, samples) in letters() {
    let (wet, stroke) = write(&samples);
    let (before, after) = (lines(&wet), pieces(&stroke));
    for p in &wet {
      let d = distance(&after, [p.x, p.y]);
      assert!(d <= 0.105, "stroke {n}: a sample is {d} pt beside the ink");
    }
    for p in &after {
      for i in 0..=4 {
        let d = distance(&before, p.at(i as f32 / 4.0));
        assert!(d <= 0.2, "stroke {n}: ink {d} pt beside the pen");
      }
    }
    let (first, last) = (wet[0].canonical(), wet[wet.len() - 1].canonical());
    let (a, b) = (after[0], after[after.len() - 1]);
    assert_eq!(([first.x, first.y], first.factor()), (a.a, a.factors[0]));
    assert_eq!(([last.x, last.y], last.factor()), (b.b, b.factors[1]));
  }
}

#[test]
fn the_width_does_not_change_when_the_pen_lifts() {
  for (n, samples) in letters() {
    let (wet, stroke) = write(&samples);
    let after = pieces(&stroke);
    // within the ink where it runs along itself, the place at that sample is not the nearest one: the best that fits
    for p in &wet {
      let near = after.iter().filter_map(|l| {
        let (t, d) = l.nearest([p.x, p.y]);
        // where the pen rested all its widths are drawn at one place
        let [a, b] = if l.a == l.b { l.factors } else { [l.factor_at(t); 2] };
        (d <= 0.105).then(|| (p.factor().clamp(a.min(b), a.max(b)) - p.factor()).abs())
      });
      let off = near.fold(f32::INFINITY, f32::min);
      // the tolerance and a bit: the nearest place is not quite the one the sample has on the stroke
      assert!(off <= 0.035, "stroke {n}: {off} of the width");
    }
  }
}

#[test]
fn loops_have_no_corners() {
  let round = letters().filter(|(n, _)| n % 4 != 3);
  let (turn, out): (Vec<_>, Vec<_>) = round.flat_map(|(_, s)| corners(&pieces(&write(&s).1))).unzip();
  let of = |v: &Vec<f32>| [0.5, 0.95, 0.99].map(|p| percentile(v.clone(), p));
  println!(
    "corners p50, p95, p99: {:.1?} degrees, standing out {:.4?} pt",
    of(&turn),
    of(&out)
  );
  assert!(of(&turn)[0] <= 1.0, "{:.1?} degrees", of(&turn));
  // a fifth of a pixel at 400 %
  assert!(of(&out)[1] <= 0.035, "{:.4?} pt", of(&out));
}

#[test]
fn corners_stay_corners() {
  let leg = |from: (f32, f32), to: (f32, f32)| {
    (0..20).map(move |i| {
      let t = i as f32 / 20.0;
      (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)
    })
  };
  let v = [(10.0, 10.0), (14.0, 30.0), (18.0, 10.0), (40.0, 10.0)];
  let path = v.windows(2).flat_map(|w| leg(w[0], w[1])).chain([v[3]]);
  let samples: Vec<_> = path
    .enumerate()
    .map(|(i, (x, y))| Sample::new(x, y, i as u32 * 5))
    .collect();
  let (_, stroke) = write(&samples);
  let line = pieces(&stroke);
  for (x, y) in v {
    assert!(distance(&line, [x, y]) <= 0.1, "({x}, {y}) is cut off");
  }
  // beside a corner the legs run straight on
  for w in v.windows(2) {
    for (x, y) in leg(w[0], w[1]) {
      assert!(distance(&line, [x, y]) <= 0.1, "({x}, {y}) is not on its leg");
    }
  }
  let sharp = corners(&line);
  assert!(
    sharp.iter().any(|c| c.0 > 60.0),
    "the corners are rounded off: {sharp:?}"
  );
}

#[test]
fn straight_lines_are_two_points() {
  let samples: Vec<_> = (0..200)
    .map(|i| Sample::new(10.0 + i as f32, 20.0 + i as f32 * 0.5, i * 5))
    .collect();
  let (_, stroke) = write(&samples);
  assert_eq!((stroke.points.len(), stroke.fit_to_curve), (2, false));
}

/// A sample far from the next one, even 5,000 pt: the curve stays the one that was shown, without points in between.
#[test]
fn a_leap_stays_as_it_was_shown() {
  for leap in [80.0f32, 5_000.0] {
    let at = [
      (0.0, 0.0),
      (1.0, 0.0),
      (2.0, 0.0),
      (2.0, leap),
      (3.0, leap),
      (4.0, leap + 0.5),
      (60.0, leap + 1.0),
      (60.5, leap + 5.0),
    ];
    let samples: Vec<_> = (0..8).map(|i| Sample::new(at[i].0, at[i].1, i as u32 * 8)).collect();
    let (wet, stroke) = write(&samples);
    assert!(stroke.points.len() <= samples.len());
    let (before, after) = (shown(&wet), pieces(&stroke));
    let off = farthest(&after, &before).max(farthest(&before, &after));
    // the grid of the stored points and the way pieces are cut count more on such a way
    assert!(off <= 0.1 + leap * 1e-5, "leap {leap}: {off} pt");
  }
}

/// A rapid 3-sample pressure spike stays within the width tolerance after canonicalization.
#[test]
fn rapid_pressure_spike_keeps_width() {
  let samples = [
    Sample::with_pressure(0.0, 0.0, 0.0, 0),
    Sample::with_pressure(0.4, 0.0, 1.0, 5),
    Sample::with_pressure(0.8, 0.0, 0.0, 10),
    Sample::with_pressure(10.0, 5.0, 0.0, 20),
    Sample::with_pressure(20.0, 0.0, 0.0, 30),
  ];
  let (wet, stroke) = write(&samples);
  let after = pieces(&stroke);
  for p in &wet {
    let near = after.iter().filter_map(|l| {
      let (t, d) = l.nearest([p.x, p.y]);
      let [a, b] = if l.a == l.b { l.factors } else { [l.factor_at(t); 2] };
      (d <= 0.105).then(|| (p.factor().clamp(a.min(b), a.max(b)) - p.factor()).abs())
    });
    let off = near.fold(f32::INFINITY, f32::min);
    assert!(off <= 0.03, "width error {off} at {p:?}");
  }
}

/// A long pause at one place with varying pressure collapses instead of storing thousands of redundant points.
#[test]
fn pressure_pause_collapses() {
  let samples: Vec<_> = (0..5_000)
    .map(|i| Sample::with_pressure(100.0, 100.0, 0.5 + 0.45 * (i as f32 * 0.9).sin(), i * 5))
    .collect();
  let (_, stroke) = write(&samples);
  assert!(stroke.points.len() <= 8, "pause kept {} points", stroke.points.len());
}

/// A mouse gives few places for a fast stroke: tying the curve to the lines between them took more points than those.
#[test]
fn a_fast_stroke_stores_no_more_points_than_samples() {
  for step in [1.0, 2.0, 3.0] {
    let at = |i: u32| (i as f32 * step, (i as f32 * step * 0.1).sin() * 12.0);
    let samples: Vec<_> = (0..=(120.0 / step) as u32)
      .map(|i| Sample::new(at(i).0, at(i).1, i * 8))
      .collect();
    let (_, stroke) = write(&samples);
    assert!(
      stroke.points.len() <= samples.len(),
      "{step} pt apart: {} points of {} samples",
      stroke.points.len(),
      samples.len()
    );
  }
}

/// A curve has to be tied down on both sides of every corner: up to seven times the pieces of the straight line.
#[test]
fn hatching_is_no_more_to_draw_than_its_legs() {
  for step in [0.5, 1.0, 2.0, 4.0, 25.0] {
    // legs of 20 pt
    let n = (20.0 / step as f32).ceil() as u32;
    let samples: Vec<_> = (0..=20 * n)
      .map(|i| {
        let (leg, t) = (i / n, (i % n) as f32 / n as f32);
        let down = if leg.is_multiple_of(2) { t } else { 1.0 - t };
        Sample::new((leg as f32 + t) * 6.0, down * 20.0, i * 5)
      })
      .collect();
    let (wet, stroke) = write(&samples);
    let drawn = pieces(&stroke).len();
    if step > 2.0 {
      // so few samples that the curve shown between them is another shape than the legs: it stays
      assert!(drawn <= shown(&wet).len() && stroke.points.len() <= samples.len());
      continue;
    }
    assert!(
      drawn <= 32 && stroke.points.len() <= 33,
      "{step}: {drawn} pieces, {} points",
      stroke.points.len()
    );
  }
}

/// Points of all [`letters`] as they were stored before M18-8: a polyline within 0.1 pt.
const POINTS_BEFORE: usize = 6_724;
/// And the lines between them, each an instance to draw.
const PIECES_BEFORE: usize = POINTS_BEFORE - 360;

#[test]
fn no_more_points_or_pieces_than_before() {
  let strokes: Vec<_> = letters().map(|(_, s)| write(&s).1).collect();
  let points: usize = strokes.iter().map(|s| s.points.len()).sum();
  let drawn: usize = strokes.iter().map(|s| pieces(s).len()).sum();
  println!("{points} points, before {POINTS_BEFORE}; {drawn} pieces, before {PIECES_BEFORE}");
  assert!(points <= POINTS_BEFORE && drawn <= PIECES_BEFORE);
}

/// The letters of the page that frame times are measured on, as thousands of them are drawn. Every span that one piece
/// cannot follow takes two, so points alone do not tell.
#[test]
fn a_page_of_letters_is_no_more_to_draw_than_before() {
  /// Lines that they were drawn as before M18-8.
  const BEFORE: usize = 48_362;
  let strokes: Vec<_> = (0..3200)
    .map(|n| write(&handwriting(n, (20.0, 20.0), 8.0, 1.0)).1)
    .collect();
  let drawn: usize = strokes.iter().map(|s| pieces(s).len()).sum();
  println!("{drawn} pieces for 3200 letters, before {BEFORE}");
  assert!(drawn <= BEFORE, "{drawn} pieces");
}

/// Curves as a finger draws them, 16 ms between samples, the slowest and the fastest: raw samples have visible corners.
fn fast_strokes() -> Vec<(String, Vec<Sample>)> {
  let mut out = Vec::new();
  for step in [2.0f32, 6.0, 12.0, 20.0, 35.0] {
    for (name, at) in [
      (
        "circle",
        (|w, s| (60.0 + 40.0 * (w / 40.0f32).cos(), 60.0 + s * (w / 40.0f32).sin())) as fn(f32, f32) -> (f32, f32),
      ),
      ("wave", |w, s| (w * 0.8, 100.0 + s * (w / 30.0).sin())),
      ("loops", |w, s| {
        (w * 0.2 + 25.0 * (w / 30.0).cos(), 100.0 + s * 0.6 * (w / 30.0).sin())
      }),
      ("corner", |w, s| (w * 0.7, 100.0 + (w * 0.7 - 80.0).abs() * s / 40.0)),
      ("line", |w, _| (w, 20.0 + w * 0.3)),
    ] {
      let n = ((240.0 / step) as u32).max(5);
      let samples = (0..=n).map(|i| {
        let (x, y) = at(i as f32 * step, 40.0);
        // touch screens report thirds of a point
        Sample::new((x * 4.0).round() / 4.0, (y * 4.0).round() / 4.0, 16 * i)
      });
      out.push((format!("{name}, {step} pt apart"), samples.collect()));
    }
  }
  out
}

/// The curve of a fast stroke is the same before and after the lift, with no more points than samples.
#[test]
fn fast_strokes_do_not_change_when_the_finger_lifts() {
  for kind in [PointerKind::Touch, PointerKind::Pen] {
    for (name, samples) in fast_strokes() {
      let mut finger = StrokeBuilder::new(InkStyle::pen(), kind);
      samples.iter().for_each(|s| finger.push(&[*s]));
      assert!(finger.wet().curve);
      let mut wet = finger.wet().points.clone();
      let stroke = finger.finish(StrokeId::new()).unwrap();
      // smoothing lets the end trail behind the finger until it lifts
      let end = samples.last().unwrap();
      let last = wet.last_mut().unwrap();
      (last.x, last.y) = (end.x, end.y);
      let (before, after) = (shown(&wet), pieces(&stroke));
      let off = [farthest(&before, &after), farthest(&after, &before)];
      println!(
        "{kind:?} {name}: {} of {} points, {off:.3?} pt",
        stroke.points.len(),
        samples.len()
      );
      assert!(off[0].max(off[1]) <= 0.1 + 0.01, "{kind:?} {name}: {off:?}");
      assert!(stroke.points.len() <= samples.len());
    }
  }
}

/// A half circle in a quarter of a second: the samples have corners of 11 degrees, the ink has none, wet or dry.
#[test]
fn a_fast_finger_draws_round() {
  let mut finger = StrokeBuilder::new(InkStyle::pen(), PointerKind::Touch);
  let samples: Vec<_> = (0..=16)
    .map(|i| {
      let t = i as f32 * std::f32::consts::PI / 16.;
      Sample::new(60. + 40. * t.cos(), 60. + 40. * t.sin(), 16 * i)
    })
    .collect();
  samples.iter().for_each(|s| finger.push(&[*s]));
  let turn = |line: &[Piece]| percentile(corners(line).iter().map(|c| c.0).collect(), 0.5);
  let raw: Vec<_> = samples.iter().map(|s| InkPoint::new(s.x, s.y)).collect();
  assert!(turn(&lines(&raw)) > 10. && turn(&lines(&finger.wet().points)) > 10.);
  assert!(turn(&shown(&finger.wet().points)) < 0.1);
  assert!(turn(&pieces(&finger.finish(StrokeId::new()).unwrap())) < 0.1);
}
