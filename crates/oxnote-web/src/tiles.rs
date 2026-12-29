//! PDF tiles and text lines for the web viewer, plain Rust so it is tested natively: [`TileRenderer`] renders tiles of
//! PDFs opened by asset id (the inline path and the worker share it), [`TicketBook`] tracks tiles handed to the worker.

use std::collections::{HashMap, HashSet};

use oxnote_canvas::{PdfTileKey, PdfTileRequest};
use oxnote_core::Rect;
use oxnote_pdf::{Bitmap, OpenFiles, PageLines, PdfFile, RenderRequest};
pub use oxnote_pdf::{DEFAULT_PDF_FILE_BUDGET, MAX_OPEN_PDFS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileError {
  /// No PDF was opened under this asset id.
  NotOpen,
  /// The PDF is not readable or the page did not render.
  Failed,
}

impl TileError {
  pub fn as_str(self) -> &'static str {
    match self {
      TileError::NotOpen => "not open",
      TileError::Failed => "failed",
    }
  }
}

/// PDFs opened by asset id: the ones used last stay open under a budget of source bytes ([`DEFAULT_PDF_FILE_BUDGET`],
/// at most [`MAX_OPEN_PDFS`]); a closed one renders as [`TileError::NotOpen`] until it is opened again.
#[derive(Default)]
pub struct TileRenderer {
  files: OpenFiles<String, Box<dyn PdfFile>>,
  /// Not PDFs the renderer reads.
  failed: HashSet<String>,
}

impl TileRenderer {
  /// Keeps at most `bytes` of source PDFs and `max_files` PDFs open (always the one used last).
  pub fn with_budget(bytes: u64, max_files: usize) -> Self {
    Self {
      files: OpenFiles::new(bytes, max_files),
      failed: HashSet::new(),
    }
  }

  /// Opens `bytes` as the PDF of `asset`; false if they are not readable, which is remembered.
  pub fn open(&mut self, asset: &str, bytes: Vec<u8>) -> bool {
    let len = bytes.len() as u64;
    match oxnote_pdf::open(bytes) {
      Ok(file) => {
        self.failed.remove(asset);
        self.files.insert(asset.to_string(), file, len);
        true
      }
      Err(_) => {
        self.failed.insert(asset.to_string());
        false
      }
    }
  }

  /// Whether `asset` is open or known to be unreadable.
  pub fn has(&self, asset: &str) -> bool {
    self.failed.contains(asset) || self.files.contains(&asset.to_string())
  }

  /// Page `index` of `asset`, the PDF-point `region` at `scale` pixels per point, on white.
  pub fn render(&mut self, asset: &str, index: u32, scale: f32, region: Rect) -> Result<Bitmap, TileError> {
    if self.failed.contains(asset) {
      return Err(TileError::Failed);
    }
    let file = self.files.get(&asset.to_string()).ok_or(TileError::NotOpen)?;
    let request = RenderRequest {
      scale,
      region: Some(region),
      background: [255, 255, 255, 255],
    };
    file.render(index, &request).map_err(|_| TileError::Failed)
  }

  /// The text lines of page `index` of `asset`; none if the page cannot be read.
  pub fn lines(&mut self, asset: &str, index: u32) -> Result<PageLines, TileError> {
    if self.failed.contains(asset) {
      return Err(TileError::Failed);
    }
    let file = self.files.get(&asset.to_string()).ok_or(TileError::NotOpen)?;
    file.lines(index).map_err(|_| TileError::Failed)
  }
}

/// Tiles the worker has not answered yet.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rendering {
  pub tiles: usize,
  pub bytes: u64,
  /// [`PdfTileRequest::cost_ms`].
  pub ms: f32,
}

impl Rendering {
  fn add(&mut self, r: &PdfTileRequest) {
    self.tiles += 1;
    self.bytes += r.bytes();
    self.ms += r.cost_ms();
  }
}

/// Tiles with the worker: the one it renders and the next, and of small ones about a frame's work, so it never waits for
/// a frame of the page.
const WITH_WORKER: usize = 2;
const WITH_WORKER_MS: f32 = 16.0;
/// Another tile starts while this much is on its way in all: three tiles, so it may be four. A finished one is in wasm
/// memory until it is uploaded and the GPU is done with it (WebGL keeps a copy), and wasm memory never shrinks.
const ON_THEIR_WAY_BYTES: u64 = 13 * 1024 * 1024;

/// Whether another tile may start while `rendering` are being rendered and `held_bytes` of finished ones are in memory.
/// The rest stays a request, which a later frame can still replace.
pub fn may_start(rendering: Rendering, held_bytes: u64) -> bool {
  (rendering.tiles < WITH_WORKER || rendering.ms < WITH_WORKER_MS) && rendering.bytes + held_bytes < ON_THEIR_WAY_BYTES
}

/// Whether another frame is needed to poll GPU completion because tile work is paused by `uploading_bytes`.
pub fn tiles_held(uploading_bytes: u64, queued: usize, strip_in_progress: bool) -> bool {
  uploading_bytes > 0 && (queued > 0 || strip_in_progress)
}

/// A tile rendered in strips of rows, for the page's own thread: it answers input between them.
pub struct Strips {
  request: PdfTileRequest,
  /// Pixel rows per strip.
  rows: u32,
  done: u32,
  width: u32,
  rgba: Vec<u8>,
}

impl Strips {
  pub fn new(request: PdfTileRequest, rows: u32) -> Self {
    Self {
      request,
      rows,
      done: 0,
      width: 0,
      rgba: Vec::new(),
    }
  }

  pub fn request(&self) -> &PdfTileRequest {
    &self.request
  }

  fn next_rows(&self) -> u32 {
    self.rows.min(self.request.size_px.1 - self.done)
  }

  /// The part of the PDF page to render next.
  pub fn region(&self) -> Rect {
    let (r, k) = (self.request.region, self.request.scale);
    let (y, height) = (self.done as f32 / k, self.next_rows() as f32 / k);
    Rect::new(r.origin.x, r.origin.y + y, r.size.width, height)
  }

  /// Takes the strip of [`Strips::region`]; the whole tile after the last one.
  pub fn push(&mut self, strip: Bitmap) -> Option<Bitmap> {
    let rows = self.next_rows();
    // the renderer may round its height up by a row
    let len = (strip.width * rows * 4) as usize;
    self.rgba.extend(strip.rgba.iter().take(len));
    self.width = strip.width;
    self.done += rows;
    (self.done >= self.request.size_px.1).then(|| Bitmap {
      width: self.width,
      height: self.done,
      rgba: std::mem::take(&mut self.rgba),
    })
  }
}

/// Tiles handed out for rendering elsewhere, by ticket. Tickets are never reused within one book, so a reply for a
/// ticket issued before `clear` (another notebook opened) is unknown and dropped.
#[derive(Default)]
pub struct TicketBook {
  next: u32,
  open: HashMap<u32, PdfTileRequest>,
}

impl TicketBook {
  /// One whose tickets are not those of this book.
  pub fn other(&self) -> Self {
    Self {
      next: self.next.wrapping_add(u32::MAX / 2),
      open: HashMap::new(),
    }
  }

  pub fn issue(&mut self, request: PdfTileRequest) -> u32 {
    let ticket = self.next;
    self.next = self.next.wrapping_add(1);
    self.open.insert(ticket, request);
    ticket
  }

  /// The tile of `ticket` if it is still open; a ticket is taken once.
  pub fn take(&mut self, ticket: u32) -> Option<PdfTileKey> {
    self.open.remove(&ticket).map(|r| r.key)
  }

  /// Forgets every open ticket; the counter keeps going.
  pub fn clear(&mut self) {
    self.open.clear();
  }

  pub fn rendering(&self) -> Rendering {
    let mut all = Rendering::default();
    self.open.values().for_each(|r| all.add(r));
    all
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn shapes() -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/pdf/shapes.pdf")).unwrap()
  }

  /// A page of an A4 PDF at `px_per_pt`, as the canvas cuts it.
  fn page_tiles(px_per_pt: f32) -> Vec<PdfTileRequest> {
    let rect = Rect::new(0.0, 0.0, 595.0, 842.0);
    let slot = oxnote_canvas::pdf::PdfSlot {
      rect,
      asset: oxnote_core::AssetId::new(),
      index: 0,
      pdf_size: rect.size,
      highlighter_below: 0,
    };
    let bucket = oxnote_canvas::pdf::bucket_for(px_per_pt);
    let tiles = oxnote_canvas::pdf::tiles(&slot, bucket, rect);
    tiles.into_iter().map(|(r, _)| r).collect()
  }

  /// The worker has its next tile when it answers, however slowly frames upload and the GPU finishes.
  #[test]
  fn the_worker_is_never_idle_between_two_tiles() {
    let tile = page_tiles(2.0)[0];
    assert_eq!(tile.bytes(), 4 << 20);
    let (mut tickets, mut held) = (TicketBook::default(), 0);
    let mut most = 0;
    let mut open = std::collections::VecDeque::new();
    for answer in 0..100 {
      while may_start(tickets.rendering(), held) {
        open.push_back(tickets.issue(tile));
      }
      assert!(tickets.take(open.pop_front().unwrap()).is_some());
      held += tile.bytes();
      most = most.max(held);
      while may_start(tickets.rendering(), held) {
        open.push_back(tickets.issue(tile));
      }
      assert!(tickets.rendering().tiles > 0, "nothing to render after answer {answer}");
      assert!(tickets.rendering().tiles <= 2);
      // a frame uploads the tiles of two answers, the next one finds out that the GPU is done
      if answer % 2 == 1 {
        held = 0;
      }
    }
    assert!(most <= 2 * tile.bytes(), "{most}");
    assert!(
      !may_start(Rendering::default(), 4 * tile.bytes()),
      "memory stays bounded where nothing is uploaded"
    );
  }

  /// Zoomed out over many pages, each is a small tile: the worker gets a frame's work of them at once, also while the
  /// GPU still has the last ones, instead of one per frame.
  #[test]
  fn small_tiles_go_to_the_worker_together() {
    let thumbnail = page_tiles(0.25)[0];
    let mut tickets = TicketBook::default();
    let held = 8 * thumbnail.bytes();
    while may_start(tickets.rendering(), held) {
      tickets.issue(thumbnail);
    }
    let with_worker = tickets.rendering();
    assert!(with_worker.tiles >= 5, "{with_worker:?}");
    assert!(with_worker.ms < 2.0 * WITH_WORKER_MS, "{with_worker:?}");
  }

  #[test]
  fn strips_make_the_same_tile() {
    let mut r = TileRenderer::default();
    assert!(r.open("a", shapes()));
    let slot = oxnote_canvas::pdf::PdfSlot {
      rect: Rect::new(0.0, 0.0, 300.0, 424.0),
      asset: oxnote_core::AssetId::new(),
      index: 0,
      pdf_size: oxnote_core::Size::new(300.0, 424.0),
      highlighter_below: 0,
    };
    for (request, _) in oxnote_canvas::pdf::tiles(&slot, 2, slot.rect) {
      let whole = r.render("a", 0, request.scale, request.region).unwrap();
      let mut strips = Strips::new(request, 256);
      let mut parts = 0;
      let tile = loop {
        let part = r.render("a", 0, request.scale, strips.region()).unwrap();
        assert!(part.height <= 257);
        parts += 1;
        if let Some(tile) = strips.push(part) {
          break tile;
        }
      };
      assert_eq!(parts, request.size_px.1.div_ceil(256));
      assert_eq!((tile.width, tile.height), request.size_px);
      let differ = whole
        .rgba
        .iter()
        .zip(&tile.rgba)
        .filter(|(a, b)| a.abs_diff(**b) > 8)
        .count();
      assert!(differ * 1000 < tile.rgba.len(), "{differ} values differ");
    }
  }

  #[test]
  fn renders_a_tile_of_an_opened_pdf() {
    let mut r = TileRenderer::default();
    assert!(r.open("a", shapes()));
    assert!(r.has("a"));
    let b = r.render("a", 0, 1.0, Rect::new(0.0, 0.0, 100.0, 100.0)).unwrap();
    assert_eq!((b.width, b.height), (100, 100));
    assert_eq!(b.rgba.len(), 100 * 100 * 4);
  }

  #[test]
  fn reads_the_text_lines_of_an_opened_pdf() {
    let mut r = TileRenderer::default();
    assert_eq!(r.lines("a", 0).unwrap_err(), TileError::NotOpen);
    assert!(r.open("a", shapes()));
    assert_eq!(r.lines("a", 0).unwrap().lines.len(), 1);
    assert_eq!(r.lines("a", 99).unwrap_err(), TileError::Failed);
    assert!(!r.open("b", b"not a pdf".to_vec()));
    assert_eq!(r.lines("b", 0).unwrap_err(), TileError::Failed);
  }

  #[test]
  fn garbage_is_not_readable_and_stays_so() {
    let mut r = TileRenderer::default();
    assert!(!r.open("a", b"not a pdf".to_vec()));
    assert!(r.has("a"));
    let region = Rect::new(0.0, 0.0, 10.0, 10.0);
    assert_eq!(r.render("a", 0, 1.0, region).unwrap_err(), TileError::Failed);
    assert_eq!(r.render("a", 0, 1.0, region).unwrap_err(), TileError::Failed);
  }

  #[test]
  fn render_before_open_is_not_open() {
    let mut r = TileRenderer::default();
    assert!(!r.has("a"));
    let region = Rect::new(0.0, 0.0, 10.0, 10.0);
    assert_eq!(r.render("a", 0, 1.0, region).unwrap_err(), TileError::NotOpen);
  }

  #[test]
  fn pdf_file_lru_evicts_by_bytes_and_count() {
    assert_eq!((DEFAULT_PDF_FILE_BUDGET, MAX_OPEN_PDFS), (32 * 1024 * 1024, 6));
    let len = shapes().len() as u64;
    let region = Rect::new(0.0, 0.0, 10.0, 10.0);
    // by bytes: two and a half files fit, so two stay open
    let mut r = TileRenderer::with_budget(len * 5 / 2, 6);
    for a in ["a", "b", "c"] {
      assert!(r.open(a, shapes()));
    }
    assert!(!r.has("a") && r.has("b") && r.has("c"));
    assert_eq!(r.render("a", 0, 1.0, region).unwrap_err(), TileError::NotOpen);
    // a render counts as a use: "c" was used last but "b" more recently now
    assert!(r.render("b", 0, 1.0, region).is_ok());
    assert!(r.open("d", shapes()));
    assert!(r.has("b") && !r.has("c") && r.has("d"));
    // unreadable bytes stay remembered as failed and take no room
    assert!(!r.open("x", b"not a pdf".to_vec()));
    assert!(r.has("x") && r.has("b") && r.has("d"));
    assert_eq!(r.render("x", 0, 1.0, region).unwrap_err(), TileError::Failed);
    // by count
    let mut r = TileRenderer::with_budget(u64::MAX, 2);
    for a in ["a", "b", "c"] {
      assert!(r.open(a, shapes()));
    }
    assert!(!r.has("a") && r.has("b") && r.has("c"));
    // the newest stays open even above the budget
    let mut r = TileRenderer::with_budget(0, 6);
    assert!(r.open("a", shapes()));
    assert!(r.render("a", 0, 1.0, region).is_ok());
    assert!(r.open("b", shapes()));
    assert!(!r.has("a") && r.has("b"));
  }

  #[test]
  fn tickets_are_unique_and_taken_once() {
    let mut book = TicketBook::default();
    let page = page_tiles(2.0);
    let a = book.issue(page[0]);
    let b = book.issue(page[1]);
    assert_ne!(a, b);
    assert_eq!(book.rendering().tiles, 2);
    assert_eq!(book.take(a), Some(page[0].key));
    assert_eq!(book.take(a), None);
    assert_eq!(book.rendering().tiles, 1);
    book.clear();
    assert_eq!(book.rendering(), Rendering::default());
    assert_eq!(book.take(b), None);
    let c = book.issue(page[2]);
    assert!(c != a && c != b);
    assert_eq!(book.take(c), Some(page[2].key));
  }

  /// An inline tile popped into `Strips` leaves the queue empty; if GPU uploads hit `ON_THEIR_WAY_BYTES`, the animation
  /// loop must stay awake until those uploads finish.
  #[test]
  fn inline_strip_stays_held_while_uploads_drain() {
    let mut queue = oxnote_canvas::schedule::WorkQueue::default();
    let tile = page_tiles(2.0)[0];
    queue.replace(std::iter::once((tile.key, tile)));
    let (_, req) = queue.pop().unwrap();
    let strips = Strips::new(req, 256);
    assert_eq!(queue.waiting(), 0);
    assert!(!may_start(Rendering::default(), ON_THEIR_WAY_BYTES));
    assert!(
      tiles_held(ON_THEIR_WAY_BYTES, queue.waiting(), true),
      "mid-strip tile {} must keep frames running while uploads drain",
      strips.request().index
    );
    assert!(!tiles_held(0, 0, true));
    assert!(!tiles_held(ON_THEIR_WAY_BYTES, 0, false));
  }
}
