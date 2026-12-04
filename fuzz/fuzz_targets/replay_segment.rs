//! Arbitrary bytes as a log segment of a notebook folder: opening, refreshing and materializing must not panic,
//! whatever the parser accepts (torn lines, broken JSON, hostile ops such as cycles or unknown ids).

#![no_main]

use libfuzzer_sys::fuzz_target;
use oxnote_store::{MemoryStorage, Store};
use uuid::Uuid;

fuzz_target!(|data: &[u8]| {
  let mut storage = MemoryStorage::new();
  storage.put(
    "oxnote.json",
    br#"{"format":1,"notebook":"00000000-0000-0000-0000-00000000b00c"}"#.to_vec(),
  );
  // the same bytes from two devices, so ops interleave and replay out of order
  let half = data.len() / 2;
  storage.put("log/00000000-0000-0000-0000-000000000001/00000000.jsonl", data.to_vec());
  storage.put(
    "log/00000000-0000-0000-0000-000000000002/00000000.jsonl",
    data[..half].to_vec(),
  );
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
});
