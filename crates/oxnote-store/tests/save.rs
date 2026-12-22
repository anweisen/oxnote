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
  let blocks: Vec<_> = page.blocks.iter().map(|b| b.id).collect();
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
  let worker = std::thread::spawn(move || job.write());
  let saved = worker.join().unwrap();
  let end = std::time::Instant::now();
  store.finish_snapshot(saved).unwrap();
  let finish = end.elapsed();
  assert!(!store.needs_snapshot());
  eprintln!("capture {capture:?} finish {finish:?} total {:?}", start.elapsed());
  // the first edit while a job holds the page copies the blocks it touches
  let add = |block, x| Op::AddStrokes {
    block,
    strokes: vec![common::stroke(x)],
    after: None,
    revive: false,
  };
  store.apply(vec![add(blocks[0], 1.)], 2).unwrap();
  let job = store.prepare_snapshot().unwrap();
  let start = std::time::Instant::now();
  store.apply(vec![add(blocks[0], 2.)], 3).unwrap();
  let one = start.elapsed();
  let start = std::time::Instant::now();
  let everywhere = blocks.iter().map(|b| add(*b, 3.)).collect();
  store.apply(everywhere, 4).unwrap();
  let all = start.elapsed();
  store.finish_snapshot(job.write()).unwrap();
  assert!(store.needs_snapshot());
  eprintln!(
    "edit during a save: one stroke {one:?}, one in each of {} blocks {all:?}",
    blocks.len()
  );
  // `all` is over 8 ms (M14-6): it copies every block of the page
  assert!(capture.max(finish).max(one) < std::time::Duration::from_millis(8));
  drop(store);
  std::fs::remove_dir_all(dir).unwrap();
}
