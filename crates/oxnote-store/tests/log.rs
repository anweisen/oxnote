//! Segments, partially synced folders and snapshots.

mod common;

use common::*;
use oxnote_core::*;
use oxnote_store::{MemoryStorage, Op, Storage, Store, StoreError, parse_segment};

fn pages(n: usize, s: SectionId) -> Vec<Op> {
  let keys = oxnote_store::keys_between(None, None, n).unwrap();
  keys
    .iter()
    .enumerate()
    .map(|(i, k)| create_page(PageId::new(), s, k, &format!("page {i}")))
    .collect()
}

fn segments(store: &Store<MemoryStorage>) -> Vec<String> {
  let dev = store.device();
  store
    .storage()
    .files()
    .keys()
    .filter(|p| p.starts_with(&format!("log/{dev}/")))
    .cloned()
    .collect()
}

fn titles(store: &Store<MemoryStorage>) -> Vec<String> {
  store.notebook().pages().map(|p| p.title.clone()).collect()
}

#[test]
fn segments_rotate_at_the_limit() {
  let mut a = replica(device(1));
  a.set_segment_limit(1000);
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
  a.apply(pages(40, s), 2).unwrap();
  for _ in 0..5 {
    a.apply(pages(3, s), 3).unwrap();
  }
  let segs = segments(&a);
  assert!(segs.len() > 5, "{segs:?}");
  for (i, path) in segs.iter().enumerate() {
    assert!(path.ends_with(&format!("/{i:08}.jsonl")), "{path}");
    let len = a.storage().files()[path].len();
    // a segment ends once it reaches the limit, so it overshoots by at most one line
    assert!(len < 1000 + 300, "{path}: {len}");
  }
  let reopened = Store::open(a.storage().clone(), device(1)).unwrap();
  assert_eq!(reopened.notebook(), a.notebook());
  assert!(reopened.warnings().is_empty());
  assert_eq!(reopened.op_count(), 56);
}

#[test]
fn each_edit_is_one_line_in_one_segment() {
  let mut a = replica(device(1));
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
  a.set_segment_limit(1);
  a.prepare_edit().unwrap();
  let (written, res) = a.apply_prepared_edits(pages(6, s), &[1, 4], 2);
  res.unwrap();
  assert_eq!(written, 3);
  let files = a.storage().files();
  let lines = |p: &String| files[p].iter().filter(|b| **b == b'\n').count();
  assert_eq!(segments(&a).iter().map(lines).collect::<Vec<_>>(), [1, 1, 1, 1]);
  let reopened = Store::open(a.storage().clone(), device(1)).unwrap();
  assert_eq!(reopened.notebook(), a.notebook());
}

#[test]
fn torn_tail_waits_for_the_rest() {
  let mut a = replica(device(1));
  let mut b = replica(device(2));
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
  a.apply(pages(3, s), 2).unwrap();
  let path = segments(&a).pop().unwrap();
  let full = a.storage().files()[&path].clone();
  // the last line is only half uploaded
  let cut = full.len() - 40;
  b.storage_mut()
    .put("oxnote.json", a.storage().files()["oxnote.json"].clone());
  b.storage_mut().put(&path, full[..cut].to_vec());
  b.refresh().unwrap();
  assert_eq!(titles(&b), ["page 0", "page 1"]);
  let w = b.warnings();
  assert_eq!(w.len(), 1, "{w:?}");
  assert!(w[0].message.contains("incomplete"));
  b.storage_mut().put(&path, full);
  assert_eq!(b.refresh().unwrap(), 1);
  assert_eq!(titles(&b), ["page 0", "page 1", "page 2"]);
  assert!(b.warnings().is_empty());
}

#[test]
fn missing_segment_is_a_gap_and_later_ops_still_apply() {
  let mut a = replica(device(1));
  a.set_segment_limit(100);
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
  for k in ["a1", "a2", "a3"] {
    a.apply(vec![create_page(PageId::new(), s, k, k)], 2).unwrap();
  }
  let segs = segments(&a);
  assert_eq!(segs.len(), 4);
  let mut storage = a.storage().clone();
  let missing = storage.files()[&segs[2]].clone();
  storage.delete(&segs[2]);
  let mut b = Store::open(storage, device(2)).unwrap();
  assert_eq!(titles(&b), ["a1", "a3"]);
  let w = b.warnings();
  assert!(w.iter().any(|w| w.message.contains("operation 3 missing")), "{w:?}");
  b.storage_mut().put(&segs[2], missing);
  b.refresh().unwrap();
  assert_eq!(titles(&b), ["a1", "a2", "a3"]);
  assert!(b.warnings().is_empty());
}

#[test]
fn broken_line_skips_the_rest_of_its_segment_only() {
  let mut a = replica(device(1));
  let mut c = replica(device(3));
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
  a.apply(pages(3, s), 2).unwrap();
  c.apply(vec![create_page(PageId::new(), s, "b", "from c")], 1).unwrap();
  let path = segments(&a).pop().unwrap();
  let text = String::from_utf8(a.storage().files()[&path].clone()).unwrap();
  let mut lines: Vec<&str> = text.lines().collect();
  lines[2] = "{garbage";
  let mut storage = a.storage().clone();
  storage.put(&path, format!("{}\n", lines.join("\n")).into_bytes());
  copy_files(c.storage(), &mut storage);
  let b = Store::open(storage, device(2)).unwrap();
  assert_eq!(titles(&b), ["page 0", "from c"]);
  let w = b.warnings();
  assert!(w.iter().any(|w| w.message.contains("line 3")), "{w:?}");
}

#[test]
fn unknown_operations_are_skipped() {
  let mut storage = replica(device(1)).into_storage();
  let dev = device(9);
  let line = |seq: u64, op: &str| format!(r#"{{"seq":{seq},"clock":{seq},"time":0,"op":{op}}}"#);
  let s = SectionId::new();
  let create = serde_json::to_string(&create_section(s, "a0", "s")).unwrap();
  let data = [
    line(1, &create),
    line(2, r#"{"type":"teleport","to":"mars"}"#),
    line(3, r#"{"type":"update_entry","id":5}"#),
  ]
  .join("\n");
  storage.put(&format!("log/{dev}/00000000.jsonl"), format!("{data}\n").into_bytes());
  let store = Store::open(storage, device(1)).unwrap();
  assert_eq!(store.notebook().sections().len(), 1);
  assert_eq!(store.op_count(), 3);
  assert_eq!(store.warnings().len(), 2, "{:?}", store.warnings());
}

#[test]
fn own_torn_segment_starts_a_new_one() {
  let mut a = replica(device(1));
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
  a.apply(pages(2, s), 2).unwrap();
  let mut storage = a.into_storage();
  // crash in the middle of writing a line
  storage
    .append(&format!("log/{}/00000000.jsonl", device(1)), b"{\"seq\":4,")
    .unwrap();
  let mut a = Store::open(storage, device(1)).unwrap();
  a.apply(pages(1, s), 3).unwrap();
  assert_eq!(segments(&a).len(), 2);
  let b = Store::open(a.storage().clone(), device(2)).unwrap();
  assert_eq!(b.notebook().pages().count(), 3);
  assert_eq!(b.notebook(), a.notebook());
}

#[test]
fn create_refuses_an_existing_notebook_and_open_needs_one() {
  let a = replica(device(1));
  let storage = a.into_storage();
  assert!(matches!(
    Store::create(storage, NOTEBOOK, device(1)),
    Err(StoreError::AlreadyExists)
  ));
  assert!(matches!(
    Store::open(MemoryStorage::new(), device(1)),
    Err(StoreError::NotANotebook)
  ));
}

#[test]
fn nan_is_refused() {
  let mut a = replica(device(1));
  let p = PageId::new();
  let mut block = ink_block(vec![stroke(1.0)]);
  block.position.x = f32::NAN;
  let err = a
    .apply(
      vec![Op::CreateBlock {
        page: p,
        pos: "a0".into(),
        block,
      }],
      1,
    )
    .unwrap_err();
  assert!(matches!(err, StoreError::InvalidOp(_)), "{err}");
  assert_eq!(a.op_count(), 0);
}

/// No reader takes a step with one, so it does not get into the log.
#[test]
fn a_text_update_that_cannot_be_read_is_refused() {
  let mut a = replica(device(1));
  let (s, p) = (SectionId::new(), PageId::new());
  let block = Block::new(Point::ZERO, text("before"));
  let id = block.id;
  let create = Op::CreateBlock {
    page: p,
    pos: "a0".into(),
    block,
  };
  a.apply(
    vec![create_section(s, "a0", "s"), create_page(p, s, "a0", "p"), create],
    1,
  )
  .unwrap();
  let after = |a: &mut Store<MemoryStorage>, words: &str| {
    let BlockContent::Text(new) = text(words) else { panic!() };
    a.text_update(id, &new).unwrap().unwrap()
  };
  let to = |x: f32| Op::UpdateBlock {
    id,
    position: Some(Point::new(x, 0.0)),
    size: None,
    anchor: None,
    pos: None,
    content: None,
  };
  let (files, before) = (a.storage().files().clone(), a.notebook());
  let mut broken = after(&mut a, "after");
  let Op::TextUpdate { update, .. } = &mut broken else {
    panic!()
  };
  *update = vec![255];
  for ops in [vec![broken.clone()], vec![to(30.0), broken]] {
    let err = step(&mut a, ops, 2).unwrap_err();
    assert!(matches!(err, StoreError::InvalidOp(_)), "{err}");
    assert_eq!((a.storage().files(), a.notebook()), (&files, before.clone()));
  }
  // one that this store did not make itself, and its own
  let mut b = restart(&a);
  let other = after(&mut b, "after");
  step(&mut a, vec![to(30.0), other], 3).unwrap();
  let own = after(&mut a, "after all");
  step(&mut a, vec![to(40.0), own], 4).unwrap();
  let b = restart(&a);
  assert_eq!((b.notebook(), b.warnings()), (a.notebook(), vec![]));
}

#[test]
fn ink_is_stored_canonical() {
  let mut a = replica(device(1));
  let p = PageId::new();
  let mut s = stroke(f32::NAN);
  let mut p1 = s.points.get(1).unwrap();
  p1.x = 1.0 / 3.0;
  s.points.set(1, p1);
  let block = ink_block(vec![s.clone()]);
  let id = block.id;
  a.apply(
    vec![Op::CreateBlock {
      page: p,
      pos: "a0".into(),
      block,
    }],
    1,
  )
  .unwrap();
  s.canonicalize();
  assert_eq!((s.points.xy()[0][0], s.points.xy()[1][0]), (0.0, 85.0 / 256.0));
  let ink = |st: &Store<MemoryStorage>| st.block(id).unwrap().unwrap().block.content;
  assert_eq!(ink(&a), BlockContent::Ink(InkContent { strokes: vec![s] }));
  let reopened = Store::open(a.storage().clone(), device(2)).unwrap();
  assert_eq!(ink(&reopened), ink(&a));
}

#[test]
fn assets_are_content_addressed() {
  use oxnote_core::{Asset, AssetId, AssetSource, ContentHash};

  let mut a = replica(device(1));
  let h = a.put_asset(b"png bytes").unwrap();
  assert_eq!(a.put_asset(b"png bytes").unwrap(), h);
  let path = oxnote_store::asset_path(&h);
  assert!(path.starts_with(&format!("assets/{}/", &h.hex()[..2])));
  assert_eq!(a.asset_bytes(&h).unwrap().as_deref(), Some(&b"png bytes"[..]));
  assert!(a.has_asset(&h));
  assert!(!a.has_asset(&ContentHash::of(b"missing")));
  // no temp file left behind
  assert!(a.storage().files().keys().all(|k| !k.ends_with(".tmp")));
  // a partially synced or corrupt unregistered asset does not count
  a.storage_mut().put(&path, b"png".to_vec());
  assert_eq!(a.asset_bytes(&h).unwrap(), None);
  assert!(!a.has_asset(&h));
  a.storage_mut().put(&path, b"PNG bytes".to_vec());
  assert_eq!(a.asset_bytes(&h).unwrap(), None);
  assert!(!a.has_asset(&h));
  // registered asset: matching size counts, wrong size or missing file does not
  let reg_bytes = b"pdf bytes";
  let reg_hash = a.put_asset(reg_bytes).unwrap();
  let reg_path = oxnote_store::asset_path(&reg_hash);
  a.apply(
    vec![Op::AddAsset {
      asset: Asset {
        id: AssetId::for_hash(&reg_hash),
        hash: reg_hash,
        size: reg_bytes.len() as u64,
        media_type: "application/pdf".into(),
        file_name: Some("slides.pdf".into()),
      },
    }],
    1,
  )
  .unwrap();
  assert!(a.has_asset(&reg_hash));
  a.storage_mut().put(&reg_path, b"pdf".to_vec());
  assert!(!a.has_asset(&reg_hash));
  a.storage_mut().remove(&reg_path).unwrap();
  assert!(!a.has_asset(&reg_hash));
  let missing = ContentHash::of(b"other");
  assert_eq!(a.asset_bytes(&missing).unwrap(), None);
  // registered under an id not derived from its hash (another writer): still checked by size, without reading
  let odd_hash = ContentHash::of(b"jpeg bytes");
  let odd_path = oxnote_store::asset_path(&odd_hash);
  a.apply(
    vec![Op::AddAsset {
      asset: Asset {
        id: AssetId::new(),
        hash: odd_hash,
        size: 10,
        media_type: "image/jpeg".into(),
        file_name: None,
      },
    }],
    1,
  )
  .unwrap();
  a.storage_mut().put(&odd_path, b"0123456789".to_vec());
  assert!(
    a.has_asset(&odd_hash),
    "the size matches: the bytes are not read and hashed"
  );
  a.storage_mut().put(&odd_path, b"012".to_vec());
  assert!(!a.has_asset(&odd_hash));
}

mod snapshots {
  use super::*;

  /// A cache file rewritten as `format` with a valid checksum, as another version would write it.
  fn with_format(bytes: &[u8], format: u32) -> Vec<u8> {
    let mut out = bytes[..bytes.len() - 32].to_vec();
    out[4..8].copy_from_slice(&format.to_le_bytes());
    let hash = oxnote_core::ContentHash::of(&out);
    out.extend_from_slice(&hash.0);
    out
  }

  #[test]
  fn snapshot_of_another_format_is_rebuilt_from_the_logs() {
    let mut a = replica(device(1));
    let s = SectionId::new();
    let p = PageId::new();
    let mut st = stroke(1.0);
    st.fit_to_curve = true;
    let block = ink_block(vec![st]);
    let id = block.id;
    a.apply(
      vec![
        create_section(s, "a0", "s"),
        create_page(p, s, "a0", "ruled"),
        Op::SetPageBackground {
          page: p,
          background: Some(ruled()),
        },
        Op::CreateBlock {
          page: p,
          pos: "a0".into(),
          block,
        },
      ],
      1,
    )
    .unwrap();
    assert!(a.write_snapshot().unwrap());
    // what a reader of format 3 would find: a snapshot it cannot use; it reads the logs instead
    let name = format!("v4/{}/index.bin", device(1));
    let mut cache = a.cache().unwrap().clone();
    let good = cache.files()[&name].clone();
    assert_eq!(
      u32::from_le_bytes(good[4..8].try_into().unwrap()),
      oxnote_store::SNAPSHOT_FORMAT
    );
    cache.put(&name, with_format(&good, 3));
    let reopened = Store::open_with_cache(a.storage().clone(), cache, device(1)).unwrap();
    assert!(!reopened.cache_warm());
    assert_eq!(reopened.notebook().pages().next().unwrap().background, Some(ruled()));
    let BlockContent::Ink(ink) = reopened.block(id).unwrap().unwrap().block.content else {
      panic!("ink block");
    };
    assert!(ink.strokes[0].fit_to_curve);
    let w = reopened.warnings();
    assert!(w.len() == 1 && w[0].message.contains("another format"), "{w:?}");
  }

  #[test]
  fn flat_ends_round_trips_through_log_and_snapshot() {
    let mut a = replica(device(1));
    let s = SectionId::new();
    let p = PageId::new();
    let mut flat = stroke(1.0);
    flat.flat_ends = true;
    let round = stroke(2.0);
    let block = ink_block(vec![flat, round]);
    let id = block.id;
    a.apply(
      vec![
        create_section(s, "a0", "s"),
        create_page(p, s, "a0", "p"),
        Op::CreateBlock {
          page: p,
          pos: "a0".into(),
          block,
        },
      ],
      1,
    )
    .unwrap();
    assert!(a.write_snapshot().unwrap());
    let from_log = Store::open(a.storage().clone(), device(2)).unwrap();
    let BlockContent::Ink(ink) = from_log.block(id).unwrap().unwrap().block.content else {
      panic!("ink block");
    };
    assert_eq!((ink.strokes[0].flat_ends, ink.strokes[1].flat_ends), (true, false));
    let from_cache = Store::open_with_cache(a.storage().clone(), a.cache().unwrap().clone(), device(1)).unwrap();
    assert!(from_cache.cache_warm());
    let BlockContent::Ink(ink) = from_cache.block(id).unwrap().unwrap().block.content else {
      panic!("ink block");
    };
    assert_eq!((ink.strokes[0].flat_ends, ink.strokes[1].flat_ends), (true, false));
  }

  /// A build of folder format 7 that runs while the folder gets format 8 takes the first operation of a step for all of
  /// it and writes a snapshot that says it has read the line.
  #[test]
  fn a_snapshot_that_skipped_the_rest_of_a_step_is_not_used() {
    let index = format!("v4/{}/index.bin", device(1));
    // the head: a length and JSON behind the magic and the format
    let head = |bytes: &[u8]| -> (usize, serde_json::Value) {
      let end = 12 + u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
      (end, serde_json::from_slice(&bytes[12..end]).unwrap())
    };
    let mut a = replica(device(1));
    let s = SectionId::new();
    a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
    a.apply(pages(4, s), 1).unwrap();
    a.write_snapshot().unwrap();
    let mut cache = a.cache().unwrap().clone();
    let before = cache.files()[&index].clone();
    let gone: Vec<_> = a.notebook().pages().skip(1).map(|p| p.id).collect();
    let edits = gone.iter().map(|id| Op::DeletePage { id: *id }).collect();
    step(&mut a, edits, 2).unwrap();
    a.write_snapshot().unwrap();
    let (_, after) = head(&a.cache().unwrap().files()[&index]);

    let (end, mut skipped) = head(&before);
    for read in ["last", "clock", "applied", "segments", "latest"] {
      skipped[read] = after[read].clone();
    }
    // numbers `Value` rounds; without them the store compares the bytes
    for seg in skipped["segments"].as_object_mut().unwrap().values_mut() {
      (seg["version"], seg["looked"]) = Default::default();
    }
    let skipped = serde_json::to_vec(&skipped).unwrap();
    let mut bad = before[..8].to_vec();
    bad.extend_from_slice(&(skipped.len() as u32).to_le_bytes());
    bad.extend_from_slice(&skipped);
    bad.extend_from_slice(&before[end..]);
    cache.put(&index, with_format(&bad, 19));

    let reopened = Store::open_with_cache(a.storage().clone(), cache, device(1)).unwrap();
    assert_eq!(reopened.notebook().pages().count(), 1);
    assert_eq!(reopened.notebook(), a.notebook());
    assert!(!reopened.cache_warm());
  }

  /// Up to format 7 a text document in a snapshot could lack marks that the log does not say were deleted (M19-8).
  #[test]
  fn a_snapshot_from_before_text_documents_kept_their_marks_is_not_used() {
    let mut a = replica(device(1));
    let (s, p) = (SectionId::new(), PageId::new());
    let mut typed = oxnote_core::TextContent {
      items: vec![oxnote_core::TextItem::Paragraph(Default::default())],
    };
    let block = oxnote_core::Block::new(oxnote_core::Point::ZERO, BlockContent::Text(typed.clone()));
    let id = block.id;
    a.apply(
      vec![
        create_section(s, "a0", "s"),
        create_page(p, s, "a0", "p"),
        Op::CreateBlock {
          page: p,
          pos: "a0".into(),
          block,
        },
      ],
      1,
    )
    .unwrap();
    typed.items.push(oxnote_core::TextItem::Paragraph(Default::default()));
    let typing = a.text_update(id, &typed).unwrap().unwrap();
    a.apply(vec![typing], 2).unwrap();
    assert!(a.write_snapshot().unwrap());
    let name = format!("v4/{}/index.bin", device(1));
    let mut cache = a.cache().unwrap().clone();
    let good = cache.files()[&name].clone();
    cache.put(&name, with_format(&good, 7));
    let mut reopened = Store::open_with_cache(a.storage().clone(), cache, device(1)).unwrap();
    assert!(!reopened.cache_warm());
    assert_eq!(reopened.notebook(), a.notebook());
    assert!(reopened.write_snapshot().unwrap());
    let again = Store::open_with_cache(a.storage().clone(), reopened.cache().unwrap().clone(), device(1)).unwrap();
    assert!(again.cache_warm());
    assert_eq!(again.block(id).unwrap(), a.block(id).unwrap());
  }

  #[test]
  fn old_v3_json_snapshot_ignored_and_rebuilt() {
    let mut a = replica(device(1));
    let s = SectionId::new();
    let p = PageId::new();
    a.apply(
      vec![
        create_section(s, "a0", "s"),
        create_page(p, s, "a0", "ruled"),
        Op::SetPageBackground {
          page: p,
          background: Some(ruled()),
        },
      ],
      1,
    )
    .unwrap();
    // what format 3 wrote: one JSON file per device, here without the page background
    let legacy = format!("{}.json", device(1));
    let mut cache = MemoryStorage::new();
    cache.put(
      &legacy,
      format!(r#"{{"format":3,"notebook":"{}","state":{{"pages":{{}}}}}}"#, NOTEBOOK.0).into_bytes(),
    );
    let mut reopened = Store::open_with_cache(a.storage().clone(), cache, device(1)).unwrap();
    assert!(!reopened.cache_warm());
    assert_eq!(reopened.notebook(), a.notebook());
    assert_eq!(reopened.notebook().pages().next().unwrap().background, Some(ruled()));
    let w = reopened.warnings();
    assert!(w.len() == 1 && w[0].message.contains("older version"), "{w:?}");
    // the next snapshot replaces it
    assert!(reopened.write_snapshot().unwrap());
    assert_eq!(reopened.cache().unwrap().list("").unwrap(), ["v4"]);
    let again = restart(&reopened);
    assert!(
      again.cache_warm() && again.warnings().is_empty(),
      "{:?}",
      again.warnings()
    );
    assert_eq!(again.notebook(), a.notebook());
  }

  #[test]
  fn snapshot_plus_later_ops_equals_full_replay() {
    let mut a = replica(device(1));
    let s = SectionId::new();
    a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
    a.apply(pages(5, s), 2).unwrap();
    assert!(a.write_snapshot().unwrap());
    a.apply(pages(2, s), 3).unwrap();
    // the snapshot lives in the cache, never in the notebook folder
    assert_eq!(a.cache().unwrap().list("").unwrap(), ["v4"]);
    assert_eq!(a.cache().unwrap().list("v4").unwrap(), [device(1).to_string()]);
    assert!(a.storage().files().keys().all(|k| !k.starts_with("snapshots")));
    let from_snapshot = restart(&a);
    let full = Store::open(a.storage().clone(), device(1)).unwrap();
    assert_eq!(from_snapshot.notebook(), full.notebook());
    assert_eq!(from_snapshot.notebook().pages().count(), 7);
    assert_eq!(from_snapshot.op_count(), full.op_count());
    // and it keeps writing where the log ended
    let mut a2 = from_snapshot;
    a2.apply(pages(1, s), 4).unwrap();
    let again = Store::open(a2.storage().clone(), device(2)).unwrap();
    assert_eq!(again.notebook().pages().count(), 8);
    assert!(again.warnings().is_empty(), "{:?}", again.warnings());
  }

  #[test]
  fn without_a_cache_nothing_is_written() {
    let mut a = Store::open(replica(device(1)).into_storage(), device(1)).unwrap();
    a.apply(vec![create_section(SectionId::new(), "a0", "s")], 1).unwrap();
    let before = a.storage().clone();
    assert!(!a.write_snapshot().unwrap());
    assert_eq!(*a.storage(), before);
  }

  #[test]
  fn late_ops_sorting_before_the_snapshot_force_a_replay() {
    let mut a = replica(device(1));
    let mut b = replica(device(2));
    let s = SectionId::new();
    a.apply(vec![create_section(s, "a0", "first")], 1).unwrap();
    sync(&a, &mut b);
    // b renames while offline (clock 2), a renames twice later (clocks 2, 3) and snapshots
    b.apply(
      vec![Op::UpdateEntry {
        id: s.0,
        name: Some("b's name".into()),
        color: None,
        parent: None,
        pos: None,
      }],
      2,
    )
    .unwrap();
    let rename = |n: &str| Op::UpdateEntry {
      id: s.0,
      name: Some(n.into()),
      color: None,
      parent: None,
      pos: Some("a1".into()),
    };
    a.apply(vec![rename("a's name"), rename("a's final name")], 2).unwrap();
    a.write_snapshot().unwrap();
    // b's op arrives at a, sorts before a's snapshot position
    copy_files(b.storage(), a.storage_mut());
    let reopened = restart(&a);
    let fresh = Store::open(a.storage().clone(), device(3)).unwrap();
    assert_eq!(reopened.notebook(), fresh.notebook());
    assert_eq!(reopened.notebook().sections()[0].1.name, "a's final name");
    assert_eq!(reopened.op_count(), 4);
  }

  #[test]
  fn another_devices_snapshot_is_used_and_a_bad_one_ignored() {
    let mut a = replica(device(1));
    let s = SectionId::new();
    a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
    a.apply(pages(3, s), 2).unwrap();
    a.write_snapshot().unwrap();
    let mut cache = a.cache().unwrap().clone();
    let b = Store::open_with_cache(a.storage().clone(), cache.clone(), device(2)).unwrap();
    assert_eq!(b.notebook(), a.notebook());
    assert_eq!(b.op_count(), a.op_count());
    // b's own snapshot comes first; a broken one is reported and a's is used instead
    cache.put(&format!("v4/{}/index.bin", device(2)), b"{not a snapshot".to_vec());
    cache.put("notes.txt", b"ignored".to_vec());
    let b = Store::open_with_cache(a.storage().clone(), cache, device(2)).unwrap();
    assert_eq!(b.notebook(), a.notebook());
    assert_eq!(b.warnings().len(), 1, "{:?}", b.warnings());
  }

  #[test]
  fn snapshot_of_another_copy_is_ignored() {
    let mut a = replica(device(1));
    let s = SectionId::new();
    a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
    let older_copy = a.storage().clone();
    a.apply(pages(3, s), 2).unwrap();
    a.write_snapshot().unwrap();
    // same notebook id, but this folder has less than the snapshot read
    let b = Store::open_with_cache(older_copy.clone(), a.cache().unwrap().clone(), device(1)).unwrap();
    assert_eq!(b.notebook(), Store::open(older_copy, device(1)).unwrap().notebook());
    let w = b.warnings();
    assert!(w.len() == 1 && w[0].message.contains("does not match"), "{w:?}");
  }

  #[test]
  fn snapshot_of_another_copy_with_a_longer_log_is_ignored() {
    // the same notebook imported twice (same notebook id, same device, e.g. by an older and a newer importer): the
    // second folder's log is longer than what the first one's snapshot read, so lengths alone cannot tell them apart
    let mut first = replica(device(1));
    let s = SectionId::new();
    first.apply(vec![create_section(s, "a0", "first")], 1).unwrap();
    first.apply(pages(2, s), 2).unwrap();
    first.write_snapshot().unwrap();
    let mut second = replica(device(1));
    let t = SectionId::new();
    second.apply(vec![create_section(t, "a0", "second")], 1).unwrap();
    second.apply(pages(4, t), 2).unwrap();
    let opened = Store::open_with_cache(second.storage().clone(), first.cache().unwrap().clone(), device(1)).unwrap();
    assert_eq!(
      opened.notebook(),
      Store::open(second.storage().clone(), device(1)).unwrap().notebook()
    );
    let w = opened.warnings();
    assert!(w.len() == 1 && w[0].message.contains("does not match"), "{w:?}");
  }

  #[test]
  fn snapshots_in_the_notebook_folder_are_ignored() {
    let mut a = replica(device(1));
    let s = SectionId::new();
    a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
    // what an older version wrote into the synced folder
    let mut other = replica(device(2));
    other.apply(pages(2, SectionId::new()), 1).unwrap();
    other.write_snapshot().unwrap();
    let stale = other.cache().unwrap().files().values().next().unwrap().clone();
    a.storage_mut().put(&format!("snapshots/{}.json", device(1)), stale);
    let b = Store::open_with_cache(a.storage().clone(), MemoryStorage::new(), device(1)).unwrap();
    assert_eq!(b.notebook(), a.notebook());
    assert!(b.warnings().is_empty());
  }
}

#[test]
fn truncated_or_garbage_segments_and_snapshots_open_without_panic() {
  let mut a = replica(device(1));
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
  a.apply(pages(3, s), 2).unwrap();
  assert!(a.write_snapshot().unwrap());
  let folder = a.storage().clone();
  let cache = a.cache().unwrap().clone();
  let targets: Vec<(bool, String)> = folder
    .files()
    .keys()
    .filter(|p| p.starts_with("log/"))
    .map(|p| (false, p.clone()))
    .chain(cache.files().keys().map(|p| (true, p.clone())))
    .collect();
  assert!(targets.iter().any(|t| t.0) && targets.iter().any(|t| !t.0));
  for (in_cache, path) in targets {
    let good = if in_cache { &cache } else { &folder }.files()[&path].clone();
    let mut variants: Vec<Vec<u8>> = (0..good.len()).step_by(7).map(|cut| good[..cut].to_vec()).collect();
    variants.push(vec![0xff; 300]);
    variants.push([&good[..good.len() / 2], &[0x80u8; 40][..], b"\n"].concat());
    for bytes in variants {
      let (mut f, mut c) = (folder.clone(), cache.clone());
      if in_cache { &mut c } else { &mut f }.put(&path, bytes);
      for dev in [1, 2] {
        let opened = Store::open_with_cache(f.clone(), c.clone(), device(dev));
        assert!(opened.is_ok(), "{path}: {:?}", opened.err());
      }
    }
  }
}

/// A log as written before page backgrounds (M9): no `background` field, no `set_page_background` op.
const PRE_M9_LOG: &str = r#"{"seq":1,"clock":1,"time":0,"op":{"type":"create_section","id":"00000000-0000-0000-0000-00000000000a","pos":"a0","name":"Math"}}
{"seq":2,"clock":2,"time":0,"op":{"type":"create_page","id":"00000000-0000-0000-0000-00000000000b","section":"00000000-0000-0000-0000-00000000000a","pos":"a0","title":"Week 1","level":0,"created_ms":1764845000000}}
{"seq":3,"clock":3,"time":0,"op":{"type":"update_page","id":"00000000-0000-0000-0000-00000000000b","title":"Week 2"}}
"#;

#[test]
fn log_from_before_page_backgrounds_loads_unchanged() {
  let mut storage = replica(device(1)).into_storage();
  storage.put(
    &format!("log/{}/00000000.jsonl", device(9)),
    PRE_M9_LOG.as_bytes().to_vec(),
  );
  let store = Store::open(storage, device(1)).unwrap();
  assert!(store.warnings().is_empty(), "{:?}", store.warnings());
  let nb = store.notebook();
  let page = nb.pages().next().unwrap();
  assert_eq!(page.id, PageId(uuid::Uuid::from_u128(0xb)));
  assert_eq!(
    (page.title.as_str(), page.created_ms),
    ("Week 2", Some(1_764_845_000_000))
  );
  assert_eq!(page.background, None);
  let json = serde_json::to_string(page).unwrap();
  assert!(!json.contains("background"), "{json}");
}

fn ruled() -> PageBackground {
  PageBackground {
    color: Some(Color::rgb(0xde, 0xeb, 0xf7)),
    lines: Some(RuleLines {
      horizontal: Some(LineSet {
        spacing: 23.76,
        color: Color::rgb(0xca, 0xeb, 0xfd),
      }),
      vertical: None,
      margin: Some(MarginLine {
        color: Color::rgb(0xff, 0x50, 0x50),
      }),
    }),
  }
}

/// The op types a reader from before M9 knows; fields are ignored like serde does for unknown ones.
#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(dead_code)]
enum PreM9Op {
  SetNotebook {},
  CreateGroup {},
  CreateSection {},
  UpdateEntry {},
  DeleteEntry {},
  CreatePage {},
  UpdatePage {},
  DeletePage {},
  CreateBlock {},
  UpdateBlock {},
  DeleteBlock {},
  AddStrokes {},
  RemoveStrokes {},
  TextUpdate {},
  AddAsset {},
  PutDocument {},
}

#[test]
fn page_backgrounds_travel_through_the_log_and_older_readers_skip_the_new_op() {
  let mut a = replica(device(1));
  let s = SectionId::new();
  let (p1, p2) = (PageId::new(), PageId::new());
  a.apply(
    vec![
      create_section(s, "a0", "s"),
      Op::CreatePage {
        id: p1,
        section: s,
        pos: "a0".into(),
        title: "ruled".into(),
        level: 0,
        created_ms: None,
        modified_ms: None,
        author: None,
        background: Some(ruled()),
      },
      create_page(p2, s, "a1", "plain"),
      Op::SetPageBackground {
        page: p2,
        background: Some(PageBackground {
          color: Some(Color::rgb(0xff, 0xf2, 0xcc)),
          lines: None,
        }),
      },
    ],
    1,
  )
  .unwrap();

  let b = Store::open(a.storage().clone(), device(2)).unwrap();
  assert_eq!(b.notebook(), a.notebook());
  let backgrounds: Vec<_> = b.notebook().pages().map(|p| p.background.clone()).collect();
  assert_eq!(
    backgrounds,
    [
      Some(ruled()),
      Some(PageBackground {
        color: Some(Color::rgb(0xff, 0xf2, 0xcc)),
        lines: None,
      })
    ]
  );

  // an older reader parses every line's envelope, but not the new op: the existing rule
  // (`unknown_operations_are_skipped`) skips that one with a warning and keeps the create with its extra field
  let log = &a.storage().files()[&segments(&a)[0]];
  let mut unknown = Vec::new();
  for line in std::str::from_utf8(log).unwrap().lines() {
    let v: serde_json::Value = serde_json::from_str(line).unwrap();
    assert!(v["seq"].is_u64() && v["clock"].is_u64() && v["time"].is_i64(), "{line}");
    if serde_json::from_value::<PreM9Op>(v["op"].clone()).is_err() {
      unknown.push(v["op"]["type"].as_str().unwrap().to_string());
    }
  }
  assert_eq!(unknown, ["set_page_background"]);
  let parsed = parse_segment(log, 1);
  assert_eq!((parsed.ops.len(), parsed.skipped.len()), (4, 0));
}

mod page_cache {
  use super::*;
  use oxnote_core::BlockId;

  /// A section with `n` pages of one ink block each (20 strokes), all the same size.
  fn ink_pages(store: &mut Store<MemoryStorage>, n: usize) -> Vec<(PageId, BlockId)> {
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

  fn cache_files(store: &Store<MemoryStorage>, part: &str) -> Vec<String> {
    let cache = store.cache().unwrap().files();
    cache.keys().filter(|k| k.contains(part)).cloned().collect()
  }

  fn full_replay(store: &Store<MemoryStorage>) -> Store<MemoryStorage> {
    Store::open(store.storage().clone(), store.device()).unwrap()
  }

  #[test]
  fn v4_cache_loads_index_without_loading_pages() {
    let mut a = replica(device(1));
    let pages = ink_pages(&mut a, 20);
    assert!(a.write_snapshot().unwrap());
    assert!(!a.needs_snapshot());
    let dir = format!("v4/{}/", device(1));
    assert_eq!(cache_files(&a, &format!("{dir}index.bin")).len(), 1);
    assert_eq!(cache_files(&a, &format!("{dir}pages/")).len(), 20);
    assert_eq!(cache_files(&a, &format!("{dir}blocks.")).len(), 1);
    let mut b = restart(&a);
    assert!(b.cache_warm());
    assert_eq!(b.loaded_page_count(), 0);
    assert!(!b.needs_snapshot());
    assert_eq!(b.meta().pages.len(), 20);
    assert_eq!(b.index(), a.index());
    for (p, _) in &pages {
      let (ours, theirs) = (&b.meta().pages[p], &a.meta().pages[p]);
      assert_eq!((ours.counts, ours.ink_points), (theirs.counts, theirs.ink_points));
      assert_eq!(ours.ink_points, 40);
    }
    // reading the whole notebook, a block or its page loads nothing
    assert_eq!(b.notebook(), a.notebook());
    assert_eq!(b.block_page(pages[2].1).unwrap(), Some(pages[2].0));
    assert!(b.block(pages[2].1).unwrap().is_some());
    assert_eq!(b.loaded_page_count(), 0);
    b.load_page(pages[1].0).unwrap();
    assert_eq!(b.loaded_page_count(), 1);
    assert!(!b.needs_snapshot());
    assert!(b.warnings().is_empty(), "{:?}", b.warnings());
  }

  #[test]
  fn page_lru_evicts_unpinned_pages_to_budget() {
    let mut a = replica(device(1));
    let walk = ink_pages(&mut a, 20);
    a.write_snapshot().unwrap();
    let mut b = restart(&a);
    let one = b.read_page(walk[0].0).unwrap().unwrap().approx_bytes();
    assert!(one > 0);
    // walking every page with room for about one: never more than the shown page and one more in memory
    b.set_page_cache_budget(one + one / 2);
    for (p, _) in &walk {
      b.pin_page(Some(*p)).unwrap();
      assert!(b.loaded_page_count() <= 2, "{}", b.loaded_page_count());
    }
    for (p, _) in &walk {
      assert_eq!(
        b.read_page(*p).unwrap().unwrap().blocks,
        a.page_data(*p).unwrap().blocks
      );
    }
    // no room: only the pinned page stays
    b.set_page_cache_budget(0);
    b.pin_page(None).unwrap();
    assert_eq!(b.loaded_page_count(), 0);
    let pages = &walk[..4];
    for (p, _) in pages {
      b.load_page(*p).unwrap();
    }
    assert_eq!(b.loaded_page_count(), 4);
    b.pin_page(Some(pages[0].0)).unwrap();
    assert_eq!(b.loaded_page_count(), 1);
    assert!(b.page_data(pages[0].0).is_some());
    b.pin_page(None).unwrap();
    assert_eq!(b.loaded_page_count(), 0);
    b.pin_page(Some(pages[0].0)).unwrap();
    // room for three and a half pages: the least recently used goes
    b.set_page_cache_budget(one * 3 + one / 2);
    for (p, _) in &pages[1..] {
      b.load_page(*p).unwrap();
    }
    b.pin_page(Some(pages[0].0)).unwrap();
    assert_eq!(b.loaded_page_count(), 3);
    assert!(b.page_data(pages[1].0).is_none() && b.page_data(pages[3].0).is_some());
    assert_eq!(b.cached_page_bytes(), 3 * one);
    // pages moved out unchanged are not written again
    assert!(!b.needs_snapshot());
    assert_eq!(b.notebook(), a.notebook());
    // without a cache every page stays
    let mut c = full_replay(&a);
    c.set_page_cache_budget(0);
    c.pin_page(Some(pages[0].0)).unwrap();
    assert_eq!(c.loaded_page_count(), 20);
    assert!(!c.needs_snapshot());
  }

  #[test]
  fn page_lru_keeps_at_most_the_page_limit() {
    let mut a = replica(device(1));
    let walk = ink_pages(&mut a, 8);
    a.write_snapshot().unwrap();
    let mut b = restart(&a);
    // small pages fit the byte budget many times over: the page limit still holds
    b.set_page_cache_limit(3);
    for (p, _) in &walk {
      b.pin_page(Some(*p)).unwrap();
      assert!(b.loaded_page_count() <= 3, "{}", b.loaded_page_count());
    }
    let last = walk.len() - 1;
    assert!(b.page_data(walk[last].0).is_some(), "the pinned page stays");
    assert!(b.page_data(walk[last - 3].0).is_none(), "the least recently used goes");
    // a prefetched page counts too
    let (path, hash) = b.prefetch_spec(walk[0].0).unwrap();
    let bytes = b.cache().unwrap().files()[&path].clone();
    b.insert_prefetched_page(
      walk[0].0,
      Store::<MemoryStorage>::decode_cached_page(&bytes, hash).unwrap(),
    );
    assert_eq!(b.loaded_page_count(), 3);
    assert!(b.page_data(walk[0].0).is_some() && b.page_data(walk[last].0).is_some());
    // a limit of 0 keeps the pinned page
    b.set_page_cache_limit(0);
    b.pin_page(Some(walk[1].0)).unwrap();
    assert_eq!(b.loaded_page_count(), 1);
    assert_eq!(b.notebook(), a.notebook());
  }

  #[test]
  fn corrupt_page_cache_rebuilds_from_logs() {
    let mut a = replica(device(1));
    let pages = ink_pages(&mut a, 3);
    a.write_snapshot().unwrap();
    let page_file = cache_files(&a, &format!("pages/{}.", pages[1].0.0)).pop().unwrap();
    // a flipped byte: found when the page is read
    let mut cache = a.cache().unwrap().clone();
    let mut bytes = cache.files()[&page_file].clone();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0x40;
    cache.put(&page_file, bytes);
    let mut b = Store::open_with_cache(a.storage().clone(), cache, device(1)).unwrap();
    assert!(b.cache_warm() && b.warnings().is_empty());
    assert!(b.read_page(pages[1].0).is_err());
    b.load_page(pages[1].0).unwrap();
    assert!(!b.cache_warm());
    let w = b.warnings();
    assert!(w.len() == 1 && w[0].message.contains("rebuilt from the logs"), "{w:?}");
    assert_eq!(b.notebook(), a.notebook());
    assert!(b.page_data(pages[1].0).is_some());
    // the next snapshot is whole again
    assert!(b.needs_snapshot());
    b.write_snapshot().unwrap();
    let c = restart(&b);
    assert!(c.cache_warm() && c.warnings().is_empty(), "{:?}", c.warnings());
    assert_eq!(c.notebook(), a.notebook());
    // a missing page file: the snapshot is not used at all
    let mut cache = a.cache().unwrap().clone();
    cache.remove(&page_file).unwrap();
    let d = Store::open_with_cache(a.storage().clone(), cache, device(1)).unwrap();
    assert!(!d.cache_warm());
    let w = d.warnings();
    assert!(w.len() == 1 && w[0].message.contains("missing"), "{w:?}");
    assert_eq!(d.notebook(), a.notebook());
  }

  #[test]
  fn dirty_evicted_page_survives_before_write_snapshot() {
    let mut a = replica(device(1));
    let pages = ink_pages(&mut a, 3);
    a.write_snapshot().unwrap();
    let committed = cache_files(&a, &format!("pages/{}.", pages[1].0.0)).pop().unwrap();
    let committed_bytes = a.cache().unwrap().files()[&committed].clone();
    let mut b = restart(&a);
    b.set_page_cache_budget(0);
    b.pin_page(Some(pages[0].0)).unwrap();
    // an edit on a page that is not shown, then that page leaves memory
    b.apply(
      vec![Op::AddStrokes {
        block: pages[1].1,
        strokes: vec![stroke(100.0)],
        after: None,
        revive: false,
      }],
      2,
    )
    .unwrap();
    assert!(b.page_data(pages[1].0).is_some());
    b.pin_page(Some(pages[0].0)).unwrap();
    assert!(b.page_data(pages[1].0).is_none());
    assert_eq!(cache_files(&b, "/staged/").len(), 1);
    assert_eq!(
      b.cache().unwrap().files()[&committed],
      committed_bytes,
      "committed file untouched"
    );
    let full = full_replay(&b);
    assert_eq!(b.notebook(), full.notebook());
    assert_eq!(b.block(pages[1].1).unwrap(), full.block(pages[1].1).unwrap());
    assert!(b.needs_snapshot());
    // switching back in the live session brings the edit back from staged/
    b.pin_page(Some(pages[1].0)).unwrap();
    assert_eq!(b.loaded_block(pages[1].1), full.block(pages[1].1).unwrap().as_ref());
    b.pin_page(Some(pages[0].0)).unwrap();
    assert!(b.page_data(pages[1].0).is_none());
    // a crash before the next snapshot: the committed snapshot plus the log
    let crashed = Store::open_with_cache(b.storage().clone(), b.cache().unwrap().clone(), device(1)).unwrap();
    assert_eq!(crashed.notebook(), full.notebook());
    assert!(crashed.warnings().is_empty(), "{:?}", crashed.warnings());
    // the snapshot takes the staged page and drops what it replaced
    b.write_snapshot().unwrap();
    assert!(cache_files(&b, "/staged/").is_empty());
    assert_eq!(cache_files(&b, "/pages/").len(), 3);
    assert!(!b.cache().unwrap().files().contains_key(&committed));
    let c = restart(&b);
    assert!(c.cache_warm() && !c.needs_snapshot());
    assert_eq!(c.notebook(), full.notebook());
    assert_eq!(c.op_count(), full.op_count());
  }

  #[test]
  fn remote_block_op_on_unloaded_page_resolves_via_block_index() {
    let mut a = replica(device(1));
    let pages = ink_pages(&mut a, 4);
    let note = oxnote_core::Block::new(oxnote_core::Point::new(5.0, 5.0), text("before"));
    let note_id = note.id;
    a.apply(
      vec![Op::CreateBlock {
        page: pages[3].0,
        pos: "a1".into(),
        block: note,
      }],
      1,
    )
    .unwrap();
    let mut b = replica(device(2));
    sync(&a, &mut b);
    b.write_snapshot().unwrap();
    let mut b = restart(&b);
    assert_eq!(b.loaded_page_count(), 0);
    // strokes added on page 1, a block deleted on page 0, text typed on page 3, page 2 below
    let BlockContent::Text(mut typed) = a.block(note_id).unwrap().unwrap().block.content else {
      panic!("text")
    };
    let oxnote_core::TextItem::Paragraph(para) = &mut typed.items[0] else {
      panic!("paragraph")
    };
    para.runs[0].text.push_str(" and after");
    let typing = a.text_update(note_id, &typed).unwrap().unwrap();
    a.apply(
      vec![
        Op::AddStrokes {
          block: pages[1].1,
          strokes: vec![stroke(50.0)],
          after: None,
          revive: false,
        },
        Op::DeleteBlock { id: pages[0].1 },
        typing,
      ],
      2,
    )
    .unwrap();
    let (p, block) = pages[2];
    let BlockContent::Ink(ink) = a.block(block).unwrap().unwrap().block.content else {
      panic!("ink")
    };
    a.apply(
      vec![
        Op::RemoveStrokes {
          block,
          ids: vec![ink.strokes[0].id],
        },
        Op::UpdateBlock {
          id: block,
          position: Some(oxnote_core::Point::new(50.0, 60.0)),
          size: None,
          anchor: None,
          pos: None,
          content: None,
        },
      ],
      2,
    )
    .unwrap();
    sync(&a, &mut b);
    assert!(b.cache_warm(), "applied on top of the snapshot");
    assert_eq!(b.notebook(), a.notebook());
    assert_eq!(b.notebook(), full_replay(&b).notebook());
    assert_eq!(b.sync_status().conflicts, full_replay(&b).sync_status().conflicts);
    assert_eq!(b.loaded_page_count(), 4, "exactly the pages the ops touched");
    assert!(b.page_data(p).is_some());
    assert!(b.needs_snapshot());
    b.write_snapshot().unwrap();
    assert_eq!(restart(&b).notebook(), a.notebook());
  }

  #[test]
  fn single_device_non_monotonic_clock_falls_back_to_sorted_replay() {
    let mut a = replica(device(1));
    a.set_segment_limit(1);
    let s = SectionId::new();
    let p = PageId::new();
    let retitle = |title: &str| Op::UpdatePage {
      id: p,
      title: Some(title.into()),
      level: None,
      section: None,
      pos: None,
      modified_ms: None,
    };
    a.apply(vec![create_section(s, "a0", "s"), create_page(p, s, "a0", "first")], 1)
      .unwrap();
    a.apply(vec![retitle("second")], 2).unwrap();
    a.apply(vec![retitle("third")], 3).unwrap();
    let segs = segments(&a);
    assert!(segs.len() >= 3, "{segs:?}");
    // the same ops, but the device's files hold them in reverse order (the last title first)
    let mut folder = a.storage().clone();
    let contents: Vec<Vec<u8>> = segs.iter().map(|p| folder.files()[p].clone()).collect();
    for (path, data) in segs.iter().zip(contents.into_iter().rev()) {
      folder.put(path, data);
    }
    let reopened = Store::open(folder.clone(), device(2)).unwrap();
    assert_eq!(reopened.notebook(), a.notebook());
    assert_eq!(titles(&reopened), ["third"]);
    assert_eq!(reopened.op_count(), a.op_count());
    assert!(reopened.warnings().is_empty(), "{:?}", reopened.warnings());
  }
}

/// Several operations of any kind, also some whose stamps differ and that build on each other.
#[test]
fn a_step_is_one_line_with_one_number() {
  let mut a = replica(device(1));
  let (s, p) = (SectionId::new(), PageId::new());
  a.apply(vec![create_section(s, "a0", "s"), create_page(p, s, "a0", "p")], 1)
    .unwrap();
  let blocks = [Block::new(Point::ZERO, text("one")), ink_block(vec![stroke(0.0)])];
  let ids = [blocks[0].id, blocks[1].id];
  let create = blocks.map(|block| Op::CreateBlock {
    page: p,
    pos: "a0".into(),
    block,
  });
  step(&mut a, create.into(), 2).unwrap();
  assert_eq!((a.op_count(), a.blocks().unwrap().len()), (3, 2));
  let [first, second] = ids;
  let changes = vec![
    Op::DeleteBlock { id: first },
    Op::DeleteBlock { id: second },
    Op::RestoreBlock { id: first },
    Op::DeletePage { id: PageId::new() },
    Op::DeleteBlock { id: first },
    Op::RestoreBlock { id: first },
  ];
  step(&mut a, changes, 3).unwrap();
  assert_eq!(a.op_count(), 4);
  let log = String::from_utf8(a.storage().files()[&segments(&a)[0]].clone()).unwrap();
  let last = log.lines().last().unwrap();
  let turns: Vec<_> = last
    .match_indices(r#""turn":"#)
    .map(|(i, t)| &last[i + t.len()..][..1])
    .collect();
  assert_eq!(turns, ["1", "1", "2", "3", "4"]);
  let mut left = a.blocks().unwrap();
  assert_eq!((left.pop().unwrap().block.id, left.len()), (first, 0));
  // the text of the restored one is the one it had
  let typed = a.text_update(
    first,
    &match text("one two") {
      BlockContent::Text(t) => t,
      _ => unreachable!(),
    },
  );
  a.apply(vec![typed.unwrap().unwrap()], 4).unwrap();
  let reader = Store::open(a.storage().clone(), device(2)).unwrap();
  assert_eq!(reader.notebook(), a.notebook());
  assert_eq!((reader.op_count(), reader.warnings()), (5, vec![]));
}

/// An operation that this version does not know, or that JSON cannot hold, takes the whole step with it.
#[test]
fn a_step_with_a_bad_operation_counts_for_nothing() {
  let mut a = replica(device(1));
  let (s, p) = (SectionId::new(), PageId::new());
  a.apply(vec![create_section(s, "a0", "s"), create_page(p, s, "a0", "p")], 1)
    .unwrap();
  let before = a.notebook();
  let block = Block::new(Point::new(f32::NAN, 0.0), text("one"));
  let bad = Op::CreateBlock {
    page: p,
    pos: "a0".into(),
    block,
  };
  let log = a.storage().files().clone();
  let delete = Op::DeletePage { id: p };
  assert!(matches!(
    step(&mut a, vec![delete.clone(), bad], 2),
    Err(StoreError::InvalidOp(_))
  ));
  assert_eq!((a.notebook(), a.storage().files()), (before.clone(), &log));
  let delete = serde_json::to_string(&delete).unwrap();
  let mut storage = a.storage().clone();
  let line = format!(r#"{{"seq":1,"clock":9,"time":0,"op":{delete},"more":[{{"op":{{"type":"teleport"}}}}]}}"#);
  let path = format!("log/{}/00000000.jsonl", device(9));
  storage.put(&path, format!("{line}\n").into_bytes());
  let reader = Store::open(storage, device(2)).unwrap();
  assert_eq!((reader.warnings().len(), reader.op_count()), (1, 3));
  assert_eq!(reader.notebook(), before);
}

/// It is in two versions of a segment, once, whichever way the line was written.
#[test]
fn a_step_in_a_conflict_copy_is_there_once() {
  let mut a = replica(device(1));
  let s = SectionId::new();
  a.apply(vec![create_section(s, "a0", "s")], 1).unwrap();
  step(&mut a, pages(3, s), 2).unwrap();
  let path = segments(&a)[0].clone();
  let log = a.storage().files()[&path].clone();
  let start = log.iter().position(|b| *b == b'\n').unwrap() + 1;
  for end in start..=log.len() {
    let mut storage = a.storage().clone();
    let other = String::from_utf8(log[..end].to_vec()).unwrap();
    storage.put(
      &path.replace(".jsonl", " (1).jsonl"),
      other.replace(",\"more\"", ", \"more\"").into_bytes(),
    );
    let reader = Store::open(storage, device(2)).unwrap();
    assert_eq!((reader.op_count(), titles(&reader).len()), (2, 3), "cut at {end}");
    let status = reader.sync_status();
    assert!(status.devices.iter().all(|d| d.clashes.is_empty()));
  }
}

/// Told until the log is repaired, whatever this device opens it from: an unknown operation, one within a step, and a
/// text update that nobody can read.
#[test]
fn a_skipped_operation_is_told_at_every_start() {
  let mut a = replica(device(1));
  let (s, p) = (SectionId::new(), PageId::new());
  let block = Block::new(Point::ZERO, text("before"));
  let id = block.id;
  let create = Op::CreateBlock {
    page: p,
    pos: "a0".into(),
    block,
  };
  a.apply(
    vec![create_section(s, "a0", "s"), create_page(p, s, "a0", "p"), create],
    0,
  )
  .unwrap();
  let BlockContent::Text(after) = text("before and after") else {
    unreachable!()
  };
  let typed = a.text_update(id, &after).unwrap().unwrap();
  let moved = Op::UpdateBlock {
    id,
    position: Some(Point::new(30.0, 40.0)),
    size: None,
    anchor: None,
    pos: None,
    content: None,
  };
  let path = segments(&a)[0].clone();
  let before = a.notebook();
  let alone = {
    let mut a = restart(&a);
    a.apply(vec![typed.clone()], 1).unwrap();
    a.storage().clone()
  };
  step(&mut a, vec![moved, typed], 1).unwrap();
  let update = r#""update":""#;
  let bad = [
    (&alone, "text_update", "unknown_update"),
    (a.storage(), "text_update", "unknown_update"),
    (&alone, update, r#""update":"_w","was":""#),
    (a.storage(), update, r#""update":"_w","was":""#),
    (a.storage(), update, r#""update":"AQ","was":""#),
  ];
  for (whole, good, bad) in bad {
    let good_log = whole.files()[&path].clone();
    let log = String::from_utf8(good_log.clone()).unwrap().replace(good, bad);
    let mut storage = whole.clone();
    storage.put(&path, log.into_bytes());
    // another device, and the one whose log it is
    for reader in [device(2), device(1)] {
      let mut b = Store::open_with_cache(storage.clone(), MemoryStorage::new(), reader).unwrap();
      for start in 0..3 {
        let what = format!("{bad}, {reader}, start {start}");
        assert!(b.notebook() == before, "{what}: some of it counts");
        let warnings = b.warnings();
        assert_eq!(warnings.len(), 1, "{what}: {warnings:?}");
        assert!(
          warnings[0].path == path && warnings[0].message.starts_with("line 4: operation skipped: "),
          "{what}: {warnings:?}"
        );
        let status = b.sync_status();
        assert_eq!(status.problems(), 1, "{what}: {:?}", status.lines());
        let told = status
          .lines()
          .into_iter()
          .filter(|l| l.level == oxnote_store::Level::Problem);
        let told: Vec<_> = told.map(|l| l.text).collect();
        assert_eq!(
          told,
          ["device 00000000: 1 operation skipped that this version cannot read"]
        );
        assert!(b.writable(), "{what}");
        b.write_snapshot().unwrap();
        b = restart(&b);
        assert!(b.cache_warm(), "{what}");
      }
      // repaired
      b.storage_mut().put(&path, good_log.clone());
      b.refresh().unwrap();
      assert!(b.notebook() != before);
      assert_eq!((b.warnings(), b.sync_status().problems()), (vec![], 0));
    }
  }
}

/// A log of a build to come: the first lines are named, all are counted.
#[test]
fn many_skipped_operations_are_counted() {
  let mut storage = replica(device(1)).into_storage();
  let path = format!("log/{}/00000000.jsonl", device(9));
  let line = |n: u64| format!("{{\"seq\":{n},\"clock\":{n},\"time\":0,\"op\":{{\"type\":\"teleport\"}}}}\n");
  storage.put(&path, (1..=500).map(line).collect::<String>().into_bytes());
  let mut b = Store::open_with_cache(storage, MemoryStorage::new(), device(2)).unwrap();
  b.write_snapshot().unwrap();
  let mut b = restart(&b);
  b.storage_mut().append(&path, line(501).as_bytes()).unwrap();
  b.refresh().unwrap();
  let warnings = b.warnings();
  assert_eq!(warnings.len(), 21, "{warnings:?}");
  assert_eq!(warnings[20].message, "481 more operations skipped");
  let status = b.sync_status();
  assert_eq!(status.problems(), 1);
  let text = "device 00000000: 501 operations skipped that this version cannot read";
  assert!(status.lines().iter().any(|l| l.text == text), "{:?}", status.lines());
}
