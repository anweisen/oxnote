//! Conflict copies a sync client leaves beside a segment or a device folder, and two installations writing as one
//! device.

mod common;

use common::*;
use oxnote_core::{PageId, SectionId};
use oxnote_store::{MemoryStorage, Op, Store, SyncStatus};
use uuid::Uuid;

const S: SectionId = SectionId(Uuid::from_u128(10));

/// What sync clients put between the name and the extension: OneDrive, a numbered copy, Syncthing, Nextcloud, Dropbox.
const STYLES: [&str; 6] = [
  "-LAPTOP",
  " (1)",
  ".sync-conflict-20261222-101010-ABCDEFG",
  " (conflicted copy 2026-12-22 101010)",
  " (Ann's conflicted copy 2026-12-22)",
  "_conflict-20261222-101010",
];

fn seg(n: u32) -> String {
  format!("log/{}/{n:08}.jsonl", device(1))
}

fn copy(n: u32, style: &str) -> String {
  format!("log/{}/{n:08}{style}.jsonl", device(1))
}

fn page_line(seq: u64, clock: u64, page: u128, title: &str) -> String {
  let page = Uuid::from_u128(page);
  format!(
    r#"{{"seq":{seq},"clock":{clock},"time":0,"op":{{"type":"create_page","id":"{page}","section":"{}","pos":"a0","title":"{title}","level":0}}}}"#,
    S.0
  )
}

fn title_line(seq: u64, clock: u64, page: u128, title: &str) -> String {
  let page = Uuid::from_u128(page);
  format!(r#"{{"seq":{seq},"clock":{clock},"time":0,"op":{{"type":"update_page","id":"{page}","title":"{title}"}}}}"#)
}

/// Section (seq 1) and page 11 (seq 2).
fn base() -> Vec<String> {
  let section = format!(
    r#"{{"seq":1,"clock":1,"time":0,"op":{{"type":"create_section","id":"{}","pos":"a0","name":"S"}}}}"#,
    S.0
  );
  vec![section, page_line(2, 2, 11, "base")]
}

fn base_and(more: &[String]) -> Vec<String> {
  base().into_iter().chain(more.iter().cloned()).collect()
}

fn bytes(lines: &[String]) -> Vec<u8> {
  lines.iter().map(|l| format!("{l}\n")).collect::<String>().into_bytes()
}

fn folder(files: &[(String, Vec<String>)]) -> MemoryStorage {
  let mut storage = replica(device(9)).into_storage();
  for (path, lines) in files {
    storage.put(path, bytes(lines));
  }
  storage
}

fn open(storage: &MemoryStorage) -> Store<MemoryStorage> {
  Store::open_with_cache(storage.clone(), MemoryStorage::new(), device(9)).unwrap()
}

fn titles(store: &Store<MemoryStorage>) -> Vec<String> {
  let mut out: Vec<String> = store.notebook().pages().map(|p| p.title.clone()).collect();
  out.sort();
  out
}

fn problems(status: &SyncStatus) -> Vec<String> {
  let lines = status.lines().into_iter();
  lines
    .filter(|l| l.level == oxnote_store::Level::Problem)
    .map(|l| l.text)
    .collect()
}

/// `store` holds what a fresh reader of its folder gets.
fn assert_like_a_full_replay(store: &Store<MemoryStorage>, what: &str) {
  let fresh = Store::open(store.storage().clone(), store.device()).unwrap();
  assert!(
    store.notebook() == fresh.notebook(),
    "{what}: differs from a full replay"
  );
  assert_eq!(store.op_count(), fresh.op_count(), "{what}");
  let status = |s: &Store<MemoryStorage>| (s.sync_status().devices, problems(&s.sync_status()));
  assert_eq!(status(store), status(&fresh), "{what}");
}

#[test]
fn ops_only_in_a_copy_of_a_segment_appear_once() {
  let full = base_and(&[page_line(3, 3, 12, "only in the copy")]);
  for style in STYLES {
    let storage = folder(&[(seg(0), base()), (copy(0, style), full.clone())]);
    let mut store = open(&storage);
    assert_eq!(titles(&store), ["base", "only in the copy"], "{style}");
    assert_eq!(store.op_count(), 3, "{style}");
    assert_eq!(problems(&store.sync_status()), [""; 0], "{style}");
    assert!(store.warnings().is_empty(), "{style}: {:?}", store.warnings());
    // the copy's offset is in the snapshot too
    store.write_snapshot().unwrap();
    let warm = restart(&store);
    assert!(warm.cache_warm(), "{style}: {:?}", warm.warnings());
    assert_like_a_full_replay(&warm, style);

    // and arriving while the notebook is open
    let mut running = open(&folder(&[(seg(0), base())]));
    running.storage_mut().put(&copy(0, style), bytes(&full));
    assert!(running.refresh().unwrap() > 0, "{style}");
    assert_eq!(titles(&running), ["base", "only in the copy"], "{style}");
    assert_like_a_full_replay(&running, style);
    assert_eq!(running.refresh().unwrap(), 0, "{style}: read again");
  }
}

#[test]
fn copies_of_a_device_folder_belong_to_the_device() {
  let full = base_and(&[page_line(3, 3, 12, "only in the copy")]);
  for style in STYLES {
    let dir = format!("log/{}{style}", device(1));
    let storage = folder(&[
      (seg(0), base()),
      (format!("{dir}/00000000.jsonl"), full.clone()),
      (
        format!("{dir}/00000001.jsonl"),
        vec![page_line(4, 4, 13, "next segment")],
      ),
    ]);
    let store = open(&storage);
    assert_eq!(titles(&store), ["base", "next segment", "only in the copy"], "{style}");
    let status = store.sync_status();
    assert_eq!(status.summary(), "in sync (2 devices)", "{style}");
    assert_eq!(status.devices[1].ops, 4, "{style}");
  }
}

#[test]
fn other_names_are_not_segments() {
  let line = vec![page_line(3, 3, 12, "no")];
  let dir = format!("log/{}", device(1));
  let mut files = vec![(seg(0), base())];
  for name in [
    ".00000001 (1).jsonl",
    "00000001.jsonl.tmp",
    "0000001.jsonl",
    "copy of 00000001.jsonl",
    "~syncthing~00000001.jsonl.tmp",
  ] {
    files.push((format!("{dir}/{name}"), line.clone()));
  }
  files.push((format!("log/.{} (1)/00000001.jsonl", device(1)), line.clone()));
  files.push((format!("log/copy of {}/00000001.jsonl", device(1)), line));
  let store = open(&folder(&files));
  assert_eq!(titles(&store), ["base"]);
  assert!(store.warnings().is_empty(), "{:?}", store.warnings());
}

#[test]
fn a_file_beside_the_device_folders_is_no_problem() {
  let dir = std::env::temp_dir().join(format!("oxnote-copies-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  for (path, data) in folder(&[(seg(0), base())]).files() {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, data).unwrap();
  }
  std::fs::write(dir.join(format!("log/{}.zip", device(1))), b"PK").unwrap();
  let store = Store::open(oxnote_store::FsStorage::new(&dir), device(9)).unwrap();
  assert!(store.warnings().is_empty(), "{:?}", store.warnings());
  std::fs::remove_dir_all(&dir).unwrap();
}

/// Two versions of what device 1 wrote after the base, with equal (device, seq).
fn clashes() -> Vec<(&'static str, Vec<String>, Vec<String>)> {
  vec![
    (
      "same clock",
      vec![page_line(3, 3, 12, "one"), title_line(4, 4, 11, "one")],
      vec![page_line(3, 3, 13, "two"), title_line(4, 4, 11, "two")],
    ),
    (
      "other clocks",
      vec![page_line(3, 3, 12, "one"), title_line(4, 4, 11, "one")],
      vec![page_line(3, 7, 13, "two"), title_line(4, 8, 11, "two")],
    ),
    (
      "an op this version cannot read",
      vec![page_line(3, 3, 12, "one"), page_line(4, 4, 14, "one more")],
      vec![
        page_line(3, 3, 13, "two"),
        r#"{"seq":4,"clock":4,"time":0,"op":{"type":"teleport"}}"#.into(),
      ],
    ),
  ]
}

#[test]
fn clashing_ops_both_apply_in_one_order() {
  for (what, one, two) in clashes() {
    let (one, two) = (base_and(&one), base_and(&two));
    let plain_one = folder(&[(seg(0), one.clone()), (copy(0, " (1)"), two.clone())]);
    let plain_two = folder(&[(seg(0), two.clone()), (copy(0, " (1)"), one.clone())]);
    let next_segment = folder(&[(seg(0), one.clone()), (seg(1), two.clone())]);
    let expected = open(&plain_one);
    let shown = titles(&expected);
    assert!(
      shown.iter().any(|t| t == "one") && shown.iter().any(|t| t == "two"),
      "{what}: {shown:?}"
    );
    let lines = problems(&expected.sync_status());
    let (n, summary) = match what {
      "an op this version cannot read" => (2, "2 sync problems"),
      _ => (1, "1 sync problem"),
    };
    assert_eq!(lines.len(), n, "{what}: {lines:?}");
    assert!(lines[0].starts_with("device 00000000: "), "{what}: {lines:?}");
    assert!(lines[0].contains("2 operations"), "{what}: {lines:?}");
    assert_eq!(expected.sync_status().summary(), summary, "{what}");
    assert!(
      expected
        .warnings()
        .iter()
        .any(|w| w.path == format!("log/{}", device(1))),
      "{what}: {:?}",
      expected.warnings()
    );

    let check = |store: &Store<MemoryStorage>, how: &str| {
      assert!(store.notebook() == expected.notebook(), "{what}, {how}: other state");
      let (a, b) = (store.sync_status(), expected.sync_status());
      assert_eq!((a.devices, a.conflicts), (b.devices, b.conflicts), "{what}, {how}");
      assert_eq!(problems(&store.sync_status()), lines, "{what}, {how}");
    };
    check(&open(&plain_two), "files swapped");
    check(&open(&next_segment), "in two segments");
    for (first, second) in [(&one, &two), (&two, &one)] {
      let mut store = open(&folder(&[(seg(0), first.clone())]));
      store.write_snapshot().unwrap();
      let mut late = restart(&store);
      late.storage_mut().put(&copy(0, "-LAPTOP"), bytes(second));
      check(&restart(&late), "copy found when opening from a snapshot");
      late.refresh().unwrap();
      check(&late, "copy found on refresh");
      // the clash is remembered by the snapshot
      late.write_snapshot().unwrap();
      let warm = restart(&late);
      assert!(warm.cache_warm());
      check(&warm, "from a snapshot with both");
    }
  }
}

#[test]
fn an_op_written_differently_but_equal_counts_once() {
  let line = page_line(3, 3, 12, "three");
  let spaced = line.replace(":", ": ").replace(",", ", ");
  let page = Uuid::from_u128(12);
  let reordered = format!(
    r#"{{"op":{{"title":"three","level":0,"pos":"a0","section":"{}","id":"{page}","type":"create_page"}},"time":0,"clock":3,"seq":3}}"#,
    S.0
  );
  let unknown = r#"{"seq":4,"clock":4,"time":0,"op":{"type":"teleport","to":1}}"#;
  let unknown_spaced = r#"{"clock":4, "seq":4, "time":0, "op":{"to":1, "type":"teleport"}}"#;
  let storage = folder(&[
    (seg(0), base_and(&[line, unknown.into()])),
    (copy(0, " (1)"), base_and(&[spaced, unknown_spaced.into()])),
    (copy(0, " (2)"), base_and(&[reordered])),
  ]);
  let store = open(&storage);
  assert_eq!(store.op_count(), 4);
  assert_eq!(
    problems(&store.sync_status()),
    ["device 00000000: 1 operation skipped that this version cannot read"]
  );
}

#[test]
fn a_shorter_copy_is_no_problem() {
  let full = bytes(&base_and(&[page_line(3, 3, 12, "three")]));
  for cut in [0, 40, full.len() - 60, full.len() - 1] {
    let mut storage = folder(&[]);
    storage.put(&seg(0), full.clone());
    storage.put(&copy(0, " (1)"), full[..cut].to_vec());
    let mut store = open(&storage);
    store.refresh().unwrap();
    assert_eq!(store.op_count(), 3, "cut {cut}");
    assert_eq!(problems(&store.sync_status()), [""; 0], "cut {cut}");
    assert!(store.warnings().is_empty(), "cut {cut}: {:?}", store.warnings());
  }
  // the end of a copy that is not in the segment is still on its way
  let mut storage = folder(&[(seg(0), base())]);
  storage.put(&copy(0, " (1)"), full[..full.len() - 60].to_vec());
  let mut store = open(&storage);
  let torn = format!("{}: last line incomplete, still syncing", copy(0, " (1)"));
  assert_eq!(problems(&store.sync_status()), [torn]);
  store.storage_mut().put(&copy(0, " (1)"), full);
  store.refresh().unwrap();
  assert_eq!(problems(&store.sync_status()), [""; 0]);
  assert_eq!(titles(&store), ["base", "three"]);
}

#[test]
fn a_copy_cut_short_of_another_copy_is_no_problem() {
  let full = bytes(&base_and(&[page_line(3, 3, 12, "three")]));
  let cut = full[..full.len() - 60].to_vec();
  let (whole, short, shorter) = (copy(0, " (1)"), copy(0, " (2)"), copy(0, " (3)"));
  let start = folder(&[(seg(0), base())]);
  for order in [[0, 1], [1, 0]] {
    let mut store = open(&start);
    for i in order {
      let (path, data) = [(&whole, &full), (&short, &cut)][i];
      store.storage_mut().put(path, data.clone());
      store.refresh().unwrap();
      assert_like_a_full_replay(&store, path);
    }
    assert_eq!(problems(&store.sync_status()), [""; 0], "{order:?}");
    store.write_snapshot().unwrap();
    assert_like_a_full_replay(&restart(&store), "from a snapshot");
  }
  // two cut copies do not vouch for each other
  let mut store = open(&start);
  store.storage_mut().put(&short, cut.clone());
  store.storage_mut().put(&shorter, cut[..cut.len() - 10].to_vec());
  store.refresh().unwrap();
  assert_eq!(problems(&store.sync_status()).len(), 2);
}

#[test]
fn a_file_with_the_highest_number_does_not_move_the_own_log() {
  let mut storage = folder(&[(seg(0), base())]);
  storage.put(
    &format!("log/{}/99999999-export.jsonl", device(1)),
    b"{}\n{}\n".to_vec(),
  );
  for i in 0..3 {
    let mut store = Store::open(storage, device(1)).unwrap();
    own_edit(&mut store, "mine");
    assert_eq!(store.op_count(), 3 + i);
    storage = store.into_storage();
  }
  let logs = storage.files().keys().filter(|p| p.starts_with("log/")).count();
  assert_eq!(logs, 2, "{:?}", storage.files().keys());
}

#[test]
fn a_copy_that_goes_away_leaves_what_the_files_hold() {
  let full = base_and(&[page_line(3, 3, 12, "three")]);
  let mut store = open(&folder(&[(seg(0), base()), (copy(0, " (1)"), full.clone())]));
  store.write_snapshot().unwrap();
  // merged into the segment by hand or by the client
  let mut merged = restart(&store);
  merged.storage_mut().put(&seg(0), bytes(&full));
  merged.storage_mut().delete(&copy(0, " (1)"));
  assert_like_a_full_replay(&restart(&merged), "merged, opened");
  merged.refresh().unwrap();
  assert_eq!(titles(&merged), ["base", "three"]);
  assert_like_a_full_replay(&merged, "merged, running");
  // or thrown away
  let mut dropped = restart(&store);
  dropped.storage_mut().delete(&copy(0, " (1)"));
  assert_like_a_full_replay(&restart(&dropped), "dropped, opened");
  assert!(dropped.refresh().unwrap() > 0, "the caller has to show the change");
  assert_like_a_full_replay(&dropped, "dropped, running");
  assert_eq!(dropped.refresh().unwrap(), 0);

  // a whole folder that is away (a network share) or a copy the cloud took back empties nothing
  let mut away = restart(&store);
  away.storage_mut().delete(&copy(0, " (1)"));
  away.storage_mut().delete(&seg(0));
  away.refresh().unwrap();
  assert_eq!(titles(&away), ["base", "three"]);
  let mut evicted = restart(&store);
  evicted.storage_mut().delete(&copy(0, " (1)"));
  let stub = format!("log/{}/.00000000 (1).jsonl.icloud", device(1));
  evicted.storage_mut().put(&stub, b"bplist00".to_vec());
  evicted.refresh().unwrap();
  assert_eq!(titles(&evicted), ["base", "three"]);
  assert_eq!(
    problems(&evicted.sync_status()),
    [format!("{}: not downloaded yet", copy(0, " (1)"))]
  );
}

fn own_edit(store: &mut Store<MemoryStorage>, title: &str) {
  store
    .apply(vec![create_page(PageId::new(), S, "b0", title)], 5)
    .unwrap();
}

#[test]
fn a_copy_of_the_own_log_is_read_and_never_written() {
  let full = base_and(&[page_line(3, 3, 12, "three")]);
  let folder_copy = format!("log/{}-LAPTOP/00000004.jsonl", device(1));
  for path in [copy(0, " (1)"), copy(2, "-LAPTOP"), folder_copy] {
    let before = folder(&[(seg(0), base()), (path.clone(), full.clone())]);
    // found when opening, and while running
    let opened = Store::open_with_cache(before.clone(), MemoryStorage::new(), device(1)).unwrap();
    let plain = folder(&[(seg(0), base())]);
    let mut running = Store::open_with_cache(plain, MemoryStorage::new(), device(1)).unwrap();
    running.storage_mut().put(&path, bytes(&full));
    running.refresh().unwrap();
    // with nothing but new operations in it, no operation is read twice
    let plain = folder(&[(seg(0), base())]);
    let mut only_new = Store::open_with_cache(plain, MemoryStorage::new(), device(1)).unwrap();
    only_new
      .storage_mut()
      .put(&path, bytes(&[page_line(3, 3, 12, "three")]));
    only_new.refresh().unwrap();
    for mut store in [opened, running, only_new] {
      let copied = store.storage().files()[&path].clone();
      own_edit(&mut store, "four");
      assert_eq!(store.storage().files()[&path], copied, "{path} was written");
      let mine = store.sync_status().devices[0].clone();
      assert_eq!((mine.ops, mine.last_seq), (4, Some(4)), "{path}");
      assert_eq!(titles(&store), ["base", "four", "three"], "{path}");
      assert_like_a_full_replay(&store, &path);
      assert_eq!(problems(&store.sync_status()), [""; 0], "{path}");
    }
  }
}

#[test]
fn edits_pause_while_a_copy_of_the_own_log_is_unreadable() {
  let folder_copy = format!("log/{} (1)", device(1));
  for path in [
    copy(0, " (1)"),
    folder_copy.clone(),
    format!("{folder_copy}/00000000.jsonl"),
  ] {
    let file = match path.ends_with(".jsonl") {
      true => path.clone(),
      false => format!("{path}/00000000.jsonl"),
    };
    let inner = folder(&[(seg(0), base()), (file, base_and(&[page_line(3, 3, 12, "three")]))]);
    let fail = [path.clone()].into();
    let flaky = Flaky {
      inner,
      fail,
      ..Flaky::default()
    };
    let mut store = Store::open(flaky, device(1)).unwrap();
    assert!(!store.writable(), "{path}");
    store.storage_mut().fail.clear();
    store.refresh().unwrap();
    assert!(store.writable(), "{path}");
    store
      .apply(vec![create_page(PageId::new(), S, "b0", "four")], 5)
      .unwrap();
    assert_eq!(store.sync_status().devices[0].last_seq, Some(4), "{path}");
  }
}

/// Installations sharing one device id write on; their versions of the log arrive as copies in any order, some cut
/// short, between restarts. Every reader ends with what a fresh one gets.
#[test]
fn shared_device_ids_converge_in_any_order() {
  let mut state = 7u64;
  let mut below = |n: usize| {
    state = state
      .wrapping_mul(6_364_136_223_846_793_005)
      .wrapping_add(1_442_695_040_888_963_407);
    (state >> 33) as usize % n
  };
  for round in 0..60 {
    let mut origin = Store::open(folder(&[(seg(0), base())]), device(1)).unwrap();
    origin.set_segment_limit(600);
    let mut versions = Vec::new();
    for i in 0..3 {
      let mut clone = Store::open(origin.storage().clone(), device(1)).unwrap();
      clone.set_segment_limit(600);
      for n in 0..1 + below(6) {
        let title = format!("{i}.{n}");
        let page = PageId(Uuid::from_u128(100 + below(4) as u128));
        let op = match below(3) {
          0 => create_page(page, S, "a1", &title),
          1 => Op::DeletePage { id: page },
          _ => Op::UpdatePage {
            id: PageId(Uuid::from_u128(11)),
            title: Some(title),
            level: None,
            section: None,
            pos: None,
            modified_ms: None,
          },
        };
        clone.apply(vec![op], n as i64).unwrap();
      }
      versions.push(clone.into_storage());
    }
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for (i, v) in versions.iter().enumerate() {
      for (path, data) in v.files().iter().filter(|(p, _)| p.starts_with("log/")) {
        let path = if i == 0 {
          path.clone()
        } else {
          path.replace(".jsonl", &format!(" ({i}).jsonl"))
        };
        files.push((path, data.clone()));
      }
    }
    let mut readers = [open(&folder(&[])), open(&folder(&[]))];
    for r in &mut readers {
      let mut left = files.clone();
      while !left.is_empty() {
        let i = below(left.len());
        let (path, data) = left[i].clone();
        if below(3) == 0 {
          let have = r.storage().files().get(&path).map_or(0, Vec::len);
          let cut = have + below(data.len() - have + 1);
          r.storage_mut().put(&path, data[..cut].to_vec());
        } else {
          r.storage_mut().put(&path, data);
          left.remove(i);
        }
        if below(2) == 0 {
          r.refresh().unwrap();
        }
        if below(4) == 0 {
          r.write_snapshot().unwrap();
          *r = restart(r);
        }
      }
      r.refresh().unwrap();
      assert_like_a_full_replay(r, &format!("round {round}"));
    }
    assert!(readers[0].notebook() == readers[1].notebook(), "round {round}");
  }
}

#[test]
fn copies_with_a_torn_end_are_never_hidden_or_deleted() {
  let uuid_copy = format!("log/{}/00000000-failed-{}.jsonl", device(1), Uuid::new_v4());
  let line3 = page_line(3, 3, 12, "from-copy");
  let line4 = page_line(4, 4, 13, "torn-tail");
  let with_tail = format!("{line3}\n{}", &line4[..30]).into_bytes();

  let mut inner = folder(&[(seg(0), base())]);
  inner.put(&uuid_copy, with_tail);
  let mut store = Store::open(inner, device(1)).unwrap();
  assert!(titles(&store).contains(&"from-copy".to_string()));
  assert!(store.storage().files().contains_key(&uuid_copy));
  assert!(
    store.sync_status().devices.iter().any(|d| d.torn.contains(&uuid_copy)),
    "torn tail after complete line was hidden"
  );
  store.refresh().unwrap();
  assert!(store.storage().files().contains_key(&uuid_copy));

  for path in [copy(0, " (1)"), copy(0, "-failed")] {
    let mut inner = folder(&[(seg(0), base())]);
    inner.put(&path, line3.as_bytes()[..30].to_vec());
    let mut store = Store::open(inner, device(1)).unwrap();
    store.refresh().unwrap();
    assert!(store.storage().files().contains_key(&path), "{path} was deleted");
    assert!(
      store.sync_status().devices.iter().any(|d| d.torn.contains(&path)),
      "{path} was hidden from torn"
    );
  }

  // Another device that sees a half-delivered -failed-<uuid>.jsonl still reads it once the rest arrives.
  let late_copy = format!("log/{}/00000000-failed-{}.jsonl", device(1), Uuid::new_v4());
  let mut inner = folder(&[(seg(0), base())]);
  inner.put(&late_copy, line3.as_bytes()[..30].to_vec());
  let mut other = Store::open(inner, device(3)).unwrap();
  assert_eq!(titles(&other), ["base"]);
  other.storage_mut().put(&late_copy, bytes(&[line3]));
  other.refresh().unwrap();
  assert_eq!(titles(&other), ["base", "from-copy"]);
}
