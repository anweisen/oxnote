//! A folder that gets another format or notebook while a store has it open.

mod common;

use std::io;

use common::*;
use oxnote_core::{NotebookId, PageId, SectionId};
use oxnote_store::{FOLDER_FORMAT, FileStat, Level, MemoryStorage, Op, Storage, Store, StoreError};

const HEADER: &str = "oxnote.json";

fn header(format: u32, notebook: NotebookId) -> Vec<u8> {
  serde_json::to_vec(&serde_json::json!({ "format": format, "notebook": notebook })).unwrap()
}

fn page(title: &str, s: SectionId) -> Op {
  create_page(PageId::new(), s, "a0", title)
}

/// Two devices that know each other's operations.
fn two() -> (Store<MemoryStorage>, Store<MemoryStorage>, SectionId) {
  let (mut a, mut b) = (replica(device(1)), replica(device(2)));
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "s"), page("first", s)], 1)
    .unwrap();
  sync(&a, &mut b);
  (a, b, s)
}

fn log_of(store: &Store<MemoryStorage>) -> Vec<(String, Vec<u8>)> {
  let files = store.storage().files().iter();
  files.map(|(p, d)| (p.clone(), d.clone())).collect()
}

/// The status names why edits pause, once.
fn paused_line(store: &Store<MemoryStorage>) -> String {
  let status = store.sync_status();
  assert_eq!(status.problems(), 1, "{status:?}");
  let lines = status.lines().into_iter().filter(|l| l.level == Level::Problem);
  let lines: Vec<_> = lines.map(|l| l.text).collect();
  assert_eq!(lines.len(), 1, "{lines:?}");
  let why = lines[0].strip_prefix("edits paused: ");
  why.unwrap_or_else(|| panic!("{lines:?}")).to_string()
}

/// `b` runs, `a` goes on in a folder with this header; `b` must take nothing in and write nothing, and go on afterwards.
fn stops_for(new: Vec<u8>, is_why: fn(&StoreError) -> bool) {
  let (mut a, mut b, s) = two();
  a.apply(vec![page("second", s)], 2).unwrap();
  copy_files(a.storage(), b.storage_mut());
  let right = b.storage().files()[HEADER].clone();
  b.storage_mut().put(HEADER, new);
  let files = log_of(&b);
  let shown = b.notebook();
  for _ in 0..2 {
    let why = b.refresh().unwrap_err();
    assert!(is_why(&why), "{why:?}");
    assert!(b.pause_reason().is_some_and(|w| is_why(&w)));
    assert!(!b.writable() && b.has_unread_logs());
    let refused = b.apply(vec![page("lost", s)], 3).unwrap_err();
    assert!(is_why(&refused), "{refused:?}");
    assert!(is_why(&b.put_asset(b"asset").unwrap_err()));
    assert!(!b.needs_snapshot() && !b.write_snapshot().unwrap());
    let status = b.sync_status();
    assert!(!status.writable);
    assert!(status.unreadable.iter().any(|u| u.path == HEADER), "{status:?}");
    assert_eq!(paused_line(&b), why.to_string());
  }
  assert_eq!((log_of(&b), b.notebook()), (files, shown));

  b.storage_mut().put(HEADER, right);
  assert_eq!(b.refresh().unwrap(), 1);
  assert!(b.writable() && b.pause_reason().is_none() && b.sync_status().unreadable.is_empty());
  b.apply(vec![page("third", s)], 4).unwrap();
  sync(&b, &mut a);
  assert_eq!(a.notebook(), b.notebook());
  assert_eq!(a.notebook().pages().count(), 3);
}

#[test]
fn a_running_store_stops_when_the_folder_gets_a_newer_format() {
  stops_for(
    header(FOLDER_FORMAT + 1, NOTEBOOK),
    |e| matches!(e, StoreError::UnsupportedFormat(f) if *f == FOLDER_FORMAT + 1),
  );
}

#[test]
fn a_running_store_stops_when_the_folder_gets_another_notebook() {
  stops_for(header(FOLDER_FORMAT, NotebookId::new()), |e| {
    matches!(e, StoreError::AnotherNotebook)
  });
}

/// The folder is replaced after the last refresh: the very next edit is refused, not only those after a refresh.
#[test]
fn an_edit_right_after_the_folder_was_replaced_is_refused() {
  for new in [
    header(FOLDER_FORMAT + 1, NOTEBOOK),
    header(FOLDER_FORMAT, NotebookId::new()),
  ] {
    let (_, mut b, s) = two();
    b.refresh().unwrap();
    let right = b.storage().files()[HEADER].clone();
    b.storage_mut().put(HEADER, new);
    let files = log_of(&b);
    assert!(b.apply(vec![page("lost", s)], 3).is_err());
    assert_eq!(log_of(&b), files);
    b.storage_mut().put(HEADER, right);
    b.apply(vec![page("next", s)], 4).unwrap();
    assert_ne!(log_of(&b), files);
  }
}

#[test]
fn a_header_that_has_not_fully_arrived_pauses() {
  let half = header(FOLDER_FORMAT, NOTEBOOK)[..20].to_vec();
  stops_for(half, |e| matches!(e, StoreError::BadHeader(_)));
}

/// Something that sorts before what is applied has everything read again: that must not empty the notebook first.
#[test]
fn a_replay_in_a_folder_of_another_format_keeps_what_is_shown() {
  let (_, mut b, s) = two();
  let mut c = replica(device(3));
  c.apply(
    vec![Op::SetNotebook {
      name: Some("early".into()),
      color: None,
    }],
    1,
  )
  .unwrap();
  b.apply(vec![page("mine", s)], 2).unwrap();
  let shown = b.notebook();
  copy_files(c.storage(), b.storage_mut());
  b.storage_mut().put(HEADER, header(FOLDER_FORMAT + 1, NOTEBOOK));
  assert!(b.refresh().is_err());
  assert_eq!(b.notebook(), shown);
}

#[test]
fn a_missing_header_pauses_until_it_returns() {
  let (mut a, mut b, s) = two();
  a.apply(vec![page("second", s)], 2).unwrap();
  copy_files(a.storage(), b.storage_mut());
  let right = b.storage_mut().delete(HEADER).unwrap();
  assert!(matches!(b.refresh(), Err(StoreError::MissingHeader)));
  assert!(matches!(b.pause_reason(), Some(StoreError::MissingHeader)));
  assert_eq!(paused_line(&b), "oxnote.json is missing or unreadable");
  b.storage_mut().put(HEADER, right);
  assert_eq!(b.refresh().unwrap(), 1);
  assert!(b.pause_reason().is_none());
}

#[test]
fn a_whole_folder_offline_keeps_the_id() {
  let (_, mut b, s) = two();
  let shown = b.notebook();
  let folder = std::mem::take(b.storage_mut());
  for _ in 0..2 {
    assert!(matches!(b.refresh(), Err(StoreError::MissingHeader)));
    assert!(matches!(
      b.apply(vec![page("lost", s)], 2),
      Err(StoreError::MissingHeader | StoreError::OwnLogUnreadable)
    ));
  }
  assert_eq!(b.notebook(), shown);
  assert!(b.storage().files().is_empty());
  *b.storage_mut() = folder;
  b.refresh().unwrap();
  b.apply(vec![page("mine", s)], 2).unwrap();
  assert_eq!(b.device(), device(2));
}

#[test]
fn a_read_only_store_stops_too() {
  let (a, _, _) = two();
  let mut r = Store::<_, MemoryStorage>::open_read_only(a.into_storage(), None, device(1)).unwrap();
  r.storage_mut().put(HEADER, header(FOLDER_FORMAT + 1, NOTEBOOK));
  assert!(matches!(r.refresh(), Err(StoreError::UnsupportedFormat(_))));
  assert!(matches!(r.retry_writing(), Err(StoreError::UnsupportedFormat(_))));
  assert!(r.is_read_only());
}

/// A damaged cache file has everything read again without a refresh.
#[test]
fn a_rebuild_in_a_folder_of_another_format_reads_nothing() {
  let (mut a, mut b, s) = two();
  let p = b.notebook().pages().next().unwrap().id;
  let block = Op::CreateBlock {
    page: p,
    pos: "a0".into(),
    block: ink_block(vec![stroke(1.0)]),
  };
  a.apply(vec![block], 2).unwrap();
  sync(&a, &mut b);
  let mut b = Store::open_with_cache(b.into_storage(), MemoryStorage::new(), device(2)).unwrap();
  b.write_snapshot().unwrap();
  let mut cache = b.cache().unwrap().clone();
  let pages = cache.files().keys().filter(|f| f.contains("/pages/"));
  let pages: Vec<_> = pages.cloned().collect();
  assert_eq!(pages.len(), 1);
  cache.put(&pages[0], b"damaged".to_vec());
  let mut b = Store::open_with_cache(b.into_storage(), cache, device(2)).unwrap();
  assert!(b.cache_warm() && b.loaded_page_count() == 0);
  let shown = b.index();
  a.apply(vec![page("second", s)], 2).unwrap();
  copy_files(a.storage(), b.storage_mut());
  b.storage_mut().put(HEADER, header(FOLDER_FORMAT + 1, NOTEBOOK));
  assert!(matches!(b.load_page(p), Err(StoreError::UnsupportedFormat(_))));
  assert_eq!(b.index(), shown);
  b.storage_mut().put(HEADER, header(FOLDER_FORMAT, NOTEBOOK));
  b.refresh().unwrap();
  b.load_page(p).unwrap();
  assert_eq!(b.materialize().unwrap(), a.notebook());
}

/// A folder whose file versions say too little: a sync client put another file there with the same size and times.
#[derive(Clone, Default)]
struct SameTimes(MemoryStorage);

impl Storage for SameTimes {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    self.0.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.0.read_from(path, offset)
  }
  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.0.len(path)
  }
  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    let version = Some(1);
    Ok(self.0.len(path)?.map(|len| FileStat { len, version }))
  }
  fn versions_prove(&self) -> bool {
    false
  }
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.0.append(path, data)
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.0.create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.0.replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    self.0.rename(from, to)
  }
  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.0.remove(path)
  }
}

#[test]
fn a_refresh_finds_another_header_of_the_same_size_and_times() {
  let (a, _, s) = two();
  let mut store = Store::open(SameTimes(a.into_storage()), device(3)).unwrap();
  store.apply(vec![page("before", s)], 2).unwrap();
  let right = store.storage().0.files()[HEADER].clone();
  let other = header(FOLDER_FORMAT, NotebookId::new());
  let same_size = Store::create(MemoryStorage::new(), NotebookId::new(), device(4)).unwrap();
  let same_size = same_size.storage().files()[HEADER].clone();
  assert_eq!(same_size.len(), right.len());
  for new in [same_size, other] {
    store.storage_mut().0.put(HEADER, new);
    assert!(matches!(store.refresh(), Err(StoreError::AnotherNotebook)));
    let refused = store.apply(vec![page("lost", s)], 3);
    assert!(matches!(refused, Err(StoreError::AnotherNotebook)), "{refused:?}");
    store.storage_mut().0.put(HEADER, right.clone());
    store.refresh().unwrap();
    store.apply(vec![page("after", s)], 4).unwrap();
  }
}

/// What the page of a browser hands in is taken back as this device's log is not readable; its header still counts.
#[test]
fn a_header_counts_although_the_rest_of_the_folder_is_not_taken() {
  let (mut a, _, s) = two();
  a.apply(vec![page("mine", s)], 2).unwrap();
  let right = a.storage().files()[HEADER].clone();
  let own = format!("log/{}/00000000.jsonl", device(1));
  let follow = |a: &mut Store<MemoryStorage>, header: Option<Vec<u8>>, own_log: bool| {
    let mut there = a.storage().clone();
    match header {
      Some(h) => there.put(HEADER, h),
      None => drop(there.delete(HEADER)),
    }
    if !own_log {
      let log = there.delete(&own).unwrap();
      there.put(&format!("log/{}/.00000000.jsonl.icloud", device(1)), log);
    }
    a.follow_folder(|_| 0, |_| 0, |files| std::mem::swap(files, &mut there))
  };
  let newer = header(FOLDER_FORMAT + 1, NOTEBOOK);
  let foreign = header(FOLDER_FORMAT, NotebookId::new());
  let broken = right[..right.len() / 2].to_vec();
  for (new, is_why) in [
    (
      newer,
      (|e| matches!(e, StoreError::UnsupportedFormat(_))) as fn(&StoreError) -> bool,
    ),
    (foreign, |e| matches!(e, StoreError::AnotherNotebook)),
    (broken, |e| matches!(e, StoreError::BadHeader(_))),
  ] {
    let files = log_of(&a);
    assert!(matches!(
      follow(&mut a, Some(new), false),
      Err(StoreError::OwnLogUnreadable)
    ));
    assert_eq!(log_of(&a), files, "all as it was");
    // however often it is asked
    for _ in 0..2 {
      assert!(a.pause_reason().is_some_and(|w| is_why(&w)));
      assert!(a.apply(vec![page("lost", s)], 3).is_err_and(|e| is_why(&e)));
      assert!(a.refresh().is_err_and(|e| is_why(&e)));
    }
    assert_eq!(log_of(&a), files, "nothing is written");
    // the right header comes, with the log still away, and then all
    assert!(matches!(
      follow(&mut a, Some(right.clone()), false),
      Err(StoreError::OwnLogUnreadable)
    ));
    assert!(a.pause_reason().is_none());
    follow(&mut a, Some(right.clone()), true).unwrap();
    a.apply(vec![page("more", s)], 4).unwrap();
  }
  // a folder that is away as a whole says nothing about the format
  assert!(follow(&mut a, None, false).is_err());
  assert!(a.pause_reason().is_none());
}
