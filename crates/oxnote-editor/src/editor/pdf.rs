//! PDF documents in the editing session: insert, replace with a newer version, delete page ranges, and annotation
//! layers anchored to PDF pages. Design: `docs/superpowers/specs/2026-12-04-m5-pdf-design.md`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use oxnote_core::{
  Anchor, Asset, AssetId, Block, BlockContent, BlockId, DocumentId, InkContent, PageId, PdfDocument, PdfPageContent,
  PdfPageId, PdfPageRef, Point, Rect, RemovedReason, Size, StrokeId, asset::sniff_media_type,
};
use oxnote_pdf::{PdfError, PdfFile, ReplacePlan};
use oxnote_store::state::PageData;
use oxnote_store::{Op, key_between};

use super::{Editor, EditorError, Source};
use crate::change::{Change, Placed, Spot};
use crate::geom;
use crate::hold::Finished;
use oxnote_store::Storage;

/// Vertical gap between stacked PDF pages, points.
pub const PDF_PAGE_GAP: f32 = 12.0;
/// Size assumed for a PDF page whose size is unknown (US letter).
const DEFAULT_PAGE: Size = Size {
  width: 612.0,
  height: 792.0,
};

/// Options of [`Editor::insert_pdf`].
#[derive(Clone, Debug, Default)]
pub struct PdfInsert {
  /// Original file name, kept on the asset; its stem is the default title.
  pub file_name: Option<String>,
  pub title: Option<String>,
  /// Source pages to place (default: all).
  pub pages: Option<Range<u32>>,
}

/// What [`Editor::insert_pdf`] created.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfInserted {
  pub document: DocumentId,
  /// One `PdfPage` block per placed page, top to bottom.
  pub blocks: Vec<BlockId>,
}

/// A replace computed by [`Editor::replace_pdf_plan`], to show before [`Editor::apply_replace`] writes it.
#[derive(Clone, Debug)]
pub struct PdfReplacePlan {
  pub document: DocumentId,
  pub plan: ReplacePlan,
  /// The document the plan was computed for; applying fails if it changed since.
  pub base: PdfDocument,
  pub new_sizes: Vec<Size>,
  pub new_texts: Vec<String>,
  new_bytes: Vec<u8>,
}

/// A `PdfPage` block of a document as placed on a page.
#[derive(Clone, Debug)]
struct Placement {
  block: BlockId,
  page: PageId,
  placed: Arc<Placed>,
  height: f32,
}

fn pdf_err(e: PdfError) -> EditorError {
  EditorError::Pdf(e)
}

fn non_empty(s: String) -> Option<String> {
  (!s.trim().is_empty()).then_some(s)
}

fn page_height(p: &PdfPageContent, block: &Block, doc: Option<&PdfDocument>) -> f32 {
  p.size
    .or(block.size)
    .or_else(|| doc.and_then(|d| d.page(p.page.page)).and_then(|pp| pp.size))
    .unwrap_or(DEFAULT_PAGE)
    .height
}

fn inside(outer: &Rect, inner: &Rect) -> bool {
  inner.origin.x >= outer.origin.x
    && inner.origin.y >= outer.origin.y
    && inner.right() <= outer.right()
    && inner.bottom() <= outer.bottom()
}

impl<S: Storage, C: Storage> Editor<S, C> {
  pub(super) fn document(&self, id: DocumentId) -> Option<&PdfDocument> {
    self.meta().documents.iter().find(|d| d.id == id)
  }

  /// Blocks of `page` that are not shown: `PdfPage` blocks of removed pages and everything anchored to them.
  pub(super) fn hidden_blocks(&self, page: PageId) -> HashSet<BlockId> {
    if self.meta().documents.iter().all(|d| d.removed.is_empty()) {
      return HashSet::new();
    }
    match self.any_page(page) {
      Some(data) => self.hidden_of(&data),
      None => HashSet::new(),
    }
  }

  /// [`Editor::hidden_blocks`] of a page's blocks.
  fn hidden_of(&self, data: &PageData) -> HashSet<BlockId> {
    let documents = &self.meta().documents;
    let removed = |r: PdfPageRef| documents.iter().any(|d| d.id == r.document && d.is_removed(r.page));
    if documents.iter().all(|d| d.removed.is_empty()) {
      return HashSet::new();
    }
    let on_page: Vec<&Block> = data.blocks.values().map(|b| &b.block).collect();
    let mut hidden: HashSet<BlockId> = on_page
      .iter()
      .filter(|b| match (&b.content, b.anchor) {
        (BlockContent::PdfPage(p), _) => removed(p.page),
        (_, Some(Anchor::PdfPage { page })) => removed(page),
        _ => false,
      })
      .map(|b| b.id)
      .collect();
    loop {
      let more: Vec<BlockId> = on_page
        .iter()
        .filter(|b| {
          !hidden.contains(&b.id) && matches!(b.anchor, Some(Anchor::Block { block }) if hidden.contains(&block))
        })
        .map(|b| b.id)
        .collect();
      if more.is_empty() {
        return hidden;
      }
      hidden.extend(more);
    }
  }

  /// Every visible `PdfPage` block of `document` on a page of the notebook, by logical page (the first block if a
  /// page is placed twice), among `pages` (every page that may show it, read once by the caller).
  fn placements(&self, document: DocumentId, pages: &PagesRead<'_>) -> HashMap<PdfPageId, Placement> {
    let doc = self.document(document);
    let mut ids: Vec<PageId> = pages.keys().copied().collect();
    ids.sort_unstable();
    let mut out: HashMap<PdfPageId, Placement> = HashMap::new();
    for page in ids {
      let Some(data) = pages.get(&page) else { continue };
      let mut all: Vec<(&str, BlockId)> = data
        .blocks
        .iter()
        .filter(|(_, b)| matches!(&b.block.content, BlockContent::PdfPage(p) if p.page.document == document && doc.is_some_and(|d| d.page(p.page.page).is_some())))
        .map(|(id, b)| (b.pos.as_str(), *id))
        .collect();
      all.sort_unstable();
      for (_, id) in all {
        let Some(b) = data.blocks.get(&id) else { continue };
        let BlockContent::PdfPage(p) = &b.block.content else {
          continue;
        };
        out.entry(p.page.page).or_insert_with(|| Placement {
          block: id,
          page,
          placed: Arc::new(Placed {
            pos: b.pos.clone(),
            block: b.block.clone(),
          }),
          height: page_height(p, &b.block, doc),
        });
      }
    }
    out
  }

  /// Rect of `block` on `page` (blocks `data`, origins `origins`).
  fn rect_in(&self, page: PageId, data: &PageData, origins: &HashMap<BlockId, Point>, block: BlockId) -> Option<Rect> {
    if Some(page) == self.page
      && let Some(r) = self.bounds.get(&block)
    {
      return Some(*r);
    }
    let b = &data.blocks.get(&block)?.block;
    let origin = origins.get(&block).copied().unwrap_or(Point::ZERO);
    Some(match &b.content {
      BlockContent::PdfPage(p) => {
        let size = p.size.or(b.size).unwrap_or(DEFAULT_PAGE);
        Rect::new(origin.x, origin.y, size.width, size.height)
      }
      _ => geom::estimate(b, origin),
    })
  }
}

/// The ink blocks of a page with `anchor` (a PDF page or a PDF page block), in drawing order. There is more than one
/// when ink went above a picture that lies over the first.
pub(super) fn layers_in(data: &PageData, anchor: Anchor) -> Vec<BlockId> {
  let mut layers: Vec<(&str, BlockId)> = data
    .blocks
    .iter()
    .filter(|(_, b)| b.block.anchor == Some(anchor) && matches!(b.block.content, BlockContent::Ink(_)))
    .map(|(id, b)| (b.pos.as_str(), *id))
    .collect();
  layers.sort_unstable();
  layers.into_iter().map(|(_, id)| id).collect()
}

/// A logical page anchor resolves to the first printout in drawing order.
pub(super) fn first_printouts(blocks: &[&Block]) -> HashMap<PdfPageRef, BlockId> {
  let mut first = HashMap::new();
  for b in blocks {
    if let BlockContent::PdfPage(p) = &b.content {
      first.entry(p.page).or_insert(b.id);
    }
  }
  first
}

fn printout_anchor(first: Option<BlockId>, target: BlockId, page: PdfPageRef) -> Anchor {
  if first == Some(target) {
    Anchor::PdfPage { page }
  } else {
    Anchor::Block { block: target }
  }
}

/// Pages read for one command, so a page not in memory is read from the cache once.
type PagesRead<'a> = HashMap<PageId, Cow<'a, PageData>>;

impl<S: Storage, C: Storage> Editor<S, C> {
  /// The topmost visible `PdfPage` block of the open page under `p`, with its page reference.
  pub(super) fn pdf_page_at(&mut self, p: Point) -> Result<Option<(BlockId, PdfPageRef)>, EditorError> {
    let order = self.cache()?.order.clone();
    for id in order.into_iter().rev() {
      let Some(BlockContent::PdfPage(c)) = self.loaded(id).map(|b| &b.block.content) else {
        continue;
      };
      let r = c.page;
      if let Some(rect) = self.block_rect(id)?
        && geom::contains(&rect, p)
      {
        return Ok(Some((id, r)));
      }
    }
    Ok(None)
  }

  /// Stores a finished stroke (page coordinates) in the topmost annotation layer of the PDF page `target` shows,
  /// creating one on first use and above a picture that would hide the stroke. A layer anchored to the PDF page
  /// resolves to the first block showing that page, so when another block before `target` shows the same page (two
  /// printouts of one PDF), the layer is anchored to `target`.
  pub(super) fn add_annotation_stroke(
    &mut self,
    target: BlockId,
    page_ref: PdfPageRef,
    stroke: &Finished,
  ) -> Result<(), EditorError> {
    let page = self.page.ok_or(EditorError::NoPage)?;
    let order = self.cache()?.order.clone();
    let first = order.into_iter().find(|b| {
      matches!(self.loaded(*b).map(|b| &b.block.content),
        Some(BlockContent::PdfPage(p)) if p.page == page_ref)
    });
    let anchor = printout_anchor(first, target, page_ref);
    let top = self.read_page(page)?.and_then(|data| layers_in(&data, anchor).pop());
    let layer = match top {
      Some(id) if !self.hidden_in(id, stroke)? => Some(id),
      _ => None,
    };
    let mut changes = Vec::new();
    let (layer, last, origin) = match layer {
      Some(id) => (id, self.last_stroke(id), self.origin(id)?),
      None => {
        let mut block = self.layer_for(stroke);
        block.anchor = Some(anchor);
        let id = block.id;
        changes.push(Change::Block {
          id,
          page,
          from: None,
          to: Some(Arc::new(Placed {
            pos: self.key_on_top()?,
            block,
          })),
        });
        (id, None, self.origin(target)?)
      }
    };
    self.commit_stroke(changes, layer, origin, last, stroke)
  }

  /// Writes PDF bytes as an asset (once per content) and returns its id.
  fn put_pdf_asset(&mut self, bytes: &[u8], file_name: Option<&str>) -> Result<AssetId, EditorError> {
    let Source::Store(store) = &mut self.source else {
      return Err(EditorError::ReadOnly);
    };
    let hash = store.put_asset(bytes)?;
    let asset = Asset {
      id: AssetId::for_hash(&hash),
      hash,
      size: bytes.len() as u64,
      media_type: sniff_media_type(bytes, file_name),
      file_name: file_name.map(str::to_string),
    };
    let id = asset.id;
    if !self.meta().assets.contains_key(&id) {
      self.apply_ops(vec![Op::AddAsset { asset }])?;
    }
    Ok(id)
  }

  fn open_asset(&self, id: AssetId) -> Result<Box<dyn PdfFile>, EditorError> {
    let Source::Store(store) = &self.source else {
      return Err(EditorError::ReadOnly);
    };
    let asset = self.meta().assets.get(&id).ok_or(EditorError::MissingAsset(id))?;
    let bytes = store.asset_bytes(&asset.hash)?.ok_or(EditorError::MissingAsset(id))?;
    oxnote_pdf::open(bytes).map_err(pdf_err)
  }

  /// Inserts a PDF on the open page: the bytes become one asset and a [`PdfDocument`], each page a `PdfPage` block
  /// (with its text, for search) stacked from `at` downwards. One undo step.
  pub fn insert_pdf(&mut self, bytes: &[u8], at: Point, options: PdfInsert) -> Result<PdfInserted, EditorError> {
    self.writable()?;
    let open = Some(self.page.ok_or(EditorError::NoPage)?);
    self.text_blur()?;
    self.look()?;
    let page = self.still_open(open)?.ok_or(EditorError::NoPage)?;
    let file = oxnote_pdf::open(bytes.to_vec()).map_err(pdf_err)?;
    let count = file.page_count();
    let range = options.pages.clone().unwrap_or(0..count);
    let range = range.start.min(count)..range.end.min(count);
    let texts = file.text_batch(range.clone());
    let asset = self.put_pdf_asset(bytes, options.file_name.as_deref())?;
    let mut doc = PdfDocument::new(asset, count);
    doc.pages.retain(|p| range.contains(&p.source_index));
    doc.title = options.title.or_else(|| {
      options
        .file_name
        .as_deref()
        .map(|n| n.rsplit_once('.').map_or(n, |(stem, _)| stem).to_string())
    });
    for p in &mut doc.pages {
      p.size = Some(file.page_size(p.source_index).unwrap_or(DEFAULT_PAGE));
    }
    let mut changes = vec![Change::Document {
      id: doc.id,
      from: None,
      to: Some(doc.clone()),
    }];
    let mut pos = self.key_on_top()?;
    let mut y = at.y;
    let mut blocks = Vec::new();
    for (k, p) in doc.pages.iter().enumerate() {
      let size = p.size.unwrap_or(DEFAULT_PAGE);
      let text = texts.get(k).cloned().and_then(Result::ok).and_then(non_empty);
      let block = Block::new(
        Point::new(at.x, y),
        BlockContent::PdfPage(PdfPageContent {
          page: PdfPageRef {
            document: doc.id,
            page: p.id,
          },
          size: Some(size),
          preview: None,
          text,
        }),
      );
      y += size.height + PDF_PAGE_GAP;
      blocks.push(block.id);
      changes.push(Change::Block {
        id: block.id,
        page,
        from: None,
        to: Some(Arc::new(Placed {
          pos: pos.clone(),
          block,
        })),
      });
      pos = key_between(Some(&pos), None)?;
    }
    self.commit(changes)?;
    Ok(PdfInserted {
      document: doc.id,
      blocks,
    })
  }

  /// Compares `document` with a newer version of its PDF and returns the plan (nothing is written). The old side is
  /// every page of the current asset, so pages the user deleted are recognized and stay deleted.
  pub fn replace_pdf_plan(&self, document: DocumentId, new_bytes: Vec<u8>) -> Result<PdfReplacePlan, EditorError> {
    self.writable()?;
    let base = self
      .document(document)
      .cloned()
      .ok_or(EditorError::NoSuchDocument(document))?;
    let old = self.open_asset(base.asset)?;
    let new = oxnote_pdf::open(new_bytes.clone()).map_err(pdf_err)?;
    let plan = oxnote_pdf::align(&oxnote_pdf::signatures(&*old), &oxnote_pdf::signatures(&*new));
    let n = new.page_count();
    let new_sizes = (0..n).map(|i| new.page_size(i).unwrap_or(DEFAULT_PAGE)).collect();
    let new_texts = new
      .text_batch(0..n)
      .into_iter()
      .map(Result::unwrap_or_default)
      .collect();
    Ok(PdfReplacePlan {
      document,
      plan,
      base,
      new_sizes,
      new_texts,
      new_bytes,
    })
  }

  /// Writes a replace: the new asset, then one undo step with the updated document (matched pages keep their ids
  /// and annotations, removed ones are hidden, with `insert_new` inserted pages get blocks after their predecessor),
  /// updated page text and sizes, and the column reflowed. Fails with [`EditorError::StalePlan`] if the document
  /// changed since the plan.
  pub fn apply_replace(&mut self, plan: &PdfReplacePlan, insert_new: bool) -> Result<(), EditorError> {
    self.writable()?;
    self.cancel_drag();
    let open = self.page;
    self.text_blur()?;
    self.look()?;
    self.still_open(open)?;
    if self.document(plan.document) != Some(&plan.base) {
      return Err(EditorError::StalePlan);
    }
    let file_name = self
      .meta()
      .assets
      .get(&plan.base.asset)
      .and_then(|a| a.file_name.clone());
    let asset = self.put_pdf_asset(&plan.new_bytes, file_name.as_deref())?;
    let applied = plan.plan.apply(&plan.base, asset, &plan.new_sizes, insert_new);
    let texts: HashMap<PdfPageId, (Option<String>, Size)> = applied
      .document
      .pages
      .iter()
      .map(|p| {
        let i = p.source_index as usize;
        let text = plan.new_texts.get(i).cloned().and_then(non_empty);
        (p.id, (text, plan.new_sizes.get(i).copied().unwrap_or(DEFAULT_PAGE)))
      })
      .collect();
    self.rewrite_document(applied.document, |content| {
      if let Some((text, size)) = texts.get(&content.page.page) {
        content.text = text.clone();
        content.size = Some(*size);
      }
    })
  }

  /// Hides the logical pages of `document` whose source index (in the current asset) is in `pages`; blocks below
  /// them move up. One undo step.
  pub fn delete_pdf_pages(&mut self, document: DocumentId, pages: Range<u32>) -> Result<(), EditorError> {
    self.writable()?;
    self.cancel_drag();
    let open = self.page;
    self.text_blur()?;
    self.look()?;
    self.still_open(open)?;
    let base = self
      .document(document)
      .cloned()
      .ok_or(EditorError::NoSuchDocument(document))?;
    let mut doc = base.clone();
    if doc
      .hide_pages(RemovedReason::Deleted, |p| !pages.contains(&p.source_index))
      .is_empty()
    {
      return Ok(());
    }
    self.rewrite_document(doc, |_| {})
  }

  /// One undo step that switches the document to `doc`: adopts loose content into the annotation layers of the
  /// document's pages, writes the document, updates every visible page block (`update`), closes the gap of blocks
  /// of removed pages, and places blocks for new logical pages after their predecessor (or before their successor).
  fn rewrite_document(&mut self, doc: PdfDocument, update: impl Fn(&mut PdfPageContent)) -> Result<(), EditorError> {
    // every page that may show the document is changed below: bring them into memory once instead of reading each
    // several times from the cache
    let mut pdf_pages: Vec<PageId> = self
      .meta()
      .pages
      .iter()
      .filter(|(_, ps)| ps.has_pdf())
      .map(|(id, _)| *id)
      .collect();
    pdf_pages.sort_unstable();
    for &page in &pdf_pages {
      self.load_page(page)?;
    }
    // a rebuild while loading may have moved some out again: read those once
    let mut keys = HashMap::new();
    let (before, mut changes) = {
      let mut pages: PagesRead<'_> = HashMap::new();
      for &page in &pdf_pages {
        if let Some(d) = self.read_page(page)? {
          if let Some(top) = d.blocks.values().map(|b| b.pos.as_str()).max() {
            keys.insert(page, top.to_string());
          }
          pages.insert(page, d);
        }
      }
      let before = self.placements(doc.id, &pages);
      let changes = self.adoption(&before, &pages, &mut keys)?;
      (before, changes)
    };
    changes.push(Change::Document {
      id: doc.id,
      from: self.document(doc.id).cloned(),
      to: Some(doc.clone()),
    });

    let visible: HashSet<PdfPageId> = doc.pages.iter().map(|p| p.id).collect();
    // vertical shifts per oxnote page as (y of the event, dy): a block moves by every event above it
    let mut shifts: HashMap<PageId, Vec<(f32, f32)>> = HashMap::new();
    for pl in before.values().filter(|pl| !visible.contains(&pl.pdf_page())) {
      shifts
        .entry(pl.page)
        .or_default()
        .push((pl.placed.block.position.y, -(pl.height + PDF_PAGE_GAP)));
    }
    // (oxnote page, y whose shift applies, x, y before shifting, block)
    let mut new_blocks: Vec<(PageId, f32, f32, f32, Block)> = Vec::new();
    let mut stacked: HashMap<(PdfPageId, bool), f32> = HashMap::new();
    for (k, p) in doc.pages.iter().enumerate() {
      if before.contains_key(&p.id) {
        continue;
      }
      let size = p.size.unwrap_or(DEFAULT_PAGE);
      let step = size.height + PDF_PAGE_GAP;
      let prev = doc.pages[..k]
        .iter()
        .rev()
        .find_map(|q| before.get(&q.id).map(|pl| (q.id, pl)));
      let next = || {
        doc.pages[k + 1..]
          .iter()
          .find_map(|q| before.get(&q.id).map(|pl| (q.id, pl)))
      };
      let (on, base, x, y) = if let Some((qid, pl)) = prev {
        let pos = pl.placed.block.position;
        let offset = stacked.entry((qid, true)).or_insert(0.0);
        let y = pos.y + pl.height + PDF_PAGE_GAP + *offset;
        *offset += step;
        // the event sits just below the predecessor's top, so the predecessor stays and everything below moves
        shifts.entry(pl.page).or_default().push((pos.y + 0.001, step));
        (pl.page, pos.y, pos.x, y)
      } else if let Some((qid, pl)) = next() {
        let pos = pl.placed.block.position;
        let offset = stacked.entry((qid, false)).or_insert(0.0);
        let y = pos.y + *offset;
        *offset += step;
        shifts.entry(pl.page).or_default().push((pos.y - 0.001, step));
        (pl.page, pos.y - 0.002, pos.x, y)
      } else {
        continue;
      };
      let block = Block::new(
        Point::new(x, y),
        BlockContent::PdfPage(PdfPageContent {
          page: PdfPageRef {
            document: doc.id,
            page: p.id,
          },
          size: Some(size),
          preview: None,
          text: None,
        }),
      );
      new_blocks.push((on, base, x, y, block));
    }
    let shift = |page: PageId, y: f32| -> f32 {
      shifts
        .get(&page)
        .map_or(0.0, |s| s.iter().filter(|(ey, _)| *ey < y).map(|(_, dy)| dy).sum())
    };
    let mut ordered: Vec<&Placement> = before.values().collect();
    ordered.sort_by_key(|pl| pl.block);
    for pl in ordered {
      if !visible.contains(&pl.pdf_page()) {
        continue;
      }
      let mut to = Placed::clone(&pl.placed);
      to.block.position.y += shift(pl.page, pl.placed.block.position.y);
      if let BlockContent::PdfPage(c) = &mut to.block.content {
        update(c);
      }
      if to != *pl.placed {
        changes.push(Change::Block {
          id: pl.block,
          page: pl.page,
          from: Some(Arc::clone(&pl.placed)),
          to: Some(Arc::new(to)),
        });
      }
    }
    for (on, base, x, y, mut block) in new_blocks {
      block.position = Point::new(x, y + shift(on, base));
      if let BlockContent::PdfPage(c) = &mut block.content {
        update(c);
      }
      let pos = self.top_key_on(on, &mut keys)?;
      changes.push(Change::Block {
        id: block.id,
        page: on,
        from: None,
        to: Some(Arc::new(Placed { pos, block })),
      });
    }
    self.commit(changes)?;
    self.invalidate(true);
    self.delta.reload = true;
    self.trim()
  }

  /// An order key above every block of `page` and every key handed out in this step (`keys`).
  fn top_key_on(&self, page: PageId, keys: &mut HashMap<PageId, String>) -> Result<String, EditorError> {
    let top = match keys.get(&page) {
      Some(k) => Some(k.clone()),
      None => self
        .read_page(page)?
        .and_then(|d| d.blocks.values().map(|b| b.pos.as_str()).max().map(str::to_string)),
    };
    let key = key_between(top.as_deref(), None)?;
    keys.insert(page, key.clone());
    Ok(key)
  }

  /// Annotations are deleted before their printout, so undo brings the printout back first.
  pub(super) fn printout_annotations(&self, page: PageId, selected: &[BlockId]) -> Vec<BlockId> {
    let printouts: HashSet<_> = selected
      .iter()
      .copied()
      .filter(|id| {
        matches!(
          self.loaded(*id).map(|b| &b.block.content),
          Some(BlockContent::PdfPage(_))
        )
      })
      .collect();
    if printouts.is_empty() {
      return Vec::new();
    }
    let blocks: Vec<&Block> = self
      .order(page)
      .iter()
      .filter_map(|(_, id)| self.loaded(*id).map(|b| &b.block))
      .collect();
    let first = first_printouts(&blocks);
    blocks
      .iter()
      .filter_map(|b| {
        let owner = match b.anchor.as_ref()? {
          Anchor::PdfPage { page } => first.get(page)?,
          Anchor::Block { block } => block,
        };
        printouts.contains(owner).then_some(b.id)
      })
      .collect()
  }

  /// Changes that move loose content lying completely on a visible page of `placements` onto that page: strokes of
  /// unanchored ink blocks into the page's annotation layer, unanchored text, image and file blocks get an anchor.
  /// Ink stays above and below the pictures and PDF pages that it touches (M18-5).
  fn adoption(
    &self,
    placements: &HashMap<PdfPageId, Placement>,
    read: &PagesRead<'_>,
    keys: &mut HashMap<PageId, String>,
  ) -> Result<Vec<Change>, EditorError> {
    let mut changes = Vec::new();
    let mut pages: Vec<PageId> = read.keys().copied().collect();
    pages.sort_unstable();
    for on in pages {
      let data = &read[&on];
      let blocks: Vec<&Block> = data.order().iter().map(|(_, id)| &data.blocks[id].block).collect();
      let hidden = self.hidden_of(data);
      let (page_origins, first) = geom::origins(&blocks);
      let mut targets = Vec::new();
      for b in &blocks {
        if let BlockContent::PdfPage(p) = &b.content
          && placements.get(&p.page.page).is_some_and(|pl| pl.pdf_ref() == p.page)
          && !hidden.contains(&b.id)
          && let Some(rect) = self.rect_in(on, data, &page_origins, b.id)
        {
          let anchor = printout_anchor(first.get(&p.page).copied(), b.id, p.page);
          targets.push((rect, b.id, anchor, page_origins[&b.id]));
        }
      }
      if targets.is_empty() {
        continue;
      }
      let target_of = |r: &Rect| {
        targets
          .iter()
          .rev()
          .find(|(t, ..)| inside(t, r))
          .map(|&(_, id, anchor, origin)| (id, anchor, origin))
      };
      // a point well outside every target tells without the bounds of the whole stroke
      let near = |x: f32, y: f32| {
        targets.iter().any(|(t, ..)| {
          x >= t.origin.x - 1.0 && y >= t.origin.y - 1.0 && x <= t.right() + 1.0 && y <= t.bottom() + 1.0
        })
      };
      let loose = blocks.iter().filter(|b| b.anchor.is_none() && !hidden.contains(&b.id));
      let at: HashMap<BlockId, usize> = blocks.iter().enumerate().map(|(i, b)| (b.id, i)).collect();
      let hiding = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| geom::hides_ink(&b.content) && !hidden.contains(&b.id));
      let hiding: Vec<(usize, Rect)> = hiding
        .filter_map(|(i, b)| Some((i, self.rect_in(on, data, &page_origins, b.id)?)))
        .collect();
      // whether nothing after `from` and before `to` lies on `ink`
      let clear = |from: usize, to: usize, ink: &Rect| {
        let start = hiding.partition_point(|h| h.0 <= from);
        let between = hiding[start..].iter().take_while(|h| h.0 < to);
        !between.into_iter().any(|h| geom::overlap(&h.1, ink))
      };
      let mut layers: HashMap<BlockId, Vec<BlockId>> = HashMap::new();
      // the layers made here on top, those right above the ink they take, and the last stroke of every layer used
      let mut made: HashMap<BlockId, BlockId> = HashMap::new();
      let mut lasts: HashMap<BlockId, Option<StrokeId>> = HashMap::new();
      for block in loose {
        let id = block.id;
        let origin = page_origins.get(&id).copied().unwrap_or(Point::ZERO);
        match &block.content {
          BlockContent::Ink(ink) => {
            let before = std::iter::once(None).chain(ink.strokes.iter().map(|s| Some(s.id)));
            let moving: Vec<_> = before
              .zip(&ink.strokes)
              .filter_map(|(before, s)| {
                let [x, y] = *s.points.xy().first()?;
                if !near(x + origin.x, y + origin.y) {
                  return None;
                }
                let b = s.bounds()?;
                let b = Rect::new(
                  b.origin.x + origin.x,
                  b.origin.y + origin.y,
                  b.size.width,
                  b.size.height,
                );
                target_of(&b).map(|target| (before, s, target))
              })
              .collect();
            if moving.is_empty() {
              continue;
            }
            let here = at[&id];
            let mut low: HashMap<BlockId, Option<BlockId>> = HashMap::new();
            // layer by layer: strokes next to each other are written together
            let mut moves: Vec<(BlockId, Vec<Change>)> = Vec::new();
            for (before, s, (target, anchor, page_origin)) in moving {
              let Some(mut painted) = geom::painted(s) else { continue };
              painted.origin = Point::new(painted.origin.x + origin.x, painted.origin.y + origin.y);
              // the next layer above the ink, else the topmost one below it
              let existing = layers.entry(target).or_insert_with(|| layers_in(data, anchor));
              let next = existing.iter().find(|l| at[*l] > here);
              let above = next.filter(|l| clear(here, at[*l], &painted));
              let below = || {
                existing
                  .last()
                  .filter(|l| next.is_none() && clear(at[*l], here, &painted))
              };
              let layer = match above.or_else(below) {
                Some(l) => *l,
                None => {
                  let on_top = clear(here, blocks.len(), &painted);
                  let known = match on_top {
                    true => made.get(&target).copied().map(Some),
                    false => low.get(&target).copied(),
                  };
                  let new = match known {
                    Some(l) => l,
                    None => {
                      let pos = match on_top {
                        true => Some(self.top_key_on(on, keys)?),
                        // two blocks another device put at the same place leave no room: the ink stays where it is
                        false => {
                          let pos = |i: usize| {
                            blocks
                              .get(i)
                              .and_then(|b| data.blocks.get(&b.id))
                              .map(|b| b.pos.as_str())
                          };
                          key_between(pos(here), pos(here + 1)).ok()
                        }
                      };
                      let new = pos.map(|pos| {
                        let mut block = Block::new(Point::ZERO, BlockContent::Ink(InkContent::default()));
                        block.anchor = Some(anchor);
                        let id = block.id;
                        changes.push(Change::Block {
                          id,
                          page: on,
                          from: None,
                          to: Some(Arc::new(Placed { pos, block })),
                        });
                        id
                      });
                      match (on_top, new) {
                        (true, Some(l)) => _ = made.insert(target, l),
                        _ => _ = low.insert(target, new),
                      }
                      new
                    }
                  };
                  let Some(l) = new else { continue };
                  l
                }
              };
              let last = lasts.get(&layer).copied().unwrap_or_else(|| data.last_stroke(layer));
              let layer_origin = page_origins.get(&layer).copied().unwrap_or(page_origin);
              let mut moved = s.clone();
              moved
                .points
                .translate(origin.x - layer_origin.x, origin.y - layer_origin.y);
              moved.canonicalize();
              lasts.insert(layer, Some(moved.id));
              let from = Spot {
                block: id,
                stroke: s.clone(),
                anchor: before,
              };
              let to = Spot {
                block: layer,
                stroke: moved,
                anchor: last,
              };
              match moves.iter_mut().find(|m| m.0 == layer) {
                Some(m) => m.1.push(Change::Move { from, to }),
                None => moves.push((layer, vec![Change::Move { from, to }])),
              }
            }
            changes.extend(moves.into_iter().flat_map(|m| m.1));
          }
          BlockContent::Text(_) | BlockContent::Image(_) | BlockContent::File(_) => {
            let Some(rect) = self.rect_in(on, data, &page_origins, id) else {
              continue;
            };
            let Some((_, anchor, page_origin)) = target_of(&rect) else {
              continue;
            };
            let Some(cur) = data.blocks.get(&id).map(|b| Placed {
              pos: b.pos.clone(),
              block: b.block.clone(),
            }) else {
              continue;
            };
            let mut to = cur.clone();
            to.block.anchor = Some(anchor);
            to.block.position = Point::new(origin.x - page_origin.x, origin.y - page_origin.y);
            changes.push(Change::Block {
              id,
              page: on,
              from: Some(Arc::new(cur)),
              to: Some(Arc::new(to)),
            });
          }
          BlockContent::PdfPage(_) => {}
        }
      }
    }
    Ok(changes)
  }
}

impl Placement {
  fn pdf_ref(&self) -> PdfPageRef {
    match &self.placed.block.content {
      BlockContent::PdfPage(p) => p.page,
      _ => unreachable!("placements hold PdfPage blocks"),
    }
  }

  fn pdf_page(&self) -> PdfPageId {
    self.pdf_ref().page
  }
}
