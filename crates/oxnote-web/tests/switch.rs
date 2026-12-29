//! The web canvas made again on another device, as `Viewer::step_switch` does when it moves between WebGPU and WebGL2 or
//! between the page's canvas and an OffscreenCanvas: the notebook, view, edits and undo history stay.

use oxnote_canvas::{BuildPhase, Canvas, CanvasBuilder, View};
use oxnote_core::{BlockId, PageId, PageResources, Point, SectionId};
use oxnote_editor::{PointerKind, Sample, Tool};
use oxnote_store::{MemoryInstallation, MemoryStorage, Op, Store};
use oxnote_web::notebook::open_files;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEVICE_ID: uuid::Uuid = uuid::Uuid::from_u128(42);

fn llvmpipe(webgl_limits: bool) -> Option<(wgpu::Device, wgpu::Queue)> {
  let required = std::env::var("OXNOTE_REQUIRE_GPU").is_ok_and(|v| v == "1");
  let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
    backends: wgpu::Backends::VULKAN,
    ..wgpu::InstanceDescriptor::new_without_display_handle()
  });
  let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
  let Some(adapter) = adapters.into_iter().find(|a| a.get_info().driver == "llvmpipe") else {
    assert!(!required, "OXNOTE_REQUIRE_GPU=1 but no llvmpipe adapter");
    eprintln!("skipping: no llvmpipe adapter");
    return None;
  };
  let mut limits = adapter.limits();
  if webgl_limits {
    // WebGL2 exposes no storage buffers to fragment shaders, so ink draws without per-stroke coverage.
    limits.max_storage_buffers_per_shader_stage = 0;
    limits.max_storage_buffer_binding_size = 0;
  }
  pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
    required_limits: limits,
    ..Default::default()
  }))
  .ok()
}

fn sample_notebook() -> oxnote_web::notebook::Opened {
  let mut store = Store::create(MemoryStorage::new(), oxnote_core::NotebookId::new(), DEVICE_ID).unwrap();
  let sec = SectionId::new();
  let page = PageId::new();
  store
    .apply(
      vec![
        Op::CreateSection {
          id: sec,
          parent: None,
          pos: "a0".into(),
          name: "S".into(),
          color: None,
        },
        Op::CreatePage {
          id: page,
          section: sec,
          pos: "a0".into(),
          title: "Page".into(),
          level: 0,
          created_ms: None,
          modified_ms: None,
          author: None,
          background: None,
        },
      ],
      0,
    )
    .unwrap();
  let mut files = Vec::new();
  for (p, b) in store.into_storage().files() {
    files.push((format!("nb.oxnote/{p}"), b.clone()));
  }
  let mut opened = open_files(files, Vec::new(), &MemoryInstallation::new(DEVICE_ID), Vec::new()).unwrap();
  opened.editor.open_page(page).unwrap();
  opened
}

fn prepare_on(device: &wgpu::Device, queue: &wgpu::Queue, opened: &oxnote_web::notebook::Opened) -> Canvas {
  let options = oxnote_web::canvas_options(oxnote_canvas::format_header_date);
  let mut canvas = Canvas::with_options(device, queue, FORMAT, options);
  let page = opened.editor.page_snapshot().unwrap().into_page();
  let meta = opened.editor.meta();
  let resources = PageResources {
    assets: meta.assets.clone(),
    documents: meta.documents.clone(),
  };
  let mut work = canvas.start_page(page, resources, opened.assets());
  let prepared = canvas.go_on(&mut work, &mut || false).unwrap();
  canvas.set_prepared(device, queue, prepared);
  canvas
}

fn inked_pixels(rgba: &[u8]) -> usize {
  rgba
    .as_chunks::<4>()
    .0
    .iter()
    .filter(|px| px[0] < 200 || px[1] < 200 || px[2] < 200)
    .count()
}

/// Moving from a full-limit device (WebGPU) to a zero-storage-buffer device (WebGL2) and back keeps the page,
/// non-default view, drawn stroke and undo history, and draws the stroke on each device.
#[test]
fn another_device_keeps_page_view_and_undo() {
  let Some((d_gpu, q_gpu)) = llvmpipe(false) else { return };
  let Some((d_gl, q_gl)) = llvmpipe(true) else { return };

  let mut opened = sample_notebook();
  opened.editor.set_tool(Tool::Pen).unwrap();
  opened
    .edit(100, |e| {
      e.pointer_down(PointerKind::Pen, Sample::new(80.0, 120.0, 0))?;
      let pts: Vec<_> = (1..=12)
        .map(|i| Sample::new(80.0 + i as f32 * 10.0, 120.0 + (i % 2) as f32 * 15.0, i * 8))
        .collect();
      e.pointer_move(&pts)?;
      e.pointer_up()
    })
    .unwrap();
  assert!(opened.editor.can_undo());

  let mut view = View::new((480, 320), 1.5);
  view.origin = Point::new(20.0, 30.0);
  view.zoom = 1.25;

  let mut canvas_gpu = prepare_on(&d_gpu, &q_gpu, &opened);
  let img_gpu = oxnote_canvas::render_step_to_rgba(&d_gpu, &q_gpu, &mut canvas_gpu, &view);
  let ink_gpu = inked_pixels(&img_gpu);
  assert!(ink_gpu > 200, "stroke drawn on first device ({ink_gpu} px)");

  // Switch to WebGL2-like device with the exact same Opened and View.
  let mut canvas_gl = prepare_on(&d_gl, &q_gl, &opened);
  let img_gl = oxnote_canvas::render_step_to_rgba(&d_gl, &q_gl, &mut canvas_gl, &view);
  let ink_gl = inked_pixels(&img_gl);
  assert!(ink_gl > 200, "stroke drawn on WebGL2-like device ({ink_gl} px)");
  assert_eq!(canvas_gl.page_bounds(), canvas_gpu.page_bounds());

  // Undo still works after the switch and removes the stroke on the new device.
  let before_undo = opened.editor.page_snapshot().unwrap().into_page().blocks.len();
  opened.undo(200).unwrap();
  assert!(opened.editor.can_redo());
  let after_undo: Vec<BlockId> = opened
    .editor
    .page_snapshot()
    .unwrap()
    .into_page()
    .blocks
    .iter()
    .map(|b| b.id)
    .collect();
  assert!(before_undo >= after_undo.len());
  let mut canvas_undone = prepare_on(&d_gl, &q_gl, &opened);
  let img_undone = oxnote_canvas::render_step_to_rgba(&d_gl, &q_gl, &mut canvas_undone, &view);
  let ink_undone = inked_pixels(&img_undone);
  assert!(
    ink_undone + 100 < ink_gl,
    "undo removes stroke on the other device ({ink_gl} -> {ink_undone} px)"
  );

  // Redo and verify a wide opaque stroke still renders with identical ink presence.
  opened.edit(300, |e| e.redo().map(|_| ())).unwrap();
  let mut canvas_back = prepare_on(&d_gpu, &q_gpu, &opened);
  let img_back = oxnote_canvas::render_step_to_rgba(&d_gpu, &q_gpu, &mut canvas_back, &view);
  assert_eq!(
    img_back, img_gpu,
    "back on the first device it renders the exact same pixels"
  );

  // Stepped CanvasBuilder (forking fonts + 1x1 hidden warm-up draws) matches direct Canvas::with_options pixel for pixel.
  let options = oxnote_web::canvas_options(oxnote_canvas::format_header_date);
  let mut builder = CanvasBuilder::new(&d_gl, FORMAT, options, Some(&canvas_gpu));
  let (mut pipe_steps, mut warm_steps) = (0usize, 0usize);
  loop {
    match builder.step(&d_gl, &q_gl, true) {
      BuildPhase::Pipelines => pipe_steps += 1,
      BuildPhase::Warmup => warm_steps += 1,
      BuildPhase::Done => break,
    }
  }
  assert!(pipe_steps >= 15, "built pipelines in steps ({pipe_steps})");
  assert!(warm_steps >= 15, "warmed up pipelines in steps ({warm_steps})");
  let mut stepped = builder.finish(&d_gl, &q_gl);
  let page = opened.editor.page_snapshot().unwrap().into_page();
  let meta = opened.editor.meta();
  let resources = PageResources {
    assets: meta.assets.clone(),
    documents: meta.documents.clone(),
  };
  let mut work = stepped.start_page(page, resources, opened.assets());
  let prepared = stepped.go_on(&mut work, &mut || false).unwrap();
  stepped.set_prepared(&d_gl, &q_gl, prepared);
  let img_stepped = oxnote_canvas::render_step_to_rgba(&d_gl, &q_gl, &mut stepped, &view);
  assert_eq!(
    img_stepped, img_gl,
    "stepped CanvasBuilder with warmup matches direct build"
  );
}
