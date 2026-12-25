//! Checks apart from the refresh: what they have to notice also while a file never rests, or cannot be read.

mod common;

use common::*;
use oxnote_core::{Asset, AssetId, PageId, SectionId};
use oxnote_store::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io;
use std::rc::Rc;
use uuid::Uuid;

const S: SectionId = SectionId(Uuid::from_u128(10));

type Files = BTreeMap<String, (Vec<u8>, u128)>;

/// Shared folder whose file versions are set by hand (`mtime` and `ctime` in one number; 0: too young).
#[derive(Clone, Default)]
struct Disk {
  files: Rc<RefCell<Files>>,
  read: Rc<Cell<u64>>,
  no_read: Rc<RefCell<Vec<String>>>,
  /// How often the length of an asset was asked for.
  asked: Rc<Cell<u32>>,
}

impl Disk {
  fn put(&self, p: &str, d: Vec<u8>, v: u128) {
    self.files.borrow_mut().insert(p.into(), (d, v));
  }
  fn age(&self, v: u128) {
    self
      .files
      .borrow_mut()
      .values_mut()
      .filter(|f| f.1 == 0)
      .for_each(|f| f.1 = v);
  }
  fn get(&self, p: &str) -> Vec<u8> {
    self.files.borrow()[p].0.clone()
  }
}

impl Storage for Disk {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    let mut m = MemoryStorage::new();
    self.files.borrow().iter().for_each(|(p, d)| m.put(p, d.0.clone()));
    m.list(dir)
  }
  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    if self.no_read.borrow().iter().any(|p| p == path) {
      return Err(io::Error::other("offline"));
    }
    let d = self
      .files
      .borrow()
      .get(path)
      .map(|d| d.0.get(offset as usize..).unwrap_or(&[]).to_vec());
    self
      .read
      .set(self.read.get() + d.as_ref().map_or(0, |d| d.len() as u64));
    Ok(d)
  }
  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self
      .asked
      .set(self.asked.get() + u32::from(path.starts_with("assets/")));
    Ok(self.files.borrow().get(path).map(|d| d.0.len() as u64))
  }
  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    let files = self.files.borrow();
    Ok(files.get(path).map(|d| FileStat {
      len: d.0.len() as u64,
      version: (d.1 != 0).then_some(d.1),
    }))
  }
  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    let mut files = self.files.borrow_mut();
    let f = files.entry(path.into()).or_default();
    f.0.extend_from_slice(data);
    f.1 = 0;
    Ok(())
  }
  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.put(path, data.to_vec(), 0);
    Ok(())
  }
  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.put(path, data.to_vec(), 0);
    Ok(())
  }
  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    let f = self.files.borrow_mut().remove(from).unwrap();
    self.files.borrow_mut().insert(to.into(), f);
    Ok(())
  }
  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.files.borrow_mut().remove(path);
    Ok(())
  }
}

fn disk() -> Disk {
  let d = Disk::default();
  let header = format!(r#"{{"format":{FOLDER_FORMAT},"notebook":"{}"}}"#, NOTEBOOK.0);
  d.put("oxnote.json", header.into_bytes(), 1);
  d
}

fn page(t: &str) -> Op {
  create_page(PageId(Uuid::new_v5(&S.0, t.as_bytes())), S, "a0", t)
}

fn titles<T: Storage, C: Storage>(s: &Store<T, C>) -> Vec<String> {
  let mut out: Vec<String> = s.notebook().pages().map(|p| p.title.clone()).collect();
  out.sort();
  out
}

fn log(d: u128) -> String {
  format!("log/{}/00000000.jsonl", device(d))
}

/// One look of `watch_folder`.
fn look<T: Storage + Clone>(s: &mut Store<T>) {
  s.refresh().unwrap();
  if let Some(job) = s.prepare_check() {
    s.finish_check(job.run());
  }
}

/// The own log is damaged or replaced at the same length while the user goes on writing. However the file keeps from
/// resting, edits go behind the damage only for a few looks.
#[test]
fn damage_to_the_own_log_shows_while_the_user_writes() {
  for what in ["middle zeroed", "end zeroed", "other version"] {
    for how in ["never rests", "rests", "changes under each check", "beside large files"] {
      let disk = disk();
      // each as much as one check reads
      let large: Vec<String> = match (what, how) {
        ("middle zeroed", "beside large files") => (11..17).map(log).collect(),
        _ => Vec::new(),
      };
      for path in &large {
        disk.put(path, vec![b'\n'; DEFAULT_SEGMENT_LIMIT as usize], 1);
      }
      let own = device(99);
      let me = MemoryInstallation::new(own);
      let mut s = Store::open_as(disk.clone(), Some(MemoryStorage::new()), me).unwrap();
      s.set_checks_apart(true);
      s.apply(vec![create_section(S, "a0", "S")], 0).unwrap();
      for t in ["one", "two", "six"] {
        s.apply(vec![page(t)], 0).unwrap();
      }
      look(&mut s);
      disk.age(7);
      look(&mut s);
      look(&mut s);
      let mut bytes = disk.get(&log(99));
      let n = bytes.len();
      match what {
        "middle zeroed" => bytes[n / 2..n / 2 + 40].fill(0),
        "end zeroed" => bytes[n - 40..].fill(0),
        _ => {
          let other = String::from_utf8(bytes).unwrap().replace(r#""two""#, r#""TWO""#);
          bytes = other.into_bytes();
        }
      }
      disk.put(&log(99), bytes, 0);
      for path in &large {
        disk.put(path, disk.get(path), 0);
      }
      let mut shown_at = None;
      for i in 0..40 {
        s.apply(vec![page(&format!("w{i:02}"))], 0).unwrap();
        if how == "rests" || how == "changes under each check" {
          disk.age(100 + i);
        }
        s.refresh().unwrap();
        let job = s.prepare_check();
        if how == "changes under each check" {
          s.apply(vec![page(&format!("W{i:02}"))], 0).unwrap();
        }
        if let Some(job) = job {
          s.finish_check(job.run());
        }
        if shown_at.is_none() && s.device() != own {
          shown_at = Some(i);
        }
      }
      disk.age(999);
      for _ in 0..3 {
        look(&mut s);
      }
      assert!(shown_at.is_some_and(|i| i < 10), "{what}, {how}: {shown_at:?}");
      let there = |t: Vec<String>| t.iter().filter(|t| t.starts_with('w')).count();
      let fresh: Store<Disk> = Store::open(disk.clone(), device(9)).unwrap();
      assert!(there(titles(&s)) > 30 && there(titles(&fresh)) > 30, "{what}, {how}");
    }
  }
}

/// A file that never rests is not read at each look.
#[test]
fn a_file_that_never_rests_is_compared_now_and_then() {
  let disk = disk();
  let mut s: Store<Disk> = Store::open(disk.clone(), device(1)).unwrap();
  s.set_checks_apart(true);
  s.apply(vec![create_section(S, "a0", "S")], 0).unwrap();
  let mut jobs = 0;
  for i in 0..50 {
    s.apply(vec![page(&format!("{i}"))], 0).unwrap();
    disk.read.set(0);
    s.refresh().unwrap();
    assert_eq!(disk.read.get(), 0);
    let job = s.prepare_check();
    jobs += u32::from(job.is_some());
    if let Some(job) = job {
      s.finish_check(job.run());
    }
  }
  assert_eq!(jobs, 10);
}

/// Version V0 with an unfinished end, then V1 with the line whole, then V0 again with its old times.
#[test]
fn an_older_version_with_its_old_times_comes_back() {
  let line = |seq: u64, t: &str| {
    let id = Uuid::new_v5(&S.0, t.as_bytes());
    format!(
      r#"{{"seq":{seq},"clock":{seq},"time":0,"op":{{"type":"create_page","id":"{id}","section":"{}","pos":"a0","title":"{t}","level":0}}}}"#,
      S.0
    ) + "\n"
  };
  let sec = format!(
    r#"{{"seq":1,"clock":1,"time":0,"op":{{"type":"create_section","id":"{}","pos":"a0","name":"S"}}}}"#,
    S.0
  ) + "\n";
  let start = format!("{sec}{}", line(2, "first"));
  let long = line(3, &"L".repeat(400));
  let v0 = format!("{start}{}", &long[..long.len() - 20]);
  let v1 = format!("{start}{}", line(3, "short"));
  let disk = disk();
  disk.put(&log(2), v0.clone().into_bytes(), 50);
  let mut s = Store::open_with_cache(disk.clone(), MemoryStorage::new(), device(9)).unwrap();
  s.set_checks_apart(true);
  look(&mut s);
  disk.put(&log(2), v1.into_bytes(), 0);
  look(&mut s);
  disk.put(&log(2), v0.into_bytes(), 50);
  for _ in 0..4 {
    look(&mut s);
  }
  let fresh: Store<Disk> = Store::open(disk.clone(), device(9)).unwrap();
  assert_eq!(titles(&s), titles(&fresh));
}

/// Another version of the same length that cannot be read.
#[test]
fn a_check_that_cannot_read_says_so() {
  let disk = disk();
  let mut a: Store<Disk> = Store::open(disk.clone(), device(2)).unwrap();
  a.apply(vec![create_section(S, "a0", "S"), page("one")], 0).unwrap();
  disk.age(5);
  let mut s = Store::open_with_cache(disk.clone(), MemoryStorage::new(), device(9)).unwrap();
  s.set_checks_apart(true);
  look(&mut s);
  let bytes = String::from_utf8(disk.get(&log(2)))
    .unwrap()
    .replace("one", "ONE")
    .into_bytes();
  disk.put(&log(2), bytes, 6);
  disk.no_read.borrow_mut().push(log(2));
  for _ in 0..3 {
    look(&mut s);
  }
  assert!(s.has_unread_logs());
}

/// The status is worked out where the notebook is drawn, and a share can take long for each file: the job asks for the
/// assets, for one that is there only once.
#[test]
fn the_status_asks_a_slow_folder_for_nothing() {
  let d = disk();
  let mut s = Store::open(d.clone(), device(1)).unwrap();
  s.set_checks_apart(true);
  let add = |s: &mut Store<Disk>, data: &[u8]| {
    let hash = s.put_asset(data).unwrap();
    let path = asset_path(&hash);
    let asset = Asset {
      id: AssetId::for_hash(&hash),
      hash,
      size: data.len() as u64,
      media_type: "image/png".into(),
      file_name: None,
    };
    s.apply(vec![Op::AddAsset { asset }], 0).unwrap();
    path
  };
  let paths: Vec<_> = (0..20u8).map(|i| add(&mut s, &[i; 9])).collect();
  drop(s);
  d.age(1);
  let (away, short) = (paths[3].clone(), paths[4].clone());
  let bytes = d.files.borrow_mut().remove(&away).unwrap();
  d.put(&short, vec![4; 5], 1);

  let mut s = Store::open(d.clone(), device(1)).unwrap();
  s.set_checks_apart(true);
  let missing = |s: &Store<Disk>| -> Vec<String> {
    let before = d.asked.get();
    let status = s.sync_status();
    assert_eq!(d.asked.get(), before, "the status asks for no file");
    status.missing_assets.into_iter().map(|m| m.path).collect()
  };
  // whether the list changed
  let check = |s: &mut Store<Disk>| {
    s.refresh().unwrap();
    s.prepare_check().map(|job| s.finish_check(job.run()))
  };
  d.asked.set(0);
  assert_eq!(missing(&s).len(), 0, "not known yet");
  assert_eq!(check(&mut s), Some(true));
  let mut both = vec![away.clone(), short.clone()];
  both.sort();
  assert_eq!(missing(&s), both);
  let first = d.asked.get();
  assert!(first >= 20);
  // only what is missing is asked for again: itself, and one that is not there also under its cloud name
  assert_eq!(check(&mut s), Some(false));
  assert_eq!(d.asked.get() - first, 3);
  d.files.borrow_mut().insert(away, bytes);
  assert_eq!(check(&mut s), Some(true));
  assert_eq!(missing(&s), std::slice::from_ref(&short));
  d.put(&short, vec![4; 9], 1);
  assert_eq!(check(&mut s), Some(true));
  assert_eq!(missing(&s).len(), 0);
  assert_eq!(check(&mut s), None, "nothing left to ask for");
  // a new one from elsewhere
  let mut other = Store::open(d.clone(), device(2)).unwrap();
  let new = add(&mut other, b"new");
  d.age(2);
  d.files.borrow_mut().remove(&new);
  s.refresh().unwrap();
  while check(&mut s) == Some(false) {}
  assert_eq!(missing(&s), [new]);
}

fn test_asset(data: &[u8]) -> (Asset, String) {
  let mut tmp = Store::open(disk(), device(99)).unwrap();
  let hash = tmp.put_asset(data).unwrap();
  let path = asset_path(&hash);
  let asset = Asset {
    id: AssetId::for_hash(&hash),
    hash,
    size: data.len() as u64,
    media_type: "image/png".into(),
    file_name: None,
  };
  (asset, path)
}

/// A replay that swaps an asset for an absent one must check the new asset instead of trusting stale `AssetLooks` counts.
#[test]
fn a_replay_that_swaps_an_asset_checks_the_new_one() {
  let check = |s: &mut Store<Disk>| {
    s.refresh().unwrap();
    s.prepare_check().map(|job| s.finish_check(job.run()))
  };
  let missing =
    |s: &Store<Disk>| -> Vec<String> { s.sync_status().missing_assets.into_iter().map(|m| m.path).collect() };

  let d = disk();
  let (a1, p1) = test_asset(b"first-asset");
  let (a2, p2) = test_asset(b"second-asset");
  let mut w = Store::open(d.clone(), device(2)).unwrap();
  w.put_asset(b"first-asset").unwrap();
  w.apply(vec![Op::AddAsset { asset: a1 }], 0).unwrap();
  drop(w);
  d.age(1);

  let mut s = Store::open(d.clone(), device(1)).unwrap();
  s.set_checks_apart(true);
  assert_eq!(check(&mut s), Some(false));
  assert_eq!(missing(&s), Vec::<String>::new());
  assert_eq!(check(&mut s), None);

  // Replace device 2's log with one that adds A2 instead of A1 (A2 is absent on disk).
  let d2 = disk();
  let mut w2 = Store::open(d2.clone(), device(2)).unwrap();
  w2.apply(vec![Op::AddAsset { asset: a2 }], 0).unwrap();
  drop(w2);
  d.put(&log(2), d2.get(&log(2)), 2);

  for _ in 0..4 {
    check(&mut s);
  }
  assert_eq!(missing(&s), vec![p2], "replay swap from {p1} must report missing A2");
}

/// A replay that removes a missing asset must prune `AssetLooks` so an absent asset added later is checked.
#[test]
fn a_replay_that_removes_a_missing_asset_still_checks_one_added_later() {
  let check = |s: &mut Store<Disk>| {
    s.refresh().unwrap();
    s.prepare_check().map(|job| s.finish_check(job.run()))
  };
  let missing =
    |s: &Store<Disk>| -> Vec<String> { s.sync_status().missing_assets.into_iter().map(|m| m.path).collect() };

  let d = disk();
  let (a1, p1) = test_asset(b"missing-first");
  let (a2, p2) = test_asset(b"missing-second");
  let mut w = Store::open(d.clone(), device(2)).unwrap();
  w.apply(vec![Op::AddAsset { asset: a1 }], 0).unwrap();
  drop(w);
  d.age(1);

  let mut s = Store::open(d.clone(), device(1)).unwrap();
  s.set_checks_apart(true);
  assert_eq!(check(&mut s), Some(true));
  assert_eq!(missing(&s), vec![p1]);

  // Replace device 2's log with an empty section (drops A1 on replay).
  let d2 = disk();
  let mut w2 = Store::open(d2.clone(), device(2)).unwrap();
  w2.apply(vec![create_section(S, "a0", "S")], 0).unwrap();
  drop(w2);
  d.put(&log(2), d2.get(&log(2)), 2);
  for _ in 0..4 {
    check(&mut s);
  }
  assert_eq!(missing(&s), Vec::<String>::new());

  // Device 3 now adds absent A2.
  let mut w3 = Store::open(d.clone(), device(3)).unwrap();
  w3.apply(vec![Op::AddAsset { asset: a2 }], 0).unwrap();
  drop(w3);
  d.age(3);
  for _ in 0..4 {
    check(&mut s);
  }
  assert_eq!(missing(&s), vec![p2], "remove-then-add must report missing A2");
}
