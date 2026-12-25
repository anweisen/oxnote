//! Frame trace: one JSON line per frame, for finding out on the user's machine why frames are late. Always compiled in;
//! while it is off, a call costs one flag. Never contains titles, paths or content.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use oxnote_canvas::{FrameStats, ShapeStats, View};
use serde::Serialize;

/// Set to a file: trace from the start.
pub const ENV: &str = "OXNOTE_TRACE";

thread_local! {
  static ON: Cell<bool> = const { Cell::new(false) };
  static ACTIVE: Cell<Option<bool>> = const { Cell::new(None) };
  static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

/// Oldest input since the last frame, the newest kind and how many.
type Input = Option<(Instant, &'static str, u32)>;

/// Input that waits for a frame; see [`needs_none`].
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Waiting(Input);

struct Trace {
  path: PathBuf,
  started: Instant,
  lines: Sender<String>,
  writer: JoinHandle<()>,
  knows_gpu: bool,
  input: Input,
  /// GPUI began to build the window.
  gpui: Option<Instant>,
  gpui_ms: Option<f32>,
  queues: Queues,
  refused: u32,
  messages: Messages,
}

/// The window messages handled since the last frame.
#[derive(Clone, Copy, Debug, Default)]
struct Messages {
  count: u32,
  /// The one that took longest, of which window.
  longest: Option<(Duration, &'static str, u32)>,
}

/// Work waiting in the background.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Queues {
  pub image_queue: usize,
  pub image_jobs: usize,
  pub pdf_jobs: usize,
}

/// A frame as its host saw it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Frame {
  /// Drawn by the window procedure, not by a GPUI paint.
  pub direct: bool,
  /// Since the frame was first refused by the swap chain.
  pub owed: Duration,
  pub acquire: Duration,
  pub render: Duration,
  pub present: Duration,
  pub tip: bool,
  /// Part of the surface that is on screen.
  pub shown: (u32, u32),
  pub images_requested: usize,
  pub pdf_pending: usize,
}

#[derive(Serialize)]
struct Line {
  t_ms: f32,
  by: &'static str,
  input: Option<&'static str>,
  inputs: u32,
  input_to_present_ms: Option<f32>,
  gpui_ms: Option<f32>,
  /// Window messages handled since the last frame, and the one that took longest, with those that ran inside it.
  messages: u32,
  handler: Option<String>,
  handler_ms: Option<f32>,
  /// Since the display's last refresh, and the time between two.
  vsync_ms: Option<f32>,
  refresh_ms: Option<f32>,
  /// GPUI has the window as the active one.
  active: Option<bool>,
  refused: u32,
  owed_ms: f32,
  acquire_ms: f32,
  render_ms: f32,
  submit_ms: f32,
  present_ms: f32,
  /// Of an earlier frame.
  gpu_ms: Option<f32>,
  redraw: Option<&'static str>,
  patch: bool,
  tip: bool,
  level: usize,
  draws: u32,
  instances: u64,
  coarse_instances: u64,
  ink_bytes: u64,
  image_bytes: u64,
  pdf_bytes: u64,
  ink_missing: usize,
  images_pending: usize,
  images_requested: usize,
  pdf_pending: usize,
  #[serde(flatten)]
  queues: Queues,
  zoom: f32,
  scale: f32,
  size: (u32, u32),
  shown: (u32, u32),
}

fn ms(d: Duration) -> f32 {
  round_ms(d.as_secs_f64() * 1000.0)
}

fn round_ms(ms: f64) -> f32 {
  (ms * 1000.0).round() as f32 / 1000.0
}

pub fn on() -> bool {
  ON.get()
}

fn with(f: impl FnOnce(&mut Trace)) {
  if on() {
    TRACE.with_borrow_mut(|t| t.as_mut().map(f));
  }
}

/// Writes lines as they come, off the window's thread.
fn write(lines: Receiver<String>, file: std::fs::File) {
  let mut out = BufWriter::new(file);
  loop {
    let line = match lines.try_recv() {
      Ok(line) => line,
      Err(TryRecvError::Disconnected) => break,
      Err(TryRecvError::Empty) => {
        let _ = out.flush();
        match lines.recv() {
          Ok(line) => line,
          Err(_) => break,
        }
      }
    };
    if writeln!(out, "{line}").is_err() {
      break;
    }
  }
}

pub fn start(path: &Path) -> std::io::Result<()> {
  if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
    std::fs::create_dir_all(dir)?;
  }
  let file = std::fs::File::create(path)?;
  let (lines, rx) = channel();
  let writer = std::thread::Builder::new()
    .name("oxnote trace".into())
    .spawn(move || write(rx, file))?;
  let head = serde_json::json!({"trace": 1, "version": oxnote_buildinfo::describe(), "os": std::env::consts::OS});
  let _ = lines.send(head.to_string());
  let trace = Trace {
    path: path.to_path_buf(),
    started: Instant::now(),
    lines,
    writer,
    knows_gpu: false,
    input: None,
    gpui: None,
    gpui_ms: None,
    queues: Queues::default(),
    refused: 0,
    messages: Messages::default(),
  };
  TRACE.with_borrow_mut(|t| *t = Some(trace));
  ON.set(true);
  Ok(())
}

/// Ends the trace. The file is complete once the returned thread is done.
pub fn stop() -> Option<(PathBuf, JoinHandle<()>)> {
  ON.set(false);
  let trace = TRACE.with_borrow_mut(Option::take)?;
  Some((trace.path, trace.writer))
}

/// Input arrived that will need a frame. Returns what waited for one before it.
pub fn input(kind: &'static str) -> Waiting {
  let mut before = Waiting(None);
  with(|t| {
    before = Waiting(t.input);
    let (first, _, n) = t.input.unwrap_or((Instant::now(), kind, 0));
    t.input = Some((first, kind, n + 1));
  });
  before
}

/// The input after `before` needed no frame, if none came since.
#[cfg_attr(
  not(windows),
  allow(dead_code, reason = "the Windows host sees input before the app")
)]
pub fn needs_none(before: Waiting) {
  let count = |i: Input| i.map_or(0, |i| i.2);
  with(|t| {
    if count(t.input) == count(before.0) + 1 {
      t.input = before.0;
    }
  });
}

/// Something worth a line of its own.
#[cfg_attr(not(windows), allow(dead_code, reason = "said by the Windows host"))]
pub fn event(what: impl FnOnce() -> serde_json::Value) {
  with(|t| {
    let mut line = serde_json::json!({"t_ms": ms(t.started.elapsed())});
    if let (Some(line), serde_json::Value::Object(what)) = (line.as_object_mut(), what()) {
      line.extend(what);
    }
    let _ = t.lines.send(line.to_string());
  });
}

/// The window became the active one, or no longer is. Kept also while the trace is off.
pub fn active(active: bool) {
  ACTIVE.set(Some(active));
}

/// A window message is about to be handled: when, for [`handled`]. `None` while the trace is off.
#[cfg_attr(not(windows), allow(dead_code, reason = "window messages are of Windows"))]
pub fn handling() -> Option<Instant> {
  on().then(Instant::now)
}

/// The message `msg` of `window` has been handled `since` then.
#[cfg_attr(not(windows), allow(dead_code, reason = "window messages are of Windows"))]
pub fn handled(window: &'static str, msg: u32, since: Option<Instant>) {
  let Some(took) = since.map(|t| t.elapsed()) else { return };
  with(|t| {
    let m = &mut t.messages;
    m.count += 1;
    if m.longest.is_none_or(|l| took > l.0) {
      m.longest = Some((took, window, msg));
    }
  });
}

/// A window message by its number.
fn message_name(msg: u32) -> Cow<'static, str> {
  Cow::Borrowed(match msg {
    0x0003 => "move",
    0x0005 => "size",
    0x0006 => "activate",
    0x000f => "paint",
    0x001c => "activate app",
    0x0020 => "set cursor",
    0x0046 | 0x0047 => "window position",
    0x0084 => "hit test",
    0x00a1 => "title bar button",
    0x00ff => "raw input",
    0x0100 | 0x0104 => "key down",
    0x0101 | 0x0105 => "key up",
    0x0112 => "system command",
    0x0113 => "timer",
    0x0200 => "mouse move",
    0x0201 | 0x0203 | 0x0204 | 0x0207 => "button down",
    0x0202 | 0x0205 | 0x0208 => "button up",
    0x020a | 0x020e => "wheel",
    0x0218 => "power",
    0x0245 => "pointer move",
    0x0246 => "pointer down",
    0x0247 => "pointer up",
    0x02a3 => "mouse leave",
    0x02e0 => "scale",
    0x0400..0x8000 => return Cow::Owned(format!("own {}", msg - 0x0400)),
    _ => return Cow::Owned(format!("{msg:#06x}")),
  })
}

/// GPUI starts to build the window's elements.
pub fn gpui_begins() {
  with(|t| t.gpui = Some(Instant::now()));
}

/// GPUI got to painting the canvas.
pub fn gpui_paints(queues: Queues) {
  with(|t| {
    t.gpui_ms = t.gpui.take().map(|s| ms(s.elapsed()));
    t.queues = queues;
  });
}

/// The swap chain took no frame.
#[cfg_attr(not(windows), allow(dead_code, reason = "only the Windows host has a swap chain"))]
pub fn refused() {
  with(|t| t.refused += 1);
}

pub fn frame(gpu: impl FnOnce() -> serde_json::Value, f: &Frame, view: &View, stats: FrameStats, shapes: ShapeStats) {
  with(|t| {
    if !std::mem::replace(&mut t.knows_gpu, true) {
      let _ = t.lines.send(gpu().to_string());
    }
    let input = t.input.take();
    let messages = std::mem::take(&mut t.messages);
    let refresh = crate::refresh::last();
    let line = Line {
      t_ms: ms(t.started.elapsed()),
      by: if f.direct { "window" } else { "gpui" },
      input: input.map(|i| i.1),
      inputs: input.map_or(0, |i| i.2),
      input_to_present_ms: input.map(|i| ms(i.0.elapsed())),
      gpui_ms: t.gpui_ms.take().filter(|_| !f.direct),
      messages: messages.count,
      handler: messages.longest.map(|l| format!("{}: {}", l.1, message_name(l.2))),
      handler_ms: messages.longest.map(|l| ms(l.0)),
      vsync_ms: refresh.map(|r| round_ms(r.0)),
      refresh_ms: refresh.map(|r| round_ms(r.1)),
      active: ACTIVE.get(),
      refused: std::mem::take(&mut t.refused),
      owed_ms: ms(f.owed),
      acquire_ms: ms(f.acquire),
      render_ms: ms(f.render),
      submit_ms: stats.submit_ms,
      present_ms: ms(f.present),
      gpu_ms: stats.gpu_ms,
      redraw: stats.redraw,
      patch: stats.patch,
      tip: f.tip,
      level: shapes.level,
      draws: shapes.draws,
      instances: shapes.instances,
      coarse_instances: shapes.fallback_instances,
      ink_bytes: shapes.tile_upload_bytes + shapes.level_upload_bytes,
      image_bytes: stats.image_upload_bytes,
      pdf_bytes: stats.pdf_upload_bytes,
      ink_missing: stats.ink_missing,
      images_pending: stats.images_pending,
      images_requested: f.images_requested,
      pdf_pending: f.pdf_pending,
      queues: t.queues,
      zoom: view.zoom,
      scale: view.scale,
      size: view.size_px,
      shown: f.shown,
    };
    if let Ok(line) = serde_json::to_string(&line) {
      let _ = t.lines.send(line);
    }
  });
}

#[cfg(test)]
mod tests {
  use super::*;

  fn adapter() -> serde_json::Value {
    serde_json::json!({"adapter": "test"})
  }

  #[test]
  fn a_frame_names_the_message_that_took_longest_before_it() {
    let path = std::env::temp_dir().join(format!("oxnote-trace-test-{}.jsonl", uuid::Uuid::new_v4().simple()));
    let view = View::new((300, 200), 1.0);
    let draw = || {
      let f = Frame::default();
      frame(adapter, &f, &view, FrameStats::default(), ShapeStats::default());
    };
    assert!(handling().is_none(), "no clock is read while it is off");
    handled("canvas", 0x0f, handling());
    active(true);
    start(&path).unwrap();
    let now = Instant::now();
    let ago = |ms| now.checked_sub(Duration::from_millis(ms));
    handled("canvas", 0x0245, ago(300));
    // the paint in which GPUI ran something else ends after it
    handled("app", 0x0402, ago(700));
    handled("gpui", 0x000f, ago(2000));
    handled("gpui", 0x0201, ago(1));
    draw();
    active(false);
    handled("gpui", 0x02ff, ago(5));
    draw();
    draw();
    let (_, writer) = stop().unwrap();
    writer.join().unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let lines: Vec<serde_json::Value> = text.lines().skip(2).map(|l| serde_json::from_str(l).unwrap()).collect();
    let took = |i: usize| lines[i]["handler_ms"].as_f64().unwrap();
    assert_eq!(
      (&lines[0]["messages"], &lines[0]["handler"]),
      (&4.into(), &"gpui: paint".into())
    );
    assert!(took(0) >= 2000.0 && lines[0]["active"] == true, "{}", lines[0]);
    assert_eq!(
      (&lines[1]["messages"], &lines[1]["handler"]),
      (&1.into(), &"gpui: 0x02ff".into())
    );
    assert!(
      (5.0..2000.0).contains(&took(1)) && lines[1]["active"] == false,
      "{}",
      lines[1]
    );
    assert!(lines[2]["messages"] == 0 && lines[2]["handler"].is_null() && lines[2]["handler_ms"].is_null());
    assert!(lines[0].get("vsync_ms").is_some() && lines[0].get("refresh_ms").is_some());
    assert_eq!(message_name(0x0402), "own 2");
    assert_eq!(message_name(0x7fff), "own 31743");
    assert_eq!(message_name(0x8000), "0x8000");
    assert_eq!(message_name(0xc012), "0xc012");
    assert_eq!(round_ms(16.666_666), 16.667);
    assert_eq!(round_ms(-5.123_6), -5.124);
  }

  #[test]
  fn one_line_per_frame_with_the_input_that_caused_it() {
    let dir = std::env::temp_dir().join(format!("oxnote-trace-test-{}", uuid::Uuid::new_v4().simple()));
    let path = dir.join("deeper").join("trace.jsonl");
    let view = View::new((300, 200), 1.5);
    let draw = |f: Frame| frame(adapter, &f, &view, FrameStats::default(), ShapeStats::default());
    input("off");
    draw(Frame::default());
    assert!(stop().is_none(), "off until started");
    start(&path).unwrap();
    input("wheel");
    input("hover");
    gpui_begins();
    gpui_paints(Queues {
      pdf_jobs: 3,
      ..Default::default()
    });
    refused();
    draw(Frame {
      shown: (200, 100),
      ..Default::default()
    });
    // moved the system's cursor: not input of the next frame, nor in place of the wheel before it
    needs_none(input("pen"));
    draw(Frame {
      direct: true,
      ..Default::default()
    });
    event(|| serde_json::json!({"hover_tip": "cursor"}));
    input("wheel");
    needs_none(input("pen"));
    draw(Frame::default());
    let (at, writer) = stop().unwrap();
    writer.join().unwrap();
    input("late");
    draw(Frame::default());
    assert_eq!(at, path);
    let text = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let lines: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 6, "{text}");
    assert_eq!(lines[0]["trace"], 1);
    assert_eq!(lines[1]["adapter"], "test");
    let first = &lines[2];
    assert_eq!(
      (&first["by"], &first["input"], &first["inputs"]),
      (&"gpui".into(), &"hover".into(), &2.into())
    );
    assert!(first["input_to_present_ms"].is_number() && first["gpui_ms"].is_number());
    assert_eq!((&first["pdf_jobs"], &first["refused"]), (&3.into(), &1.into()));
    assert_eq!(first["size"], serde_json::json!([300, 200]));
    assert_eq!(first["shown"], serde_json::json!([200, 100]));
    let second = &lines[3];
    assert_eq!((&second["by"], &second["refused"]), (&"window".into(), &0.into()));
    assert!(second["input"].is_null() && second["gpui_ms"].is_null());
    assert!(lines[4]["hover_tip"] == "cursor" && lines[4]["t_ms"].is_number());
    assert_eq!((&lines[5]["input"], &lines[5]["inputs"]), (&"wheel".into(), &1.into()));
  }
}
