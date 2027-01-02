//! GPU side: pipelines, per-page buffers and textures, and the frame.

use bytemuck::{Pod, Zeroable};
use glyphon::{Cache, ColorMode, Resolution, SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
use std::sync::OnceLock;

use oxnote_core::{ContentHash, Point, Rect, Stroke};
use wgpu::util::DeviceExt;

use crate::background::{self, LineRect};
use crate::detail::{self, LEVELS};
use crate::fonts::Fonts;
use crate::gpu_timer::GpuTimer;
use crate::images::{Decoded, ImageKey};
use crate::ink_buffer::{CHUNK_BYTES, InkBuffer};
use crate::ink_tiles::{DEFAULT_INK_GPU_BUDGET, DEFAULT_INK_UPLOAD_BUDGET, InkTileCache};
use crate::owners::{self, Instances, Owners, SHAPE_BYTES, Windows};
use crate::parts::{FLAT_WASTE, Followup};
use crate::pdf::{PdfTileKey, TileCache, Upload};
use crate::places::{Insert, Places};
use crate::preview::{Mark, Preview};
use crate::scene::{Cmd, PlaceholderBox, Run, Scene, StrokeLevels, StrokeShapes, visible_runs};
use crate::shape::{self, Shape};
use crate::stage::{Pixels, Spare, StagedTile, write_rows};
use crate::view::View;

/// Pictures that the page colour below lifted highlighter ink leaves out; more cost more parts than they save.
const MAX_HOLES: usize = 4;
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
  /// Bytes sent of the other ink: coarse levels, highlighter ink, and all of a page without tiles.
  pub level_upload_bytes: u64,
}

impl ShapeStats {
  fn draw(
    &mut self,
    pass: &mut wgpu::RenderPass<'_>,
    buffer: &Instances,
    windows: Option<&owners::Windows>,
    range: std::ops::Range<u32>,
  ) {
    self.instances += range.len() as u64;
    self.draws += owners::draw(pass, buffer, windows, range);
  }
}

/// What the last frame did, for traces.
#[derive(Debug, Default, Clone, Copy)]
pub struct FrameStats {
  /// Why the page was drawn again; `None` when the frame reused it.
  pub redraw: Option<&'static str>,
  /// Only the surroundings of the highlighter ink in progress were drawn.
  pub patch: bool,
  /// Bytes sent to the GPU since the frame before.
  pub image_upload_bytes: u64,
  pub pdf_upload_bytes: u64,
  /// PDF tiles sent.
  pub pdf_uploads: usize,
  /// Ink tiles in view still to upload.
  pub ink_missing: usize,
  /// Decoded images waiting for their upload.
  pub images_pending: usize,
  /// Time to hand the frame to the GPU, in ms (0 on the web).
  pub submit_ms: f32,
  /// GPU time of a recent frame, in ms, while [`crate::Canvas::time_gpu`] is on.
  pub gpu_ms: Option<f32>,
}

#[derive(Debug, Default)]
struct Uploaded {
  images: u64,
  pdf: u64,
  pdf_tiles: usize,
}

/// Pixels of the target: x, y, width, height.
type PixelRect = [u32; 4];

/// An uploaded PDF tile.
pub struct PdfTile {
  group: wgpu::BindGroup,
  texture: wgpu::Texture,
}

pub struct Renderer {
  pub shape_stats: ShapeStats,
  pub frame: FrameStats,
  /// Since the last frame.
  uploaded: Uploaded,
  /// Copied into their textures by the next frame.
  staged: Vec<StagedTile>,
  /// Measures the GPU time of the frames while it is set.
  pub timer: Option<GpuTimer>,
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
  /// `shapes` without the code for bent pieces, which takes the GPU less time where no bend shows; `None` where
  /// `shapes` has none either.
  straight: Late<wgpu::RenderPipeline>,
  highlighter: wgpu::RenderPipeline,
  images: wgpu::RenderPipeline,
  /// Images and PDF tiles with the highlighter layer multiplied into them.
  images_tinted: wgpu::RenderPipeline,
  /// Fades the highlighter layer where an image hides it.
  images_hide: wgpu::RenderPipeline,
  image_layout: wgpu::BindGroupLayout,
  sampler: wgpu::Sampler,
  composite: wgpu::RenderPipeline,
  /// The highlighter layer over a placeholder box.
  multiply: wgpu::RenderPipeline,
  /// Empties the highlighter layer where a PDF page or a placeholder box hides it.
  clear: wgpu::RenderPipeline,
  composite_layout: wgpu::BindGroupLayout,
  /// Copies the page cache to the target: `composite.wgsl` without blending.
  blit: wgpu::RenderPipeline,
  /// The lifted highlighter ink over the page cache, as if the page had been drawn with it.
  lifted: Late<LiftedPipelines>,
  /// Where it is drawn, with what lies below the highlighter layer there.
  lift_areas: Dynamic,
  /// Bind group layout for lifted highlighter ink on see-through pictures (`lift_through.wgsl`).
  through_inputs: wgpu::BindGroupLayout,
  lift_through: Dynamic,
  /// Makes the target opaque again.
  opaque: wgpu::RenderPipeline,
  /// An empty highlighter layer, for a page without highlighter ink.
  no_layer: Layer,
  /// The page as last rendered, below the overlays.
  cache: Option<PageCache>,
  /// Bumped by every change to what the page draws; part of the cache key.
  generation: u64,
  /// What bumped `generation` last.
  changed: &'static str,
  /// Frames that rendered the page instead of drawing it from the cache.
  page_renders: u64,
  /// Frames that drew only the surroundings of moving highlighter ink into the cached page.
  page_patches: u64,
  /// Pixels those covered.
  patched_px: u64,
  /// The picture is read back and not shown: with nothing above the page, its cache is as good as `target`.
  pub read_back: bool,
  /// The last frame left `target` as it was for that reason.
  bare: bool,
  composites: u64,
  /// On a software adapter only.
  warm: Option<Warm>,
  warmed: u64,
  /// Draw only this much of the target for now, from its top left corner; `None` for all of it.
  pub part: Option<(u32, u32)>,
  /// The view scrolls: content ahead that is large is worth its memory.
  pub scrolling: bool,
  /// Where what the page draws changed since it was drawn, while the rest of it stays good (page points).
  dirty: Option<Rect>,
  /// The wet highlighter ink as uploaded.
  wet_highlighter: Vec<Shape>,
  /// Previous instances for mixed overlays. A single wet curve keeps its own prefix.
  wet_ink: Vec<Shape>,
  /// The largest [`Shape::off_chord`] of it up to each instance.
  wet_off_chord: Vec<f32>,
  /// Bounds of the highlighter ink added since the upload, and of all that this wet ink covered so far.
  delta_bounds: Option<Rect>,
  wet_bounds: Option<Rect>,
  /// Bounds of the lifted highlighter ink before the lift offset.
  lifted_bounds: Option<Rect>,
  /// Per-stroke coverage: fragment storage buffers on WebGPU/native, `Rgba32Float` data textures on WebGL2; `None`
  /// only if the device cannot hold even a 2048-texel-wide texture.
  owners: Option<Owners>,
  /// Test hook: draw this level of detail whatever the zoom.
  forced_level: Option<usize>,
  /// The highlighter layer of the page in the cache.
  layer: Option<Layer>,
  /// The cached page was drawn with `layer`; else its content is something else.
  layer_drawn: bool,
  /// The lifted highlighter ink of this frame, while `layer` is in use; dropped when the lift ends.
  lift_layer: Option<Layer>,
  atlas: TextAtlas,
  viewport: Viewport,
  text: Vec<TextRenderer>,
  swash: SwashCache,
  page: Option<PageGpu>,
  overlay: Overlay,
  /// The part of `Overlay::delta` that the page draws.
  pub places: Places,
  marks: wgpu::RenderPipeline,
  mark: Dynamic,
  pub pdf_tiles: TileCache<PdfTile>,
  pub spare: Spare,
  pdf_quads: Dynamic,
  /// Background lines of the last frame.
  lines: Dynamic,
  /// Decoded images of the current page not uploaded yet, by texture index.
  pending_images: Vec<(usize, Decoded)>,
  /// Of prepared pages, sent so far.
  geometry_bytes: u64,
  /// Budget of uploaded full-detail ink tiles.
  ink_budget: u64,
  /// Ink tile bytes uploaded per frame.
  pub ink_upload_budget: u64,
  /// Tiles in view that the last frame drew at a coarser level: they were not uploaded yet.
  ink_missing: usize,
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
  picture: Picture,
  bytes: u64,
  used: u64,
}

#[derive(Clone)]
struct Picture {
  group: wgpu::BindGroup,
  /// See [`Decoded::opaque`].
  opaque: bool,
}

/// Pipelines for lifted highlighter ink over the page cache and see-through pictures.
struct LiftedPipelines {
  lift: wgpu::RenderPipeline,
  /// On one picture over the bare page.
  single: wgpu::RenderPipeline,
  /// Where several overlap: what darkens, then what lightens the target.
  pictures: [wgpu::RenderPipeline; 2],
  paper: [wgpu::RenderPipeline; 2],
}

/// Inputs to build [`LiftedPipelines`] on demand or in the background.
struct LiftedSpec {
  format: wgpu::TextureFormat,
  uniform_layout: wgpu::BindGroupLayout,
  composite_layout: wgpu::BindGroupLayout,
  through_inputs: wgpu::BindGroupLayout,
  image_layout: wgpu::BindGroupLayout,
}

impl LiftedSpec {
  fn build_lift(&self, device: &wgpu::Device) -> wgpu::RenderPipeline {
    let rect_buffers = [Some(wgpu::VertexBufferLayout {
      array_stride: std::mem::size_of::<LineRect>() as u64,
      step_mode: wgpu::VertexStepMode::Instance,
      attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4],
    })];
    pipeline(
      device,
      "oxnote lifted highlighter",
      &[
        &self.uniform_layout,
        &self.composite_layout,
        &self.composite_layout,
        &self.composite_layout,
      ],
      &shader(
        device,
        "oxnote lift",
        &format!("{COMMON}\n{}", include_str!("shaders/lift.wgsl")),
      ),
      &rect_buffers,
      self.format,
      None,
    )
  }

  fn through_module(device: &wgpu::Device) -> wgpu::ShaderModule {
    shader(
      device,
      "oxnote lift through pictures",
      &format!("{COMMON}\n{}", include_str!("shaders/lift_through.wgsl")),
    )
  }

  fn build_through(
    &self,
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    entry: &str,
    blend: Option<wgpu::BlendState>,
  ) -> wgpu::RenderPipeline {
    let glass_attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4];
    let glass_buffers = [Some(wgpu::VertexBufferLayout {
      array_stride: std::mem::size_of::<Glass>() as u64,
      step_mode: wgpu::VertexStepMode::Instance,
      attributes: &glass_attrs,
    })];
    pipeline_with(
      device,
      "oxnote lifted highlighter on a picture",
      &[&self.uniform_layout, &self.through_inputs, &self.image_layout],
      module,
      entry,
      &glass_buffers,
      self.format,
      blend,
    )
  }

  fn build(self, device: &wgpu::Device) -> LiftedPipelines {
    let lift = self.build_lift(device);
    let module = Self::through_module(device);
    let less = through_blend(
      wgpu::BlendOperation::ReverseSubtract,
      add_blend(wgpu::BlendFactor::Zero, wgpu::BlendFactor::One),
    );
    let more = through_blend(
      wgpu::BlendOperation::Add,
      add_blend(wgpu::BlendFactor::Zero, wgpu::BlendFactor::OneMinusSrcAlpha),
    );
    LiftedPipelines {
      lift,
      single: self.build_through(device, &module, "fs", None),
      pictures: [
        self.build_through(device, &module, "fs_picture_less", less),
        self.build_through(device, &module, "fs_picture", more),
      ],
      paper: [
        self.build_through(device, &module, "fs_paper_less", less),
        self.build_through(device, &module, "fs_paper", more),
      ],
    }
  }
}

/// Part of a see-through picture over one colour of the bare page.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Glass {
  /// In target pixels.
  rect: [f32; 4],
  color: [f32; 4],
  /// Where the whole picture is on the page.
  picture: [f32; 4],
}

/// What lies below lifted highlighter ink, as [`Renderer::lift_areas`] cuts it up.
#[derive(Default)]
struct LiftAreas {
  /// The page colour and its lines, then from `pictures` on what covers those (alpha 0).
  areas: Vec<LineRect>,
  pictures: u32,
  /// See-through pictures, bottom first, each with the end of its part of `glass`; the bare page in `stacked` follows.
  see_through: Vec<(Picture, u32)>,
  glass: Vec<Glass>,
  /// The pixels where those overlap.
  stacked: Option<PixelRect>,
}

/// Lifted highlighter ink ready to go over the page cache.
struct Lifted {
  /// The pixels it can touch.
  clip: PixelRect,
  below: LiftAreas,
  /// The page cache and the layers, with see-through pictures.
  inputs: Option<wgpu::BindGroup>,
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

  /// Drops every image, whatever the budget.
  pub fn clear(&mut self) {
    self.entries.clear();
    self.bytes = 0;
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

  fn insert(&mut self, key: ImageKey, picture: Picture, bytes: u64) {
    if let Some(old) = self.entries.insert(
      key,
      GpuImage {
        picture,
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

/// A texture of highlighter ink and its bind group.
struct Layer {
  view: wgpu::TextureView,
  group: wgpu::BindGroup,
  size: (u32, u32),
}

/// Drawn, then shown, and copied into another one when the size changes.
const CARRIED: wgpu::TextureUsages = wgpu::TextureUsages::RENDER_ATTACHMENT
  .union(wgpu::TextureUsages::TEXTURE_BINDING)
  .union(wgpu::TextureUsages::COPY_SRC)
  .union(wgpu::TextureUsages::COPY_DST);

/// A page without pictures and with less than this in sight is drawn faster than copied: by up to 0.4 ms in Mesa's
/// llvmpipe, where 50 to 100 strokes of 30 points or 15 lines of text are even (M25-3).
const LIGHT_SHAPES: u64 = 1000;
const LIGHT_TEXT_PX: f32 = 300.0;

/// Offscreen copy of everything below the overlays (`delta`, `wet`), at the target's size and format.
struct PageCache {
  texture: wgpu::Texture,
  group: wgpu::BindGroup,
  size: (u32, u32),
  /// What the texture holds, `None` before it holds anything.
  key: Option<PageKey>,
  /// The part of the texture that holds it.
  drawn: PixelRect,
  /// The images and PDF tiles in it, with their places on the page.
  pictures: Vec<(Rect, u64)>,
  /// See [`LIGHT_SHAPES`].
  light: bool,
}

/// Everything the page picture depends on. Content still to come is not part of it: the picture stays good until
/// something that it shows arrives.
#[derive(Clone, Copy, PartialEq)]
struct PageKey {
  view: View,
  generation: u64,
  /// The images and PDF tiles it draws.
  pictures: u64,
}

/// Instances of one level of detail with their storage windows, built the first time the level is drawn.
struct LevelGpu {
  shapes: Option<InkBuffer>,
  /// `None` until drawn, and always without `Renderer::owners`.
  windows: Option<Windows>,
}

/// Static per-page data, uploaded on `set_page`.
struct PageGpu {
  motion_tolerance: Option<f32>,
  /// Ink per level of detail.
  levels: [LevelGpu; LEVELS],
  /// `Scene::flat`, with room to grow.
  flat: LevelGpu,
  /// Highlighter ink, full detail only.
  highlighter: Option<InkBuffer>,
  highlighter_len: u32,
  quads: Option<wgpu::Buffer>,
  /// `None` until uploaded.
  textures: Vec<Option<Picture>>,
  /// Total RGBA bytes (including mips) of uploaded textures in `textures`.
  image_bytes: u64,
  /// Full-detail ink tiles of a tiled page, uploaded while in view.
  tiles: InkTileCache<TileGpu>,
  /// A tile whose instances did not fit in one frame's upload budget.
  filling: Option<Filling>,
  /// Per `Scene::images` entry, what its placeholder shapes hold on the GPU (uploaded: `Failed`).
  marks: Vec<ImageMark>,
  /// [`PlaceholderBox::image`] of the page's boxes.
  boxes: Vec<Option<usize>>,
  /// `Prints::placeholders` of the page: where in `flat` `marks` applies. `None` once blocks were laid out alone.
  placeholders: Option<u64>,
}

struct TileGpu {
  shapes: InkBuffer,
  windows: Option<Windows>,
}

struct Filling {
  tile: u32,
  buffer: InkBuffer,
  /// The first stroke and instance still to write.
  stroke: usize,
  at: u32,
}

impl PageGpu {
  /// Whether `b` is drawn: one for an image loaded on demand only until that is there.
  fn shows(&self, b: &PlaceholderBox) -> bool {
    self.shows_box_of(b.image)
  }

  fn shows_box_of(&self, image: Option<usize>) -> bool {
    image.is_none_or(|i| self.marks[i] != ImageMark::Hidden)
  }

  /// The buffer holding a stroke's instances at `level`: highlighters at level 0 only, full detail of a tiled stroke in
  /// its tile while uploaded.
  fn buffer(&mut self, highlighter: bool, level: usize, tile: Option<u32>) -> Option<&mut InkBuffer> {
    match tile {
      Some(t) => self.tiles.get_mut(t).map(|g| &mut g.shapes),
      None if highlighter => self.highlighter.as_mut().filter(|_| level == 0),
      None => self.levels[level].shapes.as_mut(),
    }
  }

  fn put_back(&mut self, queue: &wgpu::Queue, r: &StrokeShapes, levels: &[Vec<Shape>; LEVELS]) {
    for (level, shapes) in levels.iter().enumerate() {
      let range = &r.ranges[level];
      let tile = if level == 0 && !r.highlighter { r.tile } else { None };
      if range.is_empty() || shapes.len() != range.len() {
        continue;
      }
      if let Some(buffer) = self.buffer(r.highlighter, level, tile)
        && range.end <= buffer.len()
      {
        buffer.write(queue, range.start, shapes);
      }
    }
  }
}

fn flat_gpu(device: &wgpu::Device, queue: &wgpu::Queue, owners: Option<&Owners>, scene: &Scene) -> LevelGpu {
  let n = scene.flat.len();
  // full once so much of it is unused that it is put together anew
  let room = n + (n / 2).max(FLAT_WASTE);
  let shapes = (n > 0).then(|| InkBuffer::roomy((device, queue), owners, &scene.flat, room, scene.prints.flat));
  LevelGpu { shapes, windows: None }
}

/// The rects of the page's pictures. Not mapped: a lost device gives no memory for that, and wgpu panics then.
fn quads(device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene) -> Option<wgpu::Buffer> {
  let rect = |r: Rect| [r.origin.x, r.origin.y, r.size.width, r.size.height];
  let rects: Vec<[f32; 4]> = scene.images.iter().map(|q| rect(q.rect)).collect();
  (!rects.is_empty()).then(|| {
    let bytes = bytemuck::cast_slice(&rects);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("oxnote image quads"),
      size: bytes.len() as u64,
      usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
      mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, bytes);
    buffer
  })
}

/// `v` in points grown by the farthest a shape's quad reaches past its bounds (antialiasing, hairline minimum): what
/// a frame that shows `v` cannot skip.
fn cull_rect(view: &View, v: Rect) -> Rect {
  let margin = 2.0 / view.px_per_pt();
  Rect::new(
    v.origin.x - margin,
    v.origin.y - margin,
    v.size.width + 2.0 * margin,
    v.size.height + 2.0 * margin,
  )
}

/// The page area pixels `px` show.
fn page_rect(view: &View, px: PixelRect) -> Rect {
  let k = view.px_per_pt();
  let at = view.to_page(Point::new(px[0] as f32, px[1] as f32));
  Rect::new(at.x, at.y, px[2] as f32 / k, px[3] as f32 / k)
}

/// Whether pixels `px` show no pictures and little text.
fn little_else(scene: &Scene, view: &View, px: PixelRect) -> bool {
  let area = page_rect(view, px);
  let height = |r: Rect| r.bottom().min(area.bottom()) - r.origin.y.max(area.origin.y);
  let texts = scene.texts.iter().map(|t| t.rect()).filter(|r| intersects(*r, area));
  scene.images.is_empty() && scene.pdf.is_empty() && texts.map(height).sum::<f32>() * view.px_per_pt() < LIGHT_TEXT_PX
}

/// The pixels both cover; `None` if there are none.
fn overlap(a: PixelRect, b: PixelRect) -> Option<PixelRect> {
  let (x, y) = (a[0].max(b[0]), a[1].max(b[1]));
  let (r, l) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
  (r > x && l > y).then(|| [x, y, r - x, l - y])
}

/// The smallest rectangle around both.
fn joined(a: PixelRect, b: PixelRect) -> PixelRect {
  let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
  let (r, l) = ((a[0] + a[2]).max(b[0] + b[2]), (a[1] + a[3]).max(b[1] + b[3]));
  [x, y, r - x, l - y]
}

/// What two rectangles in fractions of pixels share; `None` if nothing. Gives `b` itself where `a` covers it.
fn cut(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
  let axis = |i: usize| {
    let (from, to) = (a[i].max(b[i]), (a[i] + a[i + 2]).min(b[i] + b[i + 2]));
    let size = if from == b[i] && to == b[i] + b[i + 2] {
      b[i + 2]
    } else {
      to - from
    };
    (to > from).then_some((from, size))
  };
  let ((x, w), (y, h)) = (axis(0)?, axis(1)?);
  Some([x, y, w, h])
}

/// `a` without what `hole` covers of it, in up to four parts.
fn around(a: [f32; 4], hole: [f32; 4]) -> Vec<[f32; 4]> {
  let Some([x, y, w, h]) = cut(a, hole) else {
    return vec![a];
  };
  let (right, bottom) = (a[0] + a[2], a[1] + a[3]);
  let parts = [
    [a[0], a[1], a[2], y - a[1]],
    [a[0], y + h, a[2], bottom - (y + h)],
    [a[0], y, x - a[0], h],
    [x + w, y, right - (x + w), h],
  ];
  parts.into_iter().filter(|[.., w, h]| *w > 0.0 && *h > 0.0).collect()
}

/// Every pixel ink within `rect` can touch.
fn touched_pixels(view: &View, rect: Rect) -> Option<PixelRect> {
  let k = view.px_per_pt();
  let r = cull_rect(view, rect);
  let (max_x, max_y) = (view.size_px.0 as f32, view.size_px.1 as f32);
  let edge = |v: f32, max: f32| v.clamp(0.0, max) as u32;
  let x0 = edge(((r.origin.x - view.origin.x) * k).floor(), max_x);
  let y0 = edge(((r.origin.y - view.origin.y) * k).floor(), max_y);
  let x1 = edge(((r.right() - view.origin.x) * k).ceil(), max_x);
  let y1 = edge(((r.bottom() - view.origin.y) * k).ceil(), max_y);
  (x1 > x0 && y1 > y0).then(|| [x0, y0, x1 - x0, y1 - y0])
}

pub(crate) fn union(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
  match (a, b) {
    (Some(a), Some(b)) => Some(a.union(&b)),
    (a, b) => a.or(b),
  }
}

pub(crate) fn bounds(shapes: &[Shape]) -> Option<Rect> {
  shapes.iter().map(Shape::bounds).fold(None, |a, b| union(a, Some(b)))
}

/// The target pixels `rect` covers; `None` if it is out of view.
fn pixel_rect(view: &View, rect: Rect) -> Option<PixelRect> {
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
  /// Rewritten as a whole.
  fn write<T: Pod>(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, items: &[T]) {
    self.len = items.len() as u32;
    if items.is_empty() {
      return;
    }
    let bytes: &[u8] = bytemuck::cast_slice(items);
    if self.buffer.as_ref().is_none_or(|b| b.size() < bytes.len() as u64) {
      // doubling keeps a growing wet stroke from reallocating on every input event
      let size = (bytes.len() as u64).next_power_of_two().max(4096);
      self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("oxnote dynamic shapes"),
        size,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
      }));
    }
    queue.write_buffer(self.buffer.as_ref().expect("buffer"), 0, bytes);
  }

  fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
    self.draw_part(pass, 0..self.len);
  }

  fn draw_part(&self, pass: &mut wgpu::RenderPass<'_>, part: std::ops::Range<u32>) {
    if let Some(buffer) = self.buffer.as_ref().filter(|_| !part.is_empty()) {
      pass.set_vertex_buffer(0, buffer.slice(..));
      pass.draw(0..6, part);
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

/// Ink instances with their storage windows, which cover the whole room and so change only when that is reallocated.
#[derive(Default)]
struct Strokes {
  room: Option<Instances>,
  len: u32,
  windows: Option<Windows>,
  /// The farthest any of them goes from its chord, in points.
  off_chord: f32,
}

impl Strokes {
  fn write(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, owners: Option<&Owners>, ink: &mut [Shape]) {
    owners::link_strokes(ink);
    self.off_chord = shape::off_chord(ink);
    self.write_from(device, queue, owners, ink, 0);
  }

  /// `ink`, linked, whose first `same` instances are there already.
  fn write_from(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    owners: Option<&Owners>,
    ink: &[Shape],
    mut same: usize,
  ) {
    self.len = ink.len() as u32;
    if ink.is_empty() {
      return;
    }
    if self.room.as_ref().is_none_or(|r| r.len() < self.len) {
      let bytes = (size_of_val(ink) as u64).next_power_of_two().max(4096);
      let room = Instances::new(device, owners, (bytes / SHAPE_BYTES) as u32);
      self.windows = owners.and_then(|o| o.windows(device, &room));
      self.room = Some(room);
      same = 0;
    }
    if same < ink.len() {
      self
        .room
        .as_ref()
        .expect("room")
        .write(queue, same as u32, &ink[same..]);
    }
  }

  fn bytes(&self) -> u64 {
    self.room.as_ref().map_or(0, Instances::bytes)
  }

  fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
    self.draw_from(pass, 0);
  }

  fn draw_from(&self, pass: &mut wgpu::RenderPass<'_>, first: u32) {
    if let Some(room) = self.room.as_ref().filter(|_| self.len > first) {
      owners::draw(pass, room, self.windows.as_ref(), first..self.len);
    }
  }

  /// Draws strokes that lie within the page.
  fn insert(&self, pass: &mut wgpu::RenderPass<'_>, stats: &mut ShapeStats, insert: &Insert, visible: Rect) {
    if let Some(room) = &self.room
      && insert.bounds.is_some_and(|b| intersects(b, visible))
    {
      stats.draw(pass, room, self.windows.as_ref(), insert.shapes.clone());
    }
  }
}

impl Overlay {
  fn has_highlighter(&self) -> bool {
    self.delta_highlighter.len > 0 || self.wet_highlighter.len > 0
  }
}

/// llvmpipe compiles for each size a texture has when a shader first reads it, which takes 8 ms. A bare page would leave
/// that to the first sample of a pen, so its cache is read into one pixel at a new size.
struct Warm {
  pixel: wgpu::TextureView,
  sizes: RecentSizes,
}

/// The last sizes at which the page cache was read, the oldest first. The pixel takes 0.8 ms at each step of a resize,
/// so sizes met before go without.
#[derive(Default)]
struct RecentSizes(VecDeque<(u32, u32)>);

impl RecentSizes {
  const MOST: usize = 256;

  /// Whether `size` is a new one.
  fn add(&mut self, size: (u32, u32)) -> bool {
    if self.0.contains(&size) {
      return false;
    }
    if self.0.len() == Self::MOST {
      self.0.pop_front();
    }
    self.0.push_back(size);
    true
  }
}

#[test]
fn a_long_resize_does_not_grow_the_list_of_sizes() {
  let mut sizes = RecentSizes::default();
  assert!((0..1000).all(|w| sizes.add((w, 700))));
  assert_eq!(sizes.0.len(), RecentSizes::MOST);
  assert!(!sizes.add((999, 700)), "a recent one is known");
  assert!(sizes.add((0, 700)), "the oldest went");
}

fn compiles_when_drawing(adapter: wgpu::DeviceType) -> bool {
  adapter == wgpu::DeviceType::Cpu
}

#[test]
fn only_a_software_adapter_is_warmed() {
  use wgpu::DeviceType::*;
  assert!(compiles_when_drawing(Cpu));
  assert!(
    ![Other, IntegratedGpu, DiscreteGpu, VirtualGpu]
      .into_iter()
      .any(compiles_when_drawing)
  );
}

fn layer(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, size: (u32, u32)) -> Layer {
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
    usage: CARRIED,
    texture_binding_view_dimension: None,
    view_formats: &[],
  });
  let view = texture.create_view(&Default::default());
  let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
    label: Some("oxnote highlighter layer"),
    layout,
    entries: &[wgpu::BindGroupEntry {
      binding: 0,
      resource: wgpu::BindingResource::TextureView(&view),
    }],
  });
  Layer { view, group, size }
}

/// The layer in `slot`, created or resized as needed.
fn sized_layer<'a>(
  slot: &'a mut Option<Layer>,
  device: &wgpu::Device,
  layout: &wgpu::BindGroupLayout,
  size: (u32, u32),
) -> &'a Layer {
  if slot.as_ref().is_none_or(|l| l.size != size) {
    *slot = Some(layer(device, layout, size));
  }
  slot.as_ref().expect("layer")
}

fn shader(device: &wgpu::Device, label: &str, src: &str) -> wgpu::ShaderModule {
  #[cfg(test)]
  let src = &tests::strict(src);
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
  pipeline_with(device, label, layouts, module, "fs", buffers, format, blend)
}

/// [`pipeline`] with another fragment entry point.
#[allow(clippy::too_many_arguments)]
fn pipeline_with(
  device: &wgpu::Device,
  label: &str,
  layouts: &[&wgpu::BindGroupLayout],
  module: &wgpu::ShaderModule,
  fragment: &str,
  buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
  format: wgpu::TextureFormat,
  blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
  pipeline_entries(device, label, layouts, module, ("vs", fragment), buffers, format, blend)
}

/// [`pipeline`] with other vertex and fragment entry points.
#[allow(clippy::too_many_arguments)]
fn pipeline_entries(
  device: &wgpu::Device,
  label: &str,
  layouts: &[&wgpu::BindGroupLayout],
  module: &wgpu::ShaderModule,
  (vertex, fragment): (&str, &str),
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
      entry_point: Some(vertex),
      compilation_options: Default::default(),
      buffers,
    },
    fragment: Some(wgpu::FragmentState {
      module,
      entry_point: Some(fragment),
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

/// Progress of one step of [`RendererBuilder::step`] / [`crate::CanvasBuilder::step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildPhase {
  Pipelines,
  Warmup,
  Done,
}

/// Ink that goes no farther from its chords than this, in pixels, is drawn straight: [`Renderer::straight`] draws it as
/// [`Renderer::shapes`] does, where bends begin to fade in from here (`BEND_LO_PX` in shapes.wgsl). A page at 100 % seldom
/// has more.
const STRAIGHT_PX: f32 = 0.3;
const PIPELINE_STEPS: usize = 22;
const WARMUP_STEPS: usize = 20;

struct WarmupResources {
  target_view: wgpu::TextureView,
  hl_view: wgpu::TextureView,
  image_group: wgpu::BindGroup,
  through_group: wgpu::BindGroup,
  /// For the pipelines without per-stroke coverage, then for the one with it.
  shape_buf: wgpu::Buffer,
  ink: Strokes,
  quad_buf: wgpu::Buffer,
  rect_buf: wgpu::Buffer,
  glass_buf: wgpu::Buffer,
  mark_buf: wgpu::Buffer,
}

/// Builds a [`Renderer`] one pipeline (and optionally one 1x1 hidden warm-up draw) per step so web GPU switches stay
/// non-blocking on ANGLE/Metal while the old canvas keeps drawing.
pub struct RendererBuilder {
  format: wgpu::TextureFormat,
  warm: Option<Warm>,
  uniforms: wgpu::Buffer,
  uniform_layout: wgpu::BindGroupLayout,
  uniform_group: wgpu::BindGroup,
  lift_uniforms: wgpu::Buffer,
  lift_group: wgpu::BindGroup,
  owners: Option<Owners>,
  image_layout: wgpu::BindGroupLayout,
  composite_layout: wgpu::BindGroupLayout,
  through_inputs: wgpu::BindGroupLayout,
  sampler: wgpu::Sampler,
  no_layer: Layer,
  curves: bool,
  shapes_module: Option<wgpu::ShaderModule>,
  /// Pipelines can be made on several threads at once.
  #[cfg(not(target_arch = "wasm32"))]
  threads: bool,
  image_module: Option<wgpu::ShaderModule>,
  composite_module: Option<wgpu::ShaderModule>,
  through_module: Option<wgpu::ShaderModule>,
  shapes: Option<wgpu::RenderPipeline>,
  straight: Option<wgpu::RenderPipeline>,
  highlighter: Option<wgpu::RenderPipeline>,
  images: Option<wgpu::RenderPipeline>,
  images_tinted: Option<wgpu::RenderPipeline>,
  images_hide: Option<wgpu::RenderPipeline>,
  composite: Option<wgpu::RenderPipeline>,
  multiply: Option<wgpu::RenderPipeline>,
  clear: Option<wgpu::RenderPipeline>,
  blit: Option<wgpu::RenderPipeline>,
  lift: Option<wgpu::RenderPipeline>,
  through_single: Option<wgpu::RenderPipeline>,
  through_pic_less: Option<wgpu::RenderPipeline>,
  through_pic_more: Option<wgpu::RenderPipeline>,
  through_paper_less: Option<wgpu::RenderPipeline>,
  through_paper_more: Option<wgpu::RenderPipeline>,
  opaque: Option<wgpu::RenderPipeline>,
  background: Option<wgpu::RenderPipeline>,
  marks: Option<wgpu::RenderPipeline>,
  atlas: Option<TextAtlas>,
  viewport: Option<Viewport>,
  text: Vec<TextRenderer>,
  swash: SwashCache,
  warmup: Option<WarmupResources>,
  step: usize,
}

/// What an ink pipeline is made of, also on another thread.
struct Ink {
  source: String,
  uniforms: wgpu::BindGroupLayout,
  /// The layout of [`Owners`], and whether they are in a storage buffer.
  owners: Option<(wgpu::BindGroupLayout, bool)>,
  format: wgpu::TextureFormat,
}

impl Ink {
  fn build(&self, device: &wgpu::Device) -> wgpu::RenderPipeline {
    self.pipeline(device, &self.module(device))
  }

  fn module(&self, device: &wgpu::Device) -> wgpu::ShaderModule {
    shader(device, "oxnote shapes", &self.source)
  }

  fn pipeline(&self, device: &wgpu::Device, module: &wgpu::ShaderModule) -> wgpu::RenderPipeline {
    let attributes = shape_vertex_attrs();
    let buffers = [Some(shape_buffer(&attributes))];
    let (layouts, entries, buffers) = match &self.owners {
      Some((owners, true)) => (vec![&self.uniforms, owners], ("vs", "fs"), &buffers[..]),
      Some((owners, false)) => (vec![&self.uniforms, owners], ("vs_tex", "fs"), &[][..]),
      None => (vec![&self.uniforms], ("vs", "fs_plain"), &buffers[..]),
    };
    let blend = Some(wgpu::BlendState::ALPHA_BLENDING);
    pipeline_entries(
      device,
      "oxnote shapes",
      &layouts,
      module,
      entries,
      buffers,
      self.format,
      blend,
    )
  }

  fn highlighter(&self, device: &wgpu::Device, module: &wgpu::ShaderModule) -> wgpu::RenderPipeline {
    let max = wgpu::BlendComponent {
      src_factor: wgpu::BlendFactor::One,
      dst_factor: wgpu::BlendFactor::One,
      operation: wgpu::BlendOperation::Max,
    };
    // max blending already covers overlapping highlighter segments once
    pipeline_entries(
      device,
      "oxnote highlighter",
      &[&self.uniforms],
      module,
      ("vs", "fs_plain"),
      &[Some(shape_buffer(&shape_vertex_attrs()))],
      HIGHLIGHTER_FORMAT,
      Some(wgpu::BlendState { color: max, alpha: max }),
    )
  }
}

type BuildLate<T> = Box<dyn FnOnce(&wgpu::Device) -> T>;

/// A pipeline set that first frames can do without, made after the others so that the canvas starts sooner.
struct Late<T> {
  #[cfg(not(target_arch = "wasm32"))]
  value: Arc<OnceLock<T>>,
  #[cfg(target_arch = "wasm32")]
  value: OnceLock<T>,
  /// Not begun yet.
  make: Option<BuildLate<T>>,
  #[cfg(not(target_arch = "wasm32"))]
  thread: Option<Maker>,
}

impl<T> Default for Late<T> {
  fn default() -> Self {
    Self {
      value: Default::default(),
      make: None,
      #[cfg(not(target_arch = "wasm32"))]
      thread: None,
    }
  }
}

/// Is waited for when dropped: no driver may work on when the process ends.
#[cfg(not(target_arch = "wasm32"))]
struct Maker(Option<std::thread::JoinHandle<()>>);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Maker {
  fn drop(&mut self) {
    let _ = self.0.take().map(std::thread::JoinHandle::join);
  }
}

impl<T> Late<T> {
  fn ready(value: T) -> Self {
    Self {
      #[cfg(not(target_arch = "wasm32"))]
      value: Arc::new(value.into()),
      #[cfg(target_arch = "wasm32")]
      value: value.into(),
      make: None,
      #[cfg(not(target_arch = "wasm32"))]
      thread: None,
    }
  }

  fn deferred(make: impl FnOnce(&wgpu::Device) -> T + 'static) -> Self {
    Self {
      make: Some(Box::new(make)),
      ..Default::default()
    }
  }

  fn finish(&mut self, device: &wgpu::Device) {
    #[cfg(not(target_arch = "wasm32"))]
    {
      self.thread = None;
    }
    if let Some(make) = self.make.take() {
      let _ = self.value.set(make(device));
    }
  }

  fn get(&self) -> Option<&T> {
    self.value.get()
  }
}

#[cfg(not(target_arch = "wasm32"))]
fn late_on_thread(
  straight: Option<Ink>,
  lifted: LiftedSpec,
  device: &wgpu::Device,
) -> (Late<wgpu::RenderPipeline>, Late<LiftedPipelines>) {
  let straight_slot = Arc::new(OnceLock::new());
  let lifted_slot = Arc::new(OnceLock::new());
  let (s_into, l_into, dev) = (straight_slot.clone(), lifted_slot.clone(), device.clone());
  let s_fallback = straight.as_ref().map(|ink| Ink {
    source: ink.source.clone(),
    uniforms: ink.uniforms.clone(),
    owners: ink.owners.clone(),
    format: ink.format,
  });
  let l_fallback = LiftedSpec {
    format: lifted.format,
    uniform_layout: lifted.uniform_layout.clone(),
    composite_layout: lifted.composite_layout.clone(),
    through_inputs: lifted.through_inputs.clone(),
    image_layout: lifted.image_layout.clone(),
  };
  let thread = std::thread::Builder::new().name("oxnote pipelines".into());
  match thread.spawn(move || {
    if let Some(ink) = straight {
      let _ = s_into.set(ink.build(&dev));
    }
    let _ = l_into.set(lifted.build(&dev));
  }) {
    Ok(handle) => (
      Late {
        value: straight_slot,
        make: None,
        thread: None,
      },
      Late {
        value: lifted_slot,
        make: None,
        thread: Some(Maker(Some(handle))),
      },
    ),
    Err(_) => (
      s_fallback.map_or_else(Late::default, |ink| Late::deferred(move |d| ink.build(d))),
      Late::deferred(move |d| l_fallback.build(d)),
    ),
  }
}

fn shape_buffer(attributes: &[wgpu::VertexAttribute]) -> wgpu::VertexBufferLayout<'_> {
  wgpu::VertexBufferLayout {
    array_stride: SHAPE_BYTES,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes,
  }
}

fn shape_vertex_attrs() -> [wgpu::VertexAttribute; 6] {
  wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Uint32, 4 => Snorm16x2, 5 => Float32x4]
}

fn add_blend(src_factor: wgpu::BlendFactor, dst_factor: wgpu::BlendFactor) -> wgpu::BlendComponent {
  wgpu::BlendComponent {
    src_factor,
    dst_factor,
    operation: wgpu::BlendOperation::Add,
  }
}

fn through_blend(operation: wgpu::BlendOperation, alpha: wgpu::BlendComponent) -> Option<wgpu::BlendState> {
  Some(wgpu::BlendState {
    color: wgpu::BlendComponent {
      src_factor: wgpu::BlendFactor::DstAlpha,
      dst_factor: wgpu::BlendFactor::One,
      operation,
    },
    alpha,
  })
}

impl RendererBuilder {
  pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, curves: bool) -> Self {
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
    let composite_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
      label: Some("oxnote highlighter layer"),
      entries: &[texture_entry(0)],
    });
    let through_inputs = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
      label: Some("oxnote lifted highlighter on a picture"),
      entries: &[texture_entry(0), texture_entry(1), texture_entry(2)],
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
      label: Some("oxnote image"),
      mag_filter: wgpu::FilterMode::Linear,
      min_filter: wgpu::FilterMode::Linear,
      mipmap_filter: wgpu::MipmapFilterMode::Linear,
      ..Default::default()
    });
    let no_layer = layer(device, &composite_layout, (1, 1));
    // OpenGL does one thing at a time, and software makes its code when it draws
    #[cfg(not(target_arch = "wasm32"))]
    let threads = {
      let info = device.adapter_info();
      info.backend != wgpu::Backend::Gl && !compiles_when_drawing(info.device_type)
    };
    let warm = compiles_when_drawing(device.adapter_info().device_type).then(|| {
      let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("oxnote warm"),
        size: wgpu::Extent3d::default(),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        texture_binding_view_dimension: None,
        view_formats: &[],
      });
      Warm {
        pixel: texture.create_view(&Default::default()),
        sizes: RecentSizes::default(),
      }
    });
    Self {
      format,
      warm,
      uniforms,
      uniform_layout,
      uniform_group,
      lift_uniforms,
      lift_group,
      owners,
      image_layout,
      composite_layout,
      through_inputs,
      sampler,
      no_layer,
      curves,
      shapes_module: None,
      #[cfg(not(target_arch = "wasm32"))]
      threads,
      image_module: None,
      composite_module: None,
      through_module: None,
      shapes: None,
      straight: None,
      highlighter: None,
      images: None,
      images_tinted: None,
      images_hide: None,
      composite: None,
      multiply: None,
      clear: None,
      blit: None,
      lift: None,
      through_single: None,
      through_pic_less: None,
      through_pic_more: None,
      through_paper_less: None,
      through_paper_more: None,
      opaque: None,
      background: None,
      marks: None,
      atlas: None,
      viewport: None,
      text: Vec::new(),
      swash: SwashCache::new(),
      warmup: None,
      step: 0,
    }
  }

  fn ensure_image_module(&mut self, device: &wgpu::Device) -> &wgpu::ShaderModule {
    self.image_module.get_or_insert_with(|| {
      shader(
        device,
        "oxnote image",
        &format!("{COMMON}\n{}", include_str!("shaders/image.wgsl")),
      )
    })
  }

  fn ensure_composite_module(&mut self, device: &wgpu::Device) -> &wgpu::ShaderModule {
    self
      .composite_module
      .get_or_insert_with(|| shader(device, "oxnote composite", include_str!("shaders/composite.wgsl")))
  }

  fn ensure_through_module(&mut self, device: &wgpu::Device) -> &wgpu::ShaderModule {
    self
      .through_module
      .get_or_insert_with(|| LiftedSpec::through_module(device))
  }

  fn lifted_spec(&self) -> LiftedSpec {
    LiftedSpec {
      format: self.format,
      uniform_layout: self.uniform_layout.clone(),
      composite_layout: self.composite_layout.clone(),
      through_inputs: self.through_inputs.clone(),
      image_layout: self.image_layout.clone(),
    }
  }

  fn ink(&self, curves: bool) -> Ink {
    let owners = self.owners.as_ref();
    let coverage = owners.map_or_else(String::new, Owners::shader);
    let consts = format!("const BENDS: bool = {curves};\nconst BEND_LO_PX: f32 = {STRAIGHT_PX};");
    let shapes = match curves {
      true => include_str!("shaders/shapes.wgsl"),
      false => include_str!("shaders/shapes_cpu.wgsl"),
    };
    let common = include_str!("shaders/shape_common.wgsl");
    Ink {
      source: format!("{COMMON}\n{consts}\n{common}\n{shapes}\n{coverage}"),
      uniforms: self.uniform_layout.clone(),
      owners: owners.map(|o| (o.layout.clone(), o.uses_storage())),
      format: self.format,
    }
  }

  fn build_pipeline_step(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, step: usize, warm_up: bool) {
    let format = self.format;
    let image_buffers = [Some(wgpu::VertexBufferLayout {
      array_stride: 16,
      step_mode: wgpu::VertexStepMode::Instance,
      attributes: &wgpu::vertex_attr_array![0 => Float32x4],
    })];
    let rect_buffers = [Some(wgpu::VertexBufferLayout {
      array_stride: std::mem::size_of::<LineRect>() as u64,
      step_mode: wgpu::VertexStepMode::Instance,
      attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4],
    })];
    // The page's alpha counts what covers the highlighter layer's ink (lift.wgsl): ink and text add to it, a picture
    // takes the ink again, all else leaves none.
    let none = add_blend(wgpu::BlendFactor::Zero, wgpu::BlendFactor::Zero);
    let below_ink = wgpu::BlendState {
      color: wgpu::BlendState::ALPHA_BLENDING.color,
      alpha: none,
    };
    // textures hold premultiplied colour (images::premultiply)
    let premultiplied = Some(wgpu::BlendState {
      color: wgpu::BlendComponent::OVER,
      alpha: add_blend(wgpu::BlendFactor::Zero, wgpu::BlendFactor::OneMinusSrcAlpha),
    });
    let less = through_blend(
      wgpu::BlendOperation::ReverseSubtract,
      add_blend(wgpu::BlendFactor::Zero, wgpu::BlendFactor::One),
    );
    let more = through_blend(
      wgpu::BlendOperation::Add,
      add_blend(wgpu::BlendFactor::Zero, wgpu::BlendFactor::OneMinusSrcAlpha),
    );
    match step {
      0 => self.shapes_module = Some(self.ink(self.curves).module(device)),
      1 => {
        let module = self.shapes_module.as_ref().expect("shapes module");
        self.shapes = Some(self.ink(self.curves).pipeline(device, module));
      }
      2 => {
        let module = self.shapes_module.as_ref().expect("shapes module");
        self.highlighter = Some(self.ink(self.curves).highlighter(device, module));
      }
      3 => {
        let _ = self.ensure_image_module(device);
        self.images = Some(pipeline(
          device,
          "oxnote images",
          &[&self.uniform_layout, &self.image_layout],
          self.image_module.as_ref().expect("image module"),
          &image_buffers,
          format,
          premultiplied,
        ));
      }
      4 => {
        let _ = self.ensure_image_module(device);
        self.images_tinted = Some(pipeline_with(
          device,
          "oxnote images under highlighter",
          &[&self.uniform_layout, &self.image_layout, &self.composite_layout],
          self.image_module.as_ref().expect("image module"),
          "fs_tinted",
          &image_buffers,
          format,
          premultiplied,
        ));
      }
      5 => {
        let _ = self.ensure_image_module(device);
        self.images_hide = Some(pipeline_with(
          device,
          "oxnote highlighter below images",
          &[&self.uniform_layout, &self.image_layout],
          self.image_module.as_ref().expect("image module"),
          "fs_hide",
          &image_buffers,
          HIGHLIGHTER_FORMAT,
          Some(wgpu::BlendState {
            color: add_blend(wgpu::BlendFactor::Dst, wgpu::BlendFactor::Zero),
            alpha: add_blend(wgpu::BlendFactor::DstAlpha, wgpu::BlendFactor::Zero),
          }),
        ));
      }
      6 => {
        let _ = self.ensure_composite_module(device);
        self.composite = Some(pipeline(
          device,
          "oxnote composite",
          &[&self.composite_layout],
          self.composite_module.as_ref().expect("composite module"),
          &[],
          format,
          Some(below_ink),
        ));
      }
      7 => {
        self.multiply = Some(pipeline(
          device,
          "oxnote highlighter on placeholder",
          &[&self.composite_layout],
          &shader(device, "oxnote multiply", include_str!("shaders/multiply.wgsl")),
          &[],
          format,
          Some(wgpu::BlendState {
            color: add_blend(wgpu::BlendFactor::Dst, wgpu::BlendFactor::Zero),
            alpha: none,
          }),
        ));
      }
      8 => {
        self.clear = Some(pipeline(
          device,
          "oxnote highlighter below box",
          &[],
          &shader(device, "oxnote clear", include_str!("shaders/clear.wgsl")),
          &[],
          HIGHLIGHTER_FORMAT,
          None,
        ));
      }
      9 => {
        let _ = self.ensure_composite_module(device);
        self.blit = Some(pipeline_with(
          device,
          "oxnote page cache",
          &[&self.composite_layout],
          self.composite_module.as_ref().expect("composite module"),
          "fs_opaque",
          &[],
          format,
          None,
        ));
      }
      10 if warm_up => {
        self.lift = Some(self.lifted_spec().build_lift(device));
      }
      11 if warm_up => {
        let spec = self.lifted_spec();
        let module = self.ensure_through_module(device);
        self.through_single = Some(spec.build_through(device, module, "fs", None));
      }
      12 if warm_up => {
        let spec = self.lifted_spec();
        let module = self.ensure_through_module(device);
        self.through_pic_less = Some(spec.build_through(device, module, "fs_picture_less", less));
      }
      13 if warm_up => {
        let spec = self.lifted_spec();
        let module = self.ensure_through_module(device);
        self.through_pic_more = Some(spec.build_through(device, module, "fs_picture", more));
      }
      14 if warm_up => {
        let spec = self.lifted_spec();
        let module = self.ensure_through_module(device);
        self.through_paper_less = Some(spec.build_through(device, module, "fs_paper_less", less));
      }
      15 if warm_up => {
        let spec = self.lifted_spec();
        let module = self.ensure_through_module(device);
        self.through_paper_more = Some(spec.build_through(device, module, "fs_paper", more));
      }
      16 => {
        let _ = self.ensure_composite_module(device);
        self.opaque = Some(pipeline_with(
          device,
          "oxnote opaque",
          &[&self.composite_layout],
          self.composite_module.as_ref().expect("composite module"),
          "fs_opaque",
          &[],
          format,
          Some(wgpu::BlendState {
            color: add_blend(wgpu::BlendFactor::Zero, wgpu::BlendFactor::One),
            alpha: add_blend(wgpu::BlendFactor::One, wgpu::BlendFactor::Zero),
          }),
        ));
      }
      17 => {
        self.background = Some(pipeline(
          device,
          "oxnote background",
          &[&self.uniform_layout],
          &shader(
            device,
            "oxnote background",
            &format!("{COMMON}\n{}", include_str!("shaders/background.wgsl")),
          ),
          &rect_buffers,
          format,
          Some(below_ink),
        ));
      }
      18 => {
        let mark_attrs = wgpu::vertex_attr_array![
          0 => Float32x2, 1 => Float32, 2 => Float32, 3 => Uint32, 4 => Float32x4
        ];
        self.marks = Some(pipeline(
          device,
          "oxnote preview",
          &[&self.uniform_layout],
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
        ));
      }
      19 => {
        let cache = Cache::new(device);
        let mode = if format.has_srgb_suffix() {
          ColorMode::Accurate
        } else {
          ColorMode::Web
        };
        let atlas = TextAtlas::with_color_mode(device, queue, &cache, format, mode);
        let viewport = Viewport::new(device, &cache);
        self.atlas = Some(atlas);
        self.viewport = Some(viewport);
      }
      20 => {
        if warm_up && let Some(atlas) = &mut self.atlas {
          // Pre-create one TextRenderer in its own step so glyphon's pipeline compiles before the swap.
          self.text.push(TextRenderer::new(
            atlas,
            device,
            wgpu::MultisampleState::default(),
            None,
          ));
        }
      }
      21 if warm_up && self.curves && self.owners.is_some() => self.straight = Some(self.ink(false).build(device)),
      _ => {}
    }
  }

  fn init_warmup(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
    if self.warmup.is_some() {
      return;
    }
    let u = Uniforms {
      size: [1.0, 1.0],
      origin: [0.0, 0.0],
      k: 1.0,
      linear: if self.format.has_srgb_suffix() { 1.0 } else { 0.0 },
      _pad: [0.0; 2],
    };
    queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
    queue.write_buffer(&self.lift_uniforms, 0, bytemuck::bytes_of(&u));
    let target_tex = device.create_texture(&wgpu::TextureDescriptor {
      label: Some("oxnote warmup target"),
      size: wgpu::Extent3d {
        width: 1,
        height: 1,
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
    let target_view = target_tex.create_view(&Default::default());
    let hl_tex = device.create_texture(&wgpu::TextureDescriptor {
      label: Some("oxnote warmup hl"),
      size: wgpu::Extent3d {
        width: 1,
        height: 1,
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
    let hl_view = hl_tex.create_view(&Default::default());
    let image_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("oxnote warmup image"),
      layout: &self.image_layout,
      entries: &[
        wgpu::BindGroupEntry {
          binding: 0,
          resource: wgpu::BindingResource::TextureView(&self.no_layer.view),
        },
        wgpu::BindGroupEntry {
          binding: 1,
          resource: wgpu::BindingResource::Sampler(&self.sampler),
        },
      ],
    });
    let through_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("oxnote warmup through"),
      layout: &self.through_inputs,
      entries: &[
        wgpu::BindGroupEntry {
          binding: 0,
          resource: wgpu::BindingResource::TextureView(&self.no_layer.view),
        },
        wgpu::BindGroupEntry {
          binding: 1,
          resource: wgpu::BindingResource::TextureView(&self.no_layer.view),
        },
        wgpu::BindGroupEntry {
          binding: 2,
          resource: wgpu::BindingResource::TextureView(&hl_view),
        },
      ],
    });
    let mut one_shape = [Shape::zeroed()];
    let shape_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
      label: Some("oxnote warmup shape"),
      contents: bytemuck::cast_slice(&one_shape),
      usage: wgpu::BufferUsages::VERTEX,
    });
    let mut ink = Strokes::default();
    ink.write(device, queue, self.owners.as_ref(), &mut one_shape);
    let quad_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
      label: Some("oxnote warmup quad"),
      contents: bytemuck::cast_slice(&[[0.0f32; 4]]),
      usage: wgpu::BufferUsages::VERTEX,
    });
    let rect_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
      label: Some("oxnote warmup rect"),
      contents: bytemuck::cast_slice(&[LineRect::zeroed()]),
      usage: wgpu::BufferUsages::VERTEX,
    });
    let glass_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
      label: Some("oxnote warmup glass"),
      contents: bytemuck::cast_slice(&[Glass::zeroed()]),
      usage: wgpu::BufferUsages::VERTEX,
    });
    let mark_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
      label: Some("oxnote warmup mark"),
      contents: bytemuck::cast_slice(&[Mark::zeroed()]),
      usage: wgpu::BufferUsages::VERTEX,
    });
    self.warmup = Some(WarmupResources {
      target_view,
      hl_view,
      image_group,
      through_group,
      shape_buf,
      ink,
      quad_buf,
      rect_buf,
      glass_buf,
      mark_buf,
    });
  }

  fn warm_up_step(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, fonts: &mut Fonts, idx: usize) {
    self.init_warmup(device, queue);
    let w = self.warmup.as_ref().expect("warmup resources");
    let use_hl = matches!(idx, 6 | 9 | 11);
    let view = if use_hl { &w.hl_view } else { &w.target_view };
    if idx == 5
      && let (Some(atlas), Some(viewport), Some(tr)) = (&mut self.atlas, &mut self.viewport, self.text.first_mut())
    {
      viewport.update(queue, Resolution { width: 1, height: 1 });
      let mut buf = glyphon::Buffer::new(&mut fonts.system, glyphon::Metrics::new(12.0, 14.0));
      buf.set_text(".", &glyphon::Attrs::new(), glyphon::Shaping::Basic, None);
      buf.shape_until_scroll(&mut fonts.system, false);
      let area = TextArea {
        buffer: &buf,
        left: 0.0,
        top: 0.0,
        scale: 1.0,
        bounds: TextBounds {
          left: 0,
          top: 0,
          right: 1,
          bottom: 1,
        },
        default_color: glyphon::Color::rgb(0, 0, 0),
        custom_glyphs: &[],
      };
      let _ = tr.prepare(
        device,
        queue,
        &mut fonts.system,
        atlas,
        viewport,
        [area],
        &mut self.swash,
      );
    }
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
      label: Some("oxnote warmup"),
    });
    {
      let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("oxnote warmup"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
          view,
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
      match idx {
        0 => {
          pass.set_pipeline(self.shapes.as_ref().expect("shapes"));
          pass.set_bind_group(0, &self.uniform_group, &[]);
          w.ink.draw(&mut pass);
        }
        1 => {
          pass.set_pipeline(self.background.as_ref().expect("background"));
          pass.set_bind_group(0, &self.uniform_group, &[]);
          pass.set_vertex_buffer(0, w.rect_buf.slice(..));
          pass.draw(0..6, 0..1);
        }
        2 => {
          pass.set_pipeline(self.images.as_ref().expect("images"));
          pass.set_bind_group(0, &self.uniform_group, &[]);
          pass.set_bind_group(1, &w.image_group, &[]);
          pass.set_vertex_buffer(0, w.quad_buf.slice(..));
          pass.draw(0..6, 0..1);
        }
        3 => {
          pass.set_pipeline(self.blit.as_ref().expect("blit"));
          pass.set_bind_group(0, &self.no_layer.group, &[]);
          pass.draw(0..3, 0..1);
        }
        4 => {
          pass.set_pipeline(self.marks.as_ref().expect("marks"));
          pass.set_bind_group(0, &self.uniform_group, &[]);
          pass.set_vertex_buffer(0, w.mark_buf.slice(..));
          pass.draw(0..6, 0..1);
        }
        5 => {
          if let (Some(atlas), Some(viewport), Some(tr)) = (&self.atlas, &self.viewport, self.text.first()) {
            let _ = tr.render(atlas, viewport, &mut pass);
          }
        }
        6 => {
          pass.set_pipeline(self.highlighter.as_ref().expect("highlighter"));
          pass.set_bind_group(0, &self.uniform_group, &[]);
          pass.set_vertex_buffer(0, w.shape_buf.slice(..));
          pass.draw(0..6, 0..1);
        }
        7 => {
          pass.set_pipeline(self.composite.as_ref().expect("composite"));
          pass.set_bind_group(0, &self.no_layer.group, &[]);
          pass.draw(0..3, 0..1);
        }
        8 => {
          pass.set_pipeline(self.images_tinted.as_ref().expect("images_tinted"));
          pass.set_bind_group(0, &self.uniform_group, &[]);
          pass.set_bind_group(1, &w.image_group, &[]);
          pass.set_bind_group(2, &self.no_layer.group, &[]);
          pass.set_vertex_buffer(0, w.quad_buf.slice(..));
          pass.draw(0..6, 0..1);
        }
        9 => {
          pass.set_pipeline(self.images_hide.as_ref().expect("images_hide"));
          pass.set_bind_group(0, &self.uniform_group, &[]);
          pass.set_bind_group(1, &w.image_group, &[]);
          pass.set_vertex_buffer(0, w.quad_buf.slice(..));
          pass.draw(0..6, 0..1);
        }
        10 => {
          pass.set_pipeline(self.multiply.as_ref().expect("multiply"));
          pass.set_bind_group(0, &self.no_layer.group, &[]);
          pass.draw(0..3, 0..1);
        }
        11 => {
          pass.set_pipeline(self.clear.as_ref().expect("clear"));
          pass.draw(0..3, 0..1);
        }
        12 => {
          pass.set_pipeline(self.lift.as_ref().expect("lift"));
          pass.set_bind_group(0, &self.uniform_group, &[]);
          pass.set_bind_group(1, &self.no_layer.group, &[]);
          pass.set_bind_group(2, &self.no_layer.group, &[]);
          pass.set_bind_group(3, &self.no_layer.group, &[]);
          pass.set_vertex_buffer(0, w.rect_buf.slice(..));
          pass.draw(0..6, 0..1);
        }
        13..=17 => {
          let p = match idx {
            13 => self.through_single.as_ref().expect("through single"),
            14 => self.through_pic_less.as_ref().expect("through pic less"),
            15 => self.through_pic_more.as_ref().expect("through pic more"),
            16 => self.through_paper_less.as_ref().expect("through paper less"),
            _ => self.through_paper_more.as_ref().expect("through paper more"),
          };
          pass.set_pipeline(p);
          pass.set_bind_group(0, &self.uniform_group, &[]);
          pass.set_bind_group(1, &w.through_group, &[]);
          pass.set_bind_group(2, &w.image_group, &[]);
          pass.set_vertex_buffer(0, w.glass_buf.slice(..));
          pass.draw(0..6, 0..1);
        }
        18 => {
          pass.set_pipeline(self.opaque.as_ref().expect("opaque"));
          pass.set_bind_group(0, &self.no_layer.group, &[]);
          pass.draw(0..3, 0..1);
        }
        19 => {
          if let Some(straight) = &self.straight {
            pass.set_pipeline(straight);
            pass.set_bind_group(0, &self.uniform_group, &[]);
            w.ink.draw(&mut pass);
          }
        }
        _ => {}
      }
    }
    queue.submit([encoder.finish()]);
    if idx == 5
      && let Some(atlas) = &mut self.atlas
    {
      atlas.trim();
    }
  }

  /// Runs one pipeline compilation step (or one 1x1 hidden warm-up draw when `warm_up` is true).
  pub fn step(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, fonts: &mut Fonts, warm_up: bool) -> BuildPhase {
    if self.step < PIPELINE_STEPS {
      self.build_pipeline_step(device, queue, self.step, warm_up);
      self.step += 1;
      if self.step < PIPELINE_STEPS {
        return BuildPhase::Pipelines;
      }
      return if warm_up {
        BuildPhase::Pipelines
      } else {
        BuildPhase::Done
      };
    }
    if warm_up && self.step < PIPELINE_STEPS + WARMUP_STEPS {
      let idx = self.step - PIPELINE_STEPS;
      self.warm_up_step(device, queue, fonts, idx);
      self.step += 1;
      return if self.step < PIPELINE_STEPS + WARMUP_STEPS {
        BuildPhase::Warmup
      } else {
        BuildPhase::Done
      };
    }
    BuildPhase::Done
  }

  /// Finishes any remaining pipeline steps (without warm-up draws) and returns the built [`Renderer`].
  pub fn finish(mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> Renderer {
    #[cfg(not(target_arch = "wasm32"))]
    if self.threads && self.step == 0 {
      // those that take longest beside all others
      let ink = self.ink(self.curves);
      let made = std::thread::scope(|scope| {
        let made = scope.spawn(|| {
          let module = ink.module(device);
          (ink.pipeline(device, &module), ink.highlighter(device, &module))
        });
        (3..PIPELINE_STEPS).for_each(|step| self.build_pipeline_step(device, queue, step, false));
        made.join()
      });
      let (shapes, highlighter) = made.expect("ink pipelines");
      (self.shapes, self.highlighter) = (Some(shapes), Some(highlighter));
    } else {
      while self.step < PIPELINE_STEPS {
        self.build_pipeline_step(device, queue, self.step, false);
        self.step += 1;
      }
    }
    #[cfg(target_arch = "wasm32")]
    {
      while self.step < PIPELINE_STEPS {
        self.build_pipeline_step(device, queue, self.step, false);
        self.step += 1;
      }
    }
    let want_straight = self.straight.is_none() && self.curves && self.owners.is_some();
    let ready_lifted = self.lift.take().map(|lift| LiftedPipelines {
      lift,
      single: self.through_single.take().expect("through single"),
      pictures: [
        self.through_pic_less.take().expect("through pic less"),
        self.through_pic_more.take().expect("through pic more"),
      ],
      paper: [
        self.through_paper_less.take().expect("through paper less"),
        self.through_paper_more.take().expect("through paper more"),
      ],
    });
    let (straight, lifted) = match (self.straight.take(), ready_lifted) {
      (Some(s), Some(l)) => (Late::ready(s), Late::ready(l)),
      (None, Some(l)) if !want_straight => (Late::default(), Late::ready(l)),
      (straight_ready, None) => {
        let lifted_spec = self.lifted_spec();
        let straight_ink = want_straight.then(|| self.ink(false));
        #[cfg(not(target_arch = "wasm32"))]
        if self.threads {
          let (s, l) = late_on_thread(straight_ink, lifted_spec, device);
          (straight_ready.map_or(s, Late::ready), l)
        } else {
          let s = match (straight_ready, straight_ink) {
            (Some(p), _) => Late::ready(p),
            (None, Some(ink)) => Late::deferred(move |d| ink.build(d)),
            (None, None) => Late::default(),
          };
          (s, Late::deferred(move |d| lifted_spec.build(d)))
        }
        #[cfg(target_arch = "wasm32")]
        {
          let s = match (straight_ready, straight_ink) {
            (Some(p), _) => Late::ready(p),
            (None, Some(ink)) => Late::deferred(move |d| ink.build(d)),
            (None, None) => Late::default(),
          };
          (s, Late::deferred(move |d| lifted_spec.build(d)))
        }
      }
      (None, Some(l)) => {
        let straight_ink = self.ink(false);
        (Late::deferred(move |d| straight_ink.build(d)), Late::ready(l))
      }
    };
    Renderer {
      format: self.format,
      uniforms: self.uniforms,
      uniform_group: self.uniform_group,
      lift_uniforms: self.lift_uniforms,
      lift_group: self.lift_group,
      lift_offset: Point::ZERO,
      last_uniforms: None,
      background: self.background.expect("background"),
      shapes: self.shapes.expect("shapes"),
      straight,
      highlighter: self.highlighter.expect("highlighter"),
      images: self.images.expect("images"),
      images_tinted: self.images_tinted.expect("images_tinted"),
      images_hide: self.images_hide.expect("images_hide"),
      image_layout: self.image_layout,
      sampler: self.sampler,
      composite: self.composite.expect("composite"),
      multiply: self.multiply.expect("multiply"),
      clear: self.clear.expect("clear"),
      composite_layout: self.composite_layout,
      blit: self.blit.expect("blit"),
      lifted,
      lift_areas: Dynamic::default(),
      through_inputs: self.through_inputs,
      lift_through: Dynamic::default(),
      opaque: self.opaque.expect("opaque"),
      no_layer: self.no_layer,
      cache: None,
      generation: 0,
      changed: "page",
      page_renders: 0,
      page_patches: 0,
      patched_px: 0,
      read_back: false,
      bare: false,
      composites: 0,
      warm: self.warm,
      warmed: 0,
      part: None,
      scrolling: false,
      dirty: None,
      wet_highlighter: Vec::new(),
      wet_ink: Vec::new(),
      wet_off_chord: Vec::new(),
      delta_bounds: None,
      wet_bounds: None,
      lifted_bounds: None,
      owners: self.owners,
      shape_stats: ShapeStats::default(),
      frame: FrameStats::default(),
      uploaded: Uploaded::default(),
      staged: Vec::new(),
      timer: None,
      preview: None,
      forced_level: None,
      layer: None,
      layer_drawn: false,
      lift_layer: None,
      atlas: self.atlas.expect("atlas"),
      viewport: self.viewport.expect("viewport"),
      text: self.text,
      swash: self.swash,
      page: None,
      overlay: Overlay::default(),
      places: Places::default(),
      marks: self.marks.expect("marks"),
      mark: Dynamic::default(),
      pdf_tiles: TileCache::default(),
      spare: Spare::default(),
      pdf_quads: Dynamic::default(),
      lines: Dynamic::default(),
      pending_images: Vec::new(),
      image_gpu: ImageGpuCache::default(),
      pending_image_uploads: VecDeque::new(),
      ink_budget: DEFAULT_INK_GPU_BUDGET,
      geometry_bytes: 0,
      ink_upload_budget: DEFAULT_INK_UPLOAD_BUDGET,
      ink_missing: 0,
    }
  }
}

impl Renderer {
  pub fn format(&self) -> wgpu::TextureFormat {
    self.format
  }

  /// The page draws differently from now on, because of `what`: the next frame renders it instead of using the cache.
  fn invalidate(&mut self, what: &'static str) {
    self.generation += 1;
    self.changed = what;
  }

  /// Has the page drawn again within `area`, or all of it without one.
  fn touch(&mut self, area: Option<Rect>, what: &'static str) {
    match area {
      Some(_) => self.dirty = union(self.dirty, area),
      None => self.invalidate(what),
    }
  }

  pub fn page_renders(&self) -> u64 {
    self.page_renders
  }

  pub fn page_patches(&self) -> u64 {
    self.page_patches
  }

  pub fn patched_px(&self) -> u64 {
    self.patched_px
  }

  pub fn composites(&self) -> u64 {
    self.composites
  }

  pub fn warmed(&self) -> u64 {
    self.warmed
  }

  /// Where the last frame is instead of in its target. The alpha there means something else.
  pub fn bare_page(&self) -> Option<&wgpu::Texture> {
    self.cache.as_ref().filter(|_| self.bare).map(|c| &c.texture)
  }

  /// Whether only the part of the page that is on screen was drawn: the next frame at the same view draws the rest.
  pub fn partly_drawn(&self) -> bool {
    self
      .cache
      .as_ref()
      .is_some_and(|c| c.key.is_some() && (c.drawn[2], c.drawn[3]) != c.size)
  }

  /// Makes the buffers of a page, but for what the page before has on the GPU already ([`InkBuffer::holds`]). Ink is
  /// taken from `scene` and sent with the frames that draw it, the rest bit by bit in [`Self::fill_levels`]; image
  /// textures follow in [`Self::upload_images`], a few per frame.
  pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &mut Scene, decoded: Vec<Decoded>) {
    let owners = self.owners.as_ref();
    let buffer =
      |shapes: Vec<Shape>, print, owners| (!shapes.is_empty()).then(|| InkBuffer::later(device, owners, shapes, print));
    let motion = !scene.ink.tiles.is_empty()
      && !scene.shapes[detail::MOTION_LEVEL].is_empty()
      && size_of_val(scene.shapes[detail::MOTION_LEVEL].as_slice()) as u64 <= device.limits().max_buffer_size;
    if !motion {
      scene.shapes[detail::MOTION_LEVEL] = Vec::new();
    }
    let mut shapes = std::mem::take(&mut scene.shapes);
    let highlighter_shapes = std::mem::take(&mut scene.highlighter);
    let highlighter_len = highlighter_shapes.len() as u32;
    let (scene, mut sent) = (&*scene, 0);
    let prints = &scene.prints;
    let old = self.page.take();
    let (old_levels, old_flat, old_highlighter, mut tiles, filling) = match old {
      Some(p) => (
        Some(p.levels),
        // the marks tell what the placeholders in it are, so they are kept together
        (p.placeholders == Some(prints.placeholders)).then_some((p.flat, p.marks)),
        p.highlighter,
        p.tiles,
        p.filling,
      ),
      None => (None, None, None, InkTileCache::new(self.ink_budget), None),
    };
    let mut old_levels = old_levels.map(|l| l.map(Some));
    let levels = std::array::from_fn(|level| {
      let old = old_levels.as_mut().and_then(|l| l[level].take());
      let same = |l: &LevelGpu| match &l.shapes {
        Some(buffer) => !shapes[level].is_empty() && buffer.holds(prints.shapes[level]),
        None => shapes[level].is_empty(),
      };
      old.filter(same).unwrap_or_else(|| LevelGpu {
        shapes: buffer(std::mem::take(&mut shapes[level]), prints.shapes[level], owners),
        windows: None,
      })
    });
    let holds = |l: &LevelGpu| l.shapes.as_ref().is_some_and(|b| b.holds(prints.flat));
    let highlighter = old_highlighter
      .filter(|b| b.holds(prints.highlighter))
      .or_else(|| buffer(highlighter_shapes, prints.highlighter, None));
    let (flat, marks) = old_flat.filter(|(flat, _)| holds(flat)).unwrap_or_else(|| {
      sent += size_of_val(scene.flat.as_slice()) as u64;
      let flat = flat_gpu(device, queue, owners, scene);
      (flat, vec![ImageMark::Failed; scene.images.len()])
    });
    let same = |t: u32, b: &InkBuffer| scene.ink.tiles.get(t as usize).is_some_and(|n| b.holds(n.print));
    tiles.retain(|t, gpu| same(t, &gpu.shapes));
    let filling = filling.filter(|f| same(f.tile, &f.buffer));
    let quads = quads(device, queue, scene);
    let textures = vec![None; decoded.len()];
    self.pending_images = decoded.into_iter().enumerate().collect();
    self.page = Some(PageGpu {
      motion_tolerance: scene.motion_tolerance.filter(|_| motion),
      levels,
      flat,
      highlighter,
      highlighter_len,
      quads,
      textures,
      image_bytes: 0,
      tiles,
      filling,
      marks,
      boxes: scene.boxes.iter().map(|b| b.image).collect(),
      placeholders: Some(prints.placeholders),
    });
    self.geometry_bytes += sent;
    self.ink_missing = 0;
    self.overlay.delta.len = 0;
    self.overlay.delta_highlighter.len = 0;
    self.places = Places::default();
    self.delta_bounds = None;
    self.invalidate("page");
  }

  /// Blocks of `scene` were laid out alone; `todo` says what that changed.
  pub fn update_blocks(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene, todo: &Followup) {
    let owners = self.owners.as_ref();
    let Some(page) = &mut self.page else { return };
    for (gone, new) in &todo.images {
      let new = std::iter::repeat_n(ImageMark::Failed, *new);
      page.marks.splice(gone.clone(), new);
    }
    page.boxes = scene.boxes.iter().map(|b| b.image).collect();
    page.placeholders = None;
    if !todo.images.is_empty() {
      page.quads = quads(device, queue, scene);
    }
    let sent = match &mut page.flat.shapes {
      Some(b) if !todo.flat_all && b.len() as usize >= scene.flat.len() => {
        let mut sent = 0;
        for r in &todo.flat {
          let shapes = &scene.flat[r.start as usize..r.end as usize];
          b.write(queue, r.start, shapes);
          sent += size_of_val(shapes);
        }
        sent
      }
      None if scene.flat.is_empty() => 0,
      _ => {
        page.flat = flat_gpu(device, queue, owners, scene);
        page.marks.fill(ImageMark::Failed);
        size_of_val(scene.flat.as_slice())
      }
    };
    self.geometry_bytes += sent as u64;
    self.invalidate("edit");
  }

  /// Builds the storage windows of the shapes that are not ink, and of `level`, if they have none yet.
  fn level_windows(&mut self, device: &wgpu::Device, level: usize) {
    let (Some(owners), Some(page)) = (&self.owners, &mut self.page) else {
      return;
    };
    for gpu in [&mut page.flat, &mut page.levels[level]] {
      if gpu.windows.is_none()
        && let Some(buffer) = &gpu.shapes
      {
        gpu.windows = owners.windows(device, buffer.drawn());
      }
    }
  }

  /// See [`crate::Canvas::set_detail_level`].
  pub fn set_detail_level(&mut self, level: Option<usize>) {
    self.forced_level = level;
    self.invalidate("detail");
  }

  /// Uploads waiting image textures, those in `first` before the rest, until about `budget` bytes went to the GPU
  /// (at least one image). Returns whether some are still waiting.
  pub fn upload_images(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    budget: u64,
    first: &HashSet<usize>,
  ) -> bool {
    if self.pending_images.is_empty() || self.page.is_none() {
      return false;
    }
    // stable: visible images first, page order otherwise; taken from the end
    self
      .pending_images
      .sort_by_key(|(i, _)| std::cmp::Reverse((!first.contains(i), *i)));
    self.invalidate("image");
    let mut sent = 0u64;
    while sent < budget.max(1) {
      let Some((i, d)) = self.pending_images.pop() else { break };
      let bytes = d.levels.iter().map(|l| l.as_raw().len() as u64).sum::<u64>();
      sent += bytes;
      self.uploaded.images += bytes;
      let group = self.image_texture(device, queue, &d);
      if let Some(page) = self.page.as_mut()
        && let Some(slot) = page.textures.get_mut(i)
      {
        *slot = Some(Picture {
          group,
          opaque: d.opaque,
        });
        page.image_bytes += bytes;
      }
    }
    !self.pending_images.is_empty()
  }

  pub fn images_pending(&self) -> bool {
    !self.pending_images.is_empty()
  }

  /// Uploads images the host delivered until the frame, which already uploaded `sent` bytes, has uploaded about
  /// `budget`, dropping their pixels right after. The first may be larger if nothing else was uploaded, or it never
  /// would be.
  pub fn upload_delivered(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, budget: u64, mut sent: u64) {
    while let Some((_, next)) = self.pending_image_uploads.front() {
      let bytes = next.bytes();
      if sent > 0 && sent + bytes > budget {
        break;
      }
      let Some((key, d)) = self.pending_image_uploads.pop_front() else {
        break;
      };
      sent += bytes;
      self.uploaded.images += bytes;
      let picture = Picture {
        group: self.image_texture(device, queue, &d),
        opaque: d.opaque,
      };
      drop(d);
      self.image_gpu.insert(key, picture, bytes);
    }
  }

  /// Writes the placeholder shapes of on-demand images whose state changed: `marks` holds (`Scene::images` index,
  /// state).
  pub fn mark_images(&mut self, queue: &wgpu::Queue, scene: &Scene, marks: &[(usize, ImageMark)]) {
    let Some(page) = &mut self.page else { return };
    let mut changed = false;
    for &(i, mark) in marks {
      let (Some(old), Some(Some(p))) = (page.marks.get_mut(i), scene.images.get(i).map(|q| &q.placeholder)) else {
        continue;
      };
      if *old == mark {
        continue;
      }
      *old = mark;
      changed = true;
      let hidden;
      let shapes = match mark {
        ImageMark::Hidden => {
          hidden = vec![Shape::zeroed(); p.failed.len()];
          &hidden
        }
        ImageMark::Loading => &p.loading,
        ImageMark::Failed => &p.failed,
      };
      if let Some(buffer) = &page.flat.shapes
        && p.range.len() == shapes.len()
        && p.range.end <= buffer.len()
      {
        buffer.write_own(queue, p.range.start, shapes);
      }
    }
    if changed {
      self.invalidate("picture");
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
        .chain([&p.flat])
        .filter_map(|l| l.shapes.as_ref())
        .map(InkBuffer::bytes)
        .sum();
      levels
        + p.highlighter.as_ref().map_or(0, InkBuffer::bytes)
        + p.tiles.bytes()
        + p.filling.as_ref().map_or(0, |f| f.buffer.bytes())
    });
    let (o, bytes) = (&self.overlay, |d: &Dynamic| {
      d.buffer.as_ref().map_or(0, wgpu::Buffer::size)
    });
    let overlay_bytes = [&o.delta, &o.lifted, &o.wet].map(Strokes::bytes).iter().sum::<u64>()
      + [&o.delta_highlighter, &o.lifted_highlighter, &o.wet_highlighter]
        .map(bytes)
        .iter()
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
  /// They all lie within `area` if there is one.
  pub fn hide(&mut self, queue: &wgpu::Queue, ranges: &[StrokeShapes], area: Option<Rect>) {
    if ranges.is_empty() {
      return;
    }
    self.touch(area, "edit");
    self.restart_filling(ranges.iter());
    let Some(page) = &mut self.page else { return };
    let empty = |n: usize| vec![Shape::zeroed(); n];
    for highlighter in [false, true] {
      for level in 0..LEVELS {
        let Some(buffer) = page.buffer(highlighter, level, None) else {
          continue;
        };
        let len = buffer.len();
        let parts = ranges
          .iter()
          .filter(|r| r.highlighter == highlighter && (level > 0 || r.tile.is_none()))
          .map(|r| r.ranges[level].clone())
          .filter(|r| !r.is_empty() && r.end <= len);
        for range in merged(parts) {
          buffer.write(queue, range.start, &empty(range.len()));
        }
      }
    }
    for r in ranges.iter().filter(|r| !r.highlighter && !r.ranges[0].is_empty()) {
      let range = &r.ranges[0];
      if let Some(buffer) = r.tile.and_then(|t| page.buffer(false, 0, Some(t)))
        && range.end <= buffer.len()
      {
        buffer.write(queue, range.start, &empty(range.len()));
      }
    }
  }

  /// Writes strokes hidden by [`Self::hide`] back: each with its instances per level, expanded again as
  /// `Scene::build` did. A full-detail tile not uploaded now expands without them hidden when it is.
  pub fn restore(&mut self, queue: &wgpu::Queue, strokes: &[(StrokeShapes, [Vec<Shape>; LEVELS])]) {
    if let Some(page) = self.page_to_restore(strokes.iter().map(|(r, _)| r)) {
      strokes.iter().for_each(|(r, levels)| page.put_back(queue, r, levels));
    }
  }

  /// [`Self::restore`], expanding each stroke, moved by its offset, when it is written.
  pub fn restore_strokes(
    &mut self,
    queue: &wgpu::Queue,
    strokes: &[(&StrokeShapes, Point, &Stroke)],
    levels: &mut StrokeLevels,
  ) {
    let Some(page) = self.page_to_restore(strokes.iter().map(|(r, ..)| *r)) else {
      return;
    };
    for (r, offset, stroke) in strokes {
      levels.expand(stroke, *offset, true);
      page.put_back(queue, r, &levels.out);
    }
  }

  fn page_to_restore<'a>(&mut self, strokes: impl ExactSizeIterator<Item = &'a StrokeShapes>) -> Option<&mut PageGpu> {
    if strokes.len() == 0 {
      return None;
    }
    self.invalidate("edit");
    self.restart_filling(strokes);
    self.page.as_mut()
  }

  /// A tile half written holds `strokes` as they were: it starts over.
  fn restart_filling<'a>(&mut self, mut strokes: impl Iterator<Item = &'a StrokeShapes>) {
    if let Some(page) = &mut self.page
      && let Some(tile) = page.filling.as_ref().map(|f| f.tile)
      && strokes.any(|r| r.tile == Some(tile))
    {
      page.filling = None;
    }
  }

  /// See [`crate::Canvas::geometry_bytes`].
  pub fn geometry_bytes(&self) -> u64 {
    self.geometry_bytes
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
    self.ink_missing > 0
  }

  /// The buffers that are filled bit by bit, the one of `level` first.
  fn level_buffers(&self, level: usize) -> impl Iterator<Item = &InkBuffer> {
    let page = self.page.iter();
    page.flat_map(move |p| {
      let levels = [level]
        .into_iter()
        .chain((0..LEVELS).filter(move |l| *l != level))
        .filter_map(|l| p.levels[l].shapes.as_ref());
      p.highlighter.iter().chain(levels)
    })
  }

  /// Bytes kept of ink that the GPU does not have yet.
  pub fn waiting_bytes(&self) -> usize {
    self.level_buffers(0).map(InkBuffer::waiting_bytes).sum()
  }

  /// Sends ink that no frame drew yet, after the frame has sent its own, as much as is left of
  /// [`crate::Canvas::set_ink_upload_budget`].
  fn fill_levels(&mut self, queue: &wgpu::Queue, level: usize) {
    let stats = &self.shape_stats;
    let drawn = stats.tile_upload_bytes + stats.level_upload_bytes;
    let mut chunks = self.ink_upload_budget.saturating_sub(drawn) / CHUNK_BYTES;
    if drawn == 0 && self.ink_upload_budget > 0 {
      // a small budget gets there too
      chunks = chunks.max(1);
    }
    let mut sent = 0;
    for b in self.level_buffers(level) {
      let bytes = b.fill(queue, chunks);
      sent += bytes;
      chunks -= bytes.div_ceil(CHUNK_BYTES);
    }
    self.shape_stats.level_upload_bytes += sent;
    self.geometry_bytes += self.shape_stats.level_upload_bytes;
  }

  /// [`Self::fill_levels`] on its own.
  pub fn send_ink(&mut self, queue: &wgpu::Queue) {
    let stats = &mut self.shape_stats;
    (stats.tile_upload_bytes, stats.level_upload_bytes) = (0, 0);
    self.fill_levels(queue, self.shape_stats.level);
    queue.submit([]);
  }

  pub fn ink_tiles_resident(&self) -> usize {
    self.page.as_ref().map_or(0, |p| p.tiles.resident())
  }

  /// GPU bytes of full-detail tiles, excluding permanently resident shapes.
  pub fn ink_tile_gpu_bytes(&self) -> u64 {
    self.page.as_ref().map_or(0, |p| {
      p.tiles.bytes() + p.filling.as_ref().map_or(0, |f| f.buffer.bytes())
    })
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

  /// Uploads full-detail ink tiles that `visible` needs, nearest to its centre first, within the per-frame upload
  /// budget: a tile larger than that takes several frames, and draws at a coarser level until it is complete. Returns
  /// how many are still missing. With budget left, tiles in `prefetch` follow, only as far as the GPU budget left after
  /// the tiles in view goes, so nothing in view is evicted for them, and those larger than a frame's upload only while
  /// the view scrolls.
  fn upload_ink_tiles(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &Scene,
    view: &View,
    visible: Rect,
    prefetch: Rect,
  ) -> usize {
    let level = self.level(view);
    let owners = self.owners.as_ref();
    let Some(page) = &mut self.page else { return 0 };
    page.tiles.begin_frame();
    if scene.ink.tiles.is_empty() || level != 0 {
      page.filling = None;
      page.tiles.evict();
      return 0;
    }
    let cull = cull_rect(view, visible);
    let tiles = &scene.ink.tiles;
    let room = |t: u32| owners::room_bytes(owners, tiles[t as usize].shapes);
    let center = Point::new(
      cull.origin.x + cull.size.width / 2.0,
      cull.origin.y + cull.size.height / 2.0,
    );
    let nearest_first = |list: &mut Vec<u32>| {
      let distance = |t: u32| {
        let b = tiles[t as usize].bounds;
        (b.origin.x + b.size.width / 2.0 - center.x).hypot(b.origin.y + b.size.height / 2.0 - center.y)
      };
      list.sort_by(|a, b| distance(*a).total_cmp(&distance(*b)));
    };
    let (mut missing, mut near, mut used) = (Vec::new(), Vec::new(), 0u64);
    for (t, tile) in (0u32..).zip(tiles).filter(|(_, tile)| tile.shapes > 0) {
      if intersects(tile.bounds, cull) {
        used += room(t);
        if !page.tiles.touch(t) {
          missing.push(t);
        }
      } else if intersects(tile.bounds, prefetch) {
        near.push(t);
      }
    }
    nearest_first(&mut missing);
    nearest_first(&mut near);
    // a tile already begun goes on first; drop it if no longer wanted
    let prefetch_budget = self.ink_upload_budget.min(DEFAULT_INK_UPLOAD_BUDGET);
    if let Some(begun) = page.filling.as_ref().map(|f| f.tile) {
      let bytes = room(begun);
      let wanted_near = near.contains(&begun) && used + bytes <= page.tiles.budget && self.scrolling;
      if missing.contains(&begun) || wanted_near {
        missing.sort_by_key(|t| *t != begun);
        near.sort_by_key(|t| *t != begun);
      } else {
        page.filling = None;
      }
    }
    let (mut sent, mut shapes) = (0u64, Vec::new());
    let mut fill = |page: &mut PageGpu, t: u32, budget: u64, sent: &mut u64| -> bool {
      if budget == 0 {
        return false;
      }
      let rem = budget.saturating_sub(*sent);
      if *sent > 0 && rem < SHAPE_BYTES {
        return false;
      }
      let tile = &tiles[t as usize];
      let room = (rem / SHAPE_BYTES)
        .max(u64::from(*sent == 0))
        .min(u64::from(tile.shapes)) as usize;
      let mut part = page.filling.take().filter(|f| f.tile == t).unwrap_or_else(|| Filling {
        tile: t,
        buffer: InkBuffer::empty(device, owners, tile.shapes, tile.print),
        stroke: 0,
        at: 0,
      });
      let (next, whole) = tile.expand(&scene.hidden_strokes, part.stroke, room, &mut shapes);
      part.stroke = next;
      if !shapes.is_empty() {
        *sent += match whole {
          true => part.buffer.write_own(queue, part.at, &shapes),
          false => part.buffer.write(queue, part.at, &shapes),
        };
        part.at += shapes.len() as u32;
      }
      if part.stroke < tile.strokes.len() {
        page.filling = Some(part);
        return false;
      }
      let bytes = part.buffer.bytes();
      let gpu = TileGpu {
        windows: owners.and_then(|o| o.windows(device, part.buffer.drawn())),
        shapes: part.buffer,
      };
      page.tiles.insert(t, gpu, bytes);
      true
    };
    let done = missing
      .iter()
      .take_while(|t| fill(page, **t, self.ink_upload_budget, &mut sent))
      .count();
    if done == missing.len() {
      // headless renders upload everything in view at once; what is ahead still comes a frame's budget at a time
      let mut full = false;
      for t in near {
        let bytes = room(t);
        if used + bytes > page.tiles.budget {
          continue;
        }
        if page.tiles.touch(t) {
          used += bytes;
        } else if !full && (sent.saturating_add(bytes) <= prefetch_budget || self.scrolling) {
          full = !fill(page, t, prefetch_budget, &mut sent);
          if !full || page.filling.as_ref().is_some_and(|f| f.tile == t) {
            used += bytes;
          }
        }
      }
    }
    page.tiles.evict();
    self.shape_stats.tile_upload_bytes += sent;
    if done > 0 {
      self.invalidate("ink tile");
    }
    missing.len() - done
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

  /// The strokes added since the upload; what changes in the page lies within `area` if there is one.
  pub fn set_delta(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    ink: &mut [Shape],
    highlighter: &[Shape],
    area: Option<Rect>,
  ) {
    self.overlay.delta.write(device, queue, self.owners.as_ref(), ink);
    self.overlay.delta_highlighter.write(device, queue, highlighter);
    self.delta_bounds = bounds(highlighter);
    self.touch(area, "edit");
  }

  /// The lifted strokes (page coordinates), drawn moved by the lift offset; empty slices end the lift.
  pub fn set_lifted(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ink: &mut [Shape], highlighter: &[Shape]) {
    self.overlay.lifted.write(device, queue, self.owners.as_ref(), ink);
    let had = self.overlay.lifted_highlighter.len > 0;
    self.overlay.lifted_highlighter.write(device, queue, highlighter);
    self.lifted_bounds = bounds(highlighter);
    if highlighter.is_empty() {
      self.lift_layer = None;
    }
    self.set_lift_offset(queue, Point::ZERO);
    // on a page without highlighter ink the boxes take lifted ink only while there is some (`Cmd::Box`)
    let boxes = |p: &PageGpu| p.boxes.iter().any(|b| p.shows_box_of(*b));
    if had == highlighter.is_empty() && !self.layer_drawn && self.page.as_ref().is_some_and(boxes) {
      self.invalidate("lift");
    }
  }

  /// Drops any lifted strokes without touching GPU buffers.
  pub fn clear_lifted(&mut self) {
    self.overlay.lifted.len = 0;
    self.overlay.lifted_highlighter.len = 0;
    self.lift_offset = Point::ZERO;
    self.lifted_bounds = None;
    self.lift_layer = None;
    self.invalidate("lift");
  }

  pub fn highlighter_layers(&self) -> usize {
    [&self.layer, &self.lift_layer].into_iter().flatten().count()
  }

  pub fn lift_quads(&self) -> u32 {
    self.lift_areas.len
  }

  pub fn text_renderers(&self) -> usize {
    self.text.len()
  }

  /// Drops the uploaded page's GPU buffers and pending images; keeps `pdf_tiles` cached across page switches.
  pub fn clear_page(&mut self) {
    self.page = None;
    self.pending_images.clear();
    self.ink_missing = 0;
    self.overlay.delta.len = 0;
    self.overlay.delta_highlighter.len = 0;
    self.places = Places::default();
    self.delta_bounds = None;
    self.clear_lifted();
  }

  pub fn finish_late(&mut self, device: &wgpu::Device) {
    self.straight.finish(device);
    self.lifted.finish(device);
  }

  /// To draw ink that goes up to `off_chord` points from its chords.
  fn ink(&self, off_chord: f32, px_per_pt: f32) -> &wgpu::RenderPipeline {
    match self.straight.get() {
      Some(straight) if off_chord * px_per_pt <= STRAIGHT_PX => straight,
      _ => &self.shapes,
    }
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

  /// Leaves other instances in `ink`: its room is used again.
  pub fn set_wet(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, ink: &mut Vec<Shape>, highlighter: &[Shape]) {
    owners::link_strokes(ink);
    let same = self.wet_ink.iter().zip(&*ink).take_while(|(a, b)| a == b).count();
    self.upload_wet(device, queue, ink, same, highlighter);
    std::mem::swap(&mut self.wet_ink, ink);
  }

  pub fn set_wet_curve(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, (ink, same): (&[Shape], usize)) {
    self.wet_ink.clear();
    self.upload_wet(device, queue, ink, same, &[]);
  }

  fn upload_wet(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    ink: &[Shape],
    same: usize,
    highlighter: &[Shape],
  ) {
    let owners = self.owners.as_ref();
    self.wet_off_chord.truncate(same);
    let mut far = self.wet_off_chord.last().copied().unwrap_or(0.0);
    self.wet_off_chord.extend(ink[same..].iter().map(|s| {
      far = far.max(s.off_chord());
      far
    }));
    self.overlay.wet.off_chord = far;
    self.overlay.wet.write_from(device, queue, owners, ink, same);
    self.overlay.wet_highlighter.write(device, queue, highlighter);
    let old = &mut self.wet_highlighter;
    let same = old.iter().zip(highlighter).take_while(|(a, b)| a == b).count();
    let changed = union(bounds(&old[same..]), bounds(&highlighter[same..]));
    self.dirty = union(self.dirty, changed);
    self.wet_bounds = union(self.wet_bounds, changed).filter(|_| !highlighter.is_empty());
    old.truncate(same);
    old.extend_from_slice(&highlighter[same..]);
  }

  /// The page's highlighter layer at `size`, created or resized as needed; `true` if it holds nothing of the page.
  fn page_layer(&mut self, device: &wgpu::Device, size: (u32, u32)) -> (wgpu::TextureView, bool) {
    let kept = self.layer_drawn && self.layer.as_ref().is_some_and(|l| l.size == size);
    self.layer_drawn = true;
    let view = sized_layer(&mut self.layer, device, &self.composite_layout, size)
      .view
      .clone();
    (view, !kept)
  }

  /// Draws the lifted highlighter ink into a layer of its own; `None` if it touches no pixel.
  #[allow(clippy::too_many_arguments)]
  fn draw_lifted(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    view: &View,
    scene: &Scene,
    pdf: &[Vec<(Rect, PdfTileKey)>],
    images: &[Option<ImageKey>],
    part: PixelRect,
  ) -> Option<Lifted> {
    let (b, by) = (self.lifted_bounds?, self.lift_offset);
    let at = Rect::new(b.origin.x + by.x, b.origin.y + by.y, b.size.width, b.size.height);
    let clip = touched_pixels(view, at).and_then(|px| overlap(px, part))?;
    self.lifted.finish(device);
    let slot = if self.layer_drawn {
      &mut self.lift_layer
    } else {
      &mut self.layer
    };
    let size = (view.size_px.0.max(1), view.size_px.1.max(1));
    let layer = sized_layer(slot, device, &self.composite_layout, size);
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
      label: Some("oxnote lifted highlighter"),
      color_attachments: &[Some(wgpu::RenderPassColorAttachment {
        view: &layer.view,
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
    scissor(&mut pass, clip);
    pass.set_pipeline(&self.highlighter);
    pass.set_bind_group(0, &self.lift_group, &[]);
    self.overlay.lifted_highlighter.draw(&mut pass);
    drop(pass);
    let below = self.lift_areas(view, scene, pdf, images, clip);
    self.lift_areas.write(device, queue, &below.areas);
    self.lift_through.write(device, queue, &below.glass);
    let inputs = (!below.see_through.is_empty()).then(|| {
      let page = &self.cache.as_ref().expect("page cache").texture;
      let page = page.create_view(&Default::default());
      let layer = self.layer.as_ref().expect("layer");
      let (before, ink) = match self.layer_drawn {
        true => (layer, self.lift_layer.as_ref().expect("lifted layer")),
        false => (&self.no_layer, layer),
      };
      let views = [&page, &before.view, &ink.view];
      let entries: [_; 3] = std::array::from_fn(|i| wgpu::BindGroupEntry {
        binding: i as u32,
        resource: wgpu::BindingResource::TextureView(views[i]),
      });
      device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("oxnote lifted highlighter on a picture"),
        layout: &self.through_inputs,
        entries: &entries,
      })
    });
    Some(Lifted { clip, below, inputs })
  }

  /// What lies below the highlighter layer within `clip`.
  fn lift_areas(
    &self,
    view: &View,
    scene: &Scene,
    pdf: &[Vec<(Rect, PdfTileKey)>],
    images: &[Option<ImageKey>],
    clip: PixelRect,
  ) -> LiftAreas {
    let rect = clip.map(|v| v as f32);
    let covered = |rect| LineRect { rect, color: [0.0; 4] };
    let background = scene.background.as_ref();
    let color = background.and_then(|b| b.color).unwrap_or(view.background);
    let mut areas = background
      .and_then(|b| b.lines.as_ref())
      .map_or_else(Vec::new, |l| background::line_rects(l, view));
    let page = self.page.as_ref();
    // blending over white and multiplying it are the same
    let white = areas.is_empty() && [color.r, color.g, color.b] == [255; 3];
    let Some(page) = page.filter(|_| !white) else {
      return LiftAreas {
        areas: vec![covered(rect)],
        ..Default::default()
      };
    };
    let k = view.px_per_pt();
    let area = page_rect(view, clip);
    let px = |r: Rect| {
      let at = view.to_px(r.origin);
      [at.x, at.y, r.size.width * k, r.size.height * k]
    };
    let boxes = scene.boxes.iter().filter(|b| page.shows(b)).map(|b| b.rect);
    // those not uploaded draw nothing
    let tiles = |i: &usize| {
      pdf
        .get(*i)
        .is_some_and(|t| t.iter().any(|(_, key)| self.pdf_tiles.get(key).is_some()))
    };
    let pages = (0..scene.pdf.len()).filter(tiles).map(|i| scene.pdf[i].rect);
    let mut solid: Vec<_> = boxes
      .chain(pages)
      .filter(|r| intersects(*r, area))
      .map(|r| covered(px(r)))
      .collect();
    let mut see_through = Vec::new();
    for (i, image) in scene
      .images
      .iter()
      .enumerate()
      .filter(|(_, i)| cut(rect, px(i.rect)).is_some())
    {
      match self.image(page, scene, images, i) {
        Some(p) if p.opaque => solid.push(covered(px(image.rect))),
        Some(p) => see_through.push((image.rect, p.clone())),
        None => {}
      }
    }
    // often a scan as large as the page
    if solid.iter().any(|s| cut(s.rect, rect) == Some(rect)) {
      return LiftAreas {
        areas: vec![covered(rect)],
        ..Default::default()
      };
    }

    let paper = [color.r, color.g, color.b].map(|c| f32::from(c) / 255.0);
    let linear = self.format.has_srgb_suffix();
    areas.retain(|l| cut(l.rect, rect).is_some());
    for l in &mut areas {
      let [r, g, b, a] = l.color;
      let over = |c: f32, below: f32| match linear {
        true => from_linear(to_linear(c) * a + to_linear(below) * (1.0 - a)),
        false => c * a + below * (1.0 - a),
      };
      l.color = [over(r, paper[0]), over(g, paper[1]), over(b, paper[2]), 1.0];
    }
    let [r, g, b] = paper;
    let color = [r, g, b, 1.0];
    areas.insert(0, LineRect { rect, color });
    let mut out = LiftAreas::default();
    for (i, (r, _)) in see_through.iter().enumerate() {
      let at = px(*r);
      for (below, _) in &see_through[..i] {
        let both = cut(at, px(*below)).and_then(|[x, y, w, h]| {
          let (left, top) = (x.floor().max(0.0) as u32, y.floor().max(0.0) as u32);
          let (right, bottom) = ((x + w).ceil().max(0.0) as u32, (y + h).ceil().max(0.0) as u32);
          overlap(
            [left, top, right.saturating_sub(left), bottom.saturating_sub(top)],
            clip,
          )
        });
        out.stacked = match (out.stacked, both) {
          (Some(a), Some(b)) => Some(joined(a, b)),
          (a, b) => a.or(b),
        };
      }
    }
    // the page colour only where no picture is, the thin lines everywhere
    let mut bare = vec![rect];
    for r in solid
      .iter()
      .map(|s| s.rect)
      .chain(see_through.iter().map(|(r, _)| px(*r)))
      .take(MAX_HOLES)
    {
      bare = bare.into_iter().flat_map(|b| around(b, r)).collect();
    }
    for (r, picture) in see_through {
      let at = px(r);
      out.glass.extend(areas.iter().filter_map(|a| {
        Some(Glass {
          rect: cut(a.rect, at)?,
          color: a.color,
          picture: [r.origin.x, r.origin.y, r.size.width, r.size.height],
        })
      }));
      out.see_through.push((picture, out.glass.len() as u32));
    }
    if let Some(px) = out.stacked {
      out.glass.extend(areas.iter().filter_map(|a| {
        Some(Glass {
          rect: cut(a.rect, px.map(|v| v as f32))?,
          color: a.color,
          picture: [0.0, 0.0, 1.0, 1.0],
        })
      }));
    }
    let lines = areas.split_off(1);
    areas = bare.iter().map(|&rect| LineRect { rect, color }).collect();
    if !bare.is_empty() {
      areas.extend(lines);
    }
    out.pictures = areas.len() as u32;
    areas.extend(solid);
    out.areas = areas;
    out
  }

  /// Drops the PDF tiles over the budget; their textures serve the next tiles.
  pub fn evict_pdf_tiles(&mut self) {
    self.pdf_tiles.evict();
    for tile in self.pdf_tiles.dropped.drain(..) {
      self.spare.put(tile.texture);
    }
  }

  /// Frees what waits to be used again.
  pub fn drop_spare(&mut self) {
    self.pdf_tiles.dropped.clear();
    self.spare.clear();
  }

  /// As [`Renderer::drop_spare`], and workers that still finish tiles of the closed notebook keep nothing.
  pub fn reset_spare(&mut self) {
    self.pdf_tiles.dropped.clear();
    self.spare.close();
    self.spare = Spare::default();
  }

  /// The format of PDF tile textures.
  pub fn tile_format(&self) -> wgpu::TextureFormat {
    if self.format.has_srgb_suffix() {
      wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
      wgpu::TextureFormat::Rgba8Unorm
    }
  }

  /// Uploads rows of a rendered PDF tile; with the last ones it goes into the tile cache.
  pub fn upload_tile(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mut upload: Upload) {
    let bytes = upload.bytes();
    let (key, size) = (upload.tile.key, upload.tile.size);
    let texture = match &upload.tile.pixels {
      // of a device that is gone
      Pixels::Staged(t) if t.device != *device => return,
      Pixels::Staged(t) => t.texture.clone(),
      pixels => {
        let texture = upload
          .tile
          .texture
          .take()
          .unwrap_or_else(|| self.spare.texture(device, self.tile_format(), size).0);
        match pixels {
          Pixels::Host(write) => write(queue, &texture, upload.rows.clone()),
          Pixels::Rgba(rgba) => {
            let row = 4 * size.0 as usize;
            let part = &rgba[upload.rows.start as usize * row..upload.rows.end as usize * row];
            write_rows(queue, &texture, size.0, upload.rows.start, part);
          }
          Pixels::Staged(_) => {}
        }
        texture
      }
    };
    self.uploaded.pdf += bytes;
    if !upload.completes() {
      upload.tile.texture = Some(texture);
      self.pdf_tiles.uploaded_part(upload);
      return;
    }
    if let Pixels::Staged(tile) = upload.tile.pixels {
      self.staged.push(tile);
    }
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
    // a tile that was not there changes what the page draws by itself
    if self.pdf_tiles.get(&key).is_some() {
      self.invalidate("pdf tile");
    }
    let bytes = u64::from(size.0) * u64::from(size.1) * 4;
    self.uploaded.pdf_tiles += 1;
    self.pdf_tiles.insert(key, PdfTile { group, texture }, bytes);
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
        usage: CARRIED,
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
        drawn: [0, 0, size.0, size.1],
        pictures: Vec::new(),
        light: false,
      });
    }
    self
      .cache
      .as_ref()
      .expect("page cache")
      .texture
      .create_view(&Default::default())
  }

  /// Where only the size of the view changed, takes the picture of the page over into a cache of the new size and draws
  /// no more than what came into sight. Gives whether it drew something.
  #[allow(clippy::too_many_arguments)]
  fn carry_over(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    key: PageKey,
    scene: Option<&Scene>,
    fonts: &mut Fonts,
    pdf: &[Vec<(Rect, PdfTileKey)>],
    images: &[Option<ImageKey>],
    part: PixelRect,
  ) -> bool {
    let size = (key.view.size_px.0.max(1), key.view.size_px.1.max(1));
    let view = key.view;
    let same = |old: PageKey| {
      let view = View {
        size_px: view.size_px,
        ..old.view
      };
      // a picture at the edge that came or went changes nothing of the rest
      PageKey {
        view,
        pictures: key.pictures,
        ..old
      } == key
    };
    let highlighter = self.highlighted(scene);
    let whole_layer = |cache: &PageCache| match highlighter {
      true => self.layer_drawn && self.layer.as_ref().is_some_and(|l| l.size == cache.size),
      false => true,
    };
    let kept = |c: &PageCache| c.size != size && c.key.is_some_and(same) && whole_layer(c);
    if !self.cache.as_ref().is_some_and(kept) || !self.staged.is_empty() {
      return false;
    }
    let cache = self.cache.as_ref().expect("page cache");
    let Some(mut done) = overlap(cache.drawn, [0, 0, size.0, size.1]) else {
      return false;
    };
    let pictures = self.placed(scene, pdf, images);
    let area = cull_rect(&view, page_rect(&view, done));
    let in_it = |p: &&(Rect, u64)| intersects(p.0, area);
    if !cache.pictures.iter().filter(in_it).eq(pictures.iter().filter(in_it)) {
      return false;
    }
    let right = (part[2] > done[2]).then(|| [done[2], 0, part[2] - done[2], done[3]]);
    let below = (part[3] > done[3]).then(|| [0, done[3], done[2].max(part[2]), part[3] - done[3]]);
    // a smaller one only loses pixels
    let light = cache.light;
    if light && (right.is_some() || below.is_some()) {
      return false;
    }
    let steps = match (right, below) {
      (Some(right), Some(below)) => vec![Some(right), Some(below)],
      (right, below) => vec![right.or(below)],
    };
    for (i, strip) in steps.iter().copied().enumerate() {
      let old = self.cache.take().expect("page cache");
      let old_layer = self.layer.take_if(|_| highlighter);
      let target = self.cache(device, size);
      // what the next strip writes into the buffers must not reach this one
      let mut early = (i + 1 < steps.len()).then(|| device.create_command_encoder(&Default::default()));
      let encoder = early.as_mut().unwrap_or(&mut *encoder);
      if let Some(strip) = strip {
        self.render_page(
          device, queue, encoder, &target, &view, scene, fonts, pdf, images, strip, part, false,
        );
      }
      // after the pass, which clears all of its target
      let mut copy = |from: &wgpu::Texture, to: &wgpu::Texture| {
        let extent = wgpu::Extent3d {
          width: done[2],
          height: done[3],
          depth_or_array_layers: 1,
        };
        encoder.copy_texture_to_texture(from.as_image_copy(), to.as_image_copy(), extent);
      };
      copy(&old.texture, &self.cache.as_ref().expect("page cache").texture);
      if let Some(old) = old_layer {
        let layer = sized_layer(&mut self.layer, device, &self.composite_layout, size);
        copy(old.view.texture(), layer.view.texture());
      }
      queue.submit(early.map(wgpu::CommandEncoder::finish));
      if let Some(strip) = strip {
        self.page_patches += 1;
        self.patched_px += u64::from(strip[2]) * u64::from(strip[3]);
        done = joined(done, strip);
      }
      let cache = self.cache.as_mut().expect("page cache");
      (cache.key, cache.drawn) = (Some(key), done);
    }
    let cache = self.cache.as_mut().expect("page cache");
    (cache.pictures, cache.light) = (pictures, light);
    steps[0].is_some()
  }

  /// Whether the page has highlighter ink, added or in progress too, and so a layer of it.
  fn highlighted(&self, scene: Option<&Scene>) -> bool {
    let page = self.page.as_ref().filter(|_| scene.is_some());
    page.is_some_and(|p| p.highlighter_len > 0 || self.overlay.has_highlighter())
  }

  /// `pdf[i]` lists the tiles drawn for `Scene::pdf[i]`, bottom first, each with the page rect it covers;
  /// `images[i]` the decode drawn for on-demand image `Scene::images[i]`; those not uploaded draw nothing. `pictures` is
  /// [`Self::pictures`] of both. `load` is the page area to load ink for now and the one to load after it; with `None`
  /// nothing is loaded.
  ///
  /// The page (everything below the strokes added since the upload and the wet ones) is rendered into a cache
  /// texture, which is copied to `target` and kept while the view and what it draws stay the same, also while content
  /// is missing. Only [`Self::part`] of it is drawn while the view moves. Highlighter ink in progress
  /// goes below the page's ink: where it changed, the page is drawn again.
  #[allow(clippy::too_many_arguments)]
  pub fn render(
    &mut self,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::TextureView,
    view: &View,
    scene: Option<&Scene>,
    fonts: &mut Fonts,
    pdf: &[Vec<(Rect, PdfTileKey)>],
    images: &[Option<ImageKey>],
    pictures: u64,
    load: Option<(Rect, Rect)>,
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
    if let Some((visible, prefetch)) = load {
      self.ink_missing = scene.map_or(0, |s| self.upload_ink_tiles(device, queue, s, view, visible, prefetch));
    }
    let key = PageKey {
      view: *view,
      generation: self.generation,
      pictures,
    };
    let dirty = self.dirty.take();
    let full = [0, 0, size.0, size.1];
    let part = self
      .part
      .map_or(full, |(w, h)| [0, 0, w.clamp(1, size.0), h.clamp(1, size.1)]);
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
      label: Some("oxnote canvas"),
    });
    let gpu_ms = self.timer.as_mut().and_then(GpuTimer::take);
    if let Some(timer) = &mut self.timer {
      timer.start(&mut encoder);
    }
    let grown = dirty.is_none() && self.carry_over(device, queue, &mut encoder, key, scene, fonts, pdf, images, part);
    let cached = self.cache.as_ref().filter(|c| c.size == size);
    // why to draw it again
    let redraw = match cached.and_then(|c| Some((c.key?, c.drawn))) {
      None => Some("size"),
      Some((old, _)) if old.view != key.view => Some("view"),
      Some((old, _)) if old.generation != key.generation => Some(self.changed),
      Some((old, _)) if old.pictures != key.pictures => Some("picture"),
      Some((_, drawn)) if drawn[2] < part[2] || drawn[3] < part[3] => Some("rest"),
      Some(_) => None,
    }
    .map(|why| (part, why));
    let dirty = dirty.filter(|_| redraw.is_none()).and_then(|d| touched_pixels(view, d));
    let patch = dirty.and_then(|px| overlap(px, part)).map(|px| (px, "highlighter"));
    // what changed outside of `part` was drawn for a larger one: no longer
    if let (Some(px), Some(cache)) = (dirty, &mut self.cache)
      && overlap(px, cache.drawn) != overlap(px, part)
    {
      cache.drawn = part;
    }
    let uploaded = std::mem::take(&mut self.uploaded);
    self.frame = FrameStats {
      redraw: redraw.or(patch).map(|(_, why)| why).or(grown.then_some("size")),
      patch: patch.is_some(),
      image_upload_bytes: uploaded.images,
      pdf_upload_bytes: uploaded.pdf,
      pdf_uploads: uploaded.pdf_tiles,
      ink_missing: self.ink_missing,
      images_pending: self.pending_images.len() + self.pending_image_uploads.len(),
      submit_ms: 0.0,
      gpu_ms,
    };
    self.staged.iter().for_each(|t| t.copy(&mut encoder));
    if let Some((clip, _)) = redraw.or(patch) {
      let cache = self.cache(device, size);
      let patch = patch.is_some();
      self.render_page(
        device,
        queue,
        &mut encoder,
        &cache,
        view,
        scene,
        fonts,
        pdf,
        images,
        clip,
        clip,
        patch,
      );
      if patch {
        self.page_patches += 1;
        self.patched_px += u64::from(clip[2]) * u64::from(clip[3]);
      } else {
        self.page_renders += 1;
        let pictures = self.placed(scene, pdf, images);
        let light = self.shape_stats.instances < LIGHT_SHAPES && scene.is_none_or(|s| little_else(s, view, clip));
        let cache = self.cache.as_mut().expect("page cache");
        (cache.key, cache.drawn) = (Some(key), clip);
        (cache.pictures, cache.light) = (pictures, light);
      }
    }
    self.fill_levels(queue, self.shape_stats.level);
    let mark = self.preview.map(|p| p.mark(view));
    self.mark.write(device, queue, mark.as_slice());
    let lifted = match scene.filter(|_| self.page.is_some()) {
      Some(scene) if self.overlay.lifted_highlighter.len > 0 => {
        self.draw_lifted(device, queue, &mut encoder, view, scene, pdf, images, part)
      }
      _ => None,
    };
    let above = scene.is_some() && self.page.is_some() && {
      let Overlay {
        delta,
        lifted: moved,
        wet,
        ..
      } = &self.overlay;
      lifted.is_some() || delta.len > self.places.ink_top || moved.len > 0 || wet.len > 0
    };
    self.bare = self.read_back && !above && self.mark.len == 0;
    self.composites += u64::from(!self.bare);
    let new = self
      .warm
      .as_mut()
      .filter(|_| self.read_back)
      .and_then(|w| w.sizes.add(size).then_some(&w.pixel));
    let pixel = new.filter(|_| self.bare);
    self.warmed += u64::from(pixel.is_some());
    // a bare page leaves `target` alone
    if let Some(target) = pixel.or((!self.bare).then_some(target)) {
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
      if !self.bare && scene.is_some() && self.page.is_some() {
        if let Some(lifted) = &lifted {
          self.composite_lifted(&mut pass, lifted);
          scissor(&mut pass, [0, 0, size.0, size.1]);
        }
        let Overlay { delta, lifted, wet, .. } = &self.overlay;
        for (ink, group, from) in [
          (delta, &self.uniform_group, self.places.ink_top),
          (lifted, &self.lift_group, 0),
          (wet, &self.uniform_group, 0),
        ] {
          if ink.len > from {
            pass.set_pipeline(self.ink(ink.off_chord, view.px_per_pt()));
            pass.set_bind_group(0, group, &[]);
            ink.draw_from(&mut pass, from);
          }
        }
      }
      if self.mark.len > 0 {
        pass.set_pipeline(&self.marks);
        pass.set_bind_group(0, &self.uniform_group, &[]);
        self.mark.draw(&mut pass);
      }
    }
    if let Some(timer) = &mut self.timer {
      timer.stop(&mut encoder);
    }
    let commands = encoder.finish();
    let submit = Clock::start();
    queue.submit([commands]);
    self.frame.submit_ms = submit.ms();
    self.staged.drain(..).for_each(|mut t| t.submitted(&self.spare));
    if let Some(timer) = &mut self.timer {
      timer.submitted();
    }
    // a patch draws the glyphs prepared for the page
    if redraw.is_some() || grown {
      self.atlas.trim();
    }
  }

  /// Draws the lifted highlighter ink over the page cache copied to the target.
  fn composite_lifted(&self, pass: &mut wgpu::RenderPass<'_>, lifted: &Lifted) {
    let Lifted { clip, below, inputs } = lifted;
    let cache = &self.cache.as_ref().expect("page cache").group;
    let layer = self.layer.as_ref().map(|l| &l.group);
    let (before, ink) = match self.layer_drawn {
      true => (layer, self.lift_layer.as_ref().map(|l| &l.group)),
      false => (Some(&self.no_layer.group), layer),
    };
    let lifted_pipes = self.lifted.get().expect("lifted pipelines");
    let areas = |pass: &mut wgpu::RenderPass<'_>, range: std::ops::Range<u32>| {
      if let Some(buffer) = self.lift_areas.buffer.as_ref().filter(|_| !range.is_empty()) {
        pass.set_pipeline(&lifted_pipes.lift);
        pass.set_bind_group(1, cache, &[]);
        pass.set_bind_group(2, before.expect("layer"), &[]);
        pass.set_bind_group(3, ink.expect("lifted layer"), &[]);
        pass.set_vertex_buffer(0, buffer.slice(..));
        pass.draw(0..6, range);
      }
    };
    scissor(pass, *clip);
    pass.set_bind_group(0, &self.uniform_group, &[]);
    areas(pass, 0..below.pictures);
    if let (Some(inputs), Some(glass)) = (inputs, &self.lift_through.buffer) {
      let starts = std::iter::once(0).chain(below.see_through.iter().map(|(_, end)| *end));
      let parts = || {
        starts
          .clone()
          .zip(&below.see_through)
          .map(|(start, (p, end))| (p, start..*end))
      };
      pass.set_bind_group(1, inputs, &[]);
      pass.set_vertex_buffer(0, glass.slice(..));
      pass.set_pipeline(&lifted_pipes.single);
      for (picture, part) in parts() {
        pass.set_bind_group(2, &picture.group, &[]);
        pass.draw(0..6, part);
      }
      if let Some(px) = below.stacked {
        self.composite_stacked(pass, px, inputs, glass, &parts().collect::<Vec<_>>());
        scissor(pass, *clip);
      }
    }
    // the light of all that is there, also of see-through pictures above or below
    areas(pass, below.pictures..below.areas.len() as u32);
  }

  /// [`Self::composite_lifted`] for the pixels `px` in which see-through pictures overlap, from scratch.
  fn composite_stacked(
    &self,
    pass: &mut wgpu::RenderPass<'_>,
    px: PixelRect,
    inputs: &wgpu::BindGroup,
    glass: &wgpu::Buffer,
    parts: &[(&Picture, std::ops::Range<u32>)],
  ) {
    let lifted_pipes = self.lifted.get().expect("lifted pipelines");
    scissor(pass, px);
    let copy = |pass: &mut wgpu::RenderPass<'_>, pipeline| {
      pass.set_pipeline(pipeline);
      pass.set_bind_group(0, &self.cache.as_ref().expect("page cache").group, &[]);
      pass.draw(0..3, 0..1);
    };
    copy(pass, &self.blit);
    pass.set_bind_group(0, &self.uniform_group, &[]);
    pass.set_bind_group(1, inputs, &[]);
    pass.set_vertex_buffer(0, glass.slice(..));
    // the first part of each has the page colour and covers all of it
    for (picture, part) in parts.iter().rev() {
      pass.set_bind_group(2, &picture.group, &[]);
      for pipeline in &lifted_pipes.pictures {
        pass.set_pipeline(pipeline);
        pass.draw(0..6, part.start..part.start + 1);
      }
    }
    // then lines and page; each hides what comes after it, so both draws of one before the next
    let bare = parts.last().map_or(0, |(_, part)| part.end)..self.lift_through.len;
    for i in bare.rev() {
      for pipeline in &lifted_pipes.paper {
        pass.set_pipeline(pipeline);
        pass.draw(0..6, i..i + 1);
      }
    }
    copy(pass, &self.opaque);
  }

  /// The PDF tiles and images a frame draws, as one number.
  pub fn pictures(&self, pdf: &[Vec<(Rect, PdfTileKey)>], images: &[Option<ImageKey>]) -> u64 {
    let mut hash = DefaultHasher::new();
    for (i, tiles) in pdf.iter().enumerate() {
      for (_, key) in tiles.iter().filter(|(_, key)| self.pdf_tiles.get(key).is_some()) {
        (i, key).hash(&mut hash);
      }
    }
    for drawn in images.iter().enumerate().filter(|(_, key)| key.is_some()) {
      drawn.hash(&mut hash);
    }
    hash.finish()
  }

  /// As [`Self::pictures`], each by itself with its place on the page.
  fn placed(
    &self,
    scene: Option<&Scene>,
    pdf: &[Vec<(Rect, PdfTileKey)>],
    images: &[Option<ImageKey>],
  ) -> Vec<(Rect, u64)> {
    let one = |drawn: &dyn Fn(&mut DefaultHasher)| {
      let mut hash = DefaultHasher::new();
      drawn(&mut hash);
      hash.finish()
    };
    let tiles = pdf
      .iter()
      .enumerate()
      .flat_map(|(i, tiles)| tiles.iter().map(move |t| (i, t)));
    let tiles = tiles.filter(|(_, (_, key))| self.pdf_tiles.get(key).is_some());
    let tiles = tiles.map(|(i, (rect, key))| (*rect, one(&|h| (i, key).hash(h))));
    let images = scene.iter().flat_map(|s| s.images.iter().zip(images).enumerate());
    let images = images.filter(|(_, (_, key))| key.is_some());
    tiles
      .chain(images.map(|(i, (q, key))| (q.rect, one(&|h| (i, key).hash(h)))))
      .collect()
  }

  /// The texture image `i` of the scene draws, `None` while it has none; `images` as in [`Self::render`].
  fn image<'a>(
    &'a self,
    page: &'a PageGpu,
    scene: &Scene,
    images: &[Option<ImageKey>],
    i: usize,
  ) -> Option<&'a Picture> {
    match scene.images[i].texture {
      Some(t) => page.textures.get(t).and_then(Option::as_ref),
      None => {
        let key = images.get(i).copied().flatten()?;
        self.image_gpu.entries.get(&key).map(|e| &e.picture)
      }
    }
  }

  /// Sets the pipeline for images and PDF tiles, with or without highlighter ink above.
  fn begin_pictures(&self, pass: &mut wgpu::RenderPass<'_>, highlighter: bool) {
    match self.layer.as_ref().filter(|_| highlighter) {
      Some(layer) => {
        pass.set_pipeline(&self.images_tinted);
        pass.set_bind_group(2, &layer.group, &[]);
      }
      None => pass.set_pipeline(&self.images),
    }
    pass.set_bind_group(0, &self.uniform_group, &[]);
  }

  /// Everything below the overlays into `target`: background, highlighter layer, then the page's commands, drawn within
  /// `clip` and skipped where they lie outside of it. A `patch` keeps the rest of `target`, which shows the same page
  /// at the same view, and draws the text prepared before; else that of `shown` is prepared, for patches to come.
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
    pdf: &[Vec<(Rect, PdfTileKey)>],
    images: &[Option<ImageKey>],
    clip: PixelRect,
    shown: PixelRect,
    patch: bool,
  ) {
    let area = page_rect(view, clip);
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
    let page_color = page_background.and_then(|b| b.color).unwrap_or(view.background);
    let mut lines = page_background
      .and_then(|b| b.lines.as_ref())
      .map_or_else(Vec::new, |l| background::line_rects(l, view));
    if patch {
      let [r, g, b] = [page_color.r, page_color.g, page_color.b].map(|c| f32::from(c) / 255.0);
      let rect = clip.map(|v| v as f32);
      lines.insert(
        0,
        LineRect {
          rect,
          color: [r, g, b, 1.0],
        },
      );
    }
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
    if let Some(scene) = scene.filter(|_| !patch) {
      let shown = page_rect(view, shown);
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
          .filter(|t| intersects(t.rect(), shown))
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
    if !patch {
      // a page with many text batches leaves no renderers behind for the next
      self.text.truncate(text_batches.max(MIN_TEXT_RENDERERS));
    }

    let level = self.level(view);
    if scene.is_some() {
      self.level_windows(device, level);
      // also for a missing tile outside of what is loaded for now
      if level == 0 && scene.is_some_and(|s| !s.ink.tiles.is_empty()) {
        self.level_windows(device, 1);
      }
    }
    let cull = cull_rect(view, area);
    let runs = scene.map_or(&[][..], |s| &s.highlighter_runs);
    let inked_runs: Vec<Run> = runs.iter().filter(|r| intersects(r.bounds, cull)).cloned().collect();
    let has_highlighter = self.highlighted(scene);
    if !has_highlighter {
      self.layer_drawn = false;
      self.lift_layer = None;
    } else {
      let (layer, empty) = self.page_layer(device, size);
      let page = self.page.as_ref().expect("page");
      let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("oxnote highlighter"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
          view: &layer,
          depth_slice: None,
          resolve_target: None,
          ops: wgpu::Operations {
            load: match patch && !empty {
              true => wgpu::LoadOp::Load,
              false => wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            },
            store: wgpu::StoreOp::Store,
          },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
      });
      scissor(&mut pass, clip);
      if patch {
        pass.set_pipeline(&self.clear);
        pass.draw(0..3, 0..1);
      }
      pass.set_pipeline(&self.highlighter);
      pass.set_bind_group(0, &self.uniform_group, &[]);
      let mut added = &self.places.highlighter[..];
      if page.highlighter.is_some() || !added.is_empty() {
        let mut drawn = 0;
        let mut sent = 0;
        let mut draw = |pass: &mut wgpu::RenderPass<'_>, part: std::ops::Range<u32>| {
          let Some(shapes) = &page.highlighter else { return };
          let Some(buffer) = shapes.drawn().buffer() else { return };
          pass.set_vertex_buffer(0, buffer.slice(..));
          let parts = inked_runs
            .iter()
            .map(|r| r.range.start.max(part.start)..r.range.end.min(part.end));
          for r in merged(parts.filter(|r| !r.is_empty())) {
            sent += shapes.need(queue, &r);
            pass.draw(0..6, r);
          }
        };
        // pictures and boxes hide the ink below them, in page order
        for (scene, ci, cmd) in scene
          .iter()
          .flat_map(|s| s.cmds.iter().enumerate().map(move |(i, c)| (s, i, c)))
        {
          let (rect, below) = match cmd {
            Cmd::Image(i) => (scene.images[*i].rect, scene.images[*i].highlighter_below),
            Cmd::Pdf(i) => (scene.pdf[*i].rect, scene.pdf[*i].highlighter_below),
            Cmd::Box(i) if page.shows(&scene.boxes[*i]) => (scene.boxes[*i].rect, scene.boxes[*i].highlighter_below),
            _ => continue,
          };
          let near = cull_rect(view, rect);
          let covers = |b: &Option<Rect>| b.is_some_and(|b| intersects(b, near));
          if !inked_runs
            .iter()
            .any(|r| r.range.start < below && intersects(r.bounds, near))
            && !self.places.highlighter.iter().any(|(at, _, b)| *at <= ci && covers(b))
          {
            continue;
          }
          let Some(hidden) = pixel_rect(view, rect).and_then(|r| overlap(r, clip)) else {
            continue;
          };
          let texture = match cmd {
            Cmd::Image(i) => match (self.image(page, scene, images, *i), &page.quads) {
              (Some(t), Some(quads)) => Some((*i as u32, t, quads)),
              _ => continue,
            },
            _ => None,
          };
          if below > drawn {
            draw(&mut pass, drawn..below);
            drawn = below;
          }
          while let Some(((_, shapes, _), rest)) = added.split_first().filter(|((at, ..), _)| *at <= ci) {
            self.overlay.delta_highlighter.draw_part(&mut pass, shapes.clone());
            added = rest;
          }
          match texture {
            Some((i, texture, quads)) => {
              pass.set_pipeline(&self.images_hide);
              pass.set_bind_group(1, &texture.group, &[]);
              pass.set_vertex_buffer(0, quads.slice(..));
              pass.draw(0..6, i..i + 1);
            }
            None => {
              scissor(&mut pass, hidden);
              pass.set_pipeline(&self.clear);
              pass.draw(0..3, 0..1);
              scissor(&mut pass, clip);
            }
          }
          pass.set_pipeline(&self.highlighter);
        }
        draw(&mut pass, drawn..page.highlighter_len);
        self.shape_stats.level_upload_bytes += sent;
      }
      let first = added.first().map_or(self.places.highlighter_top, |a| a.1.start);
      let delta = &self.overlay.delta_highlighter;
      delta.draw_part(&mut pass, first..delta.len);
      self.overlay.wet_highlighter.draw(&mut pass);
    }
    let bg = [page_color.r, page_color.g, page_color.b].map(|c| {
      let c = f32::from(c) / 255.0;
      f64::from(if linear { to_linear(c) } else { c })
    });
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
      label: Some("oxnote page"),
      color_attachments: &[Some(wgpu::RenderPassColorAttachment {
        view: target,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
          load: match patch {
            true => wgpu::LoadOp::Load,
            false => wgpu::LoadOp::Clear(wgpu::Color {
              r: bg[0],
              g: bg[1],
              b: bg[2],
              a: 0.0,
            }),
          },
          store: wgpu::StoreOp::Store,
        },
      })],
      depth_stencil_attachment: None,
      timestamp_writes: None,
      occlusion_query_set: None,
      multiview_mask: None,
    });
    scissor(&mut pass, clip);
    if self.lines.len > 0 {
      pass.set_pipeline(&self.background);
      pass.set_bind_group(0, &self.uniform_group, &[]);
      self.lines.draw(&mut pass);
    }
    let (Some(scene), Some(page)) = (scene, self.page.as_ref()) else {
      return;
    };
    // the layer is empty elsewhere
    let inked = inked_runs.iter().fold(None, |a, r| union(a, Some(r.bounds)));
    let inked = union(inked, union(self.delta_bounds, self.wet_bounds)).filter(|_| has_highlighter);
    let inked = inked
      .and_then(|r| touched_pixels(view, r))
      .and_then(|px| overlap(px, clip));
    let inked_area = inked.map(|px| page_rect(view, px));
    let tinted = |rect: Rect| inked_area.is_some_and(|a| intersects(rect, a));
    if let Some(px) = inked {
      scissor(&mut pass, px);
      pass.set_pipeline(&self.composite);
      pass.set_bind_group(0, &self.layer.as_ref().expect("layer").group, &[]);
      pass.draw(0..3, 0..1);
      scissor(&mut pass, clip);
    }
    let mut batch = 0;
    let mut added = &self.places.ink[..];
    let mut pieces = Vec::new();
    for (ci, cmd) in scene.cmds.iter().enumerate() {
      let (own, later) = added.split_at(added.iter().take_while(|i| i.cmd <= ci).count());
      added = later;
      if !own.is_empty() {
        pass.set_pipeline(self.ink(self.overlay.delta.off_chord, view.px_per_pt()));
        pass.set_bind_group(0, &self.uniform_group, &[]);
      }
      let (before, own) = own.split_at(own.iter().take_while(|i| i.at.is_none()).count());
      for insert in before {
        self
          .overlay
          .delta
          .insert(&mut pass, &mut self.shape_stats, insert, cull);
      }
      match cmd {
        Cmd::Shapes(_) | Cmd::InkTiles(_) => {
          let mut off_chord = ink_pieces(&mut pieces, page, scene, (ci, level), own, cull);
          if !own.is_empty() {
            off_chord = off_chord.max(self.overlay.delta.off_chord);
          }
          pass.set_pipeline(self.ink(off_chord, view.px_per_pt()));
          pass.set_bind_group(0, &self.uniform_group, &[]);
          let delta = &self.overlay.delta;
          draw_pieces(
            &mut pass,
            &pieces,
            page,
            level,
            delta,
            queue,
            cull,
            &mut self.shape_stats,
          );
        }
        Cmd::Flat(_) => {
          let Some(buffer) = &page.flat.shapes else { continue };
          let runs = visible_runs(&scene.runs[0][ci], cull);
          if runs.is_empty() {
            continue;
          }
          pass.set_pipeline(&self.shapes);
          pass.set_bind_group(0, &self.uniform_group, &[]);
          for r in runs {
            self
              .shape_stats
              .draw(&mut pass, buffer.drawn(), page.flat.windows.as_ref(), r);
          }
        }
        Cmd::Image(i) if !intersects(scene.images[*i].rect, cull) => {}
        Cmd::Image(i) => {
          let (Some(quads), Some(texture)) = (&page.quads, self.image(page, scene, images, *i)) else {
            continue;
          };
          self.begin_pictures(&mut pass, tinted(scene.images[*i].rect));
          pass.set_bind_group(1, &texture.group, &[]);
          pass.set_vertex_buffer(0, quads.slice(..));
          let i = *i as u32;
          pass.draw(0..6, i..i + 1);
        }
        Cmd::Pdf(i) => {
          if let (Some(tiles), Some(buffer)) = (pdf.get(*i), &self.pdf_quads.buffer) {
            self.begin_pictures(&mut pass, tinted(scene.pdf[*i].rect));
            pass.set_vertex_buffer(0, buffer.slice(..));
            for (j, (_, key)) in tiles.iter().enumerate() {
              let Some(PdfTile { group, .. }) = self.pdf_tiles.get(key) else {
                continue;
              };
              pass.set_bind_group(1, group, &[]);
              let n = pdf_start[*i] + j as u32;
              pass.draw(0..6, n..n + 1);
            }
          }
        }
        Cmd::Box(i) => {
          let b = &scene.boxes[*i];
          // lifted ink shows on the box as well
          if (has_highlighter || self.overlay.lifted_highlighter.len > 0)
            && page.shows(b)
            && let Some(tinted) = pixel_rect(view, b.rect).and_then(|r| overlap(r, clip))
          {
            scissor(&mut pass, tinted);
            let layer = self.layer.as_ref().filter(|_| has_highlighter);
            pass.set_pipeline(&self.multiply);
            pass.set_bind_group(0, &layer.unwrap_or(&self.no_layer).group, &[]);
            pass.draw(0..3, 0..1);
            scissor(&mut pass, clip);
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

/// A piece of an ink command.
enum Piece<'a> {
  Added(&'a Insert),
  Own(Source, std::ops::Range<u32>),
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
  Level(usize),
  Tile(u32),
}

/// What ink command `ci` draws at `level`, in page order: full detail from a resident tile, else the same strokes at
/// level 1, with the added strokes between its own. Runs of one source with nothing drawn between them are one draw.
/// Returns the largest [`Shape::off_chord`] of its own.
fn ink_pieces<'a>(
  out: &mut Vec<Piece<'a>>,
  page: &PageGpu,
  scene: &Scene,
  (ci, level): (usize, usize),
  mut added: &'a [Insert],
  visible: Rect,
) -> f32 {
  out.clear();
  let mut off_chord = 0.0f32;
  let own = |out: &mut Vec<Piece<'a>>, source, range: std::ops::Range<u32>| match out.last_mut() {
    _ if range.is_empty() => {}
    Some(Piece::Own(s, r)) if *s == source && r.end == range.start => r.end = range.end,
    _ => out.push(Piece::Own(source, range)),
  };
  let put = |out: &mut Vec<Piece<'a>>, insert: &'a Insert| {
    if insert.bounds.is_some_and(|b| intersects(b, visible)) {
      out.push(Piece::Added(insert));
    }
  };
  match &scene.cmds[ci] {
    Cmd::InkTiles(layer) if level == 0 => {
      let runs = scene.ink.layers[*layer].runs.iter().enumerate();
      for (ri, run) in runs.filter(|(_, r)| intersects(r.bounds, visible)) {
        off_chord = off_chord.max(run.off_chord);
        let (source, whole) = match page.tiles.get(run.tile) {
          Some(_) => (Source::Tile(run.tile), run.range.clone()),
          None => (Source::Level(1), run.coarse.clone()),
        };
        let mut from = whole.start;
        while let Some((first, rest)) = added.split_first().filter(|(i, _)| i.run <= ri) {
          let cut = match (first.run == ri, first.cut, first.at) {
            (true, Some(cut), _) if matches!(source, Source::Tile(_)) => cut,
            (true, Some(_), Some(at)) => at.0[1],
            _ => from,
          };
          if cut > from {
            own(out, source, from..cut);
            from = cut;
          }
          put(out, first);
          added = rest;
        }
        own(out, source, from..whole.end);
      }
    }
    cmd => {
      let runs = match (scene.runs[level].get(ci).filter(|r| !r.is_empty()), cmd) {
        (Some(runs), _) => {
          let seen = runs.iter().filter(|r| intersects(r.bounds, visible));
          off_chord = seen.map(|r| r.off_chord).fold(0.0, f32::max);
          visible_runs(runs, visible)
        }
        (None, Cmd::Shapes(ranges)) => {
          off_chord = f32::INFINITY;
          vec![ranges[level].clone()]
        }
        _ => Vec::new(),
      };
      for run in runs {
        let mut from = run.start;
        while let Some((first, rest)) = added.split_first() {
          let at = first.at.map_or(0, |a| a.0[level]);
          if at >= run.end {
            break;
          }
          if at > from {
            own(out, Source::Level(level), from..at);
            from = at;
          }
          put(out, first);
          added = rest;
        }
        own(out, Source::Level(level), from..run.end);
      }
    }
  }
  added.iter().for_each(|i| put(out, i));
  off_chord
}

#[allow(clippy::too_many_arguments)]
fn draw_pieces(
  pass: &mut wgpu::RenderPass<'_>,
  pieces: &[Piece<'_>],
  page: &PageGpu,
  level: usize,
  delta: &Strokes,
  queue: &wgpu::Queue,
  visible: Rect,
  stats: &mut ShapeStats,
) {
  for piece in pieces {
    match piece {
      Piece::Added(insert) => delta.insert(pass, stats, insert, visible),
      Piece::Own(Source::Level(l), range) => {
        let gpu = &page.levels[*l];
        let Some(buffer) = &gpu.shapes else { continue };
        if *l != level {
          stats.fallback_instances += range.len() as u64;
        }
        stats.level_upload_bytes += buffer.need(queue, range);
        stats.draw(pass, buffer.drawn(), gpu.windows.as_ref(), range.clone());
      }
      Piece::Own(Source::Tile(t), range) => {
        let gpu = page.tiles.get(*t).expect("resident tile");
        stats.draw(pass, gpu.shapes.drawn(), gpu.windows.as_ref(), range.clone());
      }
    }
  }
}

/// An sRGB-encoded channel in linear light.
fn to_linear(c: f32) -> f32 {
  match c <= 0.04045 {
    true => c / 12.92,
    false => ((c + 0.055) / 1.055).powf(2.4),
  }
}

fn from_linear(c: f32) -> f32 {
  match c <= 0.0031308 {
    true => c * 12.92,
    false => 1.055 * c.powf(1.0 / 2.4) - 0.055,
  }
}

fn scissor(pass: &mut wgpu::RenderPass<'_>, [x, y, w, h]: PixelRect) {
  pass.set_scissor_rect(x, y, w, h);
}

/// Measures time where the platform has a clock.
struct Clock(#[cfg(not(target_arch = "wasm32"))] std::time::Instant);

impl Clock {
  fn start() -> Self {
    Self(
      #[cfg(not(target_arch = "wasm32"))]
      std::time::Instant::now(),
    )
  }

  fn ms(&self) -> f32 {
    #[cfg(not(target_arch = "wasm32"))]
    return self.0.elapsed().as_secs_f32() * 1000.0;
    #[cfg(target_arch = "wasm32")]
    0.0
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

#[cfg(test)]
mod tests {
  use std::cell::Cell;
  use std::sync::{Mutex, MutexGuard};

  use oxnote_core::{
    AssetStore, Block, BlockContent, InkContent, InkPoint, InkTool, MemoryAssetStore, Notebook, Page, Stroke,
  };

  use super::*;
  use crate::{Canvas, CanvasOptions, render_to_rgba};

  thread_local! {
    static STRICT: Cell<bool> = const { Cell::new(false) };
  }

  /// While `STRICT`, a load outside of a texture returns opaque black: WGSL allows that, our test driver returns zeros.
  pub fn strict(src: &str) -> String {
    if !STRICT.get() || !src.contains("textureLoad(") {
      return src.to_owned();
    }
    let load = "fn strict_load(t: texture_2d<f32>, at: vec2<i32>, level: i32) -> vec4<f32> {
      if (any(at < vec2<i32>(0)) || any(at >= vec2<i32>(textureDimensions(t)))) { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }
      return textureLoad(t, at, level);
    }";
    format!("{}\n{load}", src.replace("textureLoad(", "strict_load("))
  }

  /// One device, used by one test at a time and never dropped: the Vulkan loader crashes when a device is made while
  /// another thread drops its own (M11-10).
  fn gpu() -> Option<MutexGuard<'static, (wgpu::Device, wgpu::Queue)>> {
    static GPU: OnceLock<Option<Mutex<(wgpu::Device, wgpu::Queue)>>> = OnceLock::new();
    let gpu = GPU.get_or_init(|| init_gpu().map(Mutex::new)).as_ref();
    Some(gpu?.lock().unwrap_or_else(|e| e.into_inner()))
  }

  fn init_gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
      backends: wgpu::Backends::VULKAN,
      ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    let adapter = adapters.into_iter().find(|a| a.get_info().driver == "llvmpipe");
    let required = std::env::var("OXNOTE_REQUIRE_GPU").is_ok_and(|v| v == "1");
    assert!(
      adapter.is_some() || !required,
      "OXNOTE_REQUIRE_GPU=1 but no llvmpipe adapter"
    );
    pollster::block_on(adapter?.request_device(&wgpu::DeviceDescriptor::default())).ok()
  }

  #[test]
  fn growing_ink_does_not_copy_the_whole_stroke_for_ranking() {
    let Some(gpu) = gpu() else { return };
    let (d, q) = &*gpu;
    let mut canvas = Canvas::new(d, q, wgpu::TextureFormat::Rgba8Unorm);
    let mut s = Stroke {
      id: Default::default(),
      tool: InkTool::Pen,
      color: oxnote_core::Color::BLACK,
      width: 1.,
      fit_to_curve: true,
      flat_ends: false,
      points: (0..500).map(|i| InkPoint::new(i as f32, 0.)).collect(),
    };
    canvas.set_wet(d, q, std::slice::from_ref(&s));
    s.points.push(InkPoint::new(500., 1.));
    canvas.set_wet(d, q, &[s]);
    assert!(canvas.renderer.wet_ink.is_empty());
    assert!(canvas.renderer.overlay.wet.len >= 500);
  }

  #[test]
  fn tapered_hairlines_rank_the_bend_that_is_drawn() {
    let Some(gpu) = gpu() else { return };
    let (d, q) = &*gpu;
    let options = CanvasOptions {
      force_curves: true,
      system_fonts: false,
      ..Default::default()
    };
    let mut canvas = Canvas::with_options(d, q, wgpu::TextureFormat::Rgba8Unorm, options);
    canvas.finish_late(d);
    canvas.set_page(d, q, &Page::new(""), &Notebook::new("t"), &MemoryAssetStore::new());
    let mut view = View::new((32, 64), 1.);
    view.zoom = 0.75;
    let mut ink = Vec::new();
    for i in 0..16 {
      let a = Point::new(4., 2. + i as f32 * 3.0625);
      let b = Point::new(14., a.y);
      let black = [0., 0., 0., 1.];
      let mut up = Shape::tapered(a, b, 0.02, 0.14, black);
      up.bend = shape::pack_bend([10., 0.], [2.9, 0.55]);
      assert!(up.off_chord() < STRAIGHT_PX);
      let mut back = Shape::tapered(b, a, 0.14, 0.04, black);
      back.kind |= shape::CONTINUES;
      ink.extend([up, back]);
    }
    let wet = &mut canvas.renderer.overlay.wet;
    wet.write(d, q, canvas.renderer.owners.as_ref(), &mut ink);
    let straight = render_to_rgba(d, q, &mut canvas, &view);
    canvas.renderer.overlay.wet.off_chord = f32::INFINITY;
    let curved = render_to_rgba(d, q, &mut canvas, &view);
    let most = straight.iter().zip(curved).map(|(a, b)| a.abs_diff(b)).max().unwrap();
    assert!(most <= 2, "{most}");
  }

  #[test]
  fn no_shader_depends_on_loads_outside_of_a_texture() {
    let Some(gpu) = gpu() else { return };
    let (d, q) = &*gpu;
    let highlighter = |x: f32| Stroke {
      id: Default::default(),
      tool: InkTool::Highlighter,
      color: oxnote_core::Color::rgb(255, 230, 0),
      width: 12.0,
      fit_to_curve: false,
      flat_ends: false,
      points: vec![InkPoint::new(x, 20.0), InkPoint::new(x + 60.0, 70.0)].into(),
    };
    let ink = Block::new(Point::ZERO, BlockContent::Ink(InkContent { strokes: vec![] }));
    // without its asset it shows as a box
    let picture = Block::new(
      Point::new(10.0, 10.0),
      BlockContent::Image(oxnote_core::ImageContent {
        size: Some(oxnote_core::Size::new(60.0, 40.0)),
        ..Default::default()
      }),
    );
    let (mut nb, mut store) = (Notebook::new("t"), MemoryAssetStore::new());
    let mut glass = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(4, 4, image::Rgba([90, 200, 160, 120]))
      .write_to(&mut glass, image::ImageFormat::Png)
      .expect("png");
    let glass = glass.into_inner();
    let len = glass.len() as u64;
    let glass = Block::new(
      Point::new(60.0, 30.0),
      BlockContent::Image(oxnote_core::ImageContent {
        asset: Some(nb.add_asset(store.put(glass), len, "image/png".into(), None)),
        size: Some(oxnote_core::Size::new(30.0, 40.0)),
        ..Default::default()
      }),
    );
    let mut page = Page::new("t");
    page.blocks = vec![picture, glass, ink.clone()];
    let view = View {
      size_px: (160, 120),
      scale: 1.0,
      zoom: 1.0,
      origin: Point::ZERO,
      background: oxnote_core::Color::rgb(255, 255, 255),
    };
    for color in [None, Some(oxnote_core::Color::rgb(200, 220, 240))] {
      page.background = color.map(|c| oxnote_core::PageBackground {
        color: Some(c),
        lines: None,
      });
      let draw = |strict: bool| {
        STRICT.set(strict);
        let options = CanvasOptions {
          system_fonts: false,
          ..Default::default()
        };
        let mut canvas = Canvas::with_options(d, q, wgpu::TextureFormat::Rgba8Unorm, options);
        STRICT.set(false);
        canvas.set_page(d, q, &page, &nb, &store);
        let s = highlighter(20.0);
        canvas.add_strokes(d, q, ink.id, Point::ZERO, std::slice::from_ref(&s));
        canvas.lift(d, q, &[(ink.id, Point::ZERO, s)]);
        render_to_rgba(d, q, &mut canvas, &view)
      };
      let (lenient, strict) = (draw(false), draw(true));
      let off = lenient.iter().zip(&strict).filter(|(a, b)| a != b).count();
      assert_eq!(off, 0, "bytes that differ on paper {color:?}");
    }
  }
}
