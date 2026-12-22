use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const FEATURES: wgpu::Features = wgpu::Features::TIMESTAMP_QUERY.union(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);

const IDLE: u8 = 0;
const WAITING: u8 = 1;
const READY: u8 = 2;

/// GPU time of one frame at a time, read back without waiting: a frame that starts while the one before is still
/// being read is not measured.
pub struct GpuTimer {
  queries: wgpu::QuerySet,
  resolved: wgpu::Buffer,
  read: wgpu::Buffer,
  ns_per_tick: f32,
  state: Arc<AtomicU8>,
  measuring: bool,
}

impl GpuTimer {
  /// The features `adapter` has that [`Self::new`] needs; request them with the device.
  pub fn features(adapter: &wgpu::Adapter) -> wgpu::Features {
    match adapter.features().contains(FEATURES) {
      true => FEATURES,
      false => wgpu::Features::empty(),
    }
  }

  pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
    if !device.features().contains(FEATURES) {
      return None;
    }
    let buffer = |usage| {
      device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("oxnote gpu timer"),
        size: 16,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
      })
    };
    Some(Self {
      queries: device.create_query_set(&wgpu::QuerySetDescriptor {
        label: Some("oxnote gpu timer"),
        ty: wgpu::QueryType::Timestamp,
        count: 2,
      }),
      resolved: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
      read: buffer(wgpu::BufferUsages::MAP_READ),
      ns_per_tick: queue.get_timestamp_period(),
      state: Arc::new(AtomicU8::new(IDLE)),
      measuring: false,
    })
  }

  /// The last measured frame in ms, once.
  pub fn take(&mut self) -> Option<f32> {
    if self.state.load(Ordering::Acquire) != READY {
      return None;
    }
    let ticks: [u64; 2] = {
      let data = self.read.slice(..).get_mapped_range().ok()?;
      bytemuck::pod_read_unaligned(&data)
    };
    self.read.unmap();
    self.state.store(IDLE, Ordering::Release);
    Some(ticks[1].saturating_sub(ticks[0]) as f32 * self.ns_per_tick / 1e6)
  }

  pub fn start(&mut self, encoder: &mut wgpu::CommandEncoder) {
    self.measuring = self.state.load(Ordering::Acquire) == IDLE;
    if self.measuring {
      encoder.write_timestamp(&self.queries, 0);
    }
  }

  pub fn stop(&mut self, encoder: &mut wgpu::CommandEncoder) {
    if self.measuring {
      encoder.write_timestamp(&self.queries, 1);
      encoder.resolve_query_set(&self.queries, 0..2, &self.resolved, 0);
      encoder.copy_buffer_to_buffer(&self.resolved, 0, &self.read, 0, 16);
    }
  }

  pub fn submitted(&mut self) {
    if !std::mem::take(&mut self.measuring) {
      return;
    }
    self.state.store(WAITING, Ordering::Release);
    let state = self.state.clone();
    self.read.slice(..).map_async(wgpu::MapMode::Read, move |done| {
      state.store(if done.is_ok() { READY } else { IDLE }, Ordering::Release);
    });
  }
}
