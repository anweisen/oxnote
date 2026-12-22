//! Renders the PDF tiles the canvas asks for, off the UI thread: the PDFs used last stay open, under a budget of
//! source bytes ([`oxnote_pdf::DEFAULT_PDF_FILE_BUDGET`], at most [`oxnote_pdf::MAX_OPEN_PDFS`]).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use oxnote_canvas::{PdfTileKey, PdfTileRequest};
use oxnote_core::{AssetId, AssetSource, ContentHash};
use oxnote_pdf::{Bitmap, OpenFiles, PageLines, PdfFile, RenderRequest};

#[derive(Default)]
struct Files {
  open: OpenFiles<AssetId, Arc<dyn PdfFile>>,
  /// The bytes are there but are not a PDF the renderer reads.
  failed: HashSet<AssetId>,
}

#[derive(Clone, Default)]
pub struct PdfTiles {
  files: Arc<Mutex<Files>>,
}

pub enum Tile {
  Rendered(Bitmap),
  /// The PDF's bytes have not arrived yet (sync in progress): ask again later.
  Unavailable,
  Failed,
}

impl PdfTiles {
  /// Keeps at most `bytes` of source PDFs and `max_files` PDFs open (always the one used last).
  #[cfg(test)]
  fn with_budget(bytes: u64, max_files: usize) -> Self {
    let files = Files {
      open: OpenFiles::new(bytes, max_files),
      failed: HashSet::new(),
    };
    Self {
      files: Arc::new(Mutex::new(files)),
    }
  }

  /// Source bytes of the open PDFs.
  #[cfg(test)]
  fn open_bytes(&self) -> u64 {
    self.files.lock().unwrap_or_else(|e| e.into_inner()).open.bytes()
  }

  fn file(
    &self,
    asset: AssetId,
    hash: Option<&ContentHash>,
    assets: &dyn AssetSource,
  ) -> Result<Arc<dyn PdfFile>, Tile> {
    let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
    if files.failed.contains(&asset) {
      return Err(Tile::Failed);
    }
    if let Some(open) = files.open.get(&asset) {
      return Ok(open.clone());
    }
    // missing bytes are not remembered: a sync client may still deliver them
    let bytes = assets
      .asset_bytes(hash.ok_or(Tile::Unavailable)?)
      .ok_or(Tile::Unavailable)?;
    let len = bytes.len() as u64;
    match oxnote_pdf::open(bytes.into_owned()) {
      Ok(file) => {
        let file: Arc<dyn PdfFile> = Arc::from(file);
        files.open.insert(asset, file.clone(), len);
        Ok(file)
      }
      Err(_) => {
        files.failed.insert(asset);
        Err(Tile::Failed)
      }
    }
  }

  /// Renders `requests` (blocking; call on a background thread). `hashes` maps the requested assets to their
  /// content hash, from the notebook as it is now (assets added by other devices included).
  pub fn render(
    &self,
    requests: &[PdfTileRequest],
    hashes: &HashMap<AssetId, ContentHash>,
    assets: &dyn AssetSource,
  ) -> Vec<(PdfTileKey, Tile)> {
    requests
      .iter()
      .map(|r| {
        let tile = match self.file(r.asset, hashes.get(&r.asset), assets) {
          Ok(file) => {
            let request = RenderRequest {
              scale: r.scale,
              region: Some(r.region),
              background: [255, 255, 255, 255],
            };
            file.render(r.index, &request).map_or(Tile::Failed, Tile::Rendered)
          }
          Err(t) => t,
        };
        (r.key, tile)
      })
      .collect()
  }

  /// The text lines of page `index` of `asset` (blocking, as [`PdfTiles::render`]): none if the page cannot be read,
  /// `None` while the PDF's bytes have not arrived.
  pub fn lines(
    &self,
    asset: AssetId,
    index: u32,
    hash: Option<&ContentHash>,
    assets: &dyn AssetSource,
  ) -> Option<PageLines> {
    match self.file(asset, hash, assets) {
      Ok(file) => Some(file.lines(index).unwrap_or_default()),
      Err(Tile::Unavailable) => None,
      Err(_) => Some(PageLines::default()),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{AssetStore, MemoryAssetStore};
  use oxnote_pdf::{DEFAULT_PDF_FILE_BUDGET, MAX_OPEN_PDFS};
  use std::borrow::Cow;
  use std::sync::atomic::{AtomicUsize, Ordering};

  /// Assets that count how often their bytes are read.
  struct Counting(MemoryAssetStore, AtomicUsize);

  impl AssetSource for Counting {
    fn asset_bytes(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>> {
      self.1.fetch_add(1, Ordering::Relaxed);
      self.0.asset_bytes(hash)
    }
  }

  fn open(tiles: &PdfTiles, asset: AssetId, hash: &ContentHash, assets: &Counting) -> bool {
    tiles.file(asset, Some(hash), assets).is_ok()
  }

  #[test]
  fn text_lines_of_a_page_and_of_what_cannot_be_read() {
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/pdf/shapes.pdf")).unwrap();
    let mut store = MemoryAssetStore::new();
    let (pdf, broken) = (store.put(bytes), store.put(b"not a pdf".to_vec()));
    let tiles = PdfTiles::default();
    let (a, b) = (AssetId::new(), AssetId::new());
    assert_eq!(tiles.lines(a, 0, None, &store), None, "not synced yet: asked again");
    assert_eq!(tiles.lines(a, 0, Some(&pdf), &store).unwrap().lines.len(), 1);
    let none = Some(PageLines::default());
    assert_eq!(tiles.lines(a, 99, Some(&pdf), &store), none);
    assert_eq!(tiles.lines(b, 0, Some(&broken), &store), none);
  }

  #[test]
  fn pdf_file_lru_evicts_by_bytes_and_count() {
    assert_eq!((DEFAULT_PDF_FILE_BUDGET, MAX_OPEN_PDFS), (32 * 1024 * 1024, 6));
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/pdf/shapes.pdf")).unwrap();
    let len = bytes.len() as u64;
    let mut store = MemoryAssetStore::new();
    let hash = store.put(bytes);
    let assets = Counting(store, AtomicUsize::new(0));
    let reads = || assets.1.load(Ordering::Relaxed);
    let ids: Vec<AssetId> = (0..4).map(|_| AssetId::new()).collect();

    // by bytes: two and a half files fit, so two stay open
    let tiles = PdfTiles::with_budget(len * 5 / 2, 6);
    for id in &ids[..3] {
      assert!(open(&tiles, *id, &hash, &assets));
    }
    assert_eq!(tiles.open_bytes(), 2 * len);
    assert_eq!(reads(), 3);
    assert!(open(&tiles, ids[2], &hash, &assets) && open(&tiles, ids[1], &hash, &assets));
    assert_eq!(reads(), 3, "open files are not read again");
    assert!(open(&tiles, ids[0], &hash, &assets));
    assert_eq!(reads(), 4, "the least recently used was closed");
    // ids[1] was used after ids[2]: ids[2] went
    assert!(open(&tiles, ids[1], &hash, &assets));
    assert_eq!(reads(), 4);

    // by count
    let tiles = PdfTiles::with_budget(u64::MAX, 2);
    for id in &ids {
      assert!(open(&tiles, *id, &hash, &assets));
    }
    assert_eq!(tiles.open_bytes(), 2 * len);

    // the newest stays open even above the budget
    let tiles = PdfTiles::with_budget(0, 6);
    let before = reads();
    assert!(open(&tiles, ids[0], &hash, &assets) && open(&tiles, ids[0], &hash, &assets));
    assert_eq!(reads(), before + 1);
    assert_eq!(tiles.open_bytes(), len);
  }
}
