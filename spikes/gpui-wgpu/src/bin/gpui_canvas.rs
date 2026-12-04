//! GPUI window with a toolbar, a popup over the canvas, and a wgpu canvas embedded by
//! approach A (`SPIKE_MODE=child`) or approach B (`SPIKE_MODE=readback`).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
  AnyView, App, Bounds, Context, Corners, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
  RenderImage, Window, WindowBounds, WindowOptions, anchored, canvas, deferred, div, point, prelude::*, px, rgb, size,
};
use gpui_wgpu_spike::child::{Child, InputMode};
use gpui_wgpu_spike::gpu::Readback;
use gpui_wgpu_spike::stats::{Stats, env_str};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::HWND;

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Mode {
  Readback,
  Child,
}

struct Inner {
  mode: Mode,
  readback: Option<Readback>,
  child: Option<Child>,
  stats: Stats,
  pending: Vec<Instant>,
  bounds: Bounds<Pixels>,
  scale: f32,
  last_image: Option<Arc<RenderImage>>,
  last_paint: Option<Instant>,
  fixed_size: Option<[u32; 2]>,
  gpui_events: u64,
  /// Bounds of GPUI elements painted over the canvas in the last frame (for the child's window region).
  overlays: Vec<Bounds<Pixels>>,
}

impl Inner {
  fn to_canvas(&self, p: gpui::Point<Pixels>) -> [f32; 2] {
    let x = (f32::from(p.x) - f32::from(self.bounds.origin.x)) * self.scale;
    let y = (f32::from(p.y) - f32::from(self.bounds.origin.y)) * self.scale;
    match (self.mode, self.fixed_size) {
      (Mode::Readback, Some(fs)) => {
        let w = f32::from(self.bounds.size.width) * self.scale;
        let h = f32::from(self.bounds.size.height) * self.scale;
        [x * fs[0] as f32 / w, y * fs[1] as f32 / h]
      }
      _ => [x, y],
    }
  }

  fn with_canvas(&mut self, f: impl FnOnce(&mut gpui_wgpu_spike::canvas::Canvas, &mut Vec<Instant>)) {
    if let Some(rb) = &mut self.readback {
      f(&mut rb.canvas, &mut self.pending);
    } else if let Some(child) = &self.child {
      let mut s = child.state.borrow_mut();
      let sc = &mut s.sc;
      f(&mut sc.canvas, &mut sc.pending);
    }
  }
}

/// Records the bounds of the element it fills, so the child HWND can leave that area to GPUI.
fn overlay_probe(inner: &Rc<RefCell<Inner>>) -> impl IntoElement {
  let inner = inner.clone();
  canvas(move |b, _, _| inner.borrow_mut().overlays.push(b), |_, _, _, _| {})
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

struct Spike {
  inner: Rc<RefCell<Inner>>,
  popup: bool,
}

struct Tip(&'static str);
impl Render for Tip {
  fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
    div()
      .p_1()
      .bg(rgb(0xffffe0))
      .border_1()
      .border_color(rgb(0x808080))
      .child(self.0)
  }
}

fn button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
  div()
    .id(id)
    .px_3()
    .py_1()
    .bg(rgb(0x3a3f4b))
    .hover(|s| s.bg(rgb(0x50586a)))
    .rounded_md()
    .cursor_pointer()
    .child(label)
}

impl Render for Spike {
  fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
    window.request_animation_frame();
    let inner = self.inner.clone();
    let paint_inner = self.inner.clone();
    let mode = inner.borrow().mode;
    let status = {
      let i = inner.borrow();
      format!(
        "mode {:?} | scale {:.2} | gpui input events {}",
        i.mode, i.scale, i.gpui_events
      )
    };
    let (i1, i2, i3) = (inner.clone(), inner.clone(), inner.clone());
    div()
      .size_full()
      .flex()
      .flex_col()
      .bg(rgb(0x202225))
      .text_color(rgb(0xffffff))
      .text_sm()
      .child(
        div()
          .h(px(40.))
          .flex()
          .items_center()
          .gap_2()
          .px_2()
          .child(button("popup", "Popup").on_click(cx.listener(|this, _, _, cx| {
            this.popup = !this.popup;
            cx.notify();
          })))
          .child(
            button("tip", "Hover me")
              .tooltip(|_, cx| AnyView::from(cx.new(|_| Tip("tooltip over the canvas: does it show?")))),
          )
          .child(status),
      )
      .child(
        div()
          .id("canvas-host")
          .flex_1()
          .relative()
          .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _, _| {
            let mut i = i1.borrow_mut();
            i.gpui_events += 1;
            let p = i.to_canvas(e.position);
            let t = Instant::now();
            i.with_canvas(|c, pending| {
              c.pen_down(p);
              pending.push(t);
            });
          })
          .on_mouse_move(move |e: &MouseMoveEvent, _, _| {
            let mut i = i2.borrow_mut();
            i.gpui_events += 1;
            let p = i.to_canvas(e.position);
            let t = Instant::now();
            let down = e.pressed_button == Some(MouseButton::Left);
            i.with_canvas(|c, pending| {
              if down {
                c.pen_move(p, 0.5);
              }
              pending.push(t);
            });
          })
          .on_mouse_up(MouseButton::Left, move |_: &MouseUpEvent, _, _| {
            i3.borrow_mut().with_canvas(|c, _| c.pen_up());
          })
          .child(
            canvas(
              |_, _, _| (),
              move |bounds, _, window, cx| paint(&paint_inner, bounds, window, cx),
            )
            .size_full(),
          )
          .child(
            div()
              .absolute()
              .bottom(px(16.))
              .right(px(16.))
              .p_2()
              .bg(rgb(0x2b6cb0))
              .rounded_md()
              .child(overlay_probe(&self.inner))
              .child(format!("GPUI element over the canvas ({mode:?})")),
          ),
      )
      .when(self.popup || std::env::var("SPIKE_POPUP").is_ok(), |d| {
        d.child(deferred(
          anchored().position(point(px(8.), px(44.))).child(
            div()
              .w(px(260.))
              .p_3()
              .bg(rgb(0xfafafa))
              .text_color(rgb(0x000000))
              .border_1()
              .border_color(rgb(0x888888))
              .shadow_lg()
              .child(overlay_probe(&self.inner))
              .child("Popup menu")
              .child("Item one")
              .child("Item two (overlaps canvas)"),
          ),
        ))
      })
  }
}

fn paint(inner: &Rc<RefCell<Inner>>, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
  let t0 = Instant::now();
  let mut i = inner.borrow_mut();
  i.bounds = bounds;
  i.scale = window.scale_factor();
  if let Some(last) = i.last_paint.replace(t0) {
    i.stats.ms("gpui_frame_interval", t0 - last);
  }
  let phys = [
    (f32::from(bounds.origin.x) * i.scale).round() as i32,
    (f32::from(bounds.origin.y) * i.scale).round() as i32,
    (f32::from(bounds.size.width) * i.scale).round() as i32,
    (f32::from(bounds.size.height) * i.scale).round() as i32,
  ];
  match i.mode {
    Mode::Readback => {
      i.overlays.clear();
      let size = i.fixed_size.unwrap_or([phys[2] as u32, phys[3] as u32]);
      let Inner { readback, stats, .. } = &mut *i;
      let bytes = readback.get_or_insert_with(Readback::new).render(size, stats);
      let t1 = Instant::now();
      let img = image::RgbaImage::from_raw(size[0], size[1], bytes).unwrap();
      let image = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(img)]));
      let _ = window.paint_image(bounds, bounds, Corners::default(), image.clone(), 0, false);
      if let Some(old) = i.last_image.replace(image) {
        let _ = window.drop_image(old);
      }
      let t2 = Instant::now();
      i.stats.ms("paint_image", t2 - t1);
      i.stats.ms("canvas_paint_total", t2 - t0);
      let pending: Vec<_> = i.pending.drain(..).collect();
      for t in pending {
        i.stats.ms("input_to_paint_end", t2 - t);
      }
    }
    Mode::Child => {
      if i.child.is_none() {
        let RawWindowHandle::Win32(h) = window.window_handle().unwrap().as_raw() else {
          panic!("not win32")
        };
        let parent = HWND(h.hwnd.get() as *mut _);
        let mode = match env_str("SPIKE_CHILD_INPUT", "own").as_str() {
          "transparent" => InputMode::Transparent,
          "forward" => InputMode::Forward,
          _ => InputMode::Own,
        };
        i.child = Some(unsafe { Child::new(parent, phys, mode) });
      }
      let child = i.child.as_mut().unwrap();
      child.place(phys);
      let overlays = std::mem::take(&mut i.overlays);
      if std::env::var("SPIKE_CUTOUT").is_ok() {
        let scale = i.scale;
        let holes: Vec<[i32; 4]> = overlays
          .iter()
          .map(|b| {
            [
              (f32::from(b.origin.x) * scale).floor() as i32 - phys[0],
              (f32::from(b.origin.y) * scale).floor() as i32 - phys[1],
              (f32::from(b.size.width) * scale).ceil() as i32 + 1,
              (f32::from(b.size.height) * scale).ceil() as i32 + 1,
            ]
          })
          .collect();
        i.child.as_mut().unwrap().cut_out(&holes);
      }
      let child = i.child.as_mut().unwrap();
      let state = child.state.clone();
      let mut s = state.borrow_mut();
      if !s.render_on_input {
        let gpui_wgpu_spike::child::ChildState { sc, stats, .. } = &mut *s;
        sc.render(stats);
      }
    }
  }
  let done = i.stats.done() || i.child.as_ref().is_some_and(|c| c.state.borrow().stats.done());
  if done {
    let segs = i.readback.as_ref().map_or(0, |r| r.canvas.segment_count()) as f64;
    let evs = i.gpui_events;
    i.stats.val("segments", segs);
    i.stats.count("gpui_input_events", evs);
    i.stats.finish();
    if let Some(c) = &i.child {
      let s = c.state.borrow();
      println!(
        "child pen events {} mouse events {} last pen {:?}",
        s.pen_events, s.mouse_events, s.last_pen
      );
      s.stats.finish();
    }
    // explicit teardown: wgpu surface and device first, then the child HWND, then GPUI
    if let Some(old) = i.last_image.take() {
      let _ = window.drop_image(old);
    }
    i.child = None;
    i.readback = None;
    eprintln!("teardown done");
    cx.quit();
  }
}

fn main() {
  let mode = match env_str("SPIKE_MODE", "child").as_str() {
    "readback" => Mode::Readback,
    _ => Mode::Child,
  };
  let fixed_size = std::env::var("SPIKE_READBACK_SIZE").ok().map(|s| {
    let (w, h) = s.split_once('x').unwrap();
    [w.parse().unwrap(), h.parse().unwrap()]
  });
  gpui_platform::application().run(move |cx: &mut App| {
    let w = std::env::var("SPIKE_WIN_W")
      .ok()
      .and_then(|v| v.parse().ok())
      .unwrap_or(1100.);
    let h = std::env::var("SPIKE_WIN_H")
      .ok()
      .and_then(|v| v.parse().ok())
      .unwrap_or(700.);
    let bounds = Bounds::new(point(px(40.), px(40.)), size(px(w), px(h)));
    cx.open_window(
      WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..Default::default()
      },
      |_, cx| {
        cx.new(|_| Spike {
          inner: Rc::new(RefCell::new(Inner {
            mode,
            readback: None,
            child: None,
            stats: Stats::new(format!("GPUI host mode={mode:?} readback_size={fixed_size:?}")),
            pending: Vec::new(),
            bounds: Bounds::default(),
            scale: 1.0,
            last_image: None,
            last_paint: None,
            fixed_size,
            gpui_events: 0,
            overlays: Vec::new(),
          })),
          popup: false,
        })
      },
    )
    .unwrap();
    cx.activate(true);
  });
}
