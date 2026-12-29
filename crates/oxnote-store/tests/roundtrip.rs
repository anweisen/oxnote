//! Every importable OneNote sample under `testdata/` -> store -> reopen gives the imported notebook back.

use std::path::{Path, PathBuf};

use oxnote_core::{AssetStore, Notebook};
use oxnote_import_one::{Import, import_path};
use oxnote_store::{FsStorage, MemoryStorage, Storage, Store, ops_for_notebook};
use uuid::Uuid;

const DEVICE: Uuid = Uuid::from_u128(0xd1);

fn testdata() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata")
}

fn samples() -> Vec<PathBuf> {
  let root = testdata();
  let mut out: Vec<PathBuf> = [
    "onenote-rs/New Section 1.one",
    "onenote-rs/handwriting_recognition.one",
    "onenote-rs/New Section Group",
    "interop/OneWithFileData.one",
    "joplin-converter/Printout.one",
    "joplin-converter/ink.one",
  ]
  .iter()
  .map(|r| root.join(r))
  .collect();
  collect(&root.join("fetched"), &mut out);
  out
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
  let Ok(entries) = std::fs::read_dir(dir) else { return };
  let mut paths: Vec<PathBuf> = entries.map(|e| e.unwrap().path()).collect();
  paths.sort();
  for path in paths {
    if path.is_dir() {
      collect(&path, out);
    } else if path.extension().is_some_and(|e| e == "one" || e == "onetoc2") {
      out.push(path);
    }
  }
}

fn import_into<S: Storage>(storage: S, imp: &Import) -> Store<S> {
  let mut store = Store::create(storage, imp.notebook.id, DEVICE).unwrap();
  store.set_segment_limit(64 * 1024);
  for asset in imp.notebook.assets.values() {
    if let Some(data) = imp.assets.get(&asset.hash) {
      assert_eq!(store.put_asset(data).unwrap(), asset.hash);
    }
  }
  store.apply(ops_for_notebook(&imp.notebook), 1_000).unwrap();
  store
}

fn check<S: Storage, C: Storage>(path: &Path, imp: &Import, store: &Store<S, C>, what: &str) {
  let nb: Notebook = store.notebook();
  assert!(nb == imp.notebook, "{}: {what} differs from the import", path.display());
  assert!(
    store.warnings().is_empty(),
    "{}: {:?}",
    path.display(),
    store.warnings()
  );
  for asset in imp.notebook.assets.values() {
    let expected = imp.assets.get(&asset.hash);
    let got = store.asset_bytes(&asset.hash).unwrap();
    assert_eq!(got.as_deref(), expected, "{}: asset {}", path.display(), asset.hash);
  }
}

#[test]
fn import_batches_spill_each_page_before_the_next() {
  use oxnote_store::{Op, into_page_op_batches};

  let nb = import_path(&testdata().join("onenote-rs/New Section Group"))
    .unwrap()
    .notebook;
  let mut store = Store::create(MemoryStorage::new(), nb.id, DEVICE)
    .unwrap()
    .with_cache(MemoryStorage::new());
  store.set_page_cache_limit(0);
  let (header, pages) = into_page_op_batches(nb.clone());
  store.apply(header, 1_000).unwrap();
  assert_eq!(store.notebook().sections().len(), nb.sections().len());
  assert_eq!(store.notebook().pages().count(), 0);
  assert_eq!(pages.len(), nb.pages().count());
  for (page, ops) in nb.pages().zip(pages) {
    assert!(matches!(ops.first(), Some(Op::CreatePage { id, .. }) if *id == page.id));
    store.apply(ops, 1_000).unwrap();
    store.pin_page(None).unwrap();
    assert_eq!(store.loaded_page_count(), 0);
  }
  assert!(store.write_snapshot().unwrap());
  let cache = store.cache().unwrap().clone();
  let reopened = Store::open_with_cache(store.into_storage(), cache, DEVICE).unwrap();
  assert!(reopened.cache_warm());
  assert_eq!(reopened.notebook(), nb);
}

#[test]
fn memory_storage_round_trip() {
  for path in samples() {
    let imp = import_path(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let store = import_into(MemoryStorage::new(), &imp);
    check(&path, &imp, &store, "applied state");
    let reopened = Store::open(store.into_storage(), DEVICE).unwrap();
    check(&path, &imp, &reopened, "reopened store");
  }
}

#[test]
fn fs_storage_round_trip_with_snapshot() {
  let base = std::env::temp_dir().join(format!("oxnote-store-roundtrip-{}", std::process::id()));
  for (i, path) in samples().iter().enumerate() {
    let imp = import_path(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let dir = base.join(format!("{i}.oxnote"));
    let cache = base.join(format!("{i}.cache"));
    let mut store = import_into(FsStorage::new(&dir), &imp).with_cache(FsStorage::new(&cache));
    // reopen from the logs, as another device that has no snapshot
    let other = Store::open(FsStorage::new(&dir), Uuid::from_u128(0xd2)).unwrap();
    check(path, &imp, &other, "log replay");
    assert!(store.write_snapshot().unwrap());
    assert!(cache.join(format!("v4/{DEVICE}/index.bin")).is_file() && !dir.join("snapshots").exists());
    let from_snapshot = Store::open_with_cache(FsStorage::new(&dir), FsStorage::new(&cache), DEVICE).unwrap();
    assert!(
      from_snapshot.cache_warm(),
      "{}: snapshot not used: {:?}",
      path.display(),
      from_snapshot.warnings()
    );
    check(path, &imp, &from_snapshot, "snapshot");
    assert_eq!(from_snapshot.op_count(), other.op_count());
  }
  std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn reimport_is_idempotent() {
  let path = testdata().join("onenote-rs/New Section Group");
  let imp = import_path(&path).unwrap();
  let mut store = import_into(MemoryStorage::new(), &imp);
  store.apply(ops_for_notebook(&imp.notebook), 2_000).unwrap();
  check(&path, &imp, &store, "second import");
}

#[test]
fn pressure_survives_store_reopen() {
  let path = testdata().join("onenote-rs/handwriting_recognition.one");
  let imp = import_path(&path).unwrap();
  let pressured = imp
    .notebook
    .pages()
    .flat_map(|p| &p.blocks)
    .filter_map(|b| match &b.content {
      oxnote_core::BlockContent::Ink(ink) => Some(&ink.strokes),
      _ => None,
    })
    .flatten()
    .filter(|s| s.points.iter().all(|p| p.pressure.is_some()))
    .count();
  assert!(pressured > 0, "the sample imports without pressure");
  let store = import_into(MemoryStorage::new(), &imp);
  let reopened = Store::open(store.into_storage(), DEVICE).unwrap();
  check(&path, &imp, &reopened, "reopened store");
}

#[test]
fn older_format_folders_are_refused_with_clear_message() {
  for old in [1u32, 2, 3, 4, 5, 6] {
    let mut storage = MemoryStorage::new();
    storage.put(
      "oxnote.json",
      format!(r#"{{"format":{old},"notebook":"00000000-0000-0000-0000-000000000001"}}"#).into_bytes(),
    );
    let err = Store::open(storage, DEVICE).err().expect("old format must fail");
    assert!(
      matches!(err, oxnote_store::StoreError::UnsupportedFormat(f) if f == old),
      "unexpected error: {err:?}"
    );
    let msg = err.to_string();
    assert!(
      msg.contains(&format!("format {old}")) && msg.contains("format 8"),
      "{msg}"
    );
  }
}
