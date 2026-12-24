#[path = "../../../testdata/legacy-ink/mod.rs"]
mod fixture;

use oxnote_core::Point;
use oxnote_ink::{radius, stroke_hits_point};

#[test]
fn legacy_widths_and_hits() {
  let mut store = fixture::legacy();
  let ink = fixture::ink(&store);
  assert_eq!(oxnote_store::SNAPSHOT_FORMAT, 13);
  assert!(store.write_snapshot().unwrap());
  let mut cache = store.cache().unwrap().clone();
  let path = format!("v4/{}/index.bin", store.device());
  let mut index = cache.files()[&path].clone();
  index[4..8].copy_from_slice(&4u32.to_le_bytes());
  let split = index.len() - 32;
  let hash = oxnote_core::ContentHash::of(&index[..split]);
  index[split..].copy_from_slice(&hash.0);
  cache.put(&path, index);
  let mut rebuilt = oxnote_store::Store::open_with_cache(store.storage().clone(), cache, store.device()).unwrap();
  assert!(!rebuilt.cache_warm());
  assert!(rebuilt.warnings().iter().any(|w| w.message.contains("another format")));
  assert_eq!(fixture::ink(&rebuilt), ink);
  assert!(rebuilt.write_snapshot().unwrap());
  let warm = oxnote_store::Store::open_with_cache(
    rebuilt.storage().clone(),
    rebuilt.cache().unwrap().clone(),
    rebuilt.device(),
  )
  .unwrap();
  assert!(warm.cache_warm());
  let ink = fixture::ink(&warm);
  assert_eq!(ink, fixture::ink(&rebuilt));

  let widths: &[&[f32]] = &[&[5., 2., 8., 14.], &[8.; 4], &[8.; 4], &[5.], &[5., 2., 8., 14.]];
  assert_eq!(ink.strokes.len(), widths.len());
  for (s, row) in ink.strokes.iter().zip(widths) {
    assert_eq!(s.points.len(), row.len());
    for (p, &w) in s.points.iter().zip(*row) {
      assert_eq!(2. * radius(s.width, oxnote_ink::point_factor(&p)), w);
      assert!(stroke_hits_point(s, Point::default(), Point::new(p.x, p.y), 0.));
      assert!(!stroke_hits_point(s, Point::default(), Point::new(p.x, p.y + 16.), 0.));
    }
  }
}
