//! `oxnote render`: one page to a PNG through the wgpu canvas, headless.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use oxnote_canvas::{Canvas, CanvasOptions, PX_PER_PT, View, render_to_rgba};
use oxnote_core::{NotebookIndex, PageContext, PageSummary};

use crate::source;

pub struct Options<'a> {
  pub page: &'a str,
  pub out: &'a Path,
  pub zoom: f32,
  pub margin: f32,
  pub bundled_font: bool,
}

/// Margin around the page content in points.
pub const DEFAULT_MARGIN: f32 = 18.0;

pub fn render(input: &Path, opts: &Options, cache: bool) -> Result<()> {
  if !(opts.zoom.is_finite() && opts.zoom > 0.0) {
    bail!("--zoom must be a positive number");
  }
  let mut opened = source::load(input, cache)?;
  let index = opened.index();
  let id = find_page(&index, opts.page)?.id;
  let page = opened.page(id)?.context("page not found")?;
  let assets = opened.assets();

  let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
    backends: wgpu::Backends::from_env().unwrap_or_default(),
    ..wgpu::InstanceDescriptor::new_without_display_handle()
  });
  let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
    power_preference: wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::HighPerformance),
    ..Default::default()
  }))
  .context("no GPU adapter (set WGPU_BACKEND, or install a software rasterizer such as Mesa llvmpipe)")?;
  let info = adapter.get_info();
  eprintln!("adapter: {} ({:?})", info.name, info.backend);
  let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
    label: Some("oxnote render"),
    required_limits: adapter.limits(),
    ..Default::default()
  }))
  .context("requesting a GPU device")?;

  let options = CanvasOptions {
    system_fonts: !opts.bundled_font,
    ..Default::default()
  };
  let mut canvas = Canvas::with_options(&device, &queue, wgpu::TextureFormat::Rgba8Unorm, options);
  let t0 = Instant::now();
  canvas.set_page(&device, &queue, &page, &index, assets);
  let t_set = t0.elapsed();
  let bounds = canvas
    .page_bounds()
    .unwrap_or(oxnote_core::Rect::new(0.0, 0.0, 200.0, 100.0));

  let max = device.limits().max_texture_dimension_2d as f32;
  let mut view = View::new((1, 1), 1.0);
  view.zoom = opts.zoom;
  let content = (
    bounds.size.width + 2.0 * opts.margin,
    bounds.size.height + 2.0 * opts.margin,
  );
  let k = PX_PER_PT * opts.zoom;
  let largest = content.0.max(content.1) * k;
  if largest > max {
    view.zoom *= max / largest;
    eprintln!(
      "warning: page is {:.0} px at zoom {}, scaled down to zoom {:.3} to fit {max} px",
      largest, opts.zoom, view.zoom
    );
  }
  let k = view.px_per_pt();
  view.size_px = (
    ((content.0 * k).ceil() as u32).clamp(1, max as u32),
    ((content.1 * k).ceil() as u32).clamp(1, max as u32),
  );
  view.origin = oxnote_core::Point::new(bounds.origin.x - opts.margin, bounds.origin.y - opts.margin);

  let t1 = Instant::now();
  let first = render_to_rgba(&device, &queue, &mut canvas, &view);
  let t_first = t1.elapsed();
  let tp = Instant::now();
  let mut tiles = render_pdf_tiles(&mut canvas, &index, assets);
  if canvas.take_prepare_request() {
    // a PDF could not be rendered: its pages get their preview images back, then the tiles of the other PDFs
    canvas.set_page(&device, &queue, &page, &index, assets);
    drop(render_to_rgba(&device, &queue, &mut canvas, &view));
    tiles += render_pdf_tiles(&mut canvas, &index, assets);
  }
  if tiles > 0 {
    eprintln!("rendered {tiles} PDF tiles in {:.1?}", tp.elapsed());
  }
  let t2 = Instant::now();
  let rgba = render_to_rgba(&device, &queue, &mut canvas, &view);
  let t_second = t2.elapsed();
  drop(first);

  let img = image::RgbaImage::from_raw(view.size_px.0, view.size_px.1, rgba).context("readback size")?;
  img
    .save_with_format(opts.out, image::ImageFormat::Png)
    .with_context(|| format!("writing {}", opts.out.display()))?;
  println!(
    "rendered {:?} ({}x{} px) to {} (upload {:.1?}, first frame {:.1?}, next frame {:.1?}, readback included)",
    page.display_title(),
    view.size_px.0,
    view.size_px.1,
    opts.out.display(),
    t_set,
    t_first,
    t_second
  );
  Ok(())
}

/// Does what an app does on its worker threads, here inline: renders the PDF tiles in view the last frame asked for.
fn render_pdf_tiles(canvas: &mut Canvas, index: &NotebookIndex, assets: &dyn oxnote_core::AssetSource) -> usize {
  let mut requests = canvas.take_pdf_requests();
  // what is in view, without the readable page (0) an app shows until its sharp tiles (2) are there
  let sharp: HashSet<_> = requests
    .iter()
    .filter(|r| r.urgency == 2)
    .map(|r| (r.asset, r.index))
    .collect();
  requests.retain(|r| r.urgency == 2 || (r.urgency == 0 && !sharp.contains(&(r.asset, r.index))));
  let mut files: HashMap<oxnote_core::AssetId, Option<Box<dyn oxnote_pdf::PdfFile>>> = HashMap::new();
  for r in &requests {
    let file = files.entry(r.asset).or_insert_with(|| {
      let bytes = assets.asset_bytes(&index.asset(r.asset)?.hash)?;
      oxnote_pdf::open(bytes.into_owned())
        .inspect_err(|e| eprintln!("warning: PDF asset {}: {e}", r.asset))
        .ok()
    });
    let request = oxnote_pdf::RenderRequest {
      scale: r.scale,
      region: Some(r.region),
      background: [255, 255, 255, 255],
    };
    match file.as_ref().map(|f| f.render(r.index, &request)) {
      Some(Ok(b)) => canvas.set_pdf_tile(r.key, (b.width, b.height), b.rgba),
      _ => canvas.pdf_tile_failed(r.key),
    }
  }
  requests.len()
}

/// A page by 1-based number in notebook order, or by title (exact first, then a unique case-insensitive match).
pub fn find_page<'a>(index: &'a NotebookIndex, query: &str) -> Result<&'a PageSummary> {
  let pages: Vec<&PageSummary> = index.pages().collect();
  if let Ok(n) = query.parse::<usize>() {
    return n
      .checked_sub(1)
      .and_then(|i| pages.get(i).copied())
      .ok_or_else(|| anyhow!("page {n} out of range (1..={})", pages.len()));
  }
  if let Some(p) = pages.iter().find(|p| p.title == query) {
    return Ok(p);
  }
  let q = query.to_lowercase();
  let matches: Vec<&&PageSummary> = pages.iter().filter(|p| p.title.to_lowercase().contains(&q)).collect();
  match matches.as_slice() {
    [one] => Ok(one),
    [] => bail!("no page titled {query:?}"),
    many => bail!(
      "{} pages match {query:?}: {}",
      many.len(),
      many
        .iter()
        .map(|p| format!("{:?}", p.display_title()))
        .collect::<Vec<_>>()
        .join(", ")
    ),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{Notebook, Page, PageId, Section, SectionEntry, SectionId};

  fn nb(titles: &[&str]) -> NotebookIndex {
    let mut nb = Notebook::new("t");
    nb.entries.push(SectionEntry::Section(Section {
      id: SectionId::new(),
      name: "s".into(),
      color: None,
      pages: titles
        .iter()
        .map(|t| Page {
          id: PageId::new(),
          title: t.to_string(),
          level: 0,
          created_ms: None,
          modified_ms: None,
          author: None,
          background: None,
          blocks: Vec::new(),
        })
        .collect(),
    }));
    nb.index()
  }

  #[test]
  fn pages_by_number_or_title() {
    let nb = nb(&["Intro", "Lecture 1", "Lecture 2", "lecture"]);
    assert_eq!(find_page(&nb, "2").unwrap().title, "Lecture 1");
    assert!(find_page(&nb, "0").is_err() && find_page(&nb, "5").is_err());
    assert_eq!(find_page(&nb, "lecture").unwrap().title, "lecture");
    assert_eq!(find_page(&nb, "intro").unwrap().title, "Intro");
    assert!(
      find_page(&nb, "Lect")
        .unwrap_err()
        .to_string()
        .contains("3 pages match")
    );
    assert!(find_page(&nb, "nothing").is_err());
  }
}
