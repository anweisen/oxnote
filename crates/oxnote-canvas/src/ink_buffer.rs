//! Instance buffers of a page that know whether they still hold what a prepared page put there, so a page prepared
//! again can go on with them. The buffer is private: a write that says nothing about the page withdraws the claim.

use std::cell::RefCell;
use std::ops::Range;

use crate::owners::{NEIGHBOURS, SHAPE_BYTES};
use crate::shape::Shape;

/// Instances sent at once of a buffer that is filled bit by bit: 48 KiB.
const CHUNK: u32 = 1024;
pub const CHUNK_BYTES: u64 = CHUNK as u64 * SHAPE_BYTES;

pub struct InkBuffer {
  buffer: wgpu::Buffer,
  /// [`crate::print`] of the instances it was made for, while every write so far was of those.
  print: Option<u64>,
  /// What the GPU does not have yet.
  waiting: RefCell<Option<Waiting>>,
}

/// All instances of a buffer until the last of them is sent.
struct Waiting {
  shapes: Vec<Shape>,
  /// Per [`CHUNK`].
  sent: Vec<bool>,
  /// The chunks before it are sent.
  next: usize,
}

impl Waiting {
  /// Sends the chunks in `chunks` that are not sent; returns the bytes.
  fn send(&mut self, queue: &wgpu::Queue, buffer: &wgpu::Buffer, chunks: Range<usize>) -> u64 {
    let mut bytes = 0;
    let mut from = chunks.start;
    while from < chunks.end {
      if self.sent[from] {
        from += 1;
        continue;
      }
      let run = self.sent[from..chunks.end].iter().take_while(|s| !**s).count();
      self.sent[from..from + run].fill(true);
      let at = from * CHUNK as usize;
      let shapes = &self.shapes[at..self.shapes.len().min(at + run * CHUNK as usize)];
      queue.write_buffer(buffer, at as u64 * SHAPE_BYTES, bytemuck::cast_slice(shapes));
      bytes += size_of_val(shapes) as u64;
      from += run;
    }
    while self.sent.get(self.next).is_some_and(|s| *s) {
      self.next += 1;
    }
    bytes
  }
}

impl InkBuffer {
  /// For `shapes`, whose fingerprint is `print`: sent as they are drawn ([`Self::need`]), the others when there is time
  /// ([`Self::fill`]).
  pub fn later(device: &wgpu::Device, shapes: Vec<Shape>, print: u64, extra: wgpu::BufferUsages) -> Self {
    let buffer = Self::empty(device, shapes.len() as u32, print, extra);
    let waiting = Waiting {
      sent: vec![false; shapes.len().div_ceil(CHUNK as usize)],
      shapes,
      next: 0,
    };
    Self {
      waiting: RefCell::new(Some(waiting)),
      ..buffer
    }
  }

  /// Sends what is missing to draw `range`, with what the shader reads around it; returns the bytes.
  pub fn need(&self, queue: &wgpu::Queue, range: &Range<u32>) -> u64 {
    let mut waiting = self.waiting.borrow_mut();
    let Some(w) = waiting.as_mut() else { return 0 };
    let first = range.start.saturating_sub(NEIGHBOURS) / CHUNK;
    let end = (range.end + NEIGHBOURS).div_ceil(CHUNK).min(w.sent.len() as u32);
    let bytes = w.send(queue, &self.buffer, first as usize..end as usize);
    waiting.take_if(|w| w.next == w.sent.len());
    bytes
  }

  /// Sends the next chunks that are missing, `most` of them; returns the bytes.
  pub fn fill(&self, queue: &wgpu::Queue, most: u64) -> u64 {
    let mut waiting = self.waiting.borrow_mut();
    let Some(w) = waiting.as_mut() else { return 0 };
    let (mut bytes, mut left) = (0, most as usize);
    while left > 0 && w.next < w.sent.len() {
      let missing = w.sent[w.next..].iter().take(left).take_while(|s| !**s).count();
      left -= missing;
      bytes += w.send(queue, &self.buffer, w.next..w.next + missing);
    }
    waiting.take_if(|w| w.next == w.sent.len());
    bytes
  }

  /// Bytes kept for instances the GPU does not have yet.
  pub fn waiting_bytes(&self) -> usize {
    let waiting = self.waiting.borrow();
    waiting.as_ref().map_or(0, |w| size_of_val(w.shapes.as_slice()))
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
      waiting: RefCell::new(None),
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
    if let Some(w) = self.waiting.borrow_mut().as_mut() {
      // sent later, that must not bring back what was there
      w.shapes[at as usize..][..shapes.len()].copy_from_slice(shapes);
    }
    queue.write_buffer(&self.buffer, u64::from(at) * SHAPE_BYTES, bytemuck::cast_slice(shapes));
  }
}
