//! Arbitrary bytes as a log segment of a notebook folder: opening, refreshing and materializing must not panic,
//! whatever the parser accepts (torn lines, broken JSON, hostile ops such as cycles or unknown ids). Conflict copies
//! and a second writer with the same device id must give one state, whichever file holds which version, also when a
//! version is replaced while the notebook is open.

#![no_main]

use libfuzzer_sys::fuzz_target;
use oxnote_store::{FOLDER_FORMAT, MemoryStorage, Store};
use uuid::Uuid;

fuzz_target!(|data: &[u8]| {
  let mut storage = MemoryStorage::new();
  storage.put(
    "oxnote.json",
    format!(r#"{{"format":{FOLDER_FORMAT},"notebook":"00000000-0000-0000-0000-00000000b00c"}}"#).into_bytes(),
  );
  // the same bytes from two devices, so ops interleave and replay out of order
  let half = data.len() / 2;
  storage.put(
    "log/00000000-0000-0000-0000-000000000002/00000000.jsonl",
    data[..half].to_vec(),
  );
  // device 1: two versions of one segment, split at a line end; device 2: also a copy of its folder
  let line_end = data[half..].iter().position(|&b| b == b'\n');
  let (version, other) = data.split_at(line_end.map_or(data.len(), |i| half + i + 1));
  let (one, copy) = (
    "log/00000000-0000-0000-0000-000000000001/00000000.jsonl",
    "log/00000000-0000-0000-0000-000000000001/00000000 (1).jsonl",
  );
  storage.put(one, version.to_vec());
  storage.put(copy, other.to_vec());
  storage.put(
    "log/00000000-0000-0000-0000-000000000002-LAPTOP/00000000.jsonl",
    other.to_vec(),
  );
  // a line that a failed write left and the next one made void
  let mut void = storage.clone();
  void.put(one, [version, b"{\"v\":1,\"seq\"\x18\n"].concat());
  if version.ends_with(b"\n")
    && let (Ok(a), Ok(b)) = (
      Store::open(storage.clone(), Uuid::from_u128(3)),
      Store::open(void, Uuid::from_u128(3)),
    )
  {
    assert!(a.notebook() == b.notebook(), "a void line changes the state");
    // a last line that does not parse is no longer the last one
    assert!(!a.warnings().is_empty() || b.warnings().is_empty());
  }
  let mut swapped = storage.clone();
  swapped.put(one, other.to_vec());
  swapped.put(copy, version.to_vec());
  if let (Ok(a), Ok(b)) = (
    Store::open(storage.clone(), Uuid::from_u128(3)),
    Store::open(swapped, Uuid::from_u128(3)),
  ) {
    assert!(a.notebook() == b.notebook(), "the file names decide the state");
    assert_eq!(a.sync_status().conflicts, b.sync_status().conflicts);
  }
  let Ok(mut store) = Store::open_with_cache(storage, MemoryStorage::new(), Uuid::from_u128(3)) else {
    return;
  };
  let _ = store.notebook();
  let _ = store.warnings();
  store
    .storage_mut()
    .put("log/00000000-0000-0000-0000-000000000002/00000000.jsonl", data.to_vec());
  let _ = store.refresh();
  let nb = store.notebook();
  if store.write_snapshot().is_ok()
    && let Ok(reopened) = Store::open_with_cache(
      store.storage().clone(),
      store.cache().unwrap().clone(),
      Uuid::from_u128(3),
    )
  {
    assert!(reopened.notebook() == nb, "snapshot differs from replay");
  }
  // the sync client puts the other version under the plain name
  store.storage_mut().put(one, other.to_vec());
  if store.refresh().is_ok()
    && let Ok(fresh) = Store::open(store.storage().clone(), Uuid::from_u128(3))
  {
    assert!(
      store.notebook() == fresh.notebook(),
      "a replaced segment differs from replay"
    );
  }
});
