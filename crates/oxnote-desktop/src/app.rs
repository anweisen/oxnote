//! The GPUI window: notebook tree on the left, canvas on the right.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
  App, Bounds, Context, Entity, FocusHandle, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
  MouseUpEvent, PathPromptOptions, PinchEvent, Pixels, ScrollEvent, Window, WindowBounds, WindowOptions, canvas, div,
  prelude::*, px, rgb, size,
};
use oxnote_core::Color;

use crate::host::{Host, default_host};
use crate::load::{Loaded, load};
use crate::stats::Samples;
use crate::tree::{self, PageRef, Row, RowKind};
use crate::view::ViewState;
use oxnote_canvas::View;

pub struct Options {
  pub path: Option<PathBuf>,
  pub readback: bool,
  /// Open the page with the most ink segments.
  pub largest: bool,
  /// Measure page switches and pan/zoom frames on the largest page, print the results and quit.
  pub bench: bool,
}

struct Doc {
  loaded: Loaded,
  rows: Vec<Row>,
}

struct Bench {
  largest: PageRef,
  other: PageRef,
  switches: u32,
  frames: u32,
  /// Opening the first page, including GPU and font setup.
  first_ms: f64,
  switch_ms: Samples,
  render_ms: Samples,
  interval_ms: Samples,
  last_frame: Option<Instant>,
}

const BENCH_SWITCHES: u32 = 10;
const BENCH_FRAMES: u32 = 300;

struct Viewer {
  focus: FocusHandle,
  doc: Option<Doc>,
  selected: Option<PageRef>,
  /// Set when the selected page still has to be uploaded to the canvas.
  page_dirty: bool,
  /// Set when the canvas has to render again.
  redraw: bool,
  view: ViewState,
  page_bounds: Option<oxnote_core::Rect>,
  host: Box<dyn Host>,
  canvas_bounds: Bounds<Pixels>,
  overlays: Vec<Bounds<Pixels>>,
  drag: Option<gpui::Point<Pixels>>,
  space: bool,
  status: String,
  page_switch: Option<Instant>,
  last_switch_ms: Option<f64>,
  bench: Option<Bench>,
}

/// Physical pixels per point at zoom 1.
fn points_scale(window: &Window) -> f32 {
  window.scale_factor() * oxnote_canvas::PX_PER_PT
}

fn ink_points(page: &oxnote_core::Page) -> usize {
  page
    .blocks
    .iter()
    .map(|b| match &b.content {
      oxnote_core::BlockContent::Ink(ink) => ink.strokes.iter().map(|s| s.points.len()).sum::<usize>(),
      _ => 0,
    })
    .sum()
}

fn largest_page(loaded: &Loaded) -> Option<PageRef> {
  tree::pages(&loaded.notebook)
    .into_iter()
    .max_by_key(|r| tree::page(&loaded.notebook, r).map_or(0, ink_points))
}

impl Viewer {
  fn open(&mut self, path: PathBuf, largest: bool, window: &mut Window) {
    let t = Instant::now();
    match load(&path) {
      Ok(loaded) => {
        let rows = tree::rows(&loaded.notebook);
        let name = loaded.notebook.name.clone();
        let pages = tree::pages(&loaded.notebook);
        self.status = format!(
          "{} pages, {} warnings, loaded in {} ms",
          pages.len(),
          loaded.warnings.len(),
          t.elapsed().as_millis()
        );
        for w in &loaded.warnings {
          eprintln!("warning: {w}");
        }
        let first = if largest {
          largest_page(&loaded)
        } else {
          pages.first().cloned()
        };
        self.doc = Some(Doc { loaded, rows });
        window.set_window_title(&format!("{name} - oxnote"));
        self.select(first);
      }
      Err(e) => {
        self.status = format!("{e:#}");
        eprintln!("{e:#}");
      }
    }
  }

  fn select(&mut self, page: Option<PageRef>) {
    self.selected = page;
    self.page_dirty = true;
    self.redraw = true;
    self.page_switch = Some(Instant::now());
  }

  fn prompt_open(&mut self, directories: bool, window: &mut Window, cx: &mut Context<Self>) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
      files: !directories,
      directories,
      multiple: false,
      prompt: None,
    });
    cx.spawn_in(window, async move |this, cx| {
      let Ok(Ok(Some(mut paths))) = paths.await else { return };
      let Some(path) = paths.pop() else { return };
      let _ = this.update_in(cx, |this, window, cx| {
        this.open(path, false, window);
        cx.notify();
      });
    })
    .detach();
  }

  fn to_canvas(&self, p: gpui::Point<Pixels>, window: &Window) -> (f32, f32) {
    let s = window.scale_factor();
    (
      (f32::from(p.x) - f32::from(self.canvas_bounds.origin.x)) * s,
      (f32::from(p.y) - f32::from(self.canvas_bounds.origin.y)) * s,
    )
  }

  fn fit_width(&mut self, window: &Window) {
    let bounds = self.page_bounds;
    let w = f32::from(self.canvas_bounds.size.width) * window.scale_factor();
    self.view = ViewState::fit_width(bounds, w, points_scale(window));
    self.redraw = true;
  }

  /// Called from the canvas element's paint: uploads a new page, then lets the host show the canvas.
  fn paint_canvas(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
    let resized = bounds.size != self.canvas_bounds.size;
    self.canvas_bounds = bounds;
    let t0 = Instant::now();
    if self.page_dirty {
      self.page_dirty = false;
      self.page_bounds = None;
      if let Some(doc) = &self.doc
        && let Some(page) = self.selected.as_ref().and_then(|r| tree::page(&doc.loaded.notebook, r))
      {
        self.page_bounds = self
          .host
          .set_page(window, page, &doc.loaded.notebook, doc.loaded.assets.as_ref());
      }
      self.fit_width(window);
    } else if resized && self.view == ViewState::default() {
      self.fit_width(window);
    }
    let scale = window.scale_factor();
    let view = View {
      size_px: (
        (f32::from(bounds.size.width) * scale).round().max(1.0) as u32,
        (f32::from(bounds.size.height) * scale).round().max(1.0) as u32,
      ),
      scale: points_scale(window),
      zoom: self.view.zoom,
      origin: self.view.origin,
      background: Color::rgb(0xff, 0xff, 0xff),
    };
    let overlays = std::mem::take(&mut self.overlays);
    let redraw = std::mem::take(&mut self.redraw);
    let rendered = self.host.paint(window, bounds, &view, &overlays, redraw);
    if let Some(start) = self.page_switch.take() {
      self.host.wait_gpu();
      let ms = start.elapsed().as_secs_f64() * 1000.0;
      self.last_switch_ms = Some(ms);
      if let Some(b) = &mut self.bench {
        if b.switches == 0 {
          b.first_ms = ms;
        } else if self.selected.as_ref() == Some(&b.largest) {
          b.switch_ms.push(ms);
        }
      }
    }
    if self.bench.is_some() {
      self.bench_step(t0, rendered, window, cx);
    }
  }

  fn bench_step(&mut self, t0: Instant, rendered: Option<Duration>, window: &mut Window, cx: &mut Context<Self>) {
    let Some(b) = &mut self.bench else { return };
    if b.switches < BENCH_SWITCHES * 2 {
      b.switches += 1;
      let next = if b.switches % 2 == 1 {
        b.other.clone()
      } else {
        b.largest.clone()
      };
      self.select(Some(next));
      window.request_animation_frame();
      return;
    }
    if rendered.is_some() {
      self.host.wait_gpu();
      let b = self.bench.as_mut().unwrap();
      b.render_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
      let now = Instant::now();
      if let Some(last) = b.last_frame.replace(now) {
        b.interval_ms.push((now - last).as_secs_f64() * 1000.0);
      }
      b.frames += 1;
    }
    let b = self.bench.as_mut().unwrap();
    if b.frames >= BENCH_FRAMES {
      println!("host: {}", self.host.name());
      if let Some(doc) = &self.doc
        && let Some(page) = tree::page(&doc.loaded.notebook, &b.largest)
      {
        println!(
          "largest page: {} blocks, {} ink points",
          page.blocks.len(),
          ink_points(page)
        );
      }
      println!("first page (incl. GPU and font setup): {:.1} ms", b.first_ms);
      b.switch_ms
        .print("page switch to largest page (set_page + first frame, GPU idle)");
      b.render_ms.print("frame: set view + render + GPU idle");
      b.interval_ms.print("frame interval while animating");
      self.shutdown(window, cx);
      return;
    }
    // a slow zoom pulse while panning sideways
    let f = b.frames as f32;
    let factor = if (b.frames / 60).is_multiple_of(2) {
      1.01
    } else {
      1.0 / 1.01
    };
    let w = f32::from(self.canvas_bounds.size.width) * window.scale_factor();
    let h = f32::from(self.canvas_bounds.size.height) * window.scale_factor();
    let ps = points_scale(window);
    self.view.zoom_at(factor, (w / 2.0, h / 2.0), ps);
    self.view.pan((f * 0.05).sin() * 4.0, -2.0, ps);
    self.redraw = true;
    window.request_animation_frame();
  }

  fn shutdown(&mut self, window: &mut Window, cx: &mut App) {
    // wgpu surface and device first, then the child window, then GPUI
    self.host.shutdown(window);
    cx.quit();
  }

  fn row(&self, i: usize, row: &Row, cx: &mut Context<Self>) -> impl IntoElement {
    let selected = matches!(&row.kind, RowKind::Page(r) if Some(r) == self.selected.as_ref());
    let base = div()
      .id(i)
      .pl(px(8.0 + 14.0 * row.depth as f32))
      .pr_2()
      .py(px(3.0))
      .whitespace_nowrap()
      .overflow_hidden()
      .text_ellipsis()
      .child(row.label.clone());
    match &row.kind {
      RowKind::Group => base.text_color(rgb(0x9aa0aa)),
      RowKind::Section => base.font_weight(gpui::FontWeight::SEMIBOLD),
      RowKind::Page(r) => {
        let r = r.clone();
        base
          .cursor_pointer()
          .when(selected, |d| d.bg(rgb(0x3d5a80)))
          .when(!selected, |d| d.hover(|s| s.bg(rgb(0x2e3440))))
          .on_click(cx.listener(move |this, _, _, cx| {
            this.select(Some(r.clone()));
            cx.notify();
          }))
      }
    }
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

/// Records the bounds of the element it fills, so the child window host leaves that area to GPUI.
fn overlay_probe(viewer: Entity<Viewer>) -> impl IntoElement {
  canvas(
    move |b, _, cx| viewer.update(cx, |v, _| v.overlays.push(b)),
    |_, _, _, _| {},
  )
  .absolute()
  .top_0()
  .left_0()
  .size_full()
}

impl Render for Viewer {
  fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
    let entity = cx.entity();
    let rows: Vec<_> = self
      .doc
      .as_ref()
      .map(|d| {
        d.rows
          .iter()
          .enumerate()
          .map(|(i, r)| self.row(i, r, cx).into_any_element())
          .collect()
      })
      .unwrap_or_default();
    let info = format!(
      "{} | {} | zoom {:.0}%{}",
      self.status,
      self.host.name(),
      self.view.zoom * 100.0,
      self
        .last_switch_ms
        .map(|ms| format!(" | page switch {ms:.1} ms"))
        .unwrap_or_default()
    );
    let paint_entity = entity.clone();
    div()
      .track_focus(&self.focus)
      .size_full()
      .flex()
      .flex_col()
      .bg(rgb(0x1e2127))
      .text_color(rgb(0xe6e6e6))
      .text_sm()
      .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
        let k = &e.keystroke;
        match (k.key.as_str(), k.modifiers.control || k.modifiers.platform) {
          ("space", false) => this.space = true,
          ("o", true) => this.prompt_open(k.modifiers.shift, window, cx),
          ("0", true) => {
            this.fit_width(window);
            cx.notify();
          }
          _ => {}
        }
      }))
      .on_key_up(cx.listener(|this, e: &KeyUpEvent, _, _| {
        if e.keystroke.key == "space" {
          this.space = false;
        }
      }))
      .child(
        div()
          .h(px(36.0))
          .flex()
          .flex_none()
          .items_center()
          .gap_2()
          .px_2()
          .border_b_1()
          .border_color(rgb(0x30343c))
          .child(
            button("open-file", "Open file")
              .on_click(cx.listener(|this, _, window, cx| this.prompt_open(false, window, cx))),
          )
          .child(
            button("open-folder", "Open folder")
              .on_click(cx.listener(|this, _, window, cx| this.prompt_open(true, window, cx))),
          )
          .child(button("fit", "Fit width").on_click(cx.listener(|this, _, window, cx| {
            this.fit_width(window);
            cx.notify();
          })))
          .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(info)),
      )
      .child(
        div()
          .flex()
          .flex_1()
          .min_h_0()
          .child(
            div()
              .id("tree")
              .w(px(280.0))
              .flex_none()
              .h_full()
              .overflow_y_scroll()
              .border_r_1()
              .border_color(rgb(0x30343c))
              .py_1()
              .children(rows)
              .when(self.doc.is_none(), |d| {
                d.child(
                  div()
                    .p_3()
                    .text_color(rgb(0x9aa0aa))
                    .child("Open a .oxnote folder, a .one or .onetoc2 file or a folder of them (Ctrl+O, Ctrl+Shift+O)"),
                )
              }),
          )
          .child(
            div()
              .id("canvas")
              .flex_1()
              .h_full()
              .relative()
              .on_scroll(cx.listener(|this, e: &ScrollEvent, window, cx| {
                let d = e.delta.pixel_delta(px(40.0));
                let s = window.scale_factor();
                if e.modifiers.control || e.modifiers.platform {
                  let at = this.to_canvas(e.position, window);
                  this
                    .view
                    .zoom_at((f32::from(d.y) / 300.0).exp(), at, points_scale(window));
                } else {
                  this
                    .view
                    .pan(f32::from(d.x) * s, f32::from(d.y) * s, points_scale(window));
                }
                this.redraw = true;
                cx.notify();
              }))
              .on_pinch(cx.listener(|this, e: &PinchEvent, window, cx| {
                let at = this.to_canvas(e.position, window);
                this.view.zoom_at(1.0 + e.delta, at, points_scale(window));
                this.redraw = true;
                cx.notify();
              }))
              .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, e: &MouseDownEvent, _, _| this.drag = Some(e.position)),
              )
              .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                  window.focus(&this.focus, cx);
                  if this.space {
                    this.drag = Some(e.position);
                  }
                }),
              )
              .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                let Some(last) = this.drag else { return };
                if e.pressed_button.is_none() {
                  this.drag = None;
                  return;
                }
                let s = window.scale_factor();
                this.view.pan(
                  f32::from(e.position.x - last.x) * s,
                  f32::from(e.position.y - last.y) * s,
                  points_scale(window),
                );
                this.drag = Some(e.position);
                this.redraw = true;
                cx.notify();
              }))
              .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.drag = None),
              )
              .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.drag = None),
              )
              .child(
                canvas(
                  |_, _, _| (),
                  move |bounds, _, window, cx| {
                    paint_entity.update(cx, |this, cx| this.paint_canvas(bounds, window, cx));
                  },
                )
                .size_full(),
              )
              .child(
                div()
                  .absolute()
                  .bottom(px(12.0))
                  .right(px(12.0))
                  .px_2()
                  .py_1()
                  .rounded_md()
                  .bg(rgb(0x2b2f36))
                  .child(overlay_probe(entity))
                  .child(format!("{:.0}%", self.view.zoom * 100.0)),
              ),
          ),
      )
  }
}

fn first_other(loaded: &Loaded, not: &PageRef) -> Option<PageRef> {
  tree::pages(&loaded.notebook).into_iter().find(|r| r != not)
}

pub fn run(opts: Options) {
  gpui_platform::application().run(move |cx: &mut App| {
    let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
    let window = cx
      .open_window(
        WindowOptions {
          window_bounds: Some(WindowBounds::Windowed(bounds)),
          ..Default::default()
        },
        |window, cx| {
          cx.new(|cx| {
            let mut v = Viewer {
              focus: cx.focus_handle(),
              doc: None,
              selected: None,
              page_dirty: false,
              redraw: true,
              view: ViewState::default(),
              host: default_host(opts.readback),
              canvas_bounds: Bounds::default(),
              overlays: Vec::new(),
              drag: None,
              space: false,
              status: "no notebook".into(),
              page_switch: None,
              last_switch_ms: None,
              bench: None,
              page_bounds: None,
            };
            if let Some(path) = opts.path.clone() {
              v.open(path, opts.largest || opts.bench, window);
            }
            if opts.bench
              && let Some(doc) = &v.doc
              && let Some(largest) = v.selected.clone()
              && let Some(other) = first_other(&doc.loaded, &largest)
            {
              v.bench = Some(Bench {
                largest,
                other,
                switches: 0,
                frames: 0,
                first_ms: 0.0,
                switch_ms: Samples::default(),
                render_ms: Samples::default(),
                interval_ms: Samples::default(),
                last_frame: None,
              });
            }
            window.focus(&v.focus, cx);
            v
          })
        },
      )
      .expect("open window");
    let _ = window.update(cx, |_, window, cx| {
      let viewer = cx.entity().downgrade();
      window.on_window_should_close(cx, move |window, cx| {
        if let Some(v) = viewer.upgrade() {
          v.update(cx, |v, cx| v.shutdown(window, cx));
        }
        true
      });
    });
    cx.activate(true);
  });
}
