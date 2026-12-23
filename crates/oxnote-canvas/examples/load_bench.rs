//! What loading pictures and tiles costs: decoding image files at each tier, and copying textures to the GPU on the
//! calling thread. `cargo run --release -p oxnote-canvas --example load_bench -- <image file>...`

use std::time::Instant;

use oxnote_canvas::{decode_image, image_size};

fn main() {
  for side in [256u32, 512, 1024, 2048, 4096] {
    let (mut total, mut n, mut bytes) = (0.0, 0, 0);
    for path in std::env::args().skip(1) {
      let file = std::fs::read(&path).expect("read");
      if side == 256 {
        println!("{:?}, {} KiB", image_size(&file), file.len() / 1024);
      }
      let t = Instant::now();
      if let Some(d) = decode_image(&file, side, false) {
        total += t.elapsed().as_secs_f64() * 1e3;
        bytes += d.bytes();
        n += 1;
      }
    }
    let n = f64::from(n.max(1));
    println!(
      "side {side}: {:.1} ms, {:.1} MiB each",
      total / n,
      bytes as f64 / n / 1048576.0
    );
  }
  let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
  let adapter = pollster::block_on(instance.request_adapter(&Default::default())).expect("adapter");
  let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).expect("device");
  println!("upload on {}", adapter.get_info().name);
  for (side, count) in [(512u32, 1), (512, 8), (1024, 1), (1024, 2), (1024, 4)] {
    let pixels = vec![200u8; (side * side * 4) as usize];
    let mut times = Vec::new();
    for _ in 0..60 {
      let t = Instant::now();
      for _ in 0..count {
        let size = wgpu::Extent3d {
          width: side,
          height: side,
          depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
          label: None,
          size,
          mip_level_count: 1,
          sample_count: 1,
          dimension: wgpu::TextureDimension::D2,
          format: wgpu::TextureFormat::Rgba8Unorm,
          usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
          texture_binding_view_dimension: None,
          view_formats: &[],
        });
        let layout = wgpu::TexelCopyBufferLayout {
          offset: 0,
          bytes_per_row: Some(4 * side),
          rows_per_image: Some(side),
        };
        queue.write_texture(texture.as_image_copy(), &pixels, layout, size);
      }
      queue.submit([]);
      times.push(t.elapsed().as_secs_f64() * 1e3);
      let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }
    times.sort_by(f64::total_cmp);
    println!(
      "  {count} x {side} px: p50 {:.2} ms, p95 {:.2} ms",
      times[30], times[57]
    );
  }
}
