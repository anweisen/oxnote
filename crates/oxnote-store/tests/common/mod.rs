#![allow(dead_code)]

use oxnote_core::{
  Block, BlockContent, Color, InkContent, InkPoint, InkTool, NotebookId, PageId, Paragraph, Point, SectionId, Stroke,
  StrokeId, TextContent, TextItem, TextRun,
};
use oxnote_store::{FileStat, MemoryStorage, Op, Storage, Store, StoreError};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use uuid::Uuid;

pub const NOTEBOOK: NotebookId = NotebookId(Uuid::from_u128(0xb00c));

/// Writes `ops` as one step.
pub fn step<S: Storage, C: Storage>(store: &mut Store<S, C>, ops: Vec<Op>, now: i64) -> Result<(), StoreError> {
  store.prepare_edit()?;
  store.apply_prepared_edits(ops, &[], now).1
}

pub fn device(n: u128) -> Uuid {
  Uuid::from_u128(n)
}

/// A fresh replica of the shared notebook for `device`.
pub fn replica(device: Uuid) -> Store<MemoryStorage> {
  let mut storage = MemoryStorage::new();
  storage.put(
    "oxnote.json",
    format!(
      r#"{{"format":{},"notebook":"{}"}}"#,
      oxnote_store::FOLDER_FORMAT,
      NOTEBOOK.0
    )
    .into_bytes(),
  );
  Store::open_with_cache(storage, MemoryStorage::new(), device).unwrap()
}

/// `store` restarted: reopened from its folder and its snapshot cache.
pub fn restart(store: &Store<MemoryStorage>) -> Store<MemoryStorage> {
  Store::open_with_cache(store.storage().clone(), store.cache().unwrap().clone(), store.device()).unwrap()
}

/// What a sync client does: copy every file `to` lacks or has a shorter version of. Temp files stay local.
pub fn copy_files(from: &MemoryStorage, to: &mut MemoryStorage) {
  for (path, data) in from.files() {
    if path.ends_with(".tmp") {
      continue;
    }
    if to.files().get(path).is_none_or(|d| d.len() < data.len()) {
      to.put(path, data.clone());
    }
  }
}

pub fn sync(from: &Store<MemoryStorage>, to: &mut Store<MemoryStorage>) {
  copy_files(from.storage(), to.storage_mut());
  to.refresh().unwrap();
}

pub fn text(s: &str) -> BlockContent {
  BlockContent::Text(TextContent {
    items: vec![TextItem::Paragraph(Paragraph {
      runs: vec![TextRun::plain(s)],
      ..Default::default()
    })],
  })
}

pub fn stroke(x: f32) -> Stroke {
  Stroke {
    id: StrokeId::new(),
    tool: InkTool::Pen,
    color: Color::BLACK,
    width: 1.5,
    fit_to_curve: false,
    flat_ends: false,
    points: oxnote_core::StrokePoints::from(vec![InkPoint::new(x, 0.0), InkPoint::with_pressure(x + 1.0, 2.0, 0.5)]),
  }
}

pub fn ink_block(strokes: Vec<Stroke>) -> Block {
  Block::new(Point::new(1.0, 2.0), BlockContent::Ink(InkContent { strokes }))
}

pub fn create_section(id: SectionId, pos: &str, name: &str) -> Op {
  Op::CreateSection {
    id,
    parent: None,
    pos: pos.into(),
    name: name.into(),
    color: None,
  }
}

pub fn create_page(id: PageId, section: SectionId, pos: &str, title: &str) -> Op {
  Op::CreatePage {
    id,
    section,
    pos: pos.into(),
    title: title.into(),
    level: 0,
    created_ms: None,
    modified_ms: None,
    author: None,
    background: None,
  }
}

/// Storage where reading the paths in `fail` errors, like cloud files that cannot be fetched offline.
#[derive(Clone, Debug, Default)]
pub struct Flaky {
  pub inner: MemoryStorage,
  pub fail: BTreeSet<String>,
  /// Does not know whether a file changed.
  pub no_versions: bool,
  /// Knows that nobody else changes a file while it appends to it.
  pub alone: bool,
  /// Bytes handed out by `read_from`.
  pub read: Cell<u64>,
  /// Versions that files show instead of their own, as if somebody had put the old times back.
  pub old_times: BTreeMap<String, u128>,
}

impl Flaky {
  fn check(&self, path: &str) -> io::Result<()> {
    if self.fail.contains(path) {
      return Err(io::Error::other("unavailable offline"));
    }
    Ok(())
  }
}

impl Storage for Flaky {
  fn list(&self, dir: &str) -> io::Result<Vec<String>> {
    self.check(dir)?;
    self.inner.list(dir)
  }

  fn read_from(&self, path: &str, offset: u64) -> io::Result<Option<Vec<u8>>> {
    self.check(path)?;
    let data = self.inner.read_from(path, offset)?;
    self
      .read
      .set(self.read.get() + data.as_ref().map_or(0, |d| d.len() as u64));
    Ok(data)
  }

  fn len(&self, path: &str) -> io::Result<Option<u64>> {
    self.check(path)?;
    self.inner.len(path)
  }

  fn stat(&self, path: &str) -> io::Result<Option<FileStat>> {
    self.check(path)?;
    let stat = self.inner.stat(path)?;
    let old = self.old_times.get(path).copied();
    Ok(stat.map(|s| FileStat {
      version: old.or(s.version).filter(|_| !self.no_versions),
      ..s
    }))
  }

  fn append(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.append(path, data)
  }

  fn append_to(&mut self, path: &str, data: &[u8], known: Option<FileStat>) -> io::Result<Option<u128>> {
    self.old_times.remove(path);
    let version = self.inner.append_to(path, data, known)?;
    Ok(version.filter(|_| self.alone && !self.no_versions))
  }

  fn create_new(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.create_new(path, data)
  }

  fn replace(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
    self.inner.replace(path, data)
  }

  fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
    self.inner.rename(from, to)
  }

  fn remove(&mut self, path: &str) -> io::Result<()> {
    self.inner.remove(path)
  }
}
