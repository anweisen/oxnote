//! Runs automation requests ([`crate::automation`]) on the GPUI main thread: a task polls the listener's channel.

use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use gpui::{Context, Window};
use oxnote_editor::Tool;
use oxnote_editor::route::{Button, Device, InputRouter, Press, Route};
use serde_json::{Value, json};

use super::Viewer;
use crate::automation::protocol::{Phase, Request, Response, WireKind, WireSample};
use crate::automation::server::{Requests, Server};
use crate::pen::PenEvent;
use crate::stats::Samples;
use crate::tree;

const POLL: Duration = Duration::from_millis(10);
/// `wait_idle` gives up after this and says what is still pending.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `quit` waits for its answer to reach the client before the app exits.
const QUIT_FLUSH: Duration = Duration::from_secs(1);

pub type Channel = (Server, Requests);

pub struct Automation {
  server: Server,
  rx: Requests,
  idle: Vec<(Instant, Sender<Response>)>,
  open: Option<Sender<Response>>,
  /// Routes automation pointers when the host has no pen input of its own (everywhere but the Windows child window).
  router: InputRouter,
  /// An automation gesture goes to the editor.
  inking: bool,
  frame_ms: Samples,
  input_ms: Samples,
  /// The first automation input not yet painted.
  input_at: Option<Instant>,
  inputs: u64,
}

impl Automation {
  pub fn new((server, rx): Channel) -> Self {
    Automation {
      server,
      rx,
      idle: Vec::new(),
      open: None,
      router: InputRouter::default(),
      inking: false,
      frame_ms: Samples::default(),
      input_ms: Samples::default(),
      input_at: None,
      inputs: 0,
    }
  }

  /// A paint rendered the canvas in `took`.
  pub fn frame(&mut self, took: Duration) {
    self.frame_ms.push(took.as_secs_f64() * 1000.0);
    if let Some(t) = self.input_at.take() {
      self.input_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
  }

  /// Answers a pending `open`.
  pub fn opened(&mut self, response: Response) {
    if let Some(reply) = self.open.take() {
      let _ = reply.send(response);
    }
  }
}

/// Polls the channel on the main thread while the viewer lives.
pub fn start_polling(window: &Window, cx: &mut Context<Viewer>) {
  cx.spawn_in(window, async move |this, cx| {
    loop {
      cx.background_executor().timer(POLL).await;
      let keep = this.update_in(cx, |this, window, cx| this.poll_automation(window, cx));
      if !matches!(keep, Ok(true)) {
        break;
      }
    }
  })
  .detach();
}

/// Router pointer ids for automation input, far from real `WM_POINTER` ids.
fn pointer_id(kind: WireKind) -> u32 {
  match kind {
    WireKind::Pen => 0xa000_0001,
    WireKind::Touch => 0xa000_0002,
    WireKind::Mouse => 0xa000_0003,
  }
}

fn summary(s: &Samples) -> Value {
  json!({
    "n": s.len(),
    "p50": s.percentile(50.0),
    "p95": s.percentile(95.0),
    "max": s.percentile(100.0),
  })
}

impl Viewer {
  /// Runs every queued request; false once the channel is gone (the app shut down).
  fn poll_automation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
    loop {
      let Some(a) = &mut self.automation else { return false };
      let Ok((request, reply)) = a.rx.try_recv() else { break };
      self.run_request(request, reply, window, cx);
    }
    self.answer_idle(cx);
    self.automation.is_some()
  }

  fn run_request(&mut self, request: Request, reply: Sender<Response>, window: &mut Window, cx: &mut Context<Self>) {
    let response = match request {
      Request::Open { path } => {
        if let Some(a) = &mut self.automation
          && let Some(old) = a.open.replace(reply)
        {
          let _ = old.send(Response::err("superseded by another open"));
        }
        self.largest = false;
        self.open(path, cx);
        return;
      }
      Request::Page { index } => self.auto_page(index, cx),
      Request::Tool { name } => {
        self.set_tool(name.tool(), cx);
        Response::ok()
      }
      Request::Pointer { kind, phase, samples } => self.auto_pointer(kind, phase, &samples, cx),
      Request::WaitIdle => {
        if let Some(a) = &mut self.automation {
          a.idle.push((Instant::now(), reply));
        }
        cx.notify();
        return;
      }
      Request::Screenshot { path } => self.screenshot(&path),
      Request::Stats => self.auto_stats(),
      Request::Quit => {
        let Some(a) = &self.automation else { return };
        let n = a.server.replies();
        let _ = reply.send(Response::ok());
        a.server.wait_replies(n + 1, QUIT_FLUSH);
        self.shutdown(window, cx);
        return;
      }
    };
    let _ = reply.send(response);
  }

  fn auto_page(&mut self, index: usize, cx: &mut Context<Self>) -> Response {
    let Some(doc) = &self.doc else {
      return Response::err("no notebook open");
    };
    let pages = tree::pages(&doc.notebook);
    let Some(page) = pages.get(index).cloned() else {
      return Response::err(format!("page {index} out of range ({} pages)", pages.len()));
    };
    let title = tree::page(&doc.notebook, &page).map(|p| p.title.clone());
    self.select(Some(page), cx);
    Response::ok_with(json!({"pages": pages.len(), "title": title}))
  }

  /// What is still being worked on, or `None` when idle: loading, preparing or uploading the page, a paint, PDF
  /// tiles rendering, a text box not saved yet. Strokes are saved when the pointer lifts.
  fn pending(&mut self) -> Option<&'static str> {
    if self.loading.path().is_some() {
      return Some("loading the notebook");
    }
    let page_open = self.doc.as_ref().is_some_and(|d| d.editor.page_id().is_some());
    if self.ready.is_some() || (page_open && self.prepared != self.generation) {
      return Some("preparing the page");
    }
    if self.redraw {
      return Some("painting");
    }
    if self.pdf_jobs > 0 {
      return Some("rendering PDF tiles");
    }
    if self.tick_scheduled || self.doc.as_ref().is_some_and(|d| d.editor.needs_tick()) {
      return Some("saving text");
    }
    let mut uploading = false;
    self
      .host
      .with_canvas(&mut |_, _, canvas| uploading = canvas.is_loading());
    uploading.then_some("uploading images")
  }

  fn answer_idle(&mut self, cx: &mut Context<Self>) {
    if self.automation.as_ref().is_none_or(|a| a.idle.is_empty()) {
      return;
    }
    let pending = self.pending();
    if pending.is_none() {
      self.host.wait_gpu();
    } else {
      // a paint request or prepare only happens in a paint
      cx.notify();
    }
    let status = self.status.clone();
    let Some(a) = &mut self.automation else { return };
    let waiting = std::mem::take(&mut a.idle);
    for (since, reply) in waiting {
      match pending {
        None => {
          let _ = reply.send(Response::ok_with(json!({"status": status})));
        }
        Some(what) if since.elapsed() >= IDLE_TIMEOUT => {
          let _ = reply.send(Response::err(format!(
            "not idle after {} s: {what}",
            IDLE_TIMEOUT.as_secs()
          )));
        }
        Some(_) => a.idle.push((since, reply)),
      }
    }
  }

  /// Feeds an automation pointer through the input router like a real pen, touch or mouse event (page points are
  /// mapped to canvas pixels for the router), then to the editor as [`PenEvent`]s.
  fn auto_pointer(&mut self, kind: WireKind, phase: Phase, wire: &[WireSample], cx: &mut Context<Self>) -> Response {
    let Some(view) = self.last_view else {
      return Response::err("the canvas has not been painted yet");
    };
    if wire.is_empty() && matches!(phase, Phase::Down | Phase::Move) {
      return Response::err("pointer down and move need samples");
    }
    let samples: Vec<_> = wire.iter().map(|s| s.sample(kind)).collect();
    let (at, t) = wire.last().map_or(((0.0, 0.0), 0.0), |s| {
      let p = view.to_px(oxnote_core::Point::new(s.x, s.y));
      ((p.x, p.y), s.t_ms)
    });
    let device = match kind {
      WireKind::Pen => Device::Pen,
      WireKind::Touch => Device::Touch,
      WireKind::Mouse => Device::Mouse,
    };
    let id = pointer_id(kind);
    let tool = self.tool.is_some();
    let routed = !self.space && self.tool.is_some_and(|t| t != Tool::Text);
    let route = self.with_router(|r| match phase {
      Phase::Down => r.down(
        id,
        device,
        at,
        t,
        Press {
          hand: !tool,
          button: Button::Primary,
          ctrl: false,
        },
      ),
      Phase::Move => r.moved(id, at),
      Phase::Up | Phase::Cancel => r.up(id),
    });
    let Some(a) = &mut self.automation else {
      return Response::err("automation is off");
    };
    let mut events = Vec::new();
    let name = match route {
      Route::Ignore => "ignored",
      Route::Gesture | Route::Release => "gesture",
      Route::View { dx, dy, factor, at } => {
        events.push(PenEvent::View { dx, dy, factor, at });
        "view"
      }
      Route::Pointer | Route::Pan | Route::CancelThenPointer | Route::EndThenPointer => {
        if a.inking && phase == Phase::Down {
          // the router let a new pointer take over: the gesture in progress ends first
          events.push(if route == Route::EndThenPointer {
            PenEvent::Up
          } else {
            PenEvent::Cancel
          });
          a.inking = false;
        }
        match phase {
          Phase::Down if routed => {
            a.inking = true;
            events.push(PenEvent::Down(kind.pointer_kind(), samples[0]));
            if samples.len() > 1 {
              events.push(PenEvent::Move(samples[1..].to_vec()));
            }
          }
          Phase::Move if a.inking => events.push(PenEvent::Move(samples)),
          Phase::Up if a.inking => {
            if !samples.is_empty() {
              events.push(PenEvent::Move(samples));
            }
            events.push(PenEvent::Up);
            a.inking = false;
          }
          Phase::Cancel if a.inking => {
            events.push(PenEvent::Cancel);
            a.inking = false;
          }
          _ => {}
        }
        if events.is_empty() { "not_routed" } else { "pointer" }
      }
    };
    if !events.is_empty() {
      a.inputs += 1;
      a.input_at.get_or_insert_with(Instant::now);
    }
    for e in events {
      self.pen_event(e, view.scale, cx);
    }
    Response::ok_with(json!({"route": name, "inking": self.inking}))
  }

  /// The host's router when it has pen input (pointers from the window and from automation meet there), else the
  /// automation's own.
  fn with_router<R>(&mut self, f: impl FnOnce(&mut InputRouter) -> R) -> R {
    if let Some(pen) = self.host.pen_input() {
      return f(&mut pen.router.borrow_mut());
    }
    match &mut self.automation {
      Some(a) => f(&mut a.router),
      None => f(&mut InputRouter::default()),
    }
  }

  /// The current view rendered offscreen with the canvas at the window's size and zoom, as PNG.
  fn screenshot(&mut self, path: &Path) -> Response {
    let Some(view) = self.last_view else {
      return Response::err("the canvas has not been painted yet");
    };
    let mut rgba = None;
    self.host.with_canvas(&mut |device, queue, canvas| {
      rgba = Some(oxnote_canvas::render_to_rgba(device, queue, canvas, &view))
    });
    let Some(rgba) = rgba else {
      return Response::err("no canvas yet");
    };
    let (w, h) = (view.size_px.0.max(1), view.size_px.1.max(1));
    match image::save_buffer_with_format(
      path,
      &rgba,
      w,
      h,
      image::ExtendedColorType::Rgba8,
      image::ImageFormat::Png,
    ) {
      Ok(()) => Response::ok_with(json!({"width": w, "height": h})),
      Err(e) => Response::err(format!("{}: {e}", path.display())),
    }
  }

  fn auto_stats(&self) -> Response {
    let Some(a) = &self.automation else {
      return Response::err("automation is off");
    };
    Response::ok_with(json!({
      "host": self.host.name(),
      "frame_ms": summary(&a.frame_ms),
      "input_to_present_ms": summary(&a.input_ms),
      "inputs": a.inputs,
      "page_switch_ms": self.last_switch_ms,
    }))
  }
}
