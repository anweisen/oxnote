use oxnote_core::{BlockContent, InkContent};
use oxnote_store::{MemoryStorage, Store};
use uuid::Uuid;

// Written by fdc7c5d. The old importer omitted pressure on ignore-pressure strokes (third row).
pub fn legacy() -> Store<MemoryStorage> {
  let mut storage = MemoryStorage::new();
  storage.put(
    "oxnote.json",
    br#"{"format":3,"notebook":"00000000-0000-0000-0000-00000000b00c"}"#.to_vec(),
  );
  storage.put(
    "log/00000000-0000-0000-0000-000000000001/00000000.jsonl",
    include_bytes!("00000000.jsonl").to_vec(),
  );
  Store::open_with_cache(storage, MemoryStorage::new(), Uuid::from_u128(2)).unwrap()
}
pub fn ink(store: &Store<MemoryStorage>) -> InkContent {
  let BlockContent::Ink(ink) = store.blocks().unwrap().remove(0).block.content else {
    panic!()
  };
  ink
}
