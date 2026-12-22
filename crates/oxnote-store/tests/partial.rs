//! Folders where some files cannot be read yet: unreadable files and cloud placeholders.

mod common;

use common::*;
use oxnote_core::{Asset, AssetId, ContentHash, Notebook, SectionId};
use oxnote_store::{
  AssetProblem, Level, MemoryStorage, Op, Storage, Store, StoreError, SyncStatus, Warning, asset_path, parse_segment,
};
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
    ..Flaky::default()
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
fn placeholder_for_middle_segment_is_reported_and_heals() {
  let mut a = replica(device(1));
  let mut b = replica(device(2));
  a.apply(vec![create_section(SectionId::new(), "a0", "a")], 1).unwrap();
  b.set_segment_limit(1);
  for i in 0..3 {
    b.apply(
      vec![create_section(SectionId::new(), &format!("b{i}"), &format!("b{i}"))],
      1,
    )
    .unwrap();
  }
  let mut folder = a.storage().clone();
  copy_files(b.storage(), &mut folder);
  let middle = seg(device(2), 1);
  let bytes = folder.files()[&middle].clone();
  folder.remove(&middle).unwrap();
  let stub = format!("log/{}/.00000001.jsonl.icloud", device(2));
  folder.put(&stub, b"bplist00".to_vec());

  let mut store = Store::open(flaky(folder, &[&stub]), device(3)).unwrap();
  assert_eq!(section_names(&store.notebook()), ["a", "b0", "b2"]);
  let w = store.warnings();
  let at_middle = for_path(&w, &middle);
  assert_eq!(at_middle.len(), 1, "{w:?}");
  assert_eq!(at_middle[0].message, "not downloaded yet (cloud placeholder)");
  let status = store.sync_status();
  assert!(
    problem_texts(&status).contains(&format!("{middle}: not downloaded yet")),
    "{:?}",
    problem_texts(&status)
  );

  store.storage_mut().inner.put(&middle, bytes);
  store.storage_mut().inner.remove(&stub).unwrap();
  store.refresh().unwrap();
  assert_eq!(section_names(&store.notebook()), ["a", "b0", "b1", "b2"]);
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

#[test]
fn own_segment_unreadable_with_snapshot_resumes_at_next_seq() {
  let mut a = replica(device(1));
  a.apply(vec![create_section(SectionId::new(), "a0", "a")], 1).unwrap();
  a.apply(vec![create_section(SectionId::new(), "a1", "b")], 2).unwrap();
  assert!(a.write_snapshot().unwrap());
  let folder = a.storage().clone();
  let own = seg(device(1), 0);
  // the desktop's path: the snapshot cache covers the unreadable segment, so the notebook still shows
  let mut store =
    Store::open_with_cache(flaky(folder.clone(), &[&own]), a.cache().unwrap().clone(), device(1)).unwrap();
  assert_eq!(section_names(&store.notebook()), ["a", "b"]);
  assert_eq!(for_path(&store.warnings(), &own).len(), 1);
  assert_refuses(&mut store, &folder);

  store.storage_mut().fail.clear();
  store.refresh().unwrap();
  assert!(store.writable());
  store
    .apply(vec![create_section(SectionId::new(), "a2", "c")], 3)
    .unwrap();
  let seqs: Vec<u64> = parse_segment(&store.storage().inner.files()[&own], 1)
    .ops
    .iter()
    .map(|e| e.seq)
    .collect();
  assert_eq!(seqs, [1, 2, 3]);
  let fresh = Store::open(store.storage().inner.clone(), device(1)).unwrap();
  assert_eq!(fresh.op_count(), 3);
  assert_eq!(section_names(&fresh.notebook()), ["a", "b", "c"]);
  assert!(fresh.warnings().is_empty(), "{:?}", fresh.warnings());
  assert_eq!(fresh.notebook(), store.notebook());
}

fn texts(status: &SyncStatus) -> Vec<String> {
  status.lines().into_iter().map(|l| l.text).collect()
}

fn problem_texts(status: &SyncStatus) -> Vec<String> {
  let lines = status.lines().into_iter().filter(|l| l.level == Level::Problem);
  lines.map(|l| l.text).collect()
}

const A: Uuid = Uuid::from_u128(0xa1a1a1a1_0000_4000_8000_000000000001);
const B: Uuid = Uuid::from_u128(0xb2b2b2b2_0000_4000_8000_000000000002);

#[test]
fn status_of_a_clean_two_device_folder() {
  let mut a = replica(A);
  let mut b = replica(B);
  a.apply(vec![create_section(SectionId::new(), "a0", "a")], 10).unwrap();
  a.apply(vec![create_section(SectionId::new(), "a1", "a2")], 11).unwrap();
  b.apply(vec![create_section(SectionId::new(), "b0", "b")], 20).unwrap();
  sync(&b, &mut a);
  sync(&a, &mut b);
  let status = a.sync_status();
  assert_eq!(status.problems(), 0);
  assert_eq!(status.summary(), "in sync (2 devices)");
  assert_eq!(
    texts(&status),
    ["this device: 2 ops, last seq 2", "device b2b2b2b2: 1 ops, last seq 1"]
  );
  assert!(status.lines().iter().all(|l| l.level == Level::Ok));
  assert_eq!(status.devices[0].device, A);
  assert!(status.devices[0].this_device);
  assert_eq!(
    (status.devices[0].last_clock, status.devices[0].last_time_ms),
    (Some(2), Some(11))
  );
  assert_eq!(
    (status.devices[1].last_seq, status.devices[1].last_time_ms),
    (Some(1), Some(20))
  );
  // the same numbers on the other device, and from a snapshot after a restart
  assert_eq!(b.sync_status().devices.len(), 2);
  b.write_snapshot().unwrap();
  assert_eq!(restart(&b).sync_status(), b.sync_status());
  assert_eq!(b.sync_status().devices[1].last_time_ms, Some(11));
}

#[test]
fn status_lists_missing_incomplete_and_placeholder_assets() {
  let mut a = replica(A);
  let mut ops = Vec::new();
  let mut paths = Vec::new();
  for data in [&b"first asset"[..], b"second asset", b"third asset"] {
    let hash = a.put_asset(data).unwrap();
    paths.push(asset_path(&hash));
    ops.push(Op::AddAsset {
      asset: Asset {
        id: AssetId::for_hash(&hash),
        hash,
        size: data.len() as u64,
        media_type: "application/octet-stream".into(),
        file_name: None,
      },
    });
  }
  a.apply(ops, 1).unwrap();
  assert_eq!(a.sync_status().problems(), 0);

  let mut folder = a.storage().clone();
  folder.remove(&paths[0]).unwrap();
  let short = folder.files()[&paths[1]][..11].to_vec();
  folder.put(&paths[1], short);
  folder.remove(&paths[2]).unwrap();
  let (dir, name) = paths[2].rsplit_once('/').unwrap();
  folder.put(&format!("{dir}/.{name}.icloud"), b"bplist00".to_vec());

  let status = Store::open(folder, A).unwrap().sync_status();
  assert_eq!(status.problems(), 3);
  assert_eq!(status.summary(), "3 sync problems");
  let mut want = vec![
    format!("asset {}: missing", paths[0]),
    format!("asset {}: incomplete (11 of 12 bytes)", paths[1]),
    format!("asset {}: not downloaded yet", paths[2]),
  ];
  want.sort_by_key(|t| t.split(':').next().unwrap().to_string());
  assert_eq!(problem_texts(&status), want);
  let problem = |p: &str| {
    status
      .missing_assets
      .iter()
      .find(|m| m.path == p)
      .unwrap()
      .problem
      .clone()
  };
  assert_eq!(problem(&paths[0]), AssetProblem::Absent);
  assert_eq!(problem(&paths[1]), AssetProblem::Incomplete { have: 11, want: 12 });
  assert_eq!(problem(&paths[2]), AssetProblem::Placeholder);
}

#[test]
fn status_reports_an_unreadable_asset() {
  let mut a = replica(A);
  let hash = a.put_asset(b"bytes").unwrap();
  a.apply(
    vec![Op::AddAsset {
      asset: Asset {
        id: AssetId::for_hash(&hash),
        hash,
        size: 5,
        media_type: "image/png".into(),
        file_name: None,
      },
    }],
    1,
  )
  .unwrap();
  let path = asset_path(&hash);
  let status = Store::open(flaky(a.storage().clone(), &[&path]), A)
    .unwrap()
    .sync_status();
  assert_eq!(
    problem_texts(&status),
    [format!("asset {path}: cannot be read: unavailable offline")]
  );
}

#[test]
fn status_counts_gaps_torn_and_unreadable() {
  let mut a = replica(A);
  let mut b = replica(B);
  let c_id = Uuid::from_u128(0xc3c3c3c3_0000_4000_8000_000000000003);
  let mut c = replica(c_id);
  a.apply(vec![create_section(SectionId::new(), "a0", "a")], 1).unwrap();
  b.set_segment_limit(1);
  for i in 0..3 {
    b.apply(vec![create_section(SectionId::new(), &format!("b{i}"), "b")], 1)
      .unwrap();
  }
  c.apply(vec![create_section(SectionId::new(), "c0", "c")], 1).unwrap();
  let mut folder = a.storage().clone();
  copy_files(b.storage(), &mut folder);
  copy_files(c.storage(), &mut folder);
  folder.remove(&seg(B, 1)).unwrap();
  folder.append(&seg(A, 0), br#"{"seq":2,"clo"#).unwrap();

  let status = Store::open(flaky(folder, &[&seg(c_id, 0)]), device(9))
    .unwrap()
    .sync_status();
  assert_eq!(status.summary(), "3 sync problems");
  assert_eq!(
    problem_texts(&status),
    [
      "device b2b2b2b2: operations 2 to 2 missing".to_string(),
      format!("{}: last line incomplete, still syncing", seg(A, 0)),
      format!("{}: cannot be read: unavailable offline", seg(c_id, 0)),
    ]
  );
  assert_eq!(texts(&status)[0], "this device: no ops");
  assert_eq!(
    status.devices.len(),
    3,
    "device c has no ops read and no segment status"
  );
  assert!(status.writable);
}

#[test]
fn status_summary_of_one_problem_is_singular() {
  let mut folder = two_devices();
  folder.append(&seg(device(2), 0), b"{").unwrap();
  let status = Store::open(folder, device(1)).unwrap().sync_status();
  assert_eq!(status.problems(), 1);
  assert_eq!(status.summary(), "1 sync problem");
}

#[test]
fn status_reports_placeholders_and_broken_segments() {
  let mut folder = two_devices();
  folder.put(
    &format!("log/{}/.00000001.jsonl.icloud", device(2)),
    b"bplist00".to_vec(),
  );
  let path = seg(device(1), 0);
  let mut data = b"not json\n".to_vec();
  data.extend_from_slice(&folder.files()[&path]);
  folder.put(&path, data);
  let status = Store::open(folder, device(3)).unwrap().sync_status();
  assert_eq!(
    problem_texts(&status),
    [
      format!("{}: not downloaded yet", seg(device(2), 1)),
      format!("{path}: unreadable from line 1"),
    ]
  );
  assert_eq!(status.summary(), "2 sync problems");
}

#[test]
fn status_says_when_edits_are_paused() {
  let own = seg(device(1), 0);
  let (store, _) = own_log_with(&[&own]);
  let status = store.sync_status();
  assert!(!status.writable);
  assert_eq!(status.problems(), 2);
  assert_eq!(
    problem_texts(&status),
    [
      "edits paused: this device's log cannot be read".to_string(),
      format!("{own}: cannot be read: unavailable offline"),
    ]
  );
}

#[test]
fn status_serializes_to_json() {
  let mut folder = two_devices();
  folder.append(&seg(device(1), 0), b"{").unwrap();
  let status = Store::open(folder, device(1)).unwrap().sync_status();
  let json = serde_json::to_value(&status).unwrap();
  for key in ["devices", "missing_assets", "unreadable", "conflicts"] {
    assert!(json.get(key).is_some(), "{key} in {json}");
  }
  assert_eq!(json["devices"][0]["this_device"], true);
  assert_eq!(json["devices"][0]["torn"][0], seg(device(1), 0));
  assert_eq!(json["conflict_count"], 0);
}
