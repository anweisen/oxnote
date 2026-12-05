//! PDF tiles for the web viewer, plain Rust so it is tested natively: [`TileRenderer`] renders tiles of PDFs opened by
//! asset id (the inline path and the worker share it), [`TicketBook`] tracks tiles handed to the worker.

use std::collections::HashMap;

use oxnote_canvas::PdfTileKey;
use oxnote_core::Rect;
use oxnote_pdf::{Bitmap, PdfFile, RenderRequest};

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

#[derive(Default)]
pub struct TileRenderer {
  /// `None`: not a PDF the renderer reads.
  files: HashMap<String, Option<Box<dyn PdfFile>>>,
}

impl TileRenderer {
  /// Opens `bytes` as the PDF of `asset`; false if they are not readable, which is remembered.
  pub fn open(&mut self, asset: &str, bytes: Vec<u8>) -> bool {
    let file = oxnote_pdf::open(bytes).ok();
    let ok = file.is_some();
    self.files.insert(asset.to_string(), file);
    ok
  }

  /// Whether `open` was called for `asset`, readable or not.
  pub fn has(&self, asset: &str) -> bool {
    self.files.contains_key(asset)
  }

  /// Page `index` of `asset`, the PDF-point `region` at `scale` pixels per point, on white.
  pub fn render(&self, asset: &str, index: u32, scale: f32, region: Rect) -> Result<Bitmap, TileError> {
    let file = self.files.get(asset).ok_or(TileError::NotOpen)?;
    let request = RenderRequest {
      scale,
      region: Some(region),
      background: [255, 255, 255, 255],
    };
    file
      .as_ref()
      .ok_or(TileError::Failed)?
      .render(index, &request)
      .map_err(|_| TileError::Failed)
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
    let r = TileRenderer::default();
    assert!(!r.has("a"));
    let region = Rect::new(0.0, 0.0, 10.0, 10.0);
    assert_eq!(r.render("a", 0, 1.0, region).unwrap_err(), TileError::NotOpen);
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
