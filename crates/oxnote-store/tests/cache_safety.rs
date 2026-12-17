//! The snapshot cache is an optimisation, never a source of lost data: damaged or missing files, failed writes and
//! other processes sharing the cache folder (M14-1 review round 1).

mod common;

use std::io;
use std::sync::{Arc, Mutex};

use common::*;
use oxnote_core::{BlockId, PageId, SectionId};
use oxnote_store::{FsStorage, MemoryStorage, Op, Storage, Store};
use uuid::Uuid;

/// A cache that can refuse writes after a budget, flip a byte in what it reads from some paths, and log reads.
#[derive(Clone, Default)]
struct Faulty {
  inner: MemoryStorage,
  /// Writes (replace, rename, create, append, remove) allowed before every further one fails; `None`: no limit.
  writes_left: Option<usize>,
  refused: bool,
  /// Reads of paths containing this come back damaged.
  corrupt: Option<String>,
  reads: Arc<Mutex<Vec<String>>>,
}

impl Faulty {
  fn over(inner: MemoryStorage) -> Self {
    Faulty {
      inner,
      ..Faulty::default()
    }
  }

  fn write(&mut self) -> io::Result<()> {
    match &mut self.writes_left {
      Some(0) => {
        self.refused = true;
        Err(io::Error::other("disk full"))
      }
      Some(n) => {
        *n -= 1;
        Ok(())
      }
      None => Ok(()),
    }
  }

  fn reads_of(&self, part: &str) -> usize {
    self.reads.lock().unwrap().iter().filter(|p| p.contains(part)).count()
  }
}

impl Storage for Faulty {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    self.inner.list(dir)
  }

  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.reads.lock().unwrap().push(path.to_string());
    let mut data = self.inner.read_from(path, offset)?;
    if let (Some(part), Some(bytes)) = (&self.corrupt, &mut data)
      && path.contains(part.as_str())
      && !bytes.is_empty()
    {
      let mid = bytes.len() / 2;
      bytes[mid] ^= 0x40;
    }
    Ok(data)
  }

  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.inner.len(path)
  }

  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.write()?;
    self.inner.append(path, data)
  }

  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.write()?;
    self.inner.create_new(path, data)
  }

  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.write()?;
    self.inner.replace(path, data)
  }

  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    self.write()?;
    self.inner.rename(from, to)
  }

  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.write()?;
    self.inner.remove(path)
  }
}

/// A section with `n` pages of one ink block each.
fn ink_pages<S: Storage, C: Storage>(store: &mut Store<S, C>, n: usize) -> Vec<(PageId, BlockId)> {
  let s = SectionId::new();
  let mut ops = vec![create_section(s, "a0", "s")];
  let mut out = Vec::new();
  for (i, k) in oxnote_store::keys_between(None, None, n).unwrap().iter().enumerate() {
    let p = PageId::new();
    let block = ink_block((0..20).map(|j| stroke(j as f32)).collect());
    out.push((p, block.id));
    ops.push(create_page(p, s, k, &format!("page {i}")));
    ops.push(Op::CreateBlock {
      page: p,
      pos: "a0".into(),
      block,
    });
  }
  store.apply(ops, 1).unwrap();
  out
}

fn add_stroke(block: BlockId, x: f32) -> Op {
  Op::AddStrokes {
    block,
    strokes: vec![stroke(x)],
    after: None,
    revive: false,
  }
}

fn full_replay<C: Storage>(store: &Store<MemoryStorage, C>) -> Store<MemoryStorage> {
  Store::open(store.storage().clone(), store.device()).unwrap()
}

fn page_file(cache: &MemoryStorage, page: PageId) -> String {
  let part = format!("pages/{}.", page.0);
  cache.files().keys().find(|k| k.contains(&part)).unwrap().clone()
}

fn flip_byte(cache: &mut MemoryStorage, path: &str) {
  let mut bytes = cache.files()[path].clone();
  let mid = bytes.len() / 2;
  bytes[mid] ^= 0x40;
  cache.put(path, bytes);
}

fn cache_warnings(warnings: &[oxnote_store::Warning]) -> Vec<String> {
  warnings
    .iter()
    .filter(|w| w.path.contains("snapshot cache") || w.message.contains("snapshot cache"))
    .map(ToString::to_string)
    .collect()
}

fn block_count(nb: &oxnote_core::Notebook) -> usize {
  nb.pages().map(|p| p.blocks.len()).sum()
}

#[test]
fn damaged_page_file_is_never_left_out_silently() {
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 3);
  a.write_snapshot().unwrap();
  let mut cache = a.cache().unwrap().clone();
  let path = page_file(&cache, pages[1].0);
  flip_byte(&mut cache, &path);
  let mut b = Store::open_with_cache(a.storage().clone(), cache, device(1)).unwrap();
  let short = b.notebook();
  if short != a.notebook() {
    assert!(
      !cache_warnings(&b.warnings()).is_empty(),
      "notebook() left out a page without a warning ({} of 3 blocks)",
      block_count(&short)
    );
  }
  assert_eq!(b.materialize().unwrap(), a.notebook());
  assert_eq!(b.notebook(), a.notebook());
  assert!(b.warnings().iter().any(|w| w.message.contains("rebuilt from the logs")));
}

#[test]
fn processes_sharing_a_device_cache_dir_keep_their_pages() {
  let root = std::env::temp_dir().join(format!("oxnote-shared-cache-{}", Uuid::new_v4().simple()));
  let folder = root.join("nb");
  let cache_dir = root.join("cache");
  std::fs::create_dir_all(&folder).unwrap();
  let mut w = Store::create(FsStorage::new(&folder), NOTEBOOK, device(7)).unwrap();
  let pages = ink_pages(&mut w, 3);
  let open = || Store::open_with_cache(FsStorage::new(&folder), FsStorage::new(&cache_dir), Uuid::nil()).unwrap();
  // process A reads with no room for pages, so they move to the cache
  let mut a = open();
  a.set_page_cache_budget(0);
  a.pin_page(None).unwrap();
  w.apply(vec![add_stroke(pages[1].1, 99.0)], 2).unwrap();
  // process B, same device id and cache folder, does the same after another device wrote
  let mut b = open();
  b.set_page_cache_budget(0);
  b.pin_page(None).unwrap();
  for (name, s) in [("a", &a), ("b", &b)] {
    for (p, _) in &pages {
      assert!(s.read_page(*p).unwrap().is_some(), "{name}: page {p:?}");
    }
    assert_eq!(block_count(&s.notebook()), 3, "{name}");
    assert!(cache_warnings(&s.warnings()).is_empty(), "{name}: {:?}", s.warnings());
  }
  let full = Store::open(FsStorage::new(&folder), device(9)).unwrap();
  assert_eq!(
    b.read_page(pages[1].0).unwrap().unwrap().blocks,
    full.page_data(pages[1].0).unwrap().blocks
  );
  // a snapshot by B does not take A's pages away
  b.write_snapshot().unwrap();
  assert_eq!(block_count(&a.notebook()), 3);
  assert!(cache_warnings(&a.warnings()).is_empty(), "{:?}", a.warnings());
  // each process removes its own moved-out pages when it ends
  drop(a);
  drop(b);
  let staged = cache_dir.join(format!("v4/{}/staged", Uuid::nil()));
  let left: Vec<_> = std::fs::read_dir(&staged)
    .map(|d| d.map(|e| e.unwrap().path()).collect())
    .unwrap_or_default();
  assert!(left.is_empty(), "{left:?}");
  std::fs::remove_dir_all(&root).ok();
}

#[test]
fn stale_staged_dirs_go_at_snapshot_time() {
  let mut a = replica(device(1));
  ink_pages(&mut a, 2);
  let now = std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .unwrap()
    .as_secs();
  let dir = format!("v4/{}/staged", device(1));
  let old = format!("{dir}/1-{}/x.bin", Uuid::new_v4().simple());
  let legacy = format!("{dir}/{}.bin", Uuid::new_v4());
  let live = format!("{dir}/{now}-{}/x.bin", Uuid::new_v4().simple());
  for path in [&old, &legacy, &live] {
    a.cache_mut().unwrap().put(path, b"x".to_vec());
  }
  a.write_snapshot().unwrap();
  let files = a.cache().unwrap().files();
  assert!(!files.contains_key(&old) && !files.contains_key(&legacy));
  assert!(files.contains_key(&live), "another running process's pages stay");
}

#[test]
fn damaged_staged_page_during_a_rebuild_replays_in_memory() {
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 600);
  // later ops on early pages, so pages moved out during the replay are read back
  for (_, b) in pages.iter().take(50) {
    a.apply(vec![add_stroke(*b, 7.0)], 2).unwrap();
  }
  a.write_snapshot().unwrap();
  let mut inner = a.cache().unwrap().clone();
  let bad = page_file(&inner, pages[1].0);
  inner.put(&bad, b"junk".to_vec());
  let mut cache = Faulty::over(inner);
  cache.corrupt = Some("/staged/".into());
  let mut b = Store::open_with_cache(a.storage().clone(), cache, device(1)).unwrap();
  b.set_page_cache_budget(0);
  b.load_page(pages[1].0).unwrap();
  assert_eq!(b.materialize().unwrap(), a.notebook());
}

#[test]
fn snapshot_after_a_partial_rename_rebuilds_instead_of_failing() {
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 3);
  a.write_snapshot().unwrap();
  let mut b = Store::open_with_cache(a.storage().clone(), Faulty::over(a.cache().unwrap().clone()), device(1)).unwrap();
  b.set_page_cache_budget(0);
  b.pin_page(Some(pages[0].0)).unwrap();
  b.apply(vec![add_stroke(pages[1].1, 50.0), add_stroke(pages[2].1, 60.0)], 2)
    .unwrap();
  b.pin_page(Some(pages[0].0)).unwrap();
  assert_eq!(b.loaded_page_count(), 1);
  // the first staged page moves, the second does not
  b.cache_mut().unwrap().writes_left = Some(1);
  assert!(b.write_snapshot().is_err());
  b.cache_mut().unwrap().writes_left = None;
  b.write_snapshot().unwrap();
  let full = full_replay(&b);
  assert_eq!(b.notebook(), full.notebook());
  let c = Store::open_with_cache(b.storage().clone(), b.cache().unwrap().inner.clone(), device(1)).unwrap();
  assert!(c.cache_warm());
  assert_eq!(c.notebook(), full.notebook());
}

#[test]
fn rebuild_on_page_load_trims_to_the_budget() {
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 40);
  a.write_snapshot().unwrap();
  let mut cache = a.cache().unwrap().clone();
  let path = page_file(&cache, pages[1].0);
  flip_byte(&mut cache, &path);
  let mut b = Store::open_with_cache(a.storage().clone(), cache, device(1)).unwrap();
  b.set_page_cache_budget(0);
  b.load_page(pages[1].0).unwrap();
  assert!(!b.cache_warm());
  assert!(b.loaded_page_count() <= 1, "{} pages loaded", b.loaded_page_count());
  assert!(b.page_data(pages[1].0).is_some());
  assert_eq!(b.notebook(), a.notebook());
}

#[test]
fn local_blocks_read_the_blocks_file_once() {
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 3);
  a.write_snapshot().unwrap();
  let cache = Faulty::over(a.cache().unwrap().clone());
  let mut b = Store::open_with_cache(a.storage().clone(), cache, device(1)).unwrap();
  b.pin_page(Some(pages[0].0)).unwrap();
  for i in 0..3 {
    let block = oxnote_core::Block::new(oxnote_core::Point::new(i as f32, 0.0), text("new"));
    b.apply(
      vec![Op::CreateBlock {
        page: pages[0].0,
        pos: format!("b{i}"),
        block,
      }],
      2,
    )
    .unwrap();
  }
  assert_eq!(b.cache().unwrap().reads_of("/blocks."), 1);
  assert_eq!(b.notebook(), full_replay(&b).notebook());
}

/// A store whose snapshot holds three pages, with a changed page in memory, a changed page moved out and a new block.
fn snapshot_scenario() -> Store<MemoryStorage, Faulty> {
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 3);
  a.write_snapshot().unwrap();
  let mut b = Store::open_with_cache(a.storage().clone(), Faulty::over(a.cache().unwrap().clone()), device(1)).unwrap();
  b.set_page_cache_budget(0);
  b.pin_page(Some(pages[0].0)).unwrap();
  b.apply(vec![add_stroke(pages[1].1, 50.0)], 2).unwrap();
  b.pin_page(Some(pages[0].0)).unwrap();
  let block = oxnote_core::Block::new(oxnote_core::Point::new(1.0, 1.0), text("new"));
  b.apply(
    vec![
      add_stroke(pages[0].1, 70.0),
      Op::CreateBlock {
        page: pages[0].0,
        pos: "b0".into(),
        block,
      },
    ],
    3,
  )
  .unwrap();
  b
}

#[test]
fn write_snapshot_failing_at_any_step_keeps_a_usable_snapshot() {
  let mut steps = 0;
  for n in 0..64 {
    let mut b = snapshot_scenario();
    let full = full_replay(&b);
    b.cache_mut().unwrap().writes_left = Some(n);
    let result = b.write_snapshot();
    let refused = b.cache().unwrap().refused;
    // a crash right here: the cache as it is plus the logs
    let crashed = Store::open_with_cache(b.storage().clone(), b.cache().unwrap().inner.clone(), device(1)).unwrap();
    assert_eq!(crashed.notebook(), full.notebook(), "crash after {n} writes");
    assert_eq!(crashed.op_count(), full.op_count());
    // the same session tries again
    b.cache_mut().unwrap().writes_left = None;
    b.write_snapshot().unwrap();
    let c = Store::open_with_cache(b.storage().clone(), b.cache().unwrap().inner.clone(), device(1)).unwrap();
    assert!(c.cache_warm(), "after {n} writes: {:?}", c.warnings());
    assert_eq!(c.notebook(), full.notebook(), "retry after {n} writes");
    assert_eq!(b.notebook(), full.notebook());
    if !refused {
      assert!(result.is_ok());
      steps = n;
      break;
    }
  }
  assert!(steps >= 4, "pages, staged, blocks and index are written: {steps}");
}

#[test]
fn failed_staged_write_keeps_the_page_in_memory() {
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 3);
  a.write_snapshot().unwrap();
  let mut b = Store::open_with_cache(a.storage().clone(), Faulty::over(a.cache().unwrap().clone()), device(1)).unwrap();
  b.set_page_cache_budget(0);
  b.pin_page(Some(pages[0].0)).unwrap();
  b.apply(vec![add_stroke(pages[1].1, 50.0)], 2).unwrap();
  b.cache_mut().unwrap().writes_left = Some(0);
  b.pin_page(Some(pages[0].0)).unwrap();
  assert!(b.page_data(pages[1].0).is_some(), "the changed page stays");
  assert!(
    b.warnings().iter().any(|w| w.message.contains("page kept in memory")),
    "{:?}",
    b.warnings()
  );
  let full = full_replay(&b);
  assert_eq!(b.notebook(), full.notebook());
  b.cache_mut().unwrap().writes_left = None;
  b.pin_page(Some(pages[0].0)).unwrap();
  assert!(b.page_data(pages[1].0).is_none());
  assert_eq!(b.notebook(), full.notebook());
}

#[test]
fn prefetched_pages_are_refused_once_out_of_date() {
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 3);
  a.write_snapshot().unwrap();
  let read = |s: &Store<MemoryStorage>, p: PageId| {
    let (path, hash) = s.prefetch_spec(p).unwrap();
    let bytes = s.cache().unwrap().files()[&path].clone();
    assert!(Store::<MemoryStorage>::decode_cached_page(&bytes, oxnote_core::ContentHash::of(b"other")).is_none());
    Store::<MemoryStorage>::decode_cached_page(&bytes, hash).unwrap()
  };
  // the page changed (and moved out) after it was read
  let mut b = restart(&a);
  b.set_page_cache_budget(0);
  let early = read(&b, pages[1].0);
  b.apply(vec![add_stroke(pages[1].1, 50.0)], 2).unwrap();
  b.pin_page(None).unwrap();
  b.insert_prefetched_page(pages[1].0, early.clone());
  assert!(b.page_data(pages[1].0).is_none());
  assert_eq!(b.notebook(), full_replay(&b).notebook());
  // a snapshot was written after it was read
  b.write_snapshot().unwrap();
  b.insert_prefetched_page(pages[1].0, early);
  assert!(b.page_data(pages[1].0).is_none());
  // the store was rebuilt from the logs after it was read
  let mut c = restart(&b);
  c.set_page_cache_budget(1 << 30);
  let early = read(&c, pages[2].0);
  let mut cache = c.cache().unwrap().clone();
  let path = page_file(&cache, pages[0].0);
  flip_byte(&mut cache, &path);
  *c.cache_mut().unwrap() = cache;
  c.load_page(pages[0].0).unwrap();
  assert!(!c.cache_warm());
  let rebuilt = c.page_data(pages[2].0).map(|d| d.blocks.clone());
  c.insert_prefetched_page(pages[2].0, early);
  assert_eq!(c.page_data(pages[2].0).map(|d| d.blocks.clone()), rebuilt);
  assert_eq!(c.notebook(), full_replay(&c).notebook());
  // a current one is taken
  c.write_snapshot().unwrap();
  let mut d = restart(&c);
  let fresh = read(&d, pages[2].0);
  d.insert_prefetched_page(pages[2].0, fresh);
  assert!(d.page_data(pages[2].0).is_some());
}

#[test]
fn open_without_a_cache_keeps_every_page() {
  let mut a = replica(device(1));
  ink_pages(&mut a, 5);
  let mut b =
    Store::<MemoryStorage, MemoryStorage>::open_with_optional_cache(a.storage().clone(), None, device(1)).unwrap();
  b.set_page_cache_budget(0);
  b.pin_page(None).unwrap();
  assert_eq!(b.loaded_page_count(), 5);
  assert!(b.cache().is_none() && !b.needs_snapshot());
  assert!(!b.write_snapshot().unwrap());
  assert_eq!(b.materialize().unwrap(), a.notebook());
  let c = Store::open_with_optional_cache(a.storage().clone(), Some(a.cache().unwrap().clone()), device(1)).unwrap();
  assert_eq!(c.notebook(), a.notebook());
}
