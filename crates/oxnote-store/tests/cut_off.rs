//! A write that is cut off in the middle of a line: the next one makes that line void and goes on behind it, and whatever
//! a sync client puts into the folder at any moment stays. No segment is ever moved or removed.

mod common;

use std::cell::{Cell, RefCell};
use std::io;

use common::*;
use oxnote_core::{PageId, SectionId};
use oxnote_store::{FailedAppend, FileStat, MemoryInstallation, MemoryStorage, Op, Storage, Store, StoreError};
use uuid::Uuid;

const S: SectionId = SectionId(Uuid::from_u128(10));
const ME: u128 = 2;
const OTHER: u128 = 7;

/// SplitMix64.
struct Random(u64);

impl Random {
  fn below(&mut self, n: usize) -> usize {
    self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) % n as u64) as usize
  }
}

type Delivery = Box<dyn FnMut(&mut MemoryStorage)>;

/// A folder that a sync client writes into between any two calls, and whose appends can be cut off.
#[derive(Default)]
struct Disk {
  files: RefCell<MemoryStorage>,
  /// So many bytes of the next append fit.
  cut: Option<usize>,
  calls: Cell<usize>,
  /// What comes just before the call of this number.
  deliveries: RefCell<Vec<(usize, Delivery)>>,
}

impl Disk {
  fn new(files: MemoryStorage) -> Self {
    Self {
      files: RefCell::new(files),
      ..Self::default()
    }
  }

  fn call(&self) -> std::cell::RefMut<'_, MemoryStorage> {
    self.calls.set(self.calls.get() + 1);
    let mut files = self.files.borrow_mut();
    self.deliveries.borrow_mut().retain_mut(|(at, deliver)| {
      let due = *at <= self.calls.get();
      if due {
        deliver(&mut files);
      }
      !due
    });
    files
  }

  /// Before the `n`-th call from now.
  fn deliver(&self, n: usize, delivery: impl FnMut(&mut MemoryStorage) + 'static) {
    let at = self.calls.get() + n;
    self.deliveries.borrow_mut().push((at, Box::new(delivery)));
  }
}

impl Storage for Disk {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    self.call().list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.call().read_from(path, offset)
  }
  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.call().len(path)
  }
  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    self.call().stat(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    let cut = self.cut;
    let part = cut.map_or(data, |n| &data[..n.min(data.len())]);
    self.call().append(path, part)?;
    cut.map_or(Ok(()), |_| Err(io::Error::other("disk full")))
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.call().create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    assert!(!path.ends_with(".jsonl"), "{path} replaced");
    self.call().replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    assert!(
      !from.ends_with(".jsonl") && !to.ends_with(".jsonl"),
      "{from} moved to {to}"
    );
    self.call().rename(from, to)
  }
  fn remove(&mut self, path: &str) -> io::Result<()> {
    assert!(!path.ends_with(".jsonl"), "{path} removed");
    self.call().remove(path)
  }
}

fn page(title: &str) -> Op {
  create_page(PageId::new(), S, "a0", title)
}

/// A notebook with a section, and with `pages` of this device already in its log.
fn store(pages: usize, explicit: bool) -> Store<Disk> {
  let mut start = replica(device(1));
  start.apply(vec![create_section(S, "a0", "S")], 0).unwrap();
  let disk = Disk::new(start.into_storage());
  let mut store = match explicit {
    true => Store::open(disk, device(ME)).unwrap(),
    false => Store::open_as(disk, None::<MemoryStorage>, MemoryInstallation::new(device(ME))).unwrap(),
  };
  for i in 0..pages {
    store.apply(vec![page(&format!("before {i}"))], 0).unwrap();
  }
  store
}

fn files(store: &Store<Disk>) -> MemoryStorage {
  store.storage().files.borrow().clone()
}

fn titles<T: Storage>(store: &Store<T>) -> Vec<String> {
  let mut out: Vec<String> = store.notebook().pages().map(|p| p.title.clone()).collect();
  out.sort();
  out
}

/// What any other device makes of the folder.
fn elsewhere(store: &Store<Disk>) -> Store<MemoryStorage> {
  Store::open(files(store), device(50)).unwrap()
}

fn torn<T: Storage>(store: &Store<T>) -> Vec<String> {
  store.sync_status().devices.into_iter().flat_map(|d| d.torn).collect()
}

fn segments(store: &Store<Disk>, device: Uuid) -> Vec<(String, Vec<u8>)> {
  let files = files(store);
  let own = files
    .files()
    .iter()
    .filter(|(p, _)| p.starts_with(&format!("log/{device}/")));
  own.map(|(p, d)| (p.clone(), d.clone())).collect()
}

/// An edit that is tried until it is stored, as the editor does.
struct Edit {
  ops: Vec<Op>,
  append: Option<FailedAppend>,
}

impl Edit {
  fn new(titles: &[&str]) -> Self {
    Self {
      ops: titles.iter().map(|t| page(t)).collect(),
      append: None,
    }
  }

  fn attempt(&mut self, store: &mut Store<Disk>) -> Result<(), StoreError> {
    store.prepare_edit()?;
    if let Some(append) = &self.append {
      let landed = store.arrived(append, self.ops.len())?;
      self.ops.drain(..landed);
      self.append = None;
    }
    if self.ops.is_empty() {
      return Ok(());
    }
    let result = store.apply_prepared(self.ops.clone(), 0);
    if result.is_err() {
      self.append = store.failed_append();
    }
    result
  }
}

#[test]
fn many_tries_on_a_full_disk_write_one_line_once() {
  for (seed, explicit, pages) in [(1, false, 0), (2, false, 3), (3, true, 0), (4, true, 3)] {
    let mut random = Random(seed);
    let mut store = store(pages, explicit);
    let before = segments(&store, device(ME));
    let mut edit = Edit::new(&["new"]);
    let mut seen = Vec::new();
    for i in 0..50 {
      store.storage_mut().cut = Some(random.below(8));
      assert!(edit.attempt(&mut store).is_err());
      if i % 3 == 0 {
        store.refresh().unwrap();
      }
      let now = segments(&store, device(ME));
      assert_eq!(now.len(), 1, "try {i}");
      assert!(now[0].1.starts_with(&seen), "try {i}: only longer");
      seen.clone_from(&now[0].1);
    }
    store.storage_mut().cut = None;
    edit.attempt(&mut store).unwrap();
    let now = segments(&store, device(ME));
    assert_eq!(now.len(), 1);
    let start = before.first().map_or(0, |(_, data)| data.len());
    assert!(now[0].1.starts_with(&seen) && now[0].1.ends_with(b"\n"));
    let parsed = oxnote_store::parse_segment(&now[0].1[start..], 1);
    assert_eq!((parsed.ops.len(), parsed.skipped.len()), (1, 0));
    // and on in the same file
    store.apply(vec![page("next")], 0).unwrap();
    assert_eq!(segments(&store, device(ME)).len(), 1);
    let there = elsewhere(&store);
    assert_eq!(there.op_count(), 3 + pages as u64);
    assert_eq!((torn(&store).len(), torn(&there).len()), (0, 0));
    assert_eq!(titles(&there), titles(&store));
  }
}

/// Wherever it is cut off, with several operations: each is there once, in one file, and another device that reads the
/// file after each byte that is written sees nothing else, however often that is cut off again.
#[test]
fn a_write_cut_anywhere_is_done_anew_behind_it() {
  let ops = [page("one"), page("two"), page("three")];
  let mut whole = store(1, false);
  let start = segments(&whole, device(ME))[0].1.len();
  whole.apply(ops.to_vec(), 0).unwrap();
  let length = segments(&whole, device(ME))[0].1.len() - start;
  for cut in 0..=length {
    for again in [0, 1, 2, 3, 200] {
      let what = format!("cut at {cut}, then {again}");
      let mut store = store(1, false);
      let mut edit = Edit {
        ops: ops.to_vec(),
        append: None,
      };
      for n in [cut, again, 1] {
        store.storage_mut().cut = Some(n);
        let _ = edit.attempt(&mut store);
      }
      store.storage_mut().cut = None;
      edit.attempt(&mut store).unwrap();
      store.apply(vec![page("next")], 0).unwrap();
      assert_eq!(segments(&store, device(ME)).len(), 1, "{what}");
      let there = elsewhere(&store);
      assert_eq!(titles(&there), ["before 0", "next", "one", "three", "two"], "{what}");
      assert_eq!(there.op_count(), 6, "{what}");
      assert_eq!((torn(&store).len(), torn(&there).len()), (0, 0), "{what}");
      assert!(there.notebook() == store.notebook(), "{what}");
      assert_eq!(there.warnings(), [], "{what}");
      assert!(
        there
          .sync_status()
          .devices
          .iter()
          .all(|d| d.clashes.is_empty() && d.missing.is_empty())
      );
    }
  }
}

/// The same for a step of several operations, which nobody sees a part of.
#[test]
fn a_step_cut_anywhere_is_there_whole_or_not_at_all() {
  let step = |n: usize| -> Vec<Op> { (0..n).map(|i| page(&format!("s{i}"))).collect() };
  let mut whole = store(2, false);
  let before = files(&whole).files().values().map(Vec::len).sum::<usize>();
  common::step(&mut whole, step(4), 1).unwrap();
  let len = files(&whole).files().values().map(Vec::len).sum::<usize>() - before;
  for cut in 0..=len {
    let mut a = store(2, false);
    a.storage_mut().cut = Some(cut);
    assert!(common::step(&mut a, step(4), 1).is_err());
    a.storage_mut().cut = None;
    assert_eq!(
      titles(&elsewhere(&a)).len(),
      if cut == len { 6 } else { 2 },
      "cut at {cut}"
    );
    let append = a.failed_append().unwrap();
    a.prepare_edit().unwrap();
    if a.arrived(&append, 1).unwrap() == 0 {
      common::step(&mut a, step(4), 1).unwrap();
    }
    a.refresh().unwrap();
    let b = elsewhere(&a);
    assert_eq!(
      (titles(&a).len(), titles(&b).len(), b.op_count()),
      (6, 6, a.op_count()),
      "cut at {cut}"
    );
  }
}

/// A device that reads after every few bytes, with a snapshot in between, sees what one sees that reads it all at once.
#[test]
fn another_device_that_reads_bit_by_bit_sees_the_same() {
  let mut store = store(1, false);
  for (i, cut) in [30, 1, 2, 0, 60].into_iter().enumerate() {
    let mut edit = Edit::new(&[&format!("page {i}")]);
    for n in [cut, 3, 80] {
      store.storage_mut().cut = Some(n);
      assert!(edit.attempt(&mut store).is_err());
    }
    store.storage_mut().cut = None;
    if i % 2 == 0 {
      edit.attempt(&mut store).unwrap();
    }
  }
  store.apply(vec![page("last")], 0).unwrap();
  let all = files(&store);
  let wanted = Store::open(all.clone(), device(50)).unwrap();
  let (path, data) = segments(&store, device(ME)).remove(0);
  for step in [1, 7, 50] {
    let mut start = all.clone();
    start.put(&path, Vec::new());
    let mut reader = Store::open_with_cache(start, MemoryStorage::new(), device(50)).unwrap();
    let mut seen = 0;
    for end in (0..data.len()).step_by(step).chain([data.len()]) {
      reader.storage_mut().put(&path, data[..end].to_vec());
      reader.refresh().unwrap();
      let now = titles(&reader).len();
      assert!(now >= seen, "{end}");
      seen = now;
      if end % 5 == 0 {
        reader.write_snapshot().unwrap();
        reader = restart(&reader);
      }
      assert!(
        reader.sync_status().devices.iter().all(|d| d.broken.is_empty()),
        "{end}"
      );
    }
    assert!(reader.notebook() == wanted.notebook());
    assert_eq!(reader.op_count(), wanted.op_count());
    assert_eq!(torn(&reader).len(), 0);
  }
}

/// A sync client keeps a copy of the file as it was at some moment: with the start of the line, with the void, whole.
#[test]
fn a_copy_from_any_moment_beside_a_void_line_changes_nothing() {
  let mut store = store(1, true);
  store.storage_mut().cut = Some(50);
  assert!(store.apply(vec![page("void")], 0).is_err());
  store.storage_mut().cut = None;
  store.apply(vec![page("one")], 0).unwrap();
  let (path, data) = segments(&store, device(ME)).remove(0);
  let wanted = elsewhere(&store);
  for end in 0..=data.len() {
    for swapped in [false, true] {
      let mut files = files(&store);
      let copy = path.replace(".jsonl", " (1).jsonl");
      let (short, long) = if swapped { (&path, &copy) } else { (&copy, &path) };
      files.put(long, data.clone());
      files.put(short, data[..end].to_vec());
      let there = Store::open(files, device(50)).unwrap();
      assert!(there.notebook() == wanted.notebook(), "{end}, swapped: {swapped}");
      assert_eq!(there.op_count(), 3);
      // the segment itself that ends in the middle of a line is told, a copy of it is not
      let half = swapped && end > 0 && data[end - 1] != b'\n';
      assert_eq!(there.warnings().len(), usize::from(half), "{end}, swapped: {swapped}");
      assert!(there.sync_status().devices.iter().all(|d| d.broken.is_empty()));
    }
  }
}

/// Nobody could read the line that was cut off, so its number is free: whatever comes next takes it.
#[test]
fn a_given_up_write_leaves_nothing() {
  let mut store = store(2, false);
  store.storage_mut().cut = Some(40);
  let mut given_up = Edit::new(&["given up"]);
  assert!(given_up.attempt(&mut store).is_err());
  let mut other = Edit::new(&["other"]);
  for _ in 0..50 {
    store.storage_mut().cut = Some(1);
    assert!(other.attempt(&mut store).is_err());
    store.refresh().unwrap();
  }
  store.storage_mut().cut = None;
  other.attempt(&mut store).unwrap();
  assert_eq!(store.arrived(given_up.append.as_ref().unwrap(), 1).unwrap(), 0);
  assert_eq!((segments(&store, device(ME)).len(), torn(&store).len()), (1, 0));
  let there = elsewhere(&store);
  assert_eq!(titles(&there), ["before 0", "before 1", "other"]);
  assert_eq!((there.op_count(), torn(&there).len()), (4, 0));
}

/// The void arrived, its new line did not, and somebody else took the number: the void counts for nothing.
#[test]
fn a_void_line_is_no_operation_that_arrived() {
  let mut store = store(1, true);
  let mut edit = Edit::new(&["ours"]);
  for cut in [40, 2] {
    store.storage_mut().cut = Some(cut);
    assert!(edit.attempt(&mut store).is_err());
  }
  store.storage_mut().cut = None;
  let next = segments(&store, device(ME))[0]
    .0
    .replace("00000000.jsonl", "00000001.jsonl");
  let line = format!("{}\n", page_line(2, "theirs"));
  store.storage().files.borrow_mut().put(&next, line.into_bytes());
  edit.attempt(&mut store).unwrap();
  store.refresh().unwrap();
  assert_eq!(titles(&elsewhere(&store)), ["before 0", "ours", "theirs"]);
}

/// The first line of two arrived and filled the segment: what is cut off behind it is made void there all the same.
#[test]
fn a_full_segment_does_not_keep_a_cut_off_line() {
  let mut store = store(0, false);
  let mut edit = Edit::new(&["one", "two"]);
  let mut whole = self::store(0, false);
  whole.apply(edit.ops[..1].to_vec(), 0).unwrap();
  store.storage_mut().cut = Some(segments(&whole, device(ME))[0].1.len() + 40);
  assert!(edit.attempt(&mut store).is_err());
  store.storage_mut().cut = None;
  store.set_segment_limit(100);
  edit.attempt(&mut store).unwrap();
  assert_eq!((segments(&store, device(ME)).len(), torn(&store).len()), (1, 0));
  assert_eq!(edit.ops.len(), 1, "the first had arrived");
  store.apply(vec![page("next")], 0).unwrap();
  assert_eq!(segments(&store, device(ME)).len(), 2);
  assert_eq!(titles(&elsewhere(&store)), ["next", "one", "two"]);
}

/// A store on a copy of the folder, as in a browser tab, follows the folder: what it wrote behind a void line moves on.
#[test]
fn operations_behind_a_void_line_are_written_into_another_folder() {
  let mut store = store(1, false);
  let before = files(&store);
  let mut edit = Edit::new(&["ours"]);
  store.storage_mut().cut = Some(40);
  assert!(edit.attempt(&mut store).is_err());
  store.storage_mut().cut = None;
  edit.attempt(&mut store).unwrap();
  let mut folder = before.clone();
  twin(&mut folder, &segments(&store, device(ME))[0].0, "theirs");
  let len = |p: &str| before.files().get(p).map_or(0, |d| d.len() as u64);
  let swap = |disk: &mut Disk| std::mem::swap(&mut *disk.files.borrow_mut(), &mut folder);
  store.follow_folder(len, len, swap).unwrap();
  store.apply(vec![page("next")], 0).unwrap();
  assert_eq!(titles(&elsewhere(&store)), ["before 0", "next", "ours", "theirs"]);
}

/// A store follows another folder while its log ends with an operation that lacks only its line end. No reader takes that
/// one, so it does not move on either: it is the edit that failed, and whoever made it tries it again.
#[test]
fn what_lacks_its_line_end_is_not_written_into_another_folder() {
  let mut store = store(1, false);
  let before = files(&store);
  let mut edit = Edit::new(&["first", "second"]);
  let mut whole = self::store(1, false);
  let start = segments(&whole, device(ME))[0].1.len();
  whole.apply(edit.ops.clone(), 0).unwrap();
  store.storage_mut().cut = Some(segments(&whole, device(ME))[0].1.len() - start - 1);
  assert!(edit.attempt(&mut store).is_err());
  store.storage_mut().cut = None;
  store.refresh().unwrap();
  assert_eq!(store.arrived(&edit.append.take().unwrap(), 2).unwrap(), 1);
  edit.ops.remove(0);
  let mut folder = before.clone();
  let len = |p: &str| before.files().get(p).map_or(0, |d| d.len() as u64);
  let swap = |disk: &mut Disk| std::mem::swap(&mut *disk.files.borrow_mut(), &mut folder);
  store.follow_folder(len, len, swap).unwrap();
  assert_eq!(titles(&store), ["before 0", "first"]);
  assert_eq!(titles(&elsewhere(&store)), ["before 0", "first"]);
  edit.attempt(&mut store).unwrap();
  assert_eq!(titles(&elsewhere(&store)), ["before 0", "first", "second"]);
  assert_eq!((elsewhere(&store).op_count(), torn(&store).len()), (4, 0));
}

/// It ends with a line that is cut off: the next session goes on under the same id, behind it.
#[test]
fn a_session_that_ends_with_a_cut_off_line_keeps_its_id() {
  let me = MemoryInstallation::new(device(ME));
  let mut start = replica(device(1));
  start.apply(vec![create_section(S, "a0", "S")], 0).unwrap();
  let open = |files: MemoryStorage| Store::open_as(Disk::new(files), None::<MemoryStorage>, me.clone()).unwrap();
  let mut store = open(start.into_storage());
  store.apply(vec![page("before")], 0).unwrap();
  store.storage_mut().cut = Some(40);
  assert!(store.apply(vec![page("lost")], 0).is_err());
  store.refresh().unwrap();
  store.end_session();
  let mut store = open(files(&store));
  store.apply(vec![page("next")], 0).unwrap();
  assert_eq!(store.device(), device(ME));
  assert_eq!(titles(&elsewhere(&store)), ["before", "next"]);
}

/// Nothing vouches for the end of the log any more after a crash.
#[test]
fn after_a_crash_the_next_segment_is_begun() {
  let me = MemoryInstallation::new(device(ME));
  let mut start = replica(device(1));
  start.apply(vec![create_section(S, "a0", "S")], 0).unwrap();
  let open = |files: MemoryStorage| Store::open_as(Disk::new(files), None::<MemoryStorage>, me.clone()).unwrap();
  let mut store = open(start.into_storage());
  store.storage_mut().cut = Some(40);
  assert!(store.apply(vec![page("lost")], 0).is_err());
  let mut store = open(files(&store));
  store.apply(vec![page("next")], 0).unwrap();
  assert_eq!(titles(&elsewhere(&store)), ["next"]);
  assert_eq!(torn(&store).len(), 1);
}

/// The end of the file as it was looked at is no more: bytes of the failed write that came late.
#[test]
fn nothing_is_written_behind_a_file_that_grew_since_the_look() {
  for late in [1, 30, usize::MAX] {
    let mut whole = store(1, false);
    let mut probe = store(1, false);
    let op = page("late");
    whole.apply(vec![op.clone()], 0).unwrap();
    let path = segments(&whole, device(ME))[0].0.clone();
    let all = segments(&whole, device(ME))[0].1.clone();
    let mut edit = Edit {
      ops: vec![op],
      append: None,
    };
    probe.storage_mut().cut = Some(40);
    assert!(edit.attempt(&mut probe).is_err());
    probe.refresh().unwrap();
    let len = segments(&probe, device(ME))[0].1.len();
    probe.storage_mut().cut = None;
    let more = all[..len.saturating_add(late).min(all.len())].to_vec();
    probe.storage().files.borrow_mut().put(&path, more.clone());
    edit.attempt(&mut probe).unwrap();
    assert!(segments(&probe, device(ME))[0].1 == more, "{late} more bytes");
    assert_eq!(titles(&elsewhere(&probe)), ["before 0", "late"], "{late} more bytes");
    assert_eq!(titles(&probe), ["before 0", "late"], "{late} more bytes");
  }
}

/// Another file of the same length is there: half of what somebody else wrote.
#[test]
fn another_file_that_ends_where_ours_did_is_left_alone() {
  let mut store = store(1, true);
  let mut edit = Edit::new(&["ours"]);
  store.storage_mut().cut = Some(40);
  assert!(edit.attempt(&mut store).is_err());
  store.refresh().unwrap();
  store.storage_mut().cut = None;
  let (path, data) = segments(&store, device(ME)).remove(0);
  let start = whole_lines(&data).len();
  let mut half = data[..start].to_vec();
  half.extend(&page_line(2, "theirs, and long enough").as_bytes()[..data.len() - start]);
  // ours and theirs differ in the last byte at the latest
  *half.last_mut().unwrap() ^= 1;
  store.storage().files.borrow_mut().put(&path, half.clone());
  edit.attempt(&mut store).unwrap();
  assert!(segments(&store, device(ME))[0] == (path, half));
  assert_eq!(titles(&elsewhere(&store)), ["before 0", "ours"]);
}

/// Somebody else used the number of the line that is cut off.
#[test]
fn a_number_that_is_taken_is_not_written_again() {
  let mut store = store(1, true);
  let mut edit = Edit::new(&["ours"]);
  store.storage_mut().cut = Some(40);
  assert!(edit.attempt(&mut store).is_err());
  store.refresh().unwrap();
  store.storage_mut().cut = None;
  let (path, data) = segments(&store, device(ME)).remove(0);
  let mut copy = whole_lines(&data).to_vec();
  copy.extend(format!("{}\n", page_line(2, "theirs")).into_bytes());
  let copy_path = path.replace(".jsonl", " (1).jsonl");
  store.storage().files.borrow_mut().put(&copy_path, copy);
  store.refresh().unwrap();
  edit.attempt(&mut store).unwrap();
  let there = elsewhere(&store);
  assert_eq!(titles(&there), ["before 0", "ours", "theirs"]);
  assert!(there.sync_status().devices.iter().all(|d| d.clashes.is_empty()));
}

/// The lines of `data` that can be read: a rest of ours that came behind a line of somebody else ends them.
fn whole_lines(data: &[u8]) -> &[u8] {
  &data[..oxnote_store::parse_segment(data, 1).consumed]
}

fn page_line(seq: usize, title: &str) -> String {
  let id = Uuid::new_v4();
  format!(
    r#"{{"seq":{seq},"clock":{},"time":0,"op":{{"type":"create_page","id":"{id}","section":"{}","pos":"a0","title":"{title}","level":0}}}}"#,
    seq + 1,
    S.0
  )
}

/// Somebody else with this id went on from the lines that the log of this device has: `title` in its place.
fn twin(files: &mut MemoryStorage, path: &str, title: &str) {
  let mut data = files.files().get(path).map_or(Vec::new(), |d| whole_lines(d).to_vec());
  let seq = 1 + oxnote_store::parse_segment(&data, 1).ops.len();
  data.extend(format!("{}\n", page_line(seq, title)).into_bytes());
  files.put(path, data);
}

/// Half of a line that somebody else wrote comes in the place of ours, as long and before any call: the two make no
/// operation that nobody wrote.
#[test]
fn half_a_line_of_somebody_else_never_becomes_an_operation_with_ours() {
  for explicit in [true, false] {
    for call in 1..40 {
      let mut store = store(0, explicit);
      let mut edit = Edit::new(&["ours"]);
      let line = |title: &str| page_line(1, title);
      let cut = line("ours").find("ours").unwrap() + 2;
      store.storage_mut().cut = Some(cut);
      assert!(edit.attempt(&mut store).is_err());
      store.refresh().unwrap();
      store.storage_mut().cut = None;
      let path = segments(&store, device(ME))[0].0.clone();
      let half = line("theirs").into_bytes()[..cut].to_vec();
      store.storage().deliver(call, move |files| {
        if files.files()[&path].len() == cut {
          files.put(&path, half.clone());
        }
      });
      edit.attempt(&mut store).unwrap();
      store.refresh().unwrap();
      assert_eq!(
        titles(&elsewhere(&store)),
        ["ours"],
        "explicit: {explicit}, call {call}"
      );
    }
  }
}

/// Before each single call of the try that would go on behind the line.
#[test]
fn a_log_of_somebody_else_that_comes_at_any_moment_is_kept() {
  for explicit in [true, false] {
    for pages in [0, 2] {
      for (kind, name) in [("replaced", ""), ("beside", " (1)"), ("old name", "-failed")] {
        for call in 1.. {
          let what = format!("explicit: {explicit}, {pages} pages, {kind}, call {call}");
          let mut store = store(pages, explicit);
          let mut edit = Edit::new(&["ours"]);
          store.storage_mut().cut = Some(40);
          assert!(edit.attempt(&mut store).is_err());
          store.refresh().unwrap();
          store.storage_mut().cut = None;
          let path = segments(&store, device(ME))[0].0.clone();
          let to = path.replace(".jsonl", &format!("{name}.jsonl"));
          store.storage().deliver(call, move |files| {
            if to == path {
              return twin(files, &path, "theirs");
            }
            let mut theirs = MemoryStorage::new();
            theirs.put(&path, files.files()[&path].clone());
            twin(&mut theirs, &path, "theirs");
            files.put(&to, theirs.files()[&path].clone());
          });
          edit.attempt(&mut store).unwrap();
          let came = store.storage().deliveries.borrow().is_empty();
          store.storage().deliver(0, |_| ());
          if !came {
            break;
          }
          for _ in 0..3 {
            store.refresh().unwrap();
          }
          let mut wanted: Vec<String> = (0..pages).map(|i| format!("before {i}")).collect();
          wanted.extend(["ours".into(), "theirs".into()]);
          assert_eq!(titles(&store), wanted, "{what}");
          assert_eq!(titles(&elsewhere(&store)), wanted, "{what}");
        }
      }
    }
  }
}

/// A copy with a line that lacks only its end is told, stays, and is read once that arrives.
#[test]
fn a_copy_that_lacks_the_last_line_end_is_kept_and_told() {
  for name in [
    " (1)".to_string(),
    "-failed".into(),
    format!("-failed-{}", Uuid::new_v4()),
  ] {
    let mut store = store(1, true);
    let path = segments(&store, device(ME))[0]
      .0
      .replace(".jsonl", &format!("{name}.jsonl"));
    let line = page_line(2, "late");
    store.storage().files.borrow_mut().put(&path, line.clone().into_bytes());
    store.refresh().unwrap();
    assert_eq!(torn(&store), std::slice::from_ref(&path), "{name}");
    assert_eq!(torn(&elsewhere(&store)), std::slice::from_ref(&path), "{name}");
    store
      .storage()
      .files
      .borrow_mut()
      .put(&path, format!("{line}\n").into_bytes());
    store.refresh().unwrap();
    assert_eq!(titles(&store), ["before 0", "late"], "{name}");
    assert_eq!(torn(&store).len(), 0, "{name}");
  }
}

/// `OXNOTE_CUT_SEED`: one seed, or a range `from..to`.
fn seeds(count: u64) -> std::ops::Range<u64> {
  match std::env::var("OXNOTE_CUT_SEED") {
    Ok(seeds) => {
      let (from, to) = seeds.split_once("..").unwrap_or((&seeds, ""));
      let from: u64 = from.parse().unwrap();
      from..to.parse().unwrap_or(from + 1)
    }
    Err(_) => 0..count,
  }
}

/// Edits are tried, given up and stored while the disk is full now and then, and a sync client delivers files by
/// halves, completes them, grows them and puts others in the place of ours or beside it, between any two calls.
#[test]
fn whatever_a_sync_client_does_nothing_is_lost_or_doubled() {
  for seed in seeds(400) {
    let mut random = Random(seed);
    let mut store = store(random.below(3), random.below(3) == 0);
    let mut wanted = titles(&store);
    let mut waiting: Vec<(String, Edit)> = Vec::new();
    let mut given_up = Vec::new();
    let mut theirs: Vec<u8> = Vec::new();
    for step in 0..30 {
      let soon = 1 + random.below(25);
      match random.below(12) {
        0..=2 => {
          let title = format!("ours {step}");
          waiting.push((title.clone(), Edit::new(&[&title])));
        }
        3 | 4 => store.storage_mut().cut = Some(random.below(250)),
        5 => store.storage_mut().cut = None,
        // another device: a half of what is new, all of it later
        6 | 7 => {
          let title = format!("other {step}");
          let seq = 1 + theirs.iter().filter(|b| **b == b'\n').count();
          let old = theirs.len();
          theirs.extend(format!("{}\n", page_line(seq, &title)).into_bytes());
          wanted.push(title);
          let half = theirs[..old + random.below(theirs.len() - old)].to_vec();
          let (all, path) = (theirs.clone(), format!("log/{}/00000000.jsonl", device(OTHER)));
          let put = |data: Vec<u8>| {
            let path = path.clone();
            move |files: &mut MemoryStorage| {
              if files.files().get(&path).is_none_or(|d| d.len() < data.len()) {
                files.put(&path, data.clone());
              }
            }
          };
          store.storage().deliver(soon, put(half));
          store.storage().deliver(soon + random.below(25), put(all));
        }
        // somebody else with this id, in the place of the newest segment
        8 => {
          let title = format!("twin {step}");
          wanted.push(title.clone());
          let path = segments(&store, store.device())
            .last()
            .map_or(format!("log/{}/00000000.jsonl", store.device()), |s| s.0.clone());
          store.storage().deliver(soon, move |files| twin(files, &path, &title));
        }
        // a copy of what is there, whole or not
        9 => {
          if let Some((path, data)) = segments(&store, store.device()).pop() {
            let data = data[..random.below(data.len() + 1)].to_vec();
            let path = path.replace(".jsonl", &format!(" ({step}).jsonl"));
            store
              .storage()
              .deliver(soon, move |files| files.put(&path, data.clone()));
          }
        }
        10 if !waiting.is_empty() => given_up.push(waiting.remove(random.below(waiting.len()))),
        _ => drop(store.refresh()),
      }
      while let Some((title, edit)) = waiting.first_mut() {
        if edit.attempt(&mut store).is_err() {
          break;
        }
        wanted.push(title.clone());
        waiting.remove(0);
      }
    }
    store.storage_mut().cut = None;
    store.storage().calls.set(usize::MAX / 2);
    for _ in 0..4 {
      store.refresh().unwrap();
    }
    for (title, mut edit) in waiting {
      edit.attempt(&mut store).unwrap();
      wanted.push(title);
    }
    // its write may have arrived before it was given up
    let shown = titles(&store);
    wanted.extend(given_up.into_iter().map(|(t, _)| t).filter(|t| shown.contains(t)));
    wanted.sort();
    assert_eq!(shown, wanted, "seed {seed}");
    assert_eq!(titles(&elsewhere(&store)), wanted, "seed {seed}: elsewhere");
  }
}
