//! Release measurement of the two foreground steps of a desktop save.

mod common;

use oxnote_core::{NotebookId, synthetic};
use oxnote_store::{FsStorage, Op, Store};
use uuid::Uuid;

#[test]
#[ignore = "timing measurement, run in release"]
fn save_latency() {
  let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
  let mut store = Store::create(FsStorage::new(dir.join("book")), NotebookId::new(), Uuid::new_v4())
    .unwrap()
    .with_cache(FsStorage::new(dir.join("cache")));
  let page = synthetic::ink_page(synthetic::LARGE_STROKES);
  let section = oxnote_core::SectionId::new();
  store
    .apply(
      vec![
        common::create_section(section, "a0", "s"),
        common::create_page(page.id, section, "a0", "p"),
      ],
      0,
    )
    .unwrap();
  store
    .apply(
      page
        .blocks
        .into_iter()
        .enumerate()
        .map(|(i, block)| Op::CreateBlock {
          page: page.id,
          pos: i.to_string(),
          block,
        })
        .collect(),
      1,
    )
    .unwrap();
  assert!(store.page_data(page.id).is_some());
  let start = std::time::Instant::now();
  let job = store.prepare_snapshot().unwrap();
  let capture = start.elapsed();
  let worker = std::thread::spawn(move || job.write().unwrap());
  let saved = worker.join().unwrap();
  let end = std::time::Instant::now();
  store.finish_snapshot(saved);
  let finish = end.elapsed();
  eprintln!("capture {capture:?} finish {finish:?} total {:?}", start.elapsed());
  assert!(capture.max(finish) < std::time::Duration::from_millis(8));
  drop(store);
  std::fs::remove_dir_all(dir).unwrap();
}
