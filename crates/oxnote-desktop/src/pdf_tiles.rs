//! Renders the PDF tiles the canvas asks for, off the UI thread: one open `PdfFile` per asset, kept while the
//! notebook is open.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use oxnote_canvas::{PdfTileKey, PdfTileRequest};
use oxnote_core::{AssetId, AssetSource, Notebook};
use oxnote_pdf::{Bitmap, PdfError, PdfFile, RenderRequest};

type Files = HashMap<AssetId, Option<Arc<dyn PdfFile>>>;

#[derive(Clone, Default)]
pub struct PdfTiles {
  files: Arc<Mutex<Files>>,
}

pub type Rendered = Vec<(PdfTileKey, Result<Bitmap, PdfError>)>;

impl PdfTiles {
  fn file(&self, asset: AssetId, notebook: &Notebook, assets: &dyn AssetSource) -> Option<Arc<dyn PdfFile>> {
    let mut files = self.files.lock().unwrap_or_else(|e| e.into_inner());
    files
      .entry(asset)
      .or_insert_with(|| {
        let bytes = assets.asset_bytes(&notebook.asset(asset)?.hash)?;
        oxnote_pdf::open(bytes.into_owned()).ok().map(Arc::from)
      })
      .clone()
  }

  /// Renders `requests` (blocking; call on a background thread).
  pub fn render(&self, requests: &[PdfTileRequest], notebook: &Notebook, assets: &dyn AssetSource) -> Rendered {
    requests
      .iter()
      .map(|r| {
        let result = match self.file(r.asset, notebook, assets) {
          Some(file) => file.render(
            r.index,
            &RenderRequest {
              scale: r.scale,
              region: Some(r.region),
              background: [255, 255, 255, 255],
            },
          ),
          None => Err(PdfError::Invalid),
        };
        (r.key, result)
      })
      .collect()
  }
}
