//! Runs automation requests ([`crate::automation`]) on the GPUI main thread: a task polls the listener's channel.

use std::cell::Cell;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use gpui::{
  Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, Window, point, px,
};
use oxnote_canvas::Preview;
use oxnote_editor::route::{Device, Press, Route};
use oxnote_editor::{Tip, Tool};
#[cfg(gui_test)]
use oxnote_ui::hint::By;
use serde_json::{Value, json};

#[cfg(gui_test)]
use super::Messages;
use super::{ForPause, Viewer};
#[cfg(gui_test)]
use crate::automation::protocol::WirePad;
use crate::automation::protocol::{
  Phase, Request, Response, WheelUnit, WireButton, WireKind, WireReport, WireSample, WireTool,
};
use crate::automation::server::{Requests, Server};
use crate::pen::{PenAction, PenEvent, PenPhase};
use crate::stats::Samples;
use crate::{trace, tree};
use oxnote_editor::pen::PenFlags;

#[cfg(gui_test)]
pub(super) mod layout {
  use std::cell::RefCell;

  use gpui::{App, Bounds, FocusHandle, Pixels, Window, canvas, fill, point, prelude::*, px, rgb, size};
  use serde_json::json;

  use super::{Response, Viewer, rect};

  // One viewer per process of a test. Nothing is collected before the first request.
  #[derive(Default)]
  struct Frame {
    /// Of the request, painted into the corner of the window, by which a test knows its picture.
    seq: usize,
    size: Option<[f32; 2]>,
    text_size: Option<crate::settings::TextSize>,
    /// As if other devices had overwritten something.
    lost: bool,
    /// Drawn since the request in this size: a card is placed by where its button was in the frame before.
    frames: u32,
    hits: Vec<Hit>,
    /// What takes a click, as `on_press` says.
    pressable: Vec<String>,
  }

  struct Hit {
    key: String,
    area: Bounds<Pixels>,
    /// What the scrolled parts around it let through.
    clip: Bounds<Pixels>,
    cut: bool,
    /// Inside the control, to tell whether the focus is on it.
    inside: FocusHandle,
  }

  /// The text a control shows, with the width that is taken beside it.
  #[derive(Clone, Copy)]
  pub enum Text<'a> {
    /// None, or its tooltip tells it.
    Told,
    /// Horizontal ellipsis is told by a cut-off tooltip; still checks vertical fit.
    ToldWidth(&'a str),
    Line(&'a str, f32),
    /// Only the widest word is measured: that all lines have room, `outside` and the height of the control tell.
    /// The last number is its size, as a part of that of the control.
    Wraps(&'a str, f32, f32),
  }

  const SETTLED: u32 = 2;
  /// The side of the mark in the corner of the window.
  const CORNER: f32 = 3.;

  thread_local! {
    static FRAME: RefCell<Option<Frame>> = const { RefCell::new(None) };
  }

  /// Collects anew. `as_if`: with an overridden text size and with lost edits, else as before.
  pub fn start(as_if: Option<(Option<crate::settings::TextSize>, bool)>) {
    let (seq, old) = FRAME.with_borrow(|f| {
      f.as_ref()
        .map_or((0, (None, false)), |f| (f.seq, (f.text_size, f.lost)))
    });
    let (text_size, lost) = as_if.unwrap_or(old);
    FRAME.set(Some(Frame {
      seq: seq + 1,
      text_size,
      lost,
      ..Frame::default()
    }));
  }

  pub fn text_size() -> Option<crate::settings::TextSize> {
    FRAME.with_borrow(|f| f.as_ref().and_then(|f| f.text_size))
  }

  pub fn lost() -> bool {
    FRAME.with_borrow(|f| f.as_ref().is_some_and(|f| f.lost))
  }

  pub fn active() -> bool {
    FRAME.with_borrow(Option::is_some)
  }

  pub fn begin(window: &mut Window) {
    FRAME.with_borrow_mut(|f| {
      let Some(f) = f.as_mut() else {
        return;
      };
      let size = window.viewport_size();
      let size = Some([size.width.into(), size.height.into()]);
      f.frames = if f.size == size { f.frames + 1 } else { 1 };
      f.size = size;
      f.hits.clear();
      f.pressable.clear();
      if f.frames < SETTLED {
        window.request_animation_frame();
      }
    });
  }

  /// The colour that stands for a number up to 511: no panel or text has one of them.
  fn mark(n: usize) -> gpui::Rgba {
    let level = |shift: usize| (16 + 32 * (n >> shift & 7)) as u32;
    rgb(level(6) << 16 | level(3) << 8 | level(0))
  }

  fn cuts(text: Text, inner: gpui::Size<Pixels>, window: &Window) -> bool {
    let style = window.text_style();
    let size = style.font_size.to_pixels(window.rem_size());
    let line = |text: &str, size: Pixels| {
      let run = style.to_run(text.len());
      window
        .text_system()
        .layout_line(gpui::SharedString::from(text.to_owned()), size, &[run], None)
    };
    match text {
      Text::Told => false,
      Text::ToldWidth(text) => {
        let line = line(text, size);
        line.ascent + line.descent > inner.height
      }
      Text::Line(text, beside) => {
        let line = line(text, size);
        line.width > inner.width - px(beside) || line.ascent + line.descent > inner.height
      }
      Text::Wraps(text, beside, part) => {
        let words = text.split_whitespace();
        words
          .into_iter()
          .any(|word| line(word, size * part).width > inner.width - px(beside))
      }
    }
  }

  /// Fills the control with its colour: what lies over it is seen in a picture of the window.
  pub fn button(
    d: gpui::Stateful<gpui::Div>,
    key: impl Into<String>,
    border: f32,
    text: Text,
  ) -> gpui::Stateful<gpui::Div> {
    probe(d, key.into(), border, text, true)
  }

  /// A part around controls.
  pub fn region(d: gpui::Stateful<gpui::Div>, key: impl Into<String>) -> gpui::Stateful<gpui::Div> {
    probe(d, key.into(), 0., Text::Told, false)
  }

  fn probe(
    d: gpui::Stateful<gpui::Div>,
    key: String,
    border: f32,
    text: Text,
    fills: bool,
  ) -> gpui::Stateful<gpui::Div> {
    if !active() {
      return d;
    }
    enum Own {
      Told,
      ToldWidth(String),
      Line(String, f32),
      Wraps(String, f32, f32),
    }
    let own = match text {
      Text::Told => Own::Told,
      Text::ToldWidth(text) => Own::ToldWidth(text.to_owned()),
      Text::Line(text, beside) => Own::Line(text.to_owned(), beside),
      Text::Wraps(text, beside, part) => Own::Wraps(text.to_owned(), beside, part),
    };
    let probe = canvas(
      move |b, window, cx| {
        let text = match &own {
          Own::Told => Text::Told,
          Own::ToldWidth(text) => Text::ToldWidth(text),
          Own::Line(text, beside) => Text::Line(text, *beside),
          Own::Wraps(text, beside, part) => Text::Wraps(text, *beside, *part),
        };
        let inner = size(b.size.width - px(2. * border), b.size.height - px(2. * border));
        // a control that cuts off its own text is clipped inside its border: there the clip is that of its outline
        let mask = window.content_mask().bounds;
        let own = b.dilate(px(-border));
        let side = |mask: Pixels, own: Pixels, outer: Pixels| {
          if (mask - own).abs() < px(0.5) { outer } else { mask }
        };
        let clip = Bounds::from_corners(
          point(
            side(mask.left(), own.left(), b.left()),
            side(mask.top(), own.top(), b.top()),
          ),
          point(
            side(mask.right(), own.right(), b.right()),
            side(mask.bottom(), own.bottom(), b.bottom()),
          ),
        );
        let inside = cx.focus_handle();
        window.set_focus_handle(&inside, cx);
        let hit = Hit {
          key,
          area: b,
          clip,
          cut: cuts(text, inner, window),
          inside,
        };
        FRAME.with_borrow_mut(|f| {
          let hits = &mut f.as_mut().unwrap().hits;
          hits.push(hit);
          hits.len()
        })
      },
      move |b, n, window, _| {
        if fills {
          window.paint_quad(fill(b, mark(n)));
        }
      },
    );
    d.child(probe.absolute().inset(px(-border)))
  }

  /// Notes what takes a click once it is laid out: a list also builds rows only to measure them.
  pub fn pressable(d: gpui::Stateful<gpui::Div>, key: impl std::fmt::Display) -> gpui::Stateful<gpui::Div> {
    if !active() {
      return d;
    }
    let key = key.to_string();
    let note = canvas(
      move |_, _, _| FRAME.with_borrow_mut(|f| f.as_mut().unwrap().pressable.push(key)),
      |_, (), _, _| {},
    );
    d.child(note.absolute().size_0())
  }

  /// Over all the rest, once the frame is the one to read.
  pub fn corner() -> impl IntoElement {
    canvas(
      |_, _, _| {},
      |_, (), window, _| {
        let seq = FRAME.with_borrow(|f| f.as_ref().filter(|f| f.frames >= SETTLED).map(|f| f.seq));
        if let Some(seq) = seq {
          let corner = Bounds::new(point(px(0.), px(0.)), size(px(CORNER), px(CORNER)));
          window.paint_quad(fill(corner, mark(seq % 512)));
        }
      },
    )
    .absolute()
    .size_0()
  }

  /// The control that has the focus; what has several in it is not one.
  pub fn focused(window: &Window, cx: &App) -> Option<String> {
    let focus = window.focused(cx)?;
    FRAME.with_borrow(|f| {
      let hits = f.iter().flat_map(|f| &f.hits);
      let mut on = hits.filter(|h| focus.contains(&h.inside, window));
      let first = on.next()?;
      on.all(|h| h.key == first.key).then(|| first.key.clone())
    })
  }

  pub(super) fn read(viewer: &Viewer, window: &Window) -> Response {
    let code = |n| {
      let c = mark(n);
      [c.r, c.g, c.b].map(|c| (c * 255.).round() as u8)
    };
    FRAME.with_borrow(|f| {
      let Some(frame) = f else {
        return Response::err("no layout request");
      };
      if frame.frames < SETTLED {
        return Response::ok_with(json!({"size":null}));
      }
      let hits =
        frame.hits.iter().enumerate().map(
          |(i, h)| json!({"key":h.key, "rect":rect(h.area), "clip":rect(h.clip), "cut":h.cut, "mark":code(i + 1)}),
        );
      let hits_of = |key: &str| frame.hits.iter().filter(|h| h.key == key).count();
      let presses_of = |key: &str| frame.pressable.iter().filter(|k| *k == key).count();
      let twice = frame.hits.iter().map(|h| &h.key).filter(|key| hits_of(key) > 1);
      // a copied key would hide behind the probe of the other
      let alone = frame.pressable.iter().filter(|key| hits_of(key) != 1 || presses_of(key) != 1);
      let not_once: Vec<_> = twice.chain(alone).collect();
      Response::ok_with(json!({
        "size":frame.size, "controls":hits.collect::<Vec<_>>(), "not_once":not_once,
        "overlays":viewer.shown_overlays.iter().map(|b| rect(*b)).collect::<Vec<_>>(), "canvas":rect(viewer.canvas_bounds),
        "corner":code(frame.seq % 512), "scale":window.scale_factor(),
        "scrolls":viewer.strip.scroll.max_offset().x > px(0.),
        "lang":format!("{:?}", viewer.lang), "rows":viewer.doc.as_ref().map(|d| d.tree.visible.len()),
      }))
    })
  }
}

const POLL: Duration = Duration::from_millis(10);
/// What `wait_idle` waits for when only a page for the next pause is left ([`Viewer::for_pause`]).
const FOR_PAUSE: &str = "waiting for a pause";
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
  /// Router pointer id of the active automation contact.
  inking: Cell<Option<u32>>,
  frame_ms: Samples,
  /// Most bytes of PDF tiles and images one frame uploaded.
  upload_bytes_max: u64,
  input_ms: Samples,
  /// Oldest pending input, measured from handling to host paint return. Excludes native queue and scanout.
  input_at: Option<Instant>,
  inputs: u64,
  /// To type when a prepared page arrives.
  on_arrival: Option<(f32, f32, String)>,
  /// Frames that did not show the text box that is open.
  without_box: u64,
}

impl Automation {
  pub fn new((server, rx): Channel) -> Self {
    Automation {
      server,
      rx,
      idle: Vec::new(),
      open: None,
      inking: Cell::new(None),
      frame_ms: Samples::default(),
      upload_bytes_max: 0,
      input_ms: Samples::default(),
      input_at: None,
      inputs: 0,
      on_arrival: None,
      without_box: 0,
    }
  }

  fn input(&mut self) {
    self.inputs += 1;
    self.input_at.get_or_insert_with(Instant::now);
  }

  /// A paint rendered the canvas in `took`.
  pub fn frame(&mut self, took: Duration) {
    self.frame_ms.push(took.as_secs_f64() * 1000.0);
    if let Some(t) = self.input_at.take() {
      self.input_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
  }

  pub fn uploaded(&mut self, bytes: u64) {
    self.upload_bytes_max = self.upload_bytes_max.max(bytes);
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

/// What a test points with, until it is dropped.
#[cfg(gui_test)]
fn pointing(by: Option<WireKind>) -> impl Drop {
  struct Reset;
  impl Drop for Reset {
    fn drop(&mut self) {
      crate::pen::TEST_POINTER.set(None);
    }
  }
  crate::pen::TEST_POINTER.set(by.map(|by| match by {
    WireKind::Pen => By::Pen,
    WireKind::Touch => By::Finger,
    WireKind::Mouse => By::Mouse,
  }));
  Reset
}

/// Router pointer ids for automation input, far from real `WM_POINTER` ids; each mouse button is its own pointer.
fn pointer_id(kind: WireKind, button: WireButton, finger: u8) -> u32 {
  match (kind, button) {
    (WireKind::Pen, _) => 0xa000_0001,
    (WireKind::Touch, _) => 0xa000_0100 + u32::from(finger),
    (WireKind::Mouse, WireButton::Left) => 0xa000_0003,
    (WireKind::Mouse, WireButton::Middle) => 0xa000_0004,
    (WireKind::Mouse, WireButton::Right) => 0xa000_0005,
  }
}

/// An automation pointer's device and modifiers.
#[derive(Clone, Copy)]
struct Gesture {
  kind: WireKind,
  held: PenFlags,
  report: WireReport,
  button: WireButton,
  ctrl: bool,
  finger: u8,
  px: bool,
}

fn summary(s: &Samples) -> Value {
  json!({
    "n": s.len(),
    "p50": s.percentile(50.0),
    "p95": s.percentile(95.0),
    "p99": s.percentile(99.0),
    "max": s.percentile(100.0),
  })
}

impl Viewer {
  pub(super) fn mark_input(&mut self, kind: &'static str) {
    trace::input(kind);
    if let Some(a) = &mut self.automation {
      a.input();
    }
  }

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
      #[cfg(gui_test)]
      Request::Notice {
        message,
        close: true,
        hold,
      } => {
        self.hold_close_error = hold;
        self.close_error = message.map(Into::into);
        cx.notify();
        Response::ok()
      }
      #[cfg(gui_test)]
      Request::Refreshed { error } => {
        self.refreshed(error.map(Into::into));
        cx.notify();
        Response::ok()
      }
      #[cfg(gui_test)]
      Request::Mouse {
        phase,
        x,
        y,
        button,
        again,
        shift,
        by,
      } => {
        let click_count = 1 + usize::from(again);
        let button = match button {
          WireButton::Left => MouseButton::Left,
          WireButton::Middle => MouseButton::Middle,
          WireButton::Right => MouseButton::Right,
        };
        let position = point(px(x), px(y));
        let modifiers = gpui::Modifiers {
          shift,
          ..Default::default()
        };
        let event = match phase {
          Phase::Down => PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count,
            first_mouse: false,
          }),
          Phase::Move => PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: Some(button),
            modifiers,
          }),
          Phase::Up | Phase::Cancel => PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers,
            click_count,
          }),
        };
        window.defer(cx, move |window, cx| {
          let _by = pointing(by);
          window.dispatch_event(event, cx);
          let _ = reply.send(Response::ok());
        });
        return;
      }
      #[cfg(gui_test)]
      Request::SyncPreview { state, reduced_motion } => {
        if let Some(rm) = reduced_motion {
          self.glyphs.reduced_motion_override = Some(rm);
        }
        let prev = self.shown_sync_state();
        let next = match state.as_deref() {
          Some(name) => match super::glyph::parse_sync_state(name) {
            Some(s) => Some(s),
            None => {
              return {
                let _ = reply.send(Response::err(format!("unknown sync state: {name}")));
              };
            }
          },
          None => None,
        };
        self.glyphs.sync_preview = next;
        let target = self.shown_sync_state();
        if prev != target {
          self
            .glyphs
            .start_sync(prev, target, self.palette(), self.inking, Instant::now());
        }
        cx.notify();
        Response::ok()
      }
      #[cfg(gui_test)]
      Request::Activation { active } => {
        self.activation_changed(active, window, cx);
        self.read_settings(active, window, cx);
        Response::ok()
      }
      #[cfg(gui_test)]
      Request::Trackpad {
        pad: WirePad::Host,
        phase,
        d,
        ..
      } => {
        self.host.set_touchpad(matches!(phase, Phase::Down | Phase::Move));
        if let Some(pen) = self.host.pen_input().filter(|_| d != 0.0) {
          pen.push(PenEvent::Touchpad {
            gesture: crate::pen::PadGesture::Pan(0.0, d),
            at: (100.0, 100.0),
            ctrl: false,
            shift: false,
          });
        }
        cx.notify();
        Response::ok()
      }
      #[cfg(gui_test)]
      Request::Trackpad {
        pad,
        phase,
        x,
        y,
        d,
        lines,
        ctrl,
      } => {
        let position = point(px(x), px(y));
        let phase = match phase {
          Phase::Down => gpui::TouchPhase::Started,
          Phase::Move => gpui::TouchPhase::Moved,
          Phase::Up => gpui::TouchPhase::Ended,
          Phase::Cancel => gpui::TouchPhase::Cancelled,
        };
        let event = match pad {
          WirePad::Pinch => PlatformInput::Pinch(gpui::PinchEvent {
            position,
            delta: d / 1000.0,
            modifiers: Default::default(),
            phase,
          }),
          _ => PlatformInput::Scroll(gpui::ScrollEvent {
            position,
            delta: match lines {
              true => ScrollDelta::Lines(point(0.0, d)),
              false => ScrollDelta::Pixels(point(px(0.0), px(d))),
            },
            touch_phase: if lines { gpui::TouchPhase::Moved } else { phase },
            modifiers: gpui::Modifiers {
              control: ctrl,
              ..Default::default()
            },
            ..Default::default()
          }),
        };
        window.defer(cx, move |window, cx| {
          window.dispatch_event(event, cx);
          let _ = reply.send(Response::ok());
        });
        return;
      }
      #[cfg(gui_test)]
      Request::Insert { paths } => {
        self.insert_files(paths, self.place(), cx);
        Response::ok()
      }
      #[cfg(gui_test)]
      Request::ReplacePdf { path } => match self.split_selection().0.first().copied() {
        Some((document, _)) => {
          self.replace_pdf_by(document, path, self.watch, cx);
          Response::ok()
        }
        None => Response::err("no PDF page is selected"),
      },
      #[cfg(gui_test)]
      Request::KeyUp { keys, t_ms } => match gpui::Keystroke::parse(keys.leak()) {
        Ok(keystroke) => {
          self.key_time = t_ms;
          window.defer(cx, move |window, cx| {
            window.dispatch_event(PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }), cx);
            let _ = reply.send(Response::ok());
          });
          return;
        }
        Err(e) => Response::err(e.to_string()),
      },
      #[cfg(gui_test)]
      Request::Notice { message, .. } => {
        if let Some(message) = message {
          self.feedback(message.into());
        } else {
          self.notices = Messages::new(self.lang);
        }
        cx.notify();
        Response::ok()
      }
      Request::Tool { name } => {
        self.choose_tool(name.tool(), cx);
        Response::ok()
      }
      Request::Pointer {
        kind,
        phase,
        samples,
        eraser,
        barrel,
        report,
        button,
        ctrl,
        finger,
        px: in_px,
      } => {
        let gesture = Gesture {
          kind,
          held: PenFlags::new(barrel, eraser),
          report,
          button,
          ctrl,
          finger,
          px: in_px,
        };
        self.auto_pointer(gesture, phase, &samples, cx)
      }
      Request::Wheel {
        x,
        y,
        dx,
        dy,
        unit,
        ctrl,
        shift,
      } => {
        let delta = match unit {
          WheelUnit::Lines => ScrollDelta::Lines(point(dx, dy)),
          WheelUnit::Pixels => ScrollDelta::Pixels(point(px(dx), px(dy))),
        };
        let modifiers = gpui::Modifiers {
          control: ctrl,
          shift,
          ..Default::default()
        };
        self.wheel(delta, None, (x, y), modifiers, window, cx);
        Response::ok()
      }
      Request::Key {
        keys,
        held,
        #[cfg(gui_test)]
        t_ms,
        #[cfg(gui_test)]
        types,
      } => match gpui::Keystroke::parse(keys.leak()) {
        Ok(keystroke) => {
          #[cfg(gui_test)]
          {
            self.key_time = t_ms;
          }
          // it reaches the viewer again, which is borrowed now; answered before, the next request could overtake it
          #[cfg(not(gui_test))]
          let types = false;
          window.defer(cx, move |window, cx| {
            if held || types {
              let event = gpui::KeyDownEvent {
                keystroke,
                is_held: held,
                prefer_character_input: types,
              };
              window.dispatch_event(PlatformInput::KeyDown(event), cx);
            } else {
              window.dispatch_keystroke(keystroke, cx);
            }
            let _ = reply.send(Response::ok());
          });
          return;
        }
        Err(e) => Response::err(e.to_string()),
      },
      Request::Type { .. } if self.refuse_paused(cx) => Response::err(self.status()),
      Request::Type { x, y, text, on_arrival } => {
        match &mut self.automation {
          Some(a) if on_arrival => {
            a.on_arrival = Some((x, y, text));
            self.prepare_again();
            cx.notify();
          }
          _ => self.auto_type(x, y, &text, cx),
        }
        Response::ok()
      }
      Request::Modifiers { shift, control } => {
        window.defer(cx, move |window, cx| {
          let event = gpui::ModifiersChangedEvent {
            modifiers: gpui::Modifiers {
              shift,
              control,
              ..Default::default()
            },
            ..Default::default()
          };
          window.dispatch_event(PlatformInput::ModifiersChanged(event), cx);
          let _ = reply.send(Response::ok());
        });
        return;
      }
      Request::Hover {
        x,
        y,
        #[cfg(gui_test)]
        by,
      } => {
        let position = point(px(x), px(y));
        window.defer(cx, move |window, cx| {
          #[cfg(gui_test)]
          let _by = pointing(by);
          let event = MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Default::default(),
          };
          window.dispatch_event(PlatformInput::MouseMove(event), cx);
          let _ = reply.send(Response::ok());
        });
        return;
      }
      Request::ScrollWindow { x, y, dy } => {
        window.defer(cx, move |window, cx| {
          window.dispatch_event(
            PlatformInput::Scroll(gpui::ScrollEvent {
              position: point(px(x), px(y)),
              delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
              ..Default::default()
            }),
            cx,
          );
          let _ = reply.send(Response::ok());
        });
        return;
      }
      Request::Click { x, y } => {
        let at = point(px(x), px(y));
        window.defer(cx, move |window, cx| {
          let modifiers = gpui::Modifiers::default();
          let events = [
            PlatformInput::MouseMove(MouseMoveEvent {
              position: at,
              pressed_button: None,
              modifiers,
            }),
            PlatformInput::MouseDown(MouseDownEvent {
              button: MouseButton::Left,
              position: at,
              modifiers,
              click_count: 1,
              first_mouse: false,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
              button: MouseButton::Left,
              position: at,
              modifiers,
              click_count: 1,
            }),
          ];
          for event in events {
            window.dispatch_event(event, cx);
          }
          let _ = reply.send(Response::ok());
        });
        return;
      }
      #[cfg(gui_test)]
      Request::LayoutAgain => {
        layout::start(None);
        window.refresh();
        Response::ok()
      }
      #[cfg(gui_test)]
      Request::Layout {
        state,
        double,
        text_size,
        lost,
      } => {
        let size = text_size
          .and_then(crate::settings::TextSize::from_percent)
          .or_else(|| double.then_some(crate::settings::TextSize::Double));
        layout::start(Some((size, lost)));
        self.close_card(cx);
        self.dismiss_settings();
        self.tree_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.strip.scroll.set_offset(gpui::Point::default());
        self.more = state == "more";
        let list = state == "list";
        self.list = oxnote_ui::layout::List {
          open: list,
          drawer: list,
          width: None,
        };
        self.sync_open = state == "sync";
        self.glyphs.reduced_motion_override = Some(true);
        self.glyphs.sync_preview = matches!(state.as_str(), "menu" | "sync").then_some(if lost {
          oxnote_store::SyncState::LostEdits
        } else {
          oxnote_store::SyncState::Paused
        });
        match state.as_str() {
          "plain" | "list" | "more" => {}
          "settings" => self.open_settings(false, window, cx),
          "menu" => self.open_sync_card(cx),
          "sync" => self.update_sync(),
          _ => {
            let _ = reply.send(Response::err("unknown layout state"));
            return;
          }
        }
        window.refresh();
        cx.notify();
        Response::ok()
      }
      #[cfg(gui_test)]
      Request::ReadLayout => layout::read(self, window),
      #[cfg(gui_test)]
      Request::TabTo { key } => {
        let mut seen = Vec::new();
        loop {
          if key == "page" {
            window.focus(&self.focus, cx);
            break Response::ok();
          }
          window.focus_next(cx);
          if layout::focused(window, cx).as_ref() == Some(&key) {
            cx.notify();
            break Response::ok();
          }
          let stop = window.focused(cx);
          if seen.contains(&stop) {
            break Response::err(format!("Tab does not come to {key}"));
          }
          seen.push(stop);
        }
      }
      #[cfg(gui_test)]
      Request::Several { mut requests } => {
        let last = requests.pop();
        for request in requests {
          let (tx, rx) = std::sync::mpsc::channel();
          self.run_request(request, tx, window, cx);
          if let Ok(Response::Err(message)) = rx.try_recv() {
            let _ = reply.send(Response::Err(message));
            return;
          }
        }
        if let Some(last) = last {
          self.run_request(last, reply, window, cx);
        }
        return;
      }
      #[cfg(gui_test)]
      Request::CatchAsks => {
        self.asked = Some(Vec::new());
        Response::ok()
      }
      Request::Resize {
        width,
        height,
        #[cfg(gui_test)]
        only,
      } => {
        window.resize(gpui::size(px(width), px(height)));
        #[cfg(gui_test)]
        if only {
          let _ = reply.send(Response::ok());
          return;
        }
        self.redraw = true;
        cx.notify();
        Response::ok()
      }
      Request::State => self.auto_state(window, cx),
      Request::WaitIdle => {
        if let Some(a) = &mut self.automation {
          a.idle.push((Instant::now(), reply));
        }
        cx.notify();
        return;
      }
      Request::Screenshot { path } => self.screenshot(&path),
      Request::Stats { reset } => self.auto_stats(reset, cx),
      Request::Quit => {
        if let Err(message) = self.close_doc(super::Closing::Window, cx) {
          let _ = reply.send(Response::err(message));
          return;
        }
        let Some(a) = &self.automation else { return };
        let n = a.server.replies();
        #[cfg(gui_test)]
        {
          self.asked = None;
        }
        let _ = reply.send(Response::ok());
        a.server.wait_replies(n + 1, QUIT_FLUSH);
        self.shutdown(window, cx);
        return;
      }
    };
    let _ = reply.send(response);
  }

  fn auto_type(&mut self, x: f32, y: f32, text: &str, cx: &mut Context<Self>) {
    self.edit(cx, |e| e.text_click(oxnote_core::Point::new(x, y)));
    self.write(cx, |e| e.text_insert(text));
  }

  /// A prepared page is ready and not shown yet.
  pub(super) fn page_arrived(&mut self, cx: &mut Context<Self>) {
    if let Some((x, y, text)) = self.automation.as_mut().and_then(|a| a.on_arrival.take()) {
      self.auto_type(x, y, &text, cx);
      self.prepare_again();
    }
  }

  /// The canvas was drawn in `took`.
  pub(super) fn frame_drawn(&mut self, took: Duration) {
    let Some(a) = &mut self.automation else { return };
    a.frame(took);
    if let Some(c) = self.doc.as_ref().and_then(|d| d.editor.text_caret()) {
      self.host.with_canvas(&mut |_, _, canvas| {
        a.without_box += u64::from(canvas.caret_rect(c.block, c.caret.item, c.caret.offset).is_none())
      });
    }
  }

  fn auto_page(&mut self, index: usize, cx: &mut Context<Self>) -> Response {
    let Some(doc) = &self.doc else {
      return Response::err("no notebook open");
    };
    let pages = tree::pages(&doc.index);
    let Some(page) = pages.get(index).copied() else {
      return Response::err(format!("page {index} out of range ({} pages)", pages.len()));
    };
    let title = tree::page(&doc.index, page).map(|p| p.title.clone());
    self.select(Some(page), cx);
    Response::ok_with(json!({"pages": pages.len(), "title": title}))
  }

  /// What is still being worked on, or `None` when idle: loading, preparing or uploading the page, a paint, PDF
  /// tiles rendering, images decoding, a text box not saved yet. Strokes are saved when the pointer lifts.
  fn pending(&mut self) -> Option<&'static str> {
    if self.loading.path().is_some() {
      return Some("loading the notebook");
    }
    if self.doc.as_ref().is_some_and(|doc| doc.saving.is_some()) {
      return Some("saving the snapshot");
    }
    if self.draining.iter().any(|task| !task.is_ready()) {
      return Some("saving the notebook open before");
    }
    let page_open = self.doc.as_ref().is_some_and(|d| d.editor.page_id().is_some());
    if self.for_pause == ForPause::No && (self.ready.is_some() || page_open && self.prepared != self.generation) {
      return Some("preparing the page");
    }
    if !self.commands.is_empty() {
      return Some("running queued commands");
    }
    if self.redraw {
      return Some("painting");
    }
    if self.nav.animating() {
      return Some("animating the view");
    }
    if self.pdf_jobs > 0 || !self.pdf_tiles.is_idle() {
      return Some("rendering PDF tiles");
    }
    if self.image_jobs > 0 || self.image_queue.waiting() > 0 {
      return Some("decoding images");
    }
    if self.prefetch_jobs > 0 {
      return Some("reading neighbour pages");
    }
    if self.tick_scheduled || self.doc.as_ref().is_some_and(|d| d.editor.needs_tick()) {
      return Some("saving text");
    }
    let mut uploading = false;
    self
      .host
      .with_canvas(&mut |_, _, canvas| uploading = canvas.is_loading());
    if uploading && !self.host.covered() {
      return Some("uploading images");
    }
    (self.for_pause != ForPause::No || page_open && self.places_waiting()).then_some(FOR_PAUSE)
  }

  fn answer_idle(&mut self, cx: &mut Context<Self>) {
    if self.automation.as_ref().is_none_or(|a| a.idle.is_empty()) {
      return;
    }
    let pending = self.pending();
    match pending {
      None => self.host.wait_gpu(),
      // frames would put it off
      Some(FOR_PAUSE) => {}
      // a paint request or prepare only happens in a paint
      Some(_) => cx.notify(),
    }
    let status = self.status();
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

  /// The view as it is now (the last paint's size and scale, the current pan and zoom), once painted.
  fn current_view(&self) -> Option<oxnote_canvas::View> {
    self.last_view.map(|_| self.view)
  }

  /// Feeds an automation pointer through the input router like a real pen, touch or mouse event (page points are
  /// mapped to canvas pixels for the router, or canvas pixels to page points with `px`), then to the editor as
  /// [`PenEvent`]s.
  fn auto_pointer(&mut self, g: Gesture, phase: Phase, wire: &[WireSample], cx: &mut Context<Self>) -> Response {
    let Some(view) = self.current_view() else {
      return Response::err("the canvas has not been painted yet");
    };
    if wire.is_empty() && matches!(phase, Phase::Down | Phase::Move) {
      return Response::err("pointer down and move need samples");
    }
    if phase == Phase::Down {
      // a stroke during a fling or zoom draws where it touched
      self.nav.stop();
    }
    let kind = g.kind;
    let to_page = |s: &WireSample| -> WireSample {
      if !g.px {
        return *s;
      }
      let p = view.to_page(oxnote_core::Point::new(s.x, s.y));
      WireSample { x: p.x, y: p.y, ..*s }
    };
    let samples: Vec<_> = wire.iter().map(|s| to_page(s).sample(kind)).collect();
    let (at, t) = wire.last().map_or(((0.0, 0.0), 0.0), |s| {
      let p = if g.px {
        oxnote_core::Point::new(s.x, s.y)
      } else {
        view.to_px(oxnote_core::Point::new(s.x, s.y))
      };
      ((p.x, p.y), s.t_ms)
    });
    let device = match kind {
      WireKind::Pen => Device::Pen,
      WireKind::Touch => Device::Touch,
      WireKind::Mouse => Device::Mouse,
    };
    let id = pointer_id(kind, g.button, g.finger);
    if kind == WireKind::Pen {
      let pen = self.pen_state();
      match g.report {
        WireReport::Same => {}
        WireReport::Draws => pen.buttons(|b| b.reports(Some(false))),
        WireReport::Erases => pen.buttons(|b| b.reports(Some(true))),
        WireReport::Away => pen.buttons(|b| b.reports(None)),
      }
      let Some(a) = &mut self.automation else {
        return Response::err("automation is off");
      };
      let pen_phase = match phase {
        Phase::Down => PenPhase::Down,
        Phase::Move if a.inking.get() == Some(id) || pen.is_promoted(id) => PenPhase::Move,
        Phase::Move => PenPhase::Hover,
        Phase::Up => PenPhase::Up,
        Phase::Cancel => PenPhase::Cancel,
      };
      let action = pen.route_pen(id, pen_phase, g.held, at, t as u32, &a.inking);
      let name = match action {
        PenAction::Pointer { kind, step } => {
          pen.push_pen(kind, step, samples, (!wire.is_empty()).then_some(t as u32));
          a.input();
          "pointer"
        }
        PenAction::Cancelled => {
          a.input();
          "pointer"
        }
        PenAction::Promote => "not_routed",
        PenAction::Hover(_) | PenAction::Handled => "ignored",
      };
      self.drain_pen_from(&pen, cx);
      return Response::ok_with(json!({"route": name, "inking": self.inking}));
    }
    let hand = self.tool.is_none();
    let routed = !self.space
      && match kind {
        WireKind::Pen => unreachable!(),
        WireKind::Touch => self.tool.is_some(),
        WireKind::Mouse => self.tool.is_some_and(|t| t != Tool::Text),
      };
    let press = Press {
      hand,
      button: g.button.button(),
      ctrl: g.ctrl,
      contact_mm: None,
    };
    if kind == WireKind::Mouse && phase == Phase::Down {
      self.keep_touch_strokes();
    }
    let tap = self.with_router(|r| r.tap(id));
    let route = self.with_router(|r| match phase {
      Phase::Down => r.down(id, device, at, t, press),
      Phase::Move => r.moved(id, at),
      Phase::Up | Phase::Cancel => r.up(id),
    });
    let palm = self.with_router(|r| r.take_palm());
    let Some(a) = &mut self.automation else {
      return Response::err("automation is off");
    };
    let takeover = route == Route::CancelThenPointer;
    let mut events = crate::pen::palm_events(palm, a.inking.get().is_some(), takeover);
    let pointer = kind.pointer_kind();
    if phase == Phase::Up
      && let Some((_, at)) = tap
    {
      events.push(PenEvent::Tap(pointer, at));
    }
    let told = events.len();
    if events.contains(&PenEvent::PalmCancel) {
      a.inking.set(None);
    }
    let mut mouse_view = None;
    let name = match route {
      Route::Ignore => "ignored",
      Route::Gesture => {
        if phase == Phase::Down {
          events.push(PenEvent::Contact);
        }
        "gesture"
      }
      Route::Release => {
        // a cancelled gesture never flings
        if phase == Phase::Up {
          events.push(PenEvent::Release { t_ms: t });
        }
        "gesture"
      }
      Route::Pan => {
        if phase == Phase::Down {
          events.push(PenEvent::Contact);
        }
        "pan"
      }
      Route::View { dx, dy, factor, at } => {
        if kind == WireKind::Touch {
          events.push(PenEvent::View {
            dx,
            dy,
            factor,
            at,
            t_ms: t,
          });
        } else {
          mouse_view = Some((dx, dy, factor, at));
        }
        "view"
      }
      Route::Pointer | Route::CancelThenPointer | Route::EndThenPointer => {
        if a.inking.get().is_some() && phase == Phase::Down {
          // the router let a new pointer take over: the gesture in progress ends first
          events.push(if route == Route::EndThenPointer {
            PenEvent::Up
          } else {
            PenEvent::PalmCancel
          });
          a.inking.set(None);
        }
        let active = a.inking.get() == Some(id);
        match phase {
          Phase::Down if routed => {
            a.inking.set(Some(id));
            events.push(PenEvent::Down(pointer, samples[0]));
            if samples.len() > 1 {
              events.push(PenEvent::Move(samples[1..].to_vec()));
            }
          }
          Phase::Move if active => events.push(PenEvent::Move(samples)),
          Phase::Up if active => {
            if !samples.is_empty() {
              events.push(PenEvent::Move(samples));
            }
            events.push(match wire.is_empty() {
              true => PenEvent::Up,
              false => PenEvent::UpAt(t as u32),
            });
            a.inking.set(None);
          }
          Phase::Cancel if active => {
            events.push(PenEvent::Cancel);
            a.inking.set(None);
          }
          _ => {}
        }
        if events.len() == told {
          "not_routed"
        } else {
          a.input();
          "pointer"
        }
      }
    };
    if let Some((dx, dy, factor, at)) = mouse_view {
      self.view_input(dx, dy, factor, at, None);
      cx.notify();
    }
    match self.host.pen_input().filter(|_| kind != WireKind::Mouse) {
      // as the window procedure hands them over
      Some(pen) => {
        for e in events {
          pen.push(e);
        }
        self.drain_pen(cx);
      }
      None => {
        for e in events {
          self.pen_event(e, cx);
        }
      }
    }
    Response::ok_with(json!({"route": name, "inking": self.inking}))
  }

  /// Pan, zoom, tools and pen mode as the viewer has them now.
  fn auto_state(&mut self, window: &Window, _cx: &Context<Self>) -> Response {
    let Some(view) = self.current_view() else {
      return Response::err("the canvas has not been painted yet");
    };
    let k = view.px_per_pt();
    let pen_mode = self.with_router(|r| r.pen_mode());
    let pen_row: serde_json::Map<_, _> = {
      let row = self.pen_row.borrow();
      row.iter().map(|(name, b)| (name.clone(), rect(*b))).collect()
    };
    let settings_items: serde_json::Map<_, _> = if self.settings_open {
      let languages = self.language_items.as_ref().expect("automation").borrow();
      let items = self.settings_items.borrow();
      items
        .iter()
        .map(|(name, b)| (name.clone(), rect(*b)))
        .chain(
          std::iter::once("system")
            .chain(oxnote_i18n::LANGUAGES.iter().map(|(_, tag, _)| *tag))
            .zip(languages.iter())
            .map(|(tag, b)| (tag.to_owned(), rect(*b))),
        )
        .chain(
          [
            "dark",
            "light",
            "top",
            "left",
            "right",
            "text-size-100",
            "text-size-125",
            "text-size-150",
            "text-size-200",
          ]
          .into_iter()
          .zip(&self.choices)
          .filter_map(|(name, b)| b.borrow().map(|bounds| (name.to_string(), rect(bounds)))),
        )
        .collect()
    } else {
      serde_json::Map::new()
    };
    let settings_button = self.settings_button.borrow().map(rect);
    let settings_panel = self
      .settings_open
      .then(|| *self.settings_panel.borrow())
      .flatten()
      .map(rect);
    let focus = self.focused_control_name(window);
    let content = self
      .page_bounds
      .map(|r| json!([r.origin.x, r.origin.y, r.size.width, r.size.height]));
    let snapped = self.doc.as_ref().is_some_and(|d| d.editor.snapped());
    let pen_wet = self.host.pen_input().and_then(|p| p.wet()).map(|w| w.points.len());
    let mut preview = None;
    self
      .host
      .with_canvas(&mut |_, _, canvas| preview = canvas.preview().map(preview_json));
    let text_caret = self.doc.as_ref().and_then(|d| {
      let tc = d.editor.text_caret()?;
      Some(json!({
        "block": tc.block.0.to_string(),
        "caret": [tc.caret.item, tc.caret.offset],
        "anchor": tc.anchor.map(|a| [a.item, a.offset]),
        "selected": d.editor.text_copy(),
      }))
    });
    #[allow(unused_mut, reason = "only tests add to it")]
    let mut state = json!({
      "selection_count":self.doc.as_ref().map(|d|d.editor.selection().len()),
      "notice": self.notices.newest().map(|m| m.text.as_ref()),
      "failure": self.failures.newest().map(|m| m.text.as_ref()),
      "close_error": self.close_error.as_ref().map(|t|t.get(self.lang).to_string()),
      "more": self.more,
      "strip": f32::from(self.strip.scroll.offset().x).round(),
      "preview": preview,
      "text_caret": text_caret,
      "zoom": self.view.zoom,
      "shown_zoom": self.shown_zoom,
      "origin": [self.view.origin.x, self.view.origin.y],
      "tool": WireTool::of(self.tool),
      "shown_tool": WireTool::of(self.shown_tool()),
      "pen_mode": pen_mode,
      "animating": self.nav.animating(),
      "snapped": snapped,
      "pen_wet": pen_wet,
      "content": content,
      "awaits_page": self.awaits_page(),
      "hits_waiting": self.hits_waiting(),
      "hits_steps": self.hits_steps,
      "for_pause": self.for_pause != ForPause::No || self.places_waiting(),
      "viewport_pt": [view.size_px.0 as f32 / k, view.size_px.1 as f32 / k],
      "size_px": [view.size_px.0, view.size_px.1],
      "canvas": rect(self.canvas_bounds),
      "settings": self.settings,
      "appearance": self.settings_file.appearance,
      "tree_rows": self.doc.as_ref().map(|d| d.tree.visible.len()),
      "tree_cursor": self.doc.as_ref().and_then(|d| Some(d.tree.rows.get(*d.tree.visible.get(d.tree.cursor)?)?.display(self.lang))),
      "page": self.doc.as_ref().map(|d| &d.page_title),
      "sync_button": self.sync_button.borrow().map(rect),
      "nav_button": self.nav_button.borrow().map(rect),
      "settings_open": self.settings_open,
      "settings_button": settings_button,
      "settings_panel": settings_panel,
      "settings_items": settings_items,
      "focus": focus,
      "pen_row": pen_row,
    });
    #[cfg(gui_test)]
    {
      let at = window.mouse_position();
      let told = self.caption_told.iter();
      state["said_loading"] = json!(self.said_loading);
      state["tooltip"] = self.tooltip_state();
      state["controls"] = self.control_bounds();
      state["sync_state"] = json!(self.shown_sync_state().as_str());
      state["sync_animating"] = json!(self.glyphs.is_animating());
      state["card"] = json!(self.card.kind.as_str());
      state["card_items"] = serde_json::Value::Object(
        self
          .card
          .items
          .borrow()
          .iter()
          .map(|(k, b)| (k.clone(), json!(rect(*b))))
          .collect(),
      );
      state["touch_button"] = json!(self.touch_button.borrow().map(rect));
      state["looks"] = json!({"put_off": self.looks.0, "waited_ms": self.looks.1.as_millis() as u64});
      state["notices"] = json!(self.notices.texts());
      state["failures"] = json!(self.failures.texts());
      let shown = [self.around.failure.is_some(), self.around.notice.is_some()];
      let banners = self.banners.iter().zip(shown);
      state["focus_key"] = json!(layout::focused(window, _cx));
      state["list"] = json!(self.around.plan.list.shown());
      state["places"] = json!([self.around.plan.list, self.around.plan.panel].map(|p| format!("{p:?}")));
      state["overlays"] = self.shown_overlays.iter().map(|b| rect(*b)).collect();
      state["messages"] = json!(
        self
          .messages_bounds
          .borrow()
          .filter(|_| self.around.messages())
          .map(rect)
      );
      state["touched"] = json!(self.touched());
      state["touch_targets"] = json!(self.targets.touch());
      state["touch_targets_pending"] = json!(self.targets.pending());
      state["sync_open"] = json!(self.sync_open);
      state["asked"] = json!(self.asked);
      state["in_settings"] = json!(self.settings_focus.contains_focused(window, _cx));
      let strokes = |d: &super::Doc| Some(d.editor.tree_facts(d.editor.page_id()?.0).ok()?.strokes);
      state["strokes"] = json!(self.doc.as_ref().and_then(strokes));
      state["edits"] = json!(self.doc.as_ref().and_then(|d| Some(d.editor.store()?.op_count())));
      state["undone"] = json!(self.doc.as_ref().map(|d| [d.editor.can_undo(), d.editor.can_redo()]));
      state["folded"] = json!(self.doc.as_ref().map(|d| d.tree.collapsed.len()));
      state["give_up"] = json!(
        self
          .give_up_button
          .borrow()
          .filter(|_| self.around.close_error.is_some())
          .map(rect)
      );
      state["give_up_open"] = json!(self.closing.is_some() && self.around.close_error.is_some());
      state["at_stake"] = json!(self.at_stake);
      state["banners"] = banners.map(|(b, on)| b.borrow().filter(|_| on).map(rect)).collect();
      let marked = self.doc.as_ref().and_then(|d| {
        let rows = d.tree.visible.iter().map(|i| &d.tree.rows[*i]);
        let mut marked = rows.filter(|r| matches!(r.kind, tree::RowKind::Page(id) if Some(id) == self.selected));
        marked.next().map(|r| r.display(self.lang))
      });
      state["marked_row"] = json!(marked);
      state["blank"] = json!(self.blank);
      state["tree_top"] = json!(f32::from(-self.tree_scroll.0.borrow().base_handle.offset().y));
      state["notch_queries"] = json!(self.notch_queries);
      state["status"] = json!(self.status().as_ref() as &str);
      state["caption"] = told
        .clone()
        .map(|(area, h)| (format!("{area:?}"), rect(h.bounds)))
        .collect();
      let under = told.filter(|(_, h)| h.is_hovered_at(at, window));
      state["caption_under"] = under.map(|(area, _)| format!("{area:?}")).collect();
      state["title_bar"] = json!(format!("{:?}", self.title_bar.drawn));
      state["tree_pane"] = json!(format!("{:?}", self.tree_pane.drawn));
      state["dock"] = json!(format!("{:?}", self.dock.drawn));
    }
    Response::ok_with(state)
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

  fn auto_stats(&mut self, reset: bool, _cx: &Context<Self>) -> Response {
    let host = self.host.name(oxnote_i18n::Lang::En);
    let page_switch_ms = self.last_switch_ms;
    let store = self.doc.as_ref().and_then(|d| d.editor.store());
    let store_cache_warm = store.is_some_and(|s| s.cache_warm());
    let store_loaded_pages = store.map_or(0, |s| s.loaded_page_count());
    let store_cached_bytes = store.map_or(0, |s| s.cached_page_bytes() as u64);
    let (mut pdf_cache_bytes, mut image_cache_bytes, mut ink_gpu_bytes) = (0u64, 0u64, 0u64);
    let mut ink_tile_gpu_bytes = 0;
    let mut software_adapter = None;
    let (mut page_renders, mut page_patches, mut prepares, mut geometry_bytes) = (0, 0, 0, 0);
    self.host.with_canvas(&mut |device, _, canvas| {
      software_adapter = Some(device.adapter_info().device_type == wgpu::DeviceType::Cpu);
      ink_tile_gpu_bytes = canvas.ink_tile_gpu_bytes();
      page_renders = canvas.page_renders();
      page_patches = canvas.page_patches();
      prepares = canvas.prepares();
      geometry_bytes = canvas.geometry_bytes();
      pdf_cache_bytes = canvas.pdf_cache_bytes();
      image_cache_bytes = canvas.image_cache_bytes();
      ink_gpu_bytes = canvas.ink_gpu_bytes();
    });
    let proc_mem = crate::mem::current();
    let Some(a) = &mut self.automation else {
      return Response::err("automation is off");
    };
    #[allow(unused_mut, reason = "only tests add to it")]
    let mut stats = json!({
      "host": host,
      "software_adapter": software_adapter,
      "frame_ms": summary(&a.frame_ms),
      "upload_bytes_max": a.upload_bytes_max,
      "input_to_present_ms": summary(&a.input_ms),
      "inputs": a.inputs,
      "page_switch_ms": page_switch_ms,
      "image_decodes": self.image_decodes,
      "page_renders": page_renders,
      "page_patches": page_patches,
      "prepares": prepares,
      "frames_without_box": a.without_box,
      "geometry_bytes": geometry_bytes,
      "tree_rows_built": self.tree_rows_built,
      "chrome_built": self.chrome_built,
      "memory": {
        "rss_bytes": proc_mem.map(|m| m.rss_bytes),
        "hwm_bytes": proc_mem.map(|m| m.hwm_bytes),
        "private_bytes": proc_mem.and_then(|m| m.private_bytes),
        "store_cache_warm": store_cache_warm,
        "store_loaded_pages": store_loaded_pages,
        "store_cached_bytes": store_cached_bytes,
        "pdf_cache_bytes": pdf_cache_bytes,
        "image_cache_bytes": image_cache_bytes,
        "ink_gpu_bytes": ink_gpu_bytes,
        "ink_tile_gpu_bytes": ink_tile_gpu_bytes,
      },
    });
    #[cfg(gui_test)]
    {
      stats["built"] = json!([self.title_bar.built, self.tree_pane.built, self.dock.built]);
      stats["refreshes"] = json!(self.refreshes.read(_cx).0);
      stats["canvas_draws"] = json!(a.frame_ms.len());
      stats["tree_rows"] = json!(self.tree_rows_built);
      stats["tree_walked"] = json!(tree::WALKED.load(std::sync::atomic::Ordering::Relaxed));
    }
    if reset {
      a.frame_ms.clear();
      a.upload_bytes_max = 0;
      a.input_ms.clear();
      a.input_at = None;
      a.inputs = 0;
    }
    Response::ok_with(stats)
  }
}

/// What the canvas last drew of the hovering pointer: `at` in canvas pixels, sizes in points.
fn preview_json(p: Preview) -> Value {
  let (tip, size) = match p.tip {
    Tip::Ink { tool, width, .. } => (json!(tool), Some(width)),
    Tip::Eraser { radius } => (json!("eraser"), Some(radius * 2.0)),
    Tip::Lasso => (json!("lasso"), None),
  };
  json!({"tip": tip, "size": size, "at": [p.at.x, p.at.y]})
}

/// Window bounds in logical pixels as `[x, y, width, height]`.
fn rect(b: gpui::Bounds<gpui::Pixels>) -> Value {
  json!([
    f32::from(b.origin.x),
    f32::from(b.origin.y),
    f32::from(b.size.width),
    f32::from(b.size.height)
  ])
}
