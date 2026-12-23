//! What the viewer waits for while asset bytes are read on demand: the reads to ask the page for, PDF tiles and
//! image decodes waiting for them. Plain Rust, tested natively.

use std::collections::{HashMap, HashSet, VecDeque};

use oxnote_canvas::{ImageKey, ImageRequest, PdfTileKey};

use crate::notebook::{AssetFetch, Opened};

/// An image request with the asset path it pins ([`Opened::pin_asset`]) until it is decoded or dropped.
#[derive(Clone, Debug)]
struct Job {
  request: ImageRequest,
  pin: Option<String>,
}

/// The next image to decode.
#[derive(Debug)]
pub enum Next {
  Decode(ImageRequest, Vec<u8>),
  Failed(ImageRequest),
}

#[derive(Debug, Default)]
pub struct LazyAssets {
  /// Paths (as picked) to read, and those asked for and not delivered yet.
  requests: Vec<String>,
  asked: HashSet<String>,
  tiles: HashMap<String, Vec<PdfTileKey>>,
  /// Image requests to decode, most urgent first, and those waiting for their bytes by path.
  queue: VecDeque<Job>,
  images: HashMap<String, Vec<Job>>,
}

impl LazyAssets {
  /// Paths to read now; each is asked for once until it is provided or unavailable.
  pub fn take_requests(&mut self) -> Vec<String> {
    std::mem::take(&mut self.requests)
  }

  /// Asks for the bytes of `path` unless they are already asked for.
  pub fn ask(&mut self, path: String) {
    if self.asked.insert(path.clone()) {
      self.requests.push(path);
    }
  }

  /// Tile `key` waits for the bytes of `path`.
  pub fn wait_tile(&mut self, path: String, key: PdfTileKey) {
    self.tiles.entry(path.clone()).or_default().push(key);
    self.ask(path);
  }

  /// Queues the images the last frame misses, most urgent first, in place of those still waiting. The bytes of each
  /// stay in memory once read until it is decoded or no longer missed, so they are read once however many other assets
  /// come in meanwhile.
  pub fn replace_images(&mut self, new: Vec<ImageRequest>, opened: &mut Opened) {
    let wanted: HashSet<ImageKey> = new.iter().map(|r| r.key).collect();
    let mut dropped = Vec::new();
    self.images.retain(|_, jobs| {
      dropped.extend(jobs.extract_if(.., |j| !wanted.contains(&j.request.key)));
      !jobs.is_empty()
    });
    let reading: HashSet<ImageKey> = self.images.values().flatten().map(|j| j.request.key).collect();
    let mut queued: HashMap<ImageKey, Job> = self.queue.drain(..).map(|j| (j.request.key, j)).collect();
    for request in new {
      if reading.contains(&request.key) {
        continue;
      }
      let pin = match queued.remove(&request.key) {
        Some(job) => job.pin,
        None => opened.pin_asset(&request.key.hash),
      };
      self.queue.push_back(Job { request, pin });
    }
    for pin in dropped.iter().chain(queued.values()).filter_map(|j| j.pin.as_deref()) {
      opened.unpin_asset(pin);
    }
  }

  /// Whether image requests are queued.
  pub fn has_images(&self) -> bool {
    !self.queue.is_empty()
  }

  /// The most urgent queued image whose bytes are here; those not read yet wait for them (and are asked for).
  pub fn next_image(&mut self, opened: &mut Opened) -> Option<Next> {
    while let Some(job) = self.queue.pop_front() {
      let next = match opened.asset_fetch(&job.request.key.hash) {
        AssetFetch::Lazy(path) => {
          self.images.entry(path.clone()).or_default().push(job);
          self.ask(path);
          continue;
        }
        AssetFetch::Here(bytes) => Next::Decode(job.request, bytes),
        AssetFetch::Missing => Next::Failed(job.request),
      };
      if let Some(pin) = &job.pin {
        opened.unpin_asset(pin);
      }
      return Some(next);
    }
    None
  }

  /// The bytes of `path` are here: what waited for them is queued again; returns the tiles to ask for again.
  pub fn provided(&mut self, path: &str) -> Vec<PdfTileKey> {
    self.asked.remove(path);
    if let Some(jobs) = self.images.remove(path) {
      self.queue.extend(jobs);
      self.sort();
    }
    self.tiles.remove(path).unwrap_or_default()
  }

  /// `path` cannot be read: returns the tiles and images that waited for it, which fail.
  pub fn unavailable(&mut self, path: &str, opened: &mut Opened) -> (Vec<PdfTileKey>, Vec<ImageRequest>) {
    self.asked.remove(path);
    let jobs = self.images.remove(path).unwrap_or_default();
    for pin in jobs.iter().filter_map(|j| j.pin.as_deref()) {
      opened.unpin_asset(pin);
    }
    let images = jobs.into_iter().map(|j| j.request).collect();
    (self.tiles.remove(path).unwrap_or_default(), images)
  }

  fn sort(&mut self) {
    self.queue.make_contiguous().sort_by_key(|j| j.request.priority);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::notebook::open_files;
  use oxnote_core::{AssetId, ContentHash};
  use oxnote_store::{MemoryStorage, Store};

  const DEVICE: uuid::Uuid = uuid::Uuid::from_u128(7);

  /// A notebook folder with `n` assets of `size` bytes, all listed by size only.
  fn lazy_folder(n: usize, size: usize) -> (Opened, Vec<(String, Vec<u8>)>) {
    let mut store = Store::create(MemoryStorage::new(), oxnote_core::NotebookId::new(), DEVICE).unwrap();
    let mut assets = Vec::new();
    for i in 0..n {
      let bytes: Vec<u8> = (0..size).map(|j| (j * 31 + i * 7 + j / 251) as u8).collect();
      let hash = store.put_asset(&bytes).unwrap();
      assets.push((format!("Notes.oxnote/{}", oxnote_store::asset_path(&hash)), bytes));
    }
    let mut files = Vec::new();
    for (p, b) in store.into_storage().files() {
      if !p.starts_with("assets/") {
        files.push((format!("Notes.oxnote/{p}"), b.clone()));
      }
    }
    let lazy = assets.iter().map(|(p, b)| (p.clone(), b.len() as u64)).collect();
    (
      open_files(files, Vec::new(), &oxnote_store::MemoryInstallation::new(DEVICE), lazy).unwrap(),
      assets,
    )
  }

  fn request(bytes: &[u8], max_side: u32, priority: u8) -> ImageRequest {
    ImageRequest {
      key: ImageKey {
        hash: ContentHash::of(bytes),
        max_side,
      },
      asset: AssetId::new(),
      priority,
      srgb: true,
    }
  }

  /// 12 photos of 4 MB on one page (48 MB, above the 32 MiB asset cache), each asked for as a thumbnail and sharp:
  /// the page reads 4 files at a time and decodes one image per frame, and still reads every file once.
  #[test]
  fn images_on_a_page_above_the_asset_budget_are_read_once() {
    let (mut opened, assets) = lazy_folder(12, 4_000_000);
    let mut lazy = LazyAssets::default();
    let mut reads: HashMap<String, usize> = HashMap::new();
    let mut in_flight: VecDeque<String> = VecDeque::new();
    let mut decoded = 0;
    let wanted: Vec<_> = assets
      .iter()
      .flat_map(|(_, b)| [request(b, 256, 0), request(b, 2048, 1)])
      .collect();
    lazy.replace_images(wanted, &mut opened);
    for _frame in 0..200 {
      // one decode per frame (a 12 MP photo takes the whole budget)
      if let Some(next) = lazy.next_image(&mut opened) {
        match next {
          Next::Decode(..) => decoded += 1,
          Next::Failed(r) => panic!("{r:?} failed"),
        }
      }
      in_flight.extend(lazy.take_requests());
      // the page reads at most 4 files at once and they all arrive before the next frame
      for path in in_flight.drain(..in_flight.len().min(4)).collect::<Vec<_>>() {
        *reads.entry(path.clone()).or_default() += 1;
        let bytes = assets.iter().find(|(p, _)| *p == path).unwrap().1.clone();
        opened.provide_asset(&path, bytes);
        assert!(lazy.provided(&path).is_empty());
      }
      if decoded == 24 {
        break;
      }
    }
    assert_eq!(decoded, 24);
    assert_eq!(reads.len(), 12);
    assert!(reads.values().all(|&n| n == 1), "{reads:?}");
    // decoded: nothing is pinned any more, so the cache is back within its budget
    let storage = opened.editor.store().unwrap().storage();
    assert!(
      storage.lazy_bytes() <= crate::notebook::DEFAULT_WEB_ASSET_BYTES,
      "{}",
      storage.lazy_bytes()
    );
  }

  #[test]
  fn an_unreadable_asset_fails_what_waited_and_unpins() {
    let (mut opened, assets) = lazy_folder(2, 1000);
    let mut lazy = LazyAssets::default();
    let r = request(&assets[0].1, 256, 0);
    lazy.replace_images(vec![r], &mut opened);
    assert!(lazy.next_image(&mut opened).is_none());
    assert_eq!(lazy.take_requests(), [assets[0].0.clone()]);
    opened.asset_unavailable(&assets[0].0, "not downloaded");
    let (tiles, images) = lazy.unavailable(&assets[0].0, &mut opened);
    assert!(tiles.is_empty());
    assert_eq!(images, [r]);
    assert!(!lazy.has_images());
  }

  #[test]
  fn images_a_new_frame_does_not_miss_are_dropped() {
    let (mut opened, assets) = lazy_folder(3, 3_000);
    let mut lazy = LazyAssets::default();
    let r: Vec<_> = assets.iter().map(|(_, b)| request(b, 1024, 0)).collect();
    lazy.replace_images(r[..2].to_vec(), &mut opened);
    assert!(lazy.next_image(&mut opened).is_none());
    assert_eq!(lazy.take_requests().len(), 2);
    // scrolled on before the bytes came: the first is not wanted any more, the second still waits for its bytes
    lazy.replace_images(r[1..].to_vec(), &mut opened);
    for (path, bytes) in &assets[..2] {
      opened.provide_asset(path, bytes.clone());
      lazy.provided(path);
    }
    assert!(matches!(lazy.next_image(&mut opened), Some(Next::Decode(d, _)) if d == r[1]));
    assert!(lazy.next_image(&mut opened).is_none());
    assert_eq!(
      lazy.take_requests(),
      [assets[2].0.clone()],
      "read once, the others are here"
    );
    lazy.replace_images(Vec::new(), &mut opened);
    assert!(!lazy.has_images() && lazy.images.is_empty());
  }
}
