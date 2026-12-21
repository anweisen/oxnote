//! Builder output for synthetic sample streams as JSON snapshots (`cargo insta review` after an intended change).

use oxnote_core::StrokeId;
use oxnote_ink::{InkStyle, PointerKind, Sample, StrokeBuilder};

/// Feeds `events` (one slice per input event) and returns the stored stroke without its random id.
fn build(style: InkStyle, kind: PointerKind, events: &[Vec<Sample>]) -> serde_json::Value {
  let mut b = StrokeBuilder::new(style, kind);
  for e in events {
    b.push(e);
  }
  let stroke = b.finish(StrokeId::new()).unwrap();
  let mut factors = Vec::new();
  oxnote_core::ink::packed::append_factors(&stroke.points, &mut factors);
  assert!(factors.is_empty());
  for p in stroke.points.iter() {
    assert_eq!(
      oxnote_ink::point_factor(&p),
      p.pressure.map_or(1., oxnote_ink::pressure_width)
    );
    assert_eq!(p.width_factor, None);
  }
  let mut v = serde_json::to_value(stroke).unwrap();
  v.as_object_mut().unwrap().remove("id");
  v
}

/// 240 Hz samples in events of 4 coalesced samples, each event followed by 2 predicted ones.
fn pen_events(f: impl Fn(f32) -> (f32, f32, f32), n: u32) -> Vec<Vec<Sample>> {
  let sample = |i: u32, predicted| {
    let t = i as f32 / 240.0;
    let (x, y, p) = f(t);
    Sample {
      x,
      y,
      pressure: Some(p),
      tilt: Some(0.5),
      azimuth: Some(1.0),
      t_ms: 1000 + (t * 1000.0) as u32,
      predicted,
    }
  };
  (0..n)
    .step_by(4)
    .map(|i| {
      let mut e: Vec<Sample> = (i..(i + 4).min(n)).map(|j| sample(j, false)).collect();
      e.extend((i + 4..i + 6).map(|j| sample(j, true)));
      e
    })
    .collect()
}

#[test]
fn pen_line_with_pressure_ramp() {
  let events = pen_events(|t| (10.0 + t * 200.0, 20.0 + t * 50.0, (t * 2.0).min(1.0)), 120);
  snapshot(
    "pen_line_with_pressure_ramp",
    build(InkStyle::pen(), PointerKind::Pen, &events),
  );
}

#[test]
fn pen_loop() {
  let events = pen_events(
    |t| {
      let a = t * std::f32::consts::TAU * 1.5;
      (50.0 + a.cos() * 20.0 + t * 30.0, 50.0 + a.sin() * 12.0, 0.6)
    },
    160,
  );
  snapshot("pen_loop", build(InkStyle::pencil(), PointerKind::Pen, &events));
}

#[test]
fn mouse_zigzag_in_whole_pixels() {
  let events: Vec<Vec<Sample>> = (0..60u32)
    .map(|i| {
      let x = (i as f32 * 1.7 / 0.75).round() * 0.75;
      let y = (((i % 20) as f32 - 10.0).abs() * 2.0 / 0.75).round() * 0.75;
      vec![Sample::new(x, y, i * 8)]
    })
    .collect();
  snapshot(
    "mouse_zigzag_in_whole_pixels",
    build(InkStyle::highlighter(), PointerKind::Mouse, &events),
  );
}

#[test]
fn tap_is_a_dot() {
  let events = vec![
    vec![Sample::with_pressure(3.3, 4.4, 0.5, 7)],
    vec![Sample::with_pressure(3.3, 4.4, 0.5, 9)],
  ];
  snapshot("tap_is_a_dot", build(InkStyle::pen(), PointerKind::Pen, &events));
}

/// Sorted: serde_json's `preserve_order` may be on through feature unification (GPUI in oxnote-desktop).
fn snapshot(name: &str, v: serde_json::Value) {
  insta::with_settings!({ sort_maps => true }, {
    insta::assert_json_snapshot!(name, v);
  });
}
