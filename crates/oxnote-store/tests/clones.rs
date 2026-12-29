//! Installations that were cloned or restored: whoever finds its log continued by somebody else, or cut short, takes a
//! new device id before it writes again.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use common::*;
use oxnote_core::{NotebookId, PageId, SectionId};
use oxnote_store::{
  FOLDER_FORMAT, Installation, Level, Lock, MemoryInstallation, MemoryStorage, Op, OwnLog, Storage, Store, StoreError,
};
use uuid::Uuid;

const S: SectionId = SectionId(Uuid::from_u128(10));

fn installation(n: u128) -> MemoryInstallation {
  MemoryInstallation::new(device(n))
}

/// The same installation on another machine: a copied profile.
fn copy_of(profile: &MemoryInstallation) -> MemoryInstallation {
  let copy = MemoryInstallation::default();
  copy.load_json(&profile.to_json());
  copy
}

fn folder() -> MemoryStorage {
  folder_of(NOTEBOOK)
}

fn folder_of(notebook: NotebookId) -> MemoryStorage {
  let mut storage = MemoryStorage::new();
  let header = format!(r#"{{"format":{FOLDER_FORMAT},"notebook":"{}"}}"#, notebook.0);
  storage.put("oxnote.json", header.into_bytes());
  storage
}

fn open<T: Storage>(storage: T, installation: &(impl Installation + Clone + 'static)) -> Store<T> {
  Store::open_as(storage, Some(MemoryStorage::new()), installation.clone()).unwrap()
}

fn write<T: Storage>(store: &mut Store<T>, titles: &[&str]) {
  for title in titles {
    let page = PageId(Uuid::new_v5(&S.0, title.as_bytes()));
    store.apply(vec![create_page(page, S, "a0", title)], 0).unwrap();
  }
}

/// Opens the folder, writes and closes it again.
fn session(storage: MemoryStorage, profile: &MemoryInstallation, titles: &[&str]) -> (MemoryStorage, Uuid) {
  let mut store = open(storage, profile);
  write(&mut store, titles);
  store.end_session();
  let device = store.device();
  (store.into_storage(), device)
}

/// A notebook that `profile` wrote and closed.
fn written(profile: &MemoryInstallation) -> MemoryStorage {
  let mut store = open(folder(), profile);
  store.apply(vec![create_section(S, "a0", "S")], 0).unwrap();
  write(&mut store, &["one", "two"]);
  store.end_session();
  store.into_storage()
}

fn titles<T: Storage>(store: &Store<T>) -> Vec<String> {
  let mut out: Vec<String> = store.notebook().pages().map(|p| p.title.clone()).collect();
  out.sort();
  out
}

fn problems<T: Storage>(store: &Store<T>) -> Vec<String> {
  let lines = store.sync_status().lines().into_iter();
  lines.filter(|l| l.level == Level::Problem).map(|l| l.text).collect()
}

fn log(d: Uuid, n: u32) -> String {
  format!("log/{d}/{n:08}.jsonl")
}

/// Refreshes a store whose own log is away; a folder that is not there at all has no header either.
fn refresh_away(store: &mut Store<Flaky>, what: &str) {
  match what {
    "offline" => assert!(matches!(store.refresh(), Err(StoreError::MissingHeader))),
    _ => drop(store.refresh().unwrap()),
  }
}

fn is_away(e: &StoreError, what: &str) -> bool {
  match what {
    "offline" => matches!(e, StoreError::MissingHeader),
    _ => matches!(e, StoreError::OwnLogUnreadable),
  }
}

fn devices(storage: &MemoryStorage) -> Vec<String> {
  storage.list("log").unwrap()
}

#[test]
fn one_installation_keeps_its_id() {
  let me = installation(1);
  let mut storage = written(&me);
  for i in 0..3 {
    let (after, d) = session(storage, &me, &[&format!("page {i}")]);
    assert_eq!(d, device(1));
    storage = after;
  }
  // a session that ends without an edit, and one that writes on after its end
  (storage, _) = session(storage, &me, &[]);
  let mut store = open(storage, &me);
  store.end_session();
  write(&mut store, &["later"]);
  store.end_session();
  // the folder may have moved
  let mut store = open(store.into_storage(), &me);
  write(&mut store, &["last"]);
  assert_eq!(devices(store.storage()), [device(1).to_string()]);
  assert_eq!(titles(&store).len(), 7);
  assert_eq!(problems(&store), [""; 0]);
}

#[test]
fn a_session_over_several_segments_is_recognized() {
  let me = installation(1);
  let mut storage = written(&me);
  for (i, end) in [true, false, true, false].into_iter().enumerate() {
    let mut store = open(storage, &me);
    store.set_segment_limit(300);
    for n in 0..5 {
      write(&mut store, &[&format!("{i}.{n}")]);
    }
    if end {
      store.end_session();
    }
    assert_eq!(store.device(), device(1), "session {i}");
    storage = store.into_storage();
  }
  assert!(storage.list(&format!("log/{}", device(1))).unwrap().len() > 5);
  // the clone changed a segment that was full already
  let first = log(device(1), 1);
  let other = String::from_utf8(storage.files()[&first].clone()).unwrap();
  storage.put(&first, other.replacen("0.", "X.", 1).into_bytes());
  let (_, d) = session(open_and_close(storage, &me), &me, &[]);
  assert_ne!(d, device(1));
}

fn open_and_close(storage: MemoryStorage, me: &MemoryInstallation) -> MemoryStorage {
  open(storage, me).into_storage()
}

#[test]
fn a_clone_takes_a_new_id_before_its_first_write() {
  let me = installation(1);
  let start = written(&me);
  let clone = copy_of(&me);
  let (theirs, d) = session(start.clone(), &clone, &["theirs"]);
  assert_eq!(d, device(1), "nothing to notice yet");

  // found while running, or when opening
  let running_profile = copy_of(&me);
  let mut running = open(start, &running_profile);
  running
    .storage_mut()
    .put(&log(device(1), 0), theirs.files()[&log(device(1), 0)].clone());
  assert!(running.refresh().unwrap() > 0);
  let mut opened = open(theirs, &me);

  for (store, profile) in [(&mut opened, &me), (&mut running, &running_profile)] {
    let new = store.device();
    assert_ne!(new, device(1));
    let before = store.storage().files()[&log(device(1), 0)].clone();
    write(store, &["mine"]);
    assert_eq!(store.storage().files()[&log(device(1), 0)], before);
    assert_eq!(titles(store), ["mine", "one", "theirs", "two"]);
    assert_eq!(problems(store), [""; 0]);
    let status = store.sync_status();
    assert!(status.devices[0].this_device);
    assert_eq!((status.devices[0].device, status.devices[0].ops), (new, 1));
    assert_eq!((status.devices[1].device, status.devices[1].ops), (device(1), 4));
    assert!(!status.devices[1].this_device);
    // and it stays
    store.end_session();
    let (_, d) = session(store.storage().clone(), profile, &["again"]);
    assert_eq!(d, new);
  }
  // the other one goes on as before and reads both
  let (all, d) = session(opened.into_storage(), &clone, &["more"]);
  assert_eq!(d, device(1));
  assert_eq!(titles(&open(all, &clone)), ["mine", "more", "one", "theirs", "two"]);
}

#[test]
fn clones_that_both_wrote_clash_once_and_then_part() {
  let me = installation(1);
  let start = written(&me);
  let clone = copy_of(&me);
  let (mine, _) = session(start.clone(), &me, &["mine"]);
  let (theirs, _) = session(start, &clone, &["theirs"]);
  // the sync client keeps both versions
  let mut shared = mine;
  let copy = format!("log/{}/00000000 (1).jsonl", device(1));
  shared.put(&copy, theirs.files()[&log(device(1), 0)].clone());
  let (shared, a) = session(shared, &me, &["mine two"]);
  let (shared, b) = session(shared, &clone, &["theirs two"]);
  let (shared, a2) = session(shared, &me, &["mine three"]);
  assert!(a != device(1) && b != device(1) && a != b);
  assert_eq!(a, a2);
  let store = open(shared, &clone);
  assert_eq!(store.device(), b);
  assert_eq!(
    titles(&store),
    ["mine", "mine three", "mine two", "one", "theirs", "theirs two", "two"]
  );
  let clashes: Vec<_> = store
    .sync_status()
    .devices
    .into_iter()
    .map(|d| (d.device, d.clashes))
    .collect();
  for (d, c) in clashes {
    assert_eq!(c, if d == device(1) { vec![(4, 4)] } else { vec![] }, "{d}");
  }
}

#[test]
fn a_restored_profile_takes_a_new_id() {
  let me = installation(1);
  let start = written(&me);
  let backup = me.to_json();
  let (later, _) = session(start, &me, &["after the backup"]);
  me.load_json(&backup);
  let (_, d) = session(later.clone(), &me, &["now"]);
  assert_ne!(d, device(1));
  // a profile from before this notebook, or with the id only
  let fresh = installation(1);
  let mut store = open(later, &fresh);
  assert_ne!(store.device(), device(1));
  write(&mut store, &["now"]);
  assert_eq!(problems(&store), [""; 0]);
}

#[test]
fn an_older_copy_of_the_folder_is_continued_under_a_new_id() {
  let me = installation(1);
  let old = written(&me);
  let (new, _) = session(old.clone(), &me, &["three"]);
  // found when opening, and while running
  let running_profile = copy_of(&me);
  let mut running = open(new.clone(), &running_profile);
  running
    .storage_mut()
    .put(&log(device(1), 0), old.files()[&log(device(1), 0)].clone());
  running.refresh().unwrap();
  for mut store in [open(old, &me), running] {
    assert!(store.writable());
    let id = store.device();
    assert_ne!(id, device(1));
    write(&mut store, &["on the old copy"]);
    assert_eq!(titles(&store), ["on the old copy", "one", "two"]);
    // the lost operation comes back
    store
      .storage_mut()
      .put(&log(device(1), 0), new.files()[&log(device(1), 0)].clone());
    store.refresh().unwrap();
    assert_eq!(store.device(), id);
    write(&mut store, &["and on"]);
    assert_eq!(titles(&store), ["and on", "on the old copy", "one", "three", "two"]);
    assert_eq!(problems(&store), [""; 0]);
  }
  // nobody else writes as the old id: it goes on where its log is whole
  assert_eq!(session(new, &me, &["four"]).1, device(1));
}

#[test]
fn copies_of_a_notebook_do_not_take_ids_from_each_other() {
  let me = installation(1);
  let mut copies = vec![written(&me)];
  copies.push(copies[0].clone());
  copies.push(copies[0].clone());
  let mut ids: Vec<BTreeSet<Uuid>> = vec![BTreeSet::new(); 3];
  for round in 0..6 {
    for i in [0, 1, 2, 1, 0] {
      // sometimes without an edit
      let title = format!("{round} in {i}");
      let edits: &[&str] = if round % 3 == 1 { &[] } else { &[&title] };
      let (after, d) = session(copies[i].clone(), &me, edits);
      copies[i] = after;
      ids[i].insert(d);
    }
  }
  assert!(ids.iter().all(|i| i.len() == 1), "{ids:?}");
  // the copies meet: nothing clashes
  let mut all = copies[0].clone();
  for c in &copies[1..] {
    for (path, data) in c.files() {
      if all.files().get(path).is_none_or(|d| d.len() < data.len()) {
        all.put(path, data.clone());
      }
    }
  }
  let store = open(all, &installation(9));
  assert_eq!(problems(&store), [""; 0]);
  assert_eq!(titles(&store).len(), 2 + 3 * 4);
}

#[test]
fn a_crash_is_no_clone() {
  let me = installation(1);
  // before the first session of the notebook ended
  let mut store = open(folder(), &me);
  store.apply(vec![create_section(S, "a0", "S")], 0).unwrap();
  write(&mut store, &["one"]);
  let mut storage = store.into_storage();
  for i in 0..4 {
    let mut store = open(storage, &me);
    assert_eq!(store.device(), device(1));
    write(&mut store, &[&format!("a{i}"), &format!("b{i}")]);
    storage = store.into_storage();
    if i % 2 == 1 {
      // the last line was cut off
      let last = storage.list(&format!("log/{}", device(1))).unwrap().pop().unwrap();
      storage
        .append(&format!("log/{}/{last}", device(1)), br#"{"seq":99,"clo"#)
        .unwrap();
    }
  }
  // an orderly session after the torn line, then nobody wrote
  let (storage, _) = session(storage, &me, &[]);
  let (storage, d) = session(storage, &me, &["end"]);
  assert_eq!(d, device(1));
  assert_eq!(titles(&open(storage, &me)).len(), 10);
}

/// The folder was replaced by an older one after a crash: whoever completes the log again need not be this
/// installation.
#[test]
fn a_crashed_session_is_not_continued_after_an_older_folder() {
  let me = installation(1);
  let old = written(&me);
  let (new, _) = session(old.clone(), &me, &["three"]);
  let clone = copy_of(&me);
  drop(open(new.clone(), &me));
  let (mut folder, id) = session(old, &me, &["on the old copy"]);
  assert_ne!(id, device(1));
  let (theirs, d) = session(new, &clone, &["theirs"]);
  assert_eq!(d, device(1));
  folder.put(&log(d, 0), theirs.files()[&log(d, 0)].clone());
  let (folder, d) = session(folder, &me, &["mine"]);
  assert_ne!(d, device(1));
  assert_eq!(
    titles(&open(folder, &me)),
    ["mine", "on the old copy", "one", "theirs", "three", "two"]
  );
}

#[test]
fn numbers_only_a_copy_held_are_not_given_out_again() {
  let me = installation(1);
  let start = written(&me);
  let (theirs, _) = session(start.clone(), &copy_of(&me), &["theirs"]);
  let copy = format!("log/{}/00000000 (1).jsonl", device(1));
  let mut shared = start;
  shared.put(&copy, theirs.files()[&log(device(1), 0)].clone());
  let mut store = open(shared, &me);
  let copied = store.storage().files()[&copy].clone();
  store.storage_mut().delete(&copy);
  store.end_session();
  let (mut shared, _) = session(store.into_storage(), &me, &["mine"]);
  shared.put(&copy, copied);
  let store = open(shared, &me);
  assert_eq!(titles(&store), ["mine", "one", "theirs", "two"]);
  assert_eq!(problems(&store), [""; 0]);
}

#[test]
fn nothing_is_written_behind_bytes_that_arrived_since_the_last_look() {
  let me = installation(1);
  let start = written(&me);
  let mut store = open(start.clone(), &me);
  let (theirs, _) = session(start, &copy_of(&me), &["theirs"]);
  store
    .storage_mut()
    .put(&log(device(1), 0), theirs.files()[&log(device(1), 0)].clone());
  write(&mut store, &["mine"]);
  assert_ne!(store.device(), device(1));
  store.refresh().unwrap();
  assert_eq!(titles(&store), ["mine", "one", "theirs", "two"]);
  assert_eq!(problems(&store), [""; 0]);
}

/// Fails to store anything from call number `left` on, like a full disk or a process that dies there.
#[derive(Clone)]
struct Failing {
  inner: MemoryInstallation,
  left: Arc<Mutex<usize>>,
  no_lock: Arc<AtomicBool>,
}

impl Failing {
  fn new(inner: &MemoryInstallation, left: usize) -> Self {
    Self {
      inner: inner.clone(),
      left: Arc::new(Mutex::new(left)),
      no_lock: Arc::default(),
    }
  }

  fn step(&self) -> io::Result<()> {
    let mut left = self.left.lock().unwrap();
    *left = left.checked_sub(1).ok_or_else(|| io::Error::other("read-only"))?;
    Ok(())
  }
}

impl Installation for Failing {
  fn device(&self) -> Option<Uuid> {
    self.inner.device()
  }

  fn replace_device(&mut self, old: Option<Uuid>, new: Uuid) -> io::Result<Uuid> {
    // two steps: the records go first
    self.step()?;
    if let Some(old) = old {
      self.inner.forget(old)?;
    }
    self.step()?;
    self.inner.replace_device(old, new)
  }

  fn forget(&mut self, device: Uuid) -> io::Result<()> {
    self.step()?;
    self.inner.forget(device)
  }

  fn logs(&self, notebook: NotebookId) -> BTreeMap<Uuid, OwnLog> {
    self.inner.logs(notebook)
  }

  fn write_log(&mut self, notebook: NotebookId, device: Uuid, log: &OwnLog) -> io::Result<()> {
    self.step()?;
    self.inner.write_log(notebook, device, log)
  }

  fn knows(&self, notebook: NotebookId, device: Uuid) -> bool {
    self.inner.knows(notebook, device)
  }

  fn lock(&mut self, notebook: NotebookId, device: Uuid) -> io::Result<Lock> {
    match self.no_lock.load(Ordering::Relaxed) {
      true => Err(io::Error::other("no lock")),
      false => self.inner.lock(notebook, device),
    }
  }
}

#[test]
fn writing_goes_on_when_the_installation_cannot_remember_it() {
  let me = installation(1);
  let mut storage = written(&me);
  // one that never remembers anything: the log grew since the record, so every session is a new device
  let mut ids = BTreeSet::new();
  for i in 0..3 {
    let mut store = open(storage, &Failing::new(&me, 0));
    write(&mut store, &[&format!("page {i}")]);
    store.refresh().unwrap();
    write(&mut store, &[&format!("page {i} more")]);
    store.end_session();
    ids.insert(store.device());
    assert_eq!(problems(&store), [""; 0]);
    storage = store.into_storage();
  }
  assert_eq!(ids.len(), 3);
  assert_eq!(titles(&open(storage, &me)).len(), 8);
  // without any id at all
  let mut store = open(folder(), &Failing::new(&MemoryInstallation::default(), 0));
  assert!(!store.device().is_nil());
  store.apply(vec![create_section(S, "a0", "S")], 0).unwrap();
  write(&mut store, &["one"]);
}

/// The process dies at any point of a switch, before or after its edits: the next open never gives a number out twice.
#[test]
fn a_crash_at_every_step_of_a_switch_is_safe() {
  for steps in 0..8 {
    for edits in 0..3 {
      let me = installation(1);
      let start = written(&me);
      let clone = copy_of(&me);
      let (theirs, _) = session(start, &clone, &["theirs"]);
      let mut store = open(theirs.clone(), &Failing::new(&me, steps));
      for e in 0..edits {
        write(&mut store, &[&format!("before {e}")]);
      }
      let crashed = store.into_storage();
      let (after, d) = session(crashed, &me, &["after"]);
      assert_ne!(d, device(1), "{steps} {edits}");
      let (_, again) = session(after.clone(), &me, &[]);
      assert_eq!(d, again, "{steps} {edits}");
      // what the clone writes in the meantime clashes with none of it
      let (more, _) = session(theirs, &clone, &["more"]);
      let mut all = after;
      all.put(&log(device(1), 0), more.files()[&log(device(1), 0)].clone());
      let store = open(all, &me);
      assert_eq!(problems(&store), [""; 0], "{steps} {edits}");
      assert_eq!(titles(&store).len(), 5 + edits, "{steps} {edits}");
    }
  }
}

#[test]
fn a_switch_in_one_notebook_reaches_the_other_open_one() {
  let me = installation(1);
  let other_id = NotebookId(Uuid::from_u128(0xb00d));
  let start = written(&me);
  let mut a = open(start.clone(), &me);
  let mut b = open(folder_of(other_id), &me);
  b.apply(vec![create_section(S, "a0", "S")], 0).unwrap();
  write(&mut b, &["b one"]);
  let (theirs, _) = session(start, &copy_of(&me), &["theirs"]);
  a.storage_mut()
    .put(&log(device(1), 0), theirs.files()[&log(device(1), 0)].clone());
  a.refresh().unwrap();
  let new = a.device();
  assert_ne!(new, device(1));
  // the clone may write there too: at its next look the other notebook follows, to the same id
  assert_eq!(b.device(), device(1));
  assert_eq!(b.refresh().unwrap(), 0);
  assert_eq!(b.device(), new);
  write(&mut b, &["b two"]);
  write(&mut a, &["a three"]);
  a.end_session();
  b.end_session();
  assert_eq!(titles(&b), ["b one", "b two"]);
  assert_eq!(problems(&b), [""; 0]);
  // a notebook opened later starts with it, and both stay with it
  let third = open(folder_of(NotebookId(Uuid::from_u128(0xb00e))), &me);
  assert_eq!(third.device(), new);
  assert_eq!(session(a.into_storage(), &me, &["x"]).1, new);
  assert_eq!(session(b.into_storage(), &me, &["y"]).1, new);
}

#[test]
fn an_id_given_up_elsewhere_is_not_left_while_the_log_cannot_be_read() {
  type Break = fn(&mut Flaky);
  let ways: [(&str, Break); 3] = [
    ("segment", |s| {
      s.fail.insert(log(device(1), 0));
    }),
    ("folder", |s| {
      s.fail.insert(format!("log/{}", device(1)));
    }),
    ("offline", |s| s.inner = MemoryStorage::new()),
  ];
  for (what, damage) in ways {
    let me = installation(1);
    let start = written(&me);
    let whole = Flaky {
      inner: start.clone(),
      ..Flaky::default()
    };
    let mut store = open(whole, &me);
    write(&mut store, &["three"]);
    let there = store.storage().inner.clone();
    // another notebook of this installation finds a clone and gives the id up
    let mut other = open(start.clone(), &me);
    let (theirs, _) = session(start, &copy_of(&me), &["theirs"]);
    let path = log(device(1), 0);
    other.storage_mut().put(&path, theirs.files()[&path].clone());
    other.refresh().unwrap();
    let new = other.device();
    assert_ne!(new, device(1));

    damage(store.storage_mut());
    for _ in 0..2 {
      refresh_away(&mut store, what);
      assert!(!store.writable(), "{what}");
      assert_eq!(store.device(), device(1), "{what}");
      assert_eq!(titles(&store), ["one", "three", "two"], "{what}");
    }
    let edit = store.apply(vec![create_section(SectionId::new(), "a1", "T")], 0);
    assert!(edit.is_err_and(|e| is_away(&e, what)), "{what}");

    let storage = store.storage_mut();
    storage.fail.clear();
    storage.inner = there;
    store.refresh().unwrap();
    assert_eq!(store.device(), new, "{what}");
    write(&mut store, &["four"]);
    assert_eq!(titles(&store), ["four", "one", "three", "two"], "{what}");
    assert_eq!(problems(&store), [""; 0], "{what}");
  }
}

#[test]
fn reading_changes_nothing_and_names_the_own_id() {
  let none = MemoryInstallation::default();
  let me = installation(1);
  let start = written(&me);
  let read = |storage: &MemoryStorage, me: &MemoryInstallation| {
    let before = me.to_json();
    let store = Store::<_, MemoryStorage>::open_read_only_as(storage.clone(), None, me.clone()).unwrap();
    assert!(store.is_read_only());
    assert_eq!(me.to_json(), before);
    store.device()
  };
  assert_eq!(read(&start, &none), Uuid::nil());
  assert_eq!(read(&start, &me), device(1));
  let (theirs, _) = session(start.clone(), &copy_of(&me), &["theirs"]);
  // nobody switched yet
  assert_eq!(read(&theirs, &me), device(1));
  let (after, new) = session(theirs, &me, &["mine"]);
  assert_eq!(read(&after, &me), new);
  // beside a running session
  let mut running = open(after, &me);
  write(&mut running, &["more"]);
  assert_eq!(read(running.storage(), &me), new);
}

#[test]
fn an_unreadable_own_log_pauses_and_keeps_the_id() {
  let me = installation(1);
  let start = written(&me);
  let whole = start.files()[&log(device(1), 0)].clone();
  let flaky = |storage: MemoryStorage| Flaky {
    inner: storage,
    ..Flaky::default()
  };
  type Break = fn(&mut Flaky);
  let path = log(device(1), 0);
  let ways: [(&str, Break); 4] = [
    ("segment", |s| {
      s.fail.insert(log(device(1), 0));
    }),
    ("folder", |s| {
      s.fail.insert(format!("log/{}", device(1)));
    }),
    ("placeholder", |s| {
      s.inner.delete(&log(device(1), 0));
      let stub = format!("log/{}/.00000000.jsonl.icloud", device(1));
      s.inner.put(&stub, b"bplist00".to_vec());
    }),
    ("offline", |s| s.inner = MemoryStorage::new()),
  ];
  for (what, damage) in ways {
    let mut opened = None;
    if what != "offline" {
      let mut storage = flaky(start.clone());
      damage(&mut storage);
      opened = Some(open(storage, &copy_of(&me)));
    }
    let mut running = open(flaky(start.clone()), &copy_of(&me));
    damage(running.storage_mut());
    if what == "placeholder" {
      // an edit finds it before a refresh does
      let edit = running.apply(vec![create_section(SectionId::new(), "a1", "T")], 0);
      assert!(matches!(edit, Err(StoreError::OwnLogUnreadable)));
    }
    refresh_away(&mut running, what);
    for store in opened.iter_mut().chain([&mut running]) {
      for _ in 0..2 {
        assert!(!store.writable(), "{what}");
        let edit = store.apply(vec![create_section(SectionId::new(), "a1", "T")], 0);
        assert!(edit.is_err_and(|e| is_away(&e, what)), "{what}");
        refresh_away(store, what);
      }
      *store.storage_mut() = flaky(start.clone());
      store.storage_mut().inner.put(&path, whole.clone());
      store.refresh().unwrap();
      assert!(store.writable(), "{what}");
      write(store, &["three"]);
      assert_eq!(store.device(), device(1), "{what}");
      assert_eq!(titles(store), ["one", "three", "two"], "{what}");
      assert_eq!(problems(store), [""; 0], "{what}");
    }
  }
}

#[test]
fn a_folder_that_went_offline_is_not_written() {
  let me = installation(1);
  let mut store = open(written(&me), &me);
  // no refresh has noticed yet
  let folder = std::mem::take(store.storage_mut());
  let edit = store.apply(vec![create_section(SectionId::new(), "a1", "T")], 0);
  assert!(matches!(edit, Err(StoreError::OwnLogUnreadable)));
  assert!(store.storage().files().is_empty());
  *store.storage_mut() = folder;
  store.refresh().unwrap();
  write(&mut store, &["three"]);
  assert_eq!(store.device(), device(1));
}

/// Saving again right after the cause is fixed must work, no refresh may have run in between.
#[test]
fn an_edit_that_could_not_look_at_the_own_log_can_be_tried_again() {
  let edit = |store: &mut Store<Flaky>| store.apply(vec![create_section(SectionId::new(), "a1", "T")], 0);
  for (what, cloned) in [
    ("segment", false),
    ("segment", true),
    ("placeholder", false),
    ("offline", false),
  ] {
    let me = installation(1);
    let start = written(&me);
    let (longer, _) = session(start.clone(), &copy_of(&me), &["theirs"]);
    let flaky = |inner| Flaky {
      inner,
      ..Flaky::default()
    };
    let mut store = open(flaky(start.clone()), &me);
    let path = log(device(1), 0);
    match what {
      "segment" => drop(store.storage_mut().fail.insert(path)),
      "offline" => store.storage_mut().inner = MemoryStorage::new(),
      _ => {
        store.storage_mut().inner.delete(&path);
        let stub = format!("log/{}/.00000000.jsonl.icloud", device(1));
        store.storage_mut().inner.put(&stub, b"bplist00".to_vec());
      }
    }
    for _ in 0..2 {
      assert!(matches!(edit(&mut store), Err(StoreError::OwnLogUnreadable)), "{what}");
      assert!(!store.writable(), "{what}");
    }
    *store.storage_mut() = flaky(if cloned { longer } else { start });
    edit(&mut store).unwrap();
    assert!(store.writable(), "{what}");
    assert_eq!(store.device() != device(1), cloned, "{what}");
  }
}

/// What a refresh could not read is not settled by the length of a file.
#[test]
fn an_edit_does_not_end_a_pause_that_a_refresh_found() {
  let me = installation(1);
  let path = log(device(1), 0);
  let mut store = open(
    Flaky {
      inner: written(&me),
      ..Flaky::default()
    },
    &me,
  );
  store.storage_mut().fail.insert(path.clone());
  let edit = |store: &mut Store<Flaky>| store.apply(vec![create_section(SectionId::new(), "a1", "T")], 0);
  assert!(edit(&mut store).is_err());
  store.refresh().unwrap();
  store.storage_mut().fail.clear();
  assert!(matches!(edit(&mut store), Err(StoreError::OwnLogUnreadable)));
  store.refresh().unwrap();
  edit(&mut store).unwrap();
}

#[test]
fn an_own_segment_that_is_gone_leads_to_a_new_id() {
  let me = installation(1);
  let mut store = open(written(&me), &me);
  let gone = store.storage().files()[&log(device(1), 0)].clone();
  store.storage_mut().delete(&log(device(1), 0));
  assert!(store.refresh().unwrap() > 0);
  assert!(store.writable());
  // an edit of what no file holds would be lost with it
  assert_eq!(titles(&store), [""; 0]);
  write(&mut store, &["three"]);
  assert_ne!(store.device(), device(1));
  store.storage_mut().put(&log(device(1), 0), gone);
  store.refresh().unwrap();
  assert_eq!(titles(&store), ["one", "three", "two"]);
}

/// What an edit reads while it takes the lock of its new id is not lost on the host.
#[test]
fn an_edit_that_switches_the_id_leaves_its_news_for_the_next_refresh() {
  let me = installation(1);
  let start = written(&me);
  let mut store = open(start.clone(), &me);
  let (theirs, _) = session(start, &copy_of(&me), &["theirs"]);
  store
    .storage_mut()
    .put(&log(device(1), 0), theirs.files()[&log(device(1), 0)].clone());
  write(&mut store, &["mine"]);
  assert_eq!(titles(&store), ["mine", "one", "theirs", "two"], "read with the lock");
  assert_eq!(store.refresh().unwrap(), 1);
  assert_eq!(store.refresh().unwrap(), 0);
}

/// A clone's next segment arrived since the last refresh, whole or cut off, and the own one is full.
#[test]
fn a_full_segment_is_not_continued_in_a_file_of_somebody_else() {
  for (cut, stub) in [(0, false), (30, false), (0, true)] {
    let me = installation(1);
    let start = written(&me);
    let mut store = open(start.clone(), &me);
    let mut theirs = open(start, &copy_of(&me));
    for s in [&mut store, &mut theirs] {
      s.set_segment_limit(1);
    }
    write(&mut theirs, &["theirs"]);
    let next = log(device(1), 1);
    let data = theirs.storage().files()[&next].clone();
    let whole = data.len();
    match stub {
      true => {
        let name = format!("log/{}/.00000001.jsonl.icloud", device(1));
        store.storage_mut().put(&name, b"bplist00".to_vec());
        let edit = store.apply(vec![create_section(SectionId::new(), "a1", "T")], 0);
        assert!(matches!(edit, Err(StoreError::OwnLogUnreadable)));
        store.storage_mut().delete(&name);
      }
      false => store.storage_mut().put(&next, data[..whole - cut].to_vec()),
    }
    store.storage_mut().put(&next, data[..whole - cut].to_vec());
    write(&mut store, &["mine"]);
    assert_ne!(store.device(), device(1), "{cut} {stub}");
    assert_eq!(store.storage().files()[&next].len(), whole - cut, "{cut} {stub}");
    store.storage_mut().put(&next, data);
    let all = open(store.into_storage(), &installation(9));
    assert_eq!(titles(&all), ["mine", "one", "theirs", "two"], "{cut} {stub}");
    assert_eq!(problems(&all), [""; 0], "{cut} {stub}");
  }
}

/// The same in the middle of one large edit: what is left of it goes to the new id.
#[test]
fn an_edit_over_several_segments_parts_where_somebody_else_wrote() {
  let me = installation(1);
  let start = written(&me);
  let mut store = open(start.clone(), &me);
  store.set_segment_limit(1);
  let mut foreign = start.files()[&log(device(1), 0)].clone();
  foreign.truncate(40);
  store.storage_mut().put(&log(device(1), 3), foreign.clone());
  let pages = (0..6).map(|i| create_page(PageId(device(100 + i)), S, "a0", &format!("p{i}")));
  store.apply(pages.collect(), 0).unwrap();
  assert_ne!(store.device(), device(1));
  assert_eq!(store.storage().files()[&log(device(1), 3)], foreign);
  let all = open(store.into_storage(), &installation(9));
  assert_eq!(titles(&all), ["one", "p0", "p1", "p2", "p3", "p4", "p5", "two"]);
}

/// The line was cut off long ago and other segments follow: nothing will ever complete it.
#[test]
fn an_old_torn_line_does_not_pause_an_older_folder() {
  let me = installation(1);
  let mut torn = written(&me);
  drop(open(torn.clone(), &me));
  torn.append(&log(device(1), 0), br#"{"seq":4,"clo"#).unwrap();
  let (older, d) = session(torn, &me, &["three"]);
  assert_eq!(d, device(1), "the torn line is its own");
  assert_eq!(devices(&older).len(), 1);
  let (new, d) = session(older.clone(), &me, &["four"]);
  assert_eq!(d, device(1));
  let mut running = open(new.clone(), &copy_of(&me));
  *running.storage_mut() = older.clone();
  running.refresh().unwrap();
  for mut store in [open(older, &me), running] {
    assert!(store.writable());
    write(&mut store, &["on the old copy"]);
    assert_ne!(store.device(), device(1));
    // and the operation it lacks comes back
    copy_files(&new, store.storage_mut());
    store.refresh().unwrap();
    assert_eq!(titles(&store), ["four", "on the old copy", "one", "three", "two"]);
    assert!(store.writable());
  }
}

/// A line that is still arriving: a needless new id at worst, never a pause or a lost operation.
#[test]
fn a_half_delivered_own_log_does_not_pause() {
  let me = installation(1);
  let start = written(&me);
  let path = log(device(1), 0);
  let whole = start.files()[&path].clone();
  let mut cut = start.clone();
  cut.put(&path, whole[..whole.len() - 20].to_vec());
  let mut running = open(start, &copy_of(&me));
  *running.storage_mut() = cut.clone();
  running.refresh().unwrap();
  for mut store in [open(cut, &me), running] {
    write(&mut store, &["three"]);
    store.storage_mut().put(&path, whole.clone());
    store.refresh().unwrap();
    write(&mut store, &["four"]);
    assert_eq!(titles(&store), ["four", "one", "three", "two"]);
    assert_eq!(problems(&store), [""; 0]);
  }
}

/// Appends fail after `part` of the bytes were written.
struct Full {
  inner: MemoryStorage,
  part: Option<fn(usize) -> usize>,
}

impl Storage for Full {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    self.inner.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.inner.read_from(path, offset)
  }
  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.inner.len(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    let Some(part) = self.part else {
      return self.inner.append(path, data);
    };
    self.inner.append(path, &data[..part(data.len())])?;
    Err(io::Error::other("disk full"))
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    self.inner.rename(from, to)
  }
  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.inner.remove(path)
  }
}

/// Only what the failed append itself left in the log is the store's own.
#[test]
fn a_failed_append_does_not_vouch_for_what_others_wrote() {
  type Part = fn(usize) -> usize;
  let parts: [(&str, Part); 4] = [
    ("none", |_| 0),
    ("half", |n| n / 2),
    ("no newline", |n| n - 1),
    ("all", |n| n),
  ];
  for (what, part) in parts {
    for foreign in [false, true] {
      let me = installation(1);
      let start = written(&me);
      let (theirs, _) = session(start.clone(), &copy_of(&me), &["theirs"]);
      let mut store = open(
        Full {
          inner: start,
          part: Some(part),
        },
        &me,
      );
      let edit = || vec![create_page(PageId(device(77)), S, "a0", "mine")];
      assert!(store.apply(edit(), 0).is_err());
      store.storage_mut().part = None;
      if foreign {
        // the clone's version takes the place of ours, which the sync client keeps beside it
        let path = log(device(1), 0);
        let ours = store.storage().inner.files()[&path].clone();
        let copy = path.replace(".jsonl", " (1).jsonl");
        store.storage_mut().inner.put(&copy, ours);
        store.storage_mut().inner.put(&path, theirs.files()[&path].clone());
      }
      store.reconcile_append().unwrap();
      let landed = store.meta().pages.contains_key(&PageId(device(77)));
      assert_eq!(landed, what == "all", "{what} {foreign}");
      if !landed {
        store.apply(edit(), 0).unwrap();
      }
      write(&mut store, &["more"]);
      assert_eq!(store.device() != device(1), foreign, "{what} {foreign}");
      let mut expected = vec!["mine", "more", "one", "two"];
      if foreign {
        expected.insert(3, "theirs");
      }
      let all = open(store.into_storage().inner, &installation(9));
      assert_eq!(titles(&all), expected, "{what} {foreign}");
    }
  }
}

/// The log of a crashed session cannot be compared for a moment: that says nothing about who wrote it.
#[test]
fn a_read_error_after_a_crash_pauses_and_keeps_the_id() {
  let me = installation(1);
  let mut crashed = open(written(&me), &me);
  write(&mut crashed, &["three"]);
  let storage = Shaky {
    inner: crashed.into_storage(),
    whole_reads: 0.into(),
  };
  // the log is read once for its operations, then again up to where the crashed session began
  let mut paused = 0;
  for reads in 1..8 {
    storage.whole_reads.set(reads);
    let profile = copy_of(&me);
    let mut store = open(storage.clone(), &profile);
    paused += u32::from(!store.writable());
    store.storage_mut().whole_reads.set(0);
    store.refresh().unwrap();
    assert!(store.writable(), "{reads}");
    write(&mut store, &["four"]);
    assert_eq!(store.device(), device(1), "{reads}");
    assert_eq!(titles(&store), ["four", "one", "three", "two"], "{reads}");
  }
  assert!(paused > 0);
}

/// The n-th read of a log from its start fails.
#[derive(Clone)]
struct Shaky {
  inner: MemoryStorage,
  whole_reads: std::cell::Cell<u32>,
}

impl Storage for Shaky {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    self.inner.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    if path.starts_with("log/") && offset == 0 && self.whole_reads.get() > 0 {
      self.whole_reads.set(self.whole_reads.get() - 1);
      if self.whole_reads.get() == 0 {
        return Err(io::Error::other("busy"));
      }
    }
    self.inner.read_from(path, offset)
  }
  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.inner.len(path)
  }
  fn stat(&self, path: &str) -> io::Result<Option<oxnote_store::FileStat>> {
    self.inner.stat(path)
  }
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.append(path, data)
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.create_new(path, data)
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.replace(path, data)
  }
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    self.inner.rename(from, to)
  }
  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.inner.remove(path)
  }
}

#[test]
fn an_idle_refresh_opens_no_file() {
  let me = installation(1);
  let storage = Flaky {
    inner: written(&me),
    ..Flaky::default()
  };
  let mut store = open(storage, &me);
  write(&mut store, &["three"]);
  store.refresh().unwrap();
  let read = store.storage().read.get();
  for _ in 0..3 {
    assert_eq!(store.refresh().unwrap(), 0);
  }
  assert_eq!(store.storage().read.get(), read);
}

#[test]
fn a_snapshot_survives_the_switch() {
  let me = installation(1);
  let start = written(&me);
  let mut store = open(start.clone(), &me);
  store.write_snapshot().unwrap();
  let (theirs, _) = session(start, &copy_of(&me), &["theirs"]);
  store
    .storage_mut()
    .put(&log(device(1), 0), theirs.files()[&log(device(1), 0)].clone());
  store.refresh().unwrap();
  write(&mut store, &["mine"]);
  assert!(store.needs_snapshot());
  store.write_snapshot().unwrap();
  store.end_session();
  let index = format!("v4/{}/index.bin", store.device());
  assert!(store.cache().unwrap().files().contains_key(&index));
  let mut cache = store.cache().unwrap().clone();
  for _ in 0..2 {
    let warm = Store::open_as(store.storage().clone(), Some(cache), me.clone()).unwrap();
    assert!(warm.cache_warm());
    assert_eq!(warm.device(), store.device());
    assert_eq!(titles(&warm), ["mine", "one", "theirs", "two"]);
    cache = warm.cache().unwrap().clone();
  }
  let left = cache
    .files()
    .keys()
    .filter(|p| p.starts_with(&format!("v4/{}", device(1))))
    .count();
  assert_eq!(left, 0, "the snapshot of the old id stays for ever");
}

// ---- random histories

struct Rng(u64);

impl Rng {
  fn below(&mut self, n: usize) -> usize {
    self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) % n as u64) as usize
  }

  fn one_in(&mut self, n: usize) -> bool {
    self.below(n) == 0
  }
}

/// The title written under each number of an id by this machine (or adopted after a crash), and the ids with a number
/// that was given to two: before and after a restore, or across a clash it adopted. Such an id has to be given up, also
/// while one of the two is only on the server.
#[derive(Default)]
struct Given {
  titles: BTreeMap<(Uuid, u64), String>,
  twice: BTreeSet<Uuid>,
}

/// A sync client: the bytes of each file it last agreed on with the server.
type Synced = BTreeMap<String, Vec<u8>>;

struct Machine {
  profile: MemoryInstallation,
  cache: MemoryStorage,
  storage: MemoryStorage,
  synced: Synced,
  store: Option<Store<MemoryStorage>>,
  /// Titles written by this installation, as its profile knows them.
  own: BTreeSet<String>,
  crashed: bool,
  /// Every id it opened the notebook with: it may return to one whose log is whole again.
  ids: BTreeSet<Uuid>,
  /// The id of the last session, and the titles in its log when it ended.
  last: Option<(Uuid, BTreeSet<String>)>,
  given: Given,
}

struct Backup {
  profile: String,
  own: BTreeSet<String>,
  storage: MemoryStorage,
  synced: Synced,
}

fn titles_in(data: &[u8]) -> Vec<String> {
  let lines = String::from_utf8_lossy(data);
  let title = |l: &str| Some(l.split_once(r#""title":""#)?.1.split_once('"')?.0.to_string());
  lines.lines().filter(|l| l.ends_with('}')).filter_map(title).collect()
}

/// The titles in the logs of `device`, copies too.
fn titles_of(storage: &MemoryStorage, device: Uuid) -> BTreeSet<String> {
  let dir = format!("log/{device}");
  let files = storage.files().iter().filter(|(p, _)| p.starts_with(&dir));
  files.flat_map(|(_, d)| titles_in(d)).collect()
}

impl Machine {
  fn files(&mut self) -> &mut MemoryStorage {
    match &mut self.store {
      Some(s) => s.storage_mut(),
      None => &mut self.storage,
    }
  }

  /// One file in one direction, as a client does it that keeps both versions of a conflict.
  fn sync_file(&mut self, server: &mut BTreeMap<String, Vec<u8>>, path: &str, r: &mut Rng) {
    let base = self.synced.get(path).cloned();
    let there = server.get(path).cloned();
    let here = self.files().files().get(path).cloned();
    let (changed_here, changed_there) = (here != base, there != base);
    let version = match (here, there) {
      (here, there) if here == there => here,
      (Some(here), _) if !changed_there => {
        server.insert(path.into(), here.clone());
        Some(here)
      }
      (_, Some(there)) if !changed_here => {
        self.files().put(path, there.clone());
        Some(there)
      }
      (Some(here), Some(there)) => {
        let (dir, name) = path.rsplit_once('/').unwrap();
        let copy = format!("{dir}/{} ({}).jsonl", &name[..8], r.below(usize::MAX));
        let (plain, other) = if r.one_in(2) { (here, there) } else { (there, here) };
        // on the server at once, or a restore of this machine loses it for everybody
        self.files().put(&copy, other.clone());
        server.insert(copy.clone(), other.clone());
        self.synced.insert(copy, other);
        self.files().put(path, plain.clone());
        server.insert(path.into(), plain.clone());
        Some(plain)
      }
      _ => return,
    };
    if let Some(v) = version {
      self.synced.insert(path.into(), v);
    }
  }

  fn paths(&mut self, server: &BTreeMap<String, Vec<u8>>) -> Vec<String> {
    let here: BTreeSet<String> = self.files().files().keys().cloned().collect();
    let all = here.into_iter().chain(server.keys().cloned());
    all
      .filter(|p| p.starts_with("log/"))
      .collect::<BTreeSet<_>>()
      .into_iter()
      .collect()
  }

  fn open(&mut self) -> Result<(), String> {
    let storage = std::mem::take(&mut self.storage);
    let cache = self.cache.clone();
    let mut store = Store::open_as(storage, Some(cache), self.profile.clone()).map_err(|e| e.to_string())?;
    store.set_segment_limit(700);
    if let Some((id, held)) = self.last.take() {
      let now = titles_of(store.storage(), id);
      let twice = self.given.twice.contains(&id);
      // only in a conflict copy: another version, maybe with a torn line of its writer, took the place of its segment
      let files = store.storage().files().iter();
      let plain = files.filter(|(p, _)| p.starts_with(&format!("log/{id}")) && !p.contains('('));
      let whole = plain.flat_map(|(_, d)| titles_in(d)).collect::<BTreeSet<_>>() == held;
      if now == held && whole && held.is_subset(&self.own) && !twice && !self.ids.contains(&store.device()) {
        return Err("a new id though nobody else wrote".into());
      }
    }
    if self.crashed {
      // whatever continues the log after a crash passes for the own operations
      self.own.extend(titles_of(store.storage(), store.device()));
      self.note_given(store.storage(), store.device());
    }
    self.ids.insert(store.device());
    self.store = Some(store);
    self.crashed = false;
    Ok(())
  }

  fn close(&mut self, crash: bool, r: &mut Rng) {
    let Some(mut store) = self.store.take() else { return };
    if r.one_in(2) {
      store.write_snapshot().unwrap();
    }
    if !crash {
      store.end_session();
    }
    let id = store.device();
    self.ids.insert(id);
    self.last = Some((id, titles_of(store.storage(), id)));
    self.cache = store.cache().unwrap().clone();
    self.storage = store.into_storage();
    self.crashed = crash;
    if crash && r.one_in(2) {
      let names = self.storage.list(&format!("log/{id}")).unwrap();
      if let Some(name) = names.iter().rfind(|n| n.len() == 14) {
        self
          .storage
          .append(&format!("log/{id}/{name}"), br#"{"seq":9"#)
          .unwrap();
      }
    }
  }

  /// Writes a page, after checking that no other installation's operation was read under the id it goes to.
  fn write(&mut self, title: &str) -> Result<(), String> {
    let store = self.store.as_mut().unwrap();
    if !store.writable() {
      return Ok(());
    }
    let seen = store.device();
    let read = titles_of(store.storage(), seen);
    let refreshed = store.refresh();
    refreshed.map_err(|e| e.to_string())?;
    if !store.writable() {
      return Ok(());
    }
    let id = store.device();
    let there = titles_of(store.storage(), id);
    if let Some(foreign) = there.iter().find(|t| !self.own.contains(*t)) {
      return Err(format!(
        "would write as {id} (was {seen}, {}) after reading {foreign}",
        read.len()
      ));
    }
    write(store, &[title]);
    self.own.insert(title.into());
    let id = store.device();
    let dir = format!("log/{id}");
    let files = store.storage().files().iter().filter(|(p, _)| p.starts_with(&dir));
    let ops = files.flat_map(|(_, d)| oxnote_store::parse_segment(d, 1).ops);
    let seq = ops
      .filter(|e| matches!(&e.op, Op::CreatePage { title: t, .. } if t == title))
      .map(|e| e.seq)
      .max();
    if let Some(prev) = self.given.titles.insert((id, seq.unwrap()), title.into())
      && prev != title
    {
      self.given.twice.insert(id);
    }
    Ok(())
  }

  fn note_given(&mut self, storage: &MemoryStorage, id: Uuid) {
    let dir = format!("log/{id}");
    let files = storage.files().iter().filter(|(p, _)| p.starts_with(&dir));
    let ops = files.flat_map(|(_, d)| oxnote_store::parse_segment(d, 1).ops);
    for e in ops {
      if let Op::CreatePage { title, .. } = e.op
        && let Some(prev) = self.given.titles.insert((id, e.seq), title.clone())
        && prev != title
      {
        self.given.twice.insert(id);
      }
    }
  }
}

fn random_round(seed: u64) -> Result<(usize, usize), String> {
  let mut r = Rng(seed);
  let origin = installation(1);
  let start = written(&origin);
  let own: BTreeSet<String> = ["one", "two"].map(String::from).into();
  let mut server: BTreeMap<String, Vec<u8>> = start.files().clone();
  let mut machines: Vec<Machine> = (0..2 + r.below(2))
    .map(|_| Machine {
      profile: copy_of(&origin),
      cache: MemoryStorage::new(),
      storage: start.clone(),
      synced: start.files().clone(),
      store: None,
      own: own.clone(),
      crashed: false,
      ids: BTreeSet::new(),
      last: None,
      given: Given::default(),
    })
    .collect();
  let mut backups: Vec<Option<Backup>> = machines.iter().map(|_| None).collect();
  let mut written = 0;
  let mut steps: Vec<String> = Vec::new();
  let fail = |e: String, steps: &[String]| format!("seed {seed}: {e}\n  {}", steps.join("\n  "));
  for _ in 0..20 + r.below(50) {
    let i = r.below(machines.len());
    let m = &mut machines[i];
    match r.below(12) {
      0..=4 => {
        if m.store.is_none() {
          m.open().map_err(|e| fail(e, &steps))?;
          let id = m.store.as_ref().unwrap().device();
          steps.push(format!("{i} opens as {}", &id.to_string()[28..]));
        }
        written += 1;
        m.write(&format!("{i}.{written}")).map_err(|e| fail(e, &steps))?;
        let id = m.store.as_ref().unwrap().device();
        steps.push(format!("{i} wrote {i}.{written} as {}", &id.to_string()[28..]));
      }
      5..=8 => {
        for path in m.paths(&server) {
          if !r.one_in(3) {
            m.sync_file(&mut server, &path, &mut r);
            steps.push(format!("{i} synced {}", &path[32..]));
          }
        }
      }
      9 => {
        let crash = r.one_in(2);
        m.close(crash, &mut r);
        steps.push(format!("{i} closes, crash {crash}"));
      }
      10 if m.store.is_none() && !m.crashed => {
        backups[i] = Some(Backup {
          profile: m.profile.to_json(),
          own: m.own.clone(),
          storage: m.storage.clone(),
          synced: m.synced.clone(),
        });
        steps.push(format!("{i} backup"));
      }
      11 if r.one_in(2) => {
        let Some(b) = &backups[i] else { continue };
        m.close(true, &mut r);
        // the backup holds a session that ended, the profile that stays may hold an open one
        let (profile, folder) = [(true, true), (true, false), (false, true)][r.below(3)];
        if profile {
          m.profile.load_json(&b.profile);
          m.own = b.own.clone();
          m.crashed = false;
        }
        if folder {
          m.storage = b.storage.clone();
          m.synced = b.synced.clone();
        }
        m.last = None;
        steps.push(format!("{i} restores profile {profile}, folder {folder}"));
      }
      _ => {}
    }
  }
  // whatever a restore threw away before it reached anybody is gone
  let mut expected: BTreeSet<String> = server.values().flat_map(|d| titles_in(d)).collect();
  for m in &mut machines {
    expected.extend(m.files().files().values().flat_map(|d| titles_in(d)));
  }
  let mut stores = Vec::new();
  // every conflict copy makes another round necessary
  loop {
    let before = server.clone();
    for m in &mut machines {
      for path in m.paths(&server) {
        m.sync_file(&mut server, &path, &mut r);
      }
    }
    let same = |m: &mut Machine| {
      m.paths(&server)
        .iter()
        .all(|p| m.files().files().get(p) == server.get(p))
    };
    if server == before && machines.iter_mut().all(same) {
      break;
    }
  }
  for m in &mut machines {
    if m.store.is_none() {
      m.last = None;
      m.open()?;
    }
    let mut store = m.store.take().unwrap();
    store.refresh().unwrap();
    let mut got: Vec<String> = titles(&store);
    got.sort();
    if got != expected.iter().cloned().collect::<Vec<_>>() {
      return Err(fail(format!("pages {got:?}\n  instead of {expected:?}"), &steps));
    }
    stores.push(store);
  }
  let first = &stores[0];
  for s in &stores[1..] {
    if s.notebook() != first.notebook() {
      return Err(fail("the machines differ".into(), &steps));
    }
  }
  let clashes = first
    .sync_status()
    .devices
    .iter()
    .filter(|d| !d.clashes.is_empty())
    .count();
  Ok((devices(first.storage()).len(), clashes))
}

/// Two or three installations start as clones, write, crash, are restored and sync in any order. Set
/// `OXNOTE_CLONE_SECS` for a longer run with other seeds, from `OXNOTE_CLONE_SEED` on.
#[test]
fn cloned_installations_lose_nothing_and_part_for_good() {
  let secs: Option<u64> = std::env::var("OXNOTE_CLONE_SECS").ok().and_then(|s| s.parse().ok());
  let start = std::time::Instant::now();
  let mut failed = Vec::new();
  let (mut rounds, mut ids, mut clashes) = (0, 0, 0);
  let first = std::env::var("OXNOTE_CLONE_SEED").ok().and_then(|s| s.parse().ok());
  let seeds = if secs.is_some() {
    first.unwrap_or(1_000)..u64::MAX
  } else {
    0..200
  };
  // numbers given twice, and only a part of the older ones is back
  for seed in [205_940, 9_590, 2_035_357].into_iter().chain(seeds) {
    if secs.is_some_and(|s| start.elapsed().as_secs() >= s) {
      break;
    }
    match random_round(seed) {
      Ok((d, c)) => (ids, clashes) = (ids + d, clashes + c),
      Err(e) => failed.push(e),
    }
    rounds += 1;
  }
  println!("{rounds} rounds, {ids} device ids, {clashes} of them used twice");
  failed.sort_by_key(String::len);
  assert!(failed.is_empty(), "{} rounds failed, e.g. {}", failed.len(), failed[0]);
}

/// The folder goes back to exactly what this store last read, before what it wrote itself since.
#[test]
fn an_older_folder_that_looks_as_when_it_was_read_is_noticed() {
  let me = installation(1);
  let old = written(&me);
  let mut store = open(old.clone(), &me);
  write(&mut store, &["later"]);
  *store.storage_mut() = old;
  assert!(store.refresh().unwrap() > 0);
  assert_ne!(store.device(), device(1));
  write(&mut store, &["new"]);
  let titles =
    |store: &Store<MemoryStorage>| -> Vec<String> { store.notebook().pages().map(|p| p.title.clone()).collect() };
  assert!(!titles(&store).contains(&"later".to_string()));
  let again: Store<MemoryStorage> = Store::open(store.storage().clone(), device(9)).unwrap();
  assert_eq!(titles(&store), titles(&again));
}

/// The folder is replaced while the store is paused because its lock file fails: the edit that ends the pause reads it.
#[test]
fn an_edit_that_ends_a_pause_builds_on_the_folder_as_it_is() {
  let me = installation(1);
  let old = written(&me);
  let mut store = open(old.clone(), &me);
  write(&mut store, &["later"]);
  store.set_segment_limit(1);
  write(&mut store, &["last"]);
  store.end_session();
  let last = log(device(1), 1);
  let mut files = Flaky {
    inner: store.into_storage(),
    ..Flaky::default()
  };
  files.fail.insert(last.clone());
  let profile = Failing::new(&me, usize::MAX);
  let mut store = open(files, &profile);
  profile.no_lock.store(true, Ordering::Relaxed);
  store.storage_mut().fail.remove(&last);
  store.refresh().unwrap();
  assert!(!store.writable());
  assert_eq!(titles(&store), ["last", "later", "one", "two"]);
  store.storage_mut().inner = old;
  profile.no_lock.store(false, Ordering::Relaxed);
  write(&mut store, &["new"]);
  assert_ne!(store.device(), device(1));
  assert_eq!(titles(&store), ["new", "one", "two"]);
}

/// The log of the new id is gone and the former one, whole again, cannot be read just then: the pause under the former
/// id does not make this store forget that its own operations are nowhere any more.
#[test]
fn a_pause_on_the_way_back_to_a_former_id_keeps_nothing_that_is_gone() {
  let me = installation(1);
  let old = written(&me);
  let files = Flaky {
    inner: old.clone(),
    ..Flaky::default()
  };
  let mut store = open(files, &me);
  write(&mut store, &["later"]);
  let whole = store.storage().inner.clone();
  store.storage_mut().inner = old;
  store.refresh().unwrap();
  assert_ne!(store.device(), device(1));
  store.storage_mut().inner = whole.clone();
  store.refresh().unwrap();
  write(&mut store, &["mine"]);
  store.storage_mut().inner = whole;
  store.storage_mut().fail.insert(log(device(1), 0));
  store.refresh().unwrap();
  assert!(!store.writable());
  store.storage_mut().fail.clear();
  store.refresh().unwrap();
  assert!(store.writable());
  assert_eq!(store.device(), device(1));
  assert_eq!(titles(&store), ["later", "one", "two"]);
}

/// The next segment is still empty when an older folder comes back: that shows in the one before.
#[test]
fn an_older_folder_is_noticed_right_after_a_full_segment() {
  let me = installation(1);
  let old = written(&me);
  let files = Full {
    inner: old.clone(),
    part: None,
  };
  let mut store = open(files, &me);
  write(&mut store, &["later"]);
  store.set_segment_limit(1);
  // moves on to the next segment, where nothing arrives
  store.storage_mut().part = Some(|_| 0);
  let page = create_page(PageId(Uuid::from_u128(77)), S, "a0", "failed");
  assert!(store.apply(vec![page], 0).is_err());
  store.storage_mut().part = None;
  store.reconcile_append().unwrap();
  store.storage_mut().inner = old;
  write(&mut store, &["new"]);
  assert_ne!(store.device(), device(1));
}

/// A store whose storage is a copy of `folder`, saved now and then, as in a browser tab.
struct Tab {
  store: Store<MemoryStorage>,
  before: MemoryStorage,
  saved: MemoryStorage,
}

impl Tab {
  fn open(folder: &MemoryStorage, me: &MemoryInstallation) -> Self {
    let mut store = open(folder.clone(), me);
    store.end_session();
    Self {
      store,
      before: folder.clone(),
      saved: folder.clone(),
    }
  }

  fn save(&mut self) -> MemoryStorage {
    self.saved = self.store.storage().clone();
    self.saved.clone()
  }

  fn follow(&mut self, folder: &MemoryStorage) {
    let len = |files: &MemoryStorage, p: &str| files.files().get(p).map_or(0, |d| d.len() as u64);
    let (saved, before) = (&self.saved, &self.before);
    let mut folder_now = folder.clone();
    let news = self.store.follow_folder(
      |p| len(saved, p),
      |p| len(before, p),
      |s| std::mem::swap(s, &mut folder_now),
    );
    assert!(news.unwrap() > 0);
    self.saved = folder.clone();
  }
}

fn grown(folder: &MemoryStorage, profile: &MemoryInstallation, titles: &[&str]) -> MemoryStorage {
  let (folder, device) = session(folder.clone(), &copy_of(profile), titles);
  assert_eq!(device, self::device(1));
  folder
}

#[test]
fn unsaved_operations_move_on_when_a_clone_continued_the_log() {
  let me = installation(1);
  let folder = written(&me);
  // less and more than what is not saved
  for theirs in [&["a"][..], &["a", "b", "c", "d"]] {
    let me = copy_of(&me);
    let mut tab = Tab::open(&folder, &me);
    let folder = grown(&folder, &me, theirs);
    write(&mut tab.store, &["mine", "mine too"]);
    tab.follow(&folder);
    assert_ne!(tab.store.device(), device(1));
    write(&mut tab.store, &["later"]);
    let saved = tab.save();
    assert_eq!(
      saved.files().get(&log(device(1), 0)),
      folder.files().get(&log(device(1), 0)),
      "their log is left alone"
    );
    let mut all = vec!["later", "mine", "mine too", "one", "two"];
    all.extend(theirs);
    all.sort();
    for store in [&tab.store, &open(saved.clone(), &installation(9))] {
      assert_eq!(
        (titles(store), problems(store)),
        (all.iter().map(|t| t.to_string()).collect(), vec![])
      );
    }
    tab.store.end_session();
    assert_eq!(
      open(saved, &me).device(),
      tab.store.device(),
      "the next session goes on as the new one"
    );
  }
}

#[test]
fn an_edit_that_moved_on_knows_what_it_was_made_on() {
  let me = installation(1);
  let folder = written(&me);
  let page = PageId(Uuid::new_v5(&S.0, b"one"));
  let rename = |title: &str| Op::UpdatePage {
    id: page,
    title: Some(title.into()),
    level: None,
    section: None,
    pos: None,
    modified_ms: None,
  };
  let mut tab = Tab::open(&folder, &me);
  tab.store.apply(vec![rename("mine")], 0).unwrap();
  tab.follow(&grown(&folder, &me, &["a"]));
  assert_eq!(
    tab.store.sync_status().conflict_count,
    0,
    "it had seen the page it renames"
  );
  // and not what the clone did with it
  let me = copy_of(&me);
  let mut tab = Tab::open(&folder, &me);
  let mut clone = open(folder.clone(), &copy_of(&me));
  clone.apply(vec![rename("theirs")], 0).unwrap();
  tab.store.apply(vec![rename("mine")], 0).unwrap();
  tab.follow(clone.storage());
  assert_eq!(tab.store.sync_status().conflict_count, 1);
  assert!(titles(&tab.store).contains(&"mine".into()));
}

#[test]
fn typing_that_is_not_saved_moves_on_with_its_text() {
  let me = installation(1);
  let folder = written(&me);
  let mut tab = Tab::open(&folder, &me);
  let page = PageId(Uuid::new_v5(&S.0, b"one"));
  let block = oxnote_core::Block::new(oxnote_core::Point::ZERO, text("hello"));
  let id = block.id;
  let pos = "a0".into();
  tab.store.apply(vec![Op::CreateBlock { page, pos, block }], 0).unwrap();
  let shown = |s: &Store<MemoryStorage>| s.block(id).unwrap().unwrap().block.content;
  let oxnote_core::BlockContent::Text(mut now) = shown(&tab.store) else {
    panic!()
  };
  let oxnote_core::TextItem::Paragraph(p) = &mut now.items[0] else {
    panic!()
  };
  p.runs[0].text.push_str(" world");
  let typed = tab.store.text_update(id, &now).unwrap().unwrap();
  tab.store.apply(vec![typed], 0).unwrap();
  let before = shown(&tab.store);
  tab.follow(&grown(&folder, &me, &["a"]));
  assert_eq!(shown(&tab.store), before);
  assert_eq!(shown(&open(tab.save(), &installation(9))), before);
}

#[test]
fn what_was_saved_and_overwritten_is_written_again() {
  let me = installation(1);
  let folder = written(&me);
  let mut tab = Tab::open(&folder, &me);
  write(&mut tab.store, &["saved"]);
  tab.save();
  write(&mut tab.store, &["unsaved"]);
  // somebody replaced the file with a version that has other operations, the old one or none
  let mut gone = folder.clone();
  gone.delete(&log(device(1), 0));
  for (folder, left) in [
    (
      grown(&folder, &me, &["a"]),
      &["a", "one", "saved", "two", "unsaved"][..],
    ),
    (folder.clone(), &["one", "saved", "two", "unsaved"]),
    (gone, &[]),
  ] {
    let mut tab = Tab {
      store: Store::open_as(tab.store.storage().clone(), Some(MemoryStorage::new()), copy_of(&me)).unwrap(),
      before: tab.before.clone(),
      saved: tab.saved.clone(),
    };
    tab.follow(&folder);
    assert_ne!(tab.store.device(), device(1));
    match left {
      // their section is gone too, but the pages are in the log for when it returns
      [] => assert_eq!(tab.store.op_count(), 2),
      _ => assert_eq!(
        (titles(&tab.store), problems(&tab.store)),
        (left.iter().map(|t| t.to_string()).collect(), vec![])
      ),
    }
  }
}

#[test]
fn an_unchanged_log_keeps_its_id_and_the_unsaved_operations() {
  let me = installation(1);
  let folder = written(&me);
  let mut tab = Tab::open(&folder, &me);
  write(&mut tab.store, &["mine"]);
  let mut theirs = folder.clone();
  let (other, _) = session(folder, &installation(2), &["other"]);
  copy_files(&other, &mut theirs);
  tab.follow(&theirs);
  write(&mut tab.store, &["later"]);
  assert_eq!(tab.store.device(), device(1));
  let folder = tab.save();
  assert_eq!(
    titles(&open(folder.clone(), &installation(9))),
    ["later", "mine", "one", "other", "two"]
  );
  assert_eq!(problems(&open(folder, &installation(9))), [""; 0]);
}

#[test]
fn unsaved_segments_move_on_together() {
  let me = installation(1);
  let folder = written(&me);
  let mut tab = Tab::open(&folder, &me);
  tab.store.set_segment_limit(1);
  write(&mut tab.store, &["m1", "m2"]);
  tab.save();
  write(&mut tab.store, &["m3", "m4"]);
  let theirs = grown(&tab.saved, &me, &["a"]);
  tab.follow(&theirs);
  assert_ne!(tab.store.device(), device(1));
  let fresh = open(tab.save(), &installation(9));
  assert_eq!(titles(&fresh), ["a", "m1", "m2", "m3", "m4", "one", "two"]);
  assert_eq!(problems(&fresh), [""; 0]);
}

#[test]
fn a_log_that_cannot_be_read_leaves_everything_as_it_was() {
  let me = installation(1);
  let folder = written(&me);
  let path = log(device(1), 0);
  let mut stub = folder.clone();
  stub.delete(&path);
  stub.put(&path.replace("00000000.jsonl", ".00000000.jsonl.icloud"), vec![1]);
  let flaky = |inner: &MemoryStorage, fail: &str| Flaky {
    inner: inner.clone(),
    fail: BTreeSet::from([fail.to_string()]),
    ..Flaky::default()
  };
  let dir = path.rsplit_once('/').unwrap().0;
  let grown = grown(&folder, &me, &["a"]);
  for away in [
    flaky(&stub, ""),
    flaky(&grown, &path),
    flaky(&grown, dir),
    flaky(&grown, "log"),
  ] {
    let me = copy_of(&me);
    let mut store = open(flaky(&folder, ""), &me);
    store.end_session();
    write(&mut store, &["mine"]);
    let len = |files: &MemoryStorage, p: &str| files.files().get(p).map_or(0, |d| d.len() as u64);
    let follow = |store: &mut Store<Flaky>, mut now: Flaky| {
      store.follow_folder(
        |p| len(&folder, p),
        |p| len(&folder, p),
        |s| std::mem::swap(s, &mut now),
      )
    };
    let before = store.storage().inner.files().clone();
    let read = follow(&mut store, away);
    assert!(matches!(read, Err(StoreError::OwnLogUnreadable)), "{read:?}");
    assert_eq!(store.storage().inner.files(), &before);
    assert_eq!((store.device(), titles(&store).len()), (device(1), 3));
    write(&mut store, &["more"]);
    follow(&mut store, flaky(&grown, "")).unwrap();
    assert_eq!(titles(&store), ["a", "mine", "more", "one", "two"]);
    assert_eq!(problems(&store), [""; 0]);
  }
}

#[test]
fn what_could_not_be_written_again_is_written_later() {
  let me = installation(1);
  let folder = written(&me);
  let grown = grown(&folder, &me, &["a"]);
  let parts: [fn(usize) -> usize; 4] = [|_| 0, |n| n / 2, |n| n - 1, |n| n];
  for (part, edit) in parts.into_iter().flat_map(|p| [(p, false), (p, true)]) {
    let mut store = open(
      Full {
        inner: folder.clone(),
        part: None,
      },
      &copy_of(&me),
    );
    store.end_session();
    write(&mut store, &["mine", "mine too"]);
    let len = |p: &str| folder.files().get(p).map_or(0, |d| d.len() as u64);
    let mut now = Full {
      inner: grown.clone(),
      part: Some(part),
    };
    assert!(store.follow_folder(len, len, |s| std::mem::swap(s, &mut now)).is_err());
    assert!(store.refresh().is_err() || part(9) == 9);
    store.storage_mut().part = None;
    let mut expected = vec!["a", "mine", "mine too", "one", "two"];
    if edit {
      write(&mut store, &["later"]);
      expected.insert(1, "later");
    }
    store.refresh().unwrap();
    assert_eq!(titles(&store), expected);
    let all = open(store.into_storage().inner, &installation(9));
    assert_eq!(titles(&all), expected);
    assert_eq!(all.op_count(), expected.len() as u64 + 1, "once each");
  }
}

/// The write under a new id reaches its log and fails all the same, then a clone goes on there: under the next id
/// nothing is written a second time.
#[test]
fn what_reached_the_log_of_an_id_in_between_is_not_written_again() {
  let me = installation(1);
  let folder = written(&me);
  let grown = grown(&folder, &me, &["a"]);
  let mut store = open(
    Full {
      inner: folder.clone(),
      part: None,
    },
    &me,
  );
  store.end_session();
  write(&mut store, &["mine", "mine too"]);
  let len = |p: &str| folder.files().get(p).map_or(0, |d| d.len() as u64);
  let mut now = Full {
    inner: grown,
    part: Some(|n| n),
  };
  assert!(store.follow_folder(len, len, |s| std::mem::swap(s, &mut now)).is_err());
  store.storage_mut().part = None;
  let between = store.device();
  let (theirs, id) = session(store.storage().inner.clone(), &copy_of(&me), &["b"]);
  assert_eq!(id, between);
  store.storage_mut().inner = theirs;
  store.refresh().unwrap();
  assert!(![device(1), between].contains(&store.device()));
  let expected = ["a", "b", "mine", "mine too", "one", "two"];
  assert_eq!(titles(&store), expected);
  let all = open(store.into_storage().inner, &installation(9));
  assert_eq!(titles(&all), expected);
  assert_eq!(all.op_count(), expected.len() as u64 + 1, "once each");
}

/// Operations that are in no file any more do not wait for the log of another id this installation once had.
#[test]
fn a_former_id_that_is_away_does_not_hold_up_what_was_written() {
  let me = installation(1);
  let former = installation(3);
  let (mut folder, _) = session(written(&me), &former, &["former"]);
  // one that knows both
  let json = |i: &MemoryInstallation| serde_json::from_str::<serde_json::Value>(&i.to_json()).unwrap();
  let (mut both, former) = (json(&me), json(&former));
  let id = device(3).to_string();
  both["logs"][&id] = former["logs"][&id].clone();
  me.load_json(&both.to_string());
  assert_eq!(me.logs(NOTEBOOK).len(), 2);
  let mut tab = Tab::open(&folder, &me);
  assert_eq!(tab.store.device(), device(1));
  write(&mut tab.store, &["mine"]);
  tab.save();
  folder.delete(&log(device(1), 0));
  let stub = log(device(3), 0).replace("00000000.jsonl", ".00000000.jsonl.icloud");
  folder.put(&stub, folder.files()[&log(device(3), 0)].clone());
  folder.delete(&log(device(3), 0));
  tab.follow(&folder);
  assert!(tab.store.writable());
  assert!(tab.save().files().contains_key(&log(tab.store.device(), 0)));
}

#[test]
fn a_host_with_locks_writes_only_under_them() {
  let me = installation(1);
  let folder = written(&me);
  let spare = device(50);
  me.set_locks(NOTEBOOK, [spare], Some(spare));
  let mut second = open(folder.clone(), &me);
  assert!(second.is_read_only());
  assert_eq!(second.device(), device(1), "the one to wait for");
  assert_eq!(me.spare(), Some(spare));
  // the first one saved and closed
  let first = copy_of(&me);
  *second.storage_mut() = session(folder.clone(), &first, &["first"]).0;
  me.load_json(&first.to_json());
  assert!(!second.retry_writing().unwrap(), "not without the lock");
  me.set_locks(NOTEBOOK, [device(1), spare], Some(spare));
  assert!(second.retry_writing().unwrap());
  assert!(second.take_news() > 0);
  write(&mut second, &["second"]);
  assert_eq!(titles(&second), ["first", "one", "second", "two"]);
  assert_eq!(second.device(), device(1));
  // a clone's operations arrive: the id that is locked already is the next one, then one the host has to lock
  for id in [Some(spare), None] {
    let log = log(second.device(), 0);
    let mut data = second.storage().files()[&log].clone();
    let line = data.split_inclusive(|b| *b == b'\n').next_back().unwrap().to_vec();
    let line = String::from_utf8(line).unwrap();
    let env: oxnote_store::Envelope = serde_json::from_str(&line).unwrap();
    let env = oxnote_store::Envelope {
      seq: env.seq + 1,
      clock: env.clock + 1,
      ..env
    };
    data.extend(serde_json::to_vec(&env).unwrap());
    data.push(b'\n');
    second.storage_mut().put(&log, data);
    second.refresh().unwrap();
    assert!(!second.is_read_only());
    assert_eq!(id.unwrap_or(second.device()), second.device());
    assert_eq!(me.spare(), None);
    write(&mut second, &["third", "fourth"]);
  }
}
