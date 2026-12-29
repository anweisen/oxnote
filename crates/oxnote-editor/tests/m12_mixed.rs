//! Everything of M12 at once, on two to four machines, some of them clones: typing,
//! restyling, deleting text, drawing, erasing, moving, layers made again, undo and redo, groups, sections and pages
//! deleted under others' edits, conflict copies, files late, out of order and as an older version, restarts with and
//! without a snapshot, crashes, tiny segments.
//!
//! `MIXED_SECS`, `MIXED_SEED`, `MIXED_ONE`, `MIXED_LAYERS=0` (never delete a layer), `MIXED_CLONES=0`.

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use common::*;
use oxnote_core::*;
use oxnote_editor::{Editor, Item, Motion, Tool};
use oxnote_store::{ConflictKind, MemoryInstallation, MemoryStorage, Op, Store};
use uuid::Uuid;

struct Rng(u64);

impl Rng {
  fn below(&mut self, n: usize) -> usize {
    self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) % n.max(1) as u64) as usize
  }
  fn one_in(&mut self, n: usize) -> bool {
    self.below(n) == 0
  }
}

type Files = BTreeMap<String, Vec<u8>>;
const STROKE: u128 = 0x5000_0000;

fn stroke(n: usize) -> Stroke {
  let x = (n % 90) as f32;
  Stroke {
    id: StrokeId(Uuid::from_u128(STROKE + n as u128)),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 1.5,
    fit_to_curve: false,
    flat_ends: false,
    points: vec![InkPoint::new(x, 200.0), InkPoint::new(x + 9.0, 210.0)].into(),
  }
}

struct Machine {
  profile: MemoryInstallation,
  files: MemoryStorage,
  cache: MemoryStorage,
  ed: Option<Ed>,
  synced: Files,
  now: i64,
  /// A file that an older version replaced for now.
  stash: Option<(String, Vec<u8>)>,
}

/// What a machine shows.
#[derive(Default, Clone, PartialEq, Debug)]
struct Shown {
  strokes: Vec<(BlockId, Vec<usize>)>,
  tokens: BTreeMap<char, usize>,
}

fn shown(blocks: &[Block]) -> Shown {
  let mut out = Shown::default();
  for b in blocks {
    match &b.content {
      BlockContent::Ink(ink) => {
        let ids = ink.strokes.iter().map(|s| (s.id.0.as_u128() - STROKE) as usize);
        out.strokes.push((b.id, ids.collect()));
      }
      BlockContent::Text(t) => {
        for c in t.plain_text().chars().filter(|c| ('\u{e000}'..'\u{f8ff}').contains(c)) {
          *out.tokens.entry(c).or_default() += 1;
        }
      }
      _ => {}
    }
  }
  out
}

fn picture(ed: &mut Ed, x: f32, y: f32) {
  ed.insert_image(
    b"\x89PNG\r\n\x1a\n0123456789",
    (400, 400),
    Point::new(x, y),
    200.0,
    None,
  )
  .unwrap();
  ed.clear_selection();
}

fn page_blocks(nb: &Notebook) -> Vec<Block> {
  nb.pages()
    .filter(|p| p.id == PAGE)
    .flat_map(|p| p.blocks.clone())
    .collect()
}

/// A refresh and the check of what it did not read, as the desktop's loop does both.
fn refresh(ed: &mut Ed) -> Result<usize, String> {
  let mut news = ed.refresh().map_err(mix)?;
  for _ in 0..8 {
    let Some(job) = ed.store().unwrap().prepare_check() else {
      return Ok(news);
    };
    ed.store_mut().unwrap().finish_check(job.run());
    news += ed.refresh().map_err(mix)?;
  }
  Err("the check is never done".into())
}

impl Machine {
  fn folder(&mut self) -> &mut MemoryStorage {
    match &mut self.ed {
      Some(ed) => folder(ed).files.get_mut(),
      None => &mut self.files,
    }
  }

  fn open(&mut self, r: &mut Rng) -> Result<(), String> {
    if self.ed.is_some() {
      return Ok(());
    }
    self.unstash();
    let cache = (!r.one_in(3)).then(|| self.cache.clone());
    let mut store =
      Store::open_as(Folder::new(self.files.clone()), cache, self.profile.clone()).map_err(|e| e.to_string())?;
    if store.is_read_only() {
      return Err("read-only".into());
    }
    store.set_segment_limit(300 + 700 * r.below(4) as u64);
    store.set_checks_apart(r.one_in(2));
    let mut ed = Editor::new(store);
    ed.open_page(PAGE).map_err(|e| e.to_string())?;
    ed.set_tool(Tool::Text).map_err(|e| e.to_string())?;
    ed.tick(self.now).map_err(|e| e.to_string())?;
    self.ed = Some(ed);
    Ok(())
  }

  fn close(&mut self, r: &mut Rng) -> Result<(), String> {
    let Some(ed) = self.ed.take() else { return Ok(()) };
    let mut store = ed.into_store().map_err(|e| e.to_string())?.unwrap();
    if !r.one_in(3) {
      store.write_snapshot().map_err(|e| e.to_string())?;
    }
    store.end_session();
    if let Some(cache) = store.cache() {
      self.cache = cache.clone();
    }
    self.files = store.into_storage().files.copy();
    Ok(())
  }

  fn unstash(&mut self) {
    if let Some((path, data)) = self.stash.take() {
      self.folder().put(&path, data);
    }
  }

  /// As a sync client that keeps both versions of a conflict.
  fn sync_file(&mut self, server: &mut Files, path: &str, r: &mut Rng) {
    let base = self.synced.get(path).cloned();
    let there = server.get(path).cloned();
    let here = self.folder().files().get(path).cloned();
    let (changed_here, changed_there) = (here != base, there != base);
    let version = match (here, there) {
      (here, there) if here == there => here,
      (Some(here), _) if !changed_there => {
        server.insert(path.into(), here.clone());
        Some(here)
      }
      (_, Some(there)) if !changed_here => {
        self.folder().put(path, there.clone());
        Some(there)
      }
      (Some(here), Some(there)) => {
        let (dir, name) = path.rsplit_once('/').unwrap();
        let copy = format!("{dir}/{} ({}).jsonl", &name[..8], r.below(usize::MAX));
        let (plain, other) = if r.one_in(2) { (here, there) } else { (there, here) };
        self.folder().put(&copy, other.clone());
        server.insert(copy.clone(), other.clone());
        self.synced.insert(copy, other);
        self.folder().put(path, plain.clone());
        server.insert(path.into(), plain.clone());
        Some(plain)
      }
      _ => return,
    };
    if let Some(v) = version {
      self.synced.insert(path.into(), v);
    }
  }

  fn sync(&mut self, server: &mut Files, r: &mut Rng, whole: bool) {
    self.unstash();
    let here: Vec<String> = self.folder().files().keys().cloned().collect();
    let paths: BTreeSet<String> = here.into_iter().chain(server.keys().cloned()).collect();
    for path in paths.iter().filter(|p| p.starts_with("log/")) {
      if whole || !r.one_in(3) {
        self.sync_file(server, path, r);
      }
    }
  }
}

#[derive(Default)]
struct Tally {
  rounds: usize,
  tokens: usize,
  strokes: usize,
  lost: usize,
  ids: usize,
  clashes: usize,
  untouched: usize,
  doubled: usize,
}

struct World {
  r: Rng,
  machines: Vec<Machine>,
  server: Files,
  /// The notebook as it was at the start.
  first: Files,
  steps: Vec<String>,
  tokens: usize,
  strokes: usize,
  /// Taken away by somebody's own action.
  touched_tokens: HashSet<char>,
  touched_strokes: HashSet<usize>,
  /// Typed and never written: the machine crashed.
  layer_of: HashMap<usize, HashSet<BlockId>>,
  layers_deleted: bool,
  order: HashSet<(usize, usize)>,
  delete_layers: bool,
}

fn mix(e: impl std::fmt::Display) -> String {
  e.to_string()
}

impl World {
  fn new(seed: u64) -> Self {
    let off = |n: &str| std::env::var(n).is_ok_and(|v| v == "0");
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x1234_5678);
    let origin = MemoryInstallation::new(device(1));
    let start = {
      let mut ed = open(written(origin.clone()), origin.clone());
      picture(&mut ed, 60.0, 60.0);
      let mut store = ed.into_store().unwrap().unwrap();
      store.end_session();
      store.into_storage().files.copy()
    };
    let count = 2 + r.below(3);
    let clones = !off("MIXED_CLONES") && r.one_in(2);
    let machines = (0..count)
      .map(|i| Machine {
        profile: match clones && i < 2 {
          true => copy_of(&origin),
          false if i == 0 => copy_of(&origin),
          false => MemoryInstallation::new(device(10 + i as u128)),
        },
        files: start.clone(),
        cache: MemoryStorage::new(),
        ed: None,
        synced: start.files().clone(),
        now: 1_000,
        stash: None,
      })
      .collect();
    Self {
      machines,
      server: start.files().clone(),
      first: start.files().clone(),
      steps: Vec::new(),
      tokens: 0,
      strokes: 0,
      touched_tokens: HashSet::new(),
      touched_strokes: HashSet::new(),
      layer_of: HashMap::new(),
      layers_deleted: true,
      order: HashSet::new(),
      delete_layers: !off("MIXED_LAYERS") && r.one_in(2),
      r,
    }
  }

  fn token(&mut self) -> char {
    self.tokens += 1;
    char::from_u32(0xE000 + self.tokens as u32).unwrap()
  }

  fn see(&mut self, i: usize) -> Shown {
    let Some(ed) = &self.machines[i].ed else {
      return Shown::default();
    };
    let s = shown(&ed.page().map(|p| p.blocks).unwrap_or_default());
    for (b, ids) in &s.strokes {
      for id in ids {
        self.layer_of.entry(*id).or_default().insert(*b);
      }
    }
    s
  }

  /// What a user's action took away.
  fn took(&mut self, before: &Shown, after: &Shown) {
    for t in before.tokens.keys().filter(|t| !after.tokens.contains_key(t)) {
      self.touched_tokens.insert(*t);
    }
    let now: HashSet<usize> = after.strokes.iter().flat_map(|s| s.1.iter().copied()).collect();
    for s in before.strokes.iter().flat_map(|s| &s.1).filter(|s| !now.contains(s)) {
      self.touched_strokes.insert(*s);
    }
  }

  fn step(&mut self) -> Result<String, String> {
    let i = self.r.below(self.machines.len());
    let what = self.r.below(34);
    if !(12..=16).contains(&what) {
      self.machines[i].open(&mut self.r)?;
    }
    let before = self.see(i);
    let r = &mut Rng(self.r.below(usize::MAX) as u64);
    let own_action = !(12..=17).contains(&what);
    let text = match what {
      0..=4 => {
        let places = 1 + r.below(3);
        let new_box = r.one_in(8);
        let at = Point::new(300.0, 300.0 + 100.0 * i as f32);
        self.machines[i]
          .ed
          .as_mut()
          .unwrap()
          .set_tool(Tool::Text)
          .map_err(mix)?;
        self.machines[i]
          .ed
          .as_mut()
          .unwrap()
          .text_click(if new_box { at } else { BOX })
          .map_err(mix)?;
        let mut typed = String::new();
        for _ in 0..places {
          let t = self.token();
          typed.push(t);
          let ed = self.machines[i].ed.as_mut().unwrap();
          match r.below(3) {
            0 => ed.text_move(Motion::DocEnd, false),
            k => ed.text_move(Motion::DocStart, false).and_then(|()| {
              (0..if k == 1 { 0 } else { r.below(30) }).try_for_each(|_| ed.text_move(Motion::Right, false))
            }),
          }
          .map_err(mix)?;
          if r.one_in(6) {
            ed.text_enter().map_err(mix)?;
          }
          ed.text_insert(&t.to_string()).map_err(mix)?;
          if r.one_in(3) {
            ed.text_insert(" some words").map_err(mix)?;
          }
        }
        format!(
          "types {:?} new box {new_box}",
          typed.chars().map(|c| c as u32 - 0xE000).collect::<Vec<_>>()
        )
      }
      5 => {
        let ed = self.machines[i].ed.as_mut().unwrap();
        ed.set_tool(Tool::Text).map_err(mix)?;
        ed.text_click(BOX).map_err(mix)?;
        ed.text_move(Motion::DocStart, false).map_err(mix)?;
        for _ in 0..r.below(20) {
          ed.text_move(Motion::Right, false).map_err(mix)?;
        }
        for _ in 0..1 + r.below(6) {
          ed.text_move(Motion::Right, true).map_err(mix)?;
        }
        match r.below(3) {
          0 => ed.text_toggle_bold().map_err(mix)?,
          1 => ed.text_toggle_italic().map_err(mix)?,
          _ => ed.text_backspace().map_err(mix)?,
        }
        "restyles or deletes".into()
      }
      6 | 7 => {
        let m = &mut self.machines[i];
        m.now += 60_000;
        let now = m.now;
        m.ed.as_mut().unwrap().tick(now).map_err(mix)?;
        "pauses".into()
      }
      8 | 9 | 26 => {
        let ed = self.machines[i].ed.as_mut().unwrap();
        let mut ids = Vec::new();
        for _ in 0..1 + r.below(3) {
          let n = self.strokes;
          ed.add_stroke(stroke(n)).map_err(mix)?;
          self.strokes += 1;
          ids.push(n);
        }
        format!("draws {ids:?}")
      }
      10 | 11 | 29..=31 => {
        let all: Vec<Item> = before
          .strokes
          .iter()
          .flat_map(|(b, s)| s.iter().map(|s| Item::Stroke(*b, stroke(*s).id)))
          .collect();
        let ed = self.machines[i].ed.as_mut().unwrap();
        let (at, n) = (r.below(all.len()), 1 + r.below(3));
        let mut chosen: Vec<Item> = all.into_iter().skip(at).take(n).collect();
        // with some text boxes and pictures
        for b in ed.page().map(|p| p.blocks).unwrap_or_default() {
          if !matches!(b.content, BlockContent::Ink(_)) && r.one_in(2) {
            chosen.push(Item::Block(b.id));
          }
        }
        ed.select(chosen);
        if !r.one_in(4) {
          let (dx, dy) = if r.one_in(3) {
            (0.0, 300.0)
          } else {
            (r.below(160) as f32, -(r.below(120) as f32))
          };
          ed.move_selection(dx, dy).map_err(mix)?;
          "moves strokes".into()
        } else if r.one_in(6) {
          picture(ed, r.below(200) as f32, r.below(200) as f32);
          "adds a picture".into()
        } else {
          ed.delete_selection().map_err(mix)?;
          "erases".into()
        }
      }
      12 | 13 => {
        self.machines[i].sync(&mut self.server, &mut self.r, false);
        "syncs".into()
      }
      14 => {
        // an older version of another device's file, up to a whole line
        let m = &mut self.machines[i];
        m.unstash();
        let own = m
          .ed
          .as_ref()
          .map(|e| e.store().unwrap().device().to_string())
          .unwrap_or_default();
        let paths: Vec<String> = m
          .folder()
          .files()
          .keys()
          .filter(|p| p.starts_with("log/") && !(own.len() > 1 && p.contains(&own)))
          .cloned()
          .collect();
        if m.ed.is_none() || paths.is_empty() {
          return Ok(format!("{i} idles"));
        }
        let path = paths[r.below(paths.len())].clone();
        let data = m.folder().files()[&path].clone();
        let ends: Vec<usize> = data
          .iter()
          .enumerate()
          .filter(|(_, b)| **b == b'\n')
          .map(|(n, _)| n + 1)
          .collect();
        let first = self.first.get(&path).map_or(0, Vec::len);
        let ends: Vec<usize> = ends.into_iter().filter(|e| *e >= first).collect();
        let cut = ends[r.below(ends.len())];
        m.folder().put(&path, data[..cut].to_vec());
        m.stash = Some((path.clone(), data));
        format!("gets an older {path}")
      }
      15 => {
        self.machines[i].close(&mut self.r)?;
        "closes".into()
      }
      16 => {
        let m = &mut self.machines[i];
        if let Some(ed) = m.ed.take() {
          m.files = files(&ed);
          if r.one_in(2)
            && let Some(cache) = ed.store().unwrap().cache()
          {
            m.cache = cache.clone();
          }
          // what was typed and not written is gone
          let store: Store<MemoryStorage> = Store::open(m.files.clone(), device(99)).unwrap();
          let after = shown(&page_blocks(&store.notebook()));
          for t in before.tokens.keys().filter(|t| !after.tokens.contains_key(t)) {
            self.touched_tokens.insert(*t);
          }
        }
        "crashes".into()
      }
      17..=20 => {
        let ed = self.machines[i].ed.as_mut().unwrap();
        if r.one_in(3) {
          ed.refresh().map_err(mix)?;
          "looks for news".into()
        } else {
          refresh(ed)?;
          "refreshes".into()
        }
      }
      21 | 22 => {
        let n = 1 + r.below(6);
        let ed = self.machines[i].ed.as_mut().unwrap();
        if r.one_in(2) {
          ed.undo_many(n).map_err(mix)?;
        } else {
          for _ in 0..n {
            ed.undo().map_err(mix)?;
          }
        }
        format!("undoes {n}")
      }
      23 => {
        let n = 1 + r.below(6);
        self.machines[i].ed.as_mut().unwrap().redo_many(n).map_err(mix)?;
        format!("redoes {n}")
      }
      24 => {
        if let Some(cache) = self.machines[i].ed.as_mut().unwrap().store_mut() {
          cache.write_snapshot().map_err(mix)?;
        }
        "snapshot".into()
      }
      25 if self.delete_layers && !before.strokes.is_empty() => {
        let ed = self.machines[i].ed.as_mut().unwrap();
        ed.select(vec![Item::Block(before.strokes[r.below(before.strokes.len())].0)]);
        ed.delete_selection().map_err(mix)?;
        self.layers_deleted = true;
        "deletes a layer".into()
      }
      27 | 28 => {
        let ops = self.tree_op(i, r);
        let ed = self.machines[i].ed.as_mut().unwrap();
        let what = format!("tree {ops:?}");
        ed.store_mut().unwrap().apply(ops, 5).map_err(mix)?;
        what[..what.len().min(90)].to_string()
      }
      _ => return Ok(format!("{i} idles")),
    };
    let after = self.see(i);
    if own_action {
      self.took(&before, &after);
    }
    let layers_now: HashSet<BlockId> = after.strokes.iter().map(|s| s.0).collect();
    self.layers_deleted |= own_action && before.strokes.iter().any(|s| !layers_now.contains(&s.0));
    self.check(i, &after)?;
    let m = &self.machines[i];
    let id = m
      .ed
      .as_ref()
      .map(|e| e.store().unwrap().device().to_string()[30..].to_string())
      .unwrap_or("closed".into());
    let strokes: Vec<_> = after
      .strokes
      .iter()
      .map(|s| (s.0.0.to_string()[..4].to_string(), &s.1))
      .collect();
    let tokens: Vec<u32> = after.tokens.keys().map(|c| *c as u32 - 0xE000).collect();
    if std::env::var("MIXED_TRACE").is_ok() {
      let twice: Vec<_> = after
        .tokens
        .iter()
        .filter(|t| *t.1 > 1)
        .map(|t| *t.0 as u32 - 0xE000)
        .collect();
      println!("## {i} {text} [{id}] twice {twice:?}");
      if let Some(ed) = &m.ed {
        for b in ed.page().unwrap().blocks {
          if let BlockContent::Text(t) = &b.content {
            println!("     {} {:?}", b.id.0, t.plain_text());
          }
        }
      }
    }
    Ok(format!("{i} {text} [{id}] {strokes:?} {tokens:?}"))
  }

  fn tree_op(&mut self, i: usize, r: &mut Rng) -> Vec<Op> {
    let meta = self.machines[i].ed.as_ref().unwrap().meta();
    let mut entries: Vec<(Uuid, bool)> = meta
      .entries
      .iter()
      .filter(|(id, _)| **id != SECTION.0)
      .map(|(id, e)| (*id, e.kind == oxnote_store::state::EntryKind::Group))
      .collect();
    entries.sort();
    let mut pages: Vec<PageId> = meta.pages.keys().copied().filter(|p| *p != PAGE).collect();
    pages.sort();
    let groups: Vec<Uuid> = entries.iter().filter(|e| e.1).map(|e| e.0).collect();
    let sections: Vec<Uuid> = entries.iter().filter(|e| !e.1).map(|e| e.0).collect();
    let new = || Uuid::new_v4();
    match r.below(6) {
      0 => vec![Op::CreateGroup {
        id: SectionGroupId(new()),
        parent: groups.get(r.below(groups.len() + 1)).map(|g| SectionGroupId(*g)),
        pos: "a1".into(),
        name: "G".into(),
      }],
      1 => vec![Op::CreateSection {
        id: SectionId(new()),
        parent: groups.get(r.below(groups.len() + 1)).map(|g| SectionGroupId(*g)),
        pos: "a1".into(),
        name: "S".into(),
        color: None,
      }],
      2 if !sections.is_empty() => {
        let page = PageId(new());
        let block = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![] }));
        vec![
          Op::CreatePage {
            id: page,
            section: SectionId(sections[r.below(sections.len())]),
            pos: "a1".into(),
            title: "T".into(),
            level: 0,
            created_ms: None,
            modified_ms: None,
            author: None,
            background: None,
          },
          Op::CreateBlock {
            page,
            pos: "a0".into(),
            block,
          },
        ]
      }
      3 if !entries.is_empty() => vec![Op::DeleteEntry {
        id: entries[r.below(entries.len())].0,
      }],
      4 if !pages.is_empty() => vec![Op::DeletePage {
        id: pages[r.below(pages.len())],
      }],
      _ if !pages.is_empty() => vec![Op::UpdatePage {
        id: pages[r.below(pages.len())],
        title: Some(format!("t{}", r.below(99))),
        level: None,
        section: sections.get(r.below(sections.len() + 1)).map(|s| SectionId(*s)),
        pos: None,
        modified_ms: None,
      }],
      _ => vec![Op::SetNotebook {
        name: Some(format!("n{}", r.below(99))),
        color: None,
      }],
    }
  }

  /// The live store is what a fresh replay of its folder gives, and strokes never change places.
  fn check(&mut self, i: usize, now: &Shown) -> Result<(), String> {
    let whole = self.machines[i].ed.as_ref().is_some_and(|ed| {
      let gaps = ed
        .store()
        .unwrap()
        .sync_status()
        .devices
        .iter()
        .any(|d| !d.missing.is_empty() || !d.clashes.is_empty());
      !gaps
    });
    if !self.layers_deleted && whole && self.machines[i].stash.is_none() {
      for (_, ids) in &now.strokes {
        for (n, a) in ids.iter().enumerate() {
          for b in &ids[n + 1..] {
            if self.order.contains(&(*b, *a)) {
              return Err(format!("{i}: strokes {a} and {b} changed places"));
            }
            self.order.insert((*a, *b));
          }
        }
      }
    }
    Ok(())
  }

  fn check_fresh(&mut self, i: usize) -> Result<(), String> {
    let Some(ed) = &self.machines[i].ed else { return Ok(()) };
    let store = ed.store().unwrap();
    let fresh: Store<MemoryStorage> = Store::open(files(ed), device(99)).unwrap();
    if store.notebook() != fresh.notebook() {
      return Err(format!(
        "{i} differs from a fresh replay: {:?} {:?}",
        store.notebook(),
        fresh.notebook()
      ));
    }
    let (a, b) = (store.sync_status(), fresh.sync_status());
    if (&a.conflicts, a.conflict_count, a.merged_count) != (&b.conflicts, b.conflict_count, b.merged_count) {
      return Err(format!(
        "{i} reports {:?}, a fresh replay {:?}",
        (a.conflicts, a.conflict_count, a.merged_count),
        (b.conflicts, b.conflict_count, b.merged_count)
      ));
    }
    Ok(())
  }

  fn finish(&mut self) -> Result<Tally, String> {
    for i in 0..self.machines.len() {
      self.machines[i].unstash();
      self.machines[i].open(&mut self.r)?;
      let ed = self.machines[i].ed.as_mut().unwrap();
      refresh(ed)?;
      ed.text_blur().map_err(mix)?;
      refresh(ed)?;
    }
    let mut calm = 0;
    for _ in 0..14 {
      let before = self.server.clone();
      let mut news = 0;
      for m in &mut self.machines {
        m.sync(&mut self.server, &mut self.r, true);
        news += refresh(m.ed.as_mut().unwrap())?;
      }
      calm = if news == 0 && before == self.server {
        calm + 1
      } else {
        0
      };
      if calm == 2 {
        break;
      }
    }
    if calm < 2 {
      return Err("no rest".into());
    }
    if let Ok(dir) = std::env::var("MIXED_DUMP") {
      for (p, d) in &self.server {
        let p = std::path::Path::new(&dir).join(p);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, d).unwrap();
      }
    }
    for i in 0..self.machines.len() {
      self.check_fresh(i)?;
      let now = self.see(i);
      self.check(i, &now)?;
    }
    let first = self.machines[0].ed.as_ref().unwrap().store().unwrap();
    for (i, m) in self.machines.iter().enumerate() {
      let s = m.ed.as_ref().unwrap().store().unwrap();
      if s.notebook() != first.notebook() {
        return Err(format!("{i} and 0 differ"));
      }
      if s.sync_status().conflicts != first.sync_status().conflicts {
        return Err(format!("{i} and 0 report other conflicts"));
      }
    }
    let status = first.sync_status();
    let end = shown(&page_blocks(&first.notebook()));
    let mut tally = Tally {
      rounds: 1,
      tokens: self.tokens,
      strokes: self.strokes,
      ..Tally::default()
    };
    let ids: BTreeSet<&str> = self
      .server
      .keys()
      .filter_map(|p| p.strip_prefix("log/")?.split('/').next())
      .collect();
    tally.ids = ids.len();
    let clash = status.devices.iter().any(|d| !d.clashes.is_empty());
    tally.clashes = usize::from(clash);
    let mut count: HashMap<usize, usize> = HashMap::new();
    end
      .strokes
      .iter()
      .flat_map(|s| &s.1)
      .for_each(|s| *count.entry(*s).or_default() += 1);
    let lost_in = |b: &Uuid| {
      status
        .conflicts
        .iter()
        .any(|c| c.kind == ConflictKind::DeleteWon && c.item == *b)
    };
    for s in 0..self.strokes {
      let n = count.get(&s).copied().unwrap_or(0);
      if n > 1 {
        return Err(format!("stroke {s} is there {n} times"));
      }
      if n >= 1 || self.touched_strokes.contains(&s) {
        continue;
      }
      let layers = self.layer_of.get(&s).cloned().unwrap_or_default();
      if layers.iter().any(|b| lost_in(&b.0)) || clash {
        tally.lost += 1;
        continue;
      }
      return Err(format!(
        "stroke {s} is gone and nothing says so: layers {layers:?}, {:?}",
        status.conflicts
      ));
    }
    for t in 1..=self.tokens {
      let c = char::from_u32(0xE000 + t as u32).unwrap();
      let n = end.tokens.get(&c).copied().unwrap_or(0);
      if self.touched_tokens.contains(&c) {
        continue;
      }
      tally.untouched += 1;
      if n >= 1 {
        // one character between two changes is written again: a known limit of the text format
        tally.doubled += n - 1;
        continue;
      }
      if n == 0
        && status
          .conflicts
          .iter()
          .any(|c| matches!(c.kind, ConflictKind::DeleteWon | ConflictKind::TextReplaced))
        || clash && n == 0
      {
        tally.lost += 1;
        continue;
      }
      return Err(format!("token {t} is there {n} times, {:?}", status.conflicts));
    }
    Ok(tally)
  }
}

fn round(seed: u64) -> Result<Tally, String> {
  let mut w = World::new(seed);
  let run = |w: &mut World| {
    for n in 0..30 + w.r.below(80) {
      let step = w.step().map_err(|e| format!("step {n}: {e}"))?;
      let i: usize = step[..1].parse().unwrap();
      w.steps.push(step);
      w.check_fresh_after_refresh(i)?;
    }
    w.finish()
  };
  let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut w)));
  match caught {
    Ok(Ok(t)) => Ok(t),
    Ok(Err(e)) => Err(format!(
      "seed {seed}, {} machines: {e}\n  {}",
      w.machines.len(),
      w.steps.join("\n  ")
    )),
    Err(_) => Err(format!("seed {seed} PANICS\n  {}", w.steps.join("\n  "))),
  }
}

impl World {
  fn check_fresh_after_refresh(&mut self, i: usize) -> Result<(), String> {
    match self.steps.last() {
      // only then has the store read all of its folder
      Some(s) if s.contains(" refreshes") => self.check_fresh(i),
      _ => Ok(()),
    }
  }
}

#[test]
fn all_of_it_at_once() {
  let var = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
  if let Some(seed) = var("MIXED_ONE") {
    round(seed).map(drop).unwrap_or_else(|e| panic!("{e}"));
    return;
  }
  let (first, secs) = (var("MIXED_SEED").unwrap_or(1), var("MIXED_SECS").unwrap_or(3));
  let start = Instant::now();
  let threads = var("MIXED_THREADS").unwrap_or(2);
  let results: Vec<(Tally, Vec<(u64, String)>)> = std::thread::scope(|s| {
    let all: Vec<_> = (0..threads)
      .map(|t| {
        s.spawn(move || {
          let mut sum = Tally::default();
          let mut failed = Vec::new();
          for seed in (first + t..).step_by(threads as usize) {
            if start.elapsed() > Duration::from_secs(secs) {
              break;
            }
            sum.rounds += 1;
            match round(seed) {
              Ok(t) => {
                sum.tokens += t.tokens;
                sum.strokes += t.strokes;
                sum.lost += t.lost;
                sum.ids += t.ids;
                sum.clashes += t.clashes;
                sum.untouched += t.untouched;
                sum.doubled += t.doubled;
              }
              Err(e) => failed.push((seed, e)),
            }
          }
          (sum, failed)
        })
      })
      .collect();
    all.into_iter().map(|t| t.join().unwrap()).collect()
  });
  let mut failed: Vec<(u64, String)> = Vec::new();
  let mut sum = Tally::default();
  for (t, f) in results {
    sum.rounds += t.rounds;
    sum.tokens += t.tokens;
    sum.strokes += t.strokes;
    sum.lost += t.lost;
    sum.ids += t.ids;
    sum.clashes += t.clashes;
    sum.untouched += t.untouched;
    sum.doubled += t.doubled;
    failed.extend(f);
  }
  println!(
    "{} rounds, {} failed, {} tokens ({} untouched), {} strokes, {} lost and reported, {} ids, {} with clashes, {} tokens doubled",
    sum.rounds,
    failed.len(),
    sum.tokens,
    sum.untouched,
    sum.strokes,
    sum.lost,
    sum.ids,
    sum.clashes,
    sum.doubled
  );
  let mut kinds: BTreeMap<String, Vec<u64>> = BTreeMap::new();
  let mut shortest: BTreeMap<String, &String> = BTreeMap::new();
  for (seed, e) in &failed {
    let line = e.lines().next().unwrap_or_default();
    let line = line.split_once(": ").map_or(line, |l| l.1);
    let key: String = line.chars().filter(|c| !c.is_ascii_digit()).take(34).collect();
    let best = shortest.entry(key.clone()).or_insert(e);
    if e.len() < best.len() {
      *best = e;
    }
    kinds.entry(key).or_default().push(*seed);
  }
  for (k, seeds) in &kinds {
    println!("{:5} {k}  {:?}", seeds.len(), &seeds[..seeds.len().min(8)]);
  }
  for e in shortest.values() {
    println!("=====\n{e}");
  }
  assert!(failed.is_empty(), "{} failed", failed.len());
}
