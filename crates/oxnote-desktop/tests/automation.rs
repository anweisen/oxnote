//! Drives the real desktop app through the automation channel. It needs a display (CI runs it under `xvfb-run`
//! with Mesa), so it only runs when built with `OXNOTE_GUI_TEST=1`. `OXNOTE_REQUIRE_GUI=1` (set in CI) fails the run
//! when these tests were compiled out instead of letting them show up as ignored.

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use oxnote_core::AssetStore;
use oxnote_store::{FsStorage, Store, into_ops};
use serde_json::{Value, json};
use uuid::Uuid;

const FIXTURE: &str = "../../testdata/onenote-rs/New Section 1.one";
const DEVICE: &str = "00000000-0000-4000-8000-000000000001";
const START: Duration = Duration::from_secs(60);
/// Long enough for `open` and `wait_idle` on a slow runner.
const ANSWER: Duration = Duration::from_secs(90);
/// For answers that need no loading or painting.
const QUICK: Duration = Duration::from_secs(10);

/// A temp dir removed when the test ends, also when it fails.
struct TempDir(PathBuf);

impl TempDir {
  fn new(name: &str) -> TempDir {
    let dir = std::env::temp_dir().join(format!("oxnote-gui-{name}-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    TempDir(dir)
  }
}

impl std::ops::Deref for TempDir {
  type Target = Path;
  fn deref(&self) -> &Path {
    &self.0
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

#[test]
fn gui_tests_are_built_when_required() {
  let required = std::env::var_os("OXNOTE_REQUIRE_GUI").is_some_and(|v| v == "1");
  assert!(
    !required || cfg!(gui_test),
    "OXNOTE_REQUIRE_GUI=1 but the GUI tests were compiled out: build with the GUI (`--features linux-gui` on Linux) \
     and OXNOTE_GUI_TEST=1"
  );
}

/// Imports the fixture section into a new notebook folder, as `oxnote import` does.
fn fixture_notebook(dir: &Path) -> PathBuf {
  let out = dir.join("fixture.oxnote");
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
  let import = oxnote_import_one::import_path(&source).unwrap();
  let device = Uuid::parse_str(DEVICE).unwrap();
  let mut store = Store::create(FsStorage::new(&out), import.notebook.id, device).unwrap();
  for asset in import.notebook.assets.values() {
    if let Some(data) = import.assets.get(&asset.hash) {
      store.put_asset(data).unwrap();
    }
  }
  store.apply(into_ops(import.notebook), 0).unwrap();
  out
}

fn strokes(notebook: &Path) -> usize {
  let store = Store::open(FsStorage::new(notebook), Uuid::new_v4()).unwrap();
  store.notebook().pages().map(|p| p.block_counts().strokes).sum()
}

/// The app, killed if a test ends before it quit.
struct App {
  child: Child,
  info: PathBuf,
}

impl App {
  /// Starts the app with the channel; config and cache go to `dir`, never to the user's.
  fn start(dir: &Path) -> App {
    App::start_with(dir, &[])
  }

  fn start_with(dir: &Path, args: &[&str]) -> App {
    let info = dir.join("automation.json");
    let child = Command::new(env!("CARGO_BIN_EXE_oxnote-desktop"))
      .args(args)
      .arg("--automation")
      .arg(&info)
      .env("XDG_CONFIG_HOME", dir.join("config"))
      .env("XDG_CACHE_HOME", dir.join("cache"))
      .env("APPDATA", dir.join("config"))
      .env("LOCALAPPDATA", dir.join("cache"))
      .spawn()
      .unwrap();
    App { child, info }
  }

  /// Port and token once the info file is complete.
  fn info(&mut self) -> (u16, String) {
    let started = Instant::now();
    loop {
      if let Ok(text) = std::fs::read_to_string(&self.info)
        && let Ok(v) = serde_json::from_str::<Value>(&text)
      {
        return (
          v["port"].as_u64().unwrap() as u16,
          v["token"].as_str().unwrap().to_string(),
        );
      }
      if let Some(status) = self.child.try_wait().unwrap() {
        panic!("the app exited before writing the info file: {status}");
      }
      assert!(started.elapsed() < START, "no info file after {START:?}");
      std::thread::sleep(Duration::from_millis(50));
    }
  }

  fn wait_exit(&mut self, timeout: Duration) -> std::process::ExitStatus {
    let started = Instant::now();
    loop {
      if let Some(status) = self.child.try_wait().unwrap() {
        return status;
      }
      assert!(started.elapsed() < timeout, "the app did not exit within {timeout:?}");
      std::thread::sleep(Duration::from_millis(50));
    }
  }
}

impl Drop for App {
  fn drop(&mut self) {
    let _ = self.child.kill();
    let _ = self.child.wait();
  }
}

struct Client {
  reader: BufReader<TcpStream>,
  writer: TcpStream,
}

impl Client {
  /// `timeout` bounds every answer: a missing one fails the test instead of passing as a close.
  fn connect(port: u16, timeout: Duration) -> std::io::Result<Client> {
    let s = TcpStream::connect(("127.0.0.1", port))?;
    s.set_read_timeout(Some(timeout))?;
    Ok(Client {
      reader: BufReader::new(s.try_clone()?),
      writer: s,
    })
  }

  /// A line, or `None` once the app closed the connection; panics when nothing came in time.
  fn line(&mut self) -> Option<String> {
    let mut line = String::new();
    match self.reader.read_line(&mut line) {
      Ok(0) => None,
      Ok(_) => Some(line),
      Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
        panic!("no answer and no close in time")
      }
      Err(_) => None,
    }
  }

  /// One request, one answer; `None` once the app closed the connection.
  fn send(&mut self, request: &Value) -> Option<Value> {
    writeln!(self.writer, "{request}").ok()?;
    self.line().map(|answer| serde_json::from_str(&answer).unwrap())
  }

  /// Sends and requires `{"ok":true,...}`.
  fn ok(&mut self, request: Value) -> Value {
    let answer = self.send(&request).unwrap_or_else(|| panic!("no answer to {request}"));
    assert_eq!(answer["ok"], true, "{request} -> {answer}");
    answer
  }

  fn closed(&mut self) -> bool {
    self.line().is_none()
  }
}

fn pen(phase: &str, samples: &[(f32, f32)]) -> Value {
  let samples: Vec<Value> = samples
    .iter()
    .map(|(x, y)| json!({"x": x, "y": y, "pressure": 0.5}))
    .collect();
  json!({"cmd": "pointer", "kind": "pen", "phase": phase, "samples": samples})
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn draws_a_stroke_through_the_channel() {
  let dir = TempDir::new("stroke");
  let notebook = fixture_notebook(&dir);
  let before = strokes(&notebook);

  let mut app = App::start(&dir);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  let opened = c.ok(json!({"cmd": "open", "path": notebook}));
  assert!(opened["pages"].as_u64().unwrap() > 0, "{opened}");
  // the first paint maps page points to the canvas
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));

  let down = c.ok(pen("down", &[(300.0, 300.0)]));
  assert_eq!(down["route"], "pointer", "{down}");
  assert_eq!(down["inking"], true, "{down}");
  for i in 1..=10 {
    let p = i as f32;
    c.ok(pen("move", &[(300.0 + 10.0 * p, 300.0 + 3.0 * p)]));
  }
  c.ok(pen("up", &[(410.0, 333.0)]));
  c.ok(json!({"cmd": "wait_idle"}));
  let stats = c.ok(json!({"cmd": "stats"}));
  eprintln!("stats: {stats}");
  c.ok(json!({"cmd": "quit"}));

  let status = app.wait_exit(Duration::from_secs(30));
  assert!(status.success(), "exit status {status}");
  assert!(!app.info.exists(), "the info file is removed on a clean exit");
  assert_eq!(strokes(&notebook), before + 1, "exactly one new stroke in the store");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn wrong_token_is_refused() {
  let dir = TempDir::new("token");
  let mut app = App::start(&dir);
  let (port, token) = app.info();
  let wrong = json!({"token": "0".repeat(32)});
  let refused = json!({"ok": false, "error": "unauthorized"});

  let mut c = Client::connect(port, QUICK).unwrap();
  assert_eq!(c.send(&wrong), Some(refused.clone()));
  assert!(c.closed(), "a wrong token closes the connection");

  // a correct token on a new connection works
  let mut c = Client::connect(port, QUICK).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "stats"}));
  drop(c);

  for _ in 0..2 {
    let mut c = Client::connect(port, QUICK).unwrap();
    assert_eq!(c.send(&wrong), Some(refused.clone()));
    assert!(c.closed());
  }
  // after the third failure the channel stops accepting, also the correct token
  if let Ok(mut c) = Client::connect(port, QUICK) {
    assert_eq!(c.send(&json!({"token": token})), None);
  }
  assert!(app.child.try_wait().unwrap().is_none(), "the app keeps running");
  drop(app);
}

fn pointer(kind: &str, phase: &str, samples: &[(f32, f32)], extra: Value) -> Value {
  let samples: Vec<Value> = samples
    .iter()
    .map(|(x, y)| json!({"x": x, "y": y, "pressure": 0.5}))
    .collect();
  let mut v = json!({"cmd": "pointer", "kind": kind, "phase": phase, "samples": samples});
  if let (Some(v), Value::Object(extra)) = (v.as_object_mut(), extra) {
    v.extend(extra);
  }
  v
}

/// The app with `--readback` (the viewer's own router on every platform) and the fixture open and painted.
fn open_fixture(name: &str) -> (TempDir, PathBuf, usize, App, Client) {
  let dir = TempDir::new(name);
  let notebook = fixture_notebook(&dir);
  let before = strokes(&notebook);
  let mut app = App::start_with(&dir, &["--readback"]);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  (dir, notebook, before, app, c)
}

/// Quits and returns the strokes in the store.
fn quit(mut app: App, mut c: Client, notebook: &Path) -> usize {
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "quit"}));
  let status = app.wait_exit(Duration::from_secs(30));
  assert!(status.success(), "exit status {status}");
  strokes(notebook)
}

fn origin(state: &Value) -> (f64, f64) {
  (
    state["origin"][0].as_f64().unwrap(),
    state["origin"][1].as_f64().unwrap(),
  )
}

/// Canvas pixels per page point at the current zoom.
fn px_per_pt(state: &Value) -> f64 {
  state["size_px"][0].as_f64().unwrap() / state["viewport_pt"][0].as_f64().unwrap()
}

/// A mouse drag in canvas pixels from (400, 300) by (`dx`, `dy`) in 5 steps; the route of each phase.
fn mouse_drag(c: &mut Client, dx: f32, dy: f32, extra: Value) -> Vec<String> {
  let mut extra = extra;
  extra["px"] = json!(true);
  let mut routes = Vec::new();
  let mut send = |c: &mut Client, phase: &str, at: (f32, f32)| {
    let answer = c.ok(pointer("mouse", phase, &[at], extra.clone()));
    routes.push(answer["route"].as_str().unwrap().to_string());
  };
  send(c, "down", (400.0, 300.0));
  for i in 1..=5 {
    let k = i as f32 / 5.0;
    send(c, "move", (400.0 + dx * k, 300.0 + dy * k));
  }
  send(c, "up", (400.0 + dx, 300.0 + dy));
  routes
}

fn pen_stroke(c: &mut Client, extra: Value) {
  c.ok(pointer("pen", "down", &[(300.0, 300.0)], extra.clone()));
  for i in 1..=10 {
    let p = i as f32;
    c.ok(pointer(
      "pen",
      "move",
      &[(300.0 + 10.0 * p, 300.0 + 3.0 * p)],
      extra.clone(),
    ));
  }
  c.ok(pointer("pen", "up", &[(400.0, 330.0)], extra));
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn ctrl_left_drag_pans_and_draws_nothing() {
  let (_dir, notebook, before, app, mut c) = open_fixture("ctrl-drag");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let s0 = c.ok(json!({"cmd": "state"}));
  let routes = mouse_drag(&mut c, 60.0, 40.0, json!({"ctrl": true}));
  assert_eq!(routes[0], "pan", "{routes:?}");
  assert!(routes[1..6].iter().all(|r| r == "view"), "{routes:?}");
  let s1 = c.ok(json!({"cmd": "state"}));
  let k = px_per_pt(&s0);
  let ((x0, y0), (x1, y1)) = (origin(&s0), origin(&s1));
  assert!((x0 - x1 - 60.0 / k).abs() < 0.01, "{s0} -> {s1}");
  assert!((y0 - y1 - 40.0 / k).abs() < 0.01, "{s0} -> {s1}");
  assert_eq!(quit(app, c, &notebook), before, "no stroke");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn plain_mouse_drag_draws() {
  let (_dir, notebook, before, app, mut c) = open_fixture("mouse-draw");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let s0 = c.ok(json!({"cmd": "state"}));
  let routes = mouse_drag(&mut c, 60.0, 40.0, json!({}));
  assert_eq!(routes[0], "pointer", "{routes:?}");
  assert_eq!(origin(&c.ok(json!({"cmd": "state"}))), origin(&s0), "the view stays");
  assert_eq!(quit(app, c, &notebook), before + 1);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn middle_drag_pans() {
  let (_dir, notebook, before, app, mut c) = open_fixture("middle-drag");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let s0 = c.ok(json!({"cmd": "state"}));
  let routes = mouse_drag(&mut c, -30.0, 50.0, json!({"button": "middle"}));
  assert_eq!(routes[0], "pan", "{routes:?}");
  let s1 = c.ok(json!({"cmd": "state"}));
  let k = px_per_pt(&s0);
  let ((x0, y0), (x1, y1)) = (origin(&s0), origin(&s1));
  assert!((x0 - x1 + 30.0 / k).abs() < 0.01, "{s0} -> {s1}");
  assert!((y0 - y1 - 50.0 / k).abs() < 0.01, "{s0} -> {s1}");
  assert_eq!(quit(app, c, &notebook), before, "no stroke");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn pen_draws_with_the_hand_selected() {
  let (_dir, notebook, before, app, mut c) = open_fixture("pen-hand");
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  pen_stroke(&mut c, json!({}));
  let s0 = c.ok(json!({"cmd": "state"}));
  assert_eq!(s0["tool"], "hand", "{s0}");
  // the pen counts as near for 300 ms after its last sample (t_ms 0)
  let touch = |phase: &str, at: (f32, f32)| {
    json!({"cmd": "pointer", "kind": "touch", "phase": phase, "px": true,
      "samples": [{"x": at.0, "y": at.1, "t_ms": 2000}]})
  };
  c.ok(touch("down", (500.0, 400.0)));
  let moved = c.ok(touch("move", (520.0, 380.0)));
  assert_eq!(moved["route"], "view", "{moved}");
  c.ok(touch("up", (520.0, 380.0)));
  let s1 = c.ok(json!({"cmd": "state"}));
  assert_ne!(origin(&s0), origin(&s1), "the finger moved the view");
  assert_eq!(quit(app, c, &notebook), before + 1, "the pen stroke only");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn text_then_hand_pen_writes_ink() {
  let (_dir, notebook, before, app, mut c) = open_fixture("text-hand");
  let texts = |nb: &Path| -> usize {
    let store = Store::open(FsStorage::new(nb), Uuid::new_v4()).unwrap();
    store.notebook().pages().map(|p| p.block_counts().text).sum()
  };
  let texts_before = texts(&notebook);
  c.ok(json!({"cmd": "tool", "name": "text"}));
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  pen_stroke(&mut c, json!({}));
  assert_eq!(quit(app, c, &notebook), before + 1);
  assert_eq!(texts(&notebook), texts_before, "no text box");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shown_tool_follows_the_eraser() {
  let (_dir, notebook, before, app, mut c) = open_fixture("eraser");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  let eraser = json!({"eraser": true});
  c.ok(pointer("pen", "down", &[(350.0, 305.0)], eraser.clone()));
  let s = c.ok(json!({"cmd": "state"}));
  assert_eq!(
    (s["tool"].as_str(), s["shown_tool"].as_str()),
    (Some("pen"), Some("eraser")),
    "{s}"
  );
  c.ok(pointer("pen", "move", &[(350.0, 315.0)], eraser.clone()));
  c.ok(pointer("pen", "move", &[(350.0, 325.0)], eraser.clone()));
  c.ok(pointer("pen", "up", &[], eraser));
  let s = c.ok(json!({"cmd": "state"}));
  assert_eq!(s["shown_tool"], "pen", "{s}");
  assert_eq!(quit(app, c, &notebook), before, "the stroke was erased");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn wheel_scrolls_and_shift_scrolls_sideways() {
  let (_dir, notebook, before, app, mut c) = open_fixture("wheel");
  let s0 = c.ok(json!({"cmd": "state"}));
  c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": -3, "unit": "lines"}));
  let s1 = c.ok(json!({"cmd": "state"}));
  assert!(origin(&s1).1 > origin(&s0).1, "{s0} -> {s1}");
  assert_eq!(origin(&s1).0, origin(&s0).0, "{s0} -> {s1}");
  c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": -3, "unit": "lines", "shift": true}));
  let s2 = c.ok(json!({"cmd": "state"}));
  assert_ne!(origin(&s2).0, origin(&s1).0, "{s1} -> {s2}");
  assert_eq!(origin(&s2).1, origin(&s1).1, "{s1} -> {s2}");
  assert_eq!(s2["zoom"], s0["zoom"]);
  c.ok(json!({"cmd": "wait_idle"}));
  let stats = c.ok(json!({"cmd": "stats", "reset": true}));
  assert!(
    stats["frame_ms"]["n"].as_u64().unwrap_or(0) > 0,
    "frames to clear: {stats}"
  );
  let stats = c.ok(json!({"cmd": "stats"}));
  assert_eq!(stats["frame_ms"]["n"], 0, "reset cleared the samples: {stats}");
  assert_eq!(quit(app, c, &notebook), before);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn other_mouse_buttons_leave_a_left_drag_alone() {
  let (_dir, notebook, before, app, mut c) = open_fixture("buttons");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let px = json!({"px": true});
  let right = json!({"px": true, "button": "right"});
  c.ok(pointer("mouse", "down", &[(400.0, 300.0)], px.clone()));
  c.ok(pointer("mouse", "move", &[(420.0, 310.0)], px.clone()));
  let down = c.ok(pointer("mouse", "down", &[(420.0, 310.0)], right.clone()));
  assert_eq!(down["route"], "ignored", "{down}");
  let up = c.ok(pointer("mouse", "up", &[(420.0, 310.0)], right));
  assert_eq!(up["route"], "ignored", "the right button is its own pointer: {up}");
  let moved = c.ok(pointer("mouse", "move", &[(440.0, 320.0)], px.clone()));
  assert_eq!(moved["route"], "pointer", "the left drag goes on: {moved}");
  c.ok(pointer("mouse", "up", &[(460.0, 330.0)], px));
  assert_eq!(quit(app, c, &notebook), before + 1);
}
