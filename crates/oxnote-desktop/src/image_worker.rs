//! Decodes the images the canvas asks for ([`oxnote_canvas::Canvas::take_image_requests`]) off the UI thread. Small
//! decodes (thumbnails) and failures stay in a bounded CPU cache, so scrolling back shows them at once.

use std::sync::{Arc, Mutex};

use oxnote_canvas::{Decoded, IMAGE_THUMB_SIDE, ImageCpuCache, ImageRequest, decode_image};
use oxnote_core::AssetSource;

#[derive(Clone, Default)]
pub struct ImageWorker {
  cache: Arc<Mutex<ImageCpuCache>>,
}

pub enum Image {
  Decoded(Decoded),
  /// The bytes have not arrived yet (sync in progress): ask again later.
  Unavailable,
  Failed,
}

impl ImageWorker {
  /// Decodes `request` (blocking; call on a background thread).
  pub fn decode(&self, request: &ImageRequest, assets: &dyn AssetSource) -> Image {
    if let Some(hit) = self.cache().get(&request.key) {
      return hit.map_or(Image::Failed, Image::Decoded);
    }
    // missing bytes are not remembered: a sync client may still deliver them
    let Some(bytes) = assets.asset_bytes(&request.key.hash) else {
      return Image::Unavailable;
    };
    let decoded = decode_image(&bytes, request.key.max_side, request.srgb);
    drop(bytes);
    if decoded.is_none() || request.key.max_side <= IMAGE_THUMB_SIDE {
      self.cache().insert(request.key, decoded.clone());
    }
    decoded.map_or(Image::Failed, Image::Decoded)
  }

  fn cache(&self) -> std::sync::MutexGuard<'_, ImageCpuCache> {
    self.cache.lock().unwrap_or_else(|e| e.into_inner())
  }

  #[cfg(test)]
  fn cache_bytes(&self) -> u64 {
    self.cache().bytes()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_canvas::{DEFAULT_IMAGE_CPU_BUDGET, ImageKey};
  use oxnote_core::{AssetId, AssetStore, ContentHash, MemoryAssetStore};

  fn png(side: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbaImage::from_fn(side, side, |x, y| image::Rgba([x as u8, y as u8, 7, 255]))
      .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
      .unwrap();
    out
  }

  fn request(hash: ContentHash, max_side: u32) -> ImageRequest {
    ImageRequest {
      key: ImageKey { hash, max_side },
      asset: AssetId::new(),
      priority: 0,
      srgb: false,
    }
  }

  fn decoded(image: Image) -> Decoded {
    match image {
      Image::Decoded(d) => d,
      _ => panic!("not decoded"),
    }
  }

  #[test]
  fn thumbnails_are_kept_sharp_tiers_are_not() {
    let mut store = MemoryAssetStore::new();
    let hash = store.put(png(600));
    let worker = ImageWorker::default();
    let thumb = decoded(worker.decode(&request(hash, IMAGE_THUMB_SIDE), &store));
    assert_eq!(thumb.levels[0].dimensions(), (256, 256));
    let again = decoded(worker.decode(&request(hash, IMAGE_THUMB_SIDE), &store));
    assert!(
      Arc::ptr_eq(&thumb.levels, &again.levels),
      "the thumbnail is decoded once"
    );
    let held = worker.cache_bytes();
    let sharp = decoded(worker.decode(&request(hash, 1024), &store));
    assert_eq!(sharp.levels[0].dimensions(), (600, 600));
    assert_eq!(worker.cache_bytes(), held, "a sharp tier goes to the GPU only");
    assert!(held <= DEFAULT_IMAGE_CPU_BUDGET);
  }

  #[test]
  fn missing_bytes_are_asked_again_broken_ones_are_not() {
    let mut store = MemoryAssetStore::new();
    let broken = store.put(b"not an image".to_vec());
    let worker = ImageWorker::default();
    let missing = ContentHash::of(b"still syncing");
    assert!(matches!(
      worker.decode(&request(missing, 1024), &store),
      Image::Unavailable
    ));
    assert!(matches!(worker.decode(&request(broken, 1024), &store), Image::Failed));
    let empty = MemoryAssetStore::new();
    assert!(
      matches!(worker.decode(&request(broken, 1024), &empty), Image::Failed),
      "a failed decode is remembered"
    );
  }
}
