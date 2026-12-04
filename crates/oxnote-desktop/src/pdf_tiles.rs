//! Renders the PDF tiles the canvas asks for, off the UI thread: one open `PdfFile` per asset, kept while the
//! notebook is open.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use oxnote_canvas::{PdfTileKey, PdfTileRequest};
use oxnote_core::{AssetId, AssetSource, ContentHash};
use oxnote_pdf::{Bitmap, PdfFile, RenderRequest};

/// `None`: the bytes are there but are not a PDF the renderer reads.
type Files = HashMap<AssetId, Option<Arc<dyn PdfFile>>>;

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
  fn file(
    &self,
    asset: AssetId,
    hash: Option<&ContentHash>,
    assets: &dyn AssetSource,
  ) -> Result<Arc<dyn PdfFile>, Tile> {
    let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = files.get(&asset) {
      return cached.clone().ok_or(Tile::Failed);
    }
    // missing bytes are not remembered: a sync client may still deliver them
    let bytes = assets
      .asset_bytes(hash.ok_or(Tile::Unavailable)?)
      .ok_or(Tile::Unavailable)?;
    let file = oxnote_pdf::open(bytes.into_owned()).ok().map(Arc::from);
    files.insert(asset, file.clone());
    file.ok_or(Tile::Failed)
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
}
