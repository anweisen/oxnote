#[path = "../../../testdata/legacy-ink/mod.rs"]
mod fixture;
use oxnote_core::Point;
use oxnote_ink::{radius, stroke_hits_point};
#[test]
fn legacy_widths_and_hits() {
  let ink = fixture::ink(&fixture::legacy());
  let widths: &[&[f32]] = &[&[5., 2., 8., 14.], &[8.; 4], &[8.; 4], &[5.], &[5., 2., 8., 14.]];
  assert_eq!(ink.strokes.len(), widths.len());
  for (s, row) in ink.strokes.iter().zip(widths) {
    assert_eq!(s.points.len(), row.len());
    for (p, &w) in s.points.iter().zip(*row) {
      assert_eq!(2. * radius(s.width, p.pressure), w);
      assert!(stroke_hits_point(s, Point::default(), Point::new(p.x, p.y), 0.));
      assert!(!stroke_hits_point(s, Point::default(), Point::new(p.x, p.y + 16.), 0.));
    }
  }
}
