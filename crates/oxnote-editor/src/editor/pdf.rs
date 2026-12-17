//! PDF documents in the editing session: insert, replace with a newer version, delete page ranges, and annotation
//! layers anchored to PDF pages. Design: `docs/superpowers/specs/2026-12-04-m5-pdf-design.md`.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use oxnote_core::{
  Anchor, Asset, AssetId, Block, BlockContent, BlockId, DocumentId, InkContent, PageId, PdfDocument, PdfPageContent,
  PdfPageId, PdfPageRef, Point, Rect, RemovedReason, Size, Stroke, StrokeId, asset::sniff_media_type,
};
use oxnote_pdf::{PdfError, PdfFile, ReplacePlan};
use oxnote_store::state::PageData;
use oxnote_store::{Op, key_between};

use super::{Editor, EditorError, Source};
use crate::change::{Change, Placed};
use crate::geom;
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
  placed: Placed,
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
  fn document(&self, id: DocumentId) -> Option<&PdfDocument> {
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
  /// page is placed twice). Pages not in memory are read from the store's cache.
  fn placements(&self, document: DocumentId) -> Result<HashMap<PdfPageId, Placement>, EditorError> {
    let doc = self.document(document);
    let mut pages: Vec<PageId> = self
      .meta()
      .pages
      .iter()
      .filter(|(_, ps)| ps.has_pdf())
      .map(|(id, _)| *id)
      .collect();
    pages.sort_unstable();
    let mut out: HashMap<PdfPageId, Placement> = HashMap::new();
    for page in pages {
      let Some(data) = self.read_page(page)? else { continue };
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
          placed: Placed {
            pos: b.pos.clone(),
            block: b.block.clone(),
          },
          height: page_height(p, &b.block, doc),
        });
      }
    }
    Ok(out)
  }

  /// Origin of a block in page coordinates, resolved over all blocks of its page (also off the open page).
  fn origin_on(&self, page: PageId, block: BlockId) -> Result<Point, EditorError> {
    let Some(data) = self.read_page(page)? else {
      return Ok(Point::ZERO);
    };
    let blocks: Vec<&Block> = data.blocks.values().map(|b| &b.block).collect();
    Ok(geom::origins(&blocks).get(&block).copied().unwrap_or(Point::ZERO))
  }

  fn rect_on(&self, page: PageId, block: BlockId) -> Result<Option<Rect>, EditorError> {
    if Some(page) == self.page
      && let Some(r) = self.bounds.get(&block)
    {
      return Ok(Some(*r));
    }
    let Some(b) = self.read_block(block)? else {
      return Ok(None);
    };
    let b = b.into_owned().block;
    let origin = self.origin_on(page, block)?;
    Ok(Some(match &b.content {
      BlockContent::PdfPage(p) => {
        let size = p.size.or(b.size).unwrap_or(DEFAULT_PAGE);
        Rect::new(origin.x, origin.y, size.width, size.height)
      }
      _ => geom::estimate(&b, origin),
    }))
  }

  /// The ink block on `on` with `anchor` (a PDF page or a PDF page block), if any.
  fn annotation_layer(&self, on: PageId, anchor: Anchor) -> Result<Option<BlockId>, EditorError> {
    let Some(data) = self.read_page(on)? else {
      return Ok(None);
    };
    let mut layers: Vec<(&str, BlockId)> = data
      .blocks
      .iter()
      .filter(|(_, b)| b.block.anchor == Some(anchor) && matches!(b.block.content, BlockContent::Ink(_)))
      .map(|(id, b)| (b.pos.as_str(), *id))
      .collect();
    layers.sort_unstable();
    Ok(layers.first().map(|(_, id)| *id))
  }

  fn last_stroke(&self, block: BlockId) -> Result<Option<oxnote_core::StrokeId>, EditorError> {
    Ok(match self.read_block(block)?.as_deref().map(|b| &b.block.content) {
      Some(BlockContent::Ink(ink)) => ink.strokes.last().map(|s| s.id),
      _ => None,
    })
  }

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

  /// Stores a finished stroke (page coordinates) in the annotation layer of the PDF page `target` shows, creating
  /// the layer on first use. A layer anchored to the PDF page resolves to the first block showing that page, so when
  /// another block before `target` shows the same page (two printouts of one PDF), the layer is anchored to `target`.
  pub(super) fn add_annotation_stroke(
    &mut self,
    target: BlockId,
    page_ref: PdfPageRef,
    mut stroke: Stroke,
  ) -> Result<(), EditorError> {
    let page = self.page.ok_or(EditorError::NoPage)?;
    let order = self.cache()?.order.clone();
    let first = order.into_iter().find(|b| {
      matches!(self.loaded(*b).map(|b| &b.block.content),
        Some(BlockContent::PdfPage(p)) if p.page == page_ref)
    });
    let anchor = match first == Some(target) {
      true => Anchor::PdfPage { page: page_ref },
      false => Anchor::Block { block: target },
    };
    let mut changes = Vec::new();
    let (layer, last, origin) = match self.annotation_layer(page, anchor)? {
      Some(id) => (id, self.last_stroke(id)?, self.origin(id)?),
      None => {
        let mut block = Block::new(Point::ZERO, BlockContent::Ink(InkContent::default()));
        block.anchor = Some(anchor);
        let id = block.id;
        changes.push(Change::Block {
          id,
          page,
          from: None,
          to: Some(Placed {
            pos: self.key_on_top()?,
            block,
          }),
        });
        (id, None, self.origin(target)?)
      }
    };
    stroke.points.translate(-origin.x, -origin.y);
    stroke.canonicalize();
    changes.push(Change::Stroke {
      block: layer,
      id: stroke.id,
      from: None,
      to: Some(stroke),
      anchor: last,
    });
    self.commit(changes)
  }

  /// Applies a document change (undo/redo and the commands below). Documents cannot be deleted, so a change to
  /// `None` leaves the document as it is.
  pub(super) fn run_document(
    &mut self,
    id: DocumentId,
    from: Option<PdfDocument>,
    to: Option<PdfDocument>,
    check: bool,
    applied: &mut Vec<Change>,
  ) -> Result<(), EditorError> {
    let cur = self.document(id).cloned();
    if check && cur != from {
      return Ok(());
    }
    let Some(to) = to else { return Ok(()) };
    if cur.as_ref() == Some(&to) {
      return Ok(());
    }
    self.apply_ops(vec![Op::PutDocument { document: to.clone() }])?;
    self.invalidate(true);
    self.delta.reload = true;
    applied.push(Change::Document {
      id,
      from: cur,
      to: Some(to),
    });
    Ok(())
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
    let page = self.page.ok_or(EditorError::NoPage)?;
    self.text_blur()?;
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
        to: Some(Placed {
          pos: pos.clone(),
          block,
        }),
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
    self.text_blur()?;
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
    self.text_blur()?;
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
    for page in pdf_pages {
      self.load_page(page)?;
    }
    let before = self.placements(doc.id)?;
    let mut keys = HashMap::new();
    let mut changes = self.adoption(&before, &mut keys)?;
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
      let mut to = pl.placed.clone();
      to.block.position.y += shift(pl.page, pl.placed.block.position.y);
      if let BlockContent::PdfPage(c) = &mut to.block.content {
        update(c);
      }
      if to != pl.placed {
        changes.push(Change::Block {
          id: pl.block,
          page: pl.page,
          from: Some(pl.placed.clone()),
          to: Some(to),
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
        to: Some(Placed { pos, block }),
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

  /// Changes that move loose content lying completely on a visible page of `placements` onto that page: strokes of
  /// unanchored ink blocks into the page's annotation layer, unanchored text, image and file blocks get an anchor.
  fn adoption(
    &self,
    placements: &HashMap<PdfPageId, Placement>,
    keys: &mut HashMap<PageId, String>,
  ) -> Result<Vec<Change>, EditorError> {
    let mut changes = Vec::new();
    let mut by_page: HashMap<PageId, Vec<(&Placement, Rect, Point)>> = HashMap::new();
    for pl in placements.values() {
      if let Some(rect) = self.rect_on(pl.page, pl.block)? {
        let origin = self.origin_on(pl.page, pl.block)?;
        by_page.entry(pl.page).or_default().push((pl, rect, origin));
      }
    }
    let mut pages: Vec<PageId> = by_page.keys().copied().collect();
    pages.sort();
    for on in pages {
      let targets = by_page.get_mut(&on).expect("listed");
      targets.sort_by_key(|(pl, ..)| pl.block);
      let target_of = |r: &Rect| {
        targets
          .iter()
          .find(|(_, t, _)| inside(t, r))
          .map(|(pl, _, origin)| (pl.pdf_ref(), *origin))
      };
      let Some(data) = self.read_page(on)? else { continue };
      let hidden = self.hidden_of(&data);
      let mut loose: Vec<(&str, BlockId)> = data
        .blocks
        .iter()
        .filter(|(id, b)| {
          b.block.anchor.is_none() && !hidden.contains(id) && !matches!(b.block.content, BlockContent::PdfPage(_))
        })
        .map(|(id, b)| (b.pos.as_str(), *id))
        .collect();
      loose.sort_unstable();
      let loose: Vec<BlockId> = loose.into_iter().map(|(_, id)| id).collect();
      let mut layers: HashMap<PdfPageRef, (BlockId, Option<StrokeId>)> = HashMap::new();
      for id in loose {
        let Some(block) = data.blocks.get(&id).map(|b| &b.block) else {
          continue;
        };
        let origin = self.origin_on(on, id)?;
        match &block.content {
          BlockContent::Ink(ink) => {
            let moving: Vec<(&Stroke, PdfPageRef, Point)> = ink
              .strokes
              .iter()
              .filter_map(|s| {
                let b = s.bounds()?;
                let b = Rect::new(
                  b.origin.x + origin.x,
                  b.origin.y + origin.y,
                  b.size.width,
                  b.size.height,
                );
                target_of(&b).map(|(r, o)| (s, r, o))
              })
              .collect();
            if moving.is_empty() {
              continue;
            }
            let ids: Vec<(BlockId, StrokeId)> = moving.iter().map(|(s, ..)| (id, s.id)).collect();
            changes.extend(self.removals(&ids)?);
            for (s, page_ref, page_origin) in moving {
              let (layer, last) = match layers.get(&page_ref) {
                Some(l) => *l,
                None => match self.annotation_layer(on, Anchor::PdfPage { page: page_ref })? {
                  Some(l) => (l, self.last_stroke(l)?),
                  None => {
                    let mut layer = Block::new(Point::ZERO, BlockContent::Ink(InkContent::default()));
                    layer.anchor = Some(Anchor::PdfPage { page: page_ref });
                    let lid = layer.id;
                    changes.push(Change::Block {
                      id: lid,
                      page: on,
                      from: None,
                      to: Some(Placed {
                        pos: self.top_key_on(on, keys)?,
                        block: layer,
                      }),
                    });
                    (lid, None)
                  }
                },
              };
              let mut moved = s.clone();
              moved
                .points
                .translate(origin.x - page_origin.x, origin.y - page_origin.y);
              moved.canonicalize();
              layers.insert(page_ref, (layer, Some(moved.id)));
              changes.push(Change::Stroke {
                block: layer,
                id: moved.id,
                from: None,
                to: Some(moved),
                anchor: last,
              });
            }
          }
          BlockContent::Text(_) | BlockContent::Image(_) | BlockContent::File(_) => {
            let Some(rect) = self.rect_on(on, id)? else { continue };
            let Some((page_ref, page_origin)) = target_of(&rect) else {
              continue;
            };
            let Some(cur) = data.blocks.get(&id).map(|b| Placed {
              pos: b.pos.clone(),
              block: b.block.clone(),
            }) else {
              continue;
            };
            let mut to = cur.clone();
            to.block.anchor = Some(Anchor::PdfPage { page: page_ref });
            to.block.position = Point::new(origin.x - page_origin.x, origin.y - page_origin.y);
            changes.push(Change::Block {
              id,
              page: on,
              from: Some(cur),
              to: Some(to),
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
