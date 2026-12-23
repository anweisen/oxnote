//! Instance buffers of a page that know whether they still hold what a prepared page put there, so a page prepared
//! again can go on with them. The buffer is private: a write that says nothing about the page withdraws the claim.

use wgpu::util::DeviceExt;

use crate::owners::SHAPE_BYTES;
use crate::shape::Shape;

pub struct InkBuffer {
  buffer: wgpu::Buffer,
  /// [`crate::print`] of the instances it was made for, while every write so far was of those.
  print: Option<u64>,
}

impl InkBuffer {
  /// Holding `shapes`, whose fingerprint is `print`.
  pub fn filled(device: &wgpu::Device, shapes: &[Shape], print: u64, extra: wgpu::BufferUsages) -> Self {
    let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
      label: Some("oxnote shapes"),
      contents: bytemuck::cast_slice(shapes),
      usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | extra,
    });
    Self {
      buffer,
      print: Some(print),
    }
  }

  /// With room for `len` instances of fingerprint `print`, which [`Self::write_own`] puts in.
  pub fn empty(device: &wgpu::Device, len: u32, print: u64, extra: wgpu::BufferUsages) -> Self {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("oxnote ink tile"),
      size: u64::from(len) * SHAPE_BYTES,
      usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | extra,
      mapped_at_creation: false,
    });
    Self {
      buffer,
      print: Some(print),
    }
  }

  /// Holding `shapes`, with room for `room` in all.
  pub fn roomy(
    (device, queue): (&wgpu::Device, &wgpu::Queue),
    shapes: &[Shape],
    room: usize,
    print: u64,
    extra: wgpu::BufferUsages,
  ) -> Self {
    let buffer = Self::empty(device, room.max(shapes.len()) as u32, print, extra);
    buffer.write_own(queue, 0, shapes);
    buffer
  }

  /// Whether everything written so far is part of the instances with fingerprint `print`.
  pub fn holds(&self, print: u64) -> bool {
    self.print == Some(print)
  }

  pub fn len(&self) -> u32 {
    (self.bytes() / SHAPE_BYTES) as u32
  }

  pub fn bytes(&self) -> u64 {
    self.buffer.size()
  }

  /// To draw from; writes go through the methods below.
  pub fn drawn(&self) -> &wgpu::Buffer {
    &self.buffer
  }

  /// Overwrites instances from `at` on: from now on it holds something else than the prepared page.
  pub fn write(&mut self, queue: &wgpu::Queue, at: u32, shapes: &[Shape]) {
    self.print = None;
    self.write_own(queue, at, shapes);
  }

  /// Writes what the fingerprint stands for, or placeholders of pictures, whose state the page keeps (`marks`).
  pub fn write_own(&self, queue: &wgpu::Queue, at: u32, shapes: &[Shape]) {
    queue.write_buffer(&self.buffer, u64::from(at) * SHAPE_BYTES, bytemuck::cast_slice(shapes));
  }
}
