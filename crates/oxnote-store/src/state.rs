//! Replay state: every item by id with its order key and tombstones, built by applying operations in total order.

use std::collections::{BTreeMap, HashMap, HashSet};

use oxnote_core::{
  Asset, AssetId, Block, BlockContent, BlockId, Color, FORMAT_VERSION, Notebook, NotebookId, Page, PageId, PdfDocument,
  Section, SectionEntry, SectionGroup, SectionGroupId, SectionId,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::op::Op;

/// Deeper group nesting is hidden; protects the recursive walks against hostile logs.
const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
  Group,
  Section,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EntryState {
  pub kind: EntryKind,
  pub parent: Option<Uuid>,
  pub pos: String,
  pub name: String,
  pub color: Option<Color>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PageState {
  pub section: SectionId,
  pub pos: String,
  pub title: String,
  pub level: u8,
  pub created_ms: Option<i64>,
  pub modified_ms: Option<i64>,
  pub author: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlockState {
  pub page: PageId,
  pub pos: String,
  pub block: Block,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
  pub name: String,
  pub color: Option<Color>,
  pub entries: HashMap<Uuid, EntryState>,
  pub pages: HashMap<PageId, PageState>,
  pub blocks: HashMap<BlockId, BlockState>,
  pub assets: BTreeMap<AssetId, Asset>,
  /// In order of first appearance.
  pub documents: Vec<PdfDocument>,
  /// Ids of deleted groups, sections, pages and blocks; any later operation on them is ignored.
  pub deleted: HashSet<Uuid>,
}

impl State {
  pub fn apply(&mut self, op: &Op) {
    match op {
      Op::SetNotebook { name, color } => {
        if let Some(name) = name {
          self.name = name.clone();
        }
        if let Some(color) = color {
          self.color = *color;
        }
      }
      Op::CreateGroup { id, parent, pos, name } => self.create_entry(
        id.0,
        EntryState {
          kind: EntryKind::Group,
          parent: parent.map(|p| p.0),
          pos: pos.clone(),
          name: name.clone(),
          color: None,
        },
      ),
      Op::CreateSection {
        id,
        parent,
        pos,
        name,
        color,
      } => self.create_entry(
        id.0,
        EntryState {
          kind: EntryKind::Section,
          parent: parent.map(|p| p.0),
          pos: pos.clone(),
          name: name.clone(),
          color: *color,
        },
      ),
      Op::UpdateEntry {
        id,
        name,
        color,
        parent,
        pos,
      } => {
        if self.deleted.contains(id) {
          return;
        }
        let cycle = match parent {
          Some(Some(p)) => self.would_cycle(*id, p.0),
          _ => false,
        };
        let Some(e) = self.entries.get_mut(id) else { return };
        if let Some(name) = name {
          e.name = name.clone();
        }
        if let Some(color) = color {
          e.color = *color;
        }
        if !cycle {
          if let Some(parent) = parent {
            e.parent = parent.map(|p| p.0);
          }
          if let Some(pos) = pos {
            e.pos = pos.clone();
          }
        }
      }
      Op::DeleteEntry { id } => {
        self.entries.remove(id);
        self.deleted.insert(*id);
      }
      Op::CreatePage {
        id,
        section,
        pos,
        title,
        level,
        created_ms,
        modified_ms,
        author,
      } => {
        if !self.deleted.contains(&id.0) {
          self.pages.insert(
            *id,
            PageState {
              section: *section,
              pos: pos.clone(),
              title: title.clone(),
              level: *level,
              created_ms: *created_ms,
              modified_ms: *modified_ms,
              author: author.clone(),
            },
          );
        }
      }
      Op::UpdatePage {
        id,
        title,
        level,
        section,
        pos,
        modified_ms,
      } => {
        let Some(p) = self.pages.get_mut(id) else { return };
        if let Some(v) = title {
          p.title = v.clone();
        }
        if let Some(v) = level {
          p.level = *v;
        }
        if let Some(v) = section {
          p.section = *v;
        }
        if let Some(v) = pos {
          p.pos = v.clone();
        }
        if let Some(v) = modified_ms {
          p.modified_ms = Some(*v);
        }
      }
      Op::DeletePage { id } => {
        self.pages.remove(id);
        self.deleted.insert(id.0);
      }
      Op::CreateBlock { page, pos, block } => {
        if !self.deleted.contains(&block.id.0) {
          self.blocks.insert(
            block.id,
            BlockState {
              page: *page,
              pos: pos.clone(),
              block: block.clone(),
            },
          );
        }
      }
      Op::UpdateBlock {
        id,
        position,
        size,
        anchor,
        pos,
        content,
      } => {
        let Some(b) = self.blocks.get_mut(id) else { return };
        if let Some(v) = position {
          b.block.position = *v;
        }
        if let Some(v) = size {
          b.block.size = *v;
        }
        if let Some(v) = anchor {
          b.block.anchor = *v;
        }
        if let Some(v) = pos {
          b.pos = v.clone();
        }
        if let Some(v) = content {
          b.block.content = v.clone();
        }
      }
      Op::DeleteBlock { id } => {
        self.blocks.remove(id);
        self.deleted.insert(id.0);
      }
      Op::AddStrokes { block, strokes } => {
        if let Some(BlockState {
          block: Block {
            content: BlockContent::Ink(ink),
            ..
          },
          ..
        }) = self.blocks.get_mut(block)
        {
          ink.strokes.extend(strokes.iter().cloned());
        }
      }
      Op::RemoveStrokes { block, ids } => {
        if let Some(BlockState {
          block: Block {
            content: BlockContent::Ink(ink),
            ..
          },
          ..
        }) = self.blocks.get_mut(block)
        {
          let ids: HashSet<_> = ids.iter().collect();
          ink.strokes.retain(|s| !ids.contains(&s.id));
        }
      }
      Op::AddAsset { asset } => {
        self.assets.insert(asset.id, asset.clone());
      }
      Op::PutDocument { document } => match self.documents.iter_mut().find(|d| d.id == document.id) {
        Some(d) => *d = document.clone(),
        None => self.documents.push(document.clone()),
      },
    }
  }

  /// A create for an existing id replaces its fields (re-imports are idempotent); deleted ids stay deleted.
  fn create_entry(&mut self, id: Uuid, mut entry: EntryState) {
    if self.deleted.contains(&id) {
      return;
    }
    if let Some(parent) = entry.parent
      && self.would_cycle(id, parent)
    {
      match self.entries.get(&id) {
        Some(old) => entry.parent = old.parent,
        None => entry.parent = None,
      }
    }
    self.entries.insert(id, entry);
  }

  /// Whether making `parent` the parent of `id` would put `id` inside itself.
  fn would_cycle(&self, id: Uuid, parent: Uuid) -> bool {
    let mut cur = Some(parent);
    for _ in 0..=self.entries.len() {
      match cur {
        Some(c) if c == id => return true,
        Some(c) => cur = self.entries.get(&c).and_then(|e| e.parent),
        None => return false,
      }
    }
    true
  }

  pub fn pos(&self, id: Uuid) -> Option<&str> {
    if let Some(e) = self.entries.get(&id) {
      return Some(&e.pos);
    }
    if let Some(p) = self.pages.get(&PageId(id)) {
      return Some(&p.pos);
    }
    self.blocks.get(&BlockId(id)).map(|b| b.pos.as_str())
  }

  /// The visible notebook: items reachable from the top level through existing, non-deleted parents, siblings
  /// sorted by order key then id.
  pub fn materialize(&self, id: NotebookId) -> Notebook {
    let mut children: HashMap<Option<Uuid>, Vec<(&str, Uuid)>> = HashMap::new();
    for (eid, e) in &self.entries {
      children.entry(e.parent).or_default().push((&e.pos, *eid));
    }
    let mut pages: HashMap<SectionId, Vec<(&str, PageId)>> = HashMap::new();
    for (pid, p) in &self.pages {
      pages.entry(p.section).or_default().push((&p.pos, *pid));
    }
    let mut blocks: HashMap<PageId, Vec<(&str, BlockId)>> = HashMap::new();
    for (bid, b) in &self.blocks {
      blocks.entry(b.page).or_default().push((&b.pos, *bid));
    }
    for list in children.values_mut() {
      list.sort_unstable();
    }
    for list in pages.values_mut() {
      list.sort_unstable();
    }
    for list in blocks.values_mut() {
      list.sort_unstable();
    }
    let ctx = Ctx {
      state: self,
      children,
      pages,
      blocks,
    };
    Notebook {
      format: FORMAT_VERSION,
      id,
      name: self.name.clone(),
      color: self.color,
      entries: ctx.entries(None, 0),
      assets: self.assets.clone(),
      documents: self.documents.clone(),
    }
  }
}

struct Ctx<'a> {
  state: &'a State,
  children: HashMap<Option<Uuid>, Vec<(&'a str, Uuid)>>,
  pages: HashMap<SectionId, Vec<(&'a str, PageId)>>,
  blocks: HashMap<PageId, Vec<(&'a str, BlockId)>>,
}

impl Ctx<'_> {
  fn entries(&self, parent: Option<Uuid>, depth: usize) -> Vec<SectionEntry> {
    let Some(list) = self.children.get(&parent) else {
      return Vec::new();
    };
    let mut out = Vec::with_capacity(list.len());
    for &(_, id) in list {
      let e = &self.state.entries[&id];
      match e.kind {
        EntryKind::Group if depth < MAX_DEPTH => out.push(SectionEntry::Group(SectionGroup {
          id: SectionGroupId(id),
          name: e.name.clone(),
          entries: self.entries(Some(id), depth + 1),
        })),
        EntryKind::Group => {}
        EntryKind::Section => out.push(SectionEntry::Section(self.section(SectionId(id), e))),
      }
    }
    out
  }

  fn section(&self, id: SectionId, e: &EntryState) -> Section {
    let pages = self.pages.get(&id).map(Vec::as_slice).unwrap_or_default();
    Section {
      id,
      name: e.name.clone(),
      color: e.color,
      pages: pages.iter().map(|&(_, pid)| self.page(pid)).collect(),
    }
  }

  fn page(&self, id: PageId) -> Page {
    let p = &self.state.pages[&id];
    let blocks = self.blocks.get(&id).map(Vec::as_slice).unwrap_or_default();
    Page {
      id,
      title: p.title.clone(),
      level: p.level,
      created_ms: p.created_ms,
      modified_ms: p.modified_ms,
      author: p.author.clone(),
      blocks: blocks
        .iter()
        .map(|(_, bid)| self.state.blocks[bid].block.clone())
        .collect(),
    }
  }
}
