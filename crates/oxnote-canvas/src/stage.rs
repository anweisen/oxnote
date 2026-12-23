//! PDF tiles on their way to the GPU: prepared on a worker thread where there are threads, else uploaded in strips.

use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};

/// Writes rows of a tile the host holds into its texture ([`crate::Canvas::set_pdf_tile_rows`]).
pub type RowWriter = Box<dyn Fn(&wgpu::Queue, &wgpu::Texture, Range<u32>)>;

/// The pixels of a finished tile, waiting for their upload.
pub enum Pixels {
  /// Premultiplied RGBA8 rows: copied on the thread that draws, a few rows per frame.
  Rgba(Vec<u8>),
  /// The same outside this program's memory.
  Host(RowWriter),
  /// In a buffer the GPU reads: only the copy on the GPU is left.
  Staged(StagedTile),
}

/// A tile in GPU memory: in its texture, or in a buffer for a frame to copy.
pub struct StagedTile {
  pub(crate) size: (u32, u32),
  pub(crate) device: wgpu::Device,
  pub(crate) texture: wgpu::Texture,
  /// `None`: the worker submitted the copy already.
  buffer: Option<wgpu::Buffer>,
  bytes_per_row: u32,
  generation: u64,
}

/// Textures and staging buffers kept for the next tiles, each up to this.
const SPARE_BYTES: u64 = 16 * 1024 * 1024;

/// Textures of evicted tiles and buffers the GPU has read. New GPU memory costs the frame that uses it first 0.15 ms per
/// MB, and a scroll would take and free some for every tile.
#[derive(Clone, Default)]
pub(crate) struct Spare(Arc<Mutex<Pool>>);

#[derive(Default)]
struct Pool {
  textures: Vec<wgpu::Texture>,
  /// Mapped.
  buffers: Vec<wgpu::Buffer>,
  /// Counts [`Spare::clear`]: a buffer in use then is not kept when the GPU is done with it.
  generation: u64,
  /// Of a closed notebook: keeps nothing any more.
  closed: bool,
}

fn texture_bytes(t: &wgpu::Texture) -> u64 {
  u64::from(t.width()) * u64::from(t.height()) * 4
}

/// Keeps `new` and what of `kept` fits beside it, the newest.
fn keep<T>(kept: &mut Vec<T>, new: T, bytes: impl Fn(&T) -> u64) {
  kept.push(new);
  while kept.iter().map(&bytes).sum::<u64>() > SPARE_BYTES {
    kept.remove(0);
  }
}

impl Spare {
  fn pool(&self) -> MutexGuard<'_, Pool> {
    self.0.lock().unwrap_or_else(|e| e.into_inner())
  }

  fn state(&self) -> (bool, u64) {
    let pool = self.pool();
    (pool.closed, pool.generation)
  }

  pub fn put(&self, texture: wgpu::Texture) {
    keep(&mut self.pool().textures, texture, texture_bytes);
  }

  fn put_buffer(&self, buffer: wgpu::Buffer, generation: u64) {
    let mut pool = self.pool();
    if !pool.closed && pool.generation == generation {
      keep(&mut pool.buffers, buffer, |b| b.size());
    }
  }

  /// A texture for a tile of `size` pixels, and whether it is a new one; what it shows is undefined.
  pub fn texture(&self, device: &wgpu::Device, format: wgpu::TextureFormat, size: (u32, u32)) -> (wgpu::Texture, bool) {
    let same = |t: &wgpu::Texture| (t.width(), t.height()) == size && t.format() == format;
    let mut pool = self.pool();
    match pool.textures.iter().rposition(same) {
      Some(i) => (pool.textures.swap_remove(i), false),
      None => {
        drop(pool);
        (tile_texture(device, format, size), true)
      }
    }
  }

  /// A mapped buffer of at least `bytes`.
  fn buffer(&self, device: &wgpu::Device, bytes: u64) -> wgpu::Buffer {
    let mut pool = self.pool();
    let fits = |b: &wgpu::Buffer| (bytes..=2 * bytes).contains(&b.size());
    match pool.buffers.iter().position(fits) {
      Some(i) => pool.buffers.swap_remove(i),
      None => {
        drop(pool);
        device.create_buffer(&wgpu::BufferDescriptor {
          label: Some("oxnote pdf tile"),
          size: bytes,
          usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
          mapped_at_creation: true,
        })
      }
    }
  }

  pub fn clear(&self) {
    let mut pool = self.pool();
    pool.textures.clear();
    pool.buffers.clear();
    pool.generation += 1;
  }

  pub fn close(&self) {
    self.clear();
    self.pool().closed = true;
  }

  pub fn bytes(&self) -> (u64, u64) {
    let pool = self.pool();
    (
      pool.textures.iter().map(texture_bytes).sum(),
      pool.buffers.iter().map(|b| b.size()).sum(),
    )
  }
}

/// Prepares tiles on any thread. Taking memory for a tile and copying its pixels costs several times what the rest of a
/// frame does, so the thread that draws leaves both to the workers.
#[derive(Clone)]
pub struct TileStager {
  device: wgpu::Device,
  format: wgpu::TextureFormat,
  spare: Spare,
  queue: wgpu::Queue,
}

impl TileStager {
  pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat, spare: &Spare) -> Self {
    Self {
      device: device.clone(),
      format,
      spare: spare.clone(),
      queue: queue.clone(),
    }
  }

  /// `rgba` are premultiplied RGBA8 rows of `size` pixels. `None` if they are not or the GPU has no memory left.
  pub fn stage(&self, size: (u32, u32), rgba: &[u8]) -> Option<StagedTile> {
    let (closed, generation) = self.spare.state();
    if closed {
      return None;
    }
    let row = 4 * size.0 as usize;
    if row == 0 || size.1 == 0 || rgba.len() != row * size.1 as usize {
      return None;
    }
    let bytes_per_row = (row as u32).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let bytes = u64::from(bytes_per_row) * u64::from(size.1);
    let buffer = self.spare.buffer(&self.device, bytes);
    {
      let mut mapped = buffer.slice(..bytes).get_mapped_range_mut().ok()?;
      if row == bytes_per_row as usize {
        mapped.copy_from_slice(rgba);
      } else {
        for (y, from) in rgba.chunks_exact(row).enumerate() {
          let at = y * bytes_per_row as usize;
          mapped.slice(at..at + row).copy_from_slice(from);
        }
      }
    }
    buffer.unmap();
    let (texture, new) = self.spare.texture(&self.device, self.format, size);
    let mut tile = StagedTile {
      size,
      device: self.device.clone(),
      texture,
      buffer: Some(buffer),
      bytes_per_row,
      generation,
    };
    if new {
      // may be the first use of new GPU memory, which is slow; other copies cost a frame less than sharing the queue
      let mut encoder = self.device.create_command_encoder(&Default::default());
      tile.copy(&mut encoder);
      self.queue.submit([encoder.finish()]);
      tile.submitted(&self.spare);
    }
    Some(tile)
  }
}

impl StagedTile {
  pub fn bytes(&self) -> u64 {
    u64::from(self.size.0) * u64::from(self.size.1) * 4
  }

  /// Whether the frame has nothing to copy.
  pub(crate) fn ready(&self) -> bool {
    self.buffer.is_none()
  }

  pub(crate) fn copy(&self, encoder: &mut wgpu::CommandEncoder) {
    let Some(buffer) = &self.buffer else { return };
    encoder.copy_buffer_to_texture(
      wgpu::TexelCopyBufferInfo {
        buffer,
        layout: wgpu::TexelCopyBufferLayout {
          offset: 0,
          bytes_per_row: Some(self.bytes_per_row),
          rows_per_image: None,
        },
      },
      self.texture.as_image_copy(),
      self.texture.size(),
    );
  }

  /// The copy is submitted: the buffer is kept once the GPU has read it.
  pub(crate) fn submitted(&mut self, spare: &Spare) {
    let Some(buffer) = self.buffer.take() else { return };
    let spare = spare.clone();
    let kept = buffer.clone();
    let generation = self.generation;
    buffer.slice(..).map_async(wgpu::MapMode::Write, move |r| {
      if r.is_ok() {
        spare.put_buffer(kept, generation);
      }
    });
  }
}

fn tile_texture(device: &wgpu::Device, format: wgpu::TextureFormat, size: (u32, u32)) -> wgpu::Texture {
  let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
  if cfg!(target_arch = "wasm32") {
    // a texture filled in strips is cleared first, which is a render pass this way instead of an upload of zeros
    usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
  }
  device.create_texture(&wgpu::TextureDescriptor {
    label: Some("oxnote pdf tile"),
    size: wgpu::Extent3d {
      width: size.0,
      height: size.1,
      depth_or_array_layers: 1,
    },
    mip_level_count: 1,
    sample_count: 1,
    dimension: wgpu::TextureDimension::D2,
    format,
    usage,
    texture_binding_view_dimension: None,
    view_formats: &[],
  })
}

/// Writes RGBA8 rows of `width` pixels into a tile, from row `first` on.
pub fn write_rows(queue: &wgpu::Queue, texture: &wgpu::Texture, width: u32, first: u32, rgba: &[u8]) {
  let row = 4 * width;
  queue.write_texture(
    wgpu::TexelCopyTextureInfo {
      origin: wgpu::Origin3d { x: 0, y: first, z: 0 },
      ..texture.as_image_copy()
    },
    rgba,
    wgpu::TexelCopyBufferLayout {
      offset: 0,
      bytes_per_row: Some(row),
      rows_per_image: None,
    },
    wgpu::Extent3d {
      width,
      height: (rgba.len() / row as usize) as u32,
      depth_or_array_layers: 1,
    },
  );
}
