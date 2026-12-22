//! PDF tiles and text lines for the web viewer, plain Rust so it is tested natively: [`TileRenderer`] renders tiles of PDFs opened by
//! asset id (the inline path and the worker share it), [`TicketBook`] tracks tiles handed to the worker.

use std::collections::{HashMap, HashSet};

use oxnote_canvas::PdfTileKey;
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

/// Tiles handed out for rendering elsewhere, by ticket. Tickets are never reused within one book, so a reply for a
/// ticket issued before `clear` (another notebook opened) is unknown and dropped.
pub struct TicketBook<K = PdfTileKey> {
  next: u32,
  open: HashMap<u32, K>,
}

impl<K> Default for TicketBook<K> {
  fn default() -> Self {
    Self {
      next: 0,
      open: HashMap::new(),
    }
  }
}

impl<K> TicketBook<K> {
  pub fn issue(&mut self, key: K) -> u32 {
    let ticket = self.next;
    self.next = self.next.wrapping_add(1);
    self.open.insert(ticket, key);
    ticket
  }

  /// The key of `ticket` if it is still open; a ticket is taken once.
  pub fn take(&mut self, ticket: u32) -> Option<K> {
    self.open.remove(&ticket)
  }

  /// Forgets every open ticket and returns their keys, so the caller can ask for those tiles again; the counter keeps
  /// going.
  pub fn drain(&mut self) -> Vec<K> {
    self.open.drain().map(|(_, k)| k).collect()
  }

  /// Forgets every open ticket; the counter keeps going.
  pub fn clear(&mut self) {
    self.open.clear();
  }

  pub fn in_flight(&self) -> usize {
    self.open.len()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn shapes() -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/pdf/shapes.pdf")).unwrap()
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
    let mut book = TicketBook::<&str>::default();
    let a = book.issue("a");
    let b = book.issue("b");
    assert_ne!(a, b);
    assert_eq!(book.in_flight(), 2);
    assert_eq!(book.take(a), Some("a"));
    assert_eq!(book.take(a), None);
    assert_eq!(book.in_flight(), 1);
    book.clear();
    assert_eq!(book.in_flight(), 0);
    assert_eq!(book.take(b), None);
    let c = book.issue("c");
    assert!(c != a && c != b);
    assert_eq!(book.take(c), Some("c"));
  }

  #[test]
  fn drain_returns_open_keys_and_forgets_their_tickets() {
    let mut book = TicketBook::<&str>::default();
    let a = book.issue("a");
    let b = book.issue("b");
    book.take(a);
    assert_eq!(book.drain(), vec!["b"]);
    assert_eq!(book.in_flight(), 0);
    assert_eq!(book.take(b), None);
    assert!(book.drain().is_empty());
    assert!(book.issue("c") > b);
  }
}
