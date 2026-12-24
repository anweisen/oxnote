//! Commit latency and memory benchmark for M19-8:
//! `cargo run --release -p oxnote-editor --example text_bench`
//!
//! Measures 1st, 2nd, 10th, and 100th text commits (single-char / short-word edits) in:
//! - small:      20 formatted paragraphs
//! - medium:     100 formatted paragraphs
//! - long_fmt:   2,000 formatted paragraphs
//! - long_prose: 500 x 1 KB prose paragraphs
//!
//! Runs across both `oxnote-store` (`text_update` + `apply`) and `oxnote-editor` (`text_insert` + `tick`),
//! plus undo/redo of text commits, 100 commits read by another device, a disk-backed `FsStorage` run, and the first
//! key and commit after switching to another long box or after an update from another device.
//!
//! `text_bench removed [n]` measures instead a box out of which `n` (3,000) lines were deleted over time.
//! `text_bench reads [n]` measures what another device takes for 1, 10 and 100 commits, the first after opening from
//! a snapshot, and for opening without one, for all of these boxes.
//! `text_bench ranges [n] [case]` measures commits that change several places at once, median of `n` each, and their
//! size and what opening the folder takes for each (`many`: in all paragraphs, `back` is a letter typed after that);
//! only the cases whose name has `case` in it.
//! `text_bench grid [n] [case] [bytes]` does what `many` does for one change each 10 to 5,000 bytes, in texts of 4 KB to 1 MB (or
//! only of `bytes`) of paragraphs of 100 bytes to 1 MB.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use oxnote_core::{
  Block, BlockContent, BlockId, NodeId, Notebook, Page, PageId, Paragraph, Point, Section, SectionEntry, SectionId,
  TextContent, TextItem, TextRun, TextStyle,
};
use oxnote_editor::{Editor, TEXT_COMMIT_MS, TextPos};
use oxnote_store::{FsStorage, MemoryStorage, Storage, Store, into_ops};
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
  fn new(name: &str) -> Self {
    let dir = std::env::temp_dir().join(format!("oxnote-text-bench-{name}-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    Self(dir)
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

fn formatted_paragraphs(n: usize) -> TextContent {
  let bold = TextStyle {
    bold: true,
    ..Default::default()
  };
  let italic = TextStyle {
    italic: true,
    ..Default::default()
  };
  let items = (0..n)
    .map(|i| {
      TextItem::Paragraph(Paragraph {
        id: NodeId::new(),
        runs: vec![
          TextRun::plain(format!("Paragraph {i:04}: introducing ")),
          TextRun {
            text: format!("term-{i:04}"),
            style: bold.clone(),
            link: None,
          },
          TextRun {
            text: " with notes and details.".into(),
            style: italic.clone(),
            link: None,
          },
        ],
        ..Default::default()
      })
    })
    .collect();
  TextContent { items }
}

fn prose_paragraphs(n: usize, bytes_per_para: usize) -> TextContent {
  let unit = "The quick brown fox jumps over the lazy dog while taking detailed lecture notes. ";
  let items = (0..n)
    .map(|i| {
      let mut s = format!("Section {i:03}: ");
      while s.len() < bytes_per_para {
        s.push_str(unit);
      }
      s.truncate(bytes_per_para);
      TextItem::Paragraph(Paragraph {
        id: NodeId::new(),
        runs: vec![TextRun::plain(s)],
        ..Default::default()
      })
    })
    .collect();
  TextContent { items }
}

fn make_notebook(content: TextContent) -> (Notebook, PageId, BlockId) {
  let (nb, page, blocks) = notebook_of([content]);
  (nb, page, blocks[0])
}

/// Where the second box starts, to the right of the longest line of the first.
const NEXT_BOX: f32 = 50_000.0;

fn notebook_of<const N: usize>(contents: [TextContent; N]) -> (Notebook, PageId, [BlockId; N]) {
  let mut page = Page::new("bench");
  let mut x = 20.0;
  let block_id = contents.map(|content| {
    let block = Block::new(Point::new(x, 20.0), BlockContent::Text(content));
    x += NEXT_BOX;
    page.blocks.push(block);
    page.blocks[page.blocks.len() - 1].id
  });
  let page_id = page.id;
  let mut nb = Notebook::new("text-bench");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  (nb, page_id, block_id)
}

fn edit_para_index(step: usize, n_paras: usize) -> usize {
  match step {
    1 => n_paras - 1,
    2 => n_paras / 2,
    10 => 0,
    100 => n_paras - 1,
    k => (k * 73) % n_paras,
  }
}

fn ms(d: Duration) -> f64 {
  d.as_secs_f64() * 1000.0
}

fn rss_kb() -> u64 {
  #[cfg(target_os = "linux")]
  {
    let Ok(s) = std::fs::read_to_string("/proc/self/status") else {
      return 0;
    };
    for line in s.lines() {
      if let Some(rest) = line.strip_prefix("VmRSS:") {
        return rest.split_whitespace().next().and_then(|v| v.parse().ok()).unwrap_or(0);
      }
    }
    0
  }
  #[cfg(not(target_os = "linux"))]
  {
    0
  }
}

fn stats(samples: &[Duration]) -> (f64, f64) {
  let mut v: Vec<f64> = samples.iter().copied().map(ms).collect();
  v.sort_by(f64::total_cmp);
  let p50 = v[v.len() / 2];
  let max = *v.last().unwrap();
  (p50, max)
}

fn bench_store<S: Storage>(name: &str, storage: S, content: TextContent) {
  let n_paras = content.items.len();
  let (nb, _page_id, block_id) = make_notebook(content.clone());
  let mut store = Store::create(storage, nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();

  let mut cur = content;
  let mut upd_times = Vec::with_capacity(100);
  let mut app_times = Vec::with_capacity(100);
  let mut tot_times = Vec::with_capacity(100);

  for step in 1..=100 {
    let pi = edit_para_index(step, n_paras);
    if let TextItem::Paragraph(p) = &mut cur.items[pi]
      && let Some(run) = p.runs.last_mut()
    {
      run.text.push('x');
    }
    let t0 = Instant::now();
    let op = store.text_update(block_id, &cur).unwrap().expect("change");
    let t1 = Instant::now();
    store.apply(vec![op], step as i64 * 1000).unwrap();
    let t2 = Instant::now();
    upd_times.push(t1 - t0);
    app_times.push(t2 - t1);
    tot_times.push(t2 - t0);
  }

  let (p50, max) = stats(&tot_times[1..]);
  let (up50, _) = stats(&upd_times[1..]);
  let (ap50, _) = stats(&app_times[1..]);
  println!(
    "store  {name:<12} c1={:7.3}ms (upd={:6.3} app={:6.3}) | c2={:7.3}ms | c10={:7.3}ms | c100={:7.3}ms | c2..100 p50={:6.3}ms (upd={:6.3} app={:6.3}) max={:6.3}ms | page_kb={}",
    ms(tot_times[0]),
    ms(upd_times[0]),
    ms(app_times[0]),
    ms(tot_times[1]),
    ms(tot_times[9]),
    ms(tot_times[99]),
    p50,
    up50,
    ap50,
    max,
    store.cached_page_bytes() / 1024,
  );
}

/// Another device reads 100 commits of the box at once, and opens the notebook without a cache.
fn bench_reading(name: &str, content: TextContent) {
  let n_paras = content.items.len();
  let (nb, _page, block) = make_notebook(content.clone());
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut other = Store::open(store.storage().clone(), Uuid::from_u128(2)).unwrap();
  let mut cur = content;
  for step in 1..=100 {
    if let TextItem::Paragraph(p) = &mut cur.items[edit_para_index(step, n_paras)]
      && let Some(run) = p.runs.last_mut()
    {
      run.text.push('x');
    }
    let op = store.text_update(block, &cur).unwrap().expect("change");
    store.apply(vec![op], step as i64 * 1000).unwrap();
  }
  *other.storage_mut() = store.storage().clone();
  let t0 = Instant::now();
  assert_eq!(other.refresh().unwrap(), 100);
  let refresh = t0.elapsed();
  let t0 = Instant::now();
  let opened = Store::open(store.storage().clone(), Uuid::from_u128(3)).unwrap();
  let open = t0.elapsed();
  assert_eq!(opened.notebook(), other.notebook());
  assert_eq!(opened.notebook(), store.notebook());
  println!(
    "reads  {name:<12} refresh100={:8.3}ms open100={:8.3}ms",
    ms(refresh),
    ms(open)
  );
}

fn bench_editor<S: Storage>(name: &str, storage: S, content: TextContent) {
  let n_paras = content.items.len();
  let (nb, page_id, _block_id) = make_notebook(content);
  let mut store = Store::create(storage, nb.id, Uuid::from_u128(2)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page_id).unwrap();
  ed.take_delta();

  let rss_before = rss_kb();
  let t_open0 = Instant::now();
  ed.text_click(Point::new(30.0, 30.0)).unwrap();
  let open_dur = t_open0.elapsed();

  let mut commit_times = Vec::with_capacity(100);
  let mut key_times = Vec::with_capacity(100);
  let mut now = 0i64;
  for step in 1..=100 {
    let pi = edit_para_index(step, n_paras);
    ed.text_set_caret(TextPos::new(pi, usize::MAX), false).unwrap();
    let t0 = Instant::now();
    ed.text_insert("x").unwrap();
    key_times.push(t0.elapsed());
    now += TEXT_COMMIT_MS + 10;
    if step == 1 {
      // the pause before the commit, which later ones do not depend on
      std::thread::sleep(Duration::from_millis(TEXT_COMMIT_MS as u64));
    }
    let t0 = Instant::now();
    ed.tick(now).unwrap();
    let dt = t0.elapsed();
    commit_times.push(dt);
    ed.take_delta();
  }
  let rss_after = rss_kb();

  let t_u1 = Instant::now();
  assert!(ed.undo().unwrap());
  let u1_dur = t_u1.elapsed();

  let t_u10 = Instant::now();
  assert_eq!(ed.undo_many(10).unwrap().steps, 10);
  let u10_dur = t_u10.elapsed();

  let t_r10 = Instant::now();
  assert_eq!(ed.redo_many(10).unwrap().steps, 10);
  let r10_dur = t_r10.elapsed();

  let burst = if n_paras > 500 { 10 } else { 80 };
  let t0 = Instant::now();
  assert_eq!(ed.undo_many(burst).unwrap().steps, burst);
  let burst_dur = t0.elapsed();

  let (p50, max) = stats(&commit_times[1..]);
  let page_kb = ed.store().map_or(0, |s| s.cached_page_bytes() / 1024);
  println!(
    "editor {name:<12} open={:6.3}ms | key1={:6.3}ms p50={:6.3}ms | c1={:7.3}ms | c2={:7.3}ms | c10={:7.3}ms | c100={:7.3}ms | c2..100 p50={:6.3}ms max={:6.3}ms | undo1={:6.3}ms undo10={:6.3}ms redo10={:6.3}ms undo{burst}={:6.3}ms | page_kb={} rss_delta_kb={}",
    ms(open_dur),
    ms(key_times[0]),
    stats(&key_times[1..]).0,
    ms(commit_times[0]),
    ms(commit_times[1]),
    ms(commit_times[9]),
    ms(commit_times[99]),
    p50,
    max,
    ms(u1_dur),
    ms(u10_dur),
    ms(r10_dur),
    ms(burst_dur),
    page_kb,
    rss_after.saturating_sub(rss_before),
  );
}

/// Time for the thread that makes the next edit ready, less than the pause before a commit.
const PAUSE: Duration = Duration::from_millis(100);

/// The key at the end of paragraph `at` of the open box, and the commit after a pause.
fn key_and_commit(ed: &mut Editor<MemoryStorage>, at: usize, now: &mut i64) -> (Duration, Duration) {
  ed.text_set_caret(TextPos::new(at, usize::MAX), false).unwrap();
  let t0 = Instant::now();
  ed.text_insert("x").unwrap();
  let key = t0.elapsed();
  std::thread::sleep(PAUSE);
  *now += TEXT_COMMIT_MS + 10;
  let t0 = Instant::now();
  ed.tick(*now).unwrap();
  let commit = t0.elapsed();
  ed.take_delta();
  (key, commit)
}

fn print_keys(what: &str, name: &str, times: &[(Duration, Duration)]) {
  let (keys, commits): (Vec<_>, Vec<_>) = times.iter().copied().unzip();
  let ((key, key_max), (commit, commit_max)) = (stats(&keys), stats(&commits));
  println!(
    "{what:<6} {name:<12} key p50={key:6.3}ms max={key_max:6.3}ms | commit p50={commit:7.3}ms max={commit_max:7.3}ms"
  );
}

/// Types into two boxes in turns.
fn bench_switching(name: &str, content: TextContent) {
  let paragraphs = content.items.len();
  let (nb, page, blocks) = notebook_of([content.clone(), content]);
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(2)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page).unwrap();
  let mut now = 0;
  let times: Vec<_> = (0..30)
    .map(|i| {
      ed.text_click(Point::new(30.0 + NEXT_BOX * (i % 2) as f32, 30.0))
        .unwrap();
      assert_eq!(ed.text_caret().unwrap().block, blocks[i % 2]);
      key_and_commit(&mut ed, edit_para_index(i, paragraphs), &mut now)
    })
    .collect();
  print_keys("switch", name, &times[2..]);
}

/// Types into a box that another device changed since the last commit.
fn bench_after_remote(name: &str, content: TextContent) {
  let paragraphs = content.items.len();
  let (nb, page, block) = make_notebook(content.clone());
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(2)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut other = Store::open(store.storage().clone(), Uuid::from_u128(3)).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page).unwrap();
  ed.text_click(Point::new(30.0, 30.0)).unwrap();
  let mut now = 0;
  let mut times = Vec::new();
  let mut theirs = content;
  for i in 0..30 {
    if let TextItem::Paragraph(p) = &mut theirs.items[edit_para_index(i + 40, paragraphs)] {
      p.runs[0].text.push('y');
    }
    let op = other.text_update(block, &theirs).unwrap().expect("change");
    other.apply(vec![op], now).unwrap();
    let files = ed.store_mut().unwrap().storage_mut();
    for (path, data) in other.storage().files() {
      if files.files().get(path) != Some(data) {
        files.put(path, data.clone());
      }
    }
    assert!(ed.refresh().unwrap() > 0);
    times.push(key_and_commit(&mut ed, edit_para_index(i, paragraphs), &mut now));
  }
  print_keys("remote", name, &times[1..]);
}

fn put_in_and_delete(store: &mut Store<MemoryStorage>, block: BlockId, content: &TextContent, lines: usize) {
  for i in 0..lines {
    let mut with = content.clone();
    let line = Paragraph {
      id: NodeId::new(),
      runs: vec![TextRun::plain(format!("line {i}"))],
      ..Default::default()
    };
    with.items.insert(50, TextItem::Paragraph(line));
    for text in [&with, content] {
      let op = store.text_update(block, text).unwrap().expect("change");
      store.apply(vec![op], 1).unwrap();
    }
  }
}

/// What another device takes to read a box that had `removed` lines put in and deleted.
fn bench_reads(name: &str, mut content: TextContent, removed: usize) {
  let paragraphs = content.items.len();
  let (nb, _, block) = make_notebook(content.clone());
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  put_in_and_delete(&mut store, block, &content, removed);
  let reader = Uuid::from_u128(2);
  let mut step = 0;
  let mut write = |store: &mut Store<MemoryStorage>, n: usize| {
    for _ in 0..n {
      if let TextItem::Paragraph(p) = &mut content.items[edit_para_index(step, paragraphs)]
        && let Some(run) = p.runs.last_mut()
      {
        run.text.push('x');
      }
      step += 1;
      let op = store.text_update(block, &content).unwrap().expect("change");
      store.apply(vec![op], 1).unwrap();
    }
  };
  let refresh = |other: &mut Store<MemoryStorage>, store: &Store<MemoryStorage>, n: usize| {
    *other.storage_mut() = store.storage().clone();
    let t0 = Instant::now();
    assert_eq!(other.refresh().unwrap(), n);
    t0.elapsed()
  };
  write(&mut store, 100);
  let opens: Vec<_> = (0..if removed > 0 { 3 } else { 9 })
    .map(|_| {
      let folder = store.storage().clone();
      let t0 = Instant::now();
      let _opened = Store::open(folder, reader).unwrap();
      t0.elapsed()
    })
    .collect();
  let mut other = Store::open_with_cache(store.storage().clone(), MemoryStorage::new(), reader).unwrap();
  other.write_snapshot().unwrap();
  let firsts: Vec<_> = (0..9)
    .map(|_| {
      let cache = other.cache().unwrap().clone();
      let mut opened = Store::open_with_cache(store.storage().clone(), cache, reader).unwrap();
      assert!(opened.load_block(block).unwrap().is_some());
      write(&mut store, 1);
      let took = refresh(&mut opened, &store, 1);
      refresh(&mut other, &store, 1);
      other.write_snapshot().unwrap();
      took
    })
    .collect();
  let [one, ten, hundred] = [(1, 60), (10, 20), (100, 7)].map(|(n, times)| {
    let took: Vec<_> = (0..times)
      .map(|_| {
        write(&mut store, n);
        refresh(&mut other, &store, n)
      })
      .collect();
    stats(&took).0
  });
  assert_eq!(other.notebook(), store.notebook());
  println!(
    "reads  {name:<18} first={:7.3}ms | one={one:7.3}ms | ten={ten:7.3}ms | hundred={hundred:8.3}ms | open={:9.2}ms",
    stats(&firsts).0,
    stats(&opens).0,
  );
}

/// Lines put in and deleted again leave marks in the document: what a commit, an update from another device and opening
/// without a cache take after `lines` of them.
fn bench_removed(name: &str, lines: usize, next_bold: bool) {
  let mut content = prose_paragraphs(100, 80);
  if let TextItem::Paragraph(p) = &mut content.items[50] {
    p.runs[0].style.bold = next_bold;
  }
  let (nb, _, block) = make_notebook(content.clone());
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let edit = |store: &mut Store<MemoryStorage>, new: &TextContent| {
    let t0 = Instant::now();
    let op = store.text_update(block, new).unwrap().expect("change");
    store.apply(vec![op], 1).unwrap();
    t0.elapsed()
  };
  put_in_and_delete(&mut store, block, &content, lines);
  let t0 = Instant::now();
  let mut other = Store::open(store.storage().clone(), Uuid::from_u128(2)).unwrap();
  let open = t0.elapsed();
  let (mut own, mut remote) = (Vec::new(), Vec::new());
  for i in 0..30 {
    if let TextItem::Paragraph(p) = &mut content.items[edit_para_index(i, 100)] {
      p.runs[0].text.push('x');
    }
    own.push(edit(&mut store, &content));
    *other.storage_mut() = store.storage().clone();
    let t0 = Instant::now();
    assert_eq!(other.refresh().unwrap(), 1);
    remote.push(t0.elapsed());
  }
  println!(
    "removed {name:<10} lines={lines} own p50={:7.3}ms | remote p50={:7.3}ms | open={:9.1}ms",
    stats(&own[1..]).0,
    stats(&remote).0,
    ms(open),
  );
}

/// Select-all + restyle (toggle bold on every paragraph) in `store` and `editor`.
fn bench_restyle(name: &str, content: TextContent) {
  let (nb, _, block_id) = make_notebook(content.clone());
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  // Warm up document with one small edit so the base is built and writer is ready
  let mut cur = content.clone();
  if let TextItem::Paragraph(p) = &mut cur.items[0]
    && let Some(run) = p.runs.last_mut()
  {
    run.text.push('x');
  }
  let op = store.text_update(block_id, &cur).unwrap().expect("warm");
  store.apply(vec![op], 1).unwrap();

  let mut toggled = cur.clone();
  for item in &mut toggled.items {
    if let TextItem::Paragraph(p) = item {
      for r in &mut p.runs {
        r.style.bold = !r.style.bold;
      }
    }
  }
  let mut times = Vec::new();
  for step in 0..5 {
    let target = if step % 2 == 0 { &toggled } else { &cur };
    let t0 = Instant::now();
    let op = store.text_update(block_id, target).unwrap().expect("restyle");
    store.apply(vec![op], 2 + step as i64).unwrap();
    times.push(t0.elapsed());
  }
  // the first one cuts what was whole paragraphs into runs
  let (first, later) = (ms(times[0]), stats(&times[1..]).0);
  println!("restyle {name:<12} first={first:7.3}ms later={later:7.3}ms");
}

/// Single 200 KB paragraph: typing 1 char, bolding 1 word in the middle, select-all + bold.
fn bench_big_para() {
  let content = prose_paragraphs(1, 200 * 1024);
  let (nb, _, block_id) = make_notebook(content.clone());
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();

  // Warm up document
  let mut cur = content;
  if let TextItem::Paragraph(p) = &mut cur.items[0] {
    p.runs[0].text.push('x');
  }
  let op = store.text_update(block_id, &cur).unwrap().expect("warm");
  store.apply(vec![op], 1).unwrap();

  let mut type_times = Vec::new();
  for step in 0..10 {
    if let TextItem::Paragraph(p) = &mut cur.items[0] {
      p.runs[0].text.insert(100_000, 'a');
    }
    let t0 = Instant::now();
    let op = store.text_update(block_id, &cur).unwrap().expect("type");
    store.apply(vec![op], 10 + step as i64).unwrap();
    type_times.push(t0.elapsed());
  }

  let plain_text = match &cur.items[0] {
    TextItem::Paragraph(p) => p.runs[0].text.clone(),
    _ => panic!(),
  };
  let mut bold_word = cur.clone();
  if let TextItem::Paragraph(p) = &mut bold_word.items[0] {
    let mut mid = TextRun::plain(&plain_text[100_000..100_010]);
    mid.style.bold = true;
    p.runs = vec![
      TextRun::plain(&plain_text[..100_000]),
      mid,
      TextRun::plain(&plain_text[100_010..]),
    ];
  }
  let mut word_times = Vec::new();
  for step in 0..7 {
    let target = if step % 2 == 0 { &bold_word } else { &cur };
    let t0 = Instant::now();
    let op = store.text_update(block_id, target).unwrap().expect("word");
    store.apply(vec![op], 30 + step as i64).unwrap();
    word_times.push(t0.elapsed());
  }
  // Ensure back to plain
  let op = store.text_update(block_id, &cur).unwrap().expect("reset");
  store.apply(vec![op], 40).unwrap();

  let mut all_bold = cur.clone();
  if let TextItem::Paragraph(p) = &mut all_bold.items[0] {
    p.runs[0].style.bold = true;
  }
  let mut all_times = Vec::new();
  for step in 0..7 {
    let target = if step % 2 == 0 { &all_bold } else { &cur };
    let t0 = Instant::now();
    let op = store.text_update(block_id, target).unwrap().expect("all");
    store.apply(vec![op], 50 + step as i64).unwrap();
    all_times.push(t0.elapsed());
  }

  println!(
    "bigpara 200KB        type p50={:7.3}ms | word p50={:7.3}ms | all p50={:7.3}ms",
    stats(&type_times).0,
    stats(&word_times).0,
    stats(&all_times).0,
  );
}

/// Many boxes edited in one process followed by 100 key presses in a prose box.
fn bench_many_boxes_key() {
  for _ in 0..10 {
    let content = prose_paragraphs(500, 1024);
    let (nb, page_id, _) = make_notebook(content);
    let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(2)).unwrap();
    store.apply(into_ops(nb), 0).unwrap();
    let mut ed = Editor::new(store);
    ed.open_page(page_id).unwrap();
    ed.text_click(Point::new(30.0, 30.0)).unwrap();
    ed.text_insert("x").unwrap();
    ed.tick(TEXT_COMMIT_MS + 10).unwrap();
  }
  let content = prose_paragraphs(500, 1024);
  let (nb, page_id, _) = make_notebook(content);
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(2)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page_id).unwrap();
  ed.text_click(Point::new(30.0, 30.0)).unwrap();
  let mut keys = Vec::with_capacity(100);
  for step in 1..=100 {
    let pi = edit_para_index(step, 500);
    ed.text_set_caret(TextPos::new(pi, usize::MAX), false).unwrap();
    let t0 = Instant::now();
    ed.text_insert("x").unwrap();
    keys.push(t0.elapsed());
  }
  let (p50, max) = stats(&keys[1..]);
  println!(
    "manybox prose        key1={:6.3}ms | key p50={p50:6.3}ms max={max:6.3}ms",
    ms(keys[0])
  );
}

/// `n` bytes of text with frequent and rare words.
fn words(seed: u64, n: usize) -> String {
  let mut state = seed;
  let mut next = || {
    state = state
      .wrapping_mul(6_364_136_223_846_793_005)
      .wrapping_add(1_442_695_040_888_963_407);
    (state >> 33) as usize
  };
  let common = [
    "the", "of", "and", "a", "to", "in", "is", "that", "it", "for", "with", "as",
  ];
  let mut out = String::with_capacity(n + 16);
  while out.len() < n {
    if next() % 5 < 2 {
      out.push_str(common[next() % common.len()]);
    } else {
      // a third of them from few words, the others from many
      let mut word = if next() % 3 == 0 {
        next() % 60
      } else {
        60 + next() % 6000
      } * 7919
        + 26 * 26 * 26;
      while word > 0 {
        out.push(char::from(b'a' + (word % 26) as u8));
        word /= 26;
      }
    }
    out.push(if next() % 12 == 0 { '\n' } else { ' ' });
  }
  out.truncate(n);
  out
}

type Change = fn(&str, usize) -> String;

/// Time and size of a commit that makes `change` in a paragraph of `text` among `others` more, in turns with the
/// commit that takes it back.
fn bench_change(what: &str, text: &str, others: usize, times: usize, change: Change) {
  if std::env::args().nth(3).is_some_and(|case| !what.contains(&case)) {
    return;
  }
  let mut content = prose_paragraphs(others + 1, 80);
  let at = others / 2;
  let set = |content: &mut TextContent, text: String| {
    if let TextItem::Paragraph(p) = &mut content.items[at] {
      p.runs = vec![TextRun::plain(text)];
    }
  };
  set(&mut content, text.into());
  let (nb, _, block) = make_notebook(content.clone());
  let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let (mut took, mut back, mut sizes) = (Vec::new(), Vec::new(), Vec::new());
  for i in 0..times {
    for (new, times) in [(change(text, i), &mut took), (text.to_string(), &mut back)] {
      set(&mut content, new);
      let t0 = Instant::now();
      let op = store.text_update(block, &content).unwrap().expect("change");
      let update = t0.elapsed();
      sizes.push(serde_json::to_string(&op).unwrap().len());
      let t0 = Instant::now();
      store.apply(vec![op], 1).unwrap();
      times.push(update + t0.elapsed());
    }
  }
  let reads: Vec<_> = (0..5)
    .map(|_| {
      let folder = store.storage().clone();
      let t0 = Instant::now();
      let _opened = Store::open(folder, Uuid::from_u128(2)).unwrap();
      t0.elapsed() / (2 * times as u32)
    })
    .collect();
  println!(
    "ranges {what:<26} {:>7} B in {:>4} paragraphs: {:8.4}ms back={:8.4}ms read={:8.4}ms bytes={}",
    text.len(),
    others + 1,
    stats(&took[1..]).0,
    stats(&back[1..]).0,
    stats(&reads).0,
    sizes[2],
  );
}

/// A commit that makes `change` in all paragraphs of `size` bytes, a letter typed after that, and opening the folder
/// then, each time with a new store.
fn bench_many(what: &str, size: usize, count: usize, times: usize, change: impl Fn(&str) -> String) {
  if std::env::args().nth(3).is_some_and(|case| !what.contains(&case)) {
    return;
  }
  let mut content = prose_paragraphs(count, 0);
  let each = |content: &mut TextContent, text: &dyn Fn(usize, &str) -> String| {
    for (i, item) in content.items.iter_mut().enumerate() {
      if let TextItem::Paragraph(p) = item {
        p.runs = vec![TextRun::plain(text(i, &p.plain_text()))];
      }
    }
  };
  each(&mut content, &|i, _| words(1 + i as u64, size).replace('\n', " "));
  let mut new = content.clone();
  each(&mut new, &|_, text| change(text));
  let mut typed = new.clone();
  if let Some(TextItem::Paragraph(p)) = typed.items.get_mut(count / 2) {
    let at = p.runs[0].text.len() / 2;
    p.runs[0].text.insert(at, 'x');
  }
  let mut took: [Vec<Duration>; 3] = Default::default();
  let mut bytes = 0;
  for _ in 0..times {
    let (nb, _, block) = make_notebook(content.clone());
    let mut store = Store::create(MemoryStorage::new(), nb.id, Uuid::from_u128(1)).unwrap();
    store.apply(into_ops(nb), 0).unwrap();
    let mut commit = |content: &TextContent| {
      let t0 = Instant::now();
      let op = store.text_update(block, content).unwrap().expect("change");
      let update = t0.elapsed();
      let size = serde_json::to_string(&op).unwrap().len();
      let t0 = Instant::now();
      store.apply(vec![op], 1).unwrap();
      (update + t0.elapsed(), size)
    };
    let (time, size) = commit(&new);
    took[0].push(time);
    took[1].push(commit(&typed).0);
    bytes = size;
    let folder = store.storage().clone();
    let t0 = Instant::now();
    let _opened = Store::open(folder, Uuid::from_u128(2)).unwrap();
    took[2].push(t0.elapsed());
  }
  let [commit, typing, open] = took.map(|t| stats(&t).0);
  println!(
    "ranges {what:<26} {size:>7} B in {count:>4} paragraphs: {commit:8.4}ms back={typing:8.4}ms read={open:8.4}ms bytes={bytes}"
  );
}

fn bench_ranges(times: usize) {
  let one: Change = |t, i| format!("{}{}{}", &t[..t.len() / 2], i % 10, &t[t.len() / 2..]);
  let ends: Change = |t, i| format!("{} new {t} more {}", i % 10, i % 7);
  let inside: Change = |t, i| format!("X{}{}Y", i % 10, &t[1..t.len() - 1]);
  let other: Change = |t, i| words(1000 + i as u64, t.len());
  let paste: Change = |t, i| {
    let (a, b) = t.split_at(t.len() / 2);
    format!("{a}{}{b}", words(2000 + i as u64, 10_000))
  };
  let paste_and_ends: Change = |t, i| {
    let (a, b) = t.split_at(t.len() / 2);
    format!("start {a}{}{b} end", words(2000 + i as u64, 10_000))
  };
  let ten: Change = |t, i| {
    let mut out = t.to_string();
    for n in (0..10).rev() {
      let at = t.len() * (2 * n + 1) / 20;
      out.replace_range(at..at + 2, &format!("{} {n}", i % 10));
    }
    out
  };
  for (others, size) in [(0, 60), (19, 60), (999, 60), (0, 1000), (0, 200_000)] {
    let text = words(1, size);
    bench_change("one character", &text, others, times, one);
    bench_change("both ends", &text, others, times, ends);
  }
  for size in [1000, 16_000, 200_000] {
    let text = words(1, size);
    bench_change("first and last letter", &text, 0, times, inside);
    bench_change("ten places", &text, 0, times, ten);
    bench_change("another text", &text, 0, times, other);
    bench_change("paste 10 KB", &text, 0, times, paste);
    bench_change("paste 10 KB, both ends", &text, 0, times, paste_and_ends);
  }
  let few = times.div_ceil(4);
  for (size, count) in [
    (500, 1),
    (4000, 1),
    (16_000, 1),
    (60_000, 1),
    (200_000, 1),
    (500, 20),
    (500, 400),
  ] {
    bench_many("many: each e", size, count, few, |t| t.replace('e', "E"));
    bench_many("many: the to le", size, count, few, |t| t.replace("the ", "le "));
    bench_many("many: each 30th word", size, count, few, |t| {
      let word = |(i, w)| if i % 30 == 15 { "changed" } else { w };
      t.split(' ').enumerate().map(word).collect::<Vec<_>>().join(" ")
    });
    bench_many("many: both ends", size, count, few, |t| format!("new {t} end"));
  }
  let long: String = words(3, 20_000).split_whitespace().collect();
  bench_change("one word, both ends", &long, 0, times, inside);
  bench_change("one word, another one", &long, 0, times, |t, i| {
    words(1000 + i as u64, t.len()).split_whitespace().collect()
  });
}

/// Commits that change something each so many bytes: a letter for another one, a word for another one, a word put in.
fn bench_grid(times: usize) {
  let only: Option<usize> = std::env::args().nth(4).map(|n| n.parse().expect("a number of bytes"));
  let texts = [4000, 16_000, 60_000, 200_000, 1_000_000];
  for &text in texts.iter().filter(|n| only.is_none_or(|only| only == **n)) {
    for size in [100, 500, 2000, 10_000, 50_000, 200_000, 1_000_000] {
      if size > text {
        continue;
      }
      for each in [10, 30, 100, 270, 600, 1500, 5000] {
        if each > size {
          continue;
        }
        let places = |t: &str| {
          (0..t.len() / each)
            .map(|n| each * n + each / 2)
            .rev()
            .collect::<Vec<_>>()
        };
        bench_many(&format!("letter each {each}"), size, text / size, times, |t| {
          let mut out = t.to_string();
          for at in places(t) {
            out.replace_range(at..at + 1, "X");
          }
          out
        });
        bench_many(&format!("word in each {each}"), size, text / size, times, |t| {
          let mut out = t.to_string();
          for at in places(t) {
            let at = t[at..].find(' ').map_or(t.len(), |n| at + n);
            out.insert_str(at, " new");
          }
          out
        });
      }
    }
  }
}

fn main() {
  let mut args = std::env::args().skip(1);
  let what = args.next();
  let lines = args.next().map_or(3000, |n| n.parse().expect("a number of lines"));
  match what.as_deref() {
    Some("extra") => {
      bench_restyle("long_fmt", formatted_paragraphs(2000));
      bench_restyle("long_prose", prose_paragraphs(500, 1024));
      bench_big_para();
      bench_many_boxes_key();
      return;
    }
    Some("ranges") => {
      bench_ranges(lines);
      return;
    }
    Some("grid") => {
      bench_grid(lines);
      return;
    }
    Some("removed") => {
      bench_removed("same_style", lines, false);
      bench_removed("bold_next", lines, true);
      return;
    }
    Some("reads") => {
      bench_reads("small", formatted_paragraphs(20), 0);
      bench_reads("long_fmt", formatted_paragraphs(2000), 0);
      bench_reads("long_prose", prose_paragraphs(500, 1024), 0);
      let mut lines_of = prose_paragraphs(100, 80);
      bench_reads("removed_same_style", lines_of.clone(), lines);
      if let TextItem::Paragraph(p) = &mut lines_of.items[50] {
        p.runs[0].style.bold = true;
      }
      bench_reads("removed_bold_next", lines_of, lines);
      return;
    }
    _ => {}
  }
  let small = formatted_paragraphs(20);
  let long_fmt = formatted_paragraphs(2000);
  let long_prose = prose_paragraphs(500, 1024);

  bench_store("small", MemoryStorage::new(), small.clone());
  bench_store("long_fmt", MemoryStorage::new(), long_fmt.clone());
  bench_store("long_prose", MemoryStorage::new(), long_prose.clone());

  bench_editor("small", MemoryStorage::new(), small.clone());
  bench_editor("medium", MemoryStorage::new(), formatted_paragraphs(100));
  bench_editor("long_fmt", MemoryStorage::new(), long_fmt.clone());
  bench_editor("long_prose", MemoryStorage::new(), long_prose.clone());

  bench_switching("small", small.clone());
  bench_switching("long_fmt", long_fmt.clone());
  bench_switching("long_prose", long_prose.clone());
  bench_after_remote("small", small.clone());
  bench_after_remote("long_fmt", long_fmt.clone());
  bench_after_remote("long_prose", long_prose.clone());

  bench_reading("small", small);
  bench_reading("long_fmt", long_fmt.clone());
  bench_reading("long_prose", long_prose);

  let dir = TempDir::new("long-fmt");
  bench_editor("long_fmt_fs", FsStorage::new(&dir.0), long_fmt);
}
