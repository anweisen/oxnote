//! Random rounds of up to three machines that started as copies of one another, on a sync client that keeps both
//! versions of a conflict: typing into one open text box, new pages, writes and reads that fail at any call, torn
//! lines, crashes, tiny segments, backups and restores. The oracle keeps its own books and looks only at raw log lines.
//!
//! `OXNOTE_CLONE_SECS` runs longer, `OXNOTE_CLONE_SEED` starts elsewhere, `OXNOTE_CLONE_ONE` replays one seed.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use oxnote_core::{BlockContent, Color, InkPoint, InkTool, NotebookId, Stroke, StrokeId};
use oxnote_editor::{Editor, Motion, TextPos, Tool};
use oxnote_store::{Installation, Lock, MemoryInstallation, MemoryStorage, Op, OwnLog, Store};
use uuid::Uuid;

struct Rng(u64);

impl Rng {
  fn new(seed: u64) -> Self {
    Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5DEE_CE66)
  }

  fn below(&mut self, n: usize) -> usize {
    self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) % n as u64) as usize
  }

  fn one_in(&mut self, n: usize) -> bool {
    self.below(n) == 0
  }
}

/// The n-th call from now that changes something or takes the lock fails; a lock can be busy instead.
#[derive(Default)]
struct Trouble {
  fail_in: usize,
  busy: bool,
}

/// An installation whose files and locks fail now and then.
struct Flaky {
  inner: MemoryInstallation,
  trouble: Arc<Mutex<Trouble>>,
}

impl Flaky {
  fn due(&self) -> bool {
    let mut t = self.trouble.lock().unwrap();
    let due = t.fail_in == 1;
    t.fail_in = t.fail_in.saturating_sub(1);
    due
  }

  fn call(&self) -> io::Result<()> {
    match self.due() {
      true => Err(io::Error::other("profile not available")),
      false => Ok(()),
    }
  }
}

impl Installation for Flaky {
  fn device(&self) -> Option<Uuid> {
    self.inner.device()
  }
  fn replace_device(&mut self, old: Option<Uuid>, new: Uuid) -> io::Result<Uuid> {
    self.call()?;
    self.inner.replace_device(old, new)
  }
  fn forget(&mut self, device: Uuid) -> io::Result<()> {
    self.call()?;
    self.inner.forget(device)
  }
  fn logs(&self, notebook: NotebookId) -> BTreeMap<Uuid, OwnLog> {
    self.inner.logs(notebook)
  }
  fn write_log(&mut self, notebook: NotebookId, device: Uuid, log: &OwnLog) -> io::Result<()> {
    self.call()?;
    self.inner.write_log(notebook, device, log)
  }
  fn knows(&self, notebook: NotebookId, device: Uuid) -> bool {
    self.inner.knows(notebook, device)
  }
  fn lock(&mut self, notebook: NotebookId, device: Uuid) -> io::Result<Lock> {
    if self.due() {
      return match self.trouble.lock().unwrap().busy {
        true => Ok(Lock::Busy),
        false => Err(io::Error::other("no lock")),
      };
    }
    self.inner.lock(notebook, device)
  }
}

type Files = BTreeMap<String, Vec<u8>>;
/// The lines of a folder's logs.
type Lines = Rc<BTreeSet<Vec<u8>>>;

struct Machine {
  profile: MemoryInstallation,
  trouble: Arc<Mutex<Trouble>>,
  /// While closed.
  files: MemoryStorage,
  cache: MemoryStorage,
  ed: Option<Ed>,
  synced: Files,
  now: i64,
  /// The folder of the open editor lost operations of other ids for good, while the editor wrote as this one. It keeps
  /// what it read of logs that are gone, so what it writes can build on that, until it takes another id or is opened
  /// again.
  stale: Option<Uuid>,
  /// The folder was replaced since the last refresh.
  swapped: bool,
}

struct Backup {
  profile: String,
  files: MemoryStorage,
  synced: Files,
}

/// What a token typed or used as a page title must come to.
#[derive(Clone, Debug)]
enum Fate {
  /// In an open text box.
  Typed,
  /// The user was told that it is written, on top of these lines.
  Written(Lines),
  /// It may have been written, or was lost with a restored folder: at most once.
  Unsure,
}

struct Token {
  /// Prints as its number: `\u{e005}`.
  text: String,
  machine: usize,
  fate: Fate,
}

fn lines_of(files: &Files, into: &mut BTreeSet<Vec<u8>>) {
  for (_, data) in files.iter().filter(|(p, _)| p.starts_with("log/")) {
    into.extend(
      data
        .split_inclusive(|b| *b == b'\n')
        .filter(|l| l.ends_with(b"\n"))
        .map(<[u8]>::to_vec),
    );
  }
}

impl Machine {
  fn folder(&mut self) -> &mut MemoryStorage {
    match &mut self.ed {
      Some(ed) => folder(ed).files.get_mut(),
      None => &mut self.files,
    }
  }

  fn lines(&mut self) -> Lines {
    let mut lines = BTreeSet::new();
    lines_of(self.folder().files(), &mut lines);
    Rc::new(lines)
  }

  fn calm(&mut self) {
    *self.trouble.lock().unwrap() = Trouble::default();
    if let Some(ed) = &mut self.ed {
      let f = folder(ed);
      (f.full, f.away, f.lands) = (None, None, None);
      f.fail_in.set(0);
    }
  }

  fn open(&mut self, r: &mut Rng, faults: bool) -> Result<bool, String> {
    if self.ed.is_some() {
      return Ok(true);
    }
    let storage = Folder::new(self.files.clone());
    if faults && r.one_in(6) {
      storage.fail_in.set(1 + r.below(25));
    }
    let installation = Flaky {
      inner: self.profile.clone(),
      trouble: self.trouble.clone(),
    };
    let cache = r.one_in(2).then(|| self.cache.clone());
    let mut store = match Store::open_as(storage, cache, installation) {
      Ok(store) => store,
      Err(_) if faults => return Ok(false),
      Err(e) => return Err(format!("does not open: {e}")),
    };
    store.storage().fail_in.set(0);
    store.set_segment_limit(400 + 400 * r.below(4) as u64);
    if store.is_read_only() {
      return Ok(false);
    }
    let mut ed = Editor::new(store);
    ed.open_page(PAGE).map_err(|e| e.to_string())?;
    ed.set_tool(Tool::Text).map_err(|e| e.to_string())?;
    ed.tick(self.now).map_err(|e| e.to_string())?;
    self.ed = Some(ed);
    self.stale = None;
    self.swapped = false;
    Ok(true)
  }

  /// False if the text in the open box cannot be written: then it stays open.
  fn close(&mut self) -> bool {
    let Some(ed) = &mut self.ed else { return true };
    if ed.text_blur().is_err() {
      return false;
    }
    let mut store = self.ed.take().unwrap().into_store().unwrap().unwrap();
    let _ = store.write_snapshot();
    store.end_session();
    if let Some(cache) = store.cache() {
      self.cache = cache.clone();
    }
    self.files = store.into_storage().files.copy();
    true
  }

  /// `torn`: in the middle of writing `op`.
  fn crash(&mut self, torn: Option<Op>) {
    let Some(mut ed) = self.ed.take() else { return };
    if let Some(op) = torn {
      folder(&mut ed).full = Some(Lands::Half);
      let _ = ed.store_mut().unwrap().apply(vec![op], 0);
    }
    self.files = files(&ed);
  }

  /// One file in one direction. A download can stop half way.
  fn sync_file(&mut self, server: &mut Files, path: &str, r: &mut Rng, whole: bool) {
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
      (here, Some(mut there)) if !changed_here => {
        let had = here.map_or(0, |h| h.len());
        if !whole && there.len() > had + 1 && r.one_in(4) {
          there.truncate(had + 1 + r.below(there.len() - had - 1));
        }
        self.folder().put(path, there.clone());
        Some(there)
      }
      (Some(here), Some(there)) => {
        let (dir, name) = path.rsplit_once('/').unwrap();
        let copy = format!("{dir}/{} ({}).jsonl", &name[..8], r.below(usize::MAX));
        let (plain, other) = if r.one_in(2) { (here, there) } else { (there, here) };
        // on the server at once, or a restore of this machine loses it for everybody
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
    let here: Vec<String> = self.folder().files().keys().cloned().collect();
    let paths: BTreeSet<String> = here.into_iter().chain(server.keys().cloned()).collect();
    for path in paths.iter().filter(|p| p.starts_with("log/")) {
      if whole || !r.one_in(3) {
        self.sync_file(server, path, r, whole);
      }
    }
  }
}

#[derive(Default)]
struct Tally {
  rounds: usize,
  written: usize,
  unsure: usize,
  failed_calls: usize,
  pauses: usize,
  switches: usize,
  restores: usize,
}

struct World {
  r: Rng,
  machines: Vec<Machine>,
  backups: Vec<Option<Backup>>,
  server: Files,
  tokens: Vec<Token>,
  steps: Vec<String>,
  /// No restores and no trouble with the profile.
  undisturbed: bool,
  tally: Tally,
}

impl World {
  fn new(seed: u64) -> Self {
    let mut r = Rng::new(seed);
    let origin = MemoryInstallation::new(device(1));
    let start = written(origin.clone());
    let count = 1 + r.below(3);
    let machines: Vec<Machine> = (0..count)
      .map(|_| Machine {
        profile: copy_of(&origin),
        trouble: Arc::default(),
        files: start.clone(),
        cache: MemoryStorage::new(),
        ed: None,
        synced: start.files().clone(),
        now: 1_000,
        stale: None,
        swapped: false,
      })
      .collect();
    Self {
      undisturbed: count == 1 && r.one_in(2),
      backups: machines.iter().map(|_| None).collect(),
      machines,
      server: start.files().clone(),
      tokens: Vec::new(),
      steps: Vec::new(),
      tally: Tally::default(),
      r,
    }
  }

  /// After anything that may have written the open box of machine `i`.
  fn note_written(&mut self, i: usize) {
    if self.machines[i].ed.as_ref().is_some_and(Ed::needs_tick) {
      return;
    }
    let fate = self.fate_now(i);
    for t in self.tokens.iter_mut().filter(|t| t.machine == i) {
      if matches!(t.fate, Fate::Typed) {
        t.fate = fate.clone();
      }
    }
  }

  /// Of what machine `i` just wrote.
  fn fate_now(&mut self, i: usize) -> Fate {
    let m = &mut self.machines[i];
    let Some(stale) = m.stale else {
      return Fate::Written(m.lines());
    };
    // also when it took another id just now: that may have been after writing
    if m.ed.as_ref().is_some_and(|ed| ed.store().unwrap().device() != stale) {
      m.stale = None;
    }
    Fate::Unsure
  }

  fn token(&mut self, i: usize, fate: Fate) -> String {
    // one character each: concurrent edits next to each other cannot split it
    let text = char::from_u32(0xE000 + self.tokens.len() as u32).unwrap().to_string();
    self.tokens.push(Token {
      text: text.clone(),
      machine: i,
      fate,
    });
    text
  }

  fn type_into_box(&mut self, i: usize) -> Result<(), String> {
    let front = self.r.one_in(3);
    let text = self.token(i, Fate::Typed);
    let ed = self.machines[i].ed.as_mut().unwrap();
    // opening another box writes the one before
    if ed.text_click(BOX).is_err() {
      self.tokens.last_mut().unwrap().fate = Fate::Unsure;
      return Ok(());
    }
    match front {
      true => ed.text_set_caret(TextPos::new(0, 0), false),
      false => ed.text_move(Motion::DocEnd, false),
    }
    .and_then(|()| ed.text_insert(&text))
    .map_err(|e| e.to_string())
  }

  fn step(&mut self) -> Result<String, String> {
    let i = self.r.below(self.machines.len());
    let undisturbed = self.undisturbed;
    let before = self.machines[i].ed.as_ref().map(|e| e.store().unwrap().device());
    let what = match self.r.below(20) {
      0..=4 => {
        if !self.machines[i].open(&mut self.r, true)? {
          return Ok(format!("{i} fails to open"));
        }
        self.type_into_box(i)?;
        format!("types {:?}", self.tokens.last().unwrap().text)
      }
      5..=7 => {
        let m = &mut self.machines[i];
        m.now += 60_000;
        let now = m.now;
        let done = m.ed.as_mut().map(|ed| ed.tick(now).map_err(|e| e.to_string()));
        self.note_written(i);
        format!("pauses typing: {done:?}")
      }
      8 | 9 => {
        if !self.machines[i].open(&mut self.r, true)? {
          return Ok(format!("{i} fails to open"));
        }
        let text = self.token(i, Fate::Unsure);
        let op = page_op(&text);
        let done = self.machines[i]
          .ed
          .as_mut()
          .unwrap()
          .store_mut()
          .unwrap()
          .apply(vec![op], 0);
        if done.is_ok() {
          self.tokens.last_mut().unwrap().fate = self.fate_now(i);
        }
        format!("adds page {text:?}: {:?}", done.map_err(|e| e.to_string()))
      }
      10 | 11 => {
        let done = self.machines[i]
          .ed
          .as_mut()
          .map(|ed| ed.refresh().map_err(|e| e.to_string()));
        self.note_written(i);
        self.machines[i].swapped &= !matches!(done, Some(Ok(_)));
        format!("refreshes: {done:?}")
      }
      12 | 13 => {
        // The host refreshes every other second. An edit looks at the end of the own log only: a client that puts that
        // back before the segments ahead of it, all between two refreshes, goes unnoticed until the second one.
        if self.machines[i].swapped {
          return Ok(format!("{i} waits for a refresh"));
        }
        self.machines[i].sync(&mut self.server, &mut self.r, false);
        "syncs".into()
      }
      14 | 15 => {
        let lands = [Lands::Nothing, Lands::Half, Lands::All][self.r.below(3)];
        let n = 1 + self.r.below(30);
        let m = &mut self.machines[i];
        let profile = !undisturbed && self.r.one_in(3);
        if profile {
          *m.trouble.lock().unwrap() = Trouble {
            fail_in: 1 + n % 5,
            busy: self.r.one_in(3),
          };
        }
        let how = self.r.below(4);
        let away = match self.r.below(3) {
          0 => "log".to_string(),
          1 => format!("log/{}", device(1)),
          _ => "log/".to_string(),
        };
        if let Some(ed) = m.ed.as_mut() {
          let f = folder(ed);
          match how {
            0 | 1 => {
              f.fail_in.set(n);
              f.lands = Some(lands);
              self.tally.failed_calls += 1;
            }
            2 => f.full = Some(lands),
            _ => {
              f.away = Some(away.clone());
              self.tally.pauses += 1;
            }
          }
        }
        format!("trouble: how {how} call {n} {lands:?} away {away} profile {profile}")
      }
      16 => {
        self.machines[i].calm();
        "trouble ends".into()
      }
      17 => {
        let crash = self.r.one_in(2);
        if crash {
          for t in self.tokens.iter_mut().filter(|t| t.machine == i) {
            if matches!(t.fate, Fate::Typed) {
              t.fate = Fate::Unsure;
            }
          }
          let torn = self.r.one_in(2).then(|| page_op(&self.token(i, Fate::Unsure)));
          self.machines[i].crash(torn);
        } else {
          // a box whose log cannot be read just now is written as a new one, which doubles what comes back
          self.machines[i].calm();
          let closed = self.machines[i].close();
          if closed {
            self.note_written(i);
          }
        }
        format!("closes, crash {crash}")
      }
      18 if !undisturbed => {
        let m = &mut self.machines[i];
        self.backups[i] = Some(Backup {
          profile: m.profile.to_json(),
          files: m.folder().clone(),
          synced: m.synced.clone(),
        });
        "backup".into()
      }
      19 if !undisturbed => self.restore(i),
      _ => "idles".into(),
    };
    let after = self.machines[i].ed.as_ref().map(|e| e.store().unwrap().device());
    if before.is_some() && after.is_some() && before != after {
      self.tally.switches += 1;
    }
    let id = after.map_or("closed".into(), |d| {
      d.to_string()[..8].to_string() + &d.to_string()[34..]
    });
    Ok(format!("{i} {what} [{id}]"))
  }

  fn restore(&mut self, i: usize) -> String {
    let Some(b) = &self.backups[i] else {
      return "has no backup".into();
    };
    let what = self.r.below(3);
    let m = &mut self.machines[i];
    if what != 1 {
      // a program keeps running on a profile only while nobody replaces it
      if m.ed.is_some() {
        return "keeps running".into();
      }
      m.profile = MemoryInstallation::default();
      m.profile.load_json(&b.profile);
    }
    if what != 0 {
      let own = m.ed.as_ref().map(|ed| ed.store().unwrap().device());
      let mut others = BTreeSet::new();
      if let Some(own) = own {
        let mut files = m.folder().files().clone();
        files.retain(|p, _| !p.starts_with(&format!("log/{own}/")));
        lines_of(&files, &mut others);
      }
      *m.folder() = b.files.clone();
      m.swapped = m.ed.is_some();
      m.synced = b.synced.clone();
      let mut left = BTreeSet::new();
      lines_of(&self.server, &mut left);
      for m in &mut self.machines {
        lines_of(m.folder().files(), &mut left);
      }
      if !others.is_subset(&left) {
        self.machines[i].stale = own;
      }
      for t in &mut self.tokens {
        if matches!(&t.fate, Fate::Written(lines) if !lines.is_subset(&left)) {
          t.fate = Fate::Unsure;
        }
      }
    }
    self.tally.restores += 1;
    format!("restores {}", ["profile", "folder", "both"][what])
  }

  fn finish(&mut self) -> Result<(), String> {
    for i in 0..self.machines.len() {
      self.machines[i].calm();
      if !self.machines[i].open(&mut self.r, false)? {
        return Err(format!("{i} opens read-only"));
      }
      let ed = self.machines[i].ed.as_mut().unwrap();
      ed.refresh().map_err(|e| format!("{i} last refresh: {e}"))?;
      ed.text_blur().map_err(|e| format!("{i} last write: {e}"))?;
      self.note_written(i);
      if self.machines[i].stale.is_some() {
        self.machines[i].close();
        self.machines[i].open(&mut self.r, false)?;
      }
    }
    let mut calm = 0;
    for _ in 0..12 {
      let before = self.server.clone();
      let mut news = 0;
      for m in &mut self.machines {
        m.sync(&mut self.server, &mut self.r, true);
        news += m.ed.as_mut().unwrap().refresh().map_err(|e| e.to_string())?;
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
      return Err("the machines do not come to rest".into());
    }
    let reader: Store<MemoryStorage> = Store::open(self.machines[0].folder().clone(), device(99)).unwrap();
    let all = contents(&reader.notebook());
    for (i, m) in self.machines.iter().enumerate() {
      let ed = m.ed.as_ref().unwrap();
      if !ed.store().unwrap().writable() {
        return Err(format!("{i} stays paused"));
      }
      let here = contents(&ed.notebook());
      if here != all {
        return Err(format!("{i} shows {here:?}, others {all:?}"));
      }
    }
    for t in &self.tokens {
      let n: usize = all.iter().map(|s| s.matches(t.text.as_str()).count()).sum();
      let fine = match t.fate {
        Fate::Typed => return Err(format!("{:?} was never written", t.text)),
        Fate::Written(_) => n == 1,
        Fate::Unsure => n <= 1,
      };
      match t.fate {
        Fate::Written(_) => self.tally.written += 1,
        _ => self.tally.unsure += 1,
      }
      if !fine {
        let certain = matches!(t.fate, Fate::Written(_));
        return Err(format!("{:?} is there {n} times, certain {certain}: {all:?}", t.text));
      }
    }
    if self.undisturbed {
      let ids: BTreeSet<&str> = self
        .server
        .keys()
        .filter_map(|p| p.strip_prefix("log/")?.split('/').next())
        .collect();
      if ids.len() != 1 {
        return Err(format!("one undisturbed machine wrote as {ids:?}"));
      }
    }
    Ok(())
  }
}

fn page_op(title: &str) -> Op {
  Op::CreatePage {
    id: oxnote_core::PageId(Uuid::new_v5(&SECTION.0, title.as_bytes())),
    section: SECTION,
    pos: "a1".into(),
    title: title.into(),
    level: 0,
    created_ms: None,
    modified_ms: None,
    author: None,
    background: None,
  }
}

/// Page titles and texts.
fn contents(notebook: &oxnote_core::Notebook) -> Vec<String> {
  let mut out = texts(notebook);
  out.extend(notebook.pages().map(|p| p.title.clone()));
  out.sort();
  out
}

fn round(seed: u64) -> Result<Tally, String> {
  let mut w = World::new(seed);
  let run = |w: &mut World| {
    for _ in 0..20 + w.r.below(50) {
      let step = w.step()?;
      w.steps.push(step);
    }
    w.finish()
  };
  match run(&mut w) {
    Ok(()) => Ok(w.tally),
    Err(e) => {
      let steps = w.steps.join("\n  ");
      Err(format!(
        "seed {seed}, {} machines, undisturbed {}: {e}\n  {steps}",
        w.machines.len(),
        w.undisturbed
      ))
    }
  }
}

#[test]
fn nothing_acknowledged_is_lost_or_doubled() {
  let var = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
  if let Some(seed) = var("OXNOTE_CLONE_ONE") {
    round(seed).map(drop).unwrap_or_else(|e| panic!("{e}"));
    return;
  }
  let (first, secs) = (var("OXNOTE_CLONE_SEED").unwrap_or(1), var("OXNOTE_CLONE_SECS"));
  let start = Instant::now();
  let mut sum = Tally::default();
  let mut failed: Vec<(u64, String)> = Vec::new();
  for seed in first.. {
    let go_on = match secs {
      Some(s) => start.elapsed() < Duration::from_secs(s),
      None => seed < first + 400,
    };
    if !go_on {
      break;
    }
    sum.rounds += 1;
    match round(seed) {
      Ok(t) => {
        sum.written += t.written;
        sum.unsure += t.unsure;
        sum.failed_calls += t.failed_calls;
        sum.pauses += t.pauses;
        sum.switches += t.switches;
        sum.restores += t.restores;
      }
      Err(e) => failed.push((seed, e)),
    }
  }
  println!(
    "{} rounds from {first}: {} failed, {} written, {} unsure, {} failing calls, {} unreadable, \
     {} id switches, {} restores",
    sum.rounds,
    failed.len(),
    sum.written,
    sum.unsure,
    sum.failed_calls,
    sum.pauses,
    sum.switches,
    sum.restores
  );
  let seeds: Vec<u64> = failed.iter().map(|f| f.0).collect();
  if let Some((_, shortest)) = failed.iter().min_by_key(|f| f.1.len()) {
    panic!(
      "{} of {} rounds failed, seeds {seeds:?}, the shortest:\n{shortest}",
      failed.len(),
      sum.rounds
    );
  }
}

/// Undos and redos of which many fail, beside a clone that uses the same numbers: the page always shows the strokes that
/// are not undone.
fn undo_round(seed: u64) -> Result<usize, String> {
  let mut r = Rng::new(seed);
  let me = MemoryInstallation::new(device(1));
  let mut mine = open(written(me.clone()), me.clone());
  let mut clone = open(files(&mine), copy_of(&me));
  for ed in [&mut mine, &mut clone] {
    ed.store_mut().unwrap().set_segment_limit(600 + 600 * r.below(4) as u64);
  }
  let (mut drawn, mut failures, mut titles) = (Vec::new(), 0, 0);
  for step in 0..25 {
    if r.one_in(3) {
      folder(&mut mine).full = Some([Lands::Nothing, Lands::Half, Lands::All][r.below(3)]);
    }
    let what = match r.below(8) {
      0 | 1 => {
        folder(&mut mine).full = None;
        let (id, y) = (StrokeId::new(), 20.0 * step as f32);
        let points = (0..2 + r.below(8)).map(|x| InkPoint::new(400.0 + x as f32, y));
        mine.refresh().map_err(|e| e.to_string())?;
        drawn.truncate(mine.undo_len());
        drawn.push(id);
        let stroke = Stroke {
          id,
          tool: InkTool::Pen,
          color: Color::BLACK,
          width: 1.5,
          fit_to_curve: false,
          flat_ends: false,
          points: points.collect(),
        };
        format!("draws: {:?}", mine.add_stroke(stroke).map_err(|e| e.to_string()))
      }
      2 | 3 => {
        let n = 1 + r.below(3);
        let done = mine.undo_many(n).map(drop).map_err(|e| e.to_string());
        failures += usize::from(done.is_err());
        format!("undoes {n}: {done:?}")
      }
      4 => {
        let n = 1 + r.below(3);
        let done = mine.redo_many(n).map(drop).map_err(|e| e.to_string());
        failures += usize::from(done.is_err());
        format!("redoes {n}: {done:?}")
      }
      5 => {
        for _ in 0..1 + r.below(4) {
          titles += 1;
          let title = Op::SetNotebook {
            name: Some(titles.to_string()),
            color: None,
          };
          clone.store_mut().unwrap().apply(vec![title], 0).unwrap();
        }
        "the clone writes".into()
      }
      6 => {
        let theirs = files(&clone);
        for (path, theirs) in theirs.files().iter().filter(|(p, _)| p.starts_with("log/")) {
          let f = &mut folder(&mut mine).files;
          let copy = path.replace(".jsonl", &format!(" ({step}).jsonl"));
          match f.files().get(path).cloned() {
            Some(ours) if theirs.starts_with(&ours) => f.put(path, theirs.clone()),
            Some(ours) if ours.starts_with(theirs) => {}
            Some(ours) if r.one_in(2) => {
              f.put(&copy, ours);
              f.put(path, theirs.clone());
            }
            Some(_) => f.put(&copy, theirs.clone()),
            None => f.put(path, theirs.clone()),
          }
        }
        "the clone's logs arrive".into()
      }
      _ => "waits".into(),
    };
    folder(&mut mine).full = None;
    if r.one_in(2) {
      continue;
    }
    mine.refresh().map_err(|e| format!("{step} {what}: {e}"))?;
    let page = mine.page().unwrap();
    let ink = page.blocks.iter().filter_map(|b| match &b.content {
      BlockContent::Ink(ink) => Some(ink.strokes.iter().map(|s| s.id)),
      _ => None,
    });
    let shown: BTreeSet<StrokeId> = ink.flatten().collect();
    let kept: BTreeSet<StrokeId> = drawn.iter().take(mine.undo_len()).copied().collect();
    if shown != kept || mine.undo_len() + mine.redo_len() != drawn.len() {
      let (undo, redo) = (mine.undo_len(), mine.redo_len());
      return Err(format!(
        "seed {seed} step {step} {what}: shows {}, undo {undo} redo {redo}",
        shown.len()
      ));
    }
  }
  Ok(failures)
}

#[test]
fn the_undo_steps_fit_the_page_when_writes_fail_beside_a_clone() {
  let secs = std::env::var("OXNOTE_CLONE_SECS").ok().and_then(|v| v.parse().ok());
  let start = Instant::now();
  let (mut failures, mut errors) = (0, Vec::new());
  let mut rounds = 0;
  for seed in 1.. {
    if secs.map_or(seed > 400, |s| start.elapsed() > Duration::from_secs(s)) {
      break;
    }
    rounds += 1;
    match undo_round(seed) {
      Ok(n) => failures += n,
      Err(e) => errors.push(e),
    }
  }
  println!(
    "{rounds} rounds, {failures} failed undos or redos, {} wrong",
    errors.len()
  );
  assert!(errors.is_empty(), "{} of {rounds}: {}", errors.len(), errors[0]);
  assert!(failures > 100);
}
