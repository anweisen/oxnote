//! Ink instances on the GPU, and per-stroke coverage for thin and translucent ink (`shaders/owners.wgsl`): the fragment
//! shader reads neighbouring segments of a stroke from the instance buffer, bound as storage in windows the device can
//! bind. Where it cannot (WebGL2) the instances are in a texture instead, which both shaders read.

use std::num::NonZeroU64;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::shape::Shape;

pub const SHAPE_BYTES: u64 = std::mem::size_of::<Shape>() as u64;
/// Neighbours the shader reads on each side (`NEIGHBOURS` in owners.wgsl).
pub const NEIGHBOURS: u32 = 8;
/// Texels of an instance in a texture.
const TEXELS: u32 = 3;
/// Instances per texture row (1536 texels, WebGL2 allows at least 2048) and rows per layer, both a power of two for
/// `texel` in owners_tex.wgsl. All layers have the same rows, so few of them leave little of the last one unused.
const ROW: u32 = 512;
const ROWS: u32 = 8;
const LAYER: u32 = ROW * ROWS;

/// Stores in `Shape::kind`, above the kind's own byte, how many segments of the same stroke come before (bits 8-15)
/// and after (bits 16-23), each at most [`NEIGHBOURS`], for the shader's check against neighbouring segments.
pub fn link_strokes(shapes: &mut [Shape]) {
  let mut start = 0;
  while start < shapes.len() {
    let mut end = start + 1;
    while end < shapes.len() && shapes[end].continues() {
      end += 1;
    }
    link_stroke_from(&mut shapes[start..end], 0);
    start = end;
  }
}

pub(crate) fn link_stroke_from(shapes: &mut [Shape], first: usize) {
  let n = shapes.len();
  for (i, s) in shapes.iter_mut().enumerate().skip(first) {
    let back = (i as u32).min(NEIGHBOURS);
    let ahead = ((n - i - 1) as u32).min(NEIGHBOURS);
    s.kind = (s.kind & 0xff) | (back | ahead << 8) << 8;
  }
}

fn gcd(a: u64, b: u64) -> u64 {
  if b == 0 { a } else { gcd(b, a % b) }
}

/// Windows over `n` instances, each `(bind, own)`: `bind` fits in `max_bytes`, starts at a multiple of `align`
/// bytes and holds every neighbour the shader reads for the instances of `own`; the `own` ranges tile `0..n`.
pub fn plan(n: u32, max_bytes: u64, align: u64) -> Vec<(Range<u32>, Range<u32>)> {
  let step = (align / gcd(SHAPE_BYTES, align)) as u32;
  let pad = NEIGHBOURS.div_ceil(step) * step;
  let capacity = ((max_bytes / SHAPE_BYTES).min(u32::MAX as u64) as u32) / step * step;
  let span = capacity.saturating_sub(2 * pad);
  assert!(span > 0, "storage binding limit too small for one window");
  (0..n.div_ceil(span))
    .map(|w| {
      let own = w * span..((w + 1) * span).min(n);
      (own.start.saturating_sub(pad)..(own.end + pad).min(n), own)
    })
    .collect()
}

/// Storage windows over one instance buffer.
#[derive(Default)]
pub struct Windows(Vec<(Range<u32>, Range<u32>, wgpu::BindGroup)>);

/// Width, height and layers of the texture for `n` instances.
fn tex_size(n: u32) -> [u32; 3] {
  let n = n.max(1);
  [n.min(ROW) * TEXELS, n.div_ceil(ROW).min(ROWS), n.div_ceil(LAYER)]
}

/// Room for instances: a vertex buffer, or textures.
pub struct Instances {
  len: u32,
  bytes: u64,
  store: Store,
}

enum Store {
  Buffer(wgpu::Buffer),
  /// With neighbours at the edges twice, as [`Windows`].
  Textures(Vec<TexWindow>),
}

struct TexWindow {
  bind: Range<u32>,
  own: Range<u32>,
  texture: wgpu::Texture,
  group: wgpu::BindGroup,
}

impl Instances {
  /// `owners`: `None` for instances drawn without per-stroke coverage.
  pub fn new(device: &wgpu::Device, owners: Option<&Owners>, len: u32) -> Self {
    let bytes = room_bytes(owners, len);
    let store = match owners {
      Some(o) if !o.uses_storage() => Store::Textures(o.textures(device, len)),
      _ => {
        let storage = match owners {
          Some(_) => wgpu::BufferUsages::STORAGE,
          None => wgpu::BufferUsages::empty(),
        };
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
          label: Some("oxnote ink"),
          size: bytes,
          usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | storage,
          mapped_at_creation: false,
        });
        Store::Buffer(buffer)
      }
    };
    Self { len, bytes, store }
  }

  pub fn len(&self) -> u32 {
    self.len
  }

  /// GPU memory: [`room_bytes`].
  pub fn bytes(&self) -> u64 {
    self.bytes
  }

  /// `None` if they are in textures.
  pub fn buffer(&self) -> Option<&wgpu::Buffer> {
    match &self.store {
      Store::Buffer(b) => Some(b),
      Store::Textures(_) => None,
    }
  }

  /// Returns the bytes sent: with textures also what fills up the last layer.
  pub fn write(&self, queue: &wgpu::Queue, at: u32, shapes: &[Shape]) -> u64 {
    match &self.store {
      Store::Buffer(b) => {
        queue.write_buffer(b, u64::from(at) * SHAPE_BYTES, bytemuck::cast_slice(shapes));
        size_of_val(shapes) as u64
      }
      Store::Textures(windows) => {
        let mut sent = 0;
        let end = at + shapes.len() as u32;
        for w in windows {
          let (from, to) = (at.max(w.bind.start), end.min(w.bind.end));
          if from < to {
            let part = &shapes[(from - at) as usize..(to - at) as usize];
            let put = &mut |rect: Rect, now: &[Shape]| write_rect(queue, &w.texture, rect, now);
            sent += fill_texture(w.texture.height(), w.bind.len() as u32, from - w.bind.start, part, put);
          }
        }
        sent
      }
    }
  }
}

fn tex_bytes(n: u32) -> u64 {
  tex_size(n).into_iter().map(u64::from).product::<u64>() * SHAPE_BYTES / u64::from(TEXELS)
}

/// GPU memory for `len` instances: a texture has whole rows and layers, and neighbours at the windows' edges twice.
pub fn room_bytes(owners: Option<&Owners>, len: u32) -> u64 {
  match owners {
    Some(o) if !o.uses_storage() => {
      let windows = o.texture_windows(len);
      windows.iter().map(|(bind, _)| tex_bytes(bind.len() as u32)).sum()
    }
    _ => u64::from(len) * SHAPE_BYTES,
  }
}

/// Instances from `at` on, in `height` rows of `width`.
#[derive(Clone, Copy)]
struct Rect {
  at: u32,
  width: u32,
  height: u32,
}

/// Puts instances from `at` on, of the `len` there are, in rectangles: what is left of a row, whole rows, the start of a
/// row. Returns the bytes put.
fn fill_texture(rows: u32, len: u32, mut at: u32, mut shapes: &[Shape], put: &mut impl FnMut(Rect, &[Shape])) -> u64 {
  let mut bytes = 0;
  while !shapes.is_empty() {
    let left = shapes.len() as u32;
    if at.is_multiple_of(LAYER) && at + left == len && len > ROW && left < LAYER {
      // the last layer filled up: wgpu clears one whose first write is not all of it, which sends it twice
      let mut layer = shapes.to_vec();
      layer.resize((rows * ROW) as usize, bytemuck::Zeroable::zeroed());
      return bytes + fill_texture(rows, 0, at, &layer, put);
    }
    let (col, row) = (at % ROW, at / ROW % ROWS);
    let (width, height) = match col == 0 && left >= ROW {
      true => (ROW, (left / ROW).min(ROWS - row)),
      false => (left.min(ROW - col), 1),
    };
    let (now, later) = shapes.split_at((width * height) as usize);
    put(Rect { at, width, height }, now);
    bytes += size_of_val(now) as u64;
    at += width * height;
    shapes = later;
  }
  bytes
}

fn write_rect(queue: &wgpu::Queue, texture: &wgpu::Texture, Rect { at, width, height }: Rect, shapes: &[Shape]) {
  queue.write_texture(
    wgpu::TexelCopyTextureInfo {
      texture,
      mip_level: 0,
      origin: wgpu::Origin3d {
        x: at % ROW * TEXELS,
        y: at / ROW % ROWS,
        z: at / LAYER,
      },
      aspect: wgpu::TextureAspect::All,
    },
    bytemuck::cast_slice(shapes),
    wgpu::TexelCopyBufferLayout {
      offset: 0,
      bytes_per_row: Some(width * SHAPE_BYTES as u32),
      rows_per_image: Some(height),
    },
    wgpu::Extent3d {
      width: width * TEXELS,
      height,
      depth_or_array_layers: 1,
    },
  );
}

/// What the device has: the bind group layout and the limits of one binding.
pub struct Owners {
  pub layout: wgpu::BindGroupLayout,
  /// Bytes of a storage window, else of a texture.
  max_bytes: u64,
  device_max_bytes: u64,
  /// `None` where fragment shaders cannot read storage buffers.
  storage_align: Option<u64>,
  /// Bind groups created so far.
  built: AtomicU64,
}

impl Owners {
  pub fn new(device: &wgpu::Device) -> Option<Self> {
    let limits = device.limits();
    let align = u64::from(limits.min_storage_buffer_offset_alignment);
    let storage = limits.max_storage_buffers_per_shader_stage > 0
      && limits.max_storage_buffer_binding_size >= 64 * SHAPE_BYTES * align.max(1);
    if !storage && limits.max_texture_dimension_2d < ROW * TEXELS {
      return None;
    }
    let (visibility, ty, max_bytes) = if storage {
      let ty = wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Storage { read_only: true },
        has_dynamic_offset: false,
        min_binding_size: None,
      };
      (wgpu::ShaderStages::FRAGMENT, ty, limits.max_storage_buffer_binding_size)
    } else {
      let ty = wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Uint,
        view_dimension: wgpu::TextureViewDimension::D2Array,
        multisampled: false,
      };
      let max = u64::from(limits.max_texture_array_layers) * u64::from(LAYER) * SHAPE_BYTES;
      (wgpu::ShaderStages::VERTEX_FRAGMENT, ty, max)
    };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
      label: Some("oxnote strokes"),
      entries: &[wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility,
        ty,
        count: None,
      }],
    });
    Some(Self {
      layout,
      max_bytes,
      device_max_bytes: max_bytes,
      storage_align: storage.then_some(align),
      built: AtomicU64::new(0),
    })
  }

  pub fn uses_storage(&self) -> bool {
    self.storage_align.is_some()
  }

  /// What the shapes module has after shapes.wgsl.
  pub fn shader(&self) -> String {
    let read = match self.uses_storage() {
      true => include_str!("shaders/owners_buffer.wgsl"),
      false => include_str!("shaders/owners_tex.wgsl"),
    };
    format!("{read}\n{}", include_str!("shaders/owners.wgsl"))
  }

  /// Binds at most `bytes` per window (never more than the device allows), so tests reach the multi-window path.
  pub fn set_max_bytes(&mut self, bytes: u64) {
    self.max_bytes = bytes.min(self.device_max_bytes);
  }

  pub fn bind_groups_built(&self) -> u64 {
    self.built.load(Ordering::Relaxed)
  }

  fn bind(&self, device: &wgpu::Device, resource: wgpu::BindingResource<'_>) -> wgpu::BindGroup {
    self.built.fetch_add(1, Ordering::Relaxed);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("oxnote strokes"),
      layout: &self.layout,
      entries: &[wgpu::BindGroupEntry { binding: 0, resource }],
    })
  }

  /// Storage windows over `instances`; `None` if they need none.
  pub fn windows(&self, device: &wgpu::Device, instances: &Instances) -> Option<Windows> {
    let (align, buffer) = (self.storage_align?, instances.buffer()?);
    let windows = plan(instances.len, self.max_bytes, align)
      .into_iter()
      .map(|(bind, own)| {
        let part = wgpu::BufferBinding {
          buffer,
          offset: u64::from(bind.start) * SHAPE_BYTES,
          size: NonZeroU64::new(u64::from(bind.end - bind.start) * SHAPE_BYTES),
        };
        (bind, own, self.bind(device, wgpu::BindingResource::Buffer(part)))
      });
    Some(Windows(windows.collect()))
  }

  fn texture_windows(&self, len: u32) -> Vec<(Range<u32>, Range<u32>)> {
    plan(len, self.max_bytes, 1)
  }

  fn textures(&self, device: &wgpu::Device, len: u32) -> Vec<TexWindow> {
    let window = |(bind, own): (Range<u32>, Range<u32>)| {
      let [width, height, depth_or_array_layers] = tex_size(bind.len() as u32);
      let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("oxnote ink"),
        size: wgpu::Extent3d {
          width,
          height,
          depth_or_array_layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Uint,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        // else WebGL makes one with a single layer an ordinary texture
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2Array),
      });
      let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
      });
      let group = self.bind(device, wgpu::BindingResource::TextureView(&view));
      TexWindow {
        bind,
        own,
        texture,
        group,
      }
    };
    self.texture_windows(len).into_iter().map(window).collect()
  }
}

/// Draws instances `range`: window by window where the shaders read them (instance indices then count from the window's
/// start), else in one call.
pub fn draw(
  pass: &mut wgpu::RenderPass<'_>,
  instances: &Instances,
  windows: Option<&Windows>,
  range: Range<u32>,
) -> u32 {
  let mut count = 0;
  let mut part = |bind: &Range<u32>, own: &Range<u32>, group: &wgpu::BindGroup| {
    let (start, end) = (range.start.max(own.start), range.end.min(own.end));
    if start >= end {
      return;
    }
    pass.set_bind_group(1, group, &[]);
    if let Some(buffer) = instances.buffer() {
      pass.set_vertex_buffer(0, buffer.slice(u64::from(bind.start) * SHAPE_BYTES..));
    }
    pass.draw(0..6, start - bind.start..end - bind.start);
    count += 1;
  };
  match (&instances.store, windows) {
    (Store::Textures(textures), _) => textures.iter().for_each(|w| part(&w.bind, &w.own, &w.group)),
    (_, Some(windows)) => windows.0.iter().for_each(|(bind, own, group)| part(bind, own, group)),
    (Store::Buffer(buffer), None) => {
      pass.set_vertex_buffer(0, buffer.slice(..));
      pass.draw(0..6, range);
      return 1;
    }
  }
  count
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::shape::CONTINUES;

  #[test]
  fn windows_tile_the_buffer_and_hold_every_neighbour() {
    // 256-byte alignment = 16 shapes; 100 shapes fit, so windows own 64 and bind 16 more on each side
    let windows = plan(300, 100 * SHAPE_BYTES, 256);
    let mut next = 0;
    for (bind, own) in &windows {
      assert_eq!(own.start, next);
      next = own.end;
      assert_eq!(u64::from(bind.start) * SHAPE_BYTES % 256, 0);
      assert!(u64::from(bind.end - bind.start) * SHAPE_BYTES <= 100 * SHAPE_BYTES);
      assert!(bind.start <= own.start.saturating_sub(NEIGHBOURS));
      assert!(bind.end >= (own.end + NEIGHBOURS).min(300));
    }
    assert_eq!(next, 300);
    assert_eq!(windows.len(), 5);
  }

  #[test]
  fn a_texture_has_room_for_every_instance_in_whole_rows() {
    assert_eq!(tex_size(0), [3, 1, 1]);
    assert_eq!(tex_size(1), [3, 1, 1]);
    assert_eq!(tex_size(512), [1536, 1, 1]);
    assert_eq!(tex_size(513), [1536, 2, 1]);
    assert_eq!(tex_size(4096), [1536, 8, 1]);
    assert_eq!(tex_size(4097), [1536, 8, 2]);
  }

  #[test]
  fn room_counts_what_fills_up_a_texture() {
    assert_eq!(tex_bytes(100), 100 * SHAPE_BYTES);
    assert_eq!(tex_bytes(4096), 4096 * SHAPE_BYTES);
    assert_eq!(tex_bytes(87_040), 22 * 4096 * SHAPE_BYTES);
    assert_eq!(room_bytes(None, 87_040), 87_040 * SHAPE_BYTES);
  }

  #[test]
  fn a_write_counts_every_layer_it_sends() {
    let shapes = vec![Shape::dot(oxnote_core::Point::ZERO, 1.0, [0.0; 4]); 87_040];
    for (len, at) in [
      (100, 0),
      (4096, 0),
      (4097, 0),
      (87_040, 0),
      (87_040, 700),
      (87_040, 86_000),
    ] {
      let mut sent = 0;
      let put = &mut |_: Rect, now: &[Shape]| sent += size_of_val(now) as u64;
      let told = fill_texture(tex_size(len)[1], len, at, &shapes[at as usize..len as usize], put);
      assert_eq!(told, sent, "{at}..{len}");
      if at == 0 {
        assert_eq!(told, tex_bytes(len), "{len}: the whole texture");
      }
    }
  }

  #[test]
  fn one_window_when_everything_fits() {
    // the synthetic large page: 2.49 M shapes (119 MB) under the 128 MiB default limit
    let n = 2_487_406;
    let windows = plan(n, 128 << 20, 256);
    assert_eq!(windows, vec![(0..n, 0..n)]);
    assert!(plan(0, 128 << 20, 256).is_empty());
  }

  #[test]
  fn links_count_segments_of_the_same_stroke() {
    let mut shapes = vec![Shape::dot(oxnote_core::Point::ZERO, 1.0, [0.0; 4]); 5];
    for s in &mut shapes[1..3] {
      s.kind |= CONTINUES;
    }
    link_strokes(&mut shapes);
    let links: Vec<u32> = shapes.iter().map(|s| s.kind >> 8).collect();
    assert_eq!(links, vec![2 << 8, 1 | 1 << 8, 2, 0, 0]);
    assert!(shapes.iter().all(|s| s.kind & 1 == crate::shape::KIND_CAPSULE));
  }
}
