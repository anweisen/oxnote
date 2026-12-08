//! Replay state: every item by id with its order key and tombstones, built by applying operations in total order.

use std::collections::{BTreeMap, HashMap, HashSet};

use oxnote_core::{
  Asset, AssetId, Block, BlockContent, BlockId, Color, FORMAT_VERSION, Notebook, NotebookId, Page, PageBackground,
  PageId, PdfDocument, Section, SectionEntry, SectionGroup, SectionGroupId, SectionId, Stroke, StrokeId, TextContent,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::op::{Op, Patch};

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
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub background: Option<PageBackground>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlockState {
  pub page: PageId,
  pub pos: String,
  #[serde(with = "crate::compact::BlockDef")]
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
  /// Stroke ids per ink block, built on first use, so `add_strokes` finds replacements without scanning.
  #[serde(skip)]
  stroke_ids: StrokeIds,
  /// Yrs documents of text blocks that received a `text_update`.
  #[serde(default, with = "saved_texts")]
  pub(crate) texts: crate::text::TextDocs,
}

mod saved_texts {
  use crate::text::{SavedTextDocs, TextDocs};

  pub fn serialize<S: serde::Serializer>(t: &TextDocs, s: S) -> Result<S::Ok, S::Error> {
    serde::Serialize::serialize(&t.to_saved(), s)
  }

  pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<TextDocs, D::Error> {
    let saved: SavedTextDocs = serde::Deserialize::deserialize(d)?;
    Ok(TextDocs::from_saved(saved))
  }
}

/// A cache, so it never makes two states unequal.
#[derive(Clone, Debug, Default)]
struct StrokeIds(HashMap<BlockId, HashSet<StrokeId>>);

impl PartialEq for StrokeIds {
  fn eq(&self, _: &Self) -> bool {
    true
  }
}

impl State {
  /// The `text_update` operation that changes text block `block` to `new`, written as Yrs client `client`
  /// ([`crate::text::device_client`]); `None` when the block or `new` cannot merge per character (then replace the
  /// content with `update_block`) or nothing changed.
  pub fn text_update(&self, block: BlockId, new: &TextContent, client: u64) -> Option<Op> {
    let BlockContent::Text(old) = &self.blocks.get(&block)?.block.content else {
      return None;
    };
    let update = self.texts.update(block, old, new, client)?;
    Some(Op::TextUpdate { block, update })
  }

  pub fn apply(&mut self, op: Op) {
    match op {
      Op::SetNotebook { name, color } => {
        if let Some(name) = name {
          self.name = name;
        }
        if let Some(color) = color {
          self.color = color;
        }
      }
      Op::CreateGroup { id, parent, pos, name } => self.create_entry(
        id.0,
        EntryState {
          kind: EntryKind::Group,
          parent: parent.map(|p| p.0),
          pos,
          name,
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
          pos,
          name,
          color,
        },
      ),
      Op::UpdateEntry {
        id,
        name,
        color,
        parent,
        pos,
      } => {
        if self.deleted.contains(&id) {
          return;
        }
        let cycle = match parent {
          Some(Some(p)) => self.would_cycle(id, p.0),
          _ => false,
        };
        let Some(e) = self.entries.get_mut(&id) else { return };
        if let Some(name) = name {
          e.name = name;
        }
        if let Some(color) = color {
          e.color = color;
        }
        if !cycle {
          if let Some(parent) = parent {
            e.parent = parent.map(|p| p.0);
          }
          if let Some(pos) = pos {
            e.pos = pos;
          }
        }
      }
      Op::DeleteEntry { id } => {
        self.entries.remove(&id);
        self.deleted.insert(id);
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
        background,
      } => {
        if !self.deleted.contains(&id.0) {
          self.pages.insert(
            id,
            PageState {
              section,
              pos,
              title,
              level,
              created_ms,
              modified_ms,
              author,
              background,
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
        let Some(p) = self.pages.get_mut(&id) else { return };
        if let Some(v) = title {
          p.title = v;
        }
        if let Some(v) = level {
          p.level = v;
        }
        if let Some(v) = section {
          p.section = v;
        }
        if let Some(v) = pos {
          p.pos = v;
        }
        if let Some(v) = modified_ms {
          p.modified_ms = Some(v);
        }
      }
      Op::SetPageBackground { page, background } => {
        if let Some(p) = self.pages.get_mut(&page) {
          p.background = background;
        }
      }
      Op::DeletePage { id } => {
        self.pages.remove(&id);
        self.deleted.insert(id.0);
      }
      Op::CreateBlock { page, pos, block } => {
        if !self.deleted.contains(&block.id.0) {
          self.stroke_ids.0.remove(&block.id);
          self.texts.replaced(block.id);
          self.blocks.insert(block.id, BlockState { page, pos, block });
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
        let Some(b) = self.blocks.get_mut(&id) else { return };
        if let Some(v) = position {
          b.block.position = v;
        }
        if let Some(v) = size {
          b.block.size = v;
        }
        if let Some(v) = anchor {
          b.block.anchor = v;
        }
        if let Some(v) = pos {
          b.pos = v;
        }
        if let Some(v) = content {
          b.block.content = v;
          self.stroke_ids.0.remove(&id);
          self.texts.replaced(id);
        }
      }
      Op::DeleteBlock { id } => {
        self.blocks.remove(&id);
        self.stroke_ids.0.remove(&id);
        self.deleted.insert(id.0);
      }
      Op::AddStrokes {
        block,
        mut strokes,
        after,
        revive,
      } => {
        if revive {
          strokes.iter().for_each(|s| {
            self.deleted.remove(&s.id.0);
          });
        } else {
          strokes.retain(|s| !self.deleted.contains(&s.id.0));
        }
        if let Some(BlockState {
          block: Block {
            content: BlockContent::Ink(ink),
            ..
          },
          ..
        }) = self.blocks.get_mut(&block)
        {
          let known = self
            .stroke_ids
            .0
            .entry(block)
            .or_insert_with(|| ink.strokes.iter().map(|s| s.id).collect());
          add_strokes(&mut ink.strokes, known, strokes, after);
        }
      }
      Op::RemoveStrokes { block, ids } => {
        self.deleted.extend(ids.iter().map(|id| id.0));
        if let Some(BlockState {
          block: Block {
            content: BlockContent::Ink(ink),
            ..
          },
          ..
        }) = self.blocks.get_mut(&block)
        {
          let ids: HashSet<_> = ids.into_iter().collect();
          ink.strokes.retain(|s| !ids.contains(&s.id));
          if let Some(known) = self.stroke_ids.0.get_mut(&block) {
            known.retain(|id| !ids.contains(id));
          }
        }
      }
      Op::TextUpdate { block, update } => {
        if let Some(b) = self.blocks.get_mut(&block)
          && let BlockContent::Text(t) = &b.block.content
          && let Some(merged) = self.texts.apply(block, t, &update)
        {
          b.block.content = BlockContent::Text(merged);
        }
      }
      Op::AddAsset { asset } => {
        self.assets.insert(asset.id, asset);
      }
      Op::PutDocument { document } => match self.documents.iter_mut().find(|d| d.id == document.id) {
        Some(d) => *d = document,
        None => self.documents.push(document),
      },
    }
  }
}

/// See [`Op::AddStrokes`]: known ids are replaced in place, new ones inserted after `after` in the given order.
fn add_strokes(list: &mut Vec<Stroke>, known: &mut HashSet<StrokeId>, strokes: Vec<Stroke>, after: Patch<StrokeId>) {
  let mut fresh = Vec::new();
  let mut replace = HashMap::new();
  for s in strokes {
    if known.contains(&s.id) {
      replace.insert(s.id, s);
    } else if let Some(i) = fresh.iter().position(|f: &Stroke| f.id == s.id) {
      fresh[i] = s;
    } else {
      fresh.push(s);
    }
  }
  if !replace.is_empty() {
    for s in list.iter_mut() {
      if let Some(r) = replace.remove(&s.id) {
        *s = r;
      }
    }
  }
  if fresh.is_empty() {
    return;
  }
  known.extend(fresh.iter().map(|s| s.id));
  let at = match after {
    None => list.len(),
    Some(None) => 0,
    Some(Some(id)) => list.iter().position(|s| s.id == id).map_or(list.len(), |i| i + 1),
  };
  list.splice(at..at, fresh);
}

impl State {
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
      background: p.background.clone(),
      blocks: blocks
        .iter()
        .map(|(_, bid)| self.state.blocks[bid].block.clone())
        .collect(),
    }
  }
}
