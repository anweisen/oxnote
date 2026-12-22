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
