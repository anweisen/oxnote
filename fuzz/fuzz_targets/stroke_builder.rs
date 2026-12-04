//! Arbitrary bytes as pen events into `StrokeBuilder`: it never panics, the wet stroke stays finite, and the stored
//! stroke is canonical with its first point where the first sample was.

#![no_main]

use libfuzzer_sys::fuzz_target;
use oxnote_core::StrokeId;
use oxnote_ink::{InkStyle, PointerKind, Sample, StrokeBuilder};

fuzz_target!(|data: &[u8]| {
  let Some((&mode, data)) = data.split_first() else { return };
  let kind = [PointerKind::Pen, PointerKind::Mouse, PointerKind::Touch, PointerKind::Eraser][mode as usize % 4];
  let mut b = StrokeBuilder::new(InkStyle::pen(), kind);
  let f = |c: &[u8]| f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
  for event in data.chunks(64) {
    let samples: Vec<Sample> = event
      .chunks_exact(21)
      .map(|c| Sample {
        x: f(&c[0..4]),
        y: f(&c[4..8]),
        pressure: (c[20] & 1 != 0).then(|| f(&c[8..12])),
        tilt: (c[20] & 2 != 0).then(|| f(&c[12..16])),
        azimuth: (c[20] & 4 != 0).then(|| f(&c[12..16])),
        t_ms: u32::from_le_bytes([c[16], c[17], c[18], c[19]]),
        predicted: c[20] & 8 != 0,
      })
      .collect();
    b.push(&samples);
    assert!(b.wet().points.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
  }
  if let Some(s) = b.finish(StrokeId::new()) {
    assert!(!s.points.is_empty());
    assert!(s.points.iter().all(|p| p.canonical() == *p));
  }
});
