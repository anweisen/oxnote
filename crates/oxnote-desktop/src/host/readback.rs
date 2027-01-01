//! Offscreen render, copied back into a GPUI image. Composes with all GPUI UI; about 15 ms slower than a surface.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Bounds, Corners, Pixels, RenderImage, Window};
use oxnote_core::Rect;

use super::{Host, new_canvas, physical};
use crate::gpu::{self, Gpu};
use crate::hover::{Hover, frame_time};
use crate::pen::PenInput;
use crate::trace;
use oxnote_canvas::{Canvas, PagePreparer, PreparedPage, View, render_step_to_bgra};

/// That of GPUI's images: another order would have to be swapped in each picture, pixel by pixel.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

pub struct ReadbackHost {
  gpu: Option<(Gpu, Canvas)>,
  image: Option<Arc<RenderImage>>,
  size: (u32, u32),
  covered: bool,
  /// A paint asked for a new image while the canvas was covered.
  outdated: bool,
  /// `OXNOTE_PEN_INPUT=1`: automation pens and fingers come in like those of the Windows child window, for tests.
  pen: Option<Rc<PenInput>>,
  hover: Rc<Hover>,
  #[cfg(gui_test)]
  touchpad: bool,
}

impl Default for ReadbackHost {
  fn default() -> Self {
    let pen = std::env::var("OXNOTE_PEN_INPUT").is_ok_and(|v| v == "1");
    Self {
      gpu: None,
      image: None,
      size: (0, 0),
      covered: false,
      outdated: false,
      pen: pen.then(Rc::default),
      hover: Rc::default(),
      #[cfg(gui_test)]
      touchpad: false,
    }
  }
}

impl ReadbackHost {
  fn ensure(&mut self) -> &mut (Gpu, Canvas) {
    self.gpu.get_or_insert_with(|| {
      let gpu = Gpu::new(&gpu::instance(wgpu::Backends::PRIMARY), None).expect("GPU for the canvas");
      let canvas = new_canvas(&gpu.device, &gpu.queue, FORMAT);
      (gpu, canvas)
    })
  }
}

/// Whether `over` hides all of `under`, both x, y, width, height.
fn covers(over: [i32; 4], under: [i32; 4]) -> bool {
  (0..2).all(|i| over[i] <= under[i] && over[i] + over[i + 2] >= under[i] + under[i + 2])
}

impl Host for ReadbackHost {
  fn name(&self, lang: oxnote_i18n::Lang) -> &'static str {
    oxnote_i18n::msg::host_readback(lang)
  }

  #[cfg(gui_test)]
  fn step_touchpad(&mut self) -> bool {
    self.touchpad
  }

  #[cfg(gui_test)]
  fn set_touchpad(&mut self, more: bool) {
    self.touchpad = more;
  }

  fn preparer(&mut self, _: &mut Window) -> PagePreparer {
    self.ensure().1.preparer()
  }

  fn set_prepared(&mut self, _: &mut Window, page: PreparedPage) -> Option<Rect> {
    let (gpu, canvas) = self.ensure();
    canvas.set_prepared(&gpu.device, &gpu.queue, page);
    canvas.page_bounds()
  }

  fn paint(
    &mut self,
    window: &mut Window,
    bounds: Bounds<Pixels>,
    view: &View,
    overlays: &[Bounds<Pixels>],
    redraw: bool,
  ) -> Option<Duration> {
    let phys = physical(bounds, window.scale_factor());
    self.outdated |= redraw;
    self.covered = overlays
      .iter()
      .any(|o| covers(physical(*o, window.scale_factor()), phys));
    if self.covered {
      return None;
    }
    let size = (phys[2].max(1) as u32, phys[3].max(1) as u32);
    let mut took = None;
    let preview = self.hover.preview();
    let canvas = &mut self.ensure().1;
    let hovered = canvas.preview() != preview;
    canvas.set_preview(preview);
    if std::mem::take(&mut self.outdated) || hovered || size != self.size || self.image.is_none() {
      let t = Instant::now();
      let (gpu, canvas) = self.ensure();
      canvas.time_gpu(&gpu.device, &gpu.queue, trace::on());
      let bytes = render_step_to_bgra(&gpu.device, &gpu.queue, canvas, view);
      if trace::on() {
        let frame = trace::Frame {
          render: t.elapsed(),
          tip: preview.is_some(),
          shown: view.size_px,
          images_requested: canvas.images_requested(),
          pdf_pending: canvas.pdf_tiles_pending(),
          ..Default::default()
        };
        trace::frame(
          || gpu.describe(),
          &frame,
          view,
          canvas.frame_stats(),
          canvas.shape_stats(),
        );
      }
      let frame = image::Frame::new(image::RgbaImage::from_raw(view.size_px.0, view.size_px.1, bytes)?);
      let image = Arc::new(RenderImage::new(vec![frame]));
      if let Some(old) = self.image.replace(image) {
        let _ = window.drop_image(old);
      }
      self.size = size;
      took = Some(t.elapsed());
      // the display's rate is not known here
      self.hover.drawn(t.elapsed(), frame_time(60), Instant::now());
    }
    if let Some(image) = &self.image {
      let _ = window.paint_image(bounds, bounds, Corners::default(), image.clone(), 0, false);
    }
    took
  }

  fn with_canvas(&mut self, f: &mut dyn FnMut(&wgpu::Device, &wgpu::Queue, &mut Canvas)) {
    if let Some((gpu, canvas)) = &mut self.gpu {
      f(&gpu.device, &gpu.queue, canvas);
    }
  }

  fn pen_input(&self) -> Option<Rc<PenInput>> {
    self.pen.clone()
  }

  fn hover(&self) -> &Rc<Hover> {
    &self.hover
  }

  fn covered(&self) -> bool {
    self.covered
  }

  fn wait_gpu(&self) {
    if let Some((gpu, _)) = &self.gpu {
      gpu.wait();
    }
  }

  fn shutdown(&mut self, window: &mut Window) {
    if let Some(old) = self.image.take() {
      let _ = window.drop_image(old);
    }
    self.gpu = None;
  }
}
