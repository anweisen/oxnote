//! wgpu device setup shared by the hosts.

use anyhow::{Context, Result};

pub struct Gpu {
  // surface capabilities, only the Windows child window host has a surface
  #[cfg_attr(not(windows), allow(dead_code))]
  pub adapter: wgpu::Adapter,
  pub device: wgpu::Device,
  pub queue: wgpu::Queue,
}

pub fn instance(backends: wgpu::Backends) -> wgpu::Instance {
  let mut desc = wgpu::InstanceDescriptor {
    backends,
    ..wgpu::InstanceDescriptor::new_without_display_handle()
  };
  // a swapchain made for the HWND itself is stretched to it whenever their sizes differ
  desc.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
  // the host asks the waitable object itself, without blocking
  desc.backend_options.dx12.latency_waitable_object = wgpu::Dx12UseFrameLatencyWaitableObject::DontWait;
  wgpu::Instance::new(desc)
}

/// Bytes of GPU memory taken at once.
const MEMORY_BLOCK: u64 = 16 * 1024 * 1024;

impl Gpu {
  pub fn new(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<Self> {
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
      power_preference: wgpu::PowerPreference::HighPerformance,
      compatible_surface: surface,
      force_fallback_adapter: false,
      apply_limit_buckets: false,
    }))
    .context("no GPU adapter")?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
      required_features: oxnote_canvas::GpuTimer::features(&adapter),
      // the driver clears a new block at its first use, 5 ms for 32 MiB: a frame waits for that, also where a worker
      // does it at the same time (the default blocks have 128 MiB)
      memory_hints: wgpu::MemoryHints::Manual {
        suballocated_device_memory_block_size: MEMORY_BLOCK..MEMORY_BLOCK,
      },
      ..Default::default()
    }))
    .context("no GPU device")?;
    Ok(Self { adapter, device, queue })
  }

  /// The GPU as traces name it.
  pub fn describe(&self) -> serde_json::Value {
    let info = self.device.adapter_info();
    serde_json::json!({
      "adapter": info.name,
      "backend": format!("{:?}", info.backend),
      "device_type": format!("{:?}", info.device_type),
      "driver": info.driver_info,
    })
  }

  pub fn wait(&self) {
    let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn gpu_memory_grows_in_small_blocks() {
    let Ok(gpu) = Gpu::new(&instance(wgpu::Backends::PRIMARY), None) else {
      let required = std::env::var("OXNOTE_REQUIRE_GPU").is_ok_and(|v| v == "1");
      assert!(!required, "OXNOTE_REQUIRE_GPU=1 but no GPU");
      return;
    };
    let size = wgpu::Extent3d {
      width: 1024,
      height: 1024,
      depth_or_array_layers: 1,
    };
    let pixels = vec![255; 4 << 20];
    let mut tiles = Vec::new();
    let mut reserved = 0;
    for n in 0..40 {
      let tile = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
      });
      let layout = wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(4096),
        rows_per_image: None,
      };
      gpu.queue.write_texture(tile.as_image_copy(), &pixels, layout, size);
      gpu.queue.submit([]);
      tiles.push(tile);
      // Metal has no report
      let Some(report) = gpu.device.generate_allocator_report() else {
        return;
      };
      let grown = report.total_reserved_bytes.saturating_sub(reserved) >> 20;
      // a 16 MiB block for the tile and one for its upload
      assert!(grown <= 32, "tile {n} took {grown} MiB at once");
      reserved = report.total_reserved_bytes;
    }
  }
}
