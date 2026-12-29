//! A sync client may put other bytes under the name of a segment that was already read. Whatever happens to the files
//! between two refreshes or restarts, a store ends with what a fresh replay of the same files gives.

mod common;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use common::*;
use oxnote_core::{
  Block, BlockContent, BlockId, InkContent, NodeId, PageId, Paragraph, Point, SectionId, Stroke, StrokeId, TextContent,
  TextItem, TextRun,
};
use oxnote_store::{FsStorage, Level, MemoryStorage, Op, Storage, Store, StoreError, Warning};
use uuid::Uuid;

const S: SectionId = SectionId(Uuid::from_u128(10));

type Reader = Store<Flaky>;

fn plain(n: u32) -> String {
  format!("log/{}/{n:08}.jsonl", device(1))
}

fn copy(n: u32) -> String {
  format!("log/{}/{n:08} (1).jsonl", device(1))
}

fn section_line() -> String {
  let id = S.0;
  format!(r#"{{"seq":1,"clock":1,"time":0,"op":{{"type":"create_section","id":"{id}","pos":"a0","name":"S"}}}}"#) + "\n"
}

fn page_line(seq: u64, page: u128, title: &str) -> String {
  let (page, section) = (Uuid::from_u128(page), S.0);
  format!(
    r#"{{"seq":{seq},"clock":{seq},"time":0,"op":{{"type":"create_page","id":"{page}","section":"{section}","pos":"a0","title":"{title}","level":0}}}}"#
  ) + "\n"
}

fn folder(files: &[(String, String)]) -> Flaky {
  let mut inner = replica(device(9)).into_storage();
  for (path, data) in files {
    inner.put(path, data.clone().into_bytes());
  }
  Flaky {
    inner,
    ..Flaky::default()
  }
}

fn open(storage: Flaky, me: Uuid) -> Reader {
  Store::open_with_cache(storage, MemoryStorage::new(), me).unwrap()
}

fn reopen(store: &Reader) -> Reader {
  Store::open_with_cache(store.storage().clone(), store.cache().unwrap().clone(), store.device()).unwrap()
}

fn put(store: &mut Reader, path: &str, data: &str) {
  store.storage_mut().inner.put(path, data.as_bytes().to_vec());
}

fn titles<S: Storage, C: Storage>(store: &Store<S, C>) -> Vec<String> {
  let mut out: Vec<String> = store.notebook().pages().map(|p| p.title.clone()).collect();
  out.sort();
  out
}

fn problems<S: Storage, C: Storage>(store: &Store<S, C>) -> Vec<String> {
  let lines = store.sync_status().lines().into_iter();
  lines.filter(|l| l.level == Level::Problem).map(|l| l.text).collect()
}

fn own_page(store: &mut Reader, title: &str) -> Result<(), StoreError> {
  store.apply(vec![create_page(PageId::new(), S, "b0", title)], 5)
}

/// How `store` differs from a fresh reader of its folder. Edits it pauses are its own business.
fn difference(store: &Reader) -> Option<String> {
  let fresh = open(store.storage().clone(), store.device());
  let (a, b) = (store.notebook(), fresh.notebook());
  if a != b {
    return Some(format!("notebook\n  {a:?}\n  {b:?}"));
  }
  let (a, b) = (store.sync_status(), fresh.sync_status());
  if a.devices != b.devices {
    return Some(format!("devices\n  {:?}\n  {:?}", a.devices, b.devices));
  }
  if (&a.conflicts, a.conflict_count) != (&b.conflicts, b.conflict_count) {
    return Some(format!("conflicts\n  {:?}\n  {:?}", a.conflicts, b.conflicts));
  }
  if store.writable() && problems(store) != problems(&fresh) {
    return Some(format!("problems\n  {:?}\n  {:?}", problems(store), problems(&fresh)));
  }
  // the cache may have been rebuilt, and a snapshot says nothing about operations this version cannot read
  let logs = |w: Vec<Warning>| w.into_iter().filter(|w| w.path.starts_with("log/")).collect::<Vec<_>>();
  let (a, b) = (logs(a.warnings), logs(b.warnings));
  if store.writable() && !store.cache_warm() && a != b {
    return Some(format!("warnings\n  {a:?}\n  {b:?}"));
  }
  None
}

fn assert_like_a_full_replay(store: &Reader, what: &str) {
  if let Some(d) = difference(store) {
    panic!("{what}: differs from a fresh replay: {d}");
  }
}

/// The check of what a refresh did not read, once the files have settled. Whether there was anything to do.
fn settle(store: &mut Reader) -> bool {
  let unsettled = std::mem::take(&mut store.storage_mut().no_versions);
  store.refresh().unwrap();
  let mut jobs = 0;
  while let Some(job) = store.prepare_check() {
    jobs += 1;
    assert!(jobs < 4, "never done");
    store.finish_check(job.run());
    store.refresh().unwrap();
  }
  store.storage_mut().no_versions = unsettled;
  jobs > 0
}

/// What a sync client leaves of a conflict: version A as a copy and version B under the plain name.
fn replacements() -> (String, [(&'static str, String); 5]) {
  let s = section_line();
  let a = format!("{s}{}{}", page_line(2, 12, "a two"), page_line(3, 13, "a three"));
  let two = page_line(2, 22, "b two");
  let three = page_line(3, 23, "b three");
  let four = page_line(4, 24, "b four");
  let long = page_line(2, 22, "b two and more");
  let versions = [
    ("shorter", format!("{s}{two}")),
    ("same length", format!("{s}{two}{three}")),
    (
      "longer, a line ends at the old offset",
      format!("{s}{two}{three}{four}"),
    ),
    ("longer, otherwise", format!("{s}{long}{three}{four}")),
    // the last 256 bytes are the same
    (
      "changed far before the end",
      format!(
        "{s}{}{}",
        page_line(2, 22, "b two"),
        [page_line(3, 13, "a three"), page_line(4, 14, &"x".repeat(300))].concat()
      ),
    ),
  ];
  (a, versions)
}

#[test]
fn a_segment_replaced_after_its_copy_was_read_is_read_again() {
  let (a, versions) = replacements();
  for (what, b) in versions {
    let a = match what {
      "changed far before the end" => format!("{a}{}", page_line(4, 14, &"x".repeat(300))),
      _ => a.clone(),
    };
    for (me, no_versions, refresh_between) in [
      (9, false, true),
      (9, true, true),
      (9, false, false),
      (1, false, true),
      (1, true, false),
    ] {
      let what = format!("{what}, reader {me}, no versions {no_versions}, refresh between {refresh_between}");
      let mut start = folder(&[(plain(0), a.clone())]);
      start.no_versions = no_versions;
      let mut running = open(start, device(me));
      put(&mut running, &copy(0), &a);
      if refresh_between {
        running.refresh().unwrap();
      }
      let before = running.op_count();
      put(&mut running, &plain(0), &b);

      // a snapshot taken before the change is noticed says what was read, not what the file holds now
      let mut unaware = reopen(&running);
      put(&mut unaware, &plain(0), &a);
      unaware.refresh().unwrap();
      put(&mut unaware, &plain(0), &b);
      unaware.write_snapshot().unwrap();
      assert_like_a_full_replay(&reopen(&unaware), &format!("{what}, snapshot of the version before"));

      assert!(
        running.refresh().unwrap() > 0,
        "{what}: the caller has to show the change"
      );
      assert_like_a_full_replay(&running, &what);
      assert!(running.op_count() >= before, "{what}");
      assert_eq!(running.refresh().unwrap(), 0, "{what}: read again");
      assert!(titles(&running).iter().any(|t| t.starts_with("b two")), "{what}");
      assert!(titles(&running).iter().any(|t| t == "a two"), "{what}");
      running.write_snapshot().unwrap();
      let warm = reopen(&running);
      assert!(warm.cache_warm(), "{what}: {:?}", warm.warnings());
      assert_like_a_full_replay(&warm, &format!("{what}, reopened"));
      if me == 1 {
        assert!(running.writable(), "{what}");
        let last = running.sync_status().devices[0].last_seq.unwrap();
        own_page(&mut running, "mine").unwrap();
        assert_eq!(running.sync_status().devices[0].last_seq, Some(last + 1), "{what}");
        assert_like_a_full_replay(&running, &format!("{what}, after an edit"));
      }
    }
  }
}

#[test]
fn a_replaced_segment_without_a_copy_is_read_again() {
  let (a, versions) = replacements();
  for (what, b) in versions {
    let mut store = open(folder(&[(plain(0), a.clone())]), device(9));
    put(&mut store, &plain(0), &b);
    store.refresh().unwrap();
    assert_like_a_full_replay(&store, what);
    assert_eq!(problems(&store), [""; 0], "{what}");
    assert!(store.warnings().is_empty(), "{what}: {:?}", store.warnings());
    // and back
    put(&mut store, &plain(0), &a);
    store.refresh().unwrap();
    assert_like_a_full_replay(&store, what);
    assert_eq!(titles(&store), ["a three", "a two"], "{what}");
  }
}

#[test]
fn a_replaced_file_is_noticed_right_away() {
  let dir = std::env::temp_dir().join(format!("oxnote-replaced-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  let (a, versions) = replacements();
  let file = dir.join(plain(0));
  std::fs::create_dir_all(file.parent().unwrap()).unwrap();
  let start = folder(&[]).inner;
  std::fs::write(dir.join("oxnote.json"), &start.files()["oxnote.json"]).unwrap();
  std::fs::write(&file, &a).unwrap();
  let mut store = Store::open_with_cache(FsStorage::new(&dir), MemoryStorage::new(), device(9)).unwrap();
  for (what, b) in versions {
    let time = std::fs::metadata(&file).unwrap().modified().unwrap();
    std::fs::write(&file, &b).unwrap();
    // sync clients carry the time over
    std::fs::File::options()
      .write(true)
      .open(&file)
      .unwrap()
      .set_modified(time)
      .unwrap();
    store.refresh().unwrap();
    let fresh = Store::open(FsStorage::new(&dir), device(9)).unwrap();
    assert!(store.notebook() == fresh.notebook(), "{what}");
    assert!(titles(&store).iter().any(|t| t.starts_with("b two")), "{what}");
  }
  std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_segment_caught_half_written_heals() {
  let (a, _) = replacements();
  let next = page_line(4, 14, "four");
  let full = format!("{a}{next}");
  // the client makes room for the whole file first
  let mut half = full.clone().into_bytes();
  let end = half.len();
  half[a.len() - 40..end].fill(0);
  let mut broken = half.clone();
  broken[end - 5] = b'\n';
  for (what, state) in [("zeros", half), ("zeros with a line end", broken)] {
    for no_versions in [false, true] {
      let mut start = folder(&[(plain(0), a.clone())]);
      start.no_versions = no_versions;
      let mut store = open(start, device(9));
      store.storage_mut().inner.put(&plain(0), state.clone());
      store.refresh().unwrap();
      assert_like_a_full_replay(&store, what);
      assert_eq!(problems(&store).len(), 1, "{what}: {:?}", problems(&store));
      store.write_snapshot().unwrap();
      let mut warm = reopen(&store);
      assert_like_a_full_replay(&warm, what);
      for store in [&mut store, &mut warm] {
        put(store, &plain(0), &full);
        store.refresh().unwrap();
        assert_eq!(titles(store), ["a three", "a two", "four"], "{what}");
        assert_like_a_full_replay(store, what);
        assert_eq!(problems(store), [""; 0], "{what}");
      }
    }
  }
}

#[test]
fn an_idle_refresh_reads_no_file() {
  let (a, _) = replacements();
  let torn = &page_line(4, 14, "four")[..30];
  let storage = folder(&[
    (plain(0), a.clone()),
    (copy(0), a.clone()),
    (plain(1), format!("{a}{torn}")),
    (plain(2), format!("no json\n{a}")),
  ]);
  let mut store = open(storage, device(9));
  store.write_snapshot().unwrap();
  let read = store.storage().read.get();
  for _ in 0..3 {
    assert_eq!(store.refresh().unwrap(), 0);
  }
  assert_eq!(store.storage().read.get(), read);
  // opening from the snapshot reads what is unfinished, not the segments
  store.storage_mut().read.set(0);
  let warm = reopen(&store);
  assert!(warm.cache_warm());
  assert!(
    warm.storage().read.get() < 2 * a.len() as u64,
    "{:?}",
    warm.storage().read
  );
}

#[test]
fn a_refresh_with_checks_apart_reads_only_what_is_new() {
  let (a, _) = replacements();
  // later than everything else
  let next = page_line(40, 14, "four");
  let theirs = format!("log/{}/00000000.jsonl", device(2));
  for no_versions in [false, true] {
    let mut start = folder(&[(plain(0), a.clone()), (theirs.clone(), a.clone())]);
    start.no_versions = no_versions;
    let mut store = open(start, device(1));
    store.set_checks_apart(true);
    // without versions nothing else tells whether the folder still has this format
    let header = match no_versions {
      true => store.storage().len("oxnote.json").unwrap().unwrap(),
      false => 0,
    };
    let refresh = |store: &mut Reader| {
      store.storage_mut().read.set(0);
      store.refresh().unwrap();
      store.storage().read.get() - header
    };
    for title in ["mine", "more"] {
      own_page(&mut store, title).unwrap();
      assert_eq!(refresh(&mut store), 0, "after an own edit");
    }
    // another device's file comes with one line more
    put(&mut store, &theirs, &format!("{a}{next}"));
    let read = refresh(&mut store);
    assert_eq!(read, next.len() as u64 + 1, "with the line end before it");
    assert_eq!(refresh(&mut store), 0);
    assert!(settle(&mut store));
    assert_eq!(refresh(&mut store), 0);
    assert!(store.prepare_check().is_none(), "checked once");
    assert_like_a_full_replay(&store, "checked");
  }
}

#[test]
fn an_append_to_a_storage_of_ones_own_needs_no_check() {
  let (a, _) = replacements();
  let mut start = folder(&[(plain(0), a)]);
  start.alone = true;
  let mut store = open(start, device(1));
  own_page(&mut store, "mine").unwrap();
  store.storage_mut().read.set(0);
  assert_eq!(store.refresh().unwrap(), 0);
  assert_eq!(store.storage().read.get(), 0);
  // the same length, put there by somebody else
  let mine = String::from_utf8(store.storage().inner.files()[&plain(0)].clone()).unwrap();
  put(&mut store, &plain(0), &mine.replace("a two", "b two"));
  store.refresh().unwrap();
  assert_eq!(titles(&store), ["a three", "b two", "mine"]);
}

/// The version of the file before an own append says nothing about the bytes after it, also not from a snapshot.
#[test]
fn an_append_does_not_leave_the_version_before_it() {
  for (apart, warm) in [(false, false), (true, false), (false, true), (true, true)] {
    let (a, _) = replacements();
    let mut store = open(folder(&[(plain(0), a)]), device(1));
    store.set_checks_apart(apart);
    let before = store.storage().stat(&plain(0)).unwrap().unwrap().version.unwrap();
    own_page(&mut store, "mine").unwrap();
    if warm {
      store.write_snapshot().unwrap();
    }
    let mine = String::from_utf8(store.storage().inner.files()[&plain(0)].clone()).unwrap();
    put(&mut store, &plain(0), &mine.replace("mine", "ours"));
    store.storage_mut().old_times.insert(plain(0), before);
    if warm {
      store = reopen(&store);
    }
    store.refresh().unwrap();
    settle(&mut store);
    assert_eq!(
      titles(&store),
      ["a three", "a two", "ours"],
      "apart {apart}, warm {warm}"
    );
  }
}

#[test]
fn opening_reads_a_file_that_changed_just_now_once() {
  let (a, _) = replacements();
  let next = page_line(4, 14, "four");
  let mut start = folder(&[(plain(0), a.clone())]);
  start.no_versions = true;
  let mut store = open(start, device(9));
  store.write_snapshot().unwrap();
  store.storage_mut().read.set(0);
  put(&mut store, &plain(0), &format!("{a}{next}"));
  let warm = reopen(&store);
  assert!(warm.cache_warm());
  let read = warm.storage().read.get();
  let twice = (2 * a.len() + next.len()) as u64;
  assert!(read < twice, "{read} bytes of {twice}");
  assert_like_a_full_replay(&warm, "opened");
}

/// The end of a copy that was cut off comes with an own edit: nobody waits for it any more.
#[test]
fn an_own_edit_can_complete_a_line_that_a_copy_has_half() {
  let (a, _) = replacements();
  let edit = |store: &mut Reader| {
    let page = PageId(Uuid::from_u128(77));
    store.apply(vec![create_page(page, S, "b0", "mine")], 5).unwrap();
  };
  let mut first = open(folder(&[(plain(0), a.clone())]), device(1));
  edit(&mut first);
  let whole = String::from_utf8(first.storage().inner.files()[&plain(0)].clone()).unwrap();
  for (apart, alone) in [(false, false), (false, true), (true, false), (true, true)] {
    let mut files = folder(&[(plain(0), a.clone()), (copy(0), whole[..whole.len() - 9].into())]);
    files.alone = alone;
    let mut store = open(files, device(1));
    store.set_checks_apart(apart);
    assert_eq!(problems(&store).len(), 1);
    edit(&mut store);
    store.refresh().unwrap();
    assert_eq!(problems(&store), [""; 0], "apart {apart}, alone {alone}");
    assert_like_a_full_replay(&store, "completed");
  }
}

#[test]
fn a_replaced_segment_is_noticed_by_the_check() {
  let (a, versions) = replacements();
  for (name, b) in versions {
    for (me, unsettled) in [(9, false), (9, true), (1, false), (1, true)] {
      let what = format!("{name}, reader {me}, unsettled {unsettled}");
      let mut start = folder(&[(plain(0), a.clone())]);
      start.no_versions = unsettled;
      let mut store = open(start, device(me));
      store.set_checks_apart(true);
      put(&mut store, &plain(0), &b);
      if ["shorter", "longer, otherwise"].contains(&name) {
        store.refresh().unwrap();
        assert_like_a_full_replay(&store, &format!("{what}, seen without the check"));
      }
      settle(&mut store);
      assert!(titles(&store).iter().any(|t| t.starts_with("b two")), "{what}");
      assert_like_a_full_replay(&store, &what);
      // and again, with an edit before the check
      put(&mut store, &plain(0), &a);
      if me == 1 {
        store.refresh().unwrap();
        own_page(&mut store, "mine").unwrap();
      }
      settle(&mut store);
      assert!(titles(&store).iter().any(|t| t == "a two"), "{what}");
      assert_like_a_full_replay(&store, &format!("{what}, back"));
    }
  }
}

/// A job that was overtaken: by an edit, by another version of the file, by a replay.
#[test]
fn a_late_check_says_nothing_wrong() {
  let (a, versions) = replacements();
  let same_length = &versions[1].1;
  let start = || {
    let mut store = open(folder(&[(plain(0), a.clone())]), device(1));
    store.set_checks_apart(true);
    own_page(&mut store, "mine").unwrap();
    store.refresh().unwrap();
    store
  };
  let mut store = start();
  let checked = store.prepare_check().unwrap().run();
  own_page(&mut store, "more").unwrap();
  store.finish_check(checked);
  settle(&mut store);
  assert_like_a_full_replay(&store, "an edit");

  // the file changes under the job: `MemoryStorage` was copied before
  let mut store = start();
  let job = store.prepare_check().unwrap();
  let mine = String::from_utf8(store.storage().inner.files()[&plain(0)].clone()).unwrap();
  put(&mut store, &plain(0), &mine.replace(&a, same_length));
  store.finish_check(job.run());
  settle(&mut store);
  assert!(titles(&store).iter().any(|t| t == "b two"), "{:?}", titles(&store));
  assert_like_a_full_replay(&store, "another version");

  // found wrong, but right again when the store looks
  let mut store = start();
  let good = store.storage().inner.files()[&plain(0)].clone();
  put(&mut store, &plain(0), &mine.replace(&a, same_length));
  store.refresh().unwrap();
  let checked = store.prepare_check().unwrap().run();
  store.storage_mut().inner.put(&plain(0), good);
  store.finish_check(checked);
  assert_eq!(store.refresh().unwrap(), 0);
  settle(&mut store);
  assert_like_a_full_replay(&store, "right again");
}

/// Without an installation there is no other id to go on with, but a number is not given out twice while running.
#[test]
fn numbers_of_operations_that_went_missing_are_not_used_again() {
  let s = section_line();
  let full = format!("{s}{}{}", page_line(2, 12, "two"), page_line(3, 13, "three"));
  let short = format!("{s}{}", page_line(2, 12, "two"));
  let longer = format!("{short}{}", "\n".repeat(400));
  for (what, version) in [("shorter", short), ("longer, without the last operation", longer)] {
    let mut store = open(folder(&[(plain(0), full.clone())]), device(1));
    put(&mut store, &plain(0), &version);
    store.refresh().unwrap();
    assert_like_a_full_replay(&store, what);
    assert_eq!(titles(&store), ["two"], "{what}");
    own_page(&mut store, "mine").unwrap();
    assert_eq!(store.sync_status().devices[0].last_seq, Some(4), "{what}");
    // the operations turn up in a copy
    put(&mut store, &copy(0), &full);
    store.refresh().unwrap();
    assert_eq!(titles(&store), ["mine", "three", "two"], "{what}");
    assert_eq!(problems(&store), [""; 0], "{what}");
    assert_like_a_full_replay(&store, what);
  }
}

#[test]
fn a_segment_that_is_away_changes_nothing() {
  let (a, _) = replacements();
  for reader in [1, 9] {
    let mut store = open(folder(&[(plain(0), a.clone())]), device(reader));
    store.storage_mut().inner.delete(&plain(0));
    store.refresh().unwrap();
    assert_eq!(titles(&store), ["a three", "a two"]);
    assert_eq!(store.warnings().len(), 1, "{:?}", store.warnings());
    assert!(store.writable());
    own_page(&mut store, "mine").unwrap();
    assert!(
      !store.storage().inner.files().contains_key(&plain(0)),
      "an own edit goes to a new segment"
    );
    put(&mut store, &plain(0), &a);
    store.refresh().unwrap();
    assert!(store.warnings().is_empty(), "{:?}", store.warnings());
    assert_like_a_full_replay(&store, "back");
  }
}

/// The last line of the own log is another installation's that has not fully arrived.
#[test]
fn an_edit_never_continues_a_line_that_came_in_torn() {
  let (a, _) = replacements();
  let mut store = open(folder(&[(plain(0), a.clone())]), device(1));
  let torn = format!("{a}{}", &page_line(4, 14, "four")[..30]);
  put(&mut store, &plain(0), &torn);
  store.refresh().unwrap();
  own_page(&mut store, "mine").unwrap();
  assert_eq!(titles(&store), ["a three", "a two", "mine"]);
  assert_like_a_full_replay(&store, "edit after a torn line");
}

/// The client replaces the own log and brings the text typed here back later, as a copy.
#[test]
fn text_typed_while_own_text_is_away_does_not_clash_with_it() {
  let type_in = |store: &mut Store<Flaky>, new: &str| {
    let op = store.text_update(block(0), &words(new)).unwrap().unwrap();
    store.apply(vec![op], 1).unwrap();
  };
  let mut store = open(folder(&[]), device(1));
  store
    .apply(
      vec![
        create_section(S, "a0", "S"),
        create_page(page(0), S, "a0", "base"),
        Op::CreateBlock {
          page: page(0),
          pos: "a0".into(),
          block: new_block(0, BlockContent::Text(words("hello"))),
        },
      ],
      0,
    )
    .unwrap();
  let mut other = open(store.storage().clone(), device(1));
  own_page(&mut other, "other").unwrap();
  type_in(&mut store, "hello first");
  let mine = store.storage().inner.files()[&plain(0)].clone();
  let theirs = other.storage().inner.files()[&plain(0)].clone();
  store.storage_mut().inner.put(&plain(0), theirs);
  store.refresh().unwrap();
  assert!(store.writable(), "their log goes as far as ours did");
  type_in(&mut store, "hello second");
  store.storage_mut().inner.put(&copy(0), mine);
  store.refresh().unwrap();
  assert_like_a_full_replay(&store, "text back");
  let content = store.block(block(0)).unwrap().unwrap().block.content;
  let BlockContent::Text(t) = content else { panic!() };
  let text = t.plain_text();
  assert!(text.contains(" first") && text.contains(" second"), "{text}");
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

  fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
    &from[self.below(from.len())]
  }
}

fn page(n: usize) -> PageId {
  PageId(Uuid::from_u128(100 + n as u128))
}

fn block(n: usize) -> BlockId {
  BlockId(Uuid::from_u128(200 + n as u128))
}

fn some_stroke(r: &mut Rng) -> Stroke {
  Stroke {
    id: StrokeId(Uuid::from_u128(400 + r.below(6) as u128)),
    ..stroke(r.below(9) as f32)
  }
}

fn words(s: &str) -> TextContent {
  TextContent {
    items: vec![TextItem::Paragraph(Paragraph {
      id: NodeId(Uuid::from_u128(300)),
      runs: vec![TextRun::plain(s)],
      ..Default::default()
    })],
  }
}

fn new_block(n: usize, content: BlockContent) -> Block {
  Block {
    id: block(n),
    ..Block::new(Point::new(n as f32, 2.0), content)
  }
}

fn random_ops(r: &mut Rng, w: &mut Store<MemoryStorage>, tag: &str) -> Vec<Op> {
  let title = |id, title: &str| Op::UpdatePage {
    id,
    title: Some(title.into()),
    level: None,
    section: None,
    pos: None,
    modified_ms: None,
  };
  match r.below(10) {
    0 => vec![create_page(page(r.below(3)), S, r.pick::<&str>(&["a1", "a2"]), tag)],
    1 if r.one_in(3) => vec![Op::DeletePage {
      id: page(1 + r.below(2)),
    }],
    2 => vec![Op::CreateBlock {
      page: page(r.below(3)),
      pos: "a3".into(),
      block: new_block(2 + r.below(2), ink_block(vec![some_stroke(r)]).content),
    }],
    3 => vec![Op::AddStrokes {
      block: block(1),
      strokes: vec![some_stroke(r)],
      after: None,
      revive: r.one_in(2),
    }],
    4 => vec![Op::RemoveStrokes {
      block: block(1),
      ids: vec![some_stroke(r).id],
    }],
    5 if r.one_in(3) => vec![Op::DeleteBlock { id: block(r.below(4)) }],
    6..=8 => {
      let Some(BlockContent::Text(t)) = w.block(block(0)).unwrap().map(|b| b.block.content) else {
        return vec![];
      };
      let mut text = t.plain_text();
      text.insert_str(r.below(text.len() + 1), tag);
      w.text_update(block(0), &words(&text)).unwrap().into_iter().collect()
    }
    _ => vec![title(page(r.below(3)), tag), title(page(0), tag)],
  }
}

/// What installations wrote: the versions of each device's segments, by the name of the segment and the writer.
struct Written {
  base: MemoryStorage,
  versions: Vec<(String, usize, Vec<u8>)>,
}

/// Up to three installations write as device 1 and up to two others; some read each other's logs in between.
fn write_history(r: &mut Rng) -> Written {
  let mut origin = replica(device(1));
  origin
    .apply(
      vec![
        create_section(S, "a0", "S"),
        create_page(page(0), S, "a0", "base"),
        Op::CreateBlock {
          page: page(0),
          pos: "a0".into(),
          block: new_block(0, BlockContent::Text(words("hello"))),
        },
        Op::CreateBlock {
          page: page(0),
          pos: "a1".into(),
          block: new_block(1, BlockContent::Ink(InkContent { strokes: vec![] })),
        },
      ],
      0,
    )
    .unwrap();
  let base = origin.into_storage();
  let ids = (0..1 + r.below(3))
    .map(|_| 1)
    .chain((0..r.below(3)).map(|i| 2 + i as u128));
  let mut writers: Vec<Store<MemoryStorage>> = ids
    .collect::<Vec<_>>()
    .into_iter()
    .map(|d| {
      let mut w = Store::open(base.clone(), device(d)).unwrap();
      w.set_segment_limit(300 + r.below(900) as u64);
      w
    })
    .collect();
  let logs_of = |w: &Store<MemoryStorage>| -> Vec<(String, Vec<u8>)> {
    let dir = format!("log/{}/", w.device());
    let files = w.storage().files().iter();
    files
      .filter(|(p, _)| p.starts_with(&dir))
      .map(|(p, d)| (p.clone(), d.clone()))
      .collect()
  };
  for n in 0..1 + r.below(14) {
    let i = r.below(writers.len());
    let ops = random_ops(r, &mut writers[i], &format!("{}{n}", ["A", "B", "C", "D", "E"][i]));
    if !ops.is_empty() {
      writers[i].apply(ops, r.below(3) as i64).unwrap();
    }
    let (from, to) = (r.below(writers.len()), r.below(writers.len()));
    if r.one_in(3) && writers[from].device() != writers[to].device() {
      for (path, data) in logs_of(&writers[from]) {
        writers[to].storage_mut().put(&path, data);
      }
      writers[to].refresh().unwrap();
    }
  }
  let versions = writers
    .iter()
    .enumerate()
    .flat_map(|(i, w)| logs_of(w).into_iter().map(move |(p, d)| (p, i, d)))
    .collect();
  Written { base, versions }
}

/// A name a sync client may give a second version of `path`.
fn copy_name(r: &mut Rng, path: &str) -> String {
  let (dir, name) = path.rsplit_once('/').unwrap();
  let style = r.pick(&[
    "-LAPTOP",
    " (1)",
    ".sync-conflict-20261222-101010-ABCDEFG",
    " (conflicted copy)",
  ]);
  match r.one_in(4) {
    true => format!("{dir}{style}/{name}"),
    false => format!("{dir}/{}{style}.jsonl", &name[..8]),
  }
}

/// One change of the files as a sync client makes it.
fn change_files(r: &mut Rng, files: &mut MemoryStorage, written: &Written) -> String {
  let (path, _, data) = r.pick(&written.versions).clone();
  let line_ends: Vec<usize> = (0..data.len()).filter(|&i| data[i] == b'\n').map(|i| i + 1).collect();
  match r.below(12) {
    0..=3 => {
      let what = format!("{path} = {} bytes", data.len());
      files.put(&path, data);
      what
    }
    4 | 5 => {
      let to = copy_name(r, &path);
      let what = format!("{to} = {} bytes", data.len());
      files.put(&to, data);
      what
    }
    6 | 7 => {
      let to = if r.one_in(2) { copy_name(r, &path) } else { path };
      let cut = if r.one_in(2) {
        *r.pick(&line_ends)
      } else {
        r.below(data.len() + 1)
      };
      files.put(&to, data[..cut].to_vec());
      format!("{to} = first {cut} of {} bytes", data.len())
    }
    8 => {
      let at = *r.pick(&line_ends);
      let next = path.replace("0000000", "0000001");
      let to = copy_name(r, &next);
      files.put(&path, data[..at].to_vec());
      files.put(&to, data[at..].to_vec());
      format!("{path} = first {at} bytes, {to} = the rest")
    }
    9 => {
      let to = if r.one_in(2) { copy_name(r, &path) } else { path };
      let from = r.below(data.len());
      let mut half = data;
      half[from..].fill(0);
      if r.one_in(2) {
        let end = half.len() - 1;
        half[end] = b'\n';
      }
      let what = format!("{to} = {} bytes, zeros from {from}", half.len());
      files.put(&to, half);
      what
    }
    _ => {
      let copies: Vec<String> = files
        .files()
        .keys()
        .filter(|p| p.starts_with("log/") && p.len() != plain(0).len())
        .cloned()
        .collect();
      if copies.is_empty() {
        return "nothing".into();
      }
      let gone = r.pick(&copies);
      files.delete(gone);
      format!("{gone} is gone")
    }
  }
}

#[derive(Default)]
struct Counts {
  rounds: u64,
  refreshes: u64,
  checks: u64,
  restarts: u64,
  warm: u64,
  edits: u64,
  paused: u64,
  clashes: u64,
  old_times: u64,
}

fn round(seed: u64, counts: &mut Counts) -> Result<(), String> {
  let mut r = Rng(seed);
  let written = write_history(&mut r);
  let me = if r.one_in(3) { device(1) } else { device(9) };
  let mut start = MemoryStorage::new();
  start.put("oxnote.json", written.base.files()["oxnote.json"].clone());
  let storage = Flaky {
    inner: start,
    no_versions: r.one_in(2),
    alone: r.one_in(2),
    ..Flaky::default()
  };
  let mut reader = open(storage, me);
  let apart = r.one_in(2);
  reader.set_checks_apart(apart);
  let budget = if r.one_in(3) { 0 } else { 1 << 20 };
  reader.set_page_cache_budget(budget);
  let mut steps = Vec::new();
  let check = |store: &Reader, steps: &[String]| match difference(store) {
    None => Ok(()),
    Some(d) => Err(format!("seed {seed}: {d}\n after\n  {}", steps.join("\n  "))),
  };
  for step in 0..4 + r.below(16) {
    for _ in 0..1 + r.below(2) {
      reader.storage_mut().old_times.clear();
      steps.push(change_files(&mut r, &mut reader.storage_mut().inner, &written));
    }
    if r.one_in(6) {
      reader.write_snapshot().unwrap();
      steps.push("snapshot before the refresh".into());
    }
    if r.one_in(5) {
      reader = reopen(&reader);
      reader.set_page_cache_budget(budget);
      reader.set_checks_apart(apart);
      counts.restarts += 1;
      counts.warm += u64::from(reader.cache_warm());
      steps.push(format!("restart, warm {}", reader.cache_warm()));
      check(&reader, &steps)?;
    } else if !r.one_in(4) {
      reader.refresh().unwrap();
      counts.refreshes += 1;
      steps.push("refresh".into());
      if apart {
        if r.one_in(3) {
          // nothing looked at all of the files yet: more changes, edits and snapshots come on top
          if me == device(1) && reader.writable() && r.one_in(2) {
            let op = create_page(page(80 + step), S, "a9", &format!("early {step}"));
            reader.apply(vec![op], 1).unwrap();
            steps.push("own edit before the check".into());
          }
          continue;
        }
        counts.checks += u64::from(settle(&mut reader));
        steps.push("check".into());
      }
      check(&reader, &steps)?;
      if reader.refresh().unwrap() != 0 {
        return Err(format!("seed {seed}: read again\n  {}", steps.join("\n  ")));
      }
      if me == device(1) && r.one_in(3) {
        match reader.writable() {
          true => {
            let op = create_page(page(50 + step), S, "a9", &format!("own {step}"));
            let paths: Vec<String> = reader.storage().inner.files().keys().cloned().collect();
            let version = |p: &String| Some((p.clone(), reader.storage().stat(p).unwrap()?.version?));
            let times: BTreeMap<String, u128> = paths.iter().filter_map(version).collect();
            reader.apply(vec![op], 1).unwrap();
            counts.edits += 1;
            steps.push("own edit".into());
            if r.one_in(3) {
              // another version of the same length takes its place, with the times from before the edit
              let own = format!("own {step}");
              let files = &mut reader.storage_mut().inner;
              let holds = |d: &[u8]| String::from_utf8_lossy(d).contains(&own);
              let there = files.files().iter().find(|(p, d)| p.starts_with("log/") && holds(d));
              let (path, data) = there
                .map(|(p, d)| (p.clone(), String::from_utf8_lossy(d).into_owned()))
                .unwrap();
              if let Some(version) = times.get(&path) {
                files.put(&path, data.replace(&own, &format!("OWN {step}")).into_bytes());
                reader.storage_mut().old_times.insert(path, *version);
                counts.old_times += 1;
                steps.push("own edit replaced".into());
                reader.refresh().unwrap();
                if apart {
                  settle(&mut reader);
                }
              }
            }
            if reader.refresh().unwrap() != 0 {
              return Err(format!("seed {seed}: own edit read again\n  {}", steps.join("\n  ")));
            }
            check(&reader, &steps)?;
          }
          false => counts.paused += 1,
        }
      }
    }
    if r.one_in(4) {
      reader.write_snapshot().unwrap();
      steps.push("snapshot".into());
    }
  }
  reader.refresh().unwrap();
  if apart {
    settle(&mut reader);
  }
  check(&reader, &steps)?;
  counts.rounds += 1;
  counts.clashes += u64::from(reader.sync_status().devices.iter().any(|d| !d.clashes.is_empty()));
  Ok(())
}

/// Set `OXNOTE_REPLAY_SECS` for a longer run with other seeds.
#[test]
fn a_running_store_equals_a_fresh_replay() {
  let secs = std::env::var("OXNOTE_REPLAY_SECS").ok().and_then(|s| s.parse().ok());
  let seeds = match secs {
    Some(_) => 1_000..u64::MAX,
    None => 0..250,
  };
  let start = Instant::now();
  let threads = if secs.is_some() { 8 } else { 1 };
  let run = |thread: u64| {
    let mut counts = Counts::default();
    let mut failed: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for seed in seeds.clone().skip(thread as usize).step_by(threads as usize) {
      if secs.is_some_and(|s| start.elapsed() > Duration::from_secs(s)) {
        break;
      }
      if let Err(e) = round(seed, &mut counts) {
        let kind = e.lines().next().unwrap().split(": ").nth(1).unwrap().to_string();
        let kind = failed.entry(kind).or_insert((0, e.clone()));
        kind.0 += 1;
        if e.len() < kind.1.len() {
          kind.1 = e;
        }
      }
    }
    (counts, failed)
  };
  let results: Vec<_> = std::thread::scope(|s| {
    let run = &run;
    let all: Vec<_> = (0..threads).map(|t| s.spawn(move || run(t))).collect();
    all.into_iter().map(|t| t.join().unwrap()).collect()
  });
  let mut report = String::new();
  for (c, failed) in &results {
    println!(
      "{} rounds, {} with clashes, {} refreshes, {} checks, {} restarts ({} warm), {} own edits ({} replaced), \
       {} times paused",
      c.rounds, c.clashes, c.refreshes, c.checks, c.restarts, c.warm, c.edits, c.old_times, c.paused
    );
    for (kind, (n, e)) in failed {
      report.push_str(&format!("{kind}: {n} rounds, e.g. {e}\n"));
    }
  }
  assert!(report.is_empty(), "{report}");
}
