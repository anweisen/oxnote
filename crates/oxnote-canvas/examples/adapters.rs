//! Lists the GPU adapters wgpu finds: `cargo run -p oxnote-canvas --example adapters`.

fn main() {
  let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
    backends: wgpu::Backends::all(),
    ..wgpu::InstanceDescriptor::new_without_display_handle()
  });
  for a in pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all())) {
    println!("{:?}", a.get_info());
  }
}
