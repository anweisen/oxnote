//! PDF pages as tiles: which tiles a view needs, the requests a host renders (the canvas does not depend on a PDF
//! library), and the uploaded tiles in an LRU with a byte budget.
//!
//! A page is drawn at a scale bucket: the next power of two of the view's pixels per point, clamped to 1/4x..8x, cut
//! into tiles of [`TILE_PX`]. Every visible page also gets a thumbnail at 1/4x, drawn under the tiles, so a page shows
//! something blurry at once and sharpens as tiles arrive.

use std::collections::{HashMap, HashSet};

use oxnote_core::{AssetId, Rect, Size};

pub const TILE_PX: u32 = 512;
pub const MIN_BUCKET: i32 = -2;
pub const MAX_BUCKET: i32 = 3;
pub const THUMB_BUCKET: i32 = MIN_BUCKET;
/// Texture memory for PDF tiles before the least recently drawn are evicted.
pub const DEFAULT_BUDGET: u64 = 48 * 1024 * 1024;
/// PDF tiles kept when another page is shown: sharp tiles go first, thumbnails stay for a quick return.
pub const PAGE_SWITCH_THUMB_BUDGET: u64 = 16 * 1024 * 1024;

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
  pub fn scale(&self) -> f32 {
    f32::from_bits(self.scale_bits)
  }

  /// A tile of a page's thumbnail ([`THUMB_BUCKET`]).
  pub fn is_thumb(&self) -> bool {
    i32::from(self.bucket) == THUMB_BUCKET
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
      };
      out.push((request, page_rect));
    }
  }
  out
}

pub struct Cached<T> {
  pub value: T,
  pub bytes: u64,
  last_frame: u64,
}

/// Uploaded tiles plus the bookkeeping of what the host was asked for. `T` is the GPU handle (a bind group).
pub struct TileCache<T> {
  tiles: HashMap<PdfTileKey, Cached<T>>,
  bytes: u64,
  pub budget: u64,
  frame: u64,
  /// Handed to the host and not delivered yet, with their estimated bytes.
  pending: HashMap<PdfTileKey, u64>,
  /// The host could not render these; not asked again.
  failed: HashSet<PdfTileKey>,
  requests: Vec<PdfTileRequest>,
  nearby: Vec<PdfTileRequest>,
  /// Asked for ahead of need, after `requests`.
  prefetch: Vec<PdfTileRequest>,
}

/// Upper bound of the texture bytes of a requested tile (the host may round its size up by a pixel).
fn estimated_bytes(r: &PdfTileRequest) -> u64 {
  (u64::from(r.size_px.0) + 1) * (u64::from(r.size_px.1) + 1) * 4
}

impl<T> Default for TileCache<T> {
  fn default() -> Self {
    Self {
      tiles: HashMap::new(),
      bytes: 0,
      budget: DEFAULT_BUDGET,
      frame: 0,
      pending: HashMap::new(),
      failed: HashSet::new(),
      requests: Vec::new(),
      nearby: Vec::new(),
      prefetch: Vec::new(),
    }
  }
}

impl<T> TileCache<T> {
  pub fn begin_frame(&mut self) {
    self.frame += 1;
    self.requests.clear();
    self.nearby.clear();
    self.prefetch.clear();
  }

  /// The tile if it is uploaded (marking it used this frame), else queues a request for it.
  pub fn want(&mut self, request: &PdfTileRequest) -> Option<&T> {
    let frame = self.frame;
    if let Some(t) = self.tiles.get_mut(&request.key) {
      t.last_frame = frame;
      return Some(&self.tiles[&request.key].value);
    }
    let k = request.key;
    if !self.pending.contains_key(&k) && !self.failed.contains(&k) && !self.requests.iter().any(|r| r.key == k) {
      self.requests.push(*request);
    }
    None
  }

  /// A tile not drawn now but soon (near the view): kept if uploaded, else asked for after this frame's other tiles,
  /// only if it fits into what the budget leaves after the uploaded tiles and those asked for.
  pub fn prefetch(&mut self, request: &PdfTileRequest) {
    self.nearby.push(*request);
  }

  // Scene order can put offscreen slots before visible ones. Reserve visible demand first.
  fn finish_prefetch(&mut self) {
    let mut nearby = std::mem::take(&mut self.nearby);
    for request in nearby.drain(..) {
      self.try_prefetch(&request);
    }
    self.nearby = nearby;
  }

  fn try_prefetch(&mut self, request: &PdfTileRequest) {
    let frame = self.frame;
    if let Some(t) = self.tiles.get(&request.key) {
      let kept: u64 = self
        .tiles
        .values()
        .filter(|c| c.last_frame == frame)
        .map(|c| c.bytes)
        .sum();
      if t.last_frame != frame
        && kept + t.bytes <= self.budget
        && let Some(t) = self.tiles.get_mut(&request.key)
      {
        t.last_frame = frame;
      }
      return;
    }
    let k = request.key;
    let queued = || self.requests.iter().chain(&self.prefetch);
    if self.pending.contains_key(&k) || self.failed.contains(&k) || queued().any(|r| r.key == k) {
      return;
    }
    let wanted: u64 = queued().map(estimated_bytes).sum::<u64>() + self.pending.values().sum::<u64>();
    if self.bytes + wanted + estimated_bytes(request) <= self.budget {
      self.prefetch.push(*request);
    }
  }

  /// The host could not render `key`; it is not asked for again.
  pub fn is_failed(&self, key: &PdfTileKey) -> bool {
    self.failed.contains(key)
  }

  pub fn get(&self, key: &PdfTileKey) -> Option<&T> {
    self.tiles.get(key).map(|t| &t.value)
  }

  /// Requests of the last frame, thumbnails first, then those near the view, each PDF's together; they count as
  /// pending until delivered or failed.
  pub fn take_requests(&mut self) -> Vec<PdfTileRequest> {
    self.finish_prefetch();
    let mut out = std::mem::take(&mut self.requests);
    out.sort_by(|a, b| a.scale.total_cmp(&b.scale).then(a.asset.cmp(&b.asset)));
    self.prefetch.sort_by_key(|r| r.asset);
    out.append(&mut self.prefetch);
    self.pending.extend(out.iter().map(|r| (r.key, estimated_bytes(r))));
    out
  }

  pub fn insert(&mut self, key: PdfTileKey, value: T, bytes: u64) {
    self.pending.remove(&key);
    if let Some(old) = self.tiles.insert(
      key,
      Cached {
        value,
        bytes,
        last_frame: self.frame,
      },
    ) {
      self.bytes -= old.bytes;
    }
    self.bytes += bytes;
  }

  /// Requests taken and not answered yet.
  pub fn pending(&self) -> usize {
    self.pending.len()
  }

  /// Ask for `key` again in a later frame.
  pub fn retry(&mut self, key: PdfTileKey) {
    self.pending.remove(&key);
  }

  pub fn fail(&mut self, key: PdfTileKey) {
    self.pending.remove(&key);
    self.failed.insert(key);
  }

  /// Drop least recently drawn tiles until the cache fits its budget; tiles drawn this frame stay.
  pub fn evict(&mut self) {
    self.finish_prefetch();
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
      if let Some(t) = self.tiles.remove(&k) {
        self.bytes -= t.bytes;
      }
    }
  }

  /// Drops tiles until at most `target_bytes` stay, whatever the budget: sharp tiles first, then thumbnails, each
  /// least recently drawn first. Nothing goes while the tiles fit.
  pub fn trim_to_thumbnails(&mut self, target_bytes: u64) {
    if self.bytes <= target_bytes {
      return;
    }
    let mut order: Vec<(bool, u64, PdfTileKey)> = self
      .tiles
      .iter()
      .map(|(k, t)| (k.is_thumb(), t.last_frame, *k))
      .collect();
    order.sort_by_key(|(thumb, frame, _)| (*thumb, *frame));
    for (_, _, k) in order {
      if self.bytes <= target_bytes {
        break;
      }
      if let Some(t) = self.tiles.remove(&k) {
        self.bytes -= t.bytes;
      }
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
    let all = tiles(&slot, 0, Rect::new(-1e4, -1e4, 2e4, 2e4));
    // 595 x 842 px at 1x: 2 x 2 tiles of 512
    assert_eq!(all.len(), 4);
    let area: f32 = all.iter().map(|(_, r)| r.size.width * r.size.height).sum();
    assert!((area - 595.0 * 842.0).abs() < 1.0, "{area}");
    let (req, rect) = all[3];
    assert_eq!((req.key.tx, req.key.ty), (1, 1));
    assert_eq!(req.size_px, (595 - 512, 842 - 512));
    assert_eq!(rect, Rect::new(10.0 + 512.0, 20.0 + 512.0, 83.0, 330.0));
    assert_eq!(req.region, Rect::new(512.0, 512.0, 83.0, 330.0));
    assert_eq!(req.scale, 1.0);
  }

  #[test]
  fn only_visible_tiles_and_scaled_blocks() {
    let slot = a4(0.0, 0.0);
    let v = tiles(&slot, 2, Rect::new(10.0, 10.0, 50.0, 50.0));
    // 4x: pixels 40..240, inside the first tile
    assert_eq!(v.len(), 1);
    // pixels 400..600 cross the tile edge at 512 in both directions
    assert_eq!(tiles(&slot, 2, Rect::new(100.0, 100.0, 50.0, 50.0)).len(), 4);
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

  #[test]
  fn cache_requests_once_and_evicts_least_recent() {
    let slot = a4(0.0, 0.0);
    let reqs: Vec<_> = tiles(&slot, 0, slot.rect).into_iter().map(|(r, _)| r).collect();
    let mut cache = TileCache::<u32> {
      budget: 3 * 100,
      ..Default::default()
    };
    cache.begin_frame();
    for r in &reqs {
      assert!(cache.want(r).is_none());
      assert!(cache.want(r).is_none());
    }
    let taken = cache.take_requests();
    assert_eq!(taken.len(), 4);
    cache.begin_frame();
    for r in &reqs {
      cache.want(r);
    }
    assert!(cache.take_requests().is_empty(), "pending tiles are not asked twice");
    for (i, r) in reqs.iter().enumerate() {
      cache.insert(r.key, i as u32, 100);
    }
    cache.fail(reqs[0].key);
    cache.begin_frame();
    assert_eq!(cache.want(&reqs[3]), Some(&3));
    cache.evict();
    assert_eq!(cache.bytes(), 300);
    assert!(cache.get(&reqs[3].key).is_some(), "drawn this frame, kept");
    cache.begin_frame();
    cache.want(&reqs[0]);
    assert!(cache.take_requests().is_empty(), "failed tiles are not asked again");
  }

  #[test]
  fn default_budget_is_48_mib() {
    assert_eq!(DEFAULT_BUDGET, 48 * 1024 * 1024);
    assert_eq!(TileCache::<u32>::default().budget, DEFAULT_BUDGET);
    assert_eq!(PAGE_SWITCH_THUMB_BUDGET, 16 * 1024 * 1024);
  }

  /// Sharp tiles and thumbnails of a page, each inserted in its own frame (oldest first): sharp tiles of 100 bytes,
  /// thumbnails of 10.
  fn sharp_and_thumbs(cache: &mut TileCache<u32>) -> (Vec<PdfTileKey>, Vec<PdfTileKey>) {
    let slot = a4(0.0, 0.0);
    let sharp: Vec<_> = tiles(&slot, 1, slot.rect).into_iter().map(|(r, _)| r.key).collect();
    let thumbs: Vec<_> = [a4(0.0, 0.0), a4(0.0, 900.0), a4(0.0, 1800.0)]
      .iter()
      .flat_map(|s| tiles(s, THUMB_BUCKET, s.rect))
      .map(|(r, _)| r.key)
      .collect();
    assert!(sharp.len() > 2 && thumbs.len() == 3);
    for (i, k) in thumbs.iter().chain(&sharp).enumerate() {
      cache.begin_frame();
      cache.insert(*k, i as u32, if thumbs.contains(k) { 10 } else { 100 });
    }
    (sharp, thumbs)
  }

  #[test]
  fn trim_to_thumbnails_drops_sharp_before_thumbs() {
    let mut cache = TileCache::<u32>::default();
    let (sharp, thumbs) = sharp_and_thumbs(&mut cache);
    let all = 30 + 100 * sharp.len() as u64;
    assert_eq!(cache.bytes(), all);
    // one sharp tile too many: the oldest goes
    cache.trim_to_thumbnails(all - 100);
    assert_eq!(cache.bytes(), all - 100);
    assert!(cache.get(&sharp[0]).is_none(), "the oldest sharp tile goes first");
    assert!(thumbs.iter().all(|k| cache.get(k).is_some()));
    // every sharp tile goes before any thumbnail
    cache.trim_to_thumbnails(25);
    assert!(sharp.iter().all(|k| cache.get(k).is_none()));
    assert_eq!(cache.bytes(), 20, "then the oldest thumbnail");
    assert!(cache.get(&thumbs[0]).is_none() && cache.get(&thumbs[2]).is_some());
    cache.trim_to_thumbnails(0);
    assert_eq!(cache.bytes(), 0);
  }

  /// The host renders one PDF's tiles together: with several PDFs open it does not reopen a file per tile.
  #[test]
  fn requests_are_grouped_by_pdf() {
    let mut cache = TileCache::<u32>::default();
    let (a, b) = (
      a4(0.0, 0.0),
      PdfSlot {
        asset: AssetId::new(),
        ..a4(0.0, 900.0)
      },
    );
    let (ta, tb) = (tiles(&a, 1, a.rect), tiles(&b, 1, b.rect));
    cache.begin_frame();
    for (ra, rb) in ta.iter().zip(&tb) {
      cache.want(&ra.0);
      cache.want(&rb.0);
    }
    let assets: Vec<_> = cache.take_requests().iter().map(|r| r.asset).collect();
    let switches = assets.windows(2).filter(|w| w[0] != w[1]).count();
    assert_eq!(switches, 1, "{assets:?}");
  }

  /// Prefetch only uses what the budget leaves: a resident tile near the view is not kept when the drawn tiles fill
  /// it, and tiles asked for in earlier frames and not delivered yet count against it.
  #[test]
  fn prefetch_stays_within_the_budget_left() {
    let slot = a4(0.0, 0.0);
    let sharp: Vec<_> = tiles(&slot, 1, slot.rect).into_iter().map(|(r, _)| r).collect();
    let near: Vec<_> = tiles(&a4(0.0, 900.0), THUMB_BUCKET, a4(0.0, 900.0).rect)
      .into_iter()
      .map(|(r, _)| r)
      .collect();
    let est = estimated_bytes(&near[0]);
    let mut cache = TileCache::<u32> {
      budget: 2 * est,
      ..Default::default()
    };
    cache.begin_frame();
    cache.insert(near[0].key, 0, est);
    cache.insert(sharp[0].key, 1, est);
    cache.insert(sharp[1].key, 2, est);
    cache.begin_frame();
    // A thumbnail above the viewport can come first in scene order.
    cache.prefetch(&near[0]);
    cache.want(&sharp[0]);
    cache.want(&sharp[1]);
    cache.evict();
    assert!(cache.get(&near[0].key).is_none(), "the drawn tiles fill the budget");
    assert_eq!(cache.bytes(), 2 * est);

    let mut cache = TileCache::<u32> {
      budget: 2 * est,
      ..Default::default()
    };
    cache.begin_frame();
    cache.prefetch(&near[0]);
    cache.want(&sharp[0]);
    cache.want(&sharp[1]);
    assert_eq!(cache.take_requests().len(), 2);
    cache.begin_frame();
    cache.prefetch(&near[0]);
    assert!(
      cache.take_requests().is_empty(),
      "the tiles still coming fill the budget"
    );
  }

  #[test]
  fn trim_to_thumbnails_is_noop_below_target_even_when_budget_is_zero() {
    let mut cache = TileCache::<u32> {
      budget: 0,
      ..Default::default()
    };
    let (sharp, thumbs) = sharp_and_thumbs(&mut cache);
    let all = cache.bytes();
    cache.trim_to_thumbnails(all);
    assert_eq!(
      cache.bytes(),
      all,
      "within the target nothing goes, whatever the budget"
    );
    assert!(sharp.iter().chain(&thumbs).all(|k| cache.get(k).is_some()));
  }
}
