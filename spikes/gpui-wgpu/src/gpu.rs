//! wgpu device setup, a surface-backed canvas and an offscreen readback canvas.

use std::time::Instant;

use crate::canvas::{self, Canvas};
use crate::stats::{self, Stats};

pub struct Gpu {
  pub instance: wgpu::Instance,
  pub adapter: wgpu::Adapter,
  pub device: wgpu::Device,
  pub queue: wgpu::Queue,
}

impl Gpu {
  pub fn new(instance: wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Self {
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
      power_preference: wgpu::PowerPreference::HighPerformance,
      compatible_surface: surface,
      force_fallback_adapter: false,
      apply_limit_buckets: false,
    }))
    .expect("no adapter");
    let info = adapter.get_info();
    eprintln!(
      "adapter: {} ({:?}, driver {})",
      info.name, info.backend, info.driver_info
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
      label: None,
      required_features: canvas::request_features(&adapter),
      ..Default::default()
    }))
    .expect("no device");
    Self {
      instance,
      adapter,
      device,
      queue,
    }
  }

  pub fn instance() -> wgpu::Instance {
    wgpu::Instance::new(wgpu::InstanceDescriptor {
      backends: stats::backends(),
      ..wgpu::InstanceDescriptor::new_without_display_handle()
    })
  }
}

/// A canvas drawn straight into a window surface.
pub struct SurfaceCanvas {
  pub gpu: Gpu,
  pub surface: wgpu::Surface<'static>,
  pub config: wgpu::SurfaceConfiguration,
  pub canvas: Canvas,
  /// Arrival times of input events not yet drawn.
  pub pending: Vec<Instant>,
  pub last_frame: Option<Instant>,
}

impl SurfaceCanvas {
  pub fn new(instance: wgpu::Instance, surface: wgpu::Surface<'static>, size: [u32; 2]) -> Self {
    let gpu = Gpu::new(instance, Some(&surface));
    let caps = surface.get_capabilities(&gpu.adapter);
    eprintln!(
      "present modes: {:?}, alpha: {:?}, formats: {:?}",
      caps.present_modes, caps.alpha_modes, caps.formats
    );
    let format = caps
      .formats
      .iter()
      .copied()
      .find(|f| !f.is_srgb())
      .unwrap_or(caps.formats[0]);
    let mut present_mode = stats::present_mode();
    if !caps.present_modes.contains(&present_mode) {
      eprintln!("present mode {present_mode:?} unsupported, using Fifo");
      present_mode = wgpu::PresentMode::Fifo;
    }
    let config = wgpu::SurfaceConfiguration {
      usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
      format,
      width: size[0].max(1),
      height: size[1].max(1),
      present_mode,
      desired_maximum_frame_latency: stats::env_u64("SPIKE_FRAME_LATENCY", 2) as u32,
      alpha_mode: caps.alpha_modes[0],
      view_formats: vec![],
      color_space: wgpu::SurfaceColorSpace::Auto,
    };
    surface.configure(&gpu.device, &config);
    let canvas = Canvas::new(&gpu.device, &gpu.queue, format);
    Self {
      gpu,
      surface,
      config,
      canvas,
      pending: Vec::new(),
      last_frame: None,
    }
  }

  pub fn resize(&mut self, size: [u32; 2]) {
    let size = [size[0].max(1), size[1].max(1)];
    if size != [self.config.width, self.config.height] {
      self.config.width = size[0];
      self.config.height = size[1];
      self.surface.configure(&self.gpu.device, &self.config);
    }
  }

  pub fn render(&mut self, stats: &mut Stats) {
    let t0 = Instant::now();
    if let Some(last) = self.last_frame.replace(t0) {
      stats.ms("frame_interval", t0 - last);
    }
    let frame = match self.surface.get_current_texture() {
      wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
      other => {
        eprintln!("get_current_texture: {other:?}");
        self.surface.configure(&self.gpu.device, &self.config);
        return;
      }
    };
    let t_acquired = Instant::now();
    let view = frame.texture.create_view(&Default::default());
    let mut enc = self.gpu.device.create_command_encoder(&Default::default());
    self.canvas.encode(
      &self.gpu.device,
      &self.gpu.queue,
      &mut enc,
      &view,
      [self.config.width, self.config.height],
    );
    self.gpu.queue.submit([enc.finish()]);
    let t_submit = Instant::now();
    self.gpu.queue.present(frame);
    let t_present = Instant::now();
    stats.ms("acquire_wait", t_acquired - t0);
    stats.ms("encode_submit", t_submit - t_acquired);
    stats.ms("present_call", t_present - t_submit);
    stats.ms("cpu_frame", t_present - t0);
    for t in self.pending.drain(..) {
      stats.ms("input_to_present", t_present - t);
    }
    if std::env::var("SPIKE_GPU_TIME").is_ok() {
      self.canvas.read_gpu_time(&self.gpu.device);
      if let Some(g) = self.canvas.last_gpu_ms {
        stats.val("gpu_pass", g);
      }
    }
  }
}

/// A canvas rendered offscreen and copied back to the CPU (approach B).
pub struct Readback {
  pub gpu: Gpu,
  pub canvas: Canvas,
  texture: Option<(wgpu::Texture, wgpu::Buffer, [u32; 2], u32)>,
}

pub const READBACK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

impl Readback {
  pub fn new() -> Self {
    let gpu = Gpu::new(Gpu::instance(), None);
    let canvas = Canvas::new(&gpu.device, &gpu.queue, READBACK_FORMAT);
    Self {
      gpu,
      canvas,
      texture: None,
    }
  }

  /// Renders a frame and returns tightly packed BGRA rows.
  pub fn render(&mut self, size: [u32; 2], stats: &mut Stats) -> Vec<u8> {
    let size = [size[0].max(1), size[1].max(1)];
    if self.texture.as_ref().is_none_or(|t| t.2 != size) {
      let texture = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("offscreen"),
        size: wgpu::Extent3d {
          width: size[0],
          height: size[1],
          depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: READBACK_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
      });
      let row = (size[0] * 4).div_ceil(256) * 256;
      let buffer = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: (row * size[1]) as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
      });
      self.texture = Some((texture, buffer, size, row));
    }
    let (texture, buffer, _, row) = self.texture.as_ref().unwrap();
    let t0 = Instant::now();
    let view = texture.create_view(&Default::default());
    let mut enc = self.gpu.device.create_command_encoder(&Default::default());
    self
      .canvas
      .encode(&self.gpu.device, &self.gpu.queue, &mut enc, &view, size);
    enc.copy_texture_to_buffer(
      texture.as_image_copy(),
      wgpu::TexelCopyBufferInfo {
        buffer,
        layout: wgpu::TexelCopyBufferLayout {
          offset: 0,
          bytes_per_row: Some(*row),
          rows_per_image: None,
        },
      },
      wgpu::Extent3d {
        width: size[0],
        height: size[1],
        depth_or_array_layers: 1,
      },
    );
    self.gpu.queue.submit([enc.finish()]);
    let t_submit = Instant::now();
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = self.gpu.device.poll(wgpu::PollType::wait_indefinitely());
    let t_mapped = Instant::now();
    let mut out = Vec::with_capacity((size[0] * size[1] * 4) as usize);
    {
      let data = slice.get_mapped_range().expect("mapped");
      for y in 0..size[1] {
        let start = (y * row) as usize;
        out.extend_from_slice(&data[start..start + (size[0] * 4) as usize]);
      }
    }
    buffer.unmap();
    let t_copied = Instant::now();
    stats.ms("rb_encode_submit", t_submit - t0);
    stats.ms("rb_gpu_wait_map", t_mapped - t_submit);
    stats.ms("rb_cpu_copy", t_copied - t_mapped);
    stats.ms("rb_total", t_copied - t0);
    out
  }
}

impl Default for Readback {
  fn default() -> Self {
    Self::new()
  }
}
