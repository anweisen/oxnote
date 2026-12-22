//! GPU side: pipelines, per-page buffers and textures, and the frame.

use bytemuck::{Pod, Zeroable};
use glyphon::{Cache, ColorMode, Resolution, SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport};
use std::collections::{HashMap, VecDeque};

use oxnote_core::{ContentHash, Point};
use wgpu::util::DeviceExt;

use crate::background::{self, LineRect};
use crate::detail::{self, LEVELS};
use crate::fonts::Fonts;
use crate::images::{Decoded, ImageKey};
use crate::ink_tiles::{DEFAULT_INK_GPU_BUDGET, DEFAULT_INK_UPLOAD_BUDGET, InkTileCache, uploads_within};
use crate::owners::{self, Owners, SHAPE_BYTES, Windows};
use crate::pdf::{PdfTileKey, TileCache};
use crate::preview::{Mark, Preview};
use crate::scene::{Cmd, Scene, StrokeShapes, visible_runs};
use crate::shape::Shape;
use crate::view::View;

const COMMON: &str = include_str!("shaders/common.wgsl");
const HIGHLIGHTER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Uniforms {
  size: [f32; 2],
  origin: [f32; 2],
  k: f32,
  linear: f32,
  _pad: [f32; 2],
}

/// Page shape draws in the last frame. Excludes overlays and the separate highlighter pass.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShapeStats {
  pub level: usize,
  pub draws: u32,
  pub instances: u64,
  pub fallback_instances: u64,
  pub tile_upload_bytes: u64,
}

impl ShapeStats {
  fn draw(
    &mut self,
    pass: &mut wgpu::RenderPass<'_>,
    buffer: &wgpu::Buffer,
    windows: Option<&owners::Windows>,
    range: std::ops::Range<u32>,
  ) {
    self.instances += range.len() as u64;
    self.draws += owners::draw(pass, buffer, windows, range);
  }
}

pub struct Renderer {
  pub shape_stats: ShapeStats,
  /// The tip of a hovering pointer, drawn last.
  pub preview: Option<Preview>,
  format: wgpu::TextureFormat,
  uniforms: wgpu::Buffer,
  uniform_group: wgpu::BindGroup,
  /// The uniforms with the origin shifted by `lift_offset`, for the lifted strokes.
  lift_uniforms: wgpu::Buffer,
  lift_group: wgpu::BindGroup,
  lift_offset: Point,
  /// Uniforms of the last frame.
  last_uniforms: Option<Uniforms>,
  background: wgpu::RenderPipeline,
  shapes: wgpu::RenderPipeline,
  highlighter: wgpu::RenderPipeline,
  images: wgpu::RenderPipeline,
  image_layout: wgpu::BindGroupLayout,
  sampler: wgpu::Sampler,
  composite: wgpu::RenderPipeline,
  /// The highlighter layer over a PDF page, whose tiles are opaque.
  multiply: wgpu::RenderPipeline,
  /// Empties the highlighter layer where a PDF page hides it.
  clear: wgpu::RenderPipeline,
  composite_layout: wgpu::BindGroupLayout,
  /// Copies the page cache to the target: `composite.wgsl` without blending.
  blit: wgpu::RenderPipeline,
  /// The page as last rendered, below the overlays.
  cache: Option<PageCache>,
  /// Bumped by every change to what the page draws; part of the cache key.
  generation: u64,
  /// Frames that rendered the page instead of drawing it from the cache.
  page_renders: u64,
  /// `None` where fragment shaders cannot read storage buffers: ink then blends every segment.
  owners: Option<Owners>,
  /// Test hook: draw this level of detail whatever the zoom.
  forced_level: Option<usize>,
  /// Highlighter layer and its bind group, sized to the last view.
  layer: Option<(wgpu::Texture, wgpu::BindGroup, (u32, u32))>,
  atlas: TextAtlas,
  viewport: Viewport,
  text: Vec<TextRenderer>,
  swash: SwashCache,
  page: Option<PageGpu>,
  overlay: Overlay,
  marks: wgpu::RenderPipeline,
  mark: Dynamic,
  pub pdf_tiles: TileCache<wgpu::BindGroup>,
  pdf_quads: Dynamic,
  /// Background lines of the last frame.
  lines: Dynamic,
  /// Decoded images of the current page not uploaded yet, by texture index.
  pending_images: Vec<(usize, Decoded)>,
  /// Budget of uploaded full-detail ink tiles.
  ink_budget: u64,
  /// Ink tile bytes uploaded per frame.
  pub ink_upload_budget: u64,
  /// The last frame drew a visible tile at a coarser level: it was not uploaded yet.
  ink_missing: bool,
  /// Images loaded on demand, by content and decode side; kept across pages.
  pub image_gpu: ImageGpuCache,
  /// Decoded images the host delivered ([`crate::Canvas::set_image`]), uploaded a few per frame.
  pub pending_image_uploads: VecDeque<(ImageKey, Decoded)>,
}

/// Text renderers kept however few text batches a page has.
const MIN_TEXT_RENDERERS: usize = 4;

/// GPU memory for images loaded on demand by default: the least recently drawn beyond it are dropped.
pub const DEFAULT_IMAGE_GPU_BUDGET: u64 = 64 * 1024 * 1024;

/// Textures of images loaded on demand, least recently drawn dropped beyond `budget`; images drawn in the current
/// frame stay even above it.
pub struct ImageGpuCache {
  entries: HashMap<ImageKey, GpuImage>,
  bytes: u64,
  pub budget: u64,
  frame: u64,
}

struct GpuImage {
  group: wgpu::BindGroup,
  bytes: u64,
  used: u64,
}

impl Default for ImageGpuCache {
  fn default() -> Self {
    Self {
      entries: HashMap::new(),
      bytes: 0,
      budget: DEFAULT_IMAGE_GPU_BUDGET,
      frame: 0,
    }
  }
}

impl ImageGpuCache {
  pub fn begin_frame(&mut self) {
    self.frame += 1;
  }

  pub fn contains(&self, key: &ImageKey) -> bool {
    self.entries.contains_key(key)
  }

  pub fn bytes_of(&self, key: &ImageKey) -> Option<u64> {
    Some(self.entries.get(key)?.bytes)
  }

  /// Keeps `key` through this frame's eviction, as if drawn.
  pub fn keep(&mut self, key: &ImageKey) {
    if let Some(e) = self.entries.get_mut(key) {
      e.used = self.frame;
    }
  }

  /// The resident decode of `hash` to draw for `side`: the smallest at least that large, else the largest. With
  /// `draw` it counts as drawn in this frame.
  pub fn best(&mut self, hash: &ContentHash, side: u32, draw: bool) -> Option<ImageKey> {
    let sides = self.entries.keys().filter(|k| k.hash == *hash).map(|k| k.max_side);
    let side = sides.clone().filter(|s| *s >= side).min().or_else(|| sides.max())?;
    let key = ImageKey {
      hash: *hash,
      max_side: side,
    };
    if draw {
      self.entries.get_mut(&key).expect("resident").used = self.frame;
    }
    Some(key)
  }

  fn insert(&mut self, key: ImageKey, group: wgpu::BindGroup, bytes: u64) {
    if let Some(old) = self.entries.insert(
      key,
      GpuImage {
        group,
        bytes,
        used: self.frame,
      },
    ) {
      self.bytes -= old.bytes;
    }
    self.bytes += bytes;
  }

  /// Drops the least recently drawn images until within the budget, never one drawn in the current frame.
  pub fn evict(&mut self) {
    if self.bytes <= self.budget {
      return;
    }
    let mut old: Vec<_> = self
      .entries
      .iter()
      .filter(|(_, e)| e.used != self.frame)
      .map(|(k, e)| (e.used, *k))
      .collect();
    old.sort_unstable_by_key(|(used, _)| *used);
    for (_, key) in old {
      if self.bytes <= self.budget {
        break;
      }
      let e = self.entries.remove(&key).expect("resident");
      self.bytes -= e.bytes;
    }
  }

  pub fn bytes(&self) -> u64 {
    self.bytes
  }
}

/// What the placeholder after an on-demand image shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageMark {
  /// The image (or a smaller decode of it) draws.
  Hidden,
  Loading,
  Failed,
}

/// Offscreen copy of everything below the overlays (`delta`, `wet`), at the target's size and format.
struct PageCache {
  texture: wgpu::Texture,
  group: wgpu::BindGroup,
  size: (u32, u32),
  /// What the texture holds: the view and generation it was rendered for, `None` when it must not be reused.
  key: Option<(View, u64)>,
}

/// Instances of one level of detail with their storage windows, built the first time the level is drawn.
struct LevelGpu {
  shapes: Option<wgpu::Buffer>,
  len: u32,
  /// `None` until drawn, and always without `Renderer::owners`.
  windows: Option<Windows>,
}

/// Static per-page data, uploaded on `set_page`.
struct PageGpu {
  motion_tolerance: Option<f32>,
  /// Ink and other shapes per level of detail.
  levels: [LevelGpu; LEVELS],
  /// Highlighter ink, full detail only.
  highlighter: Option<wgpu::Buffer>,
  highlighter_len: u32,
  quads: Option<wgpu::Buffer>,
  /// `None` until uploaded.
  textures: Vec<Option<wgpu::BindGroup>>,
  /// Total RGBA bytes (including mips) of uploaded textures in `textures`.
  image_bytes: u64,
  /// Full-detail ink tiles of a tiled page, uploaded while in view.
  tiles: InkTileCache<TileGpu>,
  /// Per `Scene::images` entry, what its placeholder shapes hold on the GPU (uploaded: `Failed`).
  marks: Vec<ImageMark>,
}

struct TileGpu {
  shapes: wgpu::Buffer,
  windows: Option<Windows>,
}

impl PageGpu {
  /// The buffer holding a stroke's instances at `level` and its length: highlighters at level 0 only, full detail of
  /// a tiled stroke in its tile while uploaded.
  fn buffer(&self, highlighter: bool, level: usize, tile: Option<u32>) -> Option<(&wgpu::Buffer, u32)> {
    if let Some(t) = tile {
      return self
        .tiles
        .get(t)
        .map(|g| (&g.shapes, (g.shapes.size() / SHAPE_BYTES) as u32));
    }
    if highlighter {
      return self
        .highlighter
        .as_ref()
        .filter(|_| level == 0)
        .map(|b| (b, self.highlighter_len));
    }
    let l = &self.levels[level];
    l.shapes.as_ref().map(|b| (b, l.len))
  }
}

/// Byte offset of instance `i`.
fn at(i: u32) -> u64 {
  u64::from(i) * SHAPE_BYTES
}

/// `view`'s visible rectangle grown by the farthest a shape's quad reaches past its bounds (antialiasing, hairline
/// minimum): what a frame cannot skip.
fn cull_rect(view: &View) -> oxnote_core::Rect {
  let margin = 2.0 / view.px_per_pt();
  let v = view.visible();
  oxnote_core::Rect::new(
    v.origin.x - margin,
    v.origin.y - margin,
    v.size.width + 2.0 * margin,
    v.size.height + 2.0 * margin,
  )
}

/// The target pixels `rect` covers as x, y, width, height; `None` if it is out of view.
fn pixel_rect(view: &View, rect: oxnote_core::Rect) -> Option<[u32; 4]> {
  let a = view.to_px(rect.origin);
  let b = view.to_px(oxnote_core::Point::new(rect.right(), rect.bottom()));
  let clip = |v: f32, max: u32| (v.max(0.0) as u32).min(max);
  let (x0, y0) = (clip(a.x.round(), view.size_px.0), clip(a.y.round(), view.size_px.1));
  let (x1, y1) = (clip(b.x.round(), view.size_px.0), clip(b.y.round(), view.size_px.1));
  (x1 > x0 && y1 > y0).then(|| [x0, y0, x1 - x0, y1 - y0])
}

/// Instances that change while a page is shown (strokes added since `set_page`, wet ink), rewritten as a whole.
#[derive(Default)]
struct Dynamic {
  buffer: Option<wgpu::Buffer>,
  len: u32,
}

impl Dynamic {
  fn write<T: Pod>(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, items: &[T]) {
    self.write_as(device, queue, items, wgpu::BufferUsages::empty());
  }

  /// Returns whether the buffer was reallocated.
  fn write_as<T: Pod>(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    items: &[T],
    extra: wgpu::BufferUsages,
  ) -> bool {
    self.len = items.len() as u32;
    if items.is_empty() {
      return false;
    }
    let mut grown = false;
    let bytes: &[u8] = bytemuck::cast_slice(items);
    if self.buffer.as_ref().is_none_or(|b| b.size() < bytes.len() as u64) {
      // doubling keeps a growing wet stroke from reallocating on every input event
      let size = (bytes.len() as u64).next_power_of_two().max(4096);
      self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("oxnote dynamic shapes"),
        size,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | extra,
        mapped_at_creation: false,
      }));
      grown = true;
    }
    queue.write_buffer(self.buffer.as_ref().expect("buffer"), 0, bytes);
    grown
  }

  fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
    if let Some(buffer) = self.buffer.as_ref().filter(|_| self.len > 0) {
      pass.set_vertex_buffer(0, buffer.slice(..));
      pass.draw(0..6, 0..self.len);
    }
  }
}

/// Strokes drawn on top of the uploaded page: added since `set_page` (`delta`), lifted for a drag (`lifted`, drawn
/// moved by the lift offset) and in progress (`wet`), each split into ordinary ink and highlighter.
#[derive(Default)]
struct Overlay {
  delta: Strokes,
  delta_highlighter: Dynamic,
  lifted: Strokes,
  lifted_highlighter: Dynamic,
  wet: Strokes,
  wet_highlighter: Dynamic,
}

/// Ink instances with their storage windows, which cover the whole buffer and so change only when it is reallocated.
#[derive(Default)]
struct Strokes {
  shapes: Dynamic,
  windows: Option<Windows>,
}

impl Strokes {
  fn write(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, owners: Option<&Owners>, ink: &mut [Shape]) {
    owners::link_strokes(ink);
    let storage = if owners.is_some() {
      wgpu::BufferUsages::STORAGE
    } else {
      wgpu::BufferUsages::empty()
    };
    let grown = self.shapes.write_as(device, queue, ink, storage);
    if grown || (owners.is_some() && self.windows.is_none()) {
      self.windows = owners
        .zip(self.shapes.buffer.as_ref())
        .map(|(o, b)| o.windows(device, b, (b.size() / SHAPE_BYTES) as u32));
    }
  }

  fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
    if let Some(buffer) = self.shapes.buffer.as_ref().filter(|_| self.shapes.len > 0) {
      owners::draw(pass, buffer, self.windows.as_ref(), 0..self.shapes.len);
    }
  }
}

impl Overlay {
  fn has_highlighter(&self) -> bool {
    self.delta_highlighter.len > 0 || self.wet_highlighter.len > 0
  }
}

fn shader(device: &wgpu::Device, label: &str, src: &str) -> wgpu::ShaderModule {
  device.create_shader_module(wgpu::ShaderModuleDescriptor {
    label: Some(label),
    source: wgpu::ShaderSource::Wgsl(src.into()),
  })
}

fn pipeline(
  device: &wgpu::Device,
  label: &str,
  layouts: &[&wgpu::BindGroupLayout],
  module: &wgpu::ShaderModule,
  buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
  format: wgpu::TextureFormat,
  blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
  let layouts: Vec<Option<&wgpu::BindGroupLayout>> = layouts.iter().map(|l| Some(*l)).collect();
  let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
    label: Some(label),
    bind_group_layouts: &layouts,
    ..Default::default()
  });
  device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
    label: Some(label),
    layout: Some(&layout),
    vertex: wgpu::VertexState {
      module,
      entry_point: Some("vs"),
      compilation_options: Default::default(),
      buffers,
    },
    fragment: Some(wgpu::FragmentState {
      module,
      entry_point: Some("fs"),
      compilation_options: Default::default(),
      targets: &[Some(wgpu::ColorTargetState {
        format,
        blend,
        write_mask: wgpu::ColorWrites::ALL,
      })],
    }),
    primitive: wgpu::PrimitiveState::default(),
    depth_stencil: None,
    multisample: wgpu::MultisampleState::default(),
    multiview_mask: None,
    cache: None,
  })
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
  wgpu::BindGroupLayoutEntry {
    binding,
    visibility: wgpu::ShaderStages::FRAGMENT,
    ty: wgpu::BindingType::Texture {
      sample_type: wgpu::TextureSampleType::Float { filterable: true },
      view_dimension: wgpu::TextureViewDimension::D2,
      multisampled: false,
    },
    count: None,
  }
}

impl Renderer {
  pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
    let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("oxnote uniforms"),
      size: std::mem::size_of::<Uniforms>() as u64,
      usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
      mapped_at_creation: false,
    });
    let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
      label: Some("oxnote uniforms"),
      entries: &[wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
          ty: wgpu::BufferBindingType::Uniform,
          has_dynamic_offset: false,
          min_binding_size: None,
        },
        count: None,
      }],
    });
    let uniform_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("oxnote uniforms"),
      layout: &uniform_layout,
      entries: &[wgpu::BindGroupEntry {
        binding: 0,
        resource: uniforms.as_entire_binding(),
      }],
    });
    let lift_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("oxnote lifted uniforms"),
      size: std::mem::size_of::<Uniforms>() as u64,
      usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
      mapped_at_creation: false,
    });
    let lift_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("oxnote lifted uniforms"),
      layout: &uniform_layout,
      entries: &[wgpu::BindGroupEntry {
        binding: 0,
        resource: lift_uniforms.as_entire_binding(),
      }],
    });

    let owners = Owners::new(device);
    let shapes_src = |owned: bool| {
      let owns = if owned {
        include_str!("shaders/owners.wgsl")
      } else {
        "fn owns(i: Out) -> bool { return true; }"
      };
      format!("{COMMON}\n{}\n{owns}", include_str!("shaders/shapes.wgsl"))
    };
    let shape_attrs = wgpu::vertex_attr_array![
      0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Uint32, 4 => Float32x4
    ];
    let shape_buffers = [Some(wgpu::VertexBufferLayout {
      array_stride: std::mem::size_of::<Shape>() as u64,
      step_mode: wgpu::VertexStepMode::Instance,
      attributes: &[
        shape_attrs[0],
        shape_attrs[1],
        shape_attrs[2],
        shape_attrs[3],
        wgpu::VertexAttribute {
          format: wgpu::VertexFormat::Float32x4,
          offset: 32,
          shader_location: 4,
        },
      ],
    })];
    let plain_module = shader(device, "oxnote shapes", &shapes_src(false));
    let shapes = match &owners {
      Some(o) => pipeline(
        device,
        "oxnote shapes",
        &[&uniform_layout, &o.layout],
        &shader(device, "oxnote shapes", &shapes_src(true)),
        &shape_buffers,
        format,
        Some(wgpu::BlendState::ALPHA_BLENDING),
      ),
      None => pipeline(
        device,
        "oxnote shapes",
        &[&uniform_layout],
        &plain_module,
        &shape_buffers,
        format,
        Some(wgpu::BlendState::ALPHA_BLENDING),
      ),
    };
    let max = wgpu::BlendComponent {
      src_factor: wgpu::BlendFactor::One,
      dst_factor: wgpu::BlendFactor::One,
      operation: wgpu::BlendOperation::Max,
    };
    // max blending already covers overlapping highlighter segments once
    let highlighter = pipeline(
      device,
      "oxnote highlighter",
      &[&uniform_layout],
      &plain_module,
      &shape_buffers,
      HIGHLIGHTER_FORMAT,
      Some(wgpu::BlendState { color: max, alpha: max }),
    );

    let image_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
      label: Some("oxnote image"),
      entries: &[
        texture_entry(0),
        wgpu::BindGroupLayoutEntry {
          binding: 1,
          visibility: wgpu::ShaderStages::FRAGMENT,
          ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
          count: None,
        },
      ],
    });
    let image_module = shader(
      device,
      "oxnote image",
      &format!("{COMMON}\n{}", include_str!("shaders/image.wgsl")),
    );
    let images = pipeline(
      device,
      "oxnote images",
      &[&uniform_layout, &image_layout],
      &image_module,
      &[Some(wgpu::VertexBufferLayout {
        array_stride: 16,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![0 => Float32x4],
      })],
      format,
      // textures hold premultiplied colour (images::premultiply)
      Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
    );
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
      label: Some("oxnote image"),
      mag_filter: wgpu::FilterMode::Linear,
      min_filter: wgpu::FilterMode::Linear,
      mipmap_filter: wgpu::MipmapFilterMode::Linear,
      ..Default::default()
    });

    let composite_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
      label: Some("oxnote highlighter layer"),
      entries: &[texture_entry(0)],
    });
    let composite_module = shader(device, "oxnote composite", include_str!("shaders/composite.wgsl"));
    let composite = pipeline(
      device,
      "oxnote composite",
      &[&composite_layout],
      &composite_module,
      &[],
      format,
      Some(wgpu::BlendState::ALPHA_BLENDING),
    );
    let times = wgpu::BlendComponent {
      src_factor: wgpu::BlendFactor::Dst,
      dst_factor: wgpu::BlendFactor::Zero,
      operation: wgpu::BlendOperation::Add,
    };
    let multiply = pipeline(
      device,
      "oxnote highlighter on pdf",
      &[&composite_layout],
      &shader(device, "oxnote multiply", include_str!("shaders/multiply.wgsl")),
      &[],
      format,
      Some(wgpu::BlendState {
        color: times,
        alpha: times,
      }),
    );
    let clear = pipeline(
      device,
      "oxnote highlighter below pdf",
      &[],
      &shader(device, "oxnote clear", include_str!("shaders/clear.wgsl")),
      &[],
      HIGHLIGHTER_FORMAT,
      None,
    );
    let blit = pipeline(
      device,
      "oxnote page cache",
      &[&composite_layout],
      &composite_module,
      &[],
      format,
      None,
    );

    let background = pipeline(
      device,
      "oxnote background",
      &[&uniform_layout],
      &shader(
        device,
        "oxnote background",
        &format!("{COMMON}\n{}", include_str!("shaders/background.wgsl")),
      ),
      &[Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<LineRect>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4],
      })],
      format,
      Some(wgpu::BlendState::ALPHA_BLENDING),
    );

    let mark_attrs = wgpu::vertex_attr_array![
      0 => Float32x2, 1 => Float32, 2 => Float32, 3 => Uint32, 4 => Float32x4
    ];
    let marks = pipeline(
      device,
      "oxnote preview",
      &[&uniform_layout],
      &shader(
        device,
        "oxnote preview",
        &format!("{COMMON}\n{}", include_str!("shaders/preview.wgsl")),
      ),
      &[Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Mark>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &mark_attrs,
      })],
      format,
      Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
    );

    let cache = Cache::new(device);
    let mode = if format.has_srgb_suffix() {
      ColorMode::Accurate
    } else {
      ColorMode::Web
    };
    let atlas = TextAtlas::with_color_mode(device, queue, &cache, format, mode);
    let viewport = Viewport::new(device, &cache);
    Self {
      format,
      uniforms,
      uniform_group,
      lift_uniforms,
      lift_group,
      lift_offset: Point::ZERO,
      last_uniforms: None,
      background,
      shapes,
      highlighter,
      images,
      image_layout,
      sampler,
      composite,
      multiply,
      clear,
      composite_layout,
      blit,
      cache: None,
      generation: 0,
      page_renders: 0,
      owners,
      shape_stats: ShapeStats::default(),
      preview: None,
      forced_level: None,
      layer: None,
      atlas,
      viewport,
      text: Vec::new(),
      swash: SwashCache::new(),
      page: None,
      overlay: Overlay::default(),
      marks,
      mark: Dynamic::default(),
      pdf_tiles: TileCache::default(),
      pdf_quads: Dynamic::default(),
      lines: Dynamic::default(),
      pending_images: Vec::new(),
      image_gpu: ImageGpuCache::default(),
      pending_image_uploads: VecDeque::new(),
      ink_budget: DEFAULT_INK_GPU_BUDGET,
      ink_upload_budget: DEFAULT_INK_UPLOAD_BUDGET,
      ink_missing: false,
    }
  }

  pub fn format(&self) -> wgpu::TextureFormat {
    self.format
  }

  /// The page draws differently from now on: the next frame renders it instead of using the cache.
  pub fn invalidate(&mut self) {
    self.generation += 1;
  }

  pub fn page_renders(&self) -> u64 {
    self.page_renders
  }

  /// Uploads geometry now; image textures follow in [`Self::upload_images`], a few per frame.
  pub fn upload(&mut self, device: &wgpu::Device, scene: &Scene, decoded: Vec<Decoded>) {
    let extra = if self.owners.is_some() {
      wgpu::BufferUsages::STORAGE
    } else {
      wgpu::BufferUsages::empty()
    };
    let buffer = |shapes: &[Shape], usage| {
      (!shapes.is_empty()).then(|| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
          label: Some("oxnote shapes"),
          contents: bytemuck::cast_slice(shapes),
          usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | usage,
        })
      })
    };
    let motion = !scene.ink.tiles.is_empty()
      && !scene.shapes[detail::MOTION_LEVEL].is_empty()
      && size_of_val(scene.shapes[detail::MOTION_LEVEL].as_slice()) as u64 <= device.limits().max_buffer_size;
    let levels = std::array::from_fn(|level| LevelGpu {
      shapes: if level == detail::MOTION_LEVEL && !motion {
        None
      } else {
        buffer(&scene.shapes[level], extra)
      },
      len: scene.shapes[level].len() as u32,
      windows: None,
    });
    let rects: Vec<[f32; 4]> = scene
      .images
      .iter()
      .map(|q| [q.rect.origin.x, q.rect.origin.y, q.rect.size.width, q.rect.size.height])
      .collect();
    let quads = (!rects.is_empty()).then(|| {
      device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("oxnote image quads"),
        contents: bytemuck::cast_slice(&rects),
        usage: wgpu::BufferUsages::VERTEX,
      })
    });
    let textures = vec![None; decoded.len()];
    self.pending_images = decoded.into_iter().enumerate().collect();
    self.page = Some(PageGpu {
      motion_tolerance: scene.motion_tolerance.filter(|_| motion),
      levels,
      highlighter: buffer(&scene.highlighter, wgpu::BufferUsages::empty()),
      highlighter_len: scene.highlighter.len() as u32,
      quads,
      textures,
      image_bytes: 0,
      tiles: InkTileCache::new(self.ink_budget),
      marks: vec![ImageMark::Failed; scene.images.len()],
    });
    self.ink_missing = false;
    self.overlay.delta.shapes.len = 0;
    self.overlay.delta_highlighter.len = 0;
    self.invalidate();
  }

  /// Builds the storage windows of `level` if it has none yet.
  fn level_windows(&mut self, device: &wgpu::Device, level: usize) {
    let (Some(owners), Some(page)) = (&self.owners, &mut self.page) else {
      return;
    };
    let gpu = &mut page.levels[level];
    if gpu.windows.is_none()
      && let Some(buffer) = &gpu.shapes
    {
      gpu.windows = Some(owners.windows(device, buffer, gpu.len));
    }
  }

  /// See [`crate::Canvas::set_detail_level`].
  pub fn set_detail_level(&mut self, level: Option<usize>) {
    self.forced_level = level;
    self.invalidate();
  }

  /// Uploads waiting image textures, those in `first` before the rest, until about `budget` bytes went to the GPU
  /// (at least one image). Returns whether some are still waiting.
  pub fn upload_images(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    budget: u64,
    first: &std::collections::HashSet<usize>,
  ) -> bool {
    if self.pending_images.is_empty() || self.page.is_none() {
      return false;
    }
    // stable: visible images first, page order otherwise; taken from the end
    self
      .pending_images
      .sort_by_key(|(i, _)| std::cmp::Reverse((!first.contains(i), *i)));
    self.invalidate();
    let mut sent = 0u64;
    while sent < budget.max(1) {
      let Some((i, d)) = self.pending_images.pop() else { break };
      let bytes = d.levels.iter().map(|l| l.as_raw().len() as u64).sum::<u64>();
      sent += bytes;
      let group = self.image_texture(device, queue, &d);
      if let Some(page) = self.page.as_mut()
        && let Some(slot) = page.textures.get_mut(i)
      {
        *slot = Some(group);
        page.image_bytes += bytes;
      }
    }
    !self.pending_images.is_empty()
  }

  pub fn images_pending(&self) -> bool {
    !self.pending_images.is_empty()
  }

  /// Uploads images the host delivered until about `budget` bytes went to the GPU (at least one), dropping their
  /// pixels right after; returns the keys uploaded.
  pub fn upload_delivered(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, budget: u64) -> Vec<ImageKey> {
    let mut done = Vec::new();
    let mut sent = 0u64;
    while sent < budget.max(1) {
      let Some((key, d)) = self.pending_image_uploads.pop_front() else {
        break;
      };
      let bytes = d.bytes();
      sent += bytes;
      let group = self.image_texture(device, queue, &d);
      drop(d);
      self.image_gpu.insert(key, group, bytes);
      done.push(key);
    }
    if !done.is_empty() {
      self.invalidate();
    }
    done
  }

  /// Writes the placeholder shapes of on-demand images whose state changed: `marks` holds (`Scene::images` index,
  /// state).
  pub fn mark_images(&mut self, queue: &wgpu::Queue, scene: &Scene, marks: &[(usize, ImageMark)]) {
    let Some(page) = &mut self.page else { return };
    let mut writes = Vec::new();
    for &(i, mark) in marks {
      let (Some(old), Some(Some(p))) = (page.marks.get_mut(i), scene.images.get(i).map(|q| &q.placeholder)) else {
        continue;
      };
      if *old == mark {
        continue;
      }
      *old = mark;
      let shapes = match mark {
        ImageMark::Hidden => vec![Shape::zeroed(); p.failed.len()],
        ImageMark::Loading => p.loading.clone(),
        ImageMark::Failed => p.failed.clone(),
      };
      let ranges = StrokeShapes {
        highlighter: false,
        ranges: p.ranges.clone(),
        tile: None,
      };
      writes.push((ranges, std::array::from_fn(|_| shapes.clone())));
    }
    if !writes.is_empty() {
      self.restore(queue, &writes);
    }
  }

  pub fn image_cache_bytes(&self) -> u64 {
    self.page.as_ref().map_or(0, |p| p.image_bytes) + self.image_gpu.bytes()
  }

  pub fn ink_gpu_bytes(&self) -> u64 {
    let page_bytes = self.page.as_ref().map_or(0, |p| {
      let levels: u64 = p
        .levels
        .iter()
        .filter_map(|l| l.shapes.as_ref())
        .map(wgpu::Buffer::size)
        .sum();
      levels + p.highlighter.as_ref().map_or(0, wgpu::Buffer::size) + p.tiles.bytes()
    });
    let overlay_bytes = [
      &self.overlay.delta.shapes.buffer,
      &self.overlay.delta_highlighter.buffer,
      &self.overlay.lifted.shapes.buffer,
      &self.overlay.lifted_highlighter.buffer,
      &self.overlay.wet.shapes.buffer,
      &self.overlay.wet_highlighter.buffer,
    ]
    .into_iter()
    .filter_map(|b| b.as_ref())
    .map(wgpu::Buffer::size)
    .sum::<u64>();
    page_bytes + overlay_bytes
  }

  fn image_texture(&self, device: &wgpu::Device, queue: &wgpu::Queue, d: &Decoded) -> wgpu::BindGroup {
    let format = if self.format.has_srgb_suffix() {
      wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
      wgpu::TextureFormat::Rgba8Unorm
    };
    let (w, h) = d.levels[0].dimensions();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
      label: Some("oxnote image"),
      size: wgpu::Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
      },
      mip_level_count: d.levels.len() as u32,
      sample_count: 1,
      dimension: wgpu::TextureDimension::D2,
      format,
      usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
      texture_binding_view_dimension: None,
      view_formats: &[],
    });
    for (level, img) in d.levels.iter().enumerate() {
      let (lw, lh) = img.dimensions();
      queue.write_texture(
        wgpu::TexelCopyTextureInfo {
          texture: &texture,
          mip_level: level as u32,
          origin: wgpu::Origin3d::ZERO,
          aspect: wgpu::TextureAspect::All,
        },
        img.as_raw(),
        wgpu::TexelCopyBufferLayout {
          offset: 0,
          bytes_per_row: Some(4 * lw),
          rows_per_image: Some(lh),
        },
        wgpu::Extent3d {
          width: lw,
          height: lh,
          depth_or_array_layers: 1,
        },
      );
    }
    let view = texture.create_view(&Default::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("oxnote image"),
      layout: &self.image_layout,
      entries: &[
        wgpu::BindGroupEntry {
          binding: 0,
          resource: wgpu::BindingResource::TextureView(&view),
        },
        wgpu::BindGroupEntry {
          binding: 1,
          resource: wgpu::BindingResource::Sampler(&self.sampler),
        },
      ],
    })
  }

  /// Overwrite instances of the uploaded page with empty ones, which draw nothing, at every level of detail.
  pub fn hide(&mut self, queue: &wgpu::Queue, ranges: &[StrokeShapes]) {
    if ranges.is_empty() {
      return;
    }
    self.invalidate();
    let Some(page) = &self.page else { return };
    let empty = |n: usize| vec![Shape::zeroed(); n];
    for highlighter in [false, true] {
      for level in 0..LEVELS {
        let Some((buffer, len)) = page.buffer(highlighter, level, None) else {
          continue;
        };
        let parts = ranges
          .iter()
          .filter(|r| r.highlighter == highlighter && (level > 0 || r.tile.is_none()))
          .map(|r| r.ranges[level].clone())
          .filter(|r| !r.is_empty() && r.end <= len);
        for range in merged(parts) {
          queue.write_buffer(buffer, at(range.start), bytemuck::cast_slice(&empty(range.len())));
        }
      }
    }
    for r in ranges.iter().filter(|r| !r.highlighter && !r.ranges[0].is_empty()) {
      if let Some((buffer, len)) = r.tile.and_then(|t| page.buffer(false, 0, Some(t)))
        && r.ranges[0].end <= len
      {
        let range = &r.ranges[0];
        queue.write_buffer(buffer, at(range.start), bytemuck::cast_slice(&empty(range.len())));
      }
    }
  }

  /// Writes strokes hidden by [`Self::hide`] back: each with its instances per level, expanded again as
  /// `Scene::build` did. A full-detail tile not uploaded now expands without them hidden when it is.
  pub fn restore(&mut self, queue: &wgpu::Queue, strokes: &[(StrokeShapes, [Vec<Shape>; LEVELS])]) {
    if strokes.is_empty() {
      return;
    }
    self.invalidate();
    let Some(page) = &self.page else { return };
    for (r, levels) in strokes {
      for (level, shapes) in levels.iter().enumerate() {
        let range = &r.ranges[level];
        let tile = if level == 0 && !r.highlighter { r.tile } else { None };
        if range.is_empty() || shapes.len() != range.len() {
          continue;
        }
        if let Some((buffer, len)) = page.buffer(r.highlighter, level, tile)
          && range.end <= len
        {
          queue.write_buffer(buffer, at(range.start), bytemuck::cast_slice(shapes));
        }
      }
    }
  }

  /// See [`crate::Canvas::set_ink_budget`].
  pub fn set_ink_budget(&mut self, bytes: u64) {
    self.ink_budget = bytes;
    if let Some(page) = &mut self.page {
      page.tiles.budget = bytes;
      page.tiles.evict();
    }
  }

  pub fn ink_missing(&self) -> bool {
    self.ink_missing
  }

  pub fn ink_tiles_resident(&self) -> usize {
    self.page.as_ref().map_or(0, |p| p.tiles.resident())
  }

  /// GPU bytes of full-detail tiles, excluding permanently resident shapes.
  pub fn ink_tile_gpu_bytes(&self) -> u64 {
    self.page.as_ref().map_or(0, |p| p.tiles.bytes())
  }

  /// The level of detail `view` draws ink at.
  fn level(&self, view: &View) -> usize {
    let level = self
      .forced_level
      .unwrap_or_else(|| detail::level_for(view.px_per_pt()))
      .min(LEVELS - 1);
    if level == detail::MOTION_LEVEL
      && !self
        .page
        .as_ref()
        .and_then(|p| p.motion_tolerance)
        .is_some_and(|t| self.forced_level.is_some() || t * view.px_per_pt() <= detail::MAX_ERROR_PX)
    {
      0
    } else {
      level
    }
  }

  /// Uploads full-detail tiles of `scene` in view that are missing, within the frame's budget, then evicts the least
  /// recently drawn ones over the budget. Returns whether a tile in view is still missing.
  /// Uploads full-detail ink tiles in view, within the per-frame upload budget; returns whether one in view is still
  /// missing. With upload budget left, tiles in `prefetch` follow, only as far as the GPU budget left after the tiles
  /// in view goes, so nothing in view is evicted for them.
  fn upload_ink_tiles(
    &mut self,
    device: &wgpu::Device,
    scene: &Scene,
    view: &View,
    prefetch: oxnote_core::Rect,
  ) -> bool {
    let level = self.level(view);
    let Some(page) = &mut self.page else { return false };
    page.tiles.begin_frame();
    if scene.ink.tiles.is_empty() || level != 0 {
      page.tiles.evict();
      return false;
    }
    let cull = cull_rect(view);
    let missing: Vec<u32> = (0..scene.ink.tiles.len() as u32)
      .filter(|&t| {
        let tile = &scene.ink.tiles[t as usize];
        tile.shapes > 0 && intersects(tile.bounds, cull) && !page.tiles.touch(t)
      })
      .collect();
    let n = uploads_within(
      self.ink_upload_budget,
      missing.iter().map(|&t| scene.ink.tiles[t as usize].gpu_bytes()),
    );
    let mut upload = missing[..n].to_vec();
    if n == missing.len() {
      let gpu = |t: u32| scene.ink.tiles[t as usize].gpu_bytes();
      let mut used: u64 = (0..scene.ink.tiles.len() as u32)
        .filter(|&t| scene.ink.tiles[t as usize].shapes > 0 && intersects(scene.ink.tiles[t as usize].bounds, cull))
        .map(gpu)
        .sum();
      let mut sent: u64 = upload.iter().map(|&t| gpu(t)).sum();
      // headless renders upload everything in view at once; what is ahead still comes a frame's budget at a time
      let prefetch_upload = self.ink_upload_budget.min(DEFAULT_INK_UPLOAD_BUDGET);
      let center = Point::new(
        cull.origin.x + cull.size.width / 2.0,
        cull.origin.y + cull.size.height / 2.0,
      );
      let mut near: Vec<u32> = (0..scene.ink.tiles.len() as u32)
        .filter(|&t| {
          let tile = &scene.ink.tiles[t as usize];
          tile.shapes > 0 && intersects(tile.bounds, prefetch) && !intersects(tile.bounds, cull)
        })
        .collect();
      let distance = |t: u32| {
        let b = scene.ink.tiles[t as usize].bounds;
        (b.origin.x + b.size.width / 2.0 - center.x).hypot(b.origin.y + b.size.height / 2.0 - center.y)
      };
      near.sort_by(|a, b| distance(*a).total_cmp(&distance(*b)));
      for t in near {
        let bytes = gpu(t);
        if used + bytes > page.tiles.budget {
          continue;
        }
        if page.tiles.touch(t) {
          used += bytes;
        } else if sent + bytes <= prefetch_upload {
          used += bytes;
          sent += bytes;
          upload.push(t);
        }
      }
    }
    let storage = if self.owners.is_some() {
      wgpu::BufferUsages::STORAGE
    } else {
      wgpu::BufferUsages::empty()
    };
    let mut shapes = Vec::new();
    for &t in &upload {
      let tile = &scene.ink.tiles[t as usize];
      self.shape_stats.tile_upload_bytes += tile.gpu_bytes();
      tile.expand(&scene.hidden_strokes, &mut shapes);
      let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("oxnote ink tile"),
        contents: bytemuck::cast_slice(&shapes),
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | storage,
      });
      let windows = self.owners.as_ref().map(|o| o.windows(device, &buffer, tile.shapes));
      page.tiles.insert(
        t,
        TileGpu {
          shapes: buffer,
          windows,
        },
        tile.gpu_bytes(),
      );
    }
    page.tiles.evict();
    n < missing.len()
  }

  /// See [`crate::Canvas::set_owner_window_bytes`].
  pub fn set_owner_window_bytes(&mut self, bytes: u64) {
    if let Some(o) = &mut self.owners {
      o.set_max_bytes(bytes);
    }
  }

  pub fn owner_bind_groups_built(&self) -> u64 {
    self.owners.as_ref().map_or(0, Owners::bind_groups_built)
  }

  pub fn set_delta(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ink: &mut [Shape], highlighter: &[Shape]) {
    self.overlay.delta.write(device, queue, self.owners.as_ref(), ink);
    self.overlay.delta_highlighter.write(device, queue, highlighter);
    self.invalidate();
  }

  /// The lifted strokes (page coordinates), drawn moved by the lift offset; empty slices end the lift.
  pub fn set_lifted(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ink: &mut [Shape], highlighter: &[Shape]) {
    self.overlay.lifted.write(device, queue, self.owners.as_ref(), ink);
    self.overlay.lifted_highlighter.write(device, queue, highlighter);
    self.set_lift_offset(queue, Point::ZERO);
    self.invalidate();
  }

  /// Drops any lifted strokes without touching GPU buffers.
  pub fn clear_lifted(&mut self) {
    self.overlay.lifted.shapes.len = 0;
    self.overlay.lifted_highlighter.len = 0;
    self.lift_offset = Point::ZERO;
    self.invalidate();
  }

  pub fn text_renderers(&self) -> usize {
    self.text.len()
  }

  /// Drops the uploaded page's GPU buffers and pending images; keeps `pdf_tiles` cached across page switches.
  pub fn clear_page(&mut self) {
    self.page = None;
    self.pending_images.clear();
    self.ink_missing = false;
    self.overlay.delta.shapes.len = 0;
    self.overlay.delta_highlighter.len = 0;
    self.clear_lifted();
  }

  /// Moves the lifted strokes by `offset` points: one uniform write.
  pub fn set_lift_offset(&mut self, queue: &wgpu::Queue, offset: Point) {
    self.lift_offset = offset;
    if let Some(u) = self.last_uniforms {
      queue.write_buffer(&self.lift_uniforms, 0, bytemuck::bytes_of(&self.lifted_uniforms(u)));
    }
  }

  fn lifted_uniforms(&self, u: Uniforms) -> Uniforms {
    Uniforms {
      origin: [u.origin[0] - self.lift_offset.x, u.origin[1] - self.lift_offset.y],
      ..u
    }
  }

  pub fn set_wet(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ink: &mut [Shape], highlighter: &[Shape]) {
    self.overlay.wet.write(device, queue, self.owners.as_ref(), ink);
    self.overlay.wet_highlighter.write(device, queue, highlighter);
  }

  fn layer(&mut self, device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
    if self.layer.as_ref().is_none_or(|l| l.2 != size) {
      let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("oxnote highlighter layer"),
        size: wgpu::Extent3d {
          width: size.0,
          height: size.1,
          depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HIGHLIGHTER_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
      });
      let view = texture.create_view(&Default::default());
      let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("oxnote highlighter layer"),
        layout: &self.composite_layout,
        entries: &[wgpu::BindGroupEntry {
          binding: 0,
          resource: wgpu::BindingResource::TextureView(&view),
        }],
      });
      self.layer = Some((texture, group, size));
    }
    self.layer.as_ref().expect("layer").0.create_view(&Default::default())
  }

  /// Upload a rendered PDF tile (premultiplied RGBA8) into the tile cache.
  pub fn upload_tile(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    key: PdfTileKey,
    size: (u32, u32),
    rgba: &[u8],
  ) {
    let (w, h) = size;
    let format = if self.format.has_srgb_suffix() {
      wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
      wgpu::TextureFormat::Rgba8Unorm
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
      label: Some("oxnote pdf tile"),
      size: wgpu::Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
      },
      mip_level_count: 1,
      sample_count: 1,
      dimension: wgpu::TextureDimension::D2,
      format,
      usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
      texture_binding_view_dimension: None,
      view_formats: &[],
    });
    queue.write_texture(
      wgpu::TexelCopyTextureInfo {
        texture: &texture,
        mip_level: 0,
        origin: wgpu::Origin3d::ZERO,
        aspect: wgpu::TextureAspect::All,
      },
      rgba,
      wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(4 * w),
        rows_per_image: Some(h),
      },
      wgpu::Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
      },
    );
    let view = texture.create_view(&Default::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("oxnote pdf tile"),
      layout: &self.image_layout,
      entries: &[
        wgpu::BindGroupEntry {
          binding: 0,
          resource: wgpu::BindingResource::TextureView(&view),
        },
        wgpu::BindGroupEntry {
          binding: 1,
          resource: wgpu::BindingResource::Sampler(&self.sampler),
        },
      ],
    });
    self.pdf_tiles.insert(key, group, u64::from(w) * u64::from(h) * 4);
    self.invalidate();
  }

  /// The page cache texture at `size`, created or resized as needed.
  fn cache(&mut self, device: &wgpu::Device, size: (u32, u32)) -> wgpu::TextureView {
    if self.cache.as_ref().is_none_or(|c| c.size != size) {
      let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("oxnote page cache"),
        size: wgpu::Extent3d {
          width: size.0,
          height: size.1,
          depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: self.format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
      });
      let view = texture.create_view(&Default::default());
      let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("oxnote page cache"),
        layout: &self.composite_layout,
        entries: &[wgpu::BindGroupEntry {
          binding: 0,
          resource: wgpu::BindingResource::TextureView(&view),
        }],
      });
      self.cache = Some(PageCache {
        texture,
        group,
        size,
        key: None,
      });
    }
    self
      .cache
      .as_ref()
      .expect("page cache")
      .texture
      .create_view(&Default::default())
  }

  /// `pdf[i]` lists the tiles drawn for `Scene::pdf[i]`, bottom first, each with the page rect it covers;
  /// `images[i]` the decode drawn for on-demand image `Scene::images[i]`. `pdf_missing` says that some tiles or
  /// images are still to come, so this frame must not be reused.
  ///
  /// The page (everything below the strokes added since the upload and the wet ones) is rendered into a cache
  /// texture, which is copied to `target` and kept while the view and the content stay the same.
  #[allow(clippy::too_many_arguments)]
  pub fn render(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::TextureView,
    view: &View,
    scene: Option<&Scene>,
    fonts: &mut Fonts,
    pdf: &[Vec<(oxnote_core::Rect, PdfTileKey)>],
    images: &[Option<ImageKey>],
    pdf_missing: bool,
    prefetch: oxnote_core::Rect,
  ) {
    let size = (view.size_px.0.max(1), view.size_px.1.max(1));
    let k = view.px_per_pt();
    let linear = self.format.has_srgb_suffix();
    let uniforms = Uniforms {
      size: [size.0 as f32, size.1 as f32],
      origin: [view.origin.x, view.origin.y],
      k,
      linear: if linear { 1.0 } else { 0.0 },
      _pad: [0.0; 2],
    };
    queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&uniforms));
    self.last_uniforms = Some(uniforms);
    queue.write_buffer(
      &self.lift_uniforms,
      0,
      bytemuck::bytes_of(&self.lifted_uniforms(uniforms)),
    );
    self.shape_stats = ShapeStats {
      level: self.level(view),
      ..Default::default()
    };
    self.ink_missing = scene.is_some_and(|s| self.upload_ink_tiles(device, s, view, prefetch));
    // a frame with coarse ink in place of a missing tile changes when the tile arrives
    let pdf_missing = pdf_missing || self.ink_missing;
    let key = (*view, self.generation);
    // the wet highlighter goes into the highlighter layer, below the page's ink; the lifted one does over a PDF page
    let live_highlighter = self.overlay.wet_highlighter.len > 0 || self.lifted_over_pdf(scene, view);
    let hit = !live_highlighter
      && !pdf_missing
      && self
        .cache
        .as_ref()
        .is_some_and(|c| c.size == size && c.key == Some(key));
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
      label: Some("oxnote canvas"),
    });
    if !hit {
      let cache = self.cache(device, size);
      self.render_page(device, queue, &mut encoder, &cache, view, scene, fonts, pdf, images);
      self.page_renders += 1;
      self.cache.as_mut().expect("page cache").key = (!live_highlighter && !pdf_missing).then_some(key);
    }
    let mark = self.preview.map(|p| p.mark(view));
    self.mark.write(device, queue, mark.as_slice());
    let lifted_hl = scene.is_some()
      && self.page.is_some()
      && self.overlay.lifted_highlighter.len > 0
      && !self.lifted_over_pdf(scene, view);
    if lifted_hl {
      // lifted highlighters float in the overlay pass so dragging a selection with highlighters keeps the page cache
      let layer = self.layer(device, size);
      let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("oxnote lifted highlighter"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
          view: &layer,
          depth_slice: None,
          resolve_target: None,
          ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
          },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
      });
      pass.set_pipeline(&self.highlighter);
      pass.set_bind_group(0, &self.lift_group, &[]);
      self.overlay.lifted_highlighter.draw(&mut pass);
    }
    {
      let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("oxnote overlays"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
          view: target,
          depth_slice: None,
          resolve_target: None,
          ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
          },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
      });
      pass.set_pipeline(&self.blit);
      pass.set_bind_group(0, &self.cache.as_ref().expect("page cache").group, &[]);
      pass.draw(0..3, 0..1);
      if scene.is_some() && self.page.is_some() {
        pass.set_pipeline(&self.shapes);
        pass.set_bind_group(0, &self.uniform_group, &[]);
        self.overlay.delta.draw(&mut pass);
        if lifted_hl {
          pass.set_pipeline(&self.composite);
          pass.set_bind_group(0, &self.layer.as_ref().expect("layer").1, &[]);
          pass.draw(0..3, 0..1);
          pass.set_pipeline(&self.shapes);
          pass.set_bind_group(0, &self.uniform_group, &[]);
        }
        if self.overlay.lifted.shapes.len > 0 {
          pass.set_bind_group(0, &self.lift_group, &[]);
          self.overlay.lifted.draw(&mut pass);
          pass.set_bind_group(0, &self.uniform_group, &[]);
        }
        self.overlay.wet.draw(&mut pass);
      }
      if self.mark.len > 0 {
        pass.set_pipeline(&self.marks);
        pass.set_bind_group(0, &self.uniform_group, &[]);
        self.mark.draw(&mut pass);
      }
    }
    queue.submit([encoder.finish()]);
    if !hit {
      self.atlas.trim();
    }
  }

  /// Whether lifted highlighter ink has to be multiplied over a PDF page in `view`, so it is drawn with the page.
  fn lifted_over_pdf(&self, scene: Option<&Scene>, view: &View) -> bool {
    self.overlay.lifted_highlighter.len > 0
      && scene.is_some_and(|s| s.pdf.iter().any(|p| pixel_rect(view, p.rect).is_some()))
  }

  /// Everything below the overlays into `target`: background, highlighter layer, then the page's commands with
  /// ink runs outside the view skipped.
  #[allow(clippy::too_many_arguments)]
  fn render_page(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::TextureView,
    view: &View,
    scene: Option<&Scene>,
    fonts: &mut Fonts,
    pdf: &[Vec<(oxnote_core::Rect, PdfTileKey)>],
    images: &[Option<ImageKey>],
  ) {
    let mut pdf_start = Vec::with_capacity(pdf.len());
    let mut quads: Vec<[f32; 4]> = Vec::new();
    for tiles in pdf {
      pdf_start.push(quads.len() as u32);
      quads.extend(
        tiles
          .iter()
          .map(|(r, _)| [r.origin.x, r.origin.y, r.size.width, r.size.height]),
      );
    }
    self.pdf_quads.write(device, queue, &quads);
    let page_background = scene.and_then(|s| s.background.as_ref());
    let lines = page_background
      .and_then(|b| b.lines.as_ref())
      .map_or_else(Vec::new, |l| background::line_rects(l, view));
    self.lines.write(device, queue, &lines);
    let size = (view.size_px.0.max(1), view.size_px.1.max(1));
    let k = view.px_per_pt();
    let linear = self.format.has_srgb_suffix();
    self.viewport.update(
      queue,
      Resolution {
        width: size.0,
        height: size.1,
      },
    );

    // glyphon prepares per batch; one renderer per text command keeps the page's z-order
    let mut text_batches = 0;
    if let Some(scene) = scene {
      let visible = view.visible();
      for cmd in &scene.cmds {
        let Cmd::Text(range) = cmd else { continue };
        if self.text.len() <= text_batches {
          self.text.push(TextRenderer::new(
            &mut self.atlas,
            device,
            wgpu::MultisampleState::default(),
            None,
          ));
        }
        let areas = scene.texts[range.clone()]
          .iter()
          .filter(|t| intersects(t.rect(), visible))
          .map(|t| TextArea {
            buffer: &t.buffer,
            left: (t.origin.x - view.origin.x) * k,
            top: (t.origin.y - view.origin.y) * k,
            scale: k,
            bounds: TextBounds {
              left: 0,
              top: 0,
              right: size.0 as i32,
              bottom: size.1 as i32,
            },
            default_color: glyphon::Color::rgb(0, 0, 0),
            custom_glyphs: &[],
          });
        if let Err(e) = self.text[text_batches].prepare(
          device,
          queue,
          &mut fonts.system,
          &mut self.atlas,
          &self.viewport,
          areas,
          &mut self.swash,
        ) {
          log_error(&format!("text prepare failed: {e}"));
        }
        text_batches += 1;
      }
    }
    // a page with many text batches leaves no renderers behind for the next
    self.text.truncate(text_batches.max(MIN_TEXT_RENDERERS));

    let level = self.level(view);
    if scene.is_some() {
      self.level_windows(device, level);
      if self.ink_missing {
        self.level_windows(device, 1);
      }
    }
    let page = self.page.as_ref().filter(|_| scene.is_some());
    let lifted_over_pdf = self.lifted_over_pdf(scene, view);
    let has_highlighter =
      page.is_some_and(|p| p.highlighter_len > 0 || self.overlay.has_highlighter() || lifted_over_pdf);
    if has_highlighter {
      let layer = self.layer(device, size);
      let page = self.page.as_ref().expect("page");
      let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("oxnote highlighter"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
          view: &layer,
          depth_slice: None,
          resolve_target: None,
          ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
          },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
      });
      pass.set_pipeline(&self.highlighter);
      pass.set_bind_group(0, &self.uniform_group, &[]);
      if let Some(shapes) = &page.highlighter {
        pass.set_vertex_buffer(0, shapes.slice(..));
        let mut drawn = 0;
        for p in scene.iter().flat_map(|s| &s.pdf).filter(|p| p.highlighter_below > 0) {
          let Some([x, y, w, h]) = pixel_rect(view, p.rect) else {
            continue;
          };
          pass.draw(0..6, drawn..p.highlighter_below);
          drawn = p.highlighter_below;
          pass.set_scissor_rect(x, y, w, h);
          pass.set_pipeline(&self.clear);
          pass.draw(0..3, 0..1);
          pass.set_scissor_rect(0, 0, size.0, size.1);
          pass.set_pipeline(&self.highlighter);
        }
        pass.draw(0..6, drawn..page.highlighter_len);
      }
      self.overlay.delta_highlighter.draw(&mut pass);
      self.overlay.wet_highlighter.draw(&mut pass);
      if lifted_over_pdf {
        pass.set_bind_group(0, &self.lift_group, &[]);
        self.overlay.lifted_highlighter.draw(&mut pass);
      }
    }
    let page_color = page_background.and_then(|b| b.color).unwrap_or(view.background);
    let bg = [page_color.r, page_color.g, page_color.b].map(|c| {
      let c = c as f64 / 255.0;
      if linear {
        if c <= 0.04045 {
          c / 12.92
        } else {
          ((c + 0.055) / 1.055).powf(2.4)
        }
      } else {
        c
      }
    });
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
      label: Some("oxnote page"),
      color_attachments: &[Some(wgpu::RenderPassColorAttachment {
        view: target,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
          load: wgpu::LoadOp::Clear(wgpu::Color {
            r: bg[0],
            g: bg[1],
            b: bg[2],
            a: 1.0,
          }),
          store: wgpu::StoreOp::Store,
        },
      })],
      depth_stencil_attachment: None,
      timestamp_writes: None,
      occlusion_query_set: None,
      multiview_mask: None,
    });
    if self.lines.len > 0 {
      pass.set_pipeline(&self.background);
      pass.set_bind_group(0, &self.uniform_group, &[]);
      self.lines.draw(&mut pass);
    }
    let (Some(scene), Some(page)) = (scene, self.page.as_ref()) else {
      return;
    };
    if has_highlighter {
      pass.set_pipeline(&self.composite);
      pass.set_bind_group(0, &self.layer.as_ref().expect("layer").1, &[]);
      pass.draw(0..3, 0..1);
    }
    let cull = cull_rect(view);
    let mut batch = 0;
    for (ci, cmd) in scene.cmds.iter().enumerate() {
      match cmd {
        Cmd::Shapes(ranges) => {
          let gpu = &page.levels[level];
          let Some(buffer) = &gpu.shapes else { continue };
          pass.set_pipeline(&self.shapes);
          pass.set_bind_group(0, &self.uniform_group, &[]);
          match scene.runs[level].get(ci).filter(|r| !r.is_empty()) {
            Some(runs) => {
              for r in visible_runs(runs, cull) {
                self.shape_stats.draw(&mut pass, buffer, gpu.windows.as_ref(), r);
              }
            }
            None => self
              .shape_stats
              .draw(&mut pass, buffer, gpu.windows.as_ref(), ranges[level].clone()),
          }
        }
        Cmd::InkTiles(_) if level > 0 => {
          let gpu = &page.levels[level];
          let Some(buffer) = &gpu.shapes else { continue };
          pass.set_pipeline(&self.shapes);
          pass.set_bind_group(0, &self.uniform_group, &[]);
          for r in visible_runs(&scene.runs[level][ci], cull) {
            self.shape_stats.draw(&mut pass, buffer, gpu.windows.as_ref(), r);
          }
        }
        Cmd::InkTiles(li) => {
          let layer = &scene.ink.layers[*li];
          pass.set_pipeline(&self.shapes);
          pass.set_bind_group(0, &self.uniform_group, &[]);
          // runs in page order: full detail from a resident tile, else the same strokes at level 1; runs of one source
          // with nothing drawn between them are one draw
          let mut draws: Vec<(Option<u32>, std::ops::Range<u32>)> = Vec::new();
          for run in layer.runs.iter().filter(|r| intersects(r.bounds, cull)) {
            let (source, range) = match page.tiles.get(run.tile) {
              Some(_) => (Some(run.tile), run.range.clone()),
              None => (None, run.coarse.clone()),
            };
            match draws.last_mut() {
              Some((s, r)) if *s == source && r.end == range.start => r.end = range.end,
              _ => draws.push((source, range)),
            }
          }
          for (source, range) in draws {
            match source {
              Some(t) => {
                let gpu = page.tiles.get(t).expect("resident tile");
                self
                  .shape_stats
                  .draw(&mut pass, &gpu.shapes, gpu.windows.as_ref(), range);
              }
              None => {
                let coarse = &page.levels[1];
                if let Some(buffer) = &coarse.shapes {
                  self.shape_stats.fallback_instances += range.len() as u64;
                  self.shape_stats.draw(&mut pass, buffer, coarse.windows.as_ref(), range);
                }
              }
            }
          }
        }
        Cmd::Image(i) => {
          let texture = match scene.images[*i].texture {
            Some(t) => page.textures.get(t).and_then(Option::as_ref),
            None => images
              .get(*i)
              .copied()
              .flatten()
              .and_then(|k| self.image_gpu.entries.get(&k))
              .map(|e| &e.group),
          };
          let (Some(quads), Some(texture)) = (&page.quads, texture) else {
            continue;
          };
          pass.set_pipeline(&self.images);
          pass.set_bind_group(0, &self.uniform_group, &[]);
          pass.set_bind_group(1, texture, &[]);
          pass.set_vertex_buffer(0, quads.slice(..));
          let i = *i as u32;
          pass.draw(0..6, i..i + 1);
        }
        Cmd::Pdf(i) => {
          if let (Some(tiles), Some(buffer)) = (pdf.get(*i), &self.pdf_quads.buffer) {
            pass.set_pipeline(&self.images);
            pass.set_bind_group(0, &self.uniform_group, &[]);
            pass.set_vertex_buffer(0, buffer.slice(..));
            for (j, (_, key)) in tiles.iter().enumerate() {
              let Some(group) = self.pdf_tiles.get(key) else { continue };
              pass.set_bind_group(1, group, &[]);
              let n = pdf_start[*i] + j as u32;
              pass.draw(0..6, n..n + 1);
            }
          }
          if has_highlighter && let Some([x, y, w, h]) = pixel_rect(view, scene.pdf[*i].rect) {
            pass.set_scissor_rect(x, y, w, h);
            pass.set_pipeline(&self.multiply);
            pass.set_bind_group(0, &self.layer.as_ref().expect("layer").1, &[]);
            pass.draw(0..3, 0..1);
            pass.set_scissor_rect(0, 0, size.0, size.1);
          }
        }
        Cmd::Text(_) => {
          if let Err(e) = self.text[batch].render(&self.atlas, &self.viewport, &mut pass) {
            log_error(&format!("text render failed: {e}"));
          }
          batch += 1;
        }
      }
    }
  }
}

/// `ranges` sorted, touching or overlapping ones joined.
fn merged(ranges: impl Iterator<Item = std::ops::Range<u32>>) -> Vec<std::ops::Range<u32>> {
  let mut all: Vec<_> = ranges.collect();
  all.sort_unstable_by_key(|r| r.start);
  let mut out: Vec<std::ops::Range<u32>> = Vec::with_capacity(all.len());
  for r in all {
    match out.last_mut() {
      Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
      _ => out.push(r),
    }
  }
  out
}

pub(crate) fn intersects(a: oxnote_core::Rect, b: oxnote_core::Rect) -> bool {
  a.origin.x <= b.right() && b.origin.x <= a.right() && a.origin.y <= b.bottom() && b.origin.y <= a.bottom()
}

pub(crate) fn log_error(msg: &str) {
  #[cfg(not(target_arch = "wasm32"))]
  eprintln!("oxnote-canvas: {msg}");
  #[cfg(target_arch = "wasm32")]
  let _ = msg;
}
