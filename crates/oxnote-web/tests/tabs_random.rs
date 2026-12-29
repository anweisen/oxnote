//! Browser tabs that save one folder as `web/main.js` does, beside a desktop that syncs into it.
//! Typing, strokes, erasing, undo and redo, layers and a page deleted, saves that die, tabs that close without saving,
//! logs that cannot be read, a browser profile that comes back as it was, with and without Web Locks.
//!
//! `TABS_SECS`, `TABS_THREADS`, `TABS_SEED`, `TABS_ONE`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::{Duration, Instant};

use oxnote_core::*;
use oxnote_editor::{Editor, Item, Motion, Tool};
use oxnote_store::{ConflictKind, Installation, MemoryInstallation, MemoryStorage, Op, Store, parse_segment};
use oxnote_web::notebook::{FolderNews, HeldLocks, Opened, lock_candidates, open_files};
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
const PAGE: PageId = PageId(Uuid::from_u128(5));
const BOX: Point = Point { x: 40.0, y: 40.0 };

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

fn start() -> Files {
  let mut store = Store::create(
    MemoryStorage::new(),
    NotebookId(Uuid::from_u128(1)),
    Uuid::from_u128(77),
  )
  .unwrap();
  let mut text = TextContent::default();
  text.items = vec![TextItem::Paragraph(Paragraph {
    runs: vec![TextRun {
      text: "shared".into(),
      ..Default::default()
    }],
    ..Default::default()
  })];
  let section = SectionId(Uuid::from_u128(4));
  store
    .apply(
      vec![
        Op::CreateSection {
          id: section,
          parent: None,
          pos: "a0".into(),
          name: "S".into(),
          color: None,
        },
        Op::CreatePage {
          id: PAGE,
          section,
          pos: "a0".into(),
          title: "T".into(),
          level: 0,
          created_ms: None,
          modified_ms: None,
          author: None,
          background: None,
        },
        Op::CreateBlock {
          page: PAGE,
          pos: "a0".into(),
          block: Block::new(Point::new(30.0, 30.0), BlockContent::Text(text)),
        },
      ],
      1,
    )
    .unwrap();
  store
    .into_storage()
    .files()
    .iter()
    .map(|(p, b)| (format!("N/{p}"), b.clone()))
    .collect()
}

#[derive(Default, Clone)]
struct Shown {
  strokes: BTreeMap<usize, usize>,
  tokens: BTreeMap<char, usize>,
  layers: Vec<(BlockId, Vec<usize>)>,
  texts: Vec<(BlockId, Vec<char>)>,
}

fn shown(blocks: &[Block]) -> Shown {
  let mut out = Shown::default();
  for b in blocks {
    match &b.content {
      BlockContent::Ink(ink) => {
        let ids: Vec<usize> = ink
          .strokes
          .iter()
          .map(|s| (s.id.0.as_u128() - STROKE) as usize)
          .collect();
        ids.iter().for_each(|s| *out.strokes.entry(*s).or_default() += 1);
        out.layers.push((b.id, ids));
      }
      BlockContent::Text(t) => {
        let plain = t.plain_text();
        let tokens = plain.chars().filter(|c| ('\u{e000}'..'\u{f8ff}').contains(c));
        let tokens: Vec<char> = tokens.collect();
        for c in &tokens {
          *out.tokens.entry(*c).or_default() += 1;
        }
        out.texts.push((b.id, tokens));
      }
      _ => {}
    }
  }
  out
}

struct Tab {
  open: Opened,
  /// The log files as this page last read or wrote them (`logFiles`).
  logs: Files,
  held: BTreeSet<Uuid>,
}

struct Desktop {
  ed: Option<Editor<MemoryStorage>>,
  files: Files,
  me: MemoryInstallation,
}

struct World {
  r: Rng,
  folder: Files,
  /// The log cannot be read now.
  away: bool,
  stored: String,
  older: Option<String>,
  tabs: Vec<Option<Tab>>,
  web_locks: bool,
  /// The user may clear the site's data.
  cleared: bool,
  /// A copy of the browser profile writes on another machine.
  copied: bool,
  copy: Desktop,
  locked: BTreeSet<Uuid>,
  desktop: Desktop,
  strokes: usize,
  tokens: usize,
  gone_strokes: HashSet<usize>,
  gone_tokens: HashSet<char>,
  layer_of: BTreeMap<usize, BTreeSet<BlockId>>,
  text_of: BTreeMap<char, BTreeSet<BlockId>>,
  steps: Vec<String>,
  now: i64,
}

fn logs(files: &Files) -> Files {
  files
    .iter()
    .filter(|(p, _)| p.starts_with("N/log/"))
    .map(|(p, b)| (p.clone(), b.clone()))
    .collect()
}

fn blocks<S: oxnote_store::Storage>(ed: &Editor<S>) -> Vec<Block> {
  ed.page().map(|p| p.blocks).unwrap_or_default()
}

impl World {
  fn new(seed: u64) -> Self {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x77);
    let folder = start();
    let tabs = 1 + r.below(3);
    Self {
      desktop: Desktop {
        ed: None,
        files: folder.clone(),
        me: MemoryInstallation::new(Uuid::from_u128(500)),
      },
      folder,
      away: false,
      stored: String::new(),
      older: None,
      tabs: (0..tabs).map(|_| None).collect(),
      web_locks: !r.one_in(3),
      cleared: r.one_in(3),
      copied: r.one_in(3),
      copy: Desktop {
        ed: None,
        files: start(),
        me: MemoryInstallation::default(),
      },
      locked: BTreeSet::new(),
      strokes: 0,
      tokens: 0,
      gone_strokes: HashSet::new(),
      gone_tokens: HashSet::new(),
      layer_of: BTreeMap::new(),
      text_of: BTreeMap::new(),
      steps: Vec::new(),
      now: 1000,
      r,
    }
  }

  fn take(&mut self, held: &mut BTreeSet<Uuid>, id: Uuid) -> bool {
    held.contains(&id) || self.locked.insert(id) && held.insert(id)
  }

  fn give(open: &Opened, me: Option<&MemoryInstallation>, held: &BTreeSet<Uuid>, spare: Option<Uuid>) {
    let devices: Vec<Uuid> = held.iter().copied().filter(|d| Some(*d) != spare).collect();
    let json = format!(
      r#"{{"notebook":"{}","devices":{},"spare":{}}}"#,
      Uuid::from_u128(1),
      serde_json::to_string(&devices).unwrap(),
      serde_json::to_string(&spare).unwrap()
    );
    let locks: HeldLocks = serde_json::from_str(&json).unwrap();
    locks.give(me.unwrap_or(open.installation()));
  }

  /// `tendLocks`.
  fn tend(&mut self, t: &mut Tab, has: bool) {
    if !self.web_locks {
      return;
    }
    let w = serde_json::to_value(t.open.writer().unwrap()).unwrap();
    let id = |k: &str| w[k].as_str().and_then(|s| s.parse::<Uuid>().ok());
    let mut names = BTreeSet::new();
    let mut spare = None;
    if has {
      let s = id("spare")
        .unwrap_or_else(|| Uuid::from_u64_pair(self.r.below(usize::MAX) as u64, self.r.below(usize::MAX) as u64));
      for d in [id("device").unwrap(), s] {
        if self.take(&mut t.held, d) {
          names.insert(d);
        }
      }
      spare = names.contains(&s).then_some(s);
    }
    Self::give(&t.open, None, &names, spare);
    for d in std::mem::take(&mut t.held) {
      if names.contains(&d) {
        t.held.insert(d);
      } else {
        self.locked.remove(&d);
      }
    }
  }

  fn read_folder(&self) -> (Files, Vec<(String, String)>) {
    if !self.away {
      return (self.folder.clone(), Vec::new());
    }
    let (l, rest): (Files, Files) = self
      .folder
      .clone()
      .into_iter()
      .partition(|(p, _)| p.starts_with("N/log/"));
    (rest, l.into_keys().map(|p| (p, "away".to_string())).collect())
  }

  fn open(&mut self, i: usize) -> Result<(), String> {
    let me = MemoryInstallation::default();
    me.load_json(&self.stored);
    let mut held = BTreeSet::new();
    let (files, bad) = self.read_folder();
    if self.web_locks {
      let (_, devices) = lock_candidates(files["N/oxnote.json"].clone(), &self.stored).unwrap();
      let spare = Uuid::from_u64_pair(self.r.below(usize::MAX) as u64, self.r.below(usize::MAX) as u64);
      for d in devices.into_iter().chain([spare]) {
        self.take(&mut held, d);
      }
      let mine: Vec<Uuid> = held.iter().copied().filter(|d| *d != spare).collect();
      me.set_locks(NotebookId(Uuid::from_u128(1)), mine, Some(spare));
    }
    let mut open = open_files(files.clone().into_iter().collect(), bad, &me, Vec::new()).map_err(|e| e.to_string())?;
    self.stored = me.to_json();
    open.note_stored(&self.stored);
    let _ = open.editor.open_page(PAGE);
    let mut t = Tab {
      open,
      logs: logs(&files),
      held,
    };
    let has = !t.open.editor.store().unwrap().is_read_only();
    self.tend(&mut t, has);
    self.tabs[i] = Some(t);
    Ok(())
  }

  /// `followFolder`: false if it failed.
  fn follow(&mut self, t: &mut Tab, has: bool) -> bool {
    let (files, bad) = self.read_folder();
    let now = logs(&files);
    let mut news = FolderNews::default();
    for (p, b) in &now {
      if t.logs.get(p) != Some(b) {
        news.files.push((p.clone(), b.clone()));
      }
    }
    news.gone = t
      .logs
      .keys()
      .filter(|p| !now.contains_key(*p) && !bad.iter().any(|b| b.0 == **p))
      .cloned()
      .collect();
    news.unreadable = bad.clone();
    let say = std::env::var("TABS_ONE").is_ok();
    if say {
      let names = |f: &mut dyn Iterator<Item = &String>| {
        f.map(|p| p[p.len().saturating_sub(24)..].to_string())
          .collect::<Vec<_>>()
      };
      println!(
        "   follow from {} files {:?} unreadable {:?} gone {:?} unsaved {:?}",
        t.open.editor.store().unwrap().device().to_string().split_off(30),
        names(&mut news.files.iter().map(|f| &f.0)),
        names(&mut news.unreadable.iter().map(|f| &f.0)),
        names(&mut news.gone.iter()),
        names(&mut t.open.changed_files().iter())
      );
    }
    match t.open.follow(news, Some(&self.stored)) {
      Ok(new) => {
        t.logs = now;
        if let Some(json) = new {
          self.stored = json;
          t.open.note_stored(&self.stored);
        }
        let writes = !t.open.editor.store().unwrap().is_read_only();
        self.tend(t, writes);
        true
      }
      Err(e) => {
        if say {
          println!("   follow failed: {e}, now {}", t.open.editor.store().unwrap().device());
        }
        if has && !t.open.editor.store().unwrap().is_read_only() {
          t.open.pause(e.to_string().as_str());
        }
        false
      }
    }
  }

  /// `writeBack`: whether everything is saved. It may die after some files.
  fn save(&mut self, t: &mut Tab, dies: bool) -> Result<bool, String> {
    if t.open.editor.store().unwrap().is_read_only() {
      return Ok(false);
    }
    t.open.editor.text_blur().map_err(|e| e.to_string())?;
    let paused = t.open.edit_refusal().is_some() || !t.open.editor.store().unwrap().writable();
    if (paused || t.open.id_lost(&self.stored)) && !self.follow(t, true) {
      return Ok(false);
    }
    if t.open.edit_refusal().is_some() {
      return Ok(false);
    }
    for _ in 0..5 {
      let paths = t.open.changed_files();
      if !paths.is_empty() {
        self.stored = t.open.remembered(&self.stored).unwrap();
        t.open.note_stored(&self.stored);
      }
      let mut foreign = false;
      for path in paths {
        let own = path.starts_with(&t.open.own_log().unwrap());
        if own && (self.away && self.folder.contains_key(&path) || self.folder.get(&path) != t.logs.get(&path)) {
          foreign = true;
          break;
        }
        if dies && self.r.one_in(2) {
          return Ok(false);
        }
        // `file_bytes` gives nothing: the page goes on with the next file
        let Some(bytes) = t.open.file(&path) else { continue };
        self.folder.insert(path.clone(), bytes.clone());
        t.open.mark_saved(&path, bytes.len());
        t.logs.insert(path, bytes);
      }
      if !foreign {
        if !dies {
          self.stored = t.open.remembered_after_saving(&self.stored).unwrap();
          t.open.note_stored(&self.stored);
        }
        return Ok(!dies);
      }
      if !self.follow(t, true) {
        return Ok(false);
      }
    }
    Err("the save finds no end".into())
  }

  fn edit<S: oxnote_store::Storage>(&mut self, ed: &mut Editor<S>) -> Result<String, String> {
    let e = |e: oxnote_editor::EditorError| e.to_string();
    let before = shown(&blocks(ed));
    let what = match self.r.below(12) {
      0..=3 => {
        ed.set_tool(Tool::Text).map_err(e)?;
        ed.text_click(if self.r.one_in(8) {
          Point::new(300.0, 300.0)
        } else {
          BOX
        })
        .map_err(e)?;
        let mut typed = vec![];
        for _ in 0..1 + self.r.below(3) {
          self.tokens += 1;
          let c = char::from_u32(0xE000 + self.tokens as u32).unwrap();
          ed.text_move(
            if self.r.one_in(2) {
              Motion::DocEnd
            } else {
              Motion::DocStart
            },
            false,
          )
          .map_err(e)?;
          for _ in 0..self.r.below(8) {
            ed.text_move(Motion::Right, false).map_err(e)?;
          }
          ed.text_insert(&format!("{c}{}", if self.r.one_in(2) { " some words" } else { "" }))
            .map_err(e)?;
          typed.push(self.tokens);
        }
        if self.r.one_in(2) {
          ed.text_blur().map_err(e)?;
        }
        format!("types {typed:?}")
      }
      4..=6 => {
        let mut ids = vec![];
        for _ in 0..1 + self.r.below(3) {
          ed.add_stroke(stroke(self.strokes)).map_err(e)?;
          ids.push(self.strokes);
          self.strokes += 1;
        }
        format!("draws {ids:?}")
      }
      7 if !before.layers.is_empty() => {
        let all: Vec<Item> = before
          .layers
          .iter()
          .flat_map(|(b, s)| s.iter().map(|s| Item::Stroke(*b, stroke(*s).id)))
          .collect();
        let at = self.r.below(all.len());
        ed.select(all.into_iter().skip(at).take(2).collect());
        ed.delete_selection().map_err(e)?;
        "erases".into()
      }
      8 if !before.layers.is_empty() => {
        ed.select(vec![Item::Block(before.layers[self.r.below(before.layers.len())].0)]);
        ed.delete_selection().map_err(e)?;
        "deletes a layer".into()
      }
      9 | 10 => {
        let n = 1 + self.r.below(5);
        ed.undo_many(n).map_err(e)?;
        format!("undoes {n}")
      }
      11 => {
        ed.redo_many(2).map_err(e)?;
        "redoes".into()
      }
      _ => {
        self.now += 60_000;
        ed.tick(self.now).map_err(e)?;
        "pauses".into()
      }
    };
    let after = shown(&blocks(ed));
    self
      .gone_strokes
      .extend(before.strokes.keys().filter(|s| !after.strokes.contains_key(s)));
    self
      .gone_tokens
      .extend(before.tokens.keys().filter(|s| !after.tokens.contains_key(s)));
    Ok(what)
  }

  fn note_layers(&mut self, s: &Shown) {
    for (b, ids) in &s.layers {
      ids
        .iter()
        .for_each(|i| _ = self.layer_of.entry(*i).or_default().insert(*b));
    }
    for (b, tokens) in &s.texts {
      tokens
        .iter()
        .for_each(|c| _ = self.text_of.entry(*c).or_default().insert(*b));
    }
  }

  /// What a page takes with it that nobody saved.
  fn dies(&mut self, t: Tab) {
    for d in &t.held {
      self.locked.remove(d);
    }
    let store: Store<MemoryStorage> = Store::open(memory(&self.folder), Uuid::from_u128(99)).unwrap();
    let there = shown(&page_of(&store.notebook()));
    let had = shown(&blocks(&t.open.editor));
    self
      .gone_strokes
      .extend(had.strokes.keys().filter(|s| !there.strokes.contains_key(s)));
    self
      .gone_tokens
      .extend(had.tokens.keys().filter(|s| !there.tokens.contains_key(s)));
  }

  fn step(&mut self) -> Result<String, String> {
    let i = self.r.below(self.tabs.len() + 1);
    if i == self.tabs.len() {
      return self.desktop_step().map(|s| format!("desktop {s}"));
    }
    let Some(mut t) = self.tabs[i].take() else {
      if self.away {
        self.away = false;
      }
      self.open(i)?;
      return Ok(format!("{i} opens"));
    };
    let mut dead = false;
    let what = match self.r.below(22) {
      20 if self.cleared => {
        self.stored = String::new();
        "site data cleared".into()
      }
      21 if self.copied => {
        self.copy_step()?;
        "a copied profile writes".into()
      }
      0..=9 => {
        let blank = t.open.editor.page().is_none() && t.open.editor.open_page(PAGE).is_err();
        if t.open.edit_refusal().is_some() || blank {
          "may not edit".into()
        } else {
          self.edit(&mut t.open.editor)?
        }
      }
      10..=13 => format!("saves {}", self.save(&mut t, false)?),
      14 => {
        // what it has not saved may go with it
        let had = shown(&blocks(&t.open.editor));
        self.save(&mut t, true)?;
        let store: Store<MemoryStorage> = Store::open(memory(&self.folder), Uuid::from_u128(99)).unwrap();
        let there = shown(&page_of(&store.notebook()));
        self
          .gone_strokes
          .extend(had.strokes.keys().filter(|s| !there.strokes.contains_key(s)));
        self
          .gone_tokens
          .extend(had.tokens.keys().filter(|s| !there.tokens.contains_key(s)));
        dead = true;
        "dies while it saves".into()
      }
      15 => {
        dead = true;
        "dies".into()
      }
      16 => {
        self.away = !self.away;
        format!("log away {}", self.away)
      }
      17 => {
        let old = self.older.replace(self.stored.clone());
        match old.filter(|_| self.r.one_in(3)) {
          Some(old) if !self.web_locks => {
            self.stored = old;
            "browser storage goes back".into()
          }
          _ => "idles".into(),
        }
      }
      _ => {
        // the lock of a tab that let go of it
        let w = serde_json::to_value(t.open.writer().unwrap()).unwrap();
        let device: Uuid = w["device"].as_str().unwrap().parse().unwrap();
        if w["read_only"] == true && (!self.web_locks || self.take(&mut t.held, device)) {
          self.tend(&mut t, true);
          let ok = self.follow(&mut t, false);
          if !ok {
            self.tend(&mut t, false);
          }
          format!("takes over {ok}")
        } else {
          "idles".into()
        }
      }
    };
    let s = shown(&blocks(&t.open.editor));
    self.note_layers(&s);
    let line = format!(
      "{i} {what} {:?} {:?} {:?}",
      t.open.editor.store().unwrap().device().to_string().split_off(30),
      s.strokes.keys().collect::<Vec<_>>(),
      s.tokens.keys().map(|c| *c as u32 - 0xE000).collect::<Vec<_>>()
    );
    if dead {
      self.dies(t);
    } else {
      self.tabs[i] = Some(t);
    }
    Ok(line)
  }

  /// The copied profile opens the folder as it is, draws and syncs back; its sync client keeps both versions of a file.
  fn copy_step(&mut self) -> Result<(), String> {
    if self.copy.me.device().is_none() || self.r.one_in(4) {
      self.copy.me = MemoryInstallation::default();
      self.copy.me.load_json(&self.stored);
      self.copy.files = self.folder.clone();
      return Ok(());
    }
    let store: Store<MemoryStorage> =
      Store::open_as(memory(&self.copy.files), None, self.copy.me.clone()).map_err(|e| e.to_string())?;
    let mut ed = Editor::new(store);
    ed.open_page(PAGE).map_err(|e| e.to_string())?;
    ed.add_stroke(stroke(self.strokes)).map_err(|e| e.to_string())?;
    self.strokes += 1;
    let mut store = ed.into_store().map_err(|e| e.to_string())?.unwrap();
    store.end_session();
    let own = format!("log/{}", store.device());
    let files = store.into_storage();
    for (p, b) in files.files().iter().filter(|(p, _)| p.starts_with(&own)) {
      let path = format!("N/{p}");
      match self.folder.get(&path) {
        Some(there) if there.starts_with(b) => {}
        Some(there) if !b.starts_with(there) => {
          let copy = path.replace(".jsonl", &format!(" ({}).jsonl", self.r.below(1000)));
          self.folder.insert(copy, b.clone());
        }
        _ => drop(self.folder.insert(path, b.clone())),
      }
    }
    self.copy.files = self.folder.clone();
    Ok(())
  }

  fn desktop_open(&mut self) -> Result<(), String> {
    if self.desktop.ed.is_none() {
      let store =
        Store::open_as(memory(&self.desktop.files), None, self.desktop.me.clone()).map_err(|e| e.to_string())?;
      let mut ed = Editor::new(store);
      ed.open_page(PAGE).map_err(|e| e.to_string())?;
      self.desktop.ed = Some(ed);
    }
    Ok(())
  }

  fn desktop_step(&mut self) -> Result<String, String> {
    self.desktop_open()?;
    let mut ed = self.desktop.ed.take().unwrap();
    let what = match self.r.below(4) {
      0 | 1 => self.edit(&mut ed)?,
      2 => {
        self.sync(&mut ed);
        "syncs".into()
      }
      _ => {
        ed.refresh().map_err(|e| e.to_string())?;
        "refreshes".into()
      }
    };
    let s = shown(&blocks(&ed));
    self.note_layers(&s);
    self.desktop.ed = Some(ed);
    Ok(what)
  }

  /// Whole files, in their order: gaps are another test.
  fn sync(&mut self, ed: &mut Editor<MemoryStorage>) {
    let own = format!("log/{}", ed.store().unwrap().device());
    let storage = ed.store_mut().unwrap().storage_mut();
    let mine: Vec<_> = storage
      .files()
      .iter()
      .filter(|(p, _)| p.starts_with(&own))
      .map(|(p, b)| (p.clone(), b.clone()))
      .collect();
    for (p, b) in mine {
      self.folder.insert(format!("N/{p}"), b);
    }
    for (p, b) in &self.folder {
      let rel = &p[2..];
      if !rel.starts_with(&own) {
        storage.put(rel, b.clone());
      }
    }
  }

  /// The limit without Web Locks: tabs that give up an id go on under one new id, and nothing tells the delete of one
  /// from what another wrote as the same device. Whether some log both deletes one of `blocks` and `writes` in it.
  fn one_id_deletes_and_writes(&self, blocks: &BTreeSet<BlockId>, writes: impl Fn(&Op, &BlockId) -> bool) -> bool {
    let by_id = self.by_id();
    let both = |ops: &Vec<Op>, b: &BlockId| {
      let deleted = ops.iter().any(|o| matches!(o, Op::DeleteBlock { id } if id == b));
      deleted && ops.iter().any(|o| writes(o, b))
    };
    !self.web_locks && blocks.iter().any(|b| by_id.values().any(|ops| both(ops, b)))
  }

  fn by_id(&self) -> BTreeMap<Uuid, Vec<Op>> {
    let mut by_id: BTreeMap<Uuid, Vec<Op>> = BTreeMap::new();
    for (p, data) in self.folder.iter().filter(|(p, _)| p.starts_with("N/log/")) {
      let ops = parse_segment(data, 1).ops.into_iter().map(|e| e.op);
      let id = p.split('/').nth(2).unwrap().parse().unwrap();
      by_id.entry(id).or_default().extend(ops);
    }
    by_id
  }

  /// The limit of an id that two installations wrote as: what one of them had read counts for a delete of the other.
  /// Whether one of `clashed` deletes one of `blocks`, or puts another text into it.
  fn clashed_id_takes(&self, clashed: &[Uuid], blocks: &BTreeSet<BlockId>) -> bool {
    let takes = |op: &Op| match op {
      Op::DeleteBlock { id } => blocks.contains(id),
      Op::UpdateBlock { id, content, .. } => content.is_some() && blocks.contains(id),
      Op::CreateBlock { block, .. } => blocks.contains(&block.id),
      _ => false,
    };
    let by_id = self.by_id();
    clashed
      .iter()
      .any(|d| by_id.get(d).is_some_and(|ops| ops.iter().any(takes)))
  }

  fn finish(&mut self) -> Result<Round, String> {
    self.away = false;
    for i in 0..self.tabs.len() {
      let Some(mut t) = self.tabs[i].take() else { continue };
      let w = serde_json::to_value(t.open.writer().unwrap()).unwrap();
      if w["read_only"] == false {
        let saved = self.save(&mut t, false)?;
        let s = shown(&blocks(&t.open.editor));
        self.steps.push(format!(
          "END {i} saves {saved} {:?} {:?} {:?}",
          t.open.editor.store().unwrap().device().to_string().split_off(30),
          s.strokes.keys().collect::<Vec<_>>(),
          s.tokens.keys().map(|c| *c as u32 - 0xE000).collect::<Vec<_>>()
        ));
        if !saved {
          return Err(format!("{i} cannot save at the end"));
        }
      }
      self.dies(t);
    }
    self.desktop_open()?;
    let mut ed = self.desktop.ed.take().unwrap();
    for _ in 0..2 {
      ed.text_blur().map_err(|e| e.to_string())?;
      self.sync(&mut ed);
      ed.refresh().map_err(|e| e.to_string())?;
    }
    let store = ed.store().unwrap();
    let fresh: Store<MemoryStorage> = Store::open(memory(&self.folder), Uuid::from_u128(99)).unwrap();
    if store.notebook() != fresh.notebook() {
      return Err("the desktop differs from the folder".into());
    }
    let (a, status) = (store.sync_status(), fresh.sync_status());
    if a.conflicts != status.conflicts {
      return Err("other conflicts".into());
    }
    let end = shown(&page_of(&fresh.notebook()));
    let clashed = status.devices.iter().filter(|d| !d.clashes.is_empty());
    let clashed: Vec<Uuid> = clashed.map(|d| d.device).collect();
    let reported = |blocks: &BTreeSet<BlockId>, kinds: &[ConflictKind]| {
      let mut all = status.conflicts.iter().filter(|c| kinds.contains(&c.kind));
      all.any(|c| blocks.iter().any(|b| b.0 == c.item))
    };
    let (mut lost, mut one_id, mut by_clash) = (0, 0, 0);
    for s in 0..self.strokes {
      let n = end.strokes.get(&s).copied().unwrap_or(0);
      if n == 1 || self.gone_strokes.contains(&s) {
        continue;
      }
      let layers = self.layer_of.get(&s).cloned().unwrap_or_default();
      if n == 0 && reported(&layers, &[ConflictKind::DeleteWon]) {
        lost += 1;
        continue;
      }
      let writes = |op: &Op, b: &BlockId| {
        let strokes = match op {
          Op::AddStrokes { block, strokes, .. } if block == b => strokes,
          Op::CreateBlock { block, .. } if block.id == *b => match &block.content {
            BlockContent::Ink(ink) => &ink.strokes,
            _ => return false,
          },
          _ => return false,
        };
        strokes.iter().any(|x| x.id == stroke(s).id)
      };
      if n == 0 && self.one_id_deletes_and_writes(&layers, writes) {
        one_id += 1;
        continue;
      }
      if n == 0 && self.clashed_id_takes(&clashed, &layers) {
        by_clash += 1;
        continue;
      }
      return Err(format!(
        "stroke {s} is there {n} times, clashed {clashed:?}, {:?}",
        status.conflicts
      ));
    }
    for t in 1..=self.tokens {
      let c = char::from_u32(0xE000 + t as u32).unwrap();
      let n = end.tokens.get(&c).copied().unwrap_or(0);
      if n >= 1 || self.gone_tokens.contains(&c) {
        continue;
      }
      let texts = self.text_of.get(&c).cloned().unwrap_or_default();
      if reported(&texts, &[ConflictKind::DeleteWon, ConflictKind::TextReplaced]) {
        lost += 1;
        continue;
      }
      let writes = |op: &Op, b: &BlockId| match op {
        Op::TextUpdate { text, .. } => text.block == *b,
        Op::CreateBlock { block, .. } => block.id == *b,
        _ => false,
      };
      if self.one_id_deletes_and_writes(&texts, writes) {
        one_id += 1;
        continue;
      }
      if self.clashed_id_takes(&clashed, &texts) {
        by_clash += 1;
        continue;
      }
      return Err(format!(
        "token {t} is gone, clashed {clashed:?}, {:?}",
        status.conflicts
      ));
    }
    Ok(Round {
      things: self.strokes + self.tokens,
      lost,
      one_id,
      by_clash,
      clashes: usize::from(!clashed.is_empty()),
    })
  }
}

fn memory(files: &Files) -> MemoryStorage {
  let mut m = MemoryStorage::new();
  for (p, b) in files {
    m.put(p.strip_prefix("N/").unwrap_or(p), b.clone());
  }
  m
}

fn page_of(nb: &Notebook) -> Vec<Block> {
  nb.pages()
    .filter(|p| p.id == PAGE)
    .flat_map(|p| p.blocks.clone())
    .collect()
}

#[derive(Default)]
struct Round {
  /// Strokes and tokens.
  things: usize,
  /// How many of them were lost and reported.
  lost: usize,
  /// Lost to a delete under the same id ([`World::one_id_deletes_and_writes`]).
  one_id: usize,
  /// Lost to an id that two installations wrote as ([`World::clashed_id_takes`]), which the status shows.
  by_clash: usize,
  /// Whether an id was used twice.
  clashes: usize,
}

fn round(seed: u64) -> Result<Round, String> {
  let mut w = World::new(seed);
  let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
    for n in 0..20 + w.r.below(60) {
      let s = w.step().map_err(|e| format!("step {n}: {e}"))?;
      if std::env::var("TABS_ONE").is_ok() {
        println!("{s}");
      }
      w.steps.push(s);
    }
    w.finish()
  }));
  let steps = format!(
    "locks {}, {} tabs\n  {}",
    w.web_locks,
    w.tabs.len(),
    w.steps.join("\n  ")
  );
  match caught {
    Ok(Ok(round)) => Ok(round),
    Ok(Err(e)) => Err(format!("seed {seed}: {e}\n  {steps}")),
    Err(_) => Err(format!("seed {seed}: PANICS\n  {steps}")),
  }
}

#[test]
fn tabs_and_a_desktop_in_one_folder() {
  let var = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
  if let Some(seed) = var("TABS_ONE") {
    round(seed).map(drop).unwrap_or_else(|e| panic!("{e}"));
    return;
  }
  let (first, secs, threads) = (
    var("TABS_SEED").unwrap_or(1),
    var("TABS_SECS").unwrap_or(3),
    var("TABS_THREADS").unwrap_or(2),
  );
  let begun = Instant::now();
  let all: Vec<Vec<(u64, Result<Round, String>)>> = std::thread::scope(|s| {
    let run: Vec<_> = (0..threads)
      .map(|t| {
        s.spawn(move || {
          (first + t..)
            .step_by(threads as usize)
            .take_while(|_| begun.elapsed() < Duration::from_secs(secs))
            .map(|seed| (seed, round(seed)))
            .collect::<Vec<_>>()
        })
      })
      .collect();
    run.into_iter().map(|r| r.join().unwrap()).collect()
  });
  let (mut rounds, mut sum) = (0, Round::default());
  let mut clash_seeds = Vec::new();
  let mut kinds: BTreeMap<String, Vec<(u64, String)>> = BTreeMap::new();
  for (seed, r) in all.into_iter().flatten() {
    rounds += 1;
    match r {
      Ok(r) => {
        sum.things += r.things;
        sum.lost += r.lost;
        sum.one_id += r.one_id;
        sum.by_clash += r.by_clash;
        clash_seeds.extend((r.by_clash > 0).then_some(seed));
        sum.clashes += r.clashes;
      }
      Err(e) => {
        let line = e.lines().next().unwrap().split_once(": ").unwrap().1.to_string();
        let key: String = line.chars().filter(|c| !c.is_ascii_digit()).take(40).collect();
        kinds.entry(key).or_default().push((seed, e));
      }
    }
  }
  println!(
    "{rounds} rounds, {} failed, {} strokes and tokens, {} lost and reported, {} lost under one id, {} to a clash {:?}, {} clashes",
    kinds.values().map(Vec::len).sum::<usize>(),
    sum.things,
    sum.lost,
    sum.one_id,
    sum.by_clash,
    clash_seeds.iter().take(20).collect::<Vec<_>>(),
    sum.clashes
  );
  for (k, all) in &kinds {
    let seeds: Vec<u64> = all.iter().map(|a| a.0).take(8).collect();
    let with = |what: &str| all.iter().filter(|a| a.1.contains(what)).count();
    let plain = all
      .iter()
      .filter(|a| !a.1.contains("storage goes back") && !a.1.contains("site data cleared"))
      .count();
    println!(
      "{:5} {k} {seeds:?}, storage never touched {plain}, with locks {}, with an unreadable log {}, storage back {}",
      all.len(),
      with("locks true"),
      with("log away true"),
      with("storage goes back") + with("site data cleared")
    );
  }
  for all in kinds.values() {
    println!("=====\n{}", all.iter().map(|a| &a.1).min_by_key(|e| e.len()).unwrap());
  }
  assert!(kinds.is_empty());
}

/// A tab with strokes that are not saved looks at the folder while the log cannot be read, after another tab gave up
/// the id it writes as (it opened the folder when a copied browser profile had written into the log).
#[test]
fn unsaved_edits_stay_when_the_id_was_given_up_and_the_log_is_away() {
  let mut w = World::new(1);
  w.web_locks = true;
  w.tabs = vec![None, None];
  let count = |t: &Tab| shown(&blocks(&t.open.editor)).strokes.len();

  // the tab that writes: one stroke saved, one not
  w.open(0).unwrap();
  let mut first = w.tabs[0].take().unwrap();
  first.open.editor.add_stroke(stroke(0)).unwrap();
  assert!(w.save(&mut first, false).unwrap());
  let id = first.open.editor.store().unwrap().device();
  // a copy of the browser profile continues the log
  let me = MemoryInstallation::default();
  me.load_json(&w.stored);
  let mut store: Store<MemoryStorage> = Store::open_as(memory(&w.folder), None, me).unwrap();
  store
    .apply(
      vec![Op::SetNotebook {
        name: Some("copy".into()),
        color: None,
      }],
      5,
    )
    .unwrap();
  assert_eq!(store.device(), id);
  store.end_session();
  for (p, b) in store.into_storage().files() {
    w.folder.insert(format!("N/{p}"), b.clone());
  }
  first.open.editor.add_stroke(stroke(1)).unwrap();
  assert_eq!(count(&first), 2);
  // a second tab opens the notebook: the log is not the one this browser wrote, so it goes on under a new id
  w.open(1).unwrap();
  let second = w.tabs[1].take().unwrap();
  println!(
    "first {id}, second {}, read-only {}",
    second.open.editor.store().unwrap().device(),
    second.open.editor.store().unwrap().is_read_only()
  );

  w.away = true;
  assert!(!w.save(&mut first, false).unwrap(), "cannot be saved now");
  println!(
    "shown while the log is away: {}, id {}",
    count(&first),
    first.open.editor.store().unwrap().device()
  );
  w.away = false;
  assert!(w.save(&mut first, false).unwrap());
  let end: Store<MemoryStorage> = Store::open(memory(&w.folder), Uuid::from_u128(99)).unwrap();
  let strokes = shown(&page_of(&end.notebook())).strokes;
  println!(
    "in the folder after the save: {:?}, conflicts {}",
    strokes.keys(),
    end.sync_status().conflicts.len()
  );
  assert_eq!(strokes.len(), 2, "a stroke is lost");
}

/// Nothing is unsaved, so the tab goes on under the id that another one stored, while the log of its own is away. Then
/// the browser's storage comes back as it was, with the old id.
#[test]
fn a_tab_that_goes_back_to_its_old_id_saves_once_the_log_is_back() {
  let mut w = World::new(1);
  w.web_locks = false;
  w.tabs = vec![None, None];
  w.open(0).unwrap();
  let mut first = w.tabs[0].take().unwrap();
  first.open.editor.add_stroke(stroke(0)).unwrap();
  assert!(w.save(&mut first, false).unwrap());
  let id = |t: &Tab| t.open.editor.store().unwrap().device();
  let old = id(&first);
  // the site's data is cleared, and a second tab gets an id
  let older = std::mem::take(&mut w.stored);
  w.open(1).unwrap();
  assert_ne!(id(w.tabs[1].as_ref().unwrap()), old);

  w.away = true;
  assert!(!w.save(&mut first, false).unwrap(), "cannot be saved now");
  assert_ne!(id(&first), old);
  w.stored = older;
  w.away = false;
  assert!(w.save(&mut first, false).unwrap(), "the log is back");
  assert_eq!(id(&first), old);
  first.open.editor.add_stroke(stroke(1)).unwrap();
  assert!(w.save(&mut first, false).unwrap());
  let end: Store<MemoryStorage> = Store::open(memory(&w.folder), Uuid::from_u128(99)).unwrap();
  assert_eq!(shown(&page_of(&end.notebook())).strokes.len(), 2);
}
