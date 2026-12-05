//! Folders where some files cannot be read yet: unreadable files and cloud placeholders.

mod common;

use common::*;
use oxnote_core::{ContentHash, Notebook, SectionId};
use oxnote_store::{MemoryStorage, Op, Store, StoreError, Warning};
use uuid::Uuid;

fn rename(id: SectionId, name: &str) -> Op {
  Op::UpdateEntry {
    id: id.0,
    name: Some(name.into()),
    color: None,
    parent: None,
    pos: None,
  }
}

fn section_names(nb: &Notebook) -> Vec<String> {
  nb.sections().iter().map(|(_, s)| s.name.clone()).collect()
}

fn seg(device: Uuid, n: u32) -> String {
  format!("log/{device}/{n:08}.jsonl")
}

/// A writes section "a", B writes section "b"; both logs in one folder.
fn two_devices() -> MemoryStorage {
  let mut a = replica(device(1));
  let mut b = replica(device(2));
  a.apply(vec![create_section(SectionId::new(), "a0", "a")], 1).unwrap();
  b.apply(vec![create_section(SectionId::new(), "b0", "b")], 1).unwrap();
  let mut folder = a.storage().clone();
  copy_files(b.storage(), &mut folder);
  folder
}

fn flaky(inner: MemoryStorage, fail: &[&str]) -> Flaky {
  Flaky {
    inner,
    fail: fail.iter().map(|s| s.to_string()).collect(),
  }
}

fn for_path<'a>(warnings: &'a [Warning], path: &str) -> Vec<&'a Warning> {
  warnings.iter().filter(|w| w.path == path).collect()
}

#[test]
fn unreadable_segment_is_skipped_and_heals() {
  let path = seg(device(2), 0);
  let mut store = Store::open(flaky(two_devices(), &[&path]), device(3)).unwrap();
  assert_eq!(section_names(&store.notebook()), ["a"]);
  let w = store.warnings();
  assert_eq!(w.len(), 1, "{w:?}");
  assert_eq!(w[0].path, path);
  assert_eq!(w[0].message, "unavailable offline, will retry");

  store.storage_mut().fail.clear();
  assert_eq!(store.refresh().unwrap(), 1);
  assert_eq!(section_names(&store.notebook()), ["a", "b"]);
  assert!(store.warnings().is_empty(), "{:?}", store.warnings());
}

#[test]
fn unreadable_log_folder_is_skipped() {
  let dir = format!("log/{}", device(2));
  let mut store = Store::open(flaky(two_devices(), &[&dir]), device(3)).unwrap();
  assert_eq!(section_names(&store.notebook()), ["a"]);
  let w = store.warnings();
  assert_eq!(w.len(), 1, "{w:?}");
  assert_eq!(w[0].path, dir);
  assert!(w[0].message.ends_with(", will retry"), "{w:?}");

  store.storage_mut().fail.clear();
  store.refresh().unwrap();
  assert_eq!(section_names(&store.notebook()), ["a", "b"]);
  assert!(store.warnings().is_empty());
}

#[test]
fn unreadable_segment_sorting_early_replays() {
  let mut a = replica(device(1));
  let mut b = replica(device(2));
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
  sync(&a, &mut b);
  // b's rename has a lower clock than a's later ones, so it sorts before ops already applied
  b.apply(vec![rename(s, "from b")], 2).unwrap();
  a.apply(vec![rename(s, "a1"), rename(s, "a2"), rename(s, "a final")], 2)
    .unwrap();
  let mut folder = a.storage().clone();
  copy_files(b.storage(), &mut folder);

  let mut store = Store::open(flaky(folder.clone(), &[&seg(device(2), 0)]), device(3)).unwrap();
  assert_eq!(section_names(&store.notebook()), ["a final"]);
  assert_eq!(store.op_count(), 4);

  store.storage_mut().fail.clear();
  assert_eq!(store.refresh().unwrap(), 1);
  let fresh = Store::open(folder, device(3)).unwrap();
  assert_eq!(store.notebook(), fresh.notebook());
  assert_eq!(section_names(&store.notebook()), ["a final"]);
  assert_eq!(store.op_count(), 5);
  assert!(store.warnings().is_empty(), "{:?}", store.warnings());
}

#[test]
fn placeholder_for_last_segment_is_reported() {
  let mut folder = two_devices();
  let stub = format!("log/{}/.00000001.jsonl.icloud", device(2));
  folder.put(&stub, b"bplist00".to_vec());
  // a placeholder is never read
  let store = Store::open(flaky(folder, &[&stub]), device(3)).unwrap();
  assert_eq!(section_names(&store.notebook()), ["a", "b"]);
  let w = store.warnings();
  assert_eq!(w.len(), 1, "{w:?}");
  assert_eq!(w[0].path, seg(device(2), 1));
  assert_eq!(w[0].message, "not downloaded yet (cloud placeholder)");
  assert!(!w.iter().any(|w| w.message.contains("missing")), "{w:?}");
}

#[test]
fn placeholder_beside_real_file_is_ignored() {
  let mut folder = two_devices();
  let stub = format!("log/{}/.00000000.jsonl.icloud", device(2));
  folder.put(&stub, b"bplist00".to_vec());
  let store = Store::open(flaky(folder, &[&stub]), device(3)).unwrap();
  assert_eq!(section_names(&store.notebook()), ["a", "b"]);
  assert!(store.warnings().is_empty(), "{:?}", store.warnings());
}

#[test]
fn asset_placeholder_is_not_an_asset() {
  let mut folder = two_devices();
  let hash = ContentHash::of(b"picture");
  let hex = hash.hex();
  let stub = format!("assets/{}/.{hex}.icloud", &hex[..2]);
  folder.put(&stub, b"bplist00".to_vec());
  let store = Store::open(flaky(folder, &[&stub]), device(3)).unwrap();
  assert_eq!(store.asset_bytes(&hash).unwrap(), None);
  assert!(for_path(&store.warnings(), &stub).is_empty());
}

/// Device 1's log (two ops in segment 0) opened without a snapshot cache, with `fail` unreadable.
fn own_log_with(fail: &[&str]) -> (Store<Flaky>, MemoryStorage) {
  let mut a = replica(device(1));
  a.apply(vec![create_section(SectionId::new(), "a0", "a")], 1).unwrap();
  a.apply(vec![create_section(SectionId::new(), "a1", "b")], 2).unwrap();
  let folder = a.storage().clone();
  (Store::open(flaky(folder.clone(), fail), device(1)).unwrap(), folder)
}

fn assert_refuses(store: &mut Store<Flaky>, folder: &MemoryStorage) {
  assert!(!store.writable());
  let err = store
    .apply(vec![create_section(SectionId::new(), "a2", "c")], 3)
    .unwrap_err();
  assert!(matches!(err, StoreError::OwnLogUnreadable), "{err}");
  assert_eq!(store.storage().inner, *folder, "nothing may be written");
}

#[test]
fn own_log_unreadable_refuses_edits() {
  let own = seg(device(1), 0);
  let (mut store, folder) = own_log_with(&[&own]);
  assert_eq!(for_path(&store.warnings(), &own).len(), 1);
  assert_refuses(&mut store, &folder);
}

#[test]
fn own_log_folder_unreadable_refuses_edits() {
  let dir = format!("log/{}", device(1));
  let (mut store, folder) = own_log_with(&[&dir]);
  assert_eq!(for_path(&store.warnings(), &dir).len(), 1);
  assert_refuses(&mut store, &folder);
}

#[test]
fn log_root_unreadable_refuses_edits() {
  let (mut store, folder) = own_log_with(&["log"]);
  assert!(store.notebook().sections().is_empty());
  let w = store.warnings();
  assert_eq!(w.len(), 1, "{w:?}");
  assert_eq!(w[0].path, "log");
  assert_refuses(&mut store, &folder);
}

#[test]
fn own_placeholder_refuses_edits() {
  let mut a = replica(device(1));
  a.apply(vec![create_section(SectionId::new(), "a0", "a")], 1).unwrap();
  let mut folder = a.storage().clone();
  folder.put(
    &format!("log/{}/.00000001.jsonl.icloud", device(1)),
    b"bplist00".to_vec(),
  );
  let mut store = Store::open(flaky(folder.clone(), &[]), device(1)).unwrap();
  assert_refuses(&mut store, &folder);
}

#[test]
fn writing_resumes_after_own_log_heals() {
  let own = seg(device(1), 0);
  let (mut store, folder) = own_log_with(&[&own]);
  assert_refuses(&mut store, &folder);
  store.storage_mut().fail.clear();
  assert_eq!(store.refresh().unwrap(), 2);
  assert!(store.writable());
  store
    .apply(vec![create_section(SectionId::new(), "a2", "c")], 3)
    .unwrap();
  assert_eq!(store.op_count(), 3);
  // a fresh open reads all three ops: no seq was reused, nothing dropped as a duplicate
  let fresh = Store::open(store.storage().inner.clone(), device(1)).unwrap();
  assert_eq!(fresh.op_count(), 3);
  assert_eq!(section_names(&fresh.notebook()), ["a", "b", "c"]);
  assert!(fresh.warnings().is_empty(), "{:?}", fresh.warnings());
  assert_eq!(fresh.notebook(), store.notebook());
}
