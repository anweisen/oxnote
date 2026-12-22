//! The snapshot cache is an optimisation, never a source of lost data: damaged or missing files, failed writes and
//! other processes sharing the cache folder (M14-1 review round 1).

mod common;

use std::io;
use std::sync::{Arc, Mutex};

use common::Flaky;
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
  /// When set, fail after writing this many complete lines of the next append.
  fail_after_lines: Option<usize>,
  fail_listing: Option<String>,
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
    if self.fail_listing.as_deref() == Some(dir) {
      return Err(io::Error::other("offline"));
    }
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
    if let Some(lines) = self.fail_after_lines.take() {
      for line in data.split_inclusive(|b| *b == b'\n').take(lines) {
        self.inner.append(path, line)?;
      }
      return Err(io::Error::other("disk full"));
    }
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
fn rebuild_on_page_load_trims_to_the_budget_once_the_page_is_pinned() {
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
  // nothing moves out in the middle of what the caller is doing
  assert!(b.page_data(pages[1].0).is_some());
  b.pin_page(Some(pages[1].0)).unwrap();
  assert_eq!(b.loaded_page_count(), 1);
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
  // the snapshot uses the blocks file read above
  b.write_snapshot().unwrap();
  assert_eq!(b.cache().unwrap().reads_of("/blocks."), 1);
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

// ---- review round 2

#[test]
fn own_log_healing_during_a_rebuild_continues_the_log() {
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 2);
  a.apply(vec![add_stroke(pages[0].1, 5.0)], 2).unwrap();
  a.write_snapshot().unwrap();
  let before = a.op_count();
  let mut cache = a.cache().unwrap().clone();
  let path = page_file(&cache, pages[1].0);
  flip_byte(&mut cache, &path);
  let own = format!("log/{}/00000000.jsonl", device(1));
  let folder = Flaky {
    inner: a.storage().clone(),
    fail: [own].into(),
    ..Flaky::default()
  };
  let mut b = Store::open_with_cache(folder, cache, device(1)).unwrap();
  assert!(!b.writable());
  b.storage_mut().fail.clear();
  // the rebuild reads the healed log before any refresh does
  b.load_page(pages[1].0).unwrap();
  b.refresh().unwrap();
  b.apply(vec![add_stroke(pages[1].1, 50.0)], 3).unwrap();
  b.apply(vec![add_stroke(pages[1].1, 60.0)], 4).unwrap();
  let fresh = Store::open(b.storage().inner.clone(), device(2)).unwrap();
  assert!(fresh.warnings().is_empty(), "{:?}", fresh.warnings());
  assert_eq!(fresh.op_count(), before + 2);
  assert_eq!(fresh.notebook(), b.materialize().unwrap());
}

/// A notebook too small to move pages out while replaying (< 512 ops), whose committed page 1 is damaged and whose
/// staged files never read back.
type Pages = Vec<(PageId, BlockId)>;

fn damaged_small_notebook() -> (Store<MemoryStorage>, Pages, Store<MemoryStorage, Faulty>) {
  damaged_notebook(0)
}

/// [`damaged_small_notebook`] with `filler` later ops, so a replay moves the damaged page out on the way.
fn damaged_notebook(filler: usize) -> (Store<MemoryStorage>, Pages, Store<MemoryStorage, Faulty>) {
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 5);
  if filler > 0 {
    let s = a.meta().pages[&pages[0].0].section;
    let ops = (0..filler)
      .map(|i| create_page(PageId::new(), s, &format!("b{i:04}"), "filler"))
      .collect();
    a.apply(ops, 2).unwrap();
  }
  a.write_snapshot().unwrap();
  let mut inner = a.cache().unwrap().clone();
  let bad = page_file(&inner, pages[1].0);
  inner.put(&bad, b"junk".to_vec());
  let mut cache = Faulty::over(inner);
  cache.corrupt = Some("/staged/".into());
  let mut b = Store::open_with_cache(a.storage().clone(), cache, device(1)).unwrap();
  b.set_page_cache_budget(0);
  b.pin_page(Some(pages[0].0)).unwrap();
  (a, pages, b)
}

#[test]
fn small_notebook_with_damaged_staged_files_keeps_working() {
  let (a, pages, mut b) = damaged_small_notebook();
  b.load_page(pages[1].0).unwrap();
  assert_eq!(
    b.page_data(pages[1].0).unwrap().blocks,
    a.read_page(pages[1].0).unwrap().unwrap().blocks
  );
  assert_eq!(b.materialize().unwrap(), a.notebook());
  // the rebuilt pages move out and do not read back: from then on every page stays in memory
  b.pin_page(Some(pages[0].0)).unwrap();
  assert_eq!(b.materialize().unwrap(), a.notebook());
  b.pin_page(Some(pages[0].0)).unwrap();
  assert_eq!(b.loaded_page_count(), 5);
  b.load_page(pages[3].0).unwrap();
  assert_eq!(b.materialize().unwrap(), a.notebook());

  let (a, pages, mut b) = damaged_small_notebook();
  assert_eq!(b.load_block(pages[1].1).unwrap(), Some(pages[1].0));
  assert_eq!(
    b.page_data(pages[1].0).unwrap().blocks,
    a.read_page(pages[1].0).unwrap().unwrap().blocks
  );

  let (a, _, mut b) = damaged_small_notebook();
  assert_eq!(b.materialize().unwrap(), a.notebook());
  assert_eq!(b.materialize().unwrap(), a.notebook());

  let (a, pages, mut b) = damaged_small_notebook();
  b.apply(vec![add_stroke(pages[1].1, 50.0)], 2).unwrap();
  b.pin_page(Some(pages[0].0)).unwrap();
  b.write_snapshot().unwrap();
  let full = full_replay(&b);
  assert_eq!(b.materialize().unwrap(), full.notebook());
  b.pin_page(Some(pages[2].0)).unwrap();
  assert_eq!(b.materialize().unwrap(), full.notebook());
  assert_ne!(full.notebook(), a.notebook());
}

#[test]
fn replay_falling_back_to_sorting_after_moving_pages_out() {
  let mut a = replica(device(1));
  a.set_segment_limit(4096);
  let pages = ink_pages(&mut a, 1);
  for i in 0..400 {
    a.apply(vec![add_stroke(pages[0].1, i as f32)], 2).unwrap();
  }
  let extra = ink_pages(&mut a, 200);
  // the last two segments swapped: a device's ops out of order across its files
  let mut folder = a.storage().clone();
  let mut segs: Vec<String> = folder
    .files()
    .keys()
    .filter(|k| k.ends_with(".jsonl"))
    .cloned()
    .collect();
  segs.sort();
  assert!(segs.len() >= 3, "{segs:?}");
  let n = segs.len();
  let (prev, last) = (
    folder.files()[&segs[n - 2]].clone(),
    folder.files()[&segs[n - 1]].clone(),
  );
  folder.put(&segs[n - 2], last);
  folder.put(&segs[n - 1], prev);
  let mut w = Store::open_with_cache(folder.clone(), MemoryStorage::new(), device(2)).unwrap();
  w.write_snapshot().unwrap();
  let mut cache = w.cache().unwrap().clone();
  let path = page_file(&cache, extra[0].0);
  flip_byte(&mut cache, &path);
  let mut b = Store::open_with_cache(folder.clone(), cache, device(2)).unwrap();
  b.set_page_cache_budget(0);
  b.load_page(extra[0].0).unwrap();
  let full = Store::open(folder, device(2)).unwrap();
  assert_eq!(b.materialize().unwrap(), full.notebook());
  assert_eq!(full.notebook(), a.notebook());
  b.write_snapshot().unwrap();
  assert!(!b.cache().unwrap().files().keys().any(|k| k.contains("/staged/")));
}

fn fs_cache() -> (std::path::PathBuf, Store<MemoryStorage>, Vec<(PageId, BlockId)>) {
  let root = std::env::temp_dir().join(format!("oxnote-staged-{}", Uuid::new_v4().simple()));
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 3);
  (root, a, pages)
}

fn set_age(path: &std::path::Path, secs: u64) {
  let when = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
  std::fs::File::options()
    .write(true)
    .open(path)
    .unwrap()
    .set_modified(when)
    .unwrap();
}

const DAYS_8: u64 = 8 * 24 * 60 * 60;

#[test]
fn staged_dir_in_use_survives_another_snapshot_whatever_its_name() {
  let (root, a, _) = fs_cache();
  let staged = root.join(format!("v4/{}/staged", device(1)));
  let live = staged.join(format!("1-{}", Uuid::new_v4().simple()));
  let crashed = staged.join(format!("1-{}", Uuid::new_v4().simple()));
  for dir in [&live, &crashed] {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("x.bin"), b"x").unwrap();
  }
  set_age(&crashed.join("x.bin"), DAYS_8);
  let mut b = Store::open_with_cache(a.storage().clone(), FsStorage::new(&root), device(1)).unwrap();
  b.write_snapshot().unwrap();
  assert!(live.join("x.bin").exists(), "a running process's pages stay");
  assert!(!crashed.exists(), "a crash's leftovers go");
  drop(b);
  std::fs::remove_dir_all(&root).ok();
}

#[test]
fn crashed_staged_dirs_of_any_device_go_at_open() {
  let (root, a, _) = fs_cache();
  let mut old = Vec::new();
  for d in [Uuid::nil(), device(5)] {
    let dir = root.join(format!(
      "v4/{d}/staged/{}-{}",
      9_999_999_999u64,
      Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("x.bin"), b"x").unwrap();
    set_age(&dir.join("x.bin"), DAYS_8);
    old.push(dir);
  }
  let b = Store::open_with_cache(a.storage().clone(), FsStorage::new(&root), Uuid::nil()).unwrap();
  for dir in &old {
    assert!(!dir.exists(), "{dir:?}");
  }
  drop(b);
  std::fs::remove_dir_all(&root).ok();
}

#[test]
fn reading_a_staged_page_keeps_its_folder_fresh() {
  let (root, a, pages) = fs_cache();
  let mut b = Store::open_with_cache(a.storage().clone(), FsStorage::new(&root), device(1)).unwrap();
  b.set_page_cache_budget(0);
  b.pin_page(Some(pages[0].0)).unwrap();
  b.apply(vec![add_stroke(pages[1].1, 50.0)], 2).unwrap();
  b.pin_page(Some(pages[0].0)).unwrap();
  let staged = root.join(format!("v4/{}/staged", device(1)));
  let dir = std::fs::read_dir(&staged).unwrap().next().unwrap().unwrap().path();
  let file = dir.join(format!("{}.bin", pages[1].0.0));
  set_age(&file, DAYS_8);
  b.load_page(pages[1].0).unwrap();
  let age = std::fs::metadata(&file).unwrap().modified().unwrap().elapsed().unwrap();
  assert!(age.as_secs() < 60, "{age:?}");
  drop(b);
  std::fs::remove_dir_all(&root).ok();
}

#[test]
fn staged_files_removed_by_another_process_are_rebuilt() {
  let (root, a, pages) = fs_cache();
  let mut b = Store::open_with_cache(a.storage().clone(), FsStorage::new(&root), device(1)).unwrap();
  b.set_page_cache_budget(0);
  b.pin_page(Some(pages[0].0)).unwrap();
  b.apply(vec![add_stroke(pages[1].1, 50.0)], 2).unwrap();
  b.pin_page(Some(pages[0].0)).unwrap();
  assert!(b.page_data(pages[1].0).is_none());
  std::fs::remove_dir_all(root.join(format!("v4/{}/staged", device(1)))).unwrap();
  b.load_page(pages[1].0).unwrap();
  let full = full_replay(&b);
  assert_eq!(
    b.page_data(pages[1].0).unwrap().blocks,
    full.page_data(pages[1].0).unwrap().blocks
  );
  assert_eq!(b.materialize().unwrap(), full.notebook());
  b.write_snapshot().unwrap();
  drop(b);
  std::fs::remove_dir_all(&root).ok();
}

#[test]
fn large_notebook_with_damaged_staged_files_keeps_working() {
  let (a, pages, mut b) = damaged_notebook(600);
  b.load_page(pages[1].0).unwrap();
  assert_eq!(
    b.page_data(pages[1].0).unwrap().blocks,
    a.read_page(pages[1].0).unwrap().unwrap().blocks
  );

  let (_, pages, mut b) = damaged_notebook(600);
  assert_eq!(b.load_block(pages[1].1).unwrap(), Some(pages[1].0));

  let (a, _, mut b) = damaged_notebook(600);
  assert_eq!(b.materialize().unwrap(), a.notebook());
  assert_eq!(b.materialize().unwrap(), a.notebook());
}

/// A second process on a device another one writes (M14-1 Task 4 review P2): it reads the cache but never writes it
/// or the log.
#[test]
fn read_only_store_never_writes() {
  let mut a = replica(device(1));
  let pages = ink_pages(&mut a, 6);
  a.write_snapshot().unwrap();
  // newer than the snapshot, so the reader's pages differ from their files
  a.apply(vec![add_stroke(pages[2].1, 70.0)], 2).unwrap();
  let mut cache = a.cache().unwrap().clone();
  cache.put(
    &format!("v4/{}/staged/1-{}/x.bin", device(9), Uuid::new_v4().simple()),
    b"old".to_vec(),
  );
  let (files, log) = (cache.files().clone(), a.storage().files().clone());

  let mut ro = Store::open_read_only(a.storage().clone(), Some(Faulty::over(cache)), device(1)).unwrap();
  assert!(ro.is_read_only());
  ro.set_page_cache_budget(0);
  ro.set_page_cache_limit(1);
  for (p, _) in &pages {
    ro.pin_page(Some(*p)).unwrap();
  }
  assert_eq!(ro.materialize().unwrap(), a.notebook());
  assert!(matches!(
    ro.apply(vec![add_stroke(pages[0].1, 80.0)], 3),
    Err(oxnote_store::StoreError::ReadOnly)
  ));
  assert!(ro.put_asset(b"new").is_err());
  assert!(!ro.write_snapshot().unwrap());
  assert_eq!(ro.cache().unwrap().inner.files(), &files, "the cache is untouched");
  assert_eq!(ro.storage().files(), &log, "the log is untouched");
  // what another process writes still shows
  a.apply(vec![add_stroke(pages[3].1, 90.0)], 4).unwrap();
  copy_files(a.storage(), ro.storage_mut());
  assert_eq!(ro.refresh().unwrap(), 1);
  assert_eq!(ro.materialize().unwrap(), a.notebook());
  assert_eq!(ro.cache().unwrap().inner.files(), &files);
}

#[test]
fn retry_after_failed_append_follows_only_persisted_operations() {
  for written in 0..=2 {
    let mut store = Store::create(Faulty::default(), NOTEBOOK, device(1)).unwrap();
    let a = create_section(SectionId::new(), "a0", "a");
    let b = create_section(SectionId::new(), "a1", "b");
    store.storage_mut().fail_after_lines = Some(written);
    assert!(store.apply(vec![a, b], 1).is_err());
    store
      .apply(vec![create_section(SectionId::new(), "a2", "retry")], 2)
      .unwrap();
    let reopened = Store::open(store.storage().inner.clone(), device(1)).unwrap();
    assert!(reopened.warnings().is_empty(), "{:?}", reopened.warnings());
    assert_eq!(reopened.notebook().sections().len(), written + 1);
    assert_eq!(store.notebook(), reopened.notebook());
  }
}

#[test]
fn retry_after_failed_append_leaves_remote_edits_for_refresh() {
  let mut store = Store::create(Faulty::default(), NOTEBOOK, device(1)).unwrap();
  store.storage_mut().fail_after_lines = Some(0);
  let edit = create_section(SectionId::new(), "a0", "local");
  assert!(store.apply(vec![edit.clone()], 1).is_err());
  let mut remote = replica(device(2));
  remote
    .apply(vec![create_section(SectionId::new(), "a1", "remote")], 1)
    .unwrap();
  copy_files(remote.storage(), &mut store.storage_mut().inner);
  store.apply(vec![edit], 2).unwrap();
  assert_eq!(store.refresh().unwrap(), 1);
}

#[test]
fn retry_after_failed_append_rechecks_unreadable_device_directory() {
  let mut store = Store::create(Faulty::default(), NOTEBOOK, device(1)).unwrap();
  store.storage_mut().fail_after_lines = Some(1);
  assert!(
    store
      .apply(vec![create_section(SectionId::new(), "a0", "persisted")], 1)
      .is_err()
  );
  let edit = create_section(SectionId::new(), "a1", "retry");
  store.storage_mut().fail_listing = Some(format!("log/{}", device(1)));
  assert!(store.apply(vec![edit.clone()], 2).is_err());
  store.storage_mut().fail_listing = None;
  store.apply(vec![edit], 3).unwrap();
  let reopened = Store::open(store.storage().inner.clone(), device(1)).unwrap();
  assert!(reopened.warnings().is_empty(), "{:?}", reopened.warnings());
  assert_eq!(reopened.notebook().sections().len(), 2);
}

#[test]
fn writable_open_removes_only_obsolete_cache_files() {
  let mut book = replica(device(1)).storage().clone();
  let mut cache = MemoryStorage::new();
  let dir = format!("v3/{}", device(1));
  let obsolete = [
    format!("{}.json", device(1)),
    format!("{dir}/index.bin"),
    format!("{dir}/blocks.0123456789abcdef.bin"),
    format!("{dir}/pages/{}.0123456789abcdef.bin", device(2)),
    format!("{dir}/staged/12-{}/{}.bin", device(3).simple(), device(4)),
  ];
  for path in &obsolete {
    book.put(path, vec![1]);
    cache.put(path, vec![1]);
  }
  for path in [
    "notes.json",
    "v8",
    "v3/other/index.bin",
    &format!("{dir}/pages/other.bin"),
    &format!("{dir}/blocks.notes.bin"),
    &format!("{dir}/staged/12-{}/other.bin", device(3).simple()),
  ] {
    cache.put(path, vec![1]);
  }
  let ro = Store::open_read_only(book.clone(), Some(cache.clone()), device(1)).unwrap();
  assert_eq!(ro.cache(), Some(&cache));
  let rw = Store::open_with_cache(book.clone(), cache.clone(), device(1)).unwrap();
  for path in obsolete {
    cache.remove(&path).unwrap();
  }
  assert_eq!(rw.cache(), Some(&cache));
  assert_eq!(rw.storage(), &book);
}

#[test]
fn edit_during_snapshot_stays_dirty_and_replays_over_the_saved_prefix() {
  let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
  let folder = FsStorage::new(root.join("book"));
  let cache = FsStorage::new(root.join("cache"));
  let mut store = Store::create(folder.clone(), NOTEBOOK, device(1))
    .unwrap()
    .with_cache(cache.clone());
  let open = || Store::open_with_cache(folder.clone(), cache.clone(), device(1)).unwrap();
  let pages = ink_pages(&mut store, 2);
  store.write_snapshot().unwrap();
  store.apply(vec![add_stroke(pages[0].1, 50.)], 2).unwrap();
  let job = store.prepare_snapshot().unwrap();
  let (go, wait) = std::sync::mpsc::channel();
  let worker = std::thread::spawn(move || {
    wait.recv().unwrap();
    job.write()
  });
  store.apply(vec![add_stroke(pages[0].1, 60.)], 3).unwrap();
  let expected = store.notebook();
  go.send(()).unwrap();
  store.finish_snapshot(worker.join().unwrap()).unwrap();
  assert!(store.needs_snapshot());
  assert_eq!(store.notebook(), expected);
  assert_eq!(Store::open(folder.clone(), device(1)).unwrap().notebook(), expected);
  let saved = open();
  assert!(saved.cache_warm() && saved.needs_snapshot());
  assert_eq!(saved.notebook(), expected);
  drop(saved);
  let job = store.prepare_snapshot().unwrap();
  store.finish_snapshot(job.write()).unwrap();
  assert!(!store.needs_snapshot());
  let saved = open();
  assert!(saved.cache_warm() && !saved.needs_snapshot());
  assert_eq!(saved.notebook(), expected);
  drop((saved, store));
  std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn interrupted_background_save_preserves_previous_index_and_staged_pages() {
  let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
  let folder = FsStorage::new(root.join("book"));
  let cache = FsStorage::new(root.join("cache"));
  let mut store = Store::create(folder.clone(), NOTEBOOK, device(1))
    .unwrap()
    .with_cache(cache.clone());
  let pages = ink_pages(&mut store, 2);
  store.write_snapshot().unwrap();
  let index = root.join(format!("cache/v4/{}/index.bin", device(1)));
  let old = std::fs::read(&index).unwrap();
  store.apply(vec![add_stroke(pages[0].1, 50.)], 2).unwrap();
  let expected = store.notebook();
  store.set_page_cache_budget(0);
  store.pin_page(None).unwrap();
  assert_eq!(store.loaded_page_count(), 0);
  let blocker = index.with_file_name(format!("index.bin.{}.tmp", std::process::id()));
  std::fs::create_dir(&blocker).unwrap();
  let failed = store.prepare_snapshot().unwrap().write();
  assert!(store.finish_snapshot(failed).is_err());
  assert_eq!(std::fs::read(&index).unwrap(), old);
  assert!(store.needs_snapshot());
  assert_eq!(store.notebook(), expected);
  drop(store);
  let reopened = Store::open_with_cache(folder, cache, device(1)).unwrap();
  assert!(reopened.cache_warm());
  assert_eq!(reopened.notebook(), expected);
  drop(reopened);
  std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn old_cache_cleanup_does_not_follow_links_to_the_notebook() {
  let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
  let book = FsStorage::new(root.join("book"));
  Store::create(book.clone(), NOTEBOOK, device(1)).unwrap();
  let foreign = book.root().join(device(1).to_string()).join("index.bin");
  std::fs::create_dir_all(foreign.parent().unwrap()).unwrap();
  std::fs::write(&foreign, b"keep").unwrap();
  let cache = FsStorage::new(root.join("cache"));
  std::fs::create_dir_all(cache.root()).unwrap();
  std::os::unix::fs::symlink(book.root(), cache.root().join("v3")).unwrap();
  drop(Store::open_with_cache(book, cache, device(1)).unwrap());
  assert_eq!(std::fs::read(foreign).unwrap(), b"keep");
  std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn loading_a_deleted_page_during_save_keeps_its_conflict_cleanup_dirty() {
  let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
  let mut store = Store::create(FsStorage::new(root.join("book")), NOTEBOOK, device(1))
    .unwrap()
    .with_cache(FsStorage::new(root.join("cache")));
  let id = ink_pages(&mut store, 1)[0].0;
  store.write_snapshot().unwrap();
  store.set_page_cache_budget(0);
  store.pin_page(None).unwrap();
  store.apply(vec![Op::DeletePage { id }], 2).unwrap();
  let job = store.prepare_snapshot().unwrap();
  store.pin_page(Some(id)).unwrap();
  store.finish_snapshot(job.write()).unwrap();
  assert!(store.needs_snapshot());
  drop(store);
  std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn abandoned_temporary_files_are_removed_and_those_in_use_stay() {
  let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
  let folder = FsStorage::new(root.join("book"));
  let cache = FsStorage::new(root.join("cache"));
  let mut store = Store::create(folder.clone(), NOTEBOOK, device(1))
    .unwrap()
    .with_cache(cache.clone());
  let pages = ink_pages(&mut store, 1);
  store.write_snapshot().unwrap();
  let put = |path: &str, abandoned: bool| {
    let path = cache.root().join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = std::fs::File::create(&path).unwrap();
    if abandoned {
      let then = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
      file.set_modified(then).unwrap();
    }
    path
  };
  let own = format!("v4/{}", device(1));
  let blob = format!("{}.0123456789abcdef.bin", pages[0].0.0);
  let names = |pid: u32| {
    [
      format!("{own}/pages/{blob}.{pid}.tmp"),
      format!("{own}/blocks.0123456789abcdef.bin.{pid}.tmp"),
      format!("{own}/index.bin.{pid}.tmp"),
    ]
  };
  // the second and third saves write in the background and in the foreground
  for (time, background) in [(2, true), (3, false)] {
    let gone = names(4242).map(|n| put(&n, true));
    let used: Vec<_> = names(4243)
      .iter()
      .chain(&names(std::process::id()))
      .map(|n| put(n, false))
      .collect();
    let foreign = [
      put(&format!("{own}/pages/notes.4242.tmp"), true),
      put(&format!("{own}/pages/{blob}.mine.tmp"), true),
      put(&format!("{own}/notes.tmp"), true),
    ];
    store.apply(vec![add_stroke(pages[0].1, 50.)], time).unwrap();
    if background {
      let saved = store.prepare_snapshot().unwrap().write();
      store.finish_snapshot(saved).unwrap();
    } else {
      store.write_snapshot().unwrap();
    }
    for path in gone {
      assert!(!path.exists(), "abandoned: {}", path.display());
    }
    // this process's own index file was renamed into place by the save itself
    for path in used
      .iter()
      .filter(|p| !p.ends_with(format!("index.bin.{}.tmp", std::process::id())))
    {
      assert!(path.exists(), "in use: {}", path.display());
    }
    for path in foreign {
      assert!(path.exists(), "foreign: {}", path.display());
    }
  }
  drop(store);
  // an old format's folder goes completely, unless a save still writes there
  let old = format!("v3/{}", device(2));
  put(&format!("{old}/pages/{blob}.4242.tmp"), true);
  put(&format!("{old}/index.bin.4242.tmp"), true);
  let used = put(&format!("v2/{}/index.bin.4243.tmp", device(2)), false);
  drop(Store::open_with_cache(folder, cache.clone(), device(1)).unwrap());
  assert!(!cache.root().join("v3").exists());
  assert!(used.exists());
  std::fs::remove_dir_all(root).unwrap();
}

/// Two pages saved, the first edited and moved out of memory.
fn with_a_staged_page(root: &std::path::Path) -> (Store<FsStorage, FsStorage>, Vec<(PageId, BlockId)>) {
  let mut store = Store::create(FsStorage::new(root.join("book")), NOTEBOOK, device(1))
    .unwrap()
    .with_cache(FsStorage::new(root.join("cache")));
  let pages = ink_pages(&mut store, 2);
  store.write_snapshot().unwrap();
  store.set_page_cache_budget(0);
  store.apply(vec![add_stroke(pages[0].1, 50.)], 2).unwrap();
  store.pin_page(None).unwrap();
  assert_eq!(store.loaded_page_count(), 0);
  (store, pages)
}

#[test]
fn a_page_staged_again_during_a_save_is_no_error() {
  let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
  let (mut store, pages) = with_a_staged_page(&root);
  let job = store.prepare_snapshot().unwrap();
  store.apply(vec![add_stroke(pages[0].1, 60.)], 3).unwrap();
  store.pin_page(None).unwrap();
  let expected = store.notebook();
  let events = store.warnings().len();
  store.finish_snapshot(job.write()).unwrap();
  assert!(store.needs_snapshot());
  assert_eq!(store.warnings().len(), events, "nothing was rebuilt");
  let job = store.prepare_snapshot().unwrap();
  store.finish_snapshot(job.write()).unwrap();
  assert!(!store.needs_snapshot());
  assert_eq!(store.notebook(), expected);
  drop(store);
  std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_background_save_over_a_damaged_page_rebuilds_from_the_logs() {
  let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
  let (mut store, _) = with_a_staged_page(&root);
  let expected = Store::open(store.storage().clone(), device(1)).unwrap().notebook();
  let staged = root.join(format!("cache/v4/{}/staged", device(1)));
  let folder = std::fs::read_dir(staged).unwrap().next().unwrap().unwrap().path();
  let file = std::fs::read_dir(folder).unwrap().next().unwrap().unwrap().path();
  std::fs::write(file, b"damaged").unwrap();
  let job = store.prepare_snapshot().unwrap();
  assert!(store.finish_snapshot(job.write()).is_err(), "reported");
  assert_eq!(store.notebook(), expected);
  let job = store.prepare_snapshot().unwrap();
  store.finish_snapshot(job.write()).unwrap();
  assert!(!store.needs_snapshot());
  drop(store);
  std::fs::remove_dir_all(root).unwrap();
}
