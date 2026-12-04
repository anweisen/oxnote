//! Baseline without GPUI: a winit 0.31 beta window with the same wgpu canvas. Logs whether pen
//! input arrives as `PointerSource::TabletTool` with force and tilt.

use std::sync::Arc;
use std::time::Instant;

use gpui_wgpu_spike::gpu::{Gpu, SurfaceCanvas};
use gpui_wgpu_spike::stats::Stats;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ButtonSource, ElementState, PointerSource, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

struct App {
  window: Option<Arc<dyn Window>>,
  sc: Option<SurfaceCanvas>,
  stats: Stats,
  down: bool,
  tablet_events: u64,
  mouse_events: u64,
  last_tablet: Option<String>,
  with_force: u64,
  with_tilt: u64,
  render_on_input: bool,
}

impl App {
  fn input(&mut self, p: PhysicalPosition<f64>, phase: u8, pressure: f32) {
    let t = Instant::now();
    let Some(sc) = &mut self.sc else { return };
    let p = [p.x as f32, p.y as f32];
    match phase {
      0 => sc.canvas.pen_down(p),
      2 => sc.canvas.pen_up(),
      _ if self.down => sc.canvas.pen_move(p, pressure),
      _ => {}
    }
    sc.pending.push(t);
    if self.render_on_input {
      sc.render(&mut self.stats);
    }
  }
}

impl ApplicationHandler for App {
  fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
    let w = std::env::var("SPIKE_WIN_W")
      .ok()
      .and_then(|v| v.parse().ok())
      .unwrap_or(1100.0);
    let h = std::env::var("SPIKE_WIN_H")
      .ok()
      .and_then(|v| v.parse().ok())
      .unwrap_or(700.0);
    let window: Arc<dyn Window> = Arc::from(
      event_loop
        .create_window(
          WindowAttributes::default()
            .with_title("winit baseline")
            .with_surface_size(LogicalSize::new(w, h))
            .with_position(winit::dpi::LogicalPosition::new(40.0, 40.0)),
        )
        .unwrap(),
    );
    let instance = Gpu::instance();
    let surface = instance.create_surface(window.clone()).unwrap();
    let size = window.surface_size();
    self.sc = Some(SurfaceCanvas::new(instance, surface, [size.width, size.height]));
    window.request_redraw();
    self.window = Some(window);
  }

  fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, _: WindowId, event: WindowEvent) {
    match event {
      WindowEvent::CloseRequested => event_loop.exit(),
      WindowEvent::SurfaceResized(s) => {
        if let Some(sc) = &mut self.sc {
          sc.resize([s.width, s.height]);
        }
      }
      WindowEvent::PointerButton {
        state,
        position,
        button,
        ..
      } => {
        if let ButtonSource::TabletTool { data, .. } = &button {
          self.tablet_events += 1;
          self.last_tablet = Some(format!("button {data:?}"));
        } else {
          self.mouse_events += 1;
        }
        self.down = state == ElementState::Pressed;
        self.input(position, if self.down { 0 } else { 2 }, 0.5);
      }
      WindowEvent::PointerMoved { position, source, .. } => {
        let pressure = match &source {
          PointerSource::TabletTool { kind, data } => {
            self.tablet_events += 1;
            if data.force.is_some() {
              self.with_force += 1;
            }
            if data.tilt.is_some() || data.angle.is_some() {
              self.with_tilt += 1;
            }
            if self.down {
              self.last_tablet = Some(format!("{kind:?} {data:?}"));
            }
            data.force.map_or(0.5, |f| f.normalized(None) as f32)
          }
          _ => {
            self.mouse_events += 1;
            0.5
          }
        };
        self.input(position, 1, pressure);
      }
      WindowEvent::RedrawRequested => {
        if let (Some(sc), Some(w)) = (&mut self.sc, &self.window) {
          if !self.render_on_input || !sc.pending.is_empty() || self.stats.warm() {
            w.pre_present_notify();
            sc.render(&mut self.stats);
          }
          w.request_redraw();
        }
        if self.stats.done() {
          self.stats.count("tablet_events", self.tablet_events);
          self.stats.count("mouse_events", self.mouse_events);
          self.stats.count("tablet_with_force", self.with_force);
          self.stats.count("tablet_with_tilt", self.with_tilt);
          self.stats.finish();
          println!("last in-contact tablet event: {:?}", self.last_tablet);
          event_loop.exit();
        }
      }
      _ => {}
    }
  }
}

fn main() {
  let event_loop = EventLoop::new().unwrap();
  event_loop
    .run_app(App {
      window: None,
      sc: None,
      stats: Stats::new(format!(
        "baseline winit backend={:?} present={:?}",
        gpui_wgpu_spike::stats::backends(),
        gpui_wgpu_spike::stats::present_mode()
      )),
      down: false,
      tablet_events: 0,
      mouse_events: 0,
      last_tablet: None,
      with_force: 0,
      with_tilt: 0,
      render_on_input: std::env::var("SPIKE_RENDER_ON_INPUT").is_ok(),
    })
    .unwrap();
}
