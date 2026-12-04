//! Shared wgpu stroke renderer: instanced quads, one per line segment, plus a moving test pattern.

use std::time::Instant;

use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct Seg {
  pub a: [f32; 2],
  pub b: [f32; 2],
  pub color: [f32; 4],
  pub width: f32,
  pub _pad: [f32; 3],
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Uniforms {
  size: [f32; 2],
  _pad: [f32; 2],
}

const SHADER: &str = r#"
struct U { size: vec2<f32>, pad: vec2<f32> };
@group(0) @binding(0) var<uniform> u: U;

struct Seg {
  @location(0) a: vec2<f32>,
  @location(1) b: vec2<f32>,
  @location(2) color: vec4<f32>,
  @location(3) width: f32,
};
struct Out { @builtin(position) pos: vec4<f32>, @location(0) color: vec4<f32> };

@vertex
fn vs(@builtin(vertex_index) vi: u32, s: Seg) -> Out {
  var d = s.b - s.a;
  let len = length(d);
  if (len < 0.0001) { d = vec2<f32>(1.0, 0.0); } else { d = d / len; }
  let n = vec2<f32>(-d.y, d.x) * (s.width * 0.5);
  let e = d * (s.width * 0.5);
  var corners = array<vec2<f32>, 6>(
    vec2<f32>(0.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    vec2<f32>(0.0, -1.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0));
  let c = corners[vi];
  let p = mix(s.a - e, s.b + e, c.x) + n * c.y;
  var o: Out;
  o.pos = vec4<f32>(p.x / u.size.x * 2.0 - 1.0, 1.0 - p.y / u.size.y * 2.0, 0.0, 1.0);
  o.color = s.color;
  return o;
}

@fragment
fn fs(i: Out) -> @location(0) vec4<f32> { return i.color; }
"#;

pub struct Canvas {
  pipeline: wgpu::RenderPipeline,
  uniforms: wgpu::Buffer,
  bind_group: wgpu::BindGroup,
  instances: wgpu::Buffer,
  capacity: u64,
  /// Committed strokes (segments), grows with input.
  pub strokes: Vec<Seg>,
  last_point: Option<[f32; 2]>,
  pattern: Vec<Seg>,
  start: Instant,
  ts: Option<Timestamps>,
  pub last_gpu_ms: Option<f64>,
}

struct Timestamps {
  set: wgpu::QuerySet,
  resolve: wgpu::Buffer,
  read: wgpu::Buffer,
  period_ns: f32,
}

pub fn request_features(adapter: &wgpu::Adapter) -> wgpu::Features {
  adapter.features() & wgpu::Features::TIMESTAMP_QUERY
}

impl Canvas {
  pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
      label: Some("strokes"),
      source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("uniforms"),
      size: std::mem::size_of::<Uniforms>() as u64,
      usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
      mapped_at_creation: false,
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
      label: None,
      entries: &[wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::VERTEX,
        ty: wgpu::BindingType::Buffer {
          ty: wgpu::BufferBindingType::Uniform,
          has_dynamic_offset: false,
          min_binding_size: None,
        },
        count: None,
      }],
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: None,
      layout: &bgl,
      entries: &[wgpu::BindGroupEntry {
        binding: 0,
        resource: uniforms.as_entire_binding(),
      }],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
      label: None,
      bind_group_layouts: &[Some(&bgl)],
      ..Default::default()
    });
    let attrs = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32];
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
      label: Some("strokes"),
      layout: Some(&layout),
      vertex: wgpu::VertexState {
        module: &module,
        entry_point: Some("vs"),
        compilation_options: Default::default(),
        buffers: &[Some(wgpu::VertexBufferLayout {
          array_stride: std::mem::size_of::<Seg>() as u64,
          step_mode: wgpu::VertexStepMode::Instance,
          attributes: &attrs,
        })],
      },
      fragment: Some(wgpu::FragmentState {
        module: &module,
        entry_point: Some("fs"),
        compilation_options: Default::default(),
        targets: &[Some(wgpu::ColorTargetState {
          format,
          blend: Some(wgpu::BlendState::ALPHA_BLENDING),
          write_mask: wgpu::ColorWrites::ALL,
        })],
      }),
      primitive: wgpu::PrimitiveState::default(),
      depth_stencil: None,
      multisample: wgpu::MultisampleState::default(),
      multiview_mask: None,
      cache: None,
    });
    let capacity = 1 << 16;
    let instances = Self::make_instances(device, capacity);
    let ts = device
      .features()
      .contains(wgpu::Features::TIMESTAMP_QUERY)
      .then(|| Timestamps {
        set: device.create_query_set(&wgpu::QuerySetDescriptor {
          label: None,
          ty: wgpu::QueryType::Timestamp,
          count: 2,
        }),
        resolve: device.create_buffer(&wgpu::BufferDescriptor {
          label: None,
          size: 16,
          usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
          mapped_at_creation: false,
        }),
        read: device.create_buffer(&wgpu::BufferDescriptor {
          label: None,
          size: 16,
          usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
          mapped_at_creation: false,
        }),
        period_ns: queue.get_timestamp_period(),
      });
    let mut canvas = Self {
      pipeline,
      uniforms,
      bind_group,
      instances,
      capacity,
      strokes: Vec::new(),
      last_point: None,
      pattern: Vec::new(),
      start: Instant::now(),
      ts,
      last_gpu_ms: None,
    };
    canvas.seed(
      std::env::var("SPIKE_SEED_SEGMENTS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000),
    );
    canvas
  }

  fn make_instances(device: &wgpu::Device, capacity: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("instances"),
      size: capacity * std::mem::size_of::<Seg>() as u64,
      usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
      mapped_at_creation: false,
    })
  }

  /// Pre-fills the page with `n` segments of handwriting-like squiggles so the frame is not trivially empty.
  pub fn seed(&mut self, n: usize) {
    let mut x = 40.0f32;
    let mut y = 60.0f32;
    let mut prev = [x, y];
    for i in 0..n {
      let t = i as f32 * 0.35;
      x += 1.6;
      if x > 1800.0 {
        x = 40.0;
        y += 40.0;
        if y > 1000.0 {
          y = 60.0;
        }
        prev = [x, y];
      }
      let p = [x + (t * 1.7).sin() * 6.0, y + (t * 2.3).cos() * 10.0];
      self.strokes.push(seg(prev, p, [0.15, 0.2, 0.5, 1.0], 2.0));
      prev = p;
    }
  }

  pub fn pen_down(&mut self, p: [f32; 2]) {
    self.last_point = Some(p);
  }

  pub fn pen_move(&mut self, p: [f32; 2], pressure: f32) {
    if let Some(last) = self.last_point {
      self
        .strokes
        .push(seg(last, p, [0.85, 0.1, 0.1, 1.0], 1.0 + 5.0 * pressure));
    }
    self.last_point = Some(p);
  }

  pub fn pen_up(&mut self) {
    self.last_point = None;
  }

  fn update_pattern(&mut self, size: [f32; 2]) {
    let t = self.start.elapsed().as_secs_f32();
    self.pattern.clear();
    let (cx, cy) = (size[0] * 0.5, size[1] * 0.5);
    for i in 0..64 {
      let a = t * 2.0 + i as f32 * std::f32::consts::TAU / 64.0;
      let r0 = 30.0;
      let r1 = 30.0 + 0.2 * size[1].min(size[0]);
      self.pattern.push(seg(
        [cx + a.cos() * r0, cy + a.sin() * r0],
        [cx + a.cos() * r1, cy + a.sin() * r1],
        [0.1, 0.6, 0.2, 0.6],
        3.0,
      ));
    }
    // a bar sweeping left to right once per second makes tearing and dropped frames visible
    let x = (t.fract()) * size[0];
    self
      .pattern
      .push(seg([x, 0.0], [x, size[1]], [0.0, 0.0, 0.0, 1.0], 6.0));
  }

  /// Records the frame into `encoder`. `size` is the target size in physical pixels.
  pub fn encode(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    size: [u32; 2],
  ) {
    let sizef = [size[0] as f32, size[1] as f32];
    self.update_pattern(sizef);
    let total = (self.strokes.len() + self.pattern.len()) as u64;
    if total > self.capacity {
      self.capacity = total.next_power_of_two();
      self.instances = Self::make_instances(device, self.capacity);
    }
    // re-uploads everything each frame: worst case, a real renderer appends only new segments
    queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&self.strokes));
    queue.write_buffer(
      &self.instances,
      (self.strokes.len() * std::mem::size_of::<Seg>()) as u64,
      bytemuck::cast_slice(&self.pattern),
    );
    queue.write_buffer(
      &self.uniforms,
      0,
      bytemuck::bytes_of(&Uniforms {
        size: sizef,
        _pad: [0.0; 2],
      }),
    );
    {
      let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("strokes"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
          view,
          depth_slice: None,
          resolve_target: None,
          ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color {
              r: 0.98,
              g: 0.97,
              b: 0.92,
              a: 1.0,
            }),
            store: wgpu::StoreOp::Store,
          },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: self.ts.as_ref().map(|ts| wgpu::RenderPassTimestampWrites {
          query_set: &ts.set,
          beginning_of_pass_write_index: Some(0),
          end_of_pass_write_index: Some(1),
        }),
        occlusion_query_set: None,
        multiview_mask: None,
      });
      pass.set_pipeline(&self.pipeline);
      pass.set_bind_group(0, &self.bind_group, &[]);
      pass.set_vertex_buffer(0, self.instances.slice(..));
      pass.draw(0..6, 0..total as u32);
    }
    if let Some(ts) = &self.ts {
      encoder.resolve_query_set(&ts.set, 0..2, &ts.resolve, 0);
      encoder.copy_buffer_to_buffer(&ts.resolve, 0, &ts.read, 0, 16);
    }
  }

  /// Reads the GPU timestamps of the last submitted frame (blocks until the GPU is done with it).
  pub fn read_gpu_time(&mut self, device: &wgpu::Device) {
    let Some(ts) = &self.ts else { return };
    let slice = ts.read.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    {
      let data = slice.get_mapped_range().expect("mapped");
      let v: &[u64] = bytemuck::cast_slice(&data);
      self.last_gpu_ms = Some(v[1].wrapping_sub(v[0]) as f64 * ts.period_ns as f64 / 1e6);
    }
    ts.read.unmap();
  }

  pub fn segment_count(&self) -> usize {
    self.strokes.len() + self.pattern.len()
  }
}

fn seg(a: [f32; 2], b: [f32; 2], color: [f32; 4], width: f32) -> Seg {
  Seg {
    a,
    b,
    color,
    width,
    _pad: [0.0; 3],
  }
}
