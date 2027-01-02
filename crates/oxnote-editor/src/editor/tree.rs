//! Creating, renaming, moving and deleting pages, sections and groups. Not undoable: a deleted id never comes back.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

use oxnote_core::{BlockId, PageId, SectionGroupId, SectionId};
use oxnote_store::state::{EntryKind, MAX_DEPTH};
use oxnote_store::{KeyError, Op, Storage, keys_between};
use uuid::Uuid;

use super::{Editor, EditorError};
use crate::change::Change;

#[derive(Clone, Debug, PartialEq)]
pub enum TreeEdit {
  /// After that page and its subpages, on its level.
  NewPageAfter(PageId),
  /// At the end of the section, on the top level.
  NewPage(SectionId),
  /// After the subpages of that page, one level deeper than it.
  NewSubpage(PageId),
  /// A page may lose its title, a section or group keeps a name.
  Rename { id: Uuid, name: String },
  /// With its subpages.
  Indent(PageId),
  /// With its subpages. Pages of its old level that follow become its subpages, as in OneNote.
  Outdent(PageId),
  /// A page with its subpages, or a section or group with all that is in it.
  Delete(Uuid),
  /// After the section or group `after` of the same parent, or last. It has no pages.
  NewSection {
    parent: Option<SectionGroupId>,
    after: Option<Uuid>,
    name: String,
  },
  NewGroup {
    parent: Option<SectionGroupId>,
    name: String,
  },
}

/// What a [`TreeEdit::Delete`] takes away. `revision` differs once other pages or sections would go with it, or one of
/// them has another name or place or more or less on it: see [`Editor::delete_unchanged`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TreeFacts {
  pub pages: usize,
  pub strokes: usize,
  pub sections: usize,
  pub revision: u64,
}

impl<S: Storage, C: Storage> Editor<S, C> {
  /// Edits the tree; returns the id of what was created or changed. Typed text and a stroke in progress are stored
  /// first, as when another page is opened. The open page stays, also when a page is created, except when it is deleted:
  /// then the next page of its section opens, else the one before, else the nearest of another section, and with the
  /// last page of the notebook none is open. The undo history goes on without the steps of deleted pages.
  pub fn tree_edit(&mut self, edit: TreeEdit) -> Result<Uuid, EditorError> {
    if let TreeEdit::Rename { id, name } = &edit
      && self.editing_title()
      && self.page == Some(PageId(*id))
    {
      self.look()?;
      return self.rename(*id, name.trim());
    }
    self.settle()?;
    match edit {
      TreeEdit::NewPageAfter(page) => {
        let (section, pages, at) = self.place_of(page)?;
        self.new_page(section, subpages(&pages, at).end, pages[at].level)
      }
      TreeEdit::NewSubpage(page) => {
        let (section, pages, at) = self.place_of(page)?;
        let level = pages[at].level.checked_add(1).ok_or(EditorError::CannotIndent)?;
        self.new_page(section, subpages(&pages, at).end, level)
      }
      TreeEdit::NewPage(section) => {
        self.visible(section.0, EntryKind::Section)?;
        self.new_page(section, self.pages_in(section).len(), 0)
      }
      TreeEdit::Rename { id, name } => self.rename(id, name.trim()),
      TreeEdit::Indent(page) => {
        let (_, pages, at) = self.place_of(page)?;
        let above = at.checked_sub(1).map(|i| pages[i].level);
        if above.is_none_or(|above| above < pages[at].level) {
          return Err(EditorError::CannotIndent);
        }
        let levels = pages[subpages(&pages, at)].iter();
        let levels: Option<Vec<_>> = levels.map(|p| Some((p.id, p.level.checked_add(1)?))).collect();
        self.set_levels(page, levels.ok_or(EditorError::CannotIndent)?)
      }
      TreeEdit::Outdent(page) => {
        let (_, pages, at) = self.place_of(page)?;
        let levels = pages[subpages(&pages, at)].iter();
        let levels: Option<Vec<_>> = levels.map(|p| Some((p.id, p.level.checked_sub(1)?))).collect();
        self.set_levels(page, levels.ok_or(EditorError::CannotOutdent)?)
      }
      TreeEdit::Delete(id) => self.delete_entry(id),
      TreeEdit::NewSection { parent, after, name } => {
        let (name, _) = self.new_entry(&name, parent)?;
        let id = SectionId::new();
        let (pos, mut ops) = self.entry_pos(parent, after)?;
        ops.push(Op::CreateSection {
          id,
          parent,
          pos,
          name,
          color: None,
        });
        self.apply_ops(ops)?;
        Ok(id.0)
      }
      TreeEdit::NewGroup { parent, name } => {
        let (name, depth) = self.new_entry(&name, parent)?;
        if depth >= MAX_DEPTH {
          return Err(EditorError::TooDeep);
        }
        let id = SectionGroupId::new();
        let (pos, mut ops) = self.entry_pos(parent, None)?;
        ops.push(Op::CreateGroup { id, parent, pos, name });
        self.apply_ops(ops)?;
        Ok(id.0)
      }
    }
  }

  /// Stores typed text and a stroke in progress, and ends any other gesture, as [`Editor::tree_edit`] does first.
  pub fn settle(&mut self) -> Result<(), EditorError> {
    self.writable()?;
    // refused before anything is ended
    self.look()?;
    self.end_gesture()?;
    self.text_blur()?;
    self.look()
  }

  /// [`TreeEdit::Delete`] of what [`Editor::tree_facts`] said, or [`EditorError::Changed`] if that is not so any more:
  /// then nothing is deleted. What was typed and drawn is stored in both cases.
  pub fn delete_unchanged(&mut self, id: Uuid, revision: u64) -> Result<Uuid, EditorError> {
    self.settle()?;
    match self.tree_facts(id) {
      Ok(facts) if facts.revision == revision => self.delete_entry(id),
      Ok(_) | Err(EditorError::NoSuchEntry(_)) => Err(EditorError::Changed),
      Err(e) => Err(e),
    }
  }

  /// What deleting `id` takes away. Reads no page. What is typed or drawn and not stored yet does not count:
  /// [`Editor::settle`] first.
  pub fn tree_facts(&self, id: Uuid) -> Result<TreeFacts, EditorError> {
    let (pages, mut entries) = self.within(id)?;
    let meta = self.meta();
    let mut hash = DefaultHasher::new();
    let mut strokes = 0;
    // the map has them in any order
    let mut sorted: Vec<_> = pages.iter().collect();
    sorted.sort_unstable();
    for page in sorted {
      let p = &meta.pages[page];
      strokes += p.counts.strokes;
      (page, p.section, &p.pos, p.level, &p.title, format!("{:?}", p.counts)).hash(&mut hash);
    }
    entries.sort_unstable();
    for entry in &entries {
      let e = &meta.entries[entry];
      (entry, format!("{:?}", e.kind), e.parent, &e.pos, &e.name).hash(&mut hash);
    }
    Ok(TreeFacts {
      pages: pages.len(),
      strokes,
      sections: entries
        .iter()
        .filter(|e| meta.entries[*e].kind == EntryKind::Section)
        .count(),
      revision: hash.finish(),
    })
  }

  /// The pages that go with `id`, itself included, and the sections and groups.
  fn within(&self, id: Uuid) -> Result<(HashSet<PageId>, Vec<Uuid>), EditorError> {
    if self.meta().pages.contains_key(&PageId(id)) {
      let (_, pages, at) = self.place_of(PageId(id))?;
      return Ok((pages[subpages(&pages, at)].iter().map(|p| p.id).collect(), Vec::new()));
    }
    self.depth(id).ok_or(EditorError::NoSuchEntry(id))?;
    let meta = self.meta();
    let inside = |entry: Uuid| {
      let mut above = std::iter::successors(Some(entry), |e| meta.entries.get(e)?.parent);
      above.any(|e| e == id)
    };
    let entries: HashSet<_> = meta.entries.keys().copied().filter(|e| inside(*e)).collect();
    let pages = meta.pages.iter().filter(|(_, p)| entries.contains(&p.section.0));
    let pages = pages.map(|(p, _)| *p).collect();
    Ok((pages, entries.into_iter().collect()))
  }

  /// How many groups a group or section is in; `None` if the tree does not show it.
  fn depth(&self, id: Uuid) -> Option<usize> {
    let entries = &self.meta().entries;
    let mut depth = 0;
    let mut entry = entries.get(&id)?;
    let deepest = MAX_DEPTH - usize::from(entry.kind == EntryKind::Group);
    while let Some(parent) = entry.parent {
      entry = entries.get(&parent).filter(|e| e.kind == EntryKind::Group)?;
      depth += 1;
      if depth > deepest {
        return None;
      }
    }
    Some(depth)
  }

  /// Whether a page, its section or a group around it is deleted.
  pub(super) fn deleted_above(&self, page: PageId) -> bool {
    self.entry_deleted(page.0)
  }

  /// Whether the page, section or group `id` or something around it was deleted, here or on another device. An entry
  /// that is only missing, because the log that has it is away, was not.
  pub fn entry_deleted(&self, id: Uuid) -> bool {
    let meta = self.meta();
    let above = |id: &Uuid| match meta.pages.get(&PageId(*id)) {
      Some(page) => Some(page.section.0),
      None => meta.entries.get(id)?.parent,
    };
    // others may have moved two groups into each other
    let mut path = std::iter::successors(Some(id), above).take(MAX_DEPTH + 2);
    path.any(|id| meta.deleted.contains(&id))
  }

  /// Forgets what the history has of deleted pages, and closes the open one if it is: nothing more is written there. A
  /// page the tree does not show for another reason stays open, with what is typed and drawn: the file that says where
  /// it is can be away for a moment, and nothing tells whether it is.
  pub(super) fn leave_gone_pages(&mut self) {
    let pages = self.edited.iter().copied().chain(self.page).chain(self.pages_waiting());
    let gone: HashSet<_> = pages.filter(|p| self.deleted_above(*p)).collect();
    if gone.is_empty() {
      return;
    }
    self.forget_steps(&gone);
    if self.page.is_some_and(|p| gone.contains(&p)) {
      self.touch = None;
      self.dropped.strokes += usize::from(matches!(self.gesture, Some(super::Gesture::Ink(_))));
      self.gesture = None;
      self.drop_text(self.typed_is_stored());
      self.switch_to(None);
      let _ = self.trim();
    }
  }

  /// [`EditorError::NoPage`] if `open`, the page that was open, was closed by what [`Editor::look`] read since.
  pub(super) fn still_open(&self, open: Option<PageId>) -> Result<Option<PageId>, EditorError> {
    match open.is_some() && self.page.is_none() {
      true => Err(EditorError::NoPage),
      false => Ok(self.page),
    }
  }

  fn visible(&self, id: Uuid, kind: EntryKind) -> Result<usize, EditorError> {
    let depth = self.depth(id).filter(|_| self.meta().entries[&id].kind == kind);
    depth.ok_or(EditorError::NoSuchEntry(id))
  }

  /// The pages of a section in order.
  fn pages_in(&self, section: SectionId) -> Vec<Sibling<PageId>> {
    let pages = self.meta().pages.iter().filter(|(_, p)| p.section == section);
    let pages = pages.map(|(id, p)| Sibling {
      pos: p.pos.clone(),
      id: *id,
      level: p.level,
    });
    let mut pages: Vec<_> = pages.collect();
    pages.sort_unstable();
    pages
  }

  /// The section of a page, the pages there and which one it is.
  fn place_of(&self, page: PageId) -> Result<(SectionId, Vec<Sibling<PageId>>, usize), EditorError> {
    let gone = || EditorError::NoSuchEntry(page.0);
    let section = self.meta().pages.get(&page).ok_or_else(gone)?.section;
    self.visible(section.0, EntryKind::Section).map_err(|_| gone())?;
    let pages = self.pages_in(section);
    let at = pages.iter().position(|p| p.id == page).ok_or_else(gone)?;
    Ok((section, pages, at))
  }

  fn new_page(&mut self, section: SectionId, at: usize, level: u8) -> Result<Uuid, EditorError> {
    let (pos, moved) = key_at(&self.pages_in(section), at)?;
    let moved = moved.into_iter().map(|(id, pos)| Op::UpdatePage {
      id,
      title: None,
      level: None,
      section: None,
      pos: Some(pos),
      modified_ms: None,
    });
    let mut ops: Vec<_> = moved.collect();
    let id = PageId::new();
    ops.push(Op::CreatePage {
      id,
      section,
      pos,
      title: String::new(),
      level,
      created_ms: Some(self.now),
      modified_ms: Some(self.now),
      author: None,
      background: None,
    });
    self.apply_ops(ops)?;
    Ok(id.0)
  }

  /// The name for a new section or group, and how deep that is.
  fn new_entry(&self, name: &str, parent: Option<SectionGroupId>) -> Result<(String, usize), EditorError> {
    let depth = match parent {
      Some(parent) => self.visible(parent.0, EntryKind::Group)? + 1,
      None => 0,
    };
    match name.trim() {
      "" => Err(EditorError::EmptyName),
      name => Ok((name.to_string(), depth)),
    }
  }

  /// The order key for a new section or group behind `after`, or the last one, and what makes room for it.
  fn entry_pos(&self, parent: Option<SectionGroupId>, after: Option<Uuid>) -> Result<(String, Vec<Op>), EditorError> {
    let siblings = self
      .meta()
      .entries
      .iter()
      .filter(|(_, e)| e.parent == parent.map(|p| p.0));
    let siblings = siblings.map(|(id, e)| Sibling {
      pos: e.pos.clone(),
      id: *id,
      level: 0,
    });
    let mut siblings: Vec<_> = siblings.collect();
    siblings.sort_unstable();
    let at = match after {
      Some(after) => {
        1 + siblings
          .iter()
          .position(|s| s.id == after)
          .ok_or(EditorError::NoSuchEntry(after))?
      }
      None => siblings.len(),
    };
    let (pos, moved) = key_at(&siblings, at)?;
    let moved = moved.into_iter().map(|(id, pos)| Op::UpdateEntry {
      id,
      name: None,
      color: None,
      parent: None,
      pos: Some(pos),
    });
    Ok((pos, moved.collect()))
  }

  pub(super) fn title_op(&self, id: PageId, title: String) -> Op {
    Op::UpdatePage {
      id,
      title: Some(title),
      level: None,
      section: None,
      pos: None,
      modified_ms: Some(self.now),
    }
  }

  pub(super) fn rename(&mut self, id: Uuid, name: &str) -> Result<Uuid, EditorError> {
    let page = PageId(id);
    let op = if let Some(p) = self.meta().pages.get(&page) {
      self.place_of(page)?;
      (p.title != name).then(|| self.title_op(page, name.into()))
    } else {
      self.depth(id).ok_or(EditorError::NoSuchEntry(id))?;
      if name.is_empty() {
        return Err(EditorError::EmptyName);
      }
      (self.meta().entries[&id].name != name).then(|| Op::UpdateEntry {
        id,
        name: Some(name.into()),
        color: None,
        parent: None,
        pos: None,
      })
    };
    if let Some(op) = op {
      self.apply_ops(vec![op])?;
      // its title is drawn on it
      self.delta.reload |= self.page == Some(page);
    }
    Ok(id)
  }

  fn set_levels(&mut self, page: PageId, levels: Vec<(PageId, u8)>) -> Result<Uuid, EditorError> {
    let ops = levels.into_iter().map(|(id, level)| Op::UpdatePage {
      id,
      title: None,
      level: Some(level),
      section: None,
      pos: None,
      modified_ms: None,
    });
    self.apply_ops(ops.collect())?;
    Ok(page.0)
  }

  fn delete_entry(&mut self, id: Uuid) -> Result<Uuid, EditorError> {
    let (gone, _) = self.within(id)?;
    let open = self.page.filter(|p| gone.contains(p));
    let next = open.and_then(|p| self.neighbour(p, &gone));
    if let Some(next) = next {
      // a page that cannot be read refuses the delete, not what comes after it
      self.load_page(next)?;
    }
    let ops = match self.meta().entries.contains_key(&id) {
      true => vec![Op::DeleteEntry { id }],
      false => {
        let (_, pages, at) = self.place_of(PageId(id))?;
        let pages = pages[subpages(&pages, at)].iter();
        pages.map(|p| Op::DeletePage { id: p.id }).collect()
      }
    };
    self.apply_ops(ops)?;
    self.forget_steps(&gone);
    if open.is_some() && next.is_none_or(|next| self.open_page(next).is_err()) {
      self.switch_to(None);
    }
    self.trim()?;
    Ok(id)
  }

  /// The page to show when `page` and the others in `gone` are deleted.
  fn neighbour(&self, page: PageId, gone: &HashSet<PageId>) -> Option<PageId> {
    let index = self.index();
    let sections = index.sections();
    let pages = sections.iter().enumerate();
    let pages: Vec<_> = pages
      .flat_map(|(s, (_, e))| e.pages.iter().map(move |p| (s, p.id)))
      .collect();
    let at = pages.iter().position(|(_, p)| *p == page)?;
    let after = pages[at..].iter().find(|(_, p)| !gone.contains(p));
    let before = pages[..at].iter().rfind(|(_, p)| !gone.contains(p));
    let here = |p: &&(usize, PageId)| p.0 == pages[at].0;
    let next = after.filter(here).or(before.filter(here)).or(after).or(before);
    next.map(|(_, p)| *p)
  }

  /// Drops what the history did on pages that are gone: undoing it would change what nobody sees.
  fn forget_steps(&mut self, gone: &HashSet<PageId>) {
    // it counts steps of the history
    self.forget_palm();
    self.drop_waiting_of(gone);
    self.edited.retain(|page| !gone.contains(page));
    self.ink_layers.retain(|page, _| !gone.contains(page));
    let steps = || self.undo.iter().chain(&self.redo).flatten();
    let mut pages: HashMap<BlockId, Option<PageId>> = HashMap::new();
    for change in steps() {
      if let Change::Block { id, page, .. } = change {
        pages.insert(*id, Some(*page));
      }
    }
    for change in steps() {
      if let Some(block) = block_of(change) {
        let page = || self.store()?.block_page(block).ok().flatten();
        pages.entry(block).or_insert_with(page);
      }
    }
    let keeps = |change: &Change| {
      let page = match change {
        Change::Title { page, .. } | Change::Block { page, .. } => Some(*page),
        Change::Text(edit) => Some(edit.page),
        Change::Place(place) => Some(place.page),
        Change::Marks(_) | Change::TextSwap(_) => change.marks().map(|m| m.page),
        _ => block_of(change).and_then(|b| pages.get(&b).copied().flatten()),
      };
      page.is_none_or(|p| !gone.contains(&p))
    };
    for steps in [&mut self.undo, &mut self.redo] {
      steps.retain_mut(|step| {
        let before = step.len();
        step.retain(keeps);
        // a document without the pages that show it
        step.len() == before || step.iter().any(|c| !matches!(c, Change::Document { .. }))
      });
    }
  }
}

/// The block whose existence `change` depends on.
pub(super) fn block_of(change: &Change) -> Option<BlockId> {
  match change {
    Change::Stroke { block, .. } => Some(*block),
    // both blocks are on one page
    Change::Move { from, .. } => Some(from.block),
    Change::Swap(changes) => changes.first().and_then(block_of),
    _ => change.marks().map(|m| m.id),
  }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Sibling<I> {
  // the order of the tree: key, then id
  pos: String,
  id: I,
  level: u8,
}

/// The page at `at` and its subpages.
fn subpages(pages: &[Sibling<PageId>], at: usize) -> Range<usize> {
  let below = pages[at + 1..].iter().take_while(|p| p.level > pages[at].level);
  at..at + 1 + below.count()
}

/// The order key for something new before `siblings[at]`. Two devices that insert at one place make the same key, and
/// the ids decide; no key fits between those, so the ones after the new place get new keys too, in the same order.
#[allow(clippy::type_complexity)]
fn key_at<I: Copy>(siblings: &[Sibling<I>], at: usize) -> Result<(String, Vec<(I, String)>), KeyError> {
  let (before, after) = siblings.split_at(at);
  let low = before.last().map(|s| s.pos.as_str());
  let same = after.iter().take_while(|s| Some(s.pos.as_str()) == low).count();
  let (same, rest) = after.split_at(same);
  let mut keys = keys_between(low, rest.first().map(|s| s.pos.as_str()), same.len() + 1)?.into_iter();
  let new = keys.next().ok_or(KeyError::Exhausted)?;
  Ok((new, same.iter().map(|s| s.id).zip(keys).collect()))
}
