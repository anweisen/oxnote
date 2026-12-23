//! PDF pages as tiles: which tiles a view needs now and soon, what is drawn while they are missing, and the uploaded
//! tiles under a byte budget. The canvas does not depend on a PDF library: a host renders the requests.
//!
//! A page is drawn at a scale bucket: the next power of two of the view's pixels per point, clamped to 1/4x..8x, cut
//! into tiles of [`TILE_PX`]. Pages near the view are kept whole at [`PAGE_BUCKET`], where text can be read: that is
//! what a page shows when it is scrolled into view before its sharp tiles are there. While a tile is missing, the
//! sharpest tiles at hand are drawn in its place, whatever zoom they were made for.

use std::collections::{HashMap, HashSet};

use oxnote_core::{AssetId, Rect, Size};

use crate::schedule::Motion;

/// Interpreting a page costs as much as filling about 700 px square, for every tile of it, so tiles are not smaller.
pub const TILE_PX: u32 = 1024;
pub const MIN_BUCKET: i32 = -2;
pub const MAX_BUCKET: i32 = 3;
/// Whole pages are kept ready at this scale (1 px per point, 2 MB for A4), larger ones at the scale that fits a tile.
pub const PAGE_BUCKET: i32 = 0;
/// Bounds of [`budget_for`].
pub const MIN_BUDGET: u64 = 48 * 1024 * 1024;
pub const MAX_BUDGET: u64 = 256 * 1024 * 1024;
/// PDF tiles kept when another page is shown: enough for the whole pages and the view just left so flipping back is
/// instant; sharp tiles go first when above it.
pub const PAGE_SWITCH_BUDGET: u64 = 24 * 1024 * 1024;
/// Whole pages kept outside the view once it rests.
const REST_PAGES_BUDGET: u64 = 16 * 1024 * 1024;

/// Workers start no tile while this much waits for its upload: what two frames upload. More would only take memory, and
/// more again where the window draws no frames.
pub const MAX_WAITING_BYTES: u64 = 16 * 1024 * 1024;

/// Whole pages are loaded this far ahead of the view, within one part in `PAGES_SHARE` of the budget. That part is
/// theirs: a view that needs more sharp tiles than the budget has still gets its next pages.
const PAGES_SECS: f32 = 4.0;
const PAGES_VIEWPORTS: f32 = 40.0;
const PAGES_SHARE: u64 = 3;
/// A page that may come into view this soon goes before the sharp tiles of the view.
const URGENT_SECS: f32 = 0.5;
/// Sharp tiles are loaded this far ahead.
const SHARP_SECS: f32 = 0.75;
const SHARP_VIEWPORTS: f32 = 2.0;

/// [`PdfTileRequest::urgency`] of tiles loaded ahead with time to spare.
pub const NEAR: u8 = 3;

/// Texture memory for the PDF tiles of a view of `size_px`, before the least recently drawn are evicted. Tiles have up
/// to four times the view's pixels (their scale is a power of two), so this is the view, as much again ahead of it and
/// [`PAGES_SHARE`] for whole pages.
pub fn budget_for(size_px: (u32, u32)) -> u64 {
  let view = u64::from(size_px.0) * u64::from(size_px.1) * 4;
  (12 * view).clamp(MIN_BUDGET, MAX_BUDGET)
}

/// Identifies one rendered tile: page `index` of PDF `asset` at `scale` (pixels per PDF point), tile column `tx` and
/// row `ty`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PdfTileKey {
  pub asset: AssetId,
  pub index: u32,
  scale_bits: u32,
  bucket: i8,
  pub tx: u32,
  pub ty: u32,
}

impl PdfTileKey {
  /// For tests of hosts: the key of page `index` as one tile at 1 px/pt.
  #[doc(hidden)]
  pub fn page(asset: AssetId, index: u32) -> Self {
    Self {
      asset,
      index,
      scale_bits: 1.0f32.to_bits(),
      bucket: PAGE_BUCKET as i8,
      tx: 0,
      ty: 0,
    }
  }

  pub fn scale(&self) -> f32 {
    f32::from_bits(self.scale_bits)
  }

  /// A tile of a page kept whole ([`PAGE_BUCKET`] or below).
  pub fn is_page(&self) -> bool {
    i32::from(self.bucket) <= PAGE_BUCKET
  }

  /// The page rect the tile covers in `slot`, as [`tiles`] gives it.
  fn rect_in(&self, slot: &PdfSlot) -> Rect {
    let (k, made_for) = (self.px_per_pt(slot), 2f32.powi(self.bucket.into()));
    let k = if (k / made_for - 1.0).abs() < 1e-4 { made_for } else { k };
    let span = |i: u32, extent: f32| {
      let start = (i * TILE_PX) as f32;
      let end = (start + TILE_PX as f32).min((extent * k).ceil());
      (start / k, (end - start).max(0.0) / k)
    };
    let r = slot.rect;
    let ((x, w), (y, h)) = (span(self.tx, r.size.width), span(self.ty, r.size.height));
    Rect::new(r.origin.x + x, r.origin.y + y, w, h)
  }

  /// Pixels per page point where `slot` shows the tile.
  fn px_per_pt(&self, slot: &PdfSlot) -> f32 {
    self.scale() * slot.pdf_size.width / slot.rect.size.width
  }
}

/// A tile the host should render: page `index` of `asset`, the PDF-point `region` at `scale` pixels per point,
/// giving about `size_px`. Hand the result to [`crate::Canvas::set_pdf_tile`] with the same key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PdfTileRequest {
  pub key: PdfTileKey,
  pub asset: AssetId,
  pub index: u32,
  pub scale: f32,
  pub region: Rect,
  pub size_px: (u32, u32),
  /// 0 nothing is drawn there yet, 1 a page about to come into view, 2 the view is not sharp there, 3 near it.
  pub urgency: u8,
}

/// A PDF page block as laid out: where it is on the oxnote page and which PDF page it shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PdfSlot {
  pub rect: Rect,
  pub asset: AssetId,
  pub index: u32,
  /// The PDF page's own size in points; the block may show it scaled.
  pub pdf_size: Size,
  /// Instances of `Scene::highlighter` from blocks below the page, which it hides.
  pub highlighter_below: u32,
}

pub fn bucket_for(px_per_pt: f32) -> i32 {
  if !(px_per_pt.is_finite() && px_per_pt > 0.0) {
    return 0;
  }
  (px_per_pt.log2().ceil() as i32).clamp(MIN_BUCKET, MAX_BUCKET)
}

/// Tiles of `slot` at `bucket` that intersect `visible` (page points), with the page rect each covers.
pub fn tiles(slot: &PdfSlot, bucket: i32, visible: Rect) -> Vec<(PdfTileRequest, Rect)> {
  let r = slot.rect;
  if r.size.width <= 0.0 || r.size.height <= 0.0 || slot.pdf_size.width <= 0.0 || slot.pdf_size.height <= 0.0 {
    return Vec::new();
  }
  let k = 2f32.powi(bucket);
  let (w, h) = ((r.size.width * k).ceil() as u32, (r.size.height * k).ceil() as u32);
  if w == 0 || h == 0 {
    return Vec::new();
  }
  // pixels per PDF point along each axis; RenderRequest takes one scale, so the x factor wins for odd aspect ratios
  let scale = k * r.size.width / slot.pdf_size.width;
  let to_pt = |px: u32| px as f32 / k;
  let span = |lo: f32, hi: f32, origin: f32, total: u32| {
    let first = (((lo - origin) * k).floor().max(0.0) as u32 / TILE_PX).min(total.saturating_sub(1) / TILE_PX);
    let last = (((hi - origin) * k).ceil().max(0.0) as u32)
      .min(total)
      .saturating_sub(1)
      / TILE_PX;
    first..=last
  };
  if visible.right() < r.origin.x || visible.origin.x > r.right() || visible.bottom() < r.origin.y {
    return Vec::new();
  }
  if visible.origin.y > r.bottom() {
    return Vec::new();
  }
  let mut out = Vec::new();
  for ty in span(visible.origin.y, visible.bottom(), r.origin.y, h) {
    for tx in span(visible.origin.x, visible.right(), r.origin.x, w) {
      let (x0, y0) = (tx * TILE_PX, ty * TILE_PX);
      let (x1, y1) = ((x0 + TILE_PX).min(w), (y0 + TILE_PX).min(h));
      let page_rect = Rect::new(
        r.origin.x + to_pt(x0),
        r.origin.y + to_pt(y0),
        to_pt(x1 - x0),
        to_pt(y1 - y0),
      );
      let region = Rect::new(
        x0 as f32 / scale,
        y0 as f32 / scale,
        (x1 - x0) as f32 / scale,
        (y1 - y0) as f32 / scale,
      );
      let key = PdfTileKey {
        asset: slot.asset,
        index: slot.index,
        scale_bits: scale.to_bits(),
        bucket: bucket as i8,
        tx,
        ty,
      };
      let request = PdfTileRequest {
        key,
        asset: slot.asset,
        index: slot.index,
        scale,
        region,
        size_px: (x1 - x0, y1 - y0),
        urgency: NEAR,
      };
      out.push((request, page_rect));
    }
  }
  out
}

/// The scale a page is kept whole at: [`PAGE_BUCKET`], less if it does not fit one tile there.
fn page_bucket(slot: &PdfSlot) -> i32 {
  let side = slot.rect.size.width.max(slot.rect.size.height);
  (MIN_BUCKET..PAGE_BUCKET).rev().fold(PAGE_BUCKET, |b, lower| {
    if side * 2f32.powi(b) > TILE_PX as f32 { lower } else { b }
  })
}

fn overlap(a: Rect, b: Rect) -> Rect {
  let (x, y) = (a.origin.x.max(b.origin.x), a.origin.y.max(b.origin.y));
  Rect::new(
    x,
    y,
    (a.right().min(b.right()) - x).max(0.0),
    (a.bottom().min(b.bottom()) - y).max(0.0),
  )
}

/// Orders scales by how well they stand in for `want`, best first: the nearest sharper one, then the best coarser one.
fn stands_in(a: f32, b: f32, want: f32) -> std::cmp::Ordering {
  let rank = |k: f32| if k >= want * 0.999 { (0, k) } else { (1, -k) };
  let (a, b) = (rank(a), rank(b));
  a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
}

fn area(r: Rect) -> f32 {
  r.size.width * r.size.height
}

struct Cached<T> {
  value: T,
  bytes: u64,
  last_frame: u64,
}

/// A tile the host rendered, waiting for its upload.
pub struct Arrived {
  pub key: PdfTileKey,
  pub size: (u32, u32),
  pub rgba: Vec<u8>,
}

/// What a frame draws of the PDF pages.
#[derive(Debug, Default, PartialEq)]
pub struct PdfFrame {
  /// Per slot the tiles to draw, bottom first, each with the page rect it covers.
  pub draws: Vec<Vec<(Rect, PdfTileKey)>>,
}

/// Uploaded tiles, those waiting for their upload, and what the last frame asks the host for. `T` is the GPU handle (a
/// bind group).
pub struct TileCache<T> {
  tiles: HashMap<PdfTileKey, Cached<T>>,
  /// The uploaded tiles of each PDF page.
  pages: HashMap<(AssetId, u32), Vec<PdfTileKey>>,
  bytes: u64,
  pub budget: u64,
  frame: u64,
  /// Bytes of the tiles this frame keeps.
  kept: u64,
  arrived: Vec<Arrived>,
  /// The host could not render these; not asked again.
  failed: HashSet<PdfTileKey>,
  requests: Vec<PdfTileRequest>,
}

/// Upper bound of the texture bytes of a requested tile (the host may round its size up by a pixel).
fn estimated_bytes(r: &PdfTileRequest) -> u64 {
  (u64::from(r.size_px.0) + 1) * (u64::from(r.size_px.1) + 1) * 4
}

impl<T> Default for TileCache<T> {
  fn default() -> Self {
    Self {
      tiles: HashMap::new(),
      pages: HashMap::new(),
      bytes: 0,
      budget: MIN_BUDGET,
      frame: 0,
      kept: 0,
      arrived: Vec::new(),
      failed: HashSet::new(),
      requests: Vec::new(),
    }
  }
}

/// A tile not in view that may be soon.
struct Near {
  request: PdfTileRequest,
  eta: f32,
  page: bool,
}

impl<T> TileCache<T> {
  /// Plans a frame of `slots` at `px_per_pt`: what to draw with the tiles at hand, which tiles to keep, and what to ask
  /// the host for ([`TileCache::take_requests`]).
  ///
  /// Everything in view is asked for and kept whatever the budget. What is near follows, soonest first, as far as the
  /// budget goes, so nothing asked for now is evicted by the next frame.
  pub fn frame(&mut self, slots: &[PdfSlot], px_per_pt: f32, motion: &Motion) -> PdfFrame {
    self.frame += 1;
    self.kept = 0;
    let visible = motion.visible;
    let bucket = bucket_for(px_per_pt);
    let pages_reach = motion.reach(PAGES_SECS, PAGES_VIEWPORTS);
    let sharp_reach = motion.reach(SHARP_SECS, SHARP_VIEWPORTS);
    let mut out = PdfFrame::default();
    let mut wanted: Vec<(PdfTileRequest, f32)> = Vec::new();
    let mut near: Vec<Near> = Vec::new();
    for slot in slots {
      // a long PDF is mostly out of reach, and this runs every frame
      let r = slot.rect;
      if r.right() < pages_reach.origin.x
        || r.origin.x > pages_reach.right()
        || r.bottom() < pages_reach.origin.y
        || r.origin.y > pages_reach.bottom()
      {
        out.draws.push(Vec::new());
        continue;
      }
      let mut list = Vec::new();
      let mut under: Vec<(PdfTileKey, Rect, f32)> = Vec::new();
      let page = page_bucket(slot).min(bucket);
      let mut bare = false;
      for (request, rect) in tiles(slot, bucket, visible) {
        if self.keep(&request.key) {
          list.push((rect, request.key));
          continue;
        }
        let covered = self.cover(slot, overlap(rect, visible), 2f32.powi(bucket), &mut under);
        bare |= !covered;
        if !self.failed.contains(&request.key) {
          let urgency = if page == bucket && !covered { 0 } else { 2 };
          wanted.push((PdfTileRequest { urgency, ..request }, motion.distance(rect)));
        }
      }
      if page < bucket {
        for (request, rect) in tiles(slot, page, pages_reach) {
          let in_view = overlap(rect, visible);
          if bare && area(in_view) > 0.0 {
            if !self.keep(&request.key) && !self.failed.contains(&request.key) {
              wanted.push((PdfTileRequest { urgency: 0, ..request }, motion.distance(rect)));
            }
          } else if in_view != rect {
            // what shows of it is covered: it does not go before places in view that are not sharp
            let covered = area(in_view) > 0.0;
            let eta = if covered { URGENT_SECS } else { motion.eta(rect) };
            near.push(Near {
              request,
              eta,
              page: true,
            });
          }
        }
      }
      let reach = if page < bucket { sharp_reach } else { pages_reach };
      for (request, rect) in tiles(slot, bucket, reach) {
        let eta = motion.eta(rect);
        if eta > 0.0 {
          let page = page == bucket;
          near.push(Near { request, eta, page });
        }
      }
      // painted from the least to the most wanted; one tile may stand in at several places
      under.sort_by(|(a, _, x), (b, _, y)| {
        let id = |k: &PdfTileKey| (k.scale_bits, k.bucket, k.ty, k.tx);
        stands_in(*y, *x, 2f32.powi(bucket)).then(id(a).cmp(&id(b)))
      });
      under.dedup_by_key(|(key, _, _)| *key);
      for (key, _, _) in &under {
        self.keep(key);
      }
      let mut draws: Vec<_> = under.into_iter().map(|(key, rect, _)| (rect, key)).collect();
      draws.append(&mut list);
      out.draws.push(draws);
    }

    let for_pages = self.budget / PAGES_SHARE;
    let mut used = self.kept + wanted.iter().map(|(r, _)| estimated_bytes(r)).sum::<u64>();
    let mut pages = 0;
    let urgent = |n: &Near| n.page && n.eta < URGENT_SECS;
    let due = |n: &Near| if n.page { n.eta } else { 2.0 * n.eta };
    near.sort_by(|a, b| urgent(b).cmp(&urgent(a)).then(due(a).total_cmp(&due(b))));
    for n in near {
      let key = n.request.key;
      if self.failed.contains(&key) || self.tiles.get(&key).is_some_and(|t| t.last_frame == self.frame) {
        continue;
      }
      let bytes = self
        .tiles
        .get(&key)
        .map_or_else(|| estimated_bytes(&n.request), |t| t.bytes);
      let (part, limit) = match n.page {
        true => (&mut pages, for_pages),
        false => (&mut used, self.budget - for_pages),
      };
      if *part + bytes > limit {
        continue;
      }
      *part += bytes;
      if !self.keep(&key) {
        let urgency = if urgent(&n) { 1 } else { NEAR };
        wanted.push((PdfTileRequest { urgency, ..n.request }, due(&n)));
      }
    }
    wanted.sort_by(|(a, x), (b, y)| a.urgency.cmp(&b.urgency).then(x.total_cmp(y)));
    let mut asked: HashSet<PdfTileKey> = self.arrived.iter().map(|a| a.key).collect();
    self.requests = wanted
      .into_iter()
      .map(|(r, _)| r)
      .filter(|r| asked.insert(r.key))
      .collect();
    out
  }

  /// Keeps the tile through this frame's eviction if it is uploaded; returns whether it is.
  fn keep(&mut self, key: &PdfTileKey) -> bool {
    let Some(t) = self.tiles.get_mut(key) else {
      return false;
    };
    if t.last_frame != self.frame {
      t.last_frame = self.frame;
      self.kept += t.bytes;
    }
    true
  }

  /// Adds to `under` the uploaded tiles to draw for `cell`, which lacks its own: those of the nearest sharper scale,
  /// where that leaves gaps the next ones, then coarser ones. Returns whether one scale covers the cell.
  fn cover(&self, slot: &PdfSlot, cell: Rect, want: f32, under: &mut Vec<(PdfTileKey, Rect, f32)>) -> bool {
    let total = area(cell);
    if total <= 0.0 {
      return true;
    }
    let mut at_hand: Vec<(PdfTileKey, Rect, f32, f32)> = self
      .pages
      .get(&(slot.asset, slot.index))
      .into_iter()
      .flatten()
      .filter_map(|key| {
        let rect = key.rect_in(slot);
        let part = area(overlap(rect, cell));
        (part > 0.0).then(|| (*key, rect, key.px_per_pt(slot), part))
      })
      .collect();
    at_hand.sort_by(|a, b| stands_in(a.2, b.2, want).then(a.0.scale_bits.cmp(&b.0.scale_bits)));
    for scale in at_hand.chunk_by(|a, b| a.0.scale_bits == b.0.scale_bits) {
      under.extend(scale.iter().map(|(key, rect, k, _)| (*key, *rect, *k)));
      if scale.iter().map(|t| t.3).sum::<f32>() >= total * 0.99 {
        return true;
      }
    }
    false
  }

  /// The host could not render `key`; it is not asked for again.
  pub fn fail(&mut self, key: PdfTileKey) {
    self.failed.insert(key);
  }

  pub fn get(&self, key: &PdfTileKey) -> Option<&T> {
    self.tiles.get(key).map(|t| &t.value)
  }

  /// What the last frame lacks, most urgent first. A tile is listed by every frame until it is here or failed: the
  /// host's queue ([`crate::schedule::WorkQueue`]) leaves out what it is working on.
  pub fn take_requests(&mut self) -> Vec<PdfTileRequest> {
    std::mem::take(&mut self.requests)
  }

  /// How many tiles the last frame lacks, as long as the host has not taken the list.
  pub fn requested(&self) -> usize {
    self.requests.len()
  }

  /// A rendered tile, uploaded by one of the next frames.
  pub fn arrive(&mut self, tile: Arrived) {
    self.requests.retain(|r| r.key != tile.key);
    self.arrived.push(tile);
  }

  /// Tiles that wait for their upload, with their pixels in memory.
  pub fn uploads_waiting(&self) -> usize {
    self.arrived.len()
  }

  pub fn upload_bytes_waiting(&self) -> u64 {
    self.arrived.iter().map(|t| t.rgba.len() as u64).sum()
  }

  /// Takes the tiles to upload in this frame, at most `budget` bytes but at least one, those in view first. Tiles no
  /// longer near the view, or of a zoom that has passed and not in view, are dropped.
  pub fn take_uploads(&mut self, slots: &[PdfSlot], px_per_pt: f32, motion: &Motion, budget: u64) -> Vec<Arrived> {
    if self.arrived.is_empty() {
      return Vec::new();
    }
    let bucket = bucket_for(px_per_pt);
    let mut shown_in: HashMap<(AssetId, u32), Vec<&PdfSlot>> = self
      .arrived
      .iter()
      .map(|a| ((a.key.asset, a.key.index), Vec::new()))
      .collect();
    for s in slots {
      if let Some(places) = shown_in.get_mut(&(s.asset, s.index)) {
        places.push(s);
      }
    }
    let mut ranked: Vec<(f32, Arrived)> = std::mem::take(&mut self.arrived)
      .into_iter()
      .filter_map(|tile| {
        let key = tile.key;
        let eta = shown_in[&(key.asset, key.index)]
          .iter()
          .map(|s| motion.eta(key.rect_in(s)))
          .min_by(f32::total_cmp)?;
        let current = key.is_page() || i32::from(key.bucket) == bucket;
        (eta <= if current { 2.0 * PAGES_SECS } else { 0.0 }).then_some((eta, tile))
      })
      .collect();
    ranked.sort_by(|(x, a), (y, b)| x.total_cmp(y).then(a.key.bucket.cmp(&b.key.bucket)));
    let mut sent = 0;
    let n = ranked
      .iter()
      .take_while(|(_, t)| {
        let first = sent == 0;
        sent += t.rgba.len() as u64;
        first || sent <= budget
      })
      .count();
    self.arrived = ranked.split_off(n).into_iter().map(|(_, t)| t).collect();
    ranked.into_iter().map(|(_, t)| t).collect()
  }

  pub fn insert(&mut self, key: PdfTileKey, value: T, bytes: u64) {
    self.remove(&key);
    let last_frame = self.frame;
    self.tiles.insert(
      key,
      Cached {
        value,
        bytes,
        last_frame,
      },
    );
    self.pages.entry((key.asset, key.index)).or_default().push(key);
    self.bytes += bytes;
  }

  fn remove(&mut self, key: &PdfTileKey) {
    let Some(t) = self.tiles.remove(key) else { return };
    self.bytes -= t.bytes;
    let page = (key.asset, key.index);
    if let Some(keys) = self.pages.get_mut(&page) {
      keys.retain(|k| k != key);
      if keys.is_empty() {
        self.pages.remove(&page);
      }
    }
  }

  /// Drop least recently drawn tiles until the cache fits its budget; tiles this frame keeps stay.
  pub fn evict(&mut self) {
    if self.bytes <= self.budget {
      return;
    }
    let mut old: Vec<(u64, PdfTileKey)> = self
      .tiles
      .iter()
      .filter(|(_, t)| t.last_frame < self.frame)
      .map(|(k, t)| (t.last_frame, *k))
      .collect();
    old.sort_by_key(|(f, _)| *f);
    for (_, k) in old {
      if self.bytes <= self.budget {
        break;
      }
      self.remove(&k);
    }
  }

  /// The view rests: keeps what is in view and near it, and whole pages within [`REST_PAGES_BUDGET`].
  pub fn rest(&mut self, slots: &[PdfSlot], px_per_pt: f32, visible: Rect) {
    self.frame(slots, px_per_pt, &Motion::new(visible, oxnote_core::Point::ZERO));
    self.requests.clear();
    let mut other: Vec<(bool, u64, PdfTileKey)> = self
      .tiles
      .iter()
      .filter(|(_, t)| t.last_frame < self.frame)
      .map(|(k, t)| (k.is_page(), t.last_frame, *k))
      .collect();
    other.sort_by_key(|(page, frame, _)| (*page, *frame));
    let mut bytes: u64 = other.iter().map(|(_, _, k)| self.tiles[k].bytes).sum();
    for (page, _, k) in other {
      if page && bytes <= REST_PAGES_BUDGET {
        break;
      }
      bytes -= self.tiles[&k].bytes;
      self.remove(&k);
    }
  }

  /// Another notebook is opened: nothing of this one stays.
  pub fn clear(&mut self) {
    *self = Self {
      budget: self.budget,
      ..Self::default()
    };
  }

  /// Drops tiles until at most `target_bytes` stay, whatever the budget: sharp tiles first, then whole pages, each
  /// least recently drawn first, and any tiles waiting for their upload. Nothing goes while the tiles fit.
  pub fn trim_to_pages(&mut self, target_bytes: u64) {
    self.arrived.clear();
    if self.bytes <= target_bytes {
      return;
    }
    let mut order: Vec<(bool, u64, PdfTileKey)> = self
      .tiles
      .iter()
      .map(|(k, t)| (k.is_page(), t.last_frame, *k))
      .collect();
    order.sort_by_key(|(page, frame, _)| (*page, *frame));
    for (_, _, k) in order {
      if self.bytes <= target_bytes {
        break;
      }
      self.remove(&k);
    }
  }

  pub fn bytes(&self) -> u64 {
    self.bytes
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn a4(x: f32, y: f32) -> PdfSlot {
    PdfSlot {
      rect: Rect::new(x, y, 595.0, 842.0),
      asset: AssetId::new(),
      index: 3,
      pdf_size: Size::new(595.0, 842.0),
      highlighter_below: 0,
    }
  }

  #[test]
  fn buckets() {
    assert_eq!(bucket_for(1.0), 0);
    assert_eq!(bucket_for(1.25), 1);
    assert_eq!(bucket_for(2.0), 1);
    assert_eq!(bucket_for(0.3), -1);
    assert_eq!(bucket_for(0.01), MIN_BUCKET);
    assert_eq!(bucket_for(100.0), MAX_BUCKET);
    assert_eq!(bucket_for(f32::NAN), 0);
  }

  #[test]
  fn whole_page_tiles_cover_it_exactly() {
    let slot = a4(10.0, 20.0);
    let all = tiles(&slot, 1, Rect::new(-1e4, -1e4, 2e4, 2e4));
    // 1190 x 1684 px at 2x: 2 x 2 tiles of 1024
    assert_eq!(all.len(), 4);
    let area: f32 = all.iter().map(|(_, r)| r.size.width * r.size.height).sum();
    assert!((area - 595.0 * 842.0).abs() < 1.0, "{area}");
    let (req, rect) = all[3];
    assert_eq!((req.key.tx, req.key.ty), (1, 1));
    assert_eq!(req.size_px, (1190 - 1024, 1684 - 1024));
    assert_eq!(rect, Rect::new(10.0 + 512.0, 20.0 + 512.0, 83.0, 330.0));
    assert_eq!(req.region, Rect::new(512.0, 512.0, 83.0, 330.0));
    assert_eq!(req.scale, 2.0);
  }

  #[test]
  fn only_visible_tiles_and_scaled_blocks() {
    let slot = a4(0.0, 0.0);
    let v = tiles(&slot, 2, Rect::new(10.0, 10.0, 50.0, 50.0));
    // 4x: pixels 40..240, inside the first tile
    assert_eq!(v.len(), 1);
    // pixels 800..1200 cross the tile edge at 1024 in both directions
    assert_eq!(tiles(&slot, 2, Rect::new(200.0, 200.0, 100.0, 100.0)).len(), 4);
    assert_eq!((v[0].0.key.tx, v[0].0.key.ty), (0, 0));
    assert!(tiles(&slot, 0, Rect::new(700.0, 0.0, 10.0, 10.0)).is_empty());
    assert!(tiles(&slot, 0, Rect::new(0.0, 900.0, 10.0, 10.0)).is_empty());
    // a block showing the page at half size renders the PDF at half the scale
    let half = PdfSlot {
      rect: Rect::new(0.0, 0.0, 297.5, 421.0),
      ..slot
    };
    let t = tiles(&half, 0, half.rect);
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].0.scale, 0.5);
    assert_eq!(t[0].0.region.size.width, 298.0 / 0.5);
  }

  fn still(visible: Rect) -> Motion {
    Motion::new(visible, oxnote_core::Point::ZERO)
  }

  /// Uploads everything the last frame asked for.
  fn fulfill(cache: &mut TileCache<()>) -> usize {
    let requests = cache.take_requests();
    for r in &requests {
      cache.insert(r.key, (), estimated_bytes(r));
    }
    requests.len()
  }

  #[test]
  fn defaults_are_reviewed() {
    assert_eq!((MIN_BUDGET, MAX_BUDGET), (48 * 1024 * 1024, 256 * 1024 * 1024));
    assert_eq!(PAGE_SWITCH_BUDGET, 24 * 1024 * 1024);
    assert_eq!(budget_for((1280, 720)), MIN_BUDGET);
    assert_eq!(budget_for((1920, 1080)), 12 * 1920 * 1080 * 4);
    assert_eq!(budget_for((5120, 2880)), MAX_BUDGET);
  }

  /// Where a tile is drawn does not depend on whether it stands in or is the one wanted, also on a page of 595.28 pt;
  /// a page made narrower since gives no negative sizes.
  #[test]
  fn a_tile_covers_the_same_place_in_every_role() {
    let slot = PdfSlot {
      rect: Rect::new(7.0, 9.0, 595.28, 841.89),
      pdf_size: Size::new(595.28, 841.89),
      ..a4(0.0, 0.0)
    };
    for bucket in MIN_BUCKET..=MAX_BUCKET {
      for (r, rect) in tiles(&slot, bucket, slot.rect) {
        let got = r.key.rect_in(&slot);
        let off = |a: f32, b: f32| (a - b).abs() > 1e-3;
        assert!(
          !off(got.origin.x, rect.origin.x)
            && !off(got.origin.y, rect.origin.y)
            && !off(got.right(), rect.right())
            && !off(got.bottom(), rect.bottom()),
          "{got:?} {rect:?}"
        );
      }
    }
    let mut lower = slot;
    lower.rect.size.height = 100.0;
    let last = tiles(&slot, 3, slot.rect).pop().unwrap().0.key.rect_in(&lower);
    assert!(last.size.width >= 0.0 && last.size.height == 0.0, "{last:?}");
  }

  /// Resting frees what was loaded ahead of the scroll, not what is seen, near or a page to come back to.
  #[test]
  fn a_resting_view_keeps_what_is_near() {
    let slots: Vec<_> = (0..60).map(|i| a4(0.0, 850.0 * i as f32)).collect();
    let visible = |i: usize| Rect::new(0.0, 850.0 * i as f32, 595.0, 500.0);
    let mut cache = TileCache::<()> {
      budget: 128 * 1024 * 1024,
      ..Default::default()
    };
    for i in 0..30 {
      let motion = Motion::new(visible(i), oxnote_core::Point::new(0.0, 5000.0));
      cache.frame(&slots, 4.0, &motion);
      fulfill(&mut cache);
      cache.evict();
    }
    let before = cache.bytes();
    let drawn = cache.frame(&slots, 4.0, &still(visible(29)));
    let asked = cache.take_requests();
    cache.rest(&slots, 4.0, visible(29));
    let after = cache.bytes();
    assert!(
      before > 100 << 20 && after < 64 << 20,
      "{} -> {} MiB",
      before >> 20,
      after >> 20
    );
    assert_eq!(
      cache.frame(&slots, 4.0, &still(visible(29))),
      drawn,
      "the view stays as it was"
    );
    assert_eq!(cache.take_requests(), asked, "nothing near it was freed");
    cache.clear();
    assert_eq!((cache.bytes(), cache.budget), (0, 128 << 20));
  }

  #[test]
  fn asks_until_a_tile_is_here_or_failed() {
    let slot = a4(0.0, 0.0);
    let mut cache = TileCache::<()>::default();
    let motion = still(slot.rect);
    let first = cache.frame(&[slot], 2.0, &motion);
    assert!(first.draws[0].is_empty());
    let asked = cache.take_requests();
    assert_eq!(asked[0].urgency, 0, "nothing is drawn yet: the whole page first");
    assert!(asked[0].key.is_page() && asked[1..].iter().all(|r| r.urgency == 2 && !r.key.is_page()));
    cache.frame(&[slot], 2.0, &motion);
    assert_eq!(cache.take_requests(), asked, "listed again until they are here");
    cache.fail(asked[1].key);
    cache.arrive(Arrived {
      key: asked[0].key,
      size: (1, 1),
      rgba: vec![0; 4],
    });
    cache.frame(&[slot], 2.0, &motion);
    assert_eq!(
      cache.take_requests(),
      asked[2..],
      "neither the failed one nor the one waiting for its upload"
    );
    assert_eq!(fulfill(&mut cache), 0);
  }

  #[test]
  fn a_page_too_large_for_a_tile_is_kept_smaller() {
    assert_eq!(page_bucket(&a4(0.0, 0.0)), 0);
    let poster = PdfSlot {
      rect: Rect::new(0.0, 0.0, 1684.0, 2384.0),
      ..a4(0.0, 0.0)
    };
    assert_eq!(page_bucket(&poster), -2);
  }

  /// What a missing tile shows instead: the nearest sharper scale, then the best coarser one, under what is there.
  #[test]
  fn the_sharpest_tiles_at_hand_stand_in() {
    let slot = a4(0.0, 0.0);
    let visible = Rect::new(0.0, 0.0, 100.0, 100.0);
    let mut cache = TileCache::<()>::default();
    let put = |cache: &mut TileCache<()>, bucket| {
      let key = tiles(&slot, bucket, visible)[0].0.key;
      cache.insert(key, (), 100);
      key
    };
    let shown = |cache: &mut TileCache<()>, k: f32| {
      let frame = cache.frame(&[slot], k, &still(visible));
      frame.draws[0].iter().map(|(_, key)| *key).collect::<Vec<_>>()
    };
    let (coarse, page) = (put(&mut cache, -1), put(&mut cache, 0));
    assert_eq!(shown(&mut cache, 4.0), [page], "the sharper of two coarse ones");
    let (sharper, sharpest) = (put(&mut cache, 2), put(&mut cache, 3));
    assert_eq!(shown(&mut cache, 2.0), [sharper], "sharp enough, and the nearest");
    assert_eq!(shown(&mut cache, 8.0), [sharpest]);
    let exact = put(&mut cache, 1);
    assert_eq!(shown(&mut cache, 2.0), [exact]);
    // tiles that stand in are drawn, so they stay whatever the budget
    cache.budget = 0;
    cache.remove(&exact);
    shown(&mut cache, 2.0);
    cache.evict();
    assert!(cache.get(&sharper).is_some() && cache.get(&sharpest).is_none() && cache.get(&coarse).is_none());
  }

  /// One sharper tile covers only a part: the page shows around it.
  #[test]
  fn partly_covered_places_draw_both() {
    let slot = a4(0.0, 0.0);
    let mut cache = TileCache::<()>::default();
    let page = tiles(&slot, 0, slot.rect)[0].0.key;
    let sharper = tiles(&slot, 2, slot.rect)[0].0.key;
    cache.insert(sharper, (), 100);
    cache.insert(page, (), 100);
    let frame = cache.frame(&[slot], 2.0, &still(slot.rect));
    let keys: Vec<_> = frame.draws[0].iter().map(|(_, k)| *k).collect();
    assert_eq!(keys, [page, sharper], "the sharper one on top");
  }

  /// A view whose sharp tiles alone are over the budget still gets the pages next to it.
  #[test]
  fn the_next_pages_have_their_own_part_of_the_budget() {
    let slots = [a4(0.0, 0.0), a4(0.0, 850.0)];
    let mut cache = TileCache::<()> {
      budget: 16 * 1024 * 1024,
      ..Default::default()
    };
    cache.frame(&slots, 4.0, &still(slots[0].rect));
    let asked = cache.take_requests();
    let in_view: u64 = asked.iter().filter(|r| r.urgency < 3).map(estimated_bytes).sum();
    assert!(in_view > cache.budget, "{in_view}");
    let next = tiles(&slots[1], PAGE_BUCKET, slots[1].rect)[0].0.key;
    assert!(asked.iter().any(|r| r.key == next));
  }

  /// The rest of a page whose visible part is sharp waits for what is not sharp in view.
  #[test]
  fn a_covered_page_does_not_go_before_the_view() {
    let slots = [a4(0.0, 0.0), a4(0.0, 850.0)];
    let mut cache = TileCache::<()>::default();
    let visible = Rect::new(0.0, 700.0, 500.0, 300.0);
    for (r, _) in tiles(&slots[0], 2, visible) {
      cache.insert(r.key, (), 100);
    }
    cache.insert(tiles(&slots[1], 0, slots[1].rect)[0].0.key, (), 100);
    cache.frame(&slots, 4.0, &still(visible));
    let asked = cache.take_requests();
    let at = |key: PdfTileKey| asked.iter().position(|r| r.key == key).unwrap();
    let rest = at(tiles(&slots[0], 0, slots[0].rect)[0].0.key);
    for (r, _) in tiles(&slots[1], 2, visible) {
      assert!(at(r.key) < rest);
    }
  }

  /// Zooming in, several missing tiles lie in one coarser tile: it is drawn once.
  #[test]
  fn a_tile_stands_in_once_for_all_places_it_covers() {
    let slot = a4(0.0, 0.0);
    let mut cache = TileCache::<()>::default();
    let coarse = tiles(&slot, 1, slot.rect);
    for (r, _) in &coarse {
      cache.insert(r.key, (), 100);
    }
    let frame = cache.frame(&[slot], 4.0, &still(slot.rect));
    assert_eq!(frame.draws[0].len(), coarse.len());
  }

  #[test]
  fn uploads_are_limited_and_visible_ones_go_first() {
    let slots = [a4(0.0, 0.0), a4(0.0, 850.0), a4(0.0, 1e6)];
    let mut cache = TileCache::<()>::default();
    let page = |s: &PdfSlot| tiles(s, 0, s.rect)[0].0.key;
    for s in slots.iter().rev() {
      cache.arrive(Arrived {
        key: page(s),
        size: (10, 10),
        rgba: vec![0; 400],
      });
    }
    let motion = still(slots[0].rect);
    let mut next = || {
      let up = cache.take_uploads(&slots, 2.0, &motion, 600);
      up.iter().map(|t| t.key).collect::<Vec<_>>()
    };
    assert_eq!(next(), [page(&slots[0])], "two would be over the budget");
    assert_eq!(next(), [page(&slots[1])]);
    assert!(next().is_empty(), "the page far away is dropped");
    assert_eq!(cache.uploads_waiting(), 0);
  }

  /// What is near only uses what the budget leaves, and nothing asked for is evicted by the next frame.
  #[test]
  fn loading_ahead_settles_within_the_budget() {
    let slots: Vec<_> = (0..40).map(|i| a4(0.0, 850.0 * i as f32)).collect();
    let motion = Motion::new(
      Rect::new(0.0, 8500.0, 595.0, 500.0),
      oxnote_core::Point::new(0.0, 3000.0),
    );
    for budget in [0, 20, 60, 96] {
      let mut cache = TileCache::<()> {
        budget: budget * 1024 * 1024,
        ..Default::default()
      };
      let mut asked = Vec::new();
      for _ in 0..6 {
        cache.frame(&slots, 2.0, &motion);
        asked.push(fulfill(&mut cache));
        cache.evict();
      }
      assert!(
        asked[0] > 0 && asked[2..].iter().all(|n| *n == 0),
        "{budget} MiB: {asked:?}"
      );
      let in_view = 16 * 1024 * 1024;
      assert!(
        cache.bytes() <= cache.budget.max(in_view + cache.budget / PAGES_SHARE),
        "{budget} MiB: {}",
        cache.bytes()
      );
    }
  }

  #[test]
  fn trimming_drops_sharp_tiles_before_pages() {
    let slot = a4(0.0, 0.0);
    let mut cache = TileCache::<()> {
      budget: 0,
      ..Default::default()
    };
    let keys = |bucket| {
      tiles(&slot, bucket, slot.rect)
        .into_iter()
        .map(|(r, _)| r.key)
        .collect::<Vec<_>>()
    };
    let (pages, sharp) = ([keys(-1), keys(0)].concat(), keys(1));
    for key in pages.iter().chain(&sharp) {
      cache.frame += 1;
      cache.insert(*key, (), 100);
    }
    let all = cache.bytes();
    cache.trim_to_pages(all);
    assert_eq!(
      cache.bytes(),
      all,
      "within the target nothing goes, whatever the budget"
    );
    cache.trim_to_pages(all - 100);
    assert!(cache.get(&sharp[0]).is_none(), "the oldest sharp tile goes first");
    cache.trim_to_pages(200);
    assert!(sharp.iter().all(|k| cache.get(k).is_none()) && pages.iter().all(|k| cache.get(k).is_some()));
    cache.trim_to_pages(0);
    assert_eq!(cache.bytes(), 0);
    assert!(cache.pages.is_empty());
  }
}
