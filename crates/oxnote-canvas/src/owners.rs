//! Per-stroke coverage for thin and translucent ink (`shaders/owners.wgsl`): the fragment shader reads neighbouring
//! segments of a stroke from the instance buffer, bound as storage in windows the device can bind.

use std::num::NonZeroU64;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::shape::{SAME_GROUP, Shape};

pub const SHAPE_BYTES: u64 = std::mem::size_of::<Shape>() as u64;
/// Neighbours the shader reads on each side (`NEIGHBOURS` in owners.wgsl).
pub const NEIGHBOURS: u32 = 8;

/// Stores in `Shape::kind`, above the kind's own byte, how many segments of the same stroke come before (bits 8-15)
/// and after (bits 16-23), each at most 255, for the shader's check against neighbouring segments.
pub fn link_strokes(shapes: &mut [Shape]) {
  let mut start = 0;
  while start < shapes.len() {
    let mut end = start + 1;
    while end < shapes.len() && shapes[end].group == SAME_GROUP {
      end += 1;
    }
    for (i, s) in shapes[start..end].iter_mut().enumerate() {
      let (back, ahead) = (i.min(255) as u32, (end - start - 1 - i).min(255) as u32);
      s.kind = (s.kind & 0xff) | (back | ahead << 8) << 8;
    }
    start = end;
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

/// Device support: the bind group layout and the binding limits.
pub struct Owners {
  pub layout: wgpu::BindGroupLayout,
  max_bytes: u64,
  device_max_bytes: u64,
  align: u64,
  /// Bind groups created so far.
  built: AtomicU64,
}

impl Owners {
  /// `None` where fragment shaders cannot read storage buffers (WebGL); ink then draws without per-stroke coverage.
  pub fn new(device: &wgpu::Device) -> Option<Self> {
    let limits = device.limits();
    if limits.max_storage_buffers_per_shader_stage == 0 {
      return None;
    }
    let max_bytes = limits.max_storage_buffer_binding_size;
    let align = u64::from(limits.min_storage_buffer_offset_alignment);
    if max_bytes < 64 * SHAPE_BYTES * align.max(1) {
      return None;
    }
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
      label: Some("oxnote strokes"),
      entries: &[wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
          ty: wgpu::BufferBindingType::Storage { read_only: true },
          has_dynamic_offset: false,
          min_binding_size: None,
        },
        count: None,
      }],
    });
    Some(Self {
      layout,
      max_bytes,
      device_max_bytes: max_bytes,
      align,
      built: AtomicU64::new(0),
    })
  }

  /// Binds at most `bytes` per window (never more than the device allows), so tests reach the multi-window path.
  pub fn set_max_bytes(&mut self, bytes: u64) {
    self.max_bytes = bytes.min(self.device_max_bytes);
  }

  pub fn bind_groups_built(&self) -> u64 {
    self.built.load(Ordering::Relaxed)
  }

  /// Windows over the first `n` instances of `buffer`.
  pub fn windows(&self, device: &wgpu::Device, buffer: &wgpu::Buffer, n: u32) -> Windows {
    Windows(
      plan(n, self.max_bytes, self.align)
        .into_iter()
        .map(|(bind, own)| {
          self.built.fetch_add(1, Ordering::Relaxed);
          let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("oxnote strokes"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry {
              binding: 0,
              resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer,
                offset: u64::from(bind.start) * SHAPE_BYTES,
                size: NonZeroU64::new(u64::from(bind.end - bind.start) * SHAPE_BYTES),
              }),
            }],
          });
          (bind, own, group)
        })
        .collect(),
    )
  }
}

/// Draws instances `range` of `buffer`: window by window where the device reads storage (instance indices then count
/// from the window's start), else in one call.
pub fn draw(
  pass: &mut wgpu::RenderPass<'_>,
  buffer: &wgpu::Buffer,
  windows: Option<&Windows>,
  range: Range<u32>,
) -> u32 {
  let Some(windows) = windows else {
    pass.set_vertex_buffer(0, buffer.slice(..));
    pass.draw(0..6, range);
    return 1;
  };
  let mut count = 0;
  for (bind, own, group) in &windows.0 {
    let (start, end) = (range.start.max(own.start), range.end.min(own.end));
    if start >= end {
      continue;
    }
    pass.set_bind_group(1, group, &[]);
    pass.set_vertex_buffer(0, buffer.slice(u64::from(bind.start) * SHAPE_BYTES..));
    pass.draw(0..6, start - bind.start..end - bind.start);
    count += 1;
  }
  count
}

#[cfg(test)]
mod tests {
  use super::*;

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
      s.group = SAME_GROUP;
    }
    link_strokes(&mut shapes);
    let links: Vec<u32> = shapes.iter().map(|s| s.kind >> 8).collect();
    assert_eq!(links, vec![2 << 8, 1 | 1 << 8, 2, 0, 0]);
    assert!(shapes.iter().all(|s| s.kind & 0xff == crate::shape::KIND_CAPSULE));
  }
}
