//! Drives the real desktop app through the automation channel. It needs a display (CI runs it under `xvfb-run`
//! with Mesa), so it only runs when built with `OXNOTE_GUI_TEST=1`. `OXNOTE_REQUIRE_GUI=1` (set in CI) fails the run
//! when these tests were compiled out instead of letting them show up as ignored.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use oxnote_core::synthetic::{LARGE_STROKES, ink_page};
use oxnote_core::{
  AssetStore, Block, BlockContent, BlockId, Color, InkContent, InkPoint, InkTool, Notebook, Page, Point, Section,
  SectionEntry, SectionId, Stroke, StrokeId,
};
use oxnote_store::{FsStorage, Op, Store, into_ops};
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
    App::start_env(dir, args, &[])
  }

  fn start_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> App {
    let info = dir.join("automation.json");
    let this = || env!("CARGO_BIN_EXE_oxnote-desktop").into();
    let mut command = Command::new(std::env::var_os("OXNOTE_APP").unwrap_or_else(this));
    if cfg!(target_os = "macos") {
      // its config and cache folders have no variables of their own
      command.env("HOME", dir.join("home"));
    }
    let child = command
      .args(args)
      .env("OXNOTE_PEN_EXPECTED", "0")
      .envs(env.iter().copied())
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
    s.set_nodelay(true)?;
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
    self.post(request)?;
    self.line().map(|answer| serde_json::from_str(&answer).unwrap())
  }

  /// Sends without waiting, at the rate of a real device: [`Client::answers`] takes the answers.
  fn post(&mut self, request: &Value) -> Option<()> {
    self.writer.write_all(format!("{request}\n").as_bytes()).ok()
  }

  fn answers(&mut self, n: usize) {
    for _ in 0..n {
      let answer: Value = serde_json::from_str(&self.line().expect("an answer")).unwrap();
      assert_eq!(answer["ok"], true, "{answer}");
    }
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
  let (app, c) = start_fixture(&dir, &notebook);
  (dir, notebook, before, app, c)
}

fn start_fixture_env(dir: &Path, notebook: &Path, env: &[(&str, &str)]) -> (App, Client) {
  let mut app = App::start_env(dir, &["--readback"], env);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  (app, c)
}

/// The app with `--readback` and `notebook` open and painted.
fn start_fixture(dir: &Path, notebook: &Path) -> (App, Client) {
  start_fixture_env(dir, notebook, &[])
}

/// Quits and returns the strokes in the store.
fn quit(app: App, c: Client, notebook: &Path) -> usize {
  stop(app, c);
  strokes(notebook)
}

/// Quits the app once idle and checks that it exited cleanly.
fn stop(mut app: App, mut c: Client) {
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "quit"}));
  let status = app.wait_exit(Duration::from_secs(30));
  assert!(status.success(), "exit status {status}");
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
  // up and left: the page opens at its top-left scroll bound
  let routes = mouse_drag(&mut c, -60.0, -40.0, json!({"ctrl": true}));
  assert_eq!(routes[0], "pan", "{routes:?}");
  assert!(routes[1..6].iter().all(|r| r == "view"), "{routes:?}");
  let s1 = c.ok(json!({"cmd": "state"}));
  let k = px_per_pt(&s0);
  let ((x0, y0), (x1, y1)) = (origin(&s0), origin(&s1));
  assert!((x0 - x1 + 60.0 / k).abs() < 0.01, "{s0} -> {s1}");
  assert!((y0 - y1 + 40.0 / k).abs() < 0.01, "{s0} -> {s1}");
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
  let routes = mouse_drag(&mut c, -30.0, -50.0, json!({"button": "middle"}));
  assert_eq!(routes[0], "pan", "{routes:?}");
  c.ok(json!({"cmd": "wait_idle"}));
  let stats = c.ok(json!({"cmd": "stats"}));
  assert_eq!(stats["inputs"], 5, "one input per pan move: {stats}");
  assert!(
    (1..=5).contains(&stats["input_to_present_ms"]["n"].as_u64().unwrap()),
    "{stats}"
  );
  let s1 = c.ok(json!({"cmd": "state"}));
  let k = px_per_pt(&s0);
  let ((x0, y0), (x1, y1)) = (origin(&s0), origin(&s1));
  assert!((x0 - x1 + 30.0 / k).abs() < 0.01, "{s0} -> {s1}");
  assert!((y0 - y1 + 50.0 / k).abs() < 0.01, "{s0} -> {s1}");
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
  c.ok(json!({"cmd": "wait_idle"}));
  let s1 = c.ok(json!({"cmd": "state"}));
  assert!(origin(&s1).1 > origin(&s0).1, "{s0} -> {s1}");
  assert_eq!(origin(&s1).0, origin(&s0).0, "{s0} -> {s1}");
  c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": -3, "unit": "lines", "shift": true}));
  let s2 = until_still(&mut c).pop().unwrap().1;
  assert_ne!(origin(&s2).0, origin(&s1).0, "{s1} -> {s2}");
  assert_eq!(origin(&s2).1, origin(&s1).1, "{s1} -> {s2}");
  assert_eq!(s2["zoom"], s0["zoom"]);
  c.ok(json!({"cmd": "wait_idle"}));
  let stats = c.ok(json!({"cmd": "stats", "reset": true}));
  assert_eq!(stats["inputs"], 2, "{stats}");
  assert_eq!(stats["input_to_present_ms"]["n"], 2, "{stats}");
  assert!(
    stats["frame_ms"]["n"].as_u64().unwrap_or(0) > 0,
    "frames to clear: {stats}"
  );
  let stats = c.ok(json!({"cmd": "stats"}));
  assert_eq!(stats["frame_ms"]["n"], 0, "reset cleared the samples: {stats}");
  assert_eq!(stats["inputs"], 0, "{stats}");
  assert_eq!(stats["input_to_present_ms"]["n"], 0, "{stats}");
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

fn state(c: &mut Client) -> Value {
  c.ok(json!({"cmd": "state"}))
}

/// The page point under canvas pixel `at` in `state`.
fn page_at(state: &Value, at: (f64, f64)) -> (f64, f64) {
  let k = px_per_pt(state);
  let (x, y) = origin(state);
  (x + at.0 / k, y + at.1 / k)
}

fn zoom(state: &Value) -> f64 {
  state["zoom"].as_f64().unwrap()
}

/// Polls `state` every 10 ms until the view stops animating; every state seen with the time since the first poll.
fn until_still(c: &mut Client) -> Vec<(Duration, Value)> {
  let started = Instant::now();
  let mut seen = Vec::new();
  loop {
    let s = state(c);
    let still = s["animating"] == false;
    seen.push((started.elapsed(), s));
    if still {
      return seen;
    }
    assert!(
      started.elapsed() < Duration::from_secs(10),
      "still animating: {:?}",
      seen.last()
    );
    std::thread::sleep(Duration::from_millis(10));
  }
}

/// Every stroke in the store by id, with its first point in page points.
fn stroke_starts(notebook: &Path) -> Vec<(oxnote_core::StrokeId, (f32, f32))> {
  let store = Store::open(FsStorage::new(notebook), Uuid::new_v4()).unwrap();
  let mut out = Vec::new();
  for page in store.notebook().pages() {
    for b in &page.blocks {
      if let oxnote_core::BlockContent::Ink(ink) = &b.content {
        for s in &ink.strokes {
          if let Some(p) = s.points.first() {
            out.push((s.id, (b.position.x + p.x, b.position.y + p.y)));
          }
        }
      }
    }
  }
  out
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn notched_ctrl_wheel_zooms_smoothly() {
  let (_dir, notebook, before, app, mut c) = open_fixture("notch");
  let at = (400.0, 300.0);
  let s0 = state(&mut c);
  c.ok(json!({"cmd": "wheel", "x": at.0, "y": at.1, "dy": 3, "unit": "lines", "ctrl": true}));
  let s1 = state(&mut c);
  assert_eq!(s1["animating"], true, "{s1}");
  let s2 = until_still(&mut c).pop().unwrap().1;
  assert!((zoom(&s2) - 1.2).abs() < 1e-3, "{s2}");
  // the window's zoom readout follows the animation to its end (not only at the next unrelated repaint)
  let started = Instant::now();
  loop {
    let s = state(&mut c);
    if s["shown_zoom"] == s2["zoom"] {
      break;
    }
    assert!(started.elapsed() < Duration::from_millis(500), "the readout shows {s}");
    std::thread::sleep(Duration::from_millis(10));
  }
  let (p0, p2) = (page_at(&s0, at), page_at(&s2, at));
  assert!(
    (p0.0 - p2.0).abs() < 0.5 && (p0.1 - p2.1).abs() < 0.5,
    "the point under the wheel stays: {s0} -> {s2}"
  );
  assert_eq!(quit(app, c, &notebook), before);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn precise_ctrl_wheel_is_direct() {
  let (_dir, notebook, before, app, mut c) = open_fixture("precise");
  c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": 40, "unit": "pixels", "ctrl": true}));
  let s = state(&mut c);
  assert_eq!(s["animating"], false, "{s}");
  let want = (40.0 / f64::from(oxnote_canvas::nav::ZOOM_PX)).exp();
  assert!((zoom(&s) - want).abs() < 1e-3, "{s}, want {want}");
  assert_eq!(quit(app, c, &notebook), before);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn scroll_stops_at_the_bounds() {
  let (_dir, notebook, before, app, mut c) = open_fixture("bounds");
  let wheel = |dy: i32| json!({"cmd": "wheel", "x": 400, "y": 300, "dy": dy, "unit": "lines"});
  for _ in 0..50 {
    c.ok(wheel(3));
  }
  let top = until_still(&mut c).pop().unwrap().1;
  assert!((origin(&top).1 + 24.0).abs() < 0.01, "{top}");
  // 50 notches scroll about 4500 pt, far past the bottom bound; each request waits for a readback paint
  for _ in 0..50 {
    c.ok(wheel(-3));
  }
  let s = until_still(&mut c).pop().unwrap().1;
  let content = &s["content"];
  let bottom = content[1].as_f64().unwrap() + content[3].as_f64().unwrap();
  // one viewport past the content: its bottom edge at the top of the view
  let want = bottom;
  assert!((origin(&s).1 - want).abs() < 1.0, "{s}, want {want}");
  assert_eq!(quit(app, c, &notebook), before);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_wheel_notch_glides_and_then_rests() {
  let (_dir, notebook, before, app, mut c) = open_fixture("glide");
  let notch = |dy: i32| json!({"cmd": "wheel", "x": 400, "y": 300, "dy": dy, "unit": "lines"});
  let s0 = state(&mut c);
  let y0 = origin(&s0).1;
  let full = 120.0 / px_per_pt(&s0);
  c.ok(json!({"cmd": "stats", "reset": true}));
  c.ok(notch(-3));
  let seen = until_still(&mut c);
  let ys: Vec<f64> = seen.iter().map(|(_, s)| origin(s).1 - y0).collect();
  assert!(ys.windows(2).all(|w| w[1] >= w[0]), "{ys:?}");
  assert!(
    ys.iter().any(|y| *y > 0.1 * full && *y < 0.9 * full),
    "on the way: {ys:?}"
  );
  assert!((ys.last().unwrap() - full).abs() < 0.01, "{ys:?}, want {full}");
  let frames = c.ok(json!({"cmd": "stats", "reset": true}))["frame_ms"]["n"]
    .as_u64()
    .unwrap();
  // a slow CI machine draws only two in the 250 ms
  assert!(frames >= 2, "{frames} frames for a glide");
  // on a busy machine the last frame can still come late
  let rests = (0..10).any(|_| {
    c.ok(json!({"cmd": "stats", "reset": true}));
    std::thread::sleep(Duration::from_millis(300));
    c.ok(json!({"cmd": "stats"}))["frame_ms"]["n"] == 0
  });
  assert!(rests, "frames go on after the end");

  // a finer delta is not eased
  let y = origin(&state(&mut c)).1;
  c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": -1, "unit": "lines"}));
  let s = state(&mut c);
  assert_eq!(s["animating"], false, "{s}");
  assert!((origin(&s).1 - y - full / 3.0).abs() < 0.01, "{s}");

  // the page stays where it is under a pen that is down
  std::thread::sleep(Duration::from_millis(150));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(notch(-3));
  c.ok(pointer("pen", "down", &[(400.0, 300.0)], json!({"px": true})));
  let held = state(&mut c);
  assert_eq!(held["animating"], false, "the contact stops the glide: {held}");
  c.ok(notch(-3));
  let s = state(&mut c);
  assert_eq!(s["animating"], false, "{s}");
  assert_eq!(origin(&s), origin(&held));
  c.ok(pointer("pen", "move", &[(440.0, 320.0)], json!({"px": true})));
  c.ok(pointer("pen", "up", &[(440.0, 320.0)], json!({"px": true})));
  assert_eq!(quit(app, c, &notebook), before + 1);
}

/// A touch drag in canvas pixels from the canvas centre upwards by 300 px over 100 ms (t_ms 1000 to 1100, samples
/// 8 ms apart), then the lift; the state right after the last move.
fn touch_fling(c: &mut Client) -> Value {
  let s = state(c);
  let (cx, cy) = (
    s["size_px"][0].as_f64().unwrap() / 2.0,
    s["size_px"][1].as_f64().unwrap() / 2.0,
  );
  let touch = |phase: &str, t: f64| {
    let y = cy - 3.0 * (t - 1000.0);
    json!({"cmd": "pointer", "kind": "touch", "phase": phase, "px": true,
      "samples": [{"x": cx, "y": y, "t_ms": t}]})
  };
  c.ok(touch("down", 1000.0));
  for i in 1..=12 {
    let moved = c.ok(touch("move", 1000.0 + 8.0 * f64::from(i)));
    assert_eq!(moved["route"], "view", "{moved}");
  }
  c.ok(touch("move", 1100.0));
  let dragged = state(c);
  c.ok(touch("up", 1100.0));
  dragged
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn touch_fling_glides_and_stops() {
  let (_dir, notebook, before, app, mut c) = open_fixture("fling");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  let dragged = touch_fling(&mut c);
  let up = state(&mut c);
  assert_eq!(up["animating"], true, "{up}");
  let seen = until_still(&mut c);
  let mut last = origin(&up).1;
  let mut moved_until = Duration::ZERO;
  for (t, s) in &seen {
    let y = origin(s).1;
    assert!(y >= last, "the fling only moves on: {last} -> {s}");
    if y > last {
      moved_until = *t;
    }
    last = y;
  }
  assert!(moved_until >= Duration::from_millis(100), "moved until {moved_until:?}");
  let end = seen.last().unwrap().1.clone();
  std::thread::sleep(Duration::from_millis(50));
  assert_eq!(origin(&state(&mut c)), origin(&end), "it stopped");
  assert!(origin(&end).1 > origin(&dragged).1, "{dragged} -> {end}");
  assert_eq!(quit(app, c, &notebook), before + 1);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn pen_during_fling_draws_at_contact() {
  let dir = TempDir::new("fling-pen");
  let notebook = fixture_notebook(&dir);
  let before = strokes(&notebook);
  let fixture_ids: Vec<_> = stroke_starts(&notebook).into_iter().map(|(id, _)| id).collect();
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  touch_fling(&mut c);
  let up = state(&mut c);
  assert_eq!(up["animating"], true, "{up}");
  std::thread::sleep(Duration::from_millis(30));
  let at = (500.0, 400.0);
  let px = json!({"px": true});
  c.ok(pointer("pen", "down", &[at], px.clone()));
  let down = state(&mut c);
  assert_eq!(down["animating"], false, "{down}");
  c.ok(pointer("pen", "move", &[(at.0 + 20.0, at.1 + 10.0)], px.clone()));
  c.ok(pointer("pen", "move", &[(at.0 + 40.0, at.1 + 20.0)], px.clone()));
  c.ok(pointer("pen", "up", &[], px));
  std::thread::sleep(Duration::from_millis(200));
  let later = state(&mut c);
  let ((x0, y0), (x1, y1)) = (origin(&down), origin(&later));
  assert!((x0 - x1).abs() < 0.01 && (y0 - y1).abs() < 0.01, "{down} -> {later}");
  let want = page_at(&down, (f64::from(at.0), f64::from(at.1)));
  assert_eq!(quit(app, c, &notebook), before + 2);
  let new: Vec<_> = stroke_starts(&notebook)
    .into_iter()
    .filter(|(id, _)| !fixture_ids.contains(id))
    .map(|(_, p)| p)
    .filter(|p| (p.0 - 300.0).abs() > 0.5 || (p.1 - 300.0).abs() > 0.5)
    .collect();
  assert_eq!(new.len(), 1, "{new:?}");
  let got = new[0];
  assert!(
    (f64::from(got.0) - want.0).abs() < 0.5 && (f64::from(got.1) - want.1).abs() < 0.5,
    "first point {got:?}, want {want:?}"
  );
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn cancelled_touch_pan_does_not_fling() {
  let (_dir, notebook, before, app, mut c) = open_fixture("fling-cancel");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  for samples in [json!([{"x": 500, "y": 100, "t_ms": 1100}]), json!([])] {
    c.ok(json!({"cmd": "stats", "reset": true}));
    let s = state(&mut c);
    let (cx, cy) = (
      s["size_px"][0].as_f64().unwrap() / 2.0,
      s["size_px"][1].as_f64().unwrap() / 2.0,
    );
    let touch = |phase: &str, t: f64| {
      json!({"cmd": "pointer", "kind": "touch", "phase": phase, "px": true,
        "samples": [{"x": cx, "y": cy - 3.0 * (t - 1000.0), "t_ms": t}]})
    };
    c.ok(touch("down", 1000.0));
    for i in 1..=12 {
      c.ok(touch("move", 1000.0 + 8.0 * f64::from(i)));
    }
    let cancel = json!({"cmd": "pointer", "kind": "touch", "phase": "cancel", "px": true, "samples": samples});
    c.ok(cancel);
    let after = state(&mut c);
    assert_eq!(after["animating"], false, "a cancel never flings: {after}");
    c.ok(json!({"cmd": "wait_idle"}));
    let stats = c.ok(json!({"cmd": "stats"}));
    assert_eq!(stats["inputs"], 12, "one input per touch move: {stats}");
  }
  assert_eq!(quit(app, c, &notebook), before + 1);
}

/// Notebook holding the small fixture pages plus a synthetic ink page with `large_strokes` strokes; returns the
/// notebook path and the synthetic page's index.
fn latency_notebook(dir: &Path, large_strokes: usize) -> (PathBuf, usize) {
  let out = dir.join("latency.oxnote");
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
  let mut import = oxnote_import_one::import_path(&source).unwrap();
  let large_index = import.notebook.pages().count();
  import.notebook.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Synthetic".into(),
    color: None,
    pages: vec![ink_page(large_strokes)],
  }));
  let device = Uuid::parse_str(DEVICE).unwrap();
  let mut store = Store::create(FsStorage::new(&out), import.notebook.id, device).unwrap();
  for asset in import.notebook.assets.values() {
    if let Some(data) = import.assets.get(&asset.hash) {
      store.put_asset(data).unwrap();
    }
  }
  store.apply(into_ops(import.notebook), 0).unwrap();
  (out, large_index)
}

enum Scenario {
  Write { strokes: usize, samples: usize },
  Lasso { count: usize, samples: usize },
  Drag { count: usize, samples: usize },
}

/// Offset in pt of drag `i`: alternating, so the selection stays near the lasso.
fn drag_step(i: usize) -> (f32, f32) {
  if i.is_multiple_of(2) {
    (30.0, 15.0)
  } else {
    (-24.0, -12.0)
  }
}

/// Net offset of `count` drags.
fn drag_offset(count: usize) -> (f32, f32) {
  (0..count)
    .map(drag_step)
    .fold((0.0, 0.0), |a, d| (a.0 + d.0, a.1 + d.1))
}

fn median(values: &mut [f64]) -> f64 {
  values.sort_by(f64::total_cmp);
  let i = (values.len()).div_ceil(2).saturating_sub(1);
  values[i]
}

/// Sends one gesture with each move sample waiting for `wait_idle` (so every sample is painted once, no coalescing)
/// and returns `(p50, p95)` of `input_to_present_ms` over the move samples only (`stats` after the moves, before `up`).
fn measure_gesture(c: &mut Client, start: (f32, f32), moves: &[(f32, f32)]) -> (f64, f64) {
  c.ok(pen("down", &[start]));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "stats", "reset": true}));
  for &p in moves {
    c.ok(pen("move", &[p]));
    c.ok(json!({"cmd": "wait_idle"}));
  }
  let stats = c.ok(json!({"cmd": "stats", "reset": true}));
  c.ok(pen("up", &[]));
  c.ok(json!({"cmd": "wait_idle"}));
  let input = &stats["input_to_present_ms"];
  assert_eq!(
    input["n"].as_u64(),
    Some(moves.len() as u64),
    "every move sample is painted once: {stats}"
  );
  (input["p50"].as_f64().unwrap(), input["p95"].as_f64().unwrap())
}

/// Runs `scenario` over the automation channel and returns input-to-present latency in ms over painted move samples:
/// the median over its gestures of each gesture's p50 and p95 (`stats` cannot pool samples without the downs and ups).
/// `Drag` needs a selection under (360, 270) pt, as `Lasso` leaves it; it moves that selection by `drag_offset`.
fn measure(c: &mut Client, scenario: Scenario) -> (f64, f64) {
  let (mut p50s, mut p95s) = (Vec::new(), Vec::new());
  match scenario {
    Scenario::Write { strokes, samples } => {
      c.ok(json!({"cmd": "tool", "name": "pen"}));
      c.ok(json!({"cmd": "wait_idle"}));
      let s = state(c);
      let (ox, oy) = origin(&s);
      for i in 0..strokes {
        let x0 = ox as f32 + 120.0;
        let y0 = oy as f32 + 120.0 + (i % 10) as f32 * 24.0;
        let moves: Vec<(f32, f32)> = (1..=samples)
          .map(|k| (x0 + 8.0 * k as f32, y0 + 4.0 * (k as f32 * 0.4).sin()))
          .collect();
        let (p50, p95) = measure_gesture(c, (x0, y0), &moves);
        p50s.push(p50);
        p95s.push(p95);
      }
    }
    Scenario::Lasso { count, samples } => {
      c.ok(json!({"cmd": "tool", "name": "lasso"}));
      c.ok(json!({"cmd": "wait_idle"}));
      let (cx, cy, rx, ry) = (360.0_f32, 270.0_f32, 260.0_f32, 200.0_f32);
      for _ in 0..count {
        // clear any selection outside all synthetic strokes so the next down starts a lasso, not a drag
        c.ok(pen("down", &[(-15.0, -15.0)]));
        c.ok(pen("up", &[]));
        c.ok(json!({"cmd": "wait_idle"}));
        let start = (cx + rx, cy);
        let moves: Vec<(f32, f32)> = (1..=samples)
          .map(|k| {
            let a = std::f32::consts::TAU * k as f32 / samples as f32;
            (cx + rx * a.cos(), cy + ry * a.sin())
          })
          .collect();
        let (p50, p95) = measure_gesture(c, start, &moves);
        p50s.push(p50);
        p95s.push(p95);
      }
    }
    Scenario::Drag { count, samples } => {
      let (mut cx, mut cy) = (360.0_f32, 270.0_f32);
      for i in 0..count {
        let (dx, dy) = drag_step(i);
        let moves: Vec<(f32, f32)> = (1..=samples)
          .map(|k| {
            let f = k as f32 / samples as f32;
            (cx + dx * f, cy + dy * f)
          })
          .collect();
        let (p50, p95) = measure_gesture(c, (cx, cy), &moves);
        p50s.push(p50);
        p95s.push(p95);
        cx += dx;
        cy += dy;
      }
    }
  }
  (median(&mut p50s), median(&mut p95s))
}

struct LatencyResult {
  small_write: (f64, f64),
  large_write: (f64, f64),
  large_lasso: (f64, f64),
  large_drag: (f64, f64),
}

impl LatencyResult {
  fn print(&self, name: &str, large_strokes: usize, host: &str) {
    println!(
      "latency ({name}, {large_strokes} strokes, host {host}):\n  \
       small write: p50 {:.2} ms, p95 {:.2} ms\n  \
       large write: p50 {:.2} ms, p95 {:.2} ms\n  \
       large lasso: p50 {:.2} ms, p95 {:.2} ms\n  \
       large drag:  p50 {:.2} ms, p95 {:.2} ms",
      self.small_write.0,
      self.small_write.1,
      self.large_write.0,
      self.large_write.1,
      self.large_lasso.0,
      self.large_lasso.1,
      self.large_drag.0,
      self.large_drag.1,
    );
  }
}

fn run_latency(name: &str, large_strokes: usize, write_strokes: usize, lassos: usize, drags: usize) -> LatencyResult {
  let dir = TempDir::new(name);
  let (notebook, large_index) = latency_notebook(&dir, large_strokes);
  let before_starts: HashMap<StrokeId, (f32, f32)> = stroke_starts(&notebook).into_iter().collect();

  let mut app = App::start(&dir);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert!((zoom(&state(&mut c)) - 1.0).abs() < 1e-3, "small page at 100 %");

  let host = c.ok(json!({"cmd": "stats"}))["host"]
    .as_str()
    .unwrap_or("unknown")
    .to_string();
  let small_write = measure(
    &mut c,
    Scenario::Write {
      strokes: write_strokes,
      samples: 30,
    },
  );

  c.ok(json!({"cmd": "page", "index": large_index}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert!((zoom(&state(&mut c)) - 1.0).abs() < 1e-3, "large page at 100 %");

  let large_write = measure(
    &mut c,
    Scenario::Write {
      strokes: write_strokes,
      samples: 30,
    },
  );
  let large_lasso = measure(
    &mut c,
    Scenario::Lasso {
      count: lassos,
      samples: 30,
    },
  );
  let large_drag = measure(
    &mut c,
    Scenario::Drag {
      count: drags,
      samples: 30,
    },
  );

  let result = LatencyResult {
    small_write,
    large_write,
    large_lasso,
    large_drag,
  };
  result.print(name, large_strokes, &host);

  stop(app, c);
  let after = stroke_starts(&notebook);
  assert_eq!(after.len(), before_starts.len() + 2 * write_strokes);
  // every drag must have moved the selection: an existing stroke either stayed or moved by the net offset of all drags
  let (nx, ny) = drag_offset(drags);
  let mut moved = 0;
  for (id, p) in &after {
    let Some(b) = before_starts.get(id) else { continue };
    let (dx, dy) = (p.0 - b.0, p.1 - b.1);
    if dx.abs() > 0.05 || dy.abs() > 0.05 {
      assert!(
        (dx - nx).abs() < 0.05 && (dy - ny).abs() < 0.05,
        "stroke moved by ({dx}, {dy}), not by the net drag offset ({nx}, {ny})"
      );
      moved += 1;
    }
  }
  assert!(moved > 0, "lasso and drag moved existing strokes");

  result
}

/// Middle of the picture on both pages of the budgets, in points.
const PICTURE_AT: (f32, f32) = (310.0, 150.0);

/// The fixture with two pages of ink over a PDF page and a picture behind its own, for [`host_actions`]: a small one,
/// then one with 2,000 strokes. Gives the index of the small one.
fn host_budget_notebook(dir: &Path) -> (PathBuf, usize) {
  use oxnote_core::{Block, ImageContent, PdfDocument, PdfPageContent, Point, Size};
  let out = dir.join("host-budgets.oxnote");
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
  let mut import = oxnote_import_one::import_path(&source).unwrap();
  let first = import.notebook.pages().count();
  let mut add = |bytes: Vec<u8>, mime: &str| {
    let hash = import.assets.put(bytes.clone());
    import.notebook.add_asset(hash, bytes.len() as u64, mime.into(), None)
  };
  let doc = PdfDocument::new(add(oxnote_pdf::testpdf::lecture_v1(), "application/pdf"), 2);
  let img = image::RgbaImage::from_pixel(64, 64, image::Rgba([220, 220, 220, 255]));
  let mut png = std::io::Cursor::new(Vec::new());
  img.write_to(&mut png, image::ImageFormat::Png).unwrap();
  let picture = add(png.into_inner(), "image/png");
  let page = |ink: usize| {
    let mut page = ink_page(ink);
    let pdf = PdfPageContent {
      page: doc.page_ref(0).unwrap(),
      size: Some(Size::new(595.0, 842.0)),
      preview: None,
      text: None,
    };
    let below = Block::new(Point::new(0.0, 80.0), BlockContent::PdfPage(pdf));
    page.blocks.insert(0, below);
    let picture = ImageContent {
      asset: Some(picture),
      size: Some(Size::new(100.0, 60.0)),
      ..Default::default()
    };
    let at = Point::new(PICTURE_AT.0 - 50.0, PICTURE_AT.1 - 30.0);
    page.blocks.push(Block::new(at, BlockContent::Image(picture)));
    page
  };
  let pages = vec![page(20), page(2_000)];
  import.notebook.documents.push(doc);
  import.notebook.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Synthetic".into(),
    color: None,
    pages,
  }));

  let device = Uuid::parse_str(DEVICE).unwrap();
  let mut store = Store::create(FsStorage::new(&out), import.notebook.id, device).unwrap();
  for asset in import.notebook.assets.values() {
    if let Some(data) = import.assets.get(&asset.hash) {
      store.put_asset(data).unwrap();
    }
  }
  store.apply(into_ops(import.notebook), 0).unwrap();
  (out, first)
}

/// What one action cost on the host.
#[derive(Clone, Copy, Debug, Default)]
struct Cost {
  frames: u64,
  /// Of them drew the whole page, and a part of it.
  redraws: u64,
  patches: u64,
  prepares: u64,
  /// Of ink and shapes, sent because the page was prepared again.
  geometry_kib: u64,
  /// The most a frame sent of tiles and pictures.
  upload_kib: u64,
  /// Frames after the action was over.
  at_rest: u64,
}

impl Cost {
  const NAMES: [&str; 7] = [
    "frames",
    "redraws",
    "patches",
    "prepares",
    "geometry_kib",
    "upload_kib",
    "at_rest",
  ];

  fn values(&self) -> [u64; 7] {
    let c = self;
    [
      c.frames,
      c.redraws,
      c.patches,
      c.prepares,
      c.geometry_kib,
      c.upload_kib,
      c.at_rest,
    ]
  }
}

/// Runs `action` until the app is idle, which it has to stay.
fn cost(c: &mut Client, action: impl FnOnce(&mut Client)) -> Cost {
  let read = |c: &mut Client, reset: bool| c.ok(json!({"cmd": "stats", "reset": reset}));
  c.ok(json!({"cmd": "wait_idle"}));
  let before = read(c, true);
  action(c);
  c.ok(json!({"cmd": "wait_idle"}));
  let after = read(c, false);
  std::thread::sleep(Duration::from_millis(60));
  let rest = read(c, false);
  let at_rest = rest["frame_ms"]["n"].as_u64().unwrap() - after["frame_ms"]["n"].as_u64().unwrap();
  let since = |name: &str| after[name].as_u64().unwrap() - before[name].as_u64().unwrap();
  Cost {
    frames: after["frame_ms"]["n"].as_u64().unwrap(),
    redraws: since("page_renders"),
    patches: since("page_patches"),
    prepares: since("prepares"),
    geometry_kib: since("geometry_bytes") / 1024,
    upload_kib: after["upload_bytes_max"].as_u64().unwrap() / 1024,
    at_rest,
  }
}

/// Each on the settled frame of the one before, so that the number of frames does not depend on the machine.
fn one_by_one(c: &mut Client, requests: impl IntoIterator<Item = Value>) {
  for r in requests {
    c.ok(r);
    c.ok(json!({"cmd": "wait_idle"}));
  }
}

/// Work budgets of the readback host (M19-6): what the app around the canvas does for each action, on a small page and
/// on one with much ink, a PDF page and a picture. `oxnote-canvas/tests/budgets.rs` has the canvas on every kind of page
/// and `latency_full` the times.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn each_action_stays_within_its_work_budget() {
  let dir = TempDir::new("host-budgets");
  let (notebook, first) = host_budget_notebook(&dir);
  let before = strokes(&notebook);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let mut over = String::new();
  for (label, index, coarse_kib) in [("small", first, 192), ("large", first + 1, 7 * 1024)] {
    for (name, most, cost) in host_actions(&mut c, index, coarse_kib) {
      println!("{label:6} {name:24} {cost:?}");
      if cost.frames == 0 || (most.redraws > 0 && cost.redraws == 0) {
        over += &format!("  {label} {name}: did nothing, {cost:?}\n");
      }
      // the window may draw itself again late on a slow machine: such frames do no work of the page
      let most = Cost {
        frames: most.frames + 2,
        at_rest: 1,
        ..most
      };
      for ((what, n), most) in Cost::NAMES.iter().zip(cost.values()).zip(most.values()) {
        if n > most {
          over += &format!("  {label} {name}: {what} {n}, budget {most}\n");
        }
      }
    }
  }
  stop(app, c);
  assert!(over.is_empty(), "over budget:\n{over}");
  assert!(strokes(&notebook) > before, "strokes were committed");
}

/// Text is typed as a prepared page arrives, before the frame that shows it, and the page is asked for once more.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn text_typed_as_a_page_arrives_stays_on_screen() {
  let dir = TempDir::new("typed-on-arrival");
  let (notebook, first) = host_budget_notebook(&dir);
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "page", "index": first}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  let before = c.ok(json!({"cmd": "stats"}));
  c.ok(json!({"cmd": "type", "x": 365.0, "y": 316.0, "text": "over ink", "on_arrival": true}));
  c.ok(json!({"cmd": "wait_idle"}));
  let after = c.ok(json!({"cmd": "stats"}));
  let since = |name: &str| after[name].as_u64().unwrap() - before[name].as_u64().unwrap();
  assert_eq!(since("prepares"), 2);
  assert_eq!(since("frames_without_box"), 0);
  stop(app, c);
}

/// The strokes of a page are made ready for the eraser bit by bit, without any input, and a touch before that erases
/// (M19-10).
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_eraser_does_not_wait_for_the_strokes_of_a_page() {
  let dir = TempDir::new("first-touch");
  let (notebook, large) = latency_notebook(&dir, 20_000);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let before = strokes(&notebook);
  let waiting = |c: &mut Client| c.ok(json!({"cmd": "state"}))["hits_waiting"].as_bool().unwrap();
  let steps = |c: &mut Client| c.ok(json!({"cmd": "state"}))["hits_steps"].as_u64().unwrap();
  let until_ready = |c: &mut Client| {
    let start = Instant::now();
    while waiting(c) {
      assert!(start.elapsed() < Duration::from_secs(60), "it goes on by itself");
      std::thread::sleep(Duration::from_millis(5));
    }
  };
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "page", "index": large}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(!waiting(&mut c), "writing needs none of it");
  assert_eq!(steps(&mut c), 0);
  c.ok(json!({"cmd": "tool", "name": "eraser"}));
  c.ok(pointer("mouse", "down", &[(200.0, 200.0)], json!({})));
  // a stroke has the thread to itself, however long it takes
  let before_stroke = steps(&mut c);
  std::thread::sleep(Duration::from_millis(300));
  assert!(waiting(&mut c));
  for i in 0..60 {
    let at = (200.0 + (i % 20) as f32 * 30.0, 200.0 + (i / 20) as f32 * 150.0);
    c.ok(pointer("mouse", "move", &[at], json!({})));
  }
  assert_eq!(steps(&mut c), before_stroke);
  c.ok(pointer("mouse", "up", &[], json!({})));
  until_ready(&mut c);
  // 1 ms each
  let took = steps(&mut c);
  assert!(took >= 10, "{took} steps");
  // another page and back: the tool is still chosen
  c.ok(json!({"cmd": "page", "index": 0}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "page", "index": large}));
  c.ok(json!({"cmd": "wait_idle"}));
  until_ready(&mut c);
  let after = quit(app, c, &notebook);
  assert!(after < before, "{after} of {before} strokes left");
}

/// Strokes brought back all over the page are on top until a page with them at their places is there. That one waits for
/// a pause: a longer frame may not come while undo is held or a pointer is down (M10-21).
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_page_for_strokes_brought_back_waits_for_a_pause() {
  const APART: usize = 12;
  let dir = TempDir::new("places");
  let (notebook, _) = latency_notebook(&dir, 100);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let prepares = |c: &mut Client| c.ok(json!({"cmd": "stats"}))["prepares"].as_u64().unwrap();
  let waits = |c: &mut Client| state(c)["for_pause"].as_bool().unwrap();
  let key = |c: &mut Client, keys: &str| {
    c.ok(json!({"cmd": "key", "keys": keys}));
  };
  let page = |c: &mut Client, index: usize| {
    c.ok(json!({"cmd": "page", "index": index}));
    c.ok(json!({"cmd": "wait_idle"}));
  };
  let y = |i: usize| 200.0 + i as f32 * 12.0;
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  for i in 0..2 * APART {
    c.ok(pen("down", &[(200.0, y(i))]));
    c.ok(pen("move", &[(240.0, y(i))]));
    c.ok(pen("up", &[]));
  }
  c.ok(json!({"cmd": "tool", "name": "eraser"}));
  for i in 0..APART {
    c.ok(pen("down", &[(220.0, y(2 * i))]));
    c.ok(pen("up", &[]));
  }
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  c.ok(json!({"cmd": "wait_idle"}));
  // prepared without them
  page(&mut c, 1);
  page(&mut c, 0);
  assert!(!waits(&mut c));

  // a pointer rests on the page: no frame comes, but it may move at any time
  let middle = |phase: &str| pointer("mouse", phase, &[(300.0, 300.0)], json!({"button": "middle"}));
  let before = prepares(&mut c);
  c.ok(middle("down"));
  for _ in 0..APART {
    key(&mut c, "ctrl-z");
  }
  std::thread::sleep(Duration::from_millis(500));
  assert!(
    waits(&mut c),
    "the strokes are at more places than the page draws them at"
  );
  assert_eq!(prepares(&mut c), before, "while a pointer is down");
  c.ok(middle("up"));
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(!waits(&mut c));
  assert_eq!(prepares(&mut c), before + 1, "in the pause, once");

  // undo and redo one after the other; a machine that stalls the test makes a pause of its own
  let held = (0..5).any(|_| {
    for _ in 0..APART {
      key(&mut c, "ctrl-y");
    }
    c.ok(json!({"cmd": "wait_idle"}));
    page(&mut c, 1);
    page(&mut c, 0);
    let before = prepares(&mut c);
    let (mut last, mut longest) = (Instant::now(), Duration::ZERO);
    for i in 0..5 * APART {
      let keys = if (i / APART).is_multiple_of(2) {
        "ctrl-z"
      } else {
        "ctrl-y"
      };
      c.post(&json!({"cmd": "key", "keys": keys})).unwrap();
      std::thread::sleep(Duration::from_millis(12));
      longest = longest.max(last.elapsed());
      last = Instant::now();
    }
    c.answers(5 * APART);
    last = Instant::now();
    let during = prepares(&mut c) - before;
    let steady = longest.max(last.elapsed()) < Duration::from_millis(90);
    let waiting = waits(&mut c);
    c.ok(json!({"cmd": "wait_idle"}));
    let after = prepares(&mut c) - before;
    if steady {
      assert!(waiting);
      assert_eq!(during, 0, "while undo is held");
      assert_eq!(after, 1, "in the pause, once");
    }
    steady
  });
  if !held {
    eprintln!("the machine was too busy to hold undo without a pause");
  }

  // another page takes the place of the one that was waited for
  for _ in 0..APART {
    key(&mut c, "ctrl-y");
  }
  page(&mut c, 1);
  page(&mut c, 0);
  c.ok(middle("down"));
  for _ in 0..APART {
    key(&mut c, "ctrl-z");
  }
  assert!(waits(&mut c));
  let before = prepares(&mut c);
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(middle("up"));
  c.ok(json!({"cmd": "wait_idle"}));
  std::thread::sleep(Duration::from_millis(300));
  assert!(!waits(&mut c));
  assert_eq!(prepares(&mut c), before + 1, "only the page that was opened");
  stop(app, c);
}

/// The actions on page `index`, whose ink has `coarse_kib`, with their budgets and costs.
fn host_actions(c: &mut Client, index: usize, coarse_kib: u64) -> Vec<(String, Cost, Cost)> {
  let mut out = Vec::new();
  let tool = |c: &mut Client, name: &str| {
    c.ok(json!({"cmd": "tool", "name": name}));
  };
  let moves = |n: usize, at: &dyn Fn(f32) -> (f32, f32)| -> Vec<Value> {
    (1..=n).map(|i| pen("move", &[at(i as f32)])).collect()
  };
  // nothing of the page is drawn, sent or prepared
  let none = |frames| Cost {
    frames,
    ..Default::default()
  };
  // a frame shows the page as it is now
  let drawn = |frames, redraws| Cost {
    redraws,
    ..none(frames)
  };
  let mut run = |c: &mut Client, name: &str, most: Cost, action: &mut dyn FnMut(&mut Client)| {
    let cost = cost(c, action);
    out.push((name.to_string(), most, cost));
    cost
  };

  // its tiles and picture arrive in frames of their own; where workers cannot write tiles into textures (host image
  // copy), the frame sends them
  let opened = Cost {
    prepares: 1,
    geometry_kib: coarse_kib,
    upload_kib: 12 * 1024,
    ..drawn(12, 12)
  };
  let open = |c: &mut Client| {
    c.ok(json!({"cmd": "page", "index": index}));
  };
  run(c, "open", opened, &mut |c| open(c));
  // the first thing done on a page that was opened does not prepare it once more
  run(c, "tool", none(3), &mut |c| tool(c, "lasso"));
  let shown = c.ok(json!({"cmd": "stats"}))["memory"].clone();
  for what in ["pdf_cache_bytes", "image_cache_bytes"] {
    assert!(shown[what].as_u64().unwrap() > 0, "{what}: {shown}");
  }
  let s = state(c);
  assert!((zoom(&s) - 1.0).abs() < 1e-3, "at 100 %");
  let corner = |i: usize| s["canvas"][i].as_f64().unwrap() as f32;
  let (x, y) = (corner(0) + 220.0, corner(1) + 180.0);
  for name in ["pen", "pencil", "highlighter", "eraser", "lasso"] {
    tool(c, name);
    c.ok(json!({"cmd": "hover", "x": x, "y": y}));
    run(c, &format!("hover {name}"), none(3), &mut |c| {
      one_by_one(
        c,
        (1..=3).map(|i| json!({"cmd": "hover", "x": x + i as f32 * 8.0, "y": y + (i % 2) as f32 * 6.0})),
      )
    });
  }

  // only the text box is laid out
  let typed = run(c, "type", drawn(6, 4), &mut |c| {
    c.ok(json!({"cmd": "type", "x": 420.0, "y": 140.0, "text": "budget"}));
  });
  assert!(typed.redraws > 0, "the text was shown: {typed:?}");

  // a stroke held still snaps by a timer, on a slow machine only at the lift
  let snapped = Cost {
    patches: 1,
    ..drawn(2, 1)
  };
  for (name, y, lift) in [("pen", 220.0, drawn(2, 1)), ("highlighter", 260.0, snapped)] {
    tool(c, name);
    // the first one starts a new layer
    pen_stroke(c, json!({}));
    c.ok(json!({"cmd": "wait_idle"}));
    c.ok(pen("down", &[(160.0, y)]));
    // two more than moves, for that timer
    let patches = if name == "pen" { 0 } else { 7 };
    let write = Cost { patches, ..none(7) };
    let wrote = run(c, &format!("{name} write"), write, &mut |c| {
      one_by_one(c, moves(5, &|i| (160.0 + i * 20.0, y)))
    });
    assert!(wrote.frames > 0, "the stroke was shown: {wrote:?}");
    run(c, &format!("{name} lift"), lift, &mut |c| {
      c.ok(pen("up", &[]));
    });
  }

  tool(c, "eraser");
  run(c, "erase", drawn(7, 2), &mut |c| {
    c.ok(pen("down", &[(200.0, 205.0)]));
    one_by_one(c, moves(4, &|i| (200.0, 205.0 + i * 6.0)));
    c.ok(pen("up", &[]));
  });
  run(c, "undo", drawn(2, 1), &mut |c| {
    c.ok(json!({"cmd": "key", "keys": "ctrl-z"}));
  });

  // around what is dragged, then its middle
  for (name, at, half) in [
    ("ink", (210.0, 220.0), (80.0, 14.0)),
    ("highlighter", (210.0, 260.0), (80.0, 14.0)),
    ("picture", PICTURE_AT, (62.0, 42.0)),
  ] {
    tool(c, "lasso");
    let around = |i: f32| {
      let a = std::f32::consts::TAU * i / 8.0;
      // wide enough for the corners
      (at.0 + 1.45 * half.0 * a.cos(), at.1 + 1.45 * half.1 * a.sin())
    };
    c.ok(pen("down", &[around(0.0)]));
    run(c, &format!("lasso around {name}"), none(9), &mut |c| {
      one_by_one(c, moves(8, &around));
      c.ok(pen("up", &[]));
    });
    let moved = |i: f32| (at.0 + i * 3.0, at.1 + i * 2.0);
    c.ok(pen("down", &[at]));
    c.ok(pen("move", &[moved(1.0)]));
    let drag = run(c, &format!("drag {name}"), none(4), &mut |c| {
      one_by_one(c, moves(4, &|i| moved(2.0 * i + 1.0)))
    });
    assert!(drag.frames > 0, "{name} was dragged: {drag:?}");
    let dropped = run(c, &format!("drop {name}"), drawn(2, 1), &mut |c| {
      c.ok(pen("up", &[]));
    });
    assert!(dropped.redraws > 0, "{name} was dropped elsewhere: {dropped:?}");
    c.ok(json!({"cmd": "key", "keys": "ctrl-z"}));
  }

  tool(c, "pen");
  for i in 0..6 {
    c.ok(pen("down", &[(160.0, 300.0 + i as f32 * 4.0)]));
    c.ok(pen("move", &[(190.0, 300.0 + i as f32 * 4.0)]));
    c.ok(pen("up", &[]));
  }
  for (name, key) in [("undo burst", "ctrl-z"), ("redo burst", "ctrl-y")] {
    // a frame for each at most
    run(c, name, drawn(6, 6), &mut |c| {
      for _ in 0..6 {
        c.post(&json!({"cmd": "key", "keys": key})).unwrap();
      }
      c.answers(6);
    });
  }

  // however long it moves: only tiles and pictures are sent
  let moving = Cost {
    upload_kib: 12 * 1024,
    ..drawn(400, 400)
  };
  tool(c, "hand");
  let wheel =
    |dy: f32, unit: &str, ctrl: bool| json!({"cmd": "wheel", "x": 400, "y": 300, "dy": dy, "unit": unit, "ctrl": ctrl});
  type Go<'a> = &'a dyn Fn(&mut Client);
  let views: [(&str, Go); 6] = [
    // far enough for sharper tiles
    ("zoom in", &|c| {
      c.ok(wheel(15.0, "lines", true));
    }),
    ("zoom out", &|c| {
      c.ok(wheel(-15.0, "lines", true));
    }),
    ("wheel", &|c| {
      c.ok(wheel(-3.0, "lines", false));
    }),
    ("pan", &|c| {
      mouse_drag(c, -20.0, -30.0, json!({"button": "middle"}));
    }),
    ("fling", &|c| {
      touch_fling(c);
    }),
    ("jump", &|c| {
      c.ok(wheel(-9000.0, "pixels", false));
    }),
  ];
  for (name, go) in views {
    let from = state(c);
    let cost = run(c, name, moving, &mut |c| {
      go(c);
      until_still(c);
    });
    let to = state(c);
    assert!(
      origin(&from) != origin(&to) || zoom(&from) != zoom(&to),
      "{name} moved the view"
    );
    assert!(cost.redraws > 0, "{name}: {cost:?}");
  }

  c.ok(json!({"cmd": "page", "index": 0}));
  let switched = run(c, "switch", opened, &mut |c| open(c));
  assert!(switched.prepares > 0, "{switched:?}");
  out
}

#[test]
#[ignore = "full 20 000-stroke latency run: run by hand or on Windows with --include-ignored --nocapture"]
fn latency_full() {
  let _r = run_latency("full", LARGE_STROKES, 20, 10, 10);
}

#[derive(Default, Debug)]
struct MemorySnapshot {
  rss_bytes: Option<u64>,
  hwm_bytes: Option<u64>,
  private_bytes: Option<u64>,
  store_loaded_pages: u64,
  store_cached_bytes: u64,
  pdf_cache_bytes: u64,
  image_cache_bytes: u64,
  ink_gpu_bytes: u64,
  ink_tile_gpu_bytes: u64,
}

impl MemorySnapshot {
  fn from_value(v: &Value) -> Self {
    Self {
      rss_bytes: v["rss_bytes"].as_u64(),
      hwm_bytes: v["hwm_bytes"].as_u64(),
      private_bytes: v["private_bytes"].as_u64(),
      store_loaded_pages: v["store_loaded_pages"].as_u64().unwrap(),
      store_cached_bytes: v["store_cached_bytes"].as_u64().unwrap(),
      pdf_cache_bytes: v["pdf_cache_bytes"].as_u64().unwrap(),
      image_cache_bytes: v["image_cache_bytes"].as_u64().unwrap(),
      ink_gpu_bytes: v["ink_gpu_bytes"].as_u64().unwrap(),
      ink_tile_gpu_bytes: v["ink_tile_gpu_bytes"].as_u64().unwrap(),
    }
  }

  fn observe(&mut self, v: &Value) {
    let cur = Self::from_value(v);
    let max_opt = |a: Option<u64>, b: Option<u64>| match (a, b) {
      (Some(x), Some(y)) => Some(x.max(y)),
      (x, y) => x.or(y),
    };
    self.rss_bytes = max_opt(self.rss_bytes, cur.rss_bytes);
    self.hwm_bytes = max_opt(self.hwm_bytes, cur.hwm_bytes);
    self.private_bytes = max_opt(self.private_bytes, cur.private_bytes);
    self.store_loaded_pages = self.store_loaded_pages.max(cur.store_loaded_pages);
    self.store_cached_bytes = self.store_cached_bytes.max(cur.store_cached_bytes);
    self.pdf_cache_bytes = self.pdf_cache_bytes.max(cur.pdf_cache_bytes);
    self.image_cache_bytes = self.image_cache_bytes.max(cur.image_cache_bytes);
    self.ink_gpu_bytes = self.ink_gpu_bytes.max(cur.ink_gpu_bytes);
    self.ink_tile_gpu_bytes = self.ink_tile_gpu_bytes.max(cur.ink_tile_gpu_bytes);
  }
}

fn synthetic_memory_notebook(dir: &Path, full: bool) -> PathBuf {
  let out = dir.join(if full { "memory-full.oxnote" } else { "memory-ci.oxnote" });
  let flag = if full {
    "--synthetic-memory-notebook"
  } else {
    "--synthetic-memory-notebook-small"
  };
  let status = Command::new(env!("CARGO_BIN_EXE_oxnote-desktop"))
    .arg(flag)
    .arg(&out)
    .status()
    .unwrap();
  assert!(status.success(), "{flag} failed: {status}");
  out
}

/// A touch fling in canvas pixels at `dy_per_ms` (< 0 drags finger up to scroll down; > 0 scrolls up).
fn touch_fling_dir(c: &mut Client, dy_per_ms: f64, t_base: f64) {
  let s = state(c);
  let (cx, cy) = (
    s["size_px"][0].as_f64().unwrap() / 2.0,
    s["size_px"][1].as_f64().unwrap() / 2.0,
  );
  let touch = |phase: &str, t: f64| {
    let y = cy + dy_per_ms * (t - t_base);
    json!({"cmd": "pointer", "kind": "touch", "phase": phase, "px": true,
      "samples": [{"x": cx, "y": y, "t_ms": t}]})
  };
  c.ok(touch("down", t_base));
  for i in 1..=12 {
    let moved = c.ok(touch("move", t_base + 8.0 * f64::from(i)));
    assert_eq!(moved["route"], "view", "{moved}");
  }
  c.ok(touch("move", t_base + 100.0));
  let dragged = state(c);
  c.ok(touch("up", t_base + 100.0));
  let up = state(c);
  let seen = until_still(c);
  c.ok(json!({"cmd": "wait_idle"}));
  let end = &seen.last().unwrap().1;
  let moved = (origin(end).1 - origin(&dragged).1).abs() > 1.0;
  assert!(
    up["animating"] == true || moved,
    "touch fling did not activate: dragged={dragged} up={up} end={end}"
  );
}

fn mib(bytes: u64) -> f64 {
  bytes as f64 / (1024.0 * 1024.0)
}

fn run_memory_and_scroll(name: &str, full: bool) {
  const MIB: u64 = 1024 * 1024;
  let dir = TempDir::new(name);
  let notebook = synthetic_memory_notebook(&dir, full);
  let expected_pages = if full { 24usize } else { 12usize };
  let huge_page = if full { 18usize } else { 8usize };
  let wheel_steps = if full { 40usize } else { 8usize };

  let mut app = App::start(&dir);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));

  c.ok(json!({"cmd": "wait_idle"}));
  let empty = MemorySnapshot::from_value(&c.ok(json!({"cmd": "stats"}))["memory"]);
  let mut open = || {
    let t0 = Instant::now();
    let opened = c.ok(json!({"cmd": "open", "path": notebook}));
    c.ok(json!({"cmd": "wait_idle"}));
    assert_eq!(opened["pages"].as_u64(), Some(expected_pages as u64), "{opened}");
    t0.elapsed().as_secs_f64() * 1000.0
  };
  let open_ms = open();
  let warm_ms = full.then(open);

  let mut peak = MemorySnapshot::default();
  let mut host = String::new();
  let mut first_pass = None;
  // Revisit the same three ink pages to compare the warmed page cache before and after the walk.
  for (step, idx) in (0..expected_pages).chain(0..3).enumerate() {
    if step > 0 {
      c.ok(json!({"cmd": "page", "index": idx}));
      c.ok(json!({"cmd": "wait_idle"}));
    }
    let st = c.ok(json!({"cmd": "stats"}));
    if step == 0 && full {
      assert_eq!(st["memory"]["store_cache_warm"], true, "expected warm store: {st}");
    }
    if host.is_empty() {
      host = st["host"].as_str().unwrap_or("unknown").to_string();
    }
    peak.observe(&st["memory"]);
    if idx == 2 {
      let m = MemorySnapshot::from_value(&st["memory"]);
      let footprint = (m.store_loaded_pages, m.store_cached_bytes, m.ink_gpu_bytes);
      if let Some(before) = first_pass.replace(footprint) {
        assert_eq!(before, footprint, "page and ink bytes grew after the walk");
      }
    }
  }

  // scroll & fling on the large/huge ink page
  c.ok(json!({"cmd": "page", "index": huge_page}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  let st = c.ok(json!({"cmd": "stats", "reset": true}));
  peak.observe(&st["memory"]);

  let half = wheel_steps / 2;
  for i in 0..wheel_steps {
    let dy = if i < half { -3 } else { 3 };
    c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": dy, "unit": "lines"}));
    c.ok(json!({"cmd": "wait_idle"}));
    peak.observe(&c.ok(json!({"cmd": "stats"}))["memory"]);
  }
  let scroll_stats = c.ok(json!({"cmd": "stats", "reset": true}));
  peak.observe(&scroll_stats["memory"]);
  let scroll_ms = &scroll_stats["frame_ms"];
  assert!(
    scroll_ms["n"].as_u64().unwrap_or(0) > 0,
    "wheel scroll produced frames: {scroll_stats}"
  );

  let flings: &[(f64, f64)] = if full {
    &[(-4.0, 2_000.0), (-4.0, 4_000.0), (4.0, 6_000.0)]
  } else {
    &[(-3.0, 2_000.0)]
  };
  for &(dy_per_ms, t_base) in flings {
    touch_fling_dir(&mut c, dy_per_ms, t_base);
    peak.observe(&c.ok(json!({"cmd": "stats"}))["memory"]);
  }
  let fling_stats = c.ok(json!({"cmd": "stats", "reset": true}));
  peak.observe(&fling_stats["memory"]);
  let steady = MemorySnapshot::from_value(&fling_stats["memory"]);
  let fling_ms = &fling_stats["frame_ms"];
  assert!(
    fling_ms["n"].as_u64().unwrap_or(0) > 0,
    "touch fling produced frames: {fling_stats}"
  );

  // Dense ink can stay in the simplified buffer at 100 %. Exercise full-detail tiles after timing motion.
  let dy = f64::from(oxnote_canvas::nav::ZOOM_PX) * 2.0_f64.ln();
  c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": dy, "unit": "pixels", "ctrl": true}));
  c.ok(json!({"cmd": "wait_idle"}));
  peak.observe(&c.ok(json!({"cmd": "stats"}))["memory"]);

  let fmt_opt_mib = |v: Option<u64>| v.map_or_else(|| "n/a".into(), |b| format!("{:.1} MiB", mib(b)));
  let fmt_ms = |v: &Value| v.as_f64().map_or_else(|| "n/a".into(), |m| format!("{m:.2} ms"));
  println!(
    "memory_and_scroll ({name}, {expected_pages} pages, host {host}):\n  \
     open_to_first_page: {open_ms:.1} ms\n  \
     empty rss {}, warm open {}, peak ink tiles {:.2} MiB\n  \
     peak:   rss {}, hwm {}, private {}, pages {}, store {:.2} MiB, pdf {:.2} MiB, img {:.2} MiB, ink_gpu {:.2} MiB\n  \
     steady: rss {}, hwm {}, private {}, pages {}, store {:.2} MiB, pdf {:.2} MiB, img {:.2} MiB, ink_gpu {:.2} MiB\n  \
     scroll (n={}): p50 {}, p95 {}, p99 {}, max {}\n  \
     fling  (n={}): p50 {}, p95 {}, p99 {}, max {}",
    fmt_opt_mib(empty.rss_bytes),
    fmt_ms(&json!(warm_ms)),
    mib(peak.ink_tile_gpu_bytes),
    fmt_opt_mib(peak.rss_bytes),
    fmt_opt_mib(peak.hwm_bytes),
    fmt_opt_mib(peak.private_bytes),
    peak.store_loaded_pages,
    mib(peak.store_cached_bytes),
    mib(peak.pdf_cache_bytes),
    mib(peak.image_cache_bytes),
    mib(peak.ink_gpu_bytes),
    fmt_opt_mib(steady.rss_bytes),
    fmt_opt_mib(steady.hwm_bytes),
    fmt_opt_mib(steady.private_bytes),
    steady.store_loaded_pages,
    mib(steady.store_cached_bytes),
    mib(steady.pdf_cache_bytes),
    mib(steady.image_cache_bytes),
    mib(steady.ink_gpu_bytes),
    scroll_ms["n"].as_u64().unwrap_or(0),
    fmt_ms(&scroll_ms["p50"]),
    fmt_ms(&scroll_ms["p95"]),
    fmt_ms(&scroll_ms["p99"]),
    fmt_ms(&scroll_ms["max"]),
    fling_ms["n"].as_u64().unwrap_or(0),
    fmt_ms(&fling_ms["p50"]),
    fmt_ms(&fling_ms["p95"]),
    fmt_ms(&fling_ms["p99"]),
    fmt_ms(&fling_ms["max"]),
  );

  assert!(peak.pdf_cache_bytes > 0, "expected nonzero pdf_cache_bytes: {peak:?}");
  assert!(peak.ink_gpu_bytes > 0, "expected nonzero ink_gpu_bytes: {peak:?}");
  assert!(
    peak.image_cache_bytes > 0,
    "expected nonzero image_cache_bytes: {peak:?}"
  );
  assert!(
    peak.store_loaded_pages > 0,
    "expected nonzero store_loaded_pages: {peak:?}"
  );
  if cfg!(any(target_os = "linux", windows)) {
    let rss = steady.rss_bytes.expect("rss_bytes on linux/windows");
    let hwm = steady.hwm_bytes.expect("hwm_bytes on linux/windows");
    assert!(rss > 0 && hwm >= rss, "unexpected steady memory: {steady:?}");
    let delta = peak.rss_bytes.unwrap().saturating_sub(empty.rss_bytes.unwrap());
    // Software rasterizers allocate GPU resources in the process too.
    let limit = if full { 512 } else { 256 };
    assert!(delta <= limit * MIB, "RSS grew by {:.1} MiB: {peak:?}", mib(delta));
  }
  assert!(peak.store_loaded_pages <= 3, "{peak:?}");
  assert!((1..=34 * MIB).contains(&peak.store_cached_bytes), "{peak:?}");
  assert!(peak.image_cache_bytes <= 64 * MIB, "{peak:?}");
  assert!(peak.pdf_cache_bytes <= 96 * MIB, "{peak:?}");
  assert!((1..=24 * MIB).contains(&peak.ink_tile_gpu_bytes), "{peak:?}");
  if let Some(warm_ms) = warm_ms {
    // M14 Task 1 release baseline for this 24-page fixture.
    assert!(warm_ms <= 974.3, "warm open took {warm_ms:.1} ms");
    if !fling_stats["software_adapter"].as_bool().unwrap() {
      for (action, times) in [("scroll", scroll_ms), ("fling", fling_ms)] {
        assert!(times["p99"].as_f64().unwrap() <= 16.7, "{action}: {times}");
      }
    }
  }
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn memory_and_scroll_budget() {
  run_memory_and_scroll("mem-ci", false);
}

#[test]
#[ignore = "full 24-page memory and scroll benchmark: run in release with --include-ignored --nocapture"]
fn memory_and_scroll_full() {
  run_memory_and_scroll("mem-full", true);
}

/// Frame times and memory with a PDF of many pages and on a page without one, as one line of JSON. The PDF is
/// `OXNOTE_BENCH_PDF`; `OXNOTE_APP` runs another build, so two can take turns under the same load.
#[test]
#[ignore = "benchmark: run in release with --include-ignored --nocapture"]
fn pdf_frames_full() {
  use oxnote_editor::{Editor, PdfInsert};
  let dir = TempDir::new("pdf-frames");
  let notebook = dir.join("bench.oxnote");
  let mut nb = oxnote_core::Notebook::new("Bench");
  let (pdf_page, ink) = (oxnote_core::Page::new("PDF"), ink_page(2_000));
  let page_id = pdf_page.id;
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![pdf_page, ink],
  }));
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page_id).unwrap();
  let pdf =
    std::env::var_os("OXNOTE_BENCH_PDF").map_or_else(oxnote_pdf::testpdf::lecture_v1, |p| std::fs::read(p).unwrap());
  ed.insert_pdf(&pdf, oxnote_core::Point::new(0.0, 60.0), PdfInsert::default())
    .unwrap();
  drop(ed);

  let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
  let mut app = App::start_with(&dir, &["--readback"]);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  let t = Instant::now();
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  let mut out = json!({"open_until_idle_ms": ms(t)});
  let mut stats = |c: &mut Client, name: &str| {
    c.ok(json!({"cmd": "wait_idle"}));
    let s = c.ok(json!({"cmd": "stats", "reset": true}));
    for (key, of) in [("", "frame_ms"), ("_input", "input_to_present_ms")] {
      for q in ["n", "p50", "p95", "max"] {
        out[format!("{name}{key}_{q}")] = s[of][q].clone();
      }
    }
    for m in ["rss_bytes", "pdf_cache_bytes"] {
      out[format!("{name}_{m}")] = s["memory"][m].clone();
    }
    out["software"] = s["software_adapter"].clone();
    s["page_switch_ms"].as_f64().unwrap()
  };
  let first = stats(&mut c, "open");
  let wheel = |c: &mut Client, n: usize, dy: f64, ctrl: bool| {
    let start = Instant::now();
    for i in 0..n {
      c.post(&json!({"cmd": "wheel", "x": 400, "y": 300, "dy": dy, "unit": "pixels", "ctrl": ctrl}));
      std::thread::sleep(
        (start + Duration::from_millis(16) * (i as u32 + 1)).saturating_duration_since(Instant::now()),
      );
    }
    c.answers(n);
  };
  let write = |c: &mut Client| {
    c.ok(json!({"cmd": "tool", "name": "pen"}));
    for line in 0..6 {
      let y = 150.0 + 40.0 * line as f32;
      c.ok(pen("down", &[(100.0, y)]));
      let start = Instant::now();
      for i in 1..=60u32 {
        c.post(&pen(
          "move",
          &[(100.0 + 5.0 * i as f32, y + (i as f32 * 0.7).sin() * 12.0)],
        ));
        std::thread::sleep((start + Duration::from_millis(8) * i).saturating_duration_since(Instant::now()));
      }
      c.answers(60);
      c.ok(pen("up", &[]));
    }
    c.ok(json!({"cmd": "tool", "name": "hand"}));
  };
  let mut switches = vec![first];
  let mut idle = Vec::new();
  for (page, name) in [(0, "pdf"), (1, "ink")] {
    c.ok(json!({"cmd": "page", "index": page}));
    stats(&mut c, "switch");
    write(&mut c);
    stats(&mut c, &format!("{name}_write"));
    wheel(&mut c, 150, -60.0, false);
    stats(&mut c, &format!("{name}_pan"));
    if page == 0 {
      std::thread::sleep(Duration::from_secs(7));
      stats(&mut c, "idle");
    }
    wheel(&mut c, 45, 25.0, true);
    wheel(&mut c, 45, -25.0, true);
    stats(&mut c, &format!("{name}_zoom"));
  }
  for i in 0..8 {
    let t = Instant::now();
    c.ok(json!({"cmd": "page", "index": i % 2}));
    let shown = stats(&mut c, "switch");
    if i % 2 == 0 {
      switches.push(shown);
      idle.push(ms(t));
    }
  }
  out["pdf_page_switch_ms"] = json!(median(&mut switches));
  out["pdf_page_switch_until_idle_ms"] = json!(median(&mut idle));
  println!("BENCH {out}");
  stop(app, c);
}

/// Whether `text` is anywhere in the notebook folder's content.
fn has_text(notebook: &Path, text: &str) -> bool {
  let store = Store::open(FsStorage::new(notebook), Uuid::new_v4()).unwrap();
  serde_json::to_string(&store.notebook()).unwrap().contains(text)
}

/// M14-1 Task 4 review P1: a text box is written after a 500 ms pause; closing the window or opening another notebook
/// sooner lost it.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn typed_text_survives_quit_and_opening_another_notebook() {
  let dir = TempDir::new("text-close");
  let notebook = fixture_notebook(&dir);
  let other_dir = dir.join("other");
  std::fs::create_dir_all(&other_dir).unwrap();
  let other = fixture_notebook(&other_dir);

  let (mut app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "type", "x": 40.0, "y": 600.0, "text": "typed right before quitting"}));
  c.ok(json!({"cmd": "quit"}));
  assert!(app.wait_exit(Duration::from_secs(30)).success());
  assert!(has_text(&notebook, "typed right before quitting"));

  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "type", "x": 40.0, "y": 700.0, "text": "typed right before switching"}));
  c.ok(json!({"cmd": "open", "path": other}));
  stop(app, c);
  assert!(has_text(&notebook, "typed right before switching"));
}

fn retry_failed_text_write(action: &str) {
  let dir = TempDir::new("text-retry");
  let notebook = fixture_notebook(&dir);
  let (mut app, mut c) = start_fixture(&dir, &notebook);
  let other = TempDir::new("other");
  let request = match action {
    "quit" => json!({"cmd": "quit"}),
    "reopen" => json!({"cmd": "open", "path": notebook}),
    _ => json!({"cmd": "open", "path": fixture_notebook(&other)}),
  };
  let device = std::fs::read_to_string(dir.join("config/oxnote/device-id")).unwrap();
  // Block creation of this device's log directory, even when running as root.
  let blocker = notebook.join("log").join(device.trim());
  std::fs::write(&blocker, []).unwrap();
  c.ok(json!({"cmd": "type", "x": 40.0, "y": 600.0, "text": "keep my draft"}));
  let answer = c.send(&request).unwrap();
  assert_eq!(answer["ok"], false, "{answer}");
  assert!(answer["error"].as_str().unwrap().contains("Text not saved"), "{answer}");
  assert!(!has_text(&notebook, "keep my draft"));
  std::fs::remove_file(blocker).unwrap();
  // a refresh that met the blocker pauses edits until the next one
  let until = Instant::now() + Duration::from_secs(30);
  while c.send(&request).unwrap()["ok"] != true {
    assert!(Instant::now() < until, "still not saved");
    std::thread::sleep(Duration::from_millis(100));
  }
  if action == "quit" {
    assert!(app.wait_exit(Duration::from_secs(30)).success());
  } else {
    stop(app, c);
  }
  assert!(has_text(&notebook, "keep my draft"));
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn failed_text_write_blocks_quit() {
  retry_failed_text_write("quit");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn failed_text_write_blocks_reopen() {
  retry_failed_text_write("reopen");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn failed_text_write_blocks_replacement() {
  retry_failed_text_write("replace");
}

/// This installation's snapshot index of `notebook` (written by the app started with `dir`).
fn snapshot_index(dir: &Path, notebook: &Path) -> PathBuf {
  let device = std::fs::read_to_string(dir.join("config/oxnote/device-id")).unwrap();
  let header: Value = serde_json::from_slice(&std::fs::read(notebook.join("oxnote.json")).unwrap()).unwrap();
  dir
    .join("cache/oxnote/snapshots")
    .join(header["notebook"].as_str().unwrap())
    .join(format!("v4/{}/index.bin", device.trim()))
}

/// M14-1 Task 4 review M4: after an edit, a page switch, opening another notebook and quitting each write the
/// snapshot (no idle write in between: its delay is an hour here).
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn edits_reach_the_snapshot_on_switch_replace_and_quit() {
  let dir = TempDir::new("flush");
  let notebook = synthetic_memory_notebook(&dir, false);
  let other = fixture_notebook(&dir);
  let env = [("OXNOTE_IDLE_FLUSH_MS", "3600000")];
  let start = |c_dir: &Path| {
    let mut app = App::start_env(c_dir, &["--readback"], &env);
    let (port, token) = app.info();
    let mut c = Client::connect(port, ANSWER).unwrap();
    c.ok(json!({"token": token}));
    c.ok(json!({"cmd": "open", "path": notebook}));
    c.ok(json!({"cmd": "wait_idle"}));
    c.ok(json!({"cmd": "tool", "name": "pen"}));
    (app, c)
  };
  let (app, mut c) = start(&dir);
  let index = snapshot_index(&dir, &notebook);
  let read = || std::fs::read(&index).unwrap();
  let cold = read();

  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(read(), cold, "a stroke alone writes no snapshot");
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  let switched = read();
  assert_ne!(switched, cold, "page switch");
  c.ok(json!({"cmd": "page", "index": 2}));
  assert_eq!(read(), switched, "a clean switch writes nothing");

  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "open", "path": other}));
  c.ok(json!({"cmd": "wait_idle"}));
  let replaced = read();
  assert_ne!(replaced, switched, "another notebook opened");
  stop(app, c);

  let (mut app, mut c) = start(&dir);
  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  let reopened = read();
  c.ok(json!({"cmd": "quit"}));
  assert!(app.wait_exit(Duration::from_secs(30)).success());
  assert_ne!(read(), reopened, "quit");
}

/// M14-1 Task 4 review M2: a long session on one page reaches the snapshot without a switch or a quit.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn edits_reach_the_snapshot_after_an_idle_pause() {
  let dir = TempDir::new("idle-flush");
  let notebook = fixture_notebook(&dir);
  let mut app = App::start_env(&dir, &["--readback"], &[("OXNOTE_IDLE_FLUSH_MS", "300")]);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  let index = snapshot_index(&dir, &notebook);
  let before = std::fs::read(&index).unwrap();
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  let started = Instant::now();
  while std::fs::read(&index).unwrap() == before {
    assert!(started.elapsed() < Duration::from_secs(20), "no idle snapshot write");
    std::thread::sleep(Duration::from_millis(100));
  }
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn unavailable_image_waits_for_sync_between_attempts() {
  let dir = TempDir::new("image-retry");
  let (notebook, path, bytes) = unsynced_image_notebook(&dir);
  let mut app = App::start_with(&dir, &["--readback"]);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "open", "path": notebook}));
  let stats = |c: &mut Client| c.ok(json!({"cmd": "stats"}));
  let start = Instant::now();
  while stats(&mut c)["image_decodes"] == 0 {
    assert!(start.elapsed() < QUICK);
    std::thread::sleep(Duration::from_millis(20));
  }
  // Promote the same tier from prefetch to visible during its retry delay.
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(stats(&mut c)["image_decodes"], 1);
  for dy in [-1, 1] {
    c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": dy, "unit": "lines"}));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(stats(&mut c)["image_decodes"], 1);
  }
  // Leave the file corrupt through one more attempt. There must be only one retry stream.
  let waiting = Instant::now();
  while stats(&mut c)["image_decodes"] == 1 {
    assert!(waiting.elapsed() < QUICK);
    std::thread::sleep(Duration::from_millis(50));
  }
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(stats(&mut c)["image_decodes"], 2);
  std::fs::write(path, bytes).unwrap();
  let restored = Instant::now();
  while stats(&mut c)["memory"]["image_cache_bytes"].as_u64().unwrap() == 0 {
    assert!(restored.elapsed() < QUICK, "the image never uploaded");
    std::thread::sleep(Duration::from_millis(50));
  }
  assert!(restored.elapsed() >= Duration::from_secs(1), "retried too soon");
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(stats(&mut c)["image_decodes"], 3);
  stop(app, c);
}

/// A notebook whose only image, near the view of page 0 and in view of page 1, has no readable bytes yet: the notebook,
/// the image's file and what belongs in it.
fn unsynced_image_notebook(dir: &Path) -> (PathBuf, PathBuf, Vec<u8>) {
  use oxnote_core::{Block, BlockContent, ImageContent, Notebook, Page, Point, Size};
  let notebook = dir.join("sync.oxnote");
  let mut nb = Notebook::new("Sync");
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  let mut bytes = Vec::new();
  image::RgbaImage::new(32, 32)
    .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
    .unwrap();
  let hash = store.put_asset(&bytes).unwrap();
  let asset = nb.add_asset(hash, bytes.len() as u64, "image/png".into(), None);
  let page = |title: &str, y| {
    let mut page = Page::new(title);
    page.blocks.push(Block::new(
      Point::new(36.0, y),
      BlockContent::Image(ImageContent {
        asset: Some(asset),
        size: Some(Size::new(32.0, 32.0)),
        ..Default::default()
      }),
    ));
    page
  };
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Images".into(),
    color: None,
    pages: vec![page("Near", 640.0), page("Visible", 120.0)],
  }));
  store.apply(into_ops(nb), 0).unwrap();
  drop(store);
  // Pass the size check during prepare but fail the worker's hash check.
  let path = notebook.join(oxnote_store::asset_path(&hash));
  std::fs::write(&path, vec![0; bytes.len()]).unwrap();
  (notebook, path, bytes)
}

/// A sync client puts another version of a log in place, with the same length and time: only the look at the whole file
/// in the background can tell.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_log_replaced_by_one_of_the_same_length_is_shown() {
  let dir = TempDir::new("replaced-log");
  let notebook = dir.join("sync.oxnote");
  let mut nb = Notebook::new("Sync");
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  let mut page = Page::new("One");
  page.blocks.push(Block::new(
    Point::new(0.0, 0.0),
    BlockContent::Ink(InkContent {
      strokes: vec![Stroke {
        id: StrokeId::new(),
        tool: InkTool::Pen,
        color: Color::rgb(0, 100, 0),
        width: 8.0,
        fit_to_curve: false,
        points: vec![InkPoint::new(100.0, 200.0), InkPoint::new(300.0, 200.0)].into(),
      }],
    }),
  ));
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Ink".into(),
    color: None,
    pages: vec![page],
  }));
  store.apply(into_ops(nb), 0).unwrap();
  drop(store);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let segment = notebook.join(format!("log/{DEVICE}/00000000.jsonl"));
  let text = std::fs::read_to_string(&segment).unwrap();
  let blank = red_pixels(&canvas_png(&mut c, &dir));
  let red = text.replace(r#""r":0,"g":100"#, r#""r":200,"g":0"#);
  assert!(red != text && red.len() == text.len());
  let time = std::fs::metadata(&segment).unwrap().modified().unwrap();
  std::fs::write(&segment, red).unwrap();
  let file = std::fs::File::options().write(true).open(&segment).unwrap();
  file.set_modified(time).unwrap();
  let start = Instant::now();
  while red_pixels(&canvas_png(&mut c, &dir)) <= blank + 20 {
    assert!(start.elapsed() < 2 * QUICK, "never shown");
    std::thread::sleep(Duration::from_millis(200));
  }
  pen_stroke(&mut c, json!({}));
  assert_eq!(quit(app, c, &notebook), 2);
}

/// Another device that draws into the page of [`synced_ink`], each time further down.
struct Other {
  store: Store<FsStorage>,
  block: BlockId,
  y: f32,
}

impl Other {
  fn draw(&mut self) {
    self.y += 300.0;
    let stroke = Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 8.0,
      fit_to_curve: false,
      points: [100.0, 300.0].map(|x| InkPoint::new(x, self.y)).to_vec().into(),
    };
    let op = Op::AddStrokes {
      block: self.block,
      strokes: vec![stroke],
      after: None,
      revive: false,
    };
    self.store.apply(vec![op], 0).unwrap();
  }

  /// Draws, and how long it takes until the app shows it.
  fn shown_after(&mut self, c: &mut Client) -> Duration {
    self.draw();
    self.wait(c)
  }

  fn wait(&self, c: &mut Client) -> Duration {
    let start = Instant::now();
    loop {
      let content = c.ok(json!({"cmd": "state"}))["content"].clone();
      if content[1].as_f64().unwrap() + content[3].as_f64().unwrap() > f64::from(self.y) {
        return start.elapsed();
      }
      assert!(start.elapsed() < 2 * QUICK, "never shown");
      std::thread::sleep(Duration::from_millis(20));
    }
  }
}

fn synced_ink(dir: &TempDir, env: &[(&str, &str)]) -> (App, Client, PathBuf, Other) {
  let notebook = dir.join("sync.oxnote");
  let mut nb = Notebook::new("Sync");
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  let block = Block::new(Point::new(0.0, 0.0), BlockContent::Ink(InkContent::default()));
  let id = block.id;
  let mut page = Page::new("One");
  page.blocks.push(block);
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Ink".into(),
    color: None,
    pages: vec![page],
  }));
  store.apply(into_ops(nb), 0).unwrap();
  let mut other = Other {
    store,
    block: id,
    y: 0.0,
  };
  other.draw();
  let mut app = App::start_env(dir, &["--readback"], env);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  (app, c, notebook, other)
}

/// On a slow share the files take long to compare. What others write shows all the same.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn changes_of_others_do_not_wait_for_the_comparison() {
  let dir = TempDir::new("slow-compare");
  let (app, mut c, notebook, mut other) = synced_ink(&dir, &[("OXNOTE_COMPARE_DELAY_MS", "12000")]);
  // read before the file is old enough to be compared, which starts at the latest after 5 s
  other.shown_after(&mut c);
  std::thread::sleep(Duration::from_millis(5500));
  let took = other.shown_after(&mut c);
  assert!(took < Duration::from_secs(5), "{took:?}");
  assert_eq!(quit(app, c, &notebook), 3);
}

/// The folder is looked at between two strokes, not a whole interval later.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_stroke_puts_the_look_at_the_folder_off_only_while_it_is_drawn() {
  let dir = TempDir::new("look");
  let (app, mut c, notebook, mut other) = synced_ink(&dir, &[]);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  other.shown_after(&mut c);
  // the next look comes 2 s after that one, while the pen is down
  c.ok(pointer("pen", "down", &[(300.0, 300.0)], json!({})));
  other.draw();
  std::thread::sleep(Duration::from_millis(2300));
  c.ok(pointer("pen", "up", &[(330.0, 330.0)], json!({})));
  let took = other.wait(&mut c);
  assert!(took < Duration::from_secs(1), "{took:?}");
  assert_eq!(quit(app, c, &notebook), 4);
}

/// The retry of a notebook closed since belongs to it: it does not shorten the wait of the one open now.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_closed_notebook_leaves_no_retry_behind() {
  let dir = TempDir::new("image-reopen");
  let (notebook, ..) = unsynced_image_notebook(&dir);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let decodes = |c: &mut Client| c.ok(json!({"cmd": "stats"}))["image_decodes"].as_u64().unwrap();
  let until = |c: &mut Client, n: u64| {
    let start = Instant::now();
    while decodes(c) < n {
      assert!(start.elapsed() < QUICK, "{n} attempts");
      std::thread::sleep(Duration::from_millis(5));
    }
    Instant::now()
  };
  until(&mut c, 1);
  std::thread::sleep(Duration::from_millis(1000));
  c.ok(json!({"cmd": "open", "path": notebook}));
  let second = until(&mut c, 2);
  let third = until(&mut c, 3);
  let waited = third - second;
  assert!(waited >= Duration::from_millis(1800), "looked again after {waited:?}");
  stop(app, c);
}

/// PDF tiles: a frame uploads a few MB of them, a view that rests keeps those near it, another notebook frees them all.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn pdf_tiles_are_uploaded_in_steps_and_freed() {
  use oxnote_editor::{Editor, PdfInsert};
  let dir = TempDir::new("pdf-memory");
  let notebook = dir.join("pdf.oxnote");
  let mut nb = oxnote_core::Notebook::new("PDF");
  let page = oxnote_core::Page::new("P");
  let page_id = page.id;
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page_id).unwrap();
  let pages: Vec<_> = (0..40)
    .map(|i| oxnote_pdf::testpdf::TestPage::a4(oxnote_pdf::testpdf::rect(60.0, 100.0, 400.0, 600.0, i as f32 / 80.0)))
    .collect();
  ed.insert_pdf(
    &oxnote_pdf::testpdf::build(&pages),
    oxnote_core::Point::new(0.0, 60.0),
    PdfInsert::default(),
  )
  .unwrap();
  drop(ed);

  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": 400, "unit": "pixels", "ctrl": true}));
  for _ in 0..30 {
    c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": -5, "unit": "lines"}));
    std::thread::sleep(Duration::from_millis(16));
  }
  let last_input = Instant::now();
  c.ok(json!({"cmd": "wait_idle"}));
  let stats = |c: &mut Client| c.ok(json!({"cmd": "stats"}));
  let bytes = |s: &Value| s["memory"]["pdf_cache_bytes"].as_u64().unwrap();
  let scrolled = stats(&mut c);
  let most = scrolled["upload_bytes_max"].as_u64().unwrap();
  assert!(bytes(&scrolled) > 0, "no tiles: {scrolled}");
  // 0 if a worker's copy of each tile was done before its frame, as on a slow machine
  assert!(
    most <= oxnote_canvas::DEFAULT_UPLOAD_BUDGET + (4 << 20),
    "{} MiB in one frame",
    mib(most)
  );
  let start = Instant::now();
  while bytes(&stats(&mut c)) >= bytes(&scrolled) {
    assert!(start.elapsed() < QUICK, "nothing is freed: {scrolled}");
    std::thread::sleep(Duration::from_millis(100));
  }
  assert!(last_input.elapsed() >= Duration::from_secs(3), "too soon");
  let rested = bytes(&stats(&mut c));
  assert!(rested > 0);
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(bytes(&stats(&mut c)), rested, "nothing is loaded again");
  let other = TempDir::new("other");
  c.ok(json!({"cmd": "open", "path": fixture_notebook(&other)}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(bytes(&stats(&mut c)), 0, "the closed notebook's");
  stop(app, c);
}

/// M14-1 Task 6 review C1: with the visible images filling the image budget, images near the view are not decoded
/// only to be dropped again in the next frame: repainting a still view decodes nothing.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_full_image_budget_goes_idle() {
  let dir = TempDir::new("image-budget");
  let notebook = synthetic_memory_notebook(&dir, false);
  let mut app = App::start_env(&dir, &["--readback"], &[("OXNOTE_IMAGE_GPU_BUDGET", "1")]);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  let page = c.ok(json!({"cmd": "page", "index": 9}));
  assert!(page.to_string().contains("Images 1"), "{page}");
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  // the third image (from y 1056 pt) comes near the bottom of the view but not into it
  for _ in 0..5 {
    c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": -3, "unit": "lines"}));
    c.ok(json!({"cmd": "wait_idle"}));
  }
  let y = origin(&state(&mut c)).1;
  assert!((420.0..480.0).contains(&y), "view at {y}");
  let decodes = |c: &mut Client| c.ok(json!({"cmd": "stats"}))["image_decodes"].as_u64().unwrap();
  let before = decodes(&mut c);
  // a small move back and forth keeps the same images in view and near it
  for _ in 0..4 {
    for dy in [1, -1] {
      c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": dy, "unit": "lines"}));
      c.ok(json!({"cmd": "wait_idle"}));
    }
  }
  assert_eq!(decodes(&mut c), before, "no image is decoded again");
  stop(app, c);
}

/// What a zoom left out near the view is loaded once the zoom has ended, without further input, and then the window
/// rests.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn near_images_follow_when_a_zoom_ends() {
  let dir = TempDir::new("zoom-ends");
  let notebook = synthetic_memory_notebook(&dir, false);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let page = c.ok(json!({"cmd": "page", "index": 9}));
  assert!(page.to_string().contains("Images 1"), "{page}");
  c.ok(json!({"cmd": "wait_idle"}));
  let zoom_to = |c: &mut Client, to: f64| {
    let dy = (to / zoom(&state(c))).ln() * f64::from(oxnote_canvas::nav::ZOOM_PX);
    c.ok(json!({"cmd": "wheel", "x": 1, "y": 1, "dy": dy, "unit": "pixels", "ctrl": true}));
  };
  // all images are small now, but the first two were seen larger
  zoom_to(&mut c, 0.5);
  c.ok(json!({"cmd": "wait_idle"}));
  let stats = |c: &mut Client| c.ok(json!({"cmd": "stats"}));
  let decodes = |s: &Value| s["image_decodes"].as_u64().unwrap();
  let before = decodes(&stats(&mut c));
  zoom_to(&mut c, 0.66);
  let start = Instant::now();
  while decodes(&stats(&mut c)) == before {
    assert!(
      start.elapsed() < QUICK,
      "the third image keeps its size: {}",
      state(&mut c)
    );
    std::thread::sleep(Duration::from_millis(10));
  }
  c.ok(json!({"cmd": "wait_idle"}));
  let rested = stats(&mut c);
  assert_eq!(decodes(&rested), before + 1);
  std::thread::sleep(Duration::from_millis(300));
  assert_eq!(stats(&mut c)["frame_ms"], rested["frame_ms"], "no more frames");
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_palm_stroke_just_before_the_pen_is_taken_back() {
  let (_dir, notebook, before, app, mut c) = open_fixture("palm");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let at = |kind: &str, phase: &str, x: f32, t: f64| {
    json!({"cmd": "pointer", "kind": kind, "phase": phase, "px": true,
      "samples": [{"x": x, "y": 400.0, "t_ms": t, "pressure": 0.5}]})
  };
  // no pen seen yet: fingers draw. One stroke 3 s before the pen stays, the palm 0.5 s before it goes.
  for (x, t) in [(300.0, 1000.0), (500.0, 4000.0)] {
    let down = c.ok(at("touch", "down", x, t));
    assert_eq!(down["route"], "pointer", "{down}");
    c.ok(at("touch", "move", x + 30.0, t + 10.0));
    c.ok(at("touch", "move", x + 60.0, t + 20.0));
    c.ok(at("touch", "up", x + 60.0, t + 20.0));
  }
  c.ok(at("pen", "down", 700.0, 4500.0));
  c.ok(at("pen", "move", 740.0, 4510.0));
  c.ok(at("pen", "up", 740.0, 4510.0));
  assert_eq!(
    quit(app, c, &notebook),
    before + 2,
    "the early finger stroke and the pen stroke"
  );
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn undo_and_a_page_switch_during_a_stroke_keep_it() {
  let dir = TempDir::new("undo-stroke");
  let notebook = fixture_notebook(&dir);
  let before = strokes(&notebook);
  let (app, mut c) = start_fixture_env(&dir, &notebook, &[("OXNOTE_PEN_INPUT", "1")]);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let wet = |c: &mut Client| state(c)["pen_wet"].as_u64();
  for y in [300.0, 320.0] {
    c.ok(pen("down", &[(300.0, y)]));
    c.ok(pen("move", &[(340.0, y)]));
    c.ok(pen("up", &[(340.0, y)]));
  }
  c.ok(pen("down", &[(300.0, 340.0)]));
  c.ok(pen("move", &[(320.0, 340.0)]));
  let drawn = wet(&mut c);
  assert!(drawn.is_some());
  c.ok(json!({"cmd": "key", "keys": "ctrl-z"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(wet(&mut c), drawn);
  c.ok(pen("move", &[(340.0, 340.0)]));
  c.ok(pen("up", &[(340.0, 340.0)]));
  // undo queued in the same frame as the lift takes back the stroke before, never the lifted one
  c.ok(pen("down", &[(300.0, 350.0)]));
  c.ok(pen("move", &[(340.0, 350.0)]));
  c.ok(json!({"cmd": "key", "keys": "ctrl-z"}));
  c.ok(pen("up", &[(340.0, 350.0)]));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "key", "keys": "ctrl-y"}));
  c.ok(json!({"cmd": "wait_idle"}));
  // the first one and this one; then one that is in progress when its page goes
  c.ok(pen("down", &[(300.0, 360.0)]));
  c.ok(pen("move", &[(340.0, 360.0)]));
  c.ok(json!({"cmd": "page", "index": 0}));
  assert_eq!(wet(&mut c), None);
  c.ok(pen("up", &[(340.0, 360.0)]));
  c.ok(json!({"cmd": "wait_idle"}));
  // and one that is when the app quits
  c.ok(pen("down", &[(300.0, 380.0)]));
  c.ok(pen("move", &[(340.0, 380.0)]));
  assert_eq!(quit(app, c, &notebook), before + 4);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_held_undo_key_stops_at_the_lift() {
  let (_dir, notebook, before, app, mut c) = open_fixture("held-undo");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let key = |c: &mut Client, held: bool| {
    c.ok(json!({"cmd": "key", "keys": "ctrl-z", "held": held}));
    c.ok(json!({"cmd": "wait_idle"}));
  };
  let draw = |c: &mut Client, y: f32, undo: bool| {
    c.ok(pen("down", &[(300.0, y)]));
    c.ok(pen("move", &[(320.0, y)]));
    if undo {
      key(c, false);
      key(c, true);
    }
    c.ok(pen("up", &[(340.0, y)]));
  };
  for y in [300.0, 320.0, 340.0] {
    draw(&mut c, y, false);
  }
  // takes back two of three
  draw(&mut c, 360.0, true);
  for _ in 0..3 {
    key(&mut c, true);
  }
  // both that are left; then a new press takes back the last one
  draw(&mut c, 380.0, false);
  key(&mut c, false);
  assert_eq!(quit(app, c, &notebook), before + 2);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_second_finger_zooms_and_leaves_no_ink() {
  let dir = TempDir::new("two-fingers");
  let notebook = fixture_notebook(&dir);
  let before = strokes(&notebook);
  let (app, mut c) = start_fixture_env(&dir, &notebook, &[("OXNOTE_PEN_INPUT", "1")]);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let at = |phase: &str, finger: u8, x: f32, t: f64| {
    json!({"cmd": "pointer", "kind": "touch", "phase": phase, "px": true, "finger": finger,
      "samples": [{"x": x, "y": 400.0, "t_ms": t}]})
  };
  let zoom0 = zoom(&state(&mut c));
  let first = c.ok(at("down", 0, 380.0, 1000.0));
  assert_eq!((&first["route"], &first["inking"]), (&json!("pointer"), &json!(true)));
  c.ok(at("move", 0, 400.0, 1020.0));
  assert!(state(&mut c)["pen_wet"].as_u64().is_some());
  let second = c.ok(at("down", 1, 500.0, 1100.0));
  assert_eq!(
    (&second["route"], &second["inking"]),
    (&json!("gesture"), &json!(false))
  );
  assert_eq!(state(&mut c)["pen_wet"], Value::Null);
  c.ok(at("move", 0, 350.0, 1120.0));
  c.ok(at("move", 1, 550.0, 1120.0));
  let zoomed = zoom(&state(&mut c)) / zoom0;
  assert!((zoomed - 2.0).abs() < 0.02, "{zoomed}");
  c.ok(at("up", 0, 350.0, 1130.0));
  c.ok(at("up", 1, 550.0, 1130.0));
  // a stroke drawn for a while goes on beside a second finger
  c.ok(at("down", 0, 300.0, 3000.0));
  c.ok(at("move", 0, 360.0, 3400.0));
  assert_eq!(c.ok(at("down", 1, 600.0, 3500.0))["route"], "ignored");
  c.ok(at("move", 0, 400.0, 3600.0));
  c.ok(at("up", 1, 600.0, 3700.0));
  c.ok(at("up", 0, 400.0, 3800.0));
  assert_eq!(quit(app, c, &notebook), before + 1);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn two_fingers_pan_and_zoom_with_the_text_tool() {
  let dir = TempDir::new("text-two-fingers");
  let notebook = fixture_notebook(&dir);
  let (app, mut c) = start_fixture_env(&dir, &notebook, &[("OXNOTE_PEN_INPUT", "1")]);
  // create a stored text box on empty canvas (fixture content ends around x=509), then close it by switching tools
  c.ok(json!({"cmd": "type", "x": 520.0, "y": 300.0, "text": "hello world"}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  c.ok(json!({"cmd": "tool", "name": "text"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["text_caret"], Value::Null);

  let to_px = |s: &Value, x: f64, y: f64| -> (f32, f32) {
    let (ox, oy) = origin(s);
    let k = px_per_pt(s);
    (((x - ox) * k) as f32, ((y - oy) * k) as f32)
  };
  let touch = |phase: &str, finger: u8, p: (f32, f32), t: f64| {
    json!({"cmd": "pointer", "kind": "touch", "phase": phase, "px": true, "finger": finger,
      "samples": [{"x": p.0, "y": p.1, "t_ms": t}]})
  };

  // early second finger (< 300 ms) on the closed text box: zooms and pans, opens no text box
  let s0 = state(&mut c);
  let (bx, by) = to_px(&s0, 535.0, 308.0);
  let zoom0 = zoom(&s0);
  let origin0 = origin(&s0);
  let first = c.ok(touch("down", 0, (bx, by), 1000.0));
  assert_eq!((&first["route"], &first["inking"]), (&json!("pointer"), &json!(true)));
  // even after moving > 16 px within 300 ms, a second finger cancels and zooms
  c.ok(touch("move", 0, (bx + 24.0, by), 1020.0));
  let second = c.ok(touch("down", 1, (bx + 124.0, by), 1100.0));
  assert_eq!(
    (&second["route"], &second["inking"]),
    (&json!("gesture"), &json!(false))
  );
  // pan both fingers together (up-left so the page moves right/down from the origin bound)
  c.ok(touch("move", 0, (bx - 16.0, by - 20.0), 1110.0));
  c.ok(touch("move", 1, (bx + 84.0, by - 20.0), 1110.0));
  let panned = state(&mut c);
  assert_ne!(origin(&panned), origin0, "two fingers panned the page");
  // spread apart to pinch-zoom
  c.ok(touch("move", 0, (bx - 66.0, by - 20.0), 1120.0));
  c.ok(touch("move", 1, (bx + 134.0, by - 20.0), 1120.0));
  let zoomed = zoom(&state(&mut c)) / zoom0;
  assert!((zoomed - 2.0).abs() < 0.05, "zoomed {zoomed}");
  // third finger ignored during pinch
  assert_eq!(c.ok(touch("down", 2, (bx, by + 80.0), 1130.0))["route"], "ignored");
  c.ok(touch("up", 2, (bx, by + 80.0), 1135.0));
  // pinch back near 1x so coordinates stay comfortably in view
  c.ok(touch("move", 0, (bx + 24.0, by), 1140.0));
  c.ok(touch("move", 1, (bx + 124.0, by), 1140.0));
  c.ok(touch("up", 0, (bx + 24.0, by), 1150.0));
  c.ok(touch("up", 1, (bx + 124.0, by), 1150.0));
  assert_eq!(
    state(&mut c)["text_caret"],
    Value::Null,
    "pinch must not open a text box"
  );

  // single-finger tap on the existing text box opens it and sets the caret without selection
  let s1 = state(&mut c);
  let tap = to_px(&s1, 540.0, 308.0);
  c.ok(touch("down", 0, tap, 2000.0));
  c.ok(touch("move", 0, (tap.0 + 2.0, tap.1), 2030.0));
  c.ok(touch("up", 0, (tap.0 + 2.0, tap.1), 2060.0));
  let after_tap = state(&mut c);
  assert!(
    after_tap["text_caret"].is_object(),
    "tap opens the text box: {after_tap}"
  );
  assert_eq!(after_tap["text_caret"]["anchor"], Value::Null);
  assert_eq!(after_tap["text_caret"]["selected"], Value::Null);

  // first finger stays within 16 px + second finger after > 300 ms: zooms and leaves caret untouched
  let caret_before = after_tap["text_caret"].clone();
  let zoom1 = zoom(&after_tap);
  let p0 = to_px(&after_tap, 550.0, 308.0);
  c.ok(touch("down", 0, p0, 3000.0));
  c.ok(touch("move", 0, (p0.0 + 8.0, p0.1), 3200.0));
  let late_second = c.ok(touch("down", 1, (p0.0 + 108.0, p0.1), 3600.0));
  assert_eq!(late_second["route"], "gesture", "{late_second}");
  c.ok(touch("move", 0, (p0.0 - 42.0, p0.1), 3620.0));
  c.ok(touch("move", 1, (p0.0 + 158.0, p0.1), 3620.0));
  assert!(zoom(&state(&mut c)) > zoom1 * 1.5);
  c.ok(touch("move", 0, (p0.0 + 8.0, p0.1), 3640.0));
  c.ok(touch("move", 1, (p0.0 + 108.0, p0.1), 3640.0));
  c.ok(touch("up", 0, (p0.0 + 8.0, p0.1), 3650.0));
  c.ok(touch("up", 1, (p0.0 + 108.0, p0.1), 3650.0));
  assert_eq!(
    state(&mut c)["text_caret"],
    caret_before,
    "late pinch within 16 px must not move the caret or change selection"
  );

  // single-finger drag > 16 px past 300 ms selects text; a second finger is ignored and selection stays
  let s2 = state(&mut c);
  let zoom2 = zoom(&s2);
  let start = to_px(&s2, 522.0, 308.0);
  let end = to_px(&s2, 575.0, 308.0);
  assert!((end.0 - start.0) > 16.0);
  c.ok(touch("down", 0, start, 5000.0));
  c.ok(touch("move", 0, end, 5400.0));
  let during_drag = state(&mut c);
  let selected = during_drag["text_caret"]["selected"]
    .as_str()
    .unwrap_or_else(|| panic!("drag selected text: after_tap={after_tap} during_drag={during_drag}"))
    .to_string();
  assert!(
    !selected.is_empty() && "hello world".contains(&selected),
    "selected {selected:?}"
  );
  assert_eq!(
    c.ok(touch("down", 1, (end.0 + 120.0, end.1), 5500.0))["route"],
    "ignored"
  );
  c.ok(touch("move", 1, (end.0 + 180.0, end.1), 5550.0));
  c.ok(touch("up", 1, (end.0 + 180.0, end.1), 5580.0));
  c.ok(touch("up", 0, end, 5600.0));
  let after_drag = state(&mut c);
  assert!((zoom(&after_drag) / zoom2 - 1.0).abs() < 0.01);
  assert_eq!(after_drag["text_caret"]["selected"], json!(selected));

  // fast single-finger drag (< 300 ms) also selects text on lift
  let fast_start = to_px(&after_drag, 522.0, 308.0);
  let fast_end = to_px(&after_drag, 550.0, 308.0);
  c.ok(touch("down", 0, fast_start, 6000.0));
  c.ok(touch("move", 0, fast_end, 6080.0));
  c.ok(touch("up", 0, fast_end, 6120.0));
  let after_fast = state(&mut c);
  let fast_sel = after_fast["text_caret"]["selected"]
    .as_str()
    .expect("fast drag selected text");
  assert!(
    !fast_sel.is_empty() && "hello world".contains(fast_sel),
    "fast drag selected {fast_sel:?}"
  );

  // single-finger tap on empty canvas opens a new text box
  let empty = to_px(&after_fast, 520.0, 420.0);
  let old_block = after_fast["text_caret"]["block"].clone();
  c.ok(touch("down", 0, empty, 7000.0));
  c.ok(touch("up", 0, empty, 7050.0));
  let new_box = state(&mut c);
  assert!(new_box["text_caret"].is_object());
  assert_ne!(new_box["text_caret"]["block"], old_block);

  // Escape during a pending single-finger touch cancels it so lifting does not reopen a text box
  let esc_pt = to_px(&new_box, 520.0, 460.0);
  c.ok(touch("down", 0, esc_pt, 8000.0));
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(touch("up", 0, esc_pt, 8050.0));
  assert_eq!(
    state(&mut c)["text_caret"],
    Value::Null,
    "lifting after Escape must not reopen a text box"
  );

  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn text_tool_touch_on_paused_notebook_pans_and_refuses_cleanly() {
  let dir = TempDir::new("text-paused");
  let notebook = fixture_notebook(&dir);
  let config = match cfg!(target_os = "macos") {
    true => dir.join("home/Library/Application Support"),
    false => dir.join("config"),
  };
  let device = Uuid::new_v4().to_string();
  std::fs::create_dir_all(config.join("oxnote")).unwrap();
  std::fs::write(config.join("oxnote").join("device-id"), &device).unwrap();
  let own = notebook.join("log").join(device);
  std::fs::create_dir_all(&own).unwrap();
  std::fs::write(own.join(".00000000.jsonl.icloud"), "").unwrap();

  let (app, mut c) = start_fixture_env(&dir, &notebook, &[("OXNOTE_PEN_INPUT", "1")]);
  c.ok(json!({"cmd": "tool", "name": "text"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let touch = |phase: &str, finger: u8, p: (f32, f32), t: f64| {
    json!({"cmd": "pointer", "kind": "touch", "phase": phase, "px": true, "finger": finger,
      "samples": [{"x": p.0, "y": p.1, "t_ms": t}]})
  };

  // two-finger pinch works on a paused notebook without refusing edits or opening the sync panel
  let zoom0 = zoom(&state(&mut c));
  c.ok(touch("down", 0, (400.0, 300.0), 1000.0));
  let second = c.ok(touch("down", 1, (500.0, 300.0), 1050.0));
  assert_eq!(second["route"], "gesture");
  c.ok(touch("move", 0, (350.0, 300.0), 1080.0));
  c.ok(touch("move", 1, (550.0, 300.0), 1080.0));
  assert!(zoom(&state(&mut c)) > zoom0 * 1.5);
  c.ok(touch("up", 0, (350.0, 300.0), 1100.0));
  c.ok(touch("up", 1, (550.0, 300.0), 1100.0));
  let idle = c.ok(json!({"cmd": "wait_idle"}));
  let status_after_pinch = idle["status"].as_str().unwrap();
  assert!(
    !status_after_pinch.contains("paused") && !status_after_pinch.contains("unreadable"),
    "pinch must not refuse edits: {status_after_pinch}"
  );

  // single-finger drag past 16 px and 300 ms is refused once: inking clears and later moves do not redraw
  c.ok(touch("down", 0, (400.0, 300.0), 3000.0));
  let committed = c.ok(touch("move", 0, (460.0, 300.0), 3400.0));
  assert_eq!(
    committed["inking"], false,
    "refused drag must clear inking: {committed}"
  );
  c.ok(json!({"cmd": "wait_idle"}));
  let before_extra = c.ok(json!({"cmd": "stats", "reset": true}));
  let extra1 = c.ok(touch("move", 0, (480.0, 300.0), 3450.0));
  let extra2 = c.ok(touch("move", 0, (500.0, 300.0), 3500.0));
  assert_eq!(extra1["inking"], false);
  assert_eq!(extra2["inking"], false);
  c.ok(touch("up", 0, (500.0, 300.0), 3550.0));
  c.ok(json!({"cmd": "wait_idle"}));
  let after_extra = c.ok(json!({"cmd": "stats"}));
  assert_eq!(
    after_extra["frame_ms"]["n"], 0,
    "swallowed moves after refusal must not trigger redraws: before={before_extra} after={after_extra}"
  );
  assert_eq!(state(&mut c)["text_caret"], Value::Null);

  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_palm_erasing_takes_nothing_when_the_pen_touches_down() {
  let (_dir, notebook, before, app, mut c) = open_fixture("palm-eraser");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  // a line drawn with the mouse (no pen seen yet: fingers still draw with the tool)
  let routes = mouse_drag(&mut c, 200.0, 0.0, json!({}));
  assert_eq!(routes[0], "pointer", "{routes:?}");
  c.ok(json!({"cmd": "tool", "name": "eraser"}));
  let at = |kind: &str, phase: &str, x: f32, y: f32, t: f64| {
    json!({"cmd": "pointer", "kind": kind, "phase": phase, "px": true,
      "samples": [{"x": x, "y": y, "t_ms": t, "pressure": 0.5}]})
  };
  c.ok(at("touch", "down", 420.0, 300.0, 1000.0));
  for i in 1..=8 {
    c.ok(at(
      "touch",
      "move",
      420.0 + i as f32 * 20.0,
      300.0,
      1000.0 + f64::from(i) * 10.0,
    ));
  }
  let pen = c.ok(at("pen", "down", 700.0, 100.0, 1200.0));
  assert_eq!(pen["route"], "pointer", "{pen}");
  c.ok(at("pen", "up", 700.0, 100.0, 1210.0));
  c.ok(at("touch", "up", 580.0, 300.0, 1220.0));
  assert_eq!(quit(app, c, &notebook), before + 1, "the mouse line is still there");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_mouse_press_keeps_the_finger_stroke_before_it() {
  let (_dir, notebook, before, app, mut c) = open_fixture("palm-mouse");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let at = |kind: &str, phase: &str, x: f32, t: f64| {
    json!({"cmd": "pointer", "kind": kind, "phase": phase, "px": true,
      "samples": [{"x": x, "y": 400.0, "t_ms": t, "pressure": 0.5}]})
  };
  c.ok(at("touch", "down", 300.0, 1000.0));
  c.ok(at("touch", "move", 360.0, 1010.0));
  c.ok(at("touch", "up", 360.0, 1020.0));
  // a middle-button pan in between: nothing reaches the editor, yet it is the user's own action
  let routes = mouse_drag(&mut c, 0.0, 10.0, json!({"button": "middle"}));
  assert_eq!(routes[0], "pan", "{routes:?}");
  // a palm after the press: only it goes
  c.ok(at("touch", "down", 500.0, 1100.0));
  c.ok(at("touch", "move", 560.0, 1110.0));
  c.ok(at("touch", "up", 560.0, 1120.0));
  c.ok(at("pen", "down", 700.0, 1200.0));
  c.ok(at("pen", "move", 740.0, 1210.0));
  c.ok(at("pen", "up", 740.0, 1210.0));
  assert_eq!(
    quit(app, c, &notebook),
    before + 2,
    "the finger stroke before the press and the pen stroke"
  );
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn choosing_the_hand_keeps_the_finger_stroke_before_it() {
  let (_dir, notebook, before, app, mut c) = open_fixture("palm-hand");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let at = |kind: &str, phase: &str, x: f32, t: f64| {
    json!({"cmd": "pointer", "kind": kind, "phase": phase, "px": true,
      "samples": [{"x": x, "y": 400.0, "t_ms": t, "pressure": 0.5}]})
  };
  c.ok(at("touch", "down", 300.0, 1000.0));
  c.ok(at("touch", "move", 360.0, 1010.0));
  c.ok(at("touch", "up", 360.0, 1020.0));
  // the hand keeps the editor's pen tool, yet choosing it is the user's own action
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  c.ok(at("pen", "down", 700.0, 1200.0));
  c.ok(at("pen", "move", 740.0, 1210.0));
  c.ok(at("pen", "up", 740.0, 1210.0));
  assert_eq!(
    quit(app, c, &notebook),
    before + 2,
    "the finger stroke and the pen stroke"
  );
}

fn finger_stroke_then_click(name: &str, click: impl Fn(&Value) -> (f32, f32)) -> (usize, f64, f64) {
  finger_stroke_then_input(
    name,
    |_| {},
    |c, state| {
      let (x, y) = click(state);
      c.ok(json!({"cmd": "click", "x": x, "y": y}));
    },
  )
}

/// Returns the strokes added and the zoom before and after the intervening input.
fn finger_stroke_then_input(
  name: &str,
  before_touch: impl Fn(&mut Client),
  input: impl Fn(&mut Client, &Value),
) -> (usize, f64, f64) {
  let (_dir, notebook, before, app, mut c) = open_fixture(name);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  // zoomed in, so that Fit width changes the zoom
  c.ok(json!({"cmd": "wheel", "x": 400.0, "y": 300.0, "dy": 3, "unit": "lines", "ctrl": true}));
  c.ok(json!({"cmd": "wait_idle"}));
  let at = |kind: &str, phase: &str, x: f32, t: f64| {
    json!({"cmd": "pointer", "kind": kind, "phase": phase, "px": true,
      "samples": [{"x": x, "y": 400.0, "t_ms": t, "pressure": 0.5}]})
  };
  before_touch(&mut c);
  c.ok(at("touch", "down", 300.0, 1000.0));
  c.ok(at("touch", "move", 360.0, 1010.0));
  c.ok(at("touch", "up", 360.0, 1020.0));
  let state = c.ok(json!({"cmd": "state"}));
  input(&mut c, &state);
  let zoom = c.ok(json!({"cmd": "state"}))["zoom"].as_f64().unwrap();
  c.ok(at("pen", "down", 700.0, 1200.0));
  c.ok(at("pen", "move", 740.0, 1210.0));
  c.ok(at("pen", "up", 740.0, 1210.0));
  (quit(app, c, &notebook) - before, state["zoom"].as_f64().unwrap(), zoom)
}

fn centre(r: &Value) -> (f32, f32) {
  let v = |i: usize| r[i].as_f64().unwrap() as f32;
  (v(0) + v(2) / 2.0, v(1) + v(3) / 2.0)
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn fit_width_keeps_the_finger_stroke_before_it() {
  // toolbar: Open file, Open folder, Fit width, ...
  let (added, before, after) = finger_stroke_then_click("palm-fit", |s| centre(&s["toolbar"][2]));
  assert_ne!(before, after, "the click hit Fit width");
  assert_eq!(added, 2, "the finger stroke and the pen stroke");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_press_on_the_page_list_keeps_the_finger_stroke_before_it() {
  // the empty part of the page list, left of the canvas, below the fixture's few rows
  let (added, ..) = finger_stroke_then_click("palm-list", |s| {
    let canvas = &s["canvas"];
    let v = |i: usize| canvas[i].as_f64().unwrap() as f32;
    (v(0) / 2.0, v(1) + v(3) - 20.0)
  });
  assert_eq!(added, 2, "the finger stroke and the pen stroke");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn modifier_press_keeps_the_finger_stroke_before_it() {
  let (added, ..) = finger_stroke_then_input(
    "palm-shift",
    |_| {},
    |c, _| {
      c.ok(json!({"cmd": "modifiers", "shift": true, "control": false}));
      c.ok(json!({"cmd": "modifiers", "shift": false, "control": false}));
    },
  );
  assert_eq!(added, 2, "the finger stroke and the pen stroke");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn modifier_release_still_allows_palm_retraction() {
  let (added, ..) = finger_stroke_then_input(
    "palm-release",
    |c| {
      c.ok(json!({"cmd": "modifiers", "shift": true, "control": true}));
    },
    |c, _| {
      c.ok(json!({"cmd": "modifiers", "shift": false, "control": true}));
    },
  );
  assert_eq!(added, 1, "only the pen stroke");
}

/// Strokes in the store that are not in `before`.
fn new_strokes(notebook: &Path, before: &[Stroke]) -> Vec<Stroke> {
  let store = Store::open(FsStorage::new(notebook), Uuid::new_v4()).unwrap();
  let notebook = store.notebook();
  let blocks = notebook.pages().flat_map(|p| &p.blocks);
  let strokes = blocks.filter_map(|b| match &b.content {
    BlockContent::Ink(ink) => Some(&ink.strokes),
    _ => None,
  });
  let known: Vec<_> = before.iter().map(|s| s.id).collect();
  strokes.flatten().filter(|s| !known.contains(&s.id)).cloned().collect()
}

fn click_pen_row(c: &mut Client, name: &str) {
  let state = state(c);
  let (x, y) = centre(&state["pen_row"][name]);
  c.ok(json!({"cmd": "click", "x": x, "y": y}));
  c.ok(json!({"cmd": "wait_idle"}));
}

fn click_settings_button(c: &mut Client) {
  let state = state(c);
  let (x, y) = centre(&state["settings_button"]);
  c.ok(json!({"cmd": "click", "x": x, "y": y}));
  c.ok(json!({"cmd": "wait_idle"}));
}

fn click_settings_item(c: &mut Client, name: &str) {
  let state = state(c);
  let (x, y) = centre(&state["settings_items"][name]);
  c.ok(json!({"cmd": "click", "x": x, "y": y}));
  c.ok(json!({"cmd": "wait_idle"}));
}

/// Presses the pen and draws a zigzag with a rising pressure; the caller lifts it.
fn pressed_zigzag(c: &mut Client, y: f32) {
  let at =
    |i: usize| json!({"x": 300.0 + 12.0 * i as f32, "y": y + 20.0 * (i % 2) as f32, "pressure": i as f32 / 10.0});
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "samples": [at(0)]}));
  let rest: Vec<Value> = (1..=10).map(at).collect();
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "samples": rest}));
}

fn canvas_png(c: &mut Client, dir: &Path) -> image::RgbaImage {
  let path = dir.join("canvas.png");
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "screenshot", "path": path}));
  image::open(&path).unwrap().into_rgba8()
}

/// Pixels that are clearly red.
fn red_pixels(img: &image::RgbaImage) -> usize {
  img.pixels().filter(|p| p[0] > 150 && p[1] < 100 && p[2] < 100).count()
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn pen_settings_draw_and_survive_a_restart() {
  let dir = TempDir::new("pen-settings");
  let notebook = fixture_notebook(&dir);
  let before = new_strokes(&notebook, &[]);
  let config = match cfg!(target_os = "macos") {
    true => dir.join("home/Library/Application Support"),
    false => dir.join("config"),
  };
  let settings_file = config.join("oxnote").join("settings.json");
  std::fs::create_dir_all(settings_file.parent().unwrap()).unwrap();
  std::fs::write(&settings_file, r#"{"pen": {"color": "black", "wid"#).unwrap();

  let (app, mut c) = start_fixture(&dir, &notebook);
  let defaults: Value = serde_json::from_str(&oxnote_editor::Settings::default().to_json()).unwrap();
  assert_eq!(state(&mut c)["settings"], defaults, "a broken file is the defaults");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let pen_row = state(&mut c)["pen_row"].clone();
  for k in pen_row.as_object().unwrap().keys() {
    assert!(!k.starts_with("response:"), "pressure left the toolbar: {k}");
  }
  for control in ["color:red", "width:1"] {
    click_pen_row(&mut c, control);
  }
  click_settings_button(&mut c);
  assert_eq!(state(&mut c)["settings_open"], true);
  click_settings_item(&mut c, "response:strong");
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], false);
  let chosen = state(&mut c)["settings"].clone();
  assert_eq!(
    chosen["pen"],
    json!({"color": "red", "width_mm": 1.0, "response": "strong"})
  );
  assert_eq!(chosen["pencil"]["response"], "strong");
  assert_eq!(
    chosen["pencil"]["color"], defaults["pencil"]["color"],
    "each tool has its own"
  );
  assert_eq!(chosen["highlighter"], defaults["highlighter"]);
  // another tool and back: the pen's settings are still there
  c.ok(json!({"cmd": "tool", "name": "eraser"}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let blank = red_pixels(&canvas_png(&mut c, &dir));
  pressed_zigzag(&mut c, 300.0);
  let wet = red_pixels(&canvas_png(&mut c, &dir)) - blank;
  c.ok(pen("up", &[]));
  let committed = canvas_png(&mut c, &dir);
  let drawn = red_pixels(&committed) - blank;
  assert!(drawn > 300, "{drawn} red pixels");
  assert!(wet.abs_diff(drawn) * 100 <= drawn, "wet {wet}, committed {drawn}");
  stop(app, c);

  let style = oxnote_editor::Settings::parse(&std::fs::read_to_string(&settings_file).unwrap()).style(InkTool::Pen);
  let strokes = new_strokes(&notebook, &before);
  assert_eq!(strokes.len(), 1);
  let check = |s: &Stroke| {
    assert_eq!((s.tool, s.color, s.width), (InkTool::Pen, style.color, style.width));
    for p in s.points.iter() {
      assert_eq!(p.factor(), oxnote_editor::Response::Strong.factor(p.pressure.unwrap()));
    }
  };
  check(&strokes[0]);

  let (app, mut c) = start_fixture(&dir, &notebook);
  assert_eq!(state(&mut c)["settings"], chosen, "after a restart");
  assert!(
    canvas_png(&mut c, &dir) == committed,
    "reopened ink looks as it was drawn"
  );
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  pressed_zigzag(&mut c, 400.0);
  c.ok(pen("up", &[]));
  stop(app, c);
  let strokes = new_strokes(&notebook, &before);
  assert_eq!(strokes.len(), 2);
  strokes.iter().for_each(check);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_canvas_stays_when_the_tool_changes() {
  let (_dir, _, _, app, mut c) = open_fixture("pen-row");
  let hand = state(&mut c);
  assert_eq!(hand["pen_row"], json!({}), "the hand has nothing to choose");
  for (tool, controls) in [
    ("pen", 13),
    ("eraser", 0),
    ("pencil", 13),
    ("highlighter", 9),
    ("text", 0),
  ] {
    c.ok(json!({"cmd": "tool", "name": tool}));
    c.ok(json!({"cmd": "wait_idle"}));
    let s = state(&mut c);
    assert_eq!(s["pen_row"].as_object().unwrap().len(), controls, "{tool}: {s}");
    assert_eq!(s["canvas"], hand["canvas"], "{tool}");
  }
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn settings_panel_keyboard_escape_click_outside_and_narrow_fit() {
  let (_dir, _, _, app, mut c) = open_fixture("settings-panel");
  let s0 = state(&mut c);
  assert_eq!(s0["settings_open"], false);
  assert_eq!(s0["settings"]["pen"]["response"], "normal");

  // gear button sits at the end of the toolbar and fits inside 1280x800
  let gear = s0["settings_button"].as_array().unwrap();
  let gx = gear[0].as_f64().unwrap();
  let gw = gear[2].as_f64().unwrap();
  assert!(gx > 1000.0 && gx + gw <= 1280.0, "gear at toolbar end: {gear:?}");

  // keyboard: Tab to gear button, Enter opens panel and focuses Normal, ArrowDown selects Strong, Escape returns focus
  c.ok(json!({"cmd": "key", "keys": "tab"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["focus"], "settings_button");
  c.ok(json!({"cmd": "key", "keys": "enter"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let open = state(&mut c);
  assert_eq!(open["settings_open"], true);
  assert_eq!(open["focus"], "response:normal");
  c.ok(json!({"cmd": "key", "keys": "down"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let after_down = state(&mut c);
  assert_eq!(after_down["focus"], "response:strong");
  assert_eq!(after_down["settings"]["pen"]["response"], "strong");
  assert_eq!(after_down["settings"]["pencil"]["response"], "strong");
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let closed = state(&mut c);
  assert_eq!(closed["settings_open"], false);
  assert_eq!(closed["focus"], "settings_button", "Escape returns focus to the opener");

  // reopen with Space on the focused gear button, then click outside on the canvas closes it
  c.ok(json!({"cmd": "key", "keys": "space"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], true);
  let (cx, cy) = centre(&state(&mut c)["canvas"]);
  c.ok(json!({"cmd": "click", "x": cx, "y": cy}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], false, "click outside closes settings");

  // pen down on canvas also closes an open settings panel
  click_settings_button(&mut c);
  assert_eq!(state(&mut c)["settings_open"], true);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(
    json!({"cmd": "pointer", "kind": "pen", "phase": "down", "samples": [{"x": 120.0, "y": 120.0, "pressure": 0.4}]}),
  );
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up", "samples": []}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], false, "pen down closes settings");

  // narrow window: gear button and settings panel stay within the window bounds
  c.ok(json!({"cmd": "resize", "width": 800.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  click_settings_button(&mut c);
  let narrow = state(&mut c);
  assert_eq!(narrow["settings_open"], true);
  let gear = narrow["settings_button"].as_array().unwrap();
  let panel = narrow["settings_panel"].as_array().unwrap();
  assert!(
    gear[0].as_f64().unwrap() + gear[2].as_f64().unwrap() <= 800.5,
    "gear fits narrow window: {gear:?}"
  );
  assert!(
    panel[0].as_f64().unwrap() >= 0.0 && panel[0].as_f64().unwrap() + panel[2].as_f64().unwrap() <= 800.5,
    "settings panel fits narrow window: {panel:?}"
  );
  for name in ["response:off", "response:normal", "response:strong"] {
    let r = narrow["settings_items"][name].as_array().unwrap();
    assert!(
      r[2].as_f64().unwrap() > 100.0 && r[3].as_f64().unwrap() > 20.0,
      "{name}: {r:?}"
    );
  }
  // below 600 px the Settings panel shrinks to stay inside the window
  c.ok(json!({"cmd": "resize", "width": 540.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let very_narrow = state(&mut c);
  let panel = very_narrow["settings_panel"].as_array().unwrap();
  assert!(
    panel[0].as_f64().unwrap() >= 0.0 && panel[0].as_f64().unwrap() + panel[2].as_f64().unwrap() <= 540.5,
    "settings panel fits below 600 px: {panel:?}"
  );
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn choosing_a_colour_keeps_the_finger_stroke_before_it() {
  let (added, ..) = finger_stroke_then_click("palm-colour", |s| centre(&s["pen_row"]["color:red"]));
  assert_eq!(added, 2, "the finger stroke and the pen stroke");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn opening_settings_keeps_the_finger_stroke_before_it() {
  let (added, ..) = finger_stroke_then_click("palm-settings", |s| centre(&s["settings_button"]));
  assert_eq!(added, 2, "the finger stroke and the pen stroke");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn settings_close_restores_viewer_focus_and_shortcuts() {
  let (_dir, notebook, _, app, mut c) = open_fixture("settings-focus-close");
  let initial = strokes(&notebook);

  // 1. Ctrl+, toggles Settings open and returns focus to viewer on close
  c.ok(json!({"cmd": "key", "keys": "ctrl-,"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], true);
  assert_eq!(state(&mut c)["focus"], "response:normal");
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], false);
  assert_eq!(state(&mut c)["focus"], "viewer");

  // 2. Click outside on non-canvas chrome (toolbar Fit width) closes Settings and restores viewer focus
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  click_settings_button(&mut c);
  assert_eq!(state(&mut c)["settings_open"], true);
  let (fx, fy) = centre(&state(&mut c)["toolbar"][2]);
  c.ok(json!({"cmd": "click", "x": fx, "y": fy}));
  c.ok(json!({"cmd": "wait_idle"}));
  let after_chrome = state(&mut c);
  assert_eq!(after_chrome["settings_open"], false);
  assert_eq!(
    after_chrome["focus"], "viewer",
    "non-canvas chrome click restores viewer focus"
  );
  // shortcut still works after chrome close
  c.ok(json!({"cmd": "key", "keys": "ctrl-,"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], true, "Ctrl+, works after chrome close");

  // 3. Pen stroke on canvas closes Settings, restores viewer focus, and Ctrl+Z undoes the stroke
  c.ok(
    json!({"cmd": "pointer", "kind": "pen", "phase": "down", "samples": [{"x": 160.0, "y": 160.0, "pressure": 0.4}]}),
  );
  c.ok(
    json!({"cmd": "pointer", "kind": "pen", "phase": "move", "samples": [{"x": 220.0, "y": 170.0, "pressure": 0.4}]}),
  );
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up", "samples": []}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], false);
  assert_eq!(state(&mut c)["focus"], "viewer", "pen down restores viewer focus");
  assert_eq!(strokes(&notebook), initial + 1);
  c.ok(json!({"cmd": "key", "keys": "ctrl-z"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(strokes(&notebook), initial, "Ctrl+Z works after pen-down close");

  // 4. Touch pan on canvas (after pen was seen -> Pan mode) closes Settings and restores viewer focus
  click_settings_button(&mut c);
  assert_eq!(state(&mut c)["settings_open"], true);
  let td = c.ok(
    json!({"cmd": "pointer", "kind": "touch", "phase": "down", "samples": [{"x": 200.0, "y": 200.0, "t_ms": 2000.0}]}),
  );
  assert_eq!(td["route"], "gesture");
  let tm = c.ok(
    json!({"cmd": "pointer", "kind": "touch", "phase": "move", "samples": [{"x": 200.0, "y": 240.0, "t_ms": 2016.0}]}),
  );
  assert_eq!(tm["route"], "view");
  c.ok(
    json!({"cmd": "pointer", "kind": "touch", "phase": "up", "samples": [{"x": 200.0, "y": 240.0, "t_ms": 2032.0}]}),
  );
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], false, "touch pan closes settings");
  assert_eq!(state(&mut c)["focus"], "viewer", "touch pan restores viewer focus");

  // 5. Clicking Sync button closes Settings (mutual exclusion) and keeps viewer focus
  click_settings_button(&mut c);
  assert_eq!(state(&mut c)["settings_open"], true);
  let tb = state(&mut c)["toolbar"].as_array().unwrap().clone();
  // Sync button sits immediately before info and gear button
  let (sx, sy) = centre(&tb[tb.len() - 3]);
  c.ok(json!({"cmd": "click", "x": sx, "y": sy}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], false, "Sync closes Settings");
  assert_eq!(state(&mut c)["focus"], "viewer", "Sync click keeps viewer focus");

  // 6. Changing pressure while Hand is selected applies to Pencil strokes
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  c.ok(json!({"cmd": "wait_idle"}));
  click_settings_button(&mut c);
  click_settings_item(&mut c, "response:strong");
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let before = new_strokes(&notebook, &[]);
  c.ok(json!({"cmd": "tool", "name": "pencil"}));
  c.ok(json!({"cmd": "wait_idle"}));
  pressed_zigzag(&mut c, 320.0);
  c.ok(pen("up", &[]));
  c.ok(json!({"cmd": "wait_idle"}));
  let added = new_strokes(&notebook, &before);
  assert_eq!(added.len(), 1);
  assert_eq!(added[0].tool, InkTool::Pencil);
  for p in added[0].points.iter() {
    assert_eq!(p.factor(), oxnote_editor::Response::Strong.factor(p.pressure.unwrap()));
  }

  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn settings_does_not_interfere_with_text_box_keys() {
  let (_dir, notebook, _, app, mut c) = open_fixture("settings-textbox");
  let text_of = |nb: &Path| -> String {
    let store = Store::open(FsStorage::new(nb), Uuid::new_v4()).unwrap();
    let nb = store.notebook();
    nb.pages()
      .flat_map(|p| &p.blocks)
      .filter_map(|b| match &b.content {
        BlockContent::Text(t) => Some(t.plain_text()),
        _ => None,
      })
      .collect::<Vec<_>>()
      .join("\n")
  };

  // Start typing in a new text box; Tab must not focus the gear button or let Space hijack typing
  c.ok(json!({"cmd": "type", "x": 140.0, "y": 420.0, "text": "hello"}));
  c.ok(json!({"cmd": "key", "keys": "tab"}));
  c.ok(json!({"cmd": "key", "keys": "space"}));
  c.ok(json!({"cmd": "key", "keys": "w"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(
    state(&mut c)["settings_open"],
    false,
    "Tab + Space during text edit does not open Settings"
  );
  assert!(
    text_of(&notebook).contains("hello w"),
    "text kept: {}",
    text_of(&notebook)
  );

  // Open Settings while text box is active, press keys that must not mutate the text box
  click_settings_button(&mut c);
  assert_eq!(state(&mut c)["settings_open"], true);
  c.ok(json!({"cmd": "key", "keys": "x"}));
  c.ok(json!({"cmd": "key", "keys": "backspace"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], true);
  let after = text_of(&notebook);
  assert!(
    after.contains("hello w") && !after.contains("hello wx"),
    "text untouched while Settings open: {after}"
  );

  // Escape closes Settings and returns focus cleanly to gear button
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], false);
  assert_eq!(state(&mut c)["focus"], "settings_button");
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn another_notebook_keeps_the_selected_tool() {
  let (dir, _, _, app, mut c) = open_fixture("tool-kept");
  c.ok(json!({"cmd": "tool", "name": "highlighter"}));
  let other = dir.join("other.oxnote");
  // a notebook id of its own: the first one is still locked by this app while the next loads
  let mut nb = oxnote_core::Notebook::new("Other");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![ink_page(3)],
  }));
  let mut store = Store::create(FsStorage::new(&other), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let before = new_strokes(&other, &[]);
  c.ok(json!({"cmd": "open", "path": other}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["tool"], "highlighter");
  pen_stroke(&mut c, json!({}));
  stop(app, c);
  let tools: Vec<_> = new_strokes(&other, &before).iter().map(|s| s.tool).collect();
  assert_eq!(tools, [InkTool::Highlighter]);
}

/// Resizing the window only uncovers what is drawn already: no frame is rendered for it and the canvas window, which
/// the surface is bound to, stays as it is.
#[cfg(windows)]
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
#[allow(unsafe_code, reason = "Win32 FFI: finds and resizes the app's window")]
fn resizing_the_window_renders_no_frame() {
  use windows::Win32::Foundation::{HWND, RECT};
  use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetClientRect, GetWindowThreadProcessId, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos,
  };
  use windows::core::w;

  let dir = TempDir::new("resize");
  let notebook = fixture_notebook(&dir);
  let mut app = App::start(&dir);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));

  let canvas_of = |window: HWND| unsafe { FindWindowExW(Some(window), None, w!("oxnote_canvas"), None) };
  let mut window = HWND::default();
  let canvas = loop {
    // SAFETY: plain window queries; `pid` outlives the call
    window = unsafe { FindWindowExW(None, Some(window), None, None) }.expect("the app's window");
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    if pid == app.child.id()
      && let Ok(canvas) = canvas_of(window)
    {
      break canvas;
    }
  };
  let size = |hwnd: HWND| {
    let mut r = RECT::default();
    // SAFETY: `r` outlives the call
    unsafe { GetClientRect(hwnd, &mut r) }.unwrap();
    (r.right, r.bottom)
  };
  let shown = |c: &mut Client| state(c)["size_px"][0].as_i64().unwrap() as i32;
  // every size has another width; the app counts in physical pixels, this process in logical ones
  let resize = |c: &mut Client, w: i32, h: i32| {
    let was = shown(c);
    // SAFETY: the window belongs to the app, which runs until the end of the test
    unsafe { SetWindowPos(window, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) }.unwrap();
    let started = Instant::now();
    while shown(c) == was {
      assert!(started.elapsed() < QUICK, "the view does not follow the window");
      std::thread::sleep(Duration::from_millis(10));
    }
  };
  resize(&mut c, 1000, 700);
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "stats", "reset": true}));
  let before = size(canvas);
  for i in 0..10 {
    resize(&mut c, 900 + i * 13, 600 + i * 7);
  }
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(size(canvas), before, "the canvas window was resized");
  let frames = &c.ok(json!({"cmd": "stats"}))["frame_ms"]["n"];
  assert_eq!(frames, 0, "frames rendered while resizing");
  stop(app, c);
}

/// Holds up a running app's save of `notebook`: the save's temporary index file is a pipe, which it can only open once
/// somebody reads. That save then fails (a pipe cannot be synced) and the app writes the snapshot again.
#[cfg(unix)]
struct HeldSave(PathBuf);

#[cfg(unix)]
impl HeldSave {
  /// Opens `notebook`, draws a stroke and switches pages, whose save now waits.
  fn start(dir: &Path, notebook: &Path, app: &App, c: &mut Client) -> HeldSave {
    c.ok(json!({"cmd": "open", "path": notebook}));
    c.ok(json!({"cmd": "wait_idle"}));
    c.ok(json!({"cmd": "tool", "name": "pen"}));
    pen_stroke(c, json!({}));
    c.ok(json!({"cmd": "wait_idle"}));
    let index = snapshot_index(dir, notebook);
    let pipe = index.with_file_name(format!("index.bin.{}.tmp", app.child.id()));
    assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    c.ok(json!({"cmd": "page", "index": 1}));
    HeldSave(pipe)
  }

  fn release(self) {
    std::fs::read(self.0).unwrap();
  }

  /// From another thread after `delay`, while this one waits for the app.
  fn release_after(self, delay: Duration) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
      std::thread::sleep(delay);
      self.release();
    })
  }
}

/// The app without idle saves, and a client that expects answers within [`QUICK`].
#[cfg(unix)]
fn start_quick(dir: &Path) -> (App, Client) {
  let mut app = App::start_env(dir, &["--readback"], &[("OXNOTE_IDLE_FLUSH_MS", "3600000")]);
  let (port, token) = app.info();
  let mut c = Client::connect(port, QUICK).unwrap();
  c.ok(json!({"token": token}));
  (app, c)
}

/// M14-6 review: notebook A -> B -> A while A is still being saved. B is usable at once and every stroke the app
/// takes is kept; A opens writable again.
#[cfg(unix)]
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_notebook_still_being_saved_blocks_neither_the_next_nor_its_own_reopening() {
  let dir = TempDir::new("drain-switch");
  let a = synthetic_memory_notebook(&dir, false);
  let b = fixture_notebook(&dir);
  let before = (strokes(&a), strokes(&b));
  let (app, mut c) = start_quick(&dir);
  let held = HeldSave::start(&dir, &a, &app, &mut c);

  c.ok(json!({"cmd": "open", "path": b}));
  let started = Instant::now();
  // refused until B's page is there, never taken and dropped
  while c.ok(pen("down", &[(300.0, 300.0)]))["inking"] != true {
    c.ok(pen("up", &[]));
    assert!(started.elapsed() < QUICK, "B takes no pen while A is saved");
    std::thread::sleep(Duration::from_millis(10));
  }
  c.ok(pen("move", &[(350.0, 320.0)]));
  c.ok(pen("up", &[(400.0, 330.0)]));

  let released = held.release_after(Duration::from_secs(1));
  c.ok(json!({"cmd": "open", "path": a}));
  released.join().unwrap();
  c.ok(json!({"cmd": "wait_idle"}));
  pen_stroke(&mut c, json!({}));
  stop(app, c);
  assert_eq!(strokes(&b), before.1 + 1, "the stroke drawn while A was saved");
  assert_eq!(strokes(&a), before.0 + 2, "A opened writable again");
}

/// M14-6 review: quitting waits for every notebook still being saved, however long GPUI would wait.
#[cfg(unix)]
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn quit_finishes_the_save_of_a_replaced_notebook() {
  let dir = TempDir::new("drain-quit");
  let a = synthetic_memory_notebook(&dir, false);
  let b = fixture_notebook(&dir);
  let (mut app, mut c) = start_quick(&dir);
  let held = HeldSave::start(&dir, &a, &app, &mut c);
  let before = std::fs::read(snapshot_index(&dir, &a)).unwrap();
  c.ok(json!({"cmd": "open", "path": b}));
  c.ok(json!({"cmd": "quit"}));
  std::thread::sleep(Duration::from_secs(1));
  assert!(app.child.try_wait().unwrap().is_none(), "the app left a save behind");
  held.release();
  assert!(app.wait_exit(Duration::from_secs(30)).success());
  assert_ne!(std::fs::read(snapshot_index(&dir, &a)).unwrap(), before);
}

/// M14-6 review: once the window let go of a notebook, its page goes from the canvas, which takes no pen input.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_closed_page_stops_looking_editable() {
  let (_dir, notebook, before, mut app, mut c) = open_fixture("closed-page");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  assert!(!state(&mut c)["content"].is_null());
  // opening it again closes it first, then fails
  let header = std::fs::read(notebook.join("oxnote.json")).unwrap();
  std::fs::write(notebook.join("oxnote.json"), b"damaged").unwrap();
  let answer = c.send(&json!({"cmd": "open", "path": notebook})).unwrap();
  assert_eq!(answer["ok"], false, "{answer}");
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(state(&mut c)["content"].is_null(), "the closed page is still shown");
  assert_eq!(c.ok(pen("down", &[(300.0, 300.0)]))["inking"], false);
  c.ok(pen("up", &[(310.0, 300.0)]));
  // and it opens again
  std::fs::write(notebook.join("oxnote.json"), header).unwrap();
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "quit"}));
  assert!(app.wait_exit(Duration::from_secs(30)).success());
  assert_eq!(strokes(&notebook), before + 1);
}

/// M14-6: a notebook without pages leaves the canvas empty without announcing a page.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_notebook_without_pages_does_not_wait_for_one() {
  let (dir, _, _, app, mut c) = open_fixture("no-pages");
  let empty = dir.join("empty.oxnote");
  Store::create(FsStorage::new(&empty), oxnote_core::NotebookId::new(), Uuid::new_v4()).unwrap();
  c.ok(json!({"cmd": "open", "path": empty}));
  c.ok(json!({"cmd": "wait_idle"}));
  let state = state(&mut c);
  assert!(state["content"].is_null(), "{state}");
  assert_eq!(state["awaits_page"], false);
  stop(app, c);
}

/// M14-6: a stroke in progress when the next notebook is ready stays on the page it was started on.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_stroke_in_progress_is_kept_by_the_notebook_it_was_started_in() {
  let (dir, notebook, before, app, mut c) = open_fixture("stroke-switch");
  let other_dir = dir.join("other");
  std::fs::create_dir_all(&other_dir).unwrap();
  let other = fixture_notebook(&other_dir);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(pen("down", &[(300.0, 300.0)]));
  c.ok(pen("move", &[(350.0, 320.0)]));
  c.ok(json!({"cmd": "open", "path": other}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(pen("move", &[(400.0, 330.0)]));
  c.ok(pen("up", &[(410.0, 330.0)]));
  stop(app, c);
  assert_eq!((strokes(&notebook), strokes(&other)), (before + 1, before));
}

/// [`pointer`] with an event time (ms), as real pens and fingers have.
fn pointer_at(kind: &str, phase: &str, at: (f32, f32), t_ms: u64) -> Value {
  let sample = json!({"x": at.0, "y": at.1, "pressure": 0.5, "t_ms": t_ms});
  json!({"cmd": "pointer", "kind": kind, "phase": phase, "samples": [sample]})
}

fn snapped(c: &mut Client) -> bool {
  state(c)["snapped"].as_bool().unwrap()
}

/// Presses `kind` and draws a slightly crooked box from (300, y) on, 8 ms from sample to sample; the caller goes on
/// from its last point. Also returns when that was sent, at the latest, and its event time.
fn crooked_box(c: &mut Client, kind: &str, y: f32) -> ((f32, f32), Instant, u64) {
  let corners = [
    (300.0, y),
    (420.0, y + 2.0),
    (419.0, y + 80.0),
    (301.0, y + 79.0),
    (300.0, y + 1.0),
  ];
  let mut t = 1000;
  c.ok(pointer_at(kind, "down", corners[0], t));
  let mut sent = Instant::now();
  for w in corners.windows(2) {
    for k in (1..=20).map(|k| k as f32 / 20.0) {
      let to = (w[0].0 + (w[1].0 - w[0].0) * k, w[0].1 + (w[1].1 - w[0].1) * k);
      t += 8;
      sent = Instant::now();
      c.ok(pointer_at(kind, "move", to, t));
    }
  }
  (corners[4], sent, t)
}

/// Waits without sending anything until the stroke in progress snapped.
fn until_snapped(c: &mut Client) {
  let started = Instant::now();
  while !snapped(c) {
    assert!(started.elapsed() < Duration::from_secs(5), "never snapped");
    std::thread::sleep(Duration::from_millis(10));
  }
}

/// M18-1: the app itself notices that a pointer at rest, which sends nothing, was held long enough.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_stroke_held_still_snaps_to_a_shape() {
  let dir = TempDir::new("hold");
  let notebook = fixture_notebook(&dir);
  let before = new_strokes(&notebook, &[]);
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  for (kind, y) in [("mouse", 300.0), ("pen", 420.0)] {
    let ((x, end), held, t) = crooked_box(&mut c, kind, y);
    until_snapped(&mut c);
    let held = held.elapsed();
    assert!(held >= Duration::from_millis(450), "{kind}: snapped after {held:?}");
    let preview = canvas_png(&mut c, &dir);
    // a trembling hand keeps it
    c.ok(pointer_at(kind, "move", (x + 1.0, end), t + 1000));
    assert!(snapped(&mut c) && canvas_png(&mut c, &dir) == preview, "{kind}");
    c.ok(pointer(kind, "up", &[], json!({})));
    assert!(!snapped(&mut c));
    // the stored points are on a grid of 1/256 pt, so edges may differ by a shade
    let stored = canvas_png(&mut c, &dir);
    let differs = |(a, b): &(&image::Rgba<u8>, &image::Rgba<u8>)| (0..3).any(|i| a[i].abs_diff(b[i]) > 24);
    let differing = preview.pixels().zip(stored.pixels()).filter(differs).count();
    assert!(differing <= 20, "{kind}: {differing} pixels are not as previewed");
  }
  // moving on after the snap: the ink as drawn
  let ((x, y), _, t) = crooked_box(&mut c, "pen", 540.0);
  until_snapped(&mut c);
  c.ok(pointer_at("pen", "move", (x + 40.0, y + 30.0), t + 1000));
  assert!(!snapped(&mut c));
  c.ok(pen("up", &[]));
  stop(app, c);
  let mut points: Vec<usize> = new_strokes(&notebook, &before).iter().map(|s| s.points.len()).collect();
  assert_eq!(points.len(), 3);
  assert!(points.pop().unwrap() > 5, "ink");
  assert_eq!(points, [5, 5], "two boxes");
}

/// M18-2: the app reads the text lines of the PDF page in view by itself, so a highlighter stroke along one marks it.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_highlighter_marks_a_line_of_pdf_text() {
  use oxnote_editor::{Editor, PdfInsert};
  let dir = TempDir::new("highlight");
  let notebook = dir.join("pdf.oxnote");
  let mut nb = oxnote_core::Notebook::new("PDF");
  let page = oxnote_core::Page::new("P");
  let page_id = page.id;
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(page_id).unwrap();
  let pdf = oxnote_pdf::testpdf::lecture_v1();
  let options = PdfInsert {
    pages: Some(1..2),
    ..Default::default()
  };
  ed.insert_pdf(&pdf, oxnote_core::Point::new(0.0, 60.0), options)
    .unwrap();
  drop(ed);

  let line = oxnote_pdf::open(pdf).unwrap().lines(1).unwrap().lines[5].clone();
  let (x0, x1) = line.span().unwrap();
  let y = 60.0 + 0.5 * (line.top() + line.bottom());
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "tool", "name": "highlighter"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let s = state(&mut c);
  let ((ox, oy), k) = (origin(&s), px_per_pt(&s));
  let at = |x: f32| (((f64::from(x) - ox) * k) as f32, ((f64::from(y) - oy) * k) as f32);
  c.ok(pen("down", &[at(x0)]));
  let rest: Vec<_> = (1..=20).map(|i| at(x0 + (x1 - x0) * i as f32 / 20.0)).collect();
  c.ok(pen("move", &rest));
  c.ok(pen("up", &[]));
  stop(app, c);
  let strokes = new_strokes(&notebook, &[]);
  assert_eq!(strokes.len(), 1);
  assert_eq!(strokes[0].tool, InkTool::Highlighter);
  let (got, want) = (strokes[0].width, 1.1 * line.height());
  assert!((got - want).abs() < 0.01, "{got} pt wide, the line needs {want}");
}

/// M18-1: the app saw no sample for long enough, but the lift says that it came right after the last one: a stall, not
/// a rest.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_stroke_that_never_rested_is_stored_as_drawn() {
  let dir = TempDir::new("stall");
  let notebook = fixture_notebook(&dir);
  let before = new_strokes(&notebook, &[]);
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let (at, _, t) = crooked_box(&mut c, "pen", 300.0);
  until_snapped(&mut c);
  // the last sample again, as every lift has a position
  c.ok(pointer_at("pen", "up", at, t + 16));
  stop(app, c);
  let new = new_strokes(&notebook, &before);
  assert_eq!(new.len(), 1);
  let points = &new[0].points;
  assert!(points.iter().all(|p| p.pressure.is_some()), "ink, which has pressure");
  assert_ne!(points.first(), points.last(), "not closed");
}

/// M18-1: what the Windows window procedure draws of a stroke in progress ([`PenInput::wet`], one number of points)
/// is the shape while the stroke is snapped, its ink otherwise, and nothing once a page is chosen.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_pen_input_draws_the_snapped_shape() {
  let dir = TempDir::new("pen-input");
  let notebook = fixture_notebook(&dir);
  let mut app = App::start_env(&dir, &["--readback"], &[("OXNOTE_PEN_INPUT", "1")]);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let wet = |c: &mut Client| state(c)["pen_wet"].as_u64();

  let ((x, y), _, t) = crooked_box(&mut c, "pen", 300.0);
  assert_eq!(wet(&mut c), Some(81), "ink");
  until_snapped(&mut c);
  assert_eq!(wet(&mut c), Some(5), "the shape");
  c.ok(pointer_at("pen", "move", (x + 40.0, y + 30.0), t + 1000));
  assert_eq!(wet(&mut c), Some(82), "all the ink again");
  c.ok(pointer_at("pen", "up", (x + 40.0, y + 30.0), t + 1008));
  assert_eq!(wet(&mut c), None);

  crooked_box(&mut c, "pen", 420.0);
  until_snapped(&mut c);
  // the fixture has one page, opened again like any other
  c.ok(json!({"cmd": "page", "index": 0}));
  assert_eq!(wet(&mut c), None, "the pen is still down");
  c.ok(pointer_at("pen", "up", (x, y), 9000));
  stop(app, c);
}

fn start_with_pen_input(dir: &Path) -> (App, Client) {
  let mut app = App::start_env(dir, &["--readback"], &[("OXNOTE_PEN_INPUT", "1")]);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  (app, c)
}

/// M18-3: the Windows window procedure draws no ink on a OneNote import, where no stroke is kept, and the pen says why
/// as the mouse does.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_pen_on_a_read_only_notebook_draws_nothing_and_says_so() {
  let dir = TempDir::new("pen-read-only");
  let (app, mut c) = start_with_pen_input(&dir);
  let import = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/onenote-rs/New Section 1.one");
  for kind in ["mouse", "pen"] {
    c.ok(json!({"cmd": "open", "path": import}));
    let status = |c: &mut Client| {
      c.ok(json!({"cmd": "wait_idle"}))["status"]
        .as_str()
        .unwrap()
        .to_string()
    };
    assert!(!status(&mut c).contains("read-only"));
    c.ok(json!({"cmd": "tool", "name": "pen"}));
    c.ok(pointer_at(kind, "down", (300.0, 300.0), 1000));
    c.ok(pointer_at(kind, "move", (340.0, 320.0), 1008));
    assert_eq!(state(&mut c)["pen_wet"], Value::Null, "{kind}");
    c.ok(pointer_at(kind, "up", (340.0, 320.0), 1016));
    let said = status(&mut c);
    assert!(said.contains("read-only"), "{kind}: {said}");
  }
  stop(app, c);
}

/// M14-6: a notebook that is closed takes the ink of the pen that is still down with it.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_closed_notebook_leaves_no_ink_of_the_pen() {
  let dir = TempDir::new("pen-closed");
  let notebook = fixture_notebook(&dir);
  let (app, mut c) = start_with_pen_input(&dir);
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(pointer_at("pen", "down", (300.0, 300.0), 1000));
  c.ok(pointer_at("pen", "move", (340.0, 320.0), 1008));
  assert_eq!(state(&mut c)["pen_wet"], 2);
  // opening it again closes it first, then fails
  std::fs::write(notebook.join("oxnote.json"), b"damaged").unwrap();
  let answer = c.send(&json!({"cmd": "open", "path": notebook})).unwrap();
  assert_eq!(answer["ok"], false, "{answer}");
  assert_eq!(state(&mut c)["pen_wet"], Value::Null);
  c.ok(pointer_at("pen", "up", (340.0, 320.0), 1016));
  stop(app, c);
}

/// Moves the mouse to window point `at` until the canvas shows `tip` there (null: none). Repeated, because windows of
/// other tests on the same display come between.
fn hover(c: &mut Client, at: (f32, f32), tip: impl Into<Value>, what: &str) -> Value {
  let tip = tip.into();
  let started = Instant::now();
  loop {
    c.ok(json!({"cmd": "hover", "x": at.0, "y": at.1}));
    c.ok(json!({"cmd": "wait_idle"}));
    std::thread::sleep(Duration::from_millis(50));
    let shown = state(c)["preview"].clone();
    if shown["tip"] == tip {
      return shown;
    }
    assert!(
      started.elapsed() < Duration::from_secs(5),
      "{what}: {shown} instead of {tip}"
    );
  }
}

/// M18-3: the mouse shows its tip over the canvas where it would draw, and nowhere else.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_hovering_mouse_shows_its_tip() {
  let (_dir, notebook, before, app, mut c) = open_fixture("hover");
  let s = state(&mut c);
  let canvas: Vec<f32> = (0..4).map(|i| s["canvas"][i].as_f64().unwrap() as f32).collect();
  let (cx, cy) = (canvas[0] + 200.0, canvas[1] + 150.0);
  let scale = s["size_px"][0].as_f64().unwrap() as f32 / canvas[2];

  hover(&mut c, (cx, cy), Value::Null, "the hand draws nothing");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let shown = hover(&mut c, (cx, cy), "pen", "the pen");
  assert_eq!(shown["at"], json!([200.0 * scale, 150.0 * scale]));

  // a resting pointer costs no frame, a move one frame each
  let frames = |c: &mut Client| c.ok(json!({"cmd": "stats"}))["frame_ms"]["n"].as_u64().unwrap();
  let mut drawn = Vec::new();
  let as_expected = (0..5).any(|i| {
    hover(&mut c, (cx + i as f32, cy), "pen", "before resting");
    let n = frames(&mut c);
    hover(&mut c, (cx + i as f32, cy), "pen", "resting");
    let rested = frames(&mut c) - n;
    hover(&mut c, (cx + i as f32 + 10.0, cy), "pen", "moved");
    drawn.push((rested, frames(&mut c) - n - rested));
    drawn.last() == Some(&(0, 1))
  });
  assert!(as_expected, "frames at rest and for a move: {drawn:?}");

  // the tool under a resting pointer
  for (tool, tip) in [
    ("highlighter", json!("highlighter")),
    ("eraser", json!("eraser")),
    ("lasso", json!("lasso")),
    ("text", Value::Null),
    ("pen", json!("pen")),
  ] {
    c.ok(json!({"cmd": "tool", "name": tool}));
    hover(&mut c, (cx, cy), tip, tool);
  }

  // over the zoom badge, the toolbar and the page list
  let badge = (canvas[0] + canvas[2] - 25.0, canvas[1] + canvas[3] - 25.0);
  let toolbar = centre(&s["toolbar"][0]);
  for (what, at) in [
    ("badge", badge),
    ("toolbar", toolbar),
    ("page list", (canvas[0] - 50.0, cy)),
  ] {
    hover(&mut c, at, Value::Null, what);
    hover(&mut c, (cx, cy), "pen", what);
  }

  // Ctrl turns the mouse into a hand
  c.ok(json!({"cmd": "modifiers", "shift": false, "control": true}));
  c.ok(json!({"cmd": "wait_idle"}));
  std::thread::sleep(Duration::from_millis(100));
  assert_eq!(state(&mut c)["preview"], Value::Null, "Ctrl");
  c.ok(json!({"cmd": "modifiers", "shift": false, "control": false}));

  // a press hides it: the click draws a dot
  hover(&mut c, (cx, cy), "pen", "without Ctrl");
  c.ok(json!({"cmd": "click", "x": cx, "y": cy}));
  c.ok(json!({"cmd": "wait_idle"}));
  // the move of the click may not show it again
  assert_eq!(state(&mut c)["preview"], Value::Null, "pressed");
  assert_eq!(quit(app, c, &notebook), before + 1);
}

/// M18-3 review: no tip where a touch would be refused, here because this device's log is not downloaded.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn no_tip_while_edits_are_paused() {
  let dir = TempDir::new("hover-paused");
  let notebook = fixture_notebook(&dir);
  let config = match cfg!(target_os = "macos") {
    true => dir.join("home/Library/Application Support"),
    false => dir.join("config"),
  };
  let device = Uuid::new_v4().to_string();
  std::fs::create_dir_all(config.join("oxnote")).unwrap();
  std::fs::write(config.join("oxnote").join("device-id"), &device).unwrap();
  let own = notebook.join("log").join(device);
  std::fs::create_dir_all(&own).unwrap();
  let placeholder = own.join(".00000000.jsonl.icloud");
  std::fs::write(&placeholder, "").unwrap();

  let (app, mut c) = start_fixture(&dir, &notebook);
  let canvas = state(&mut c)["canvas"].clone();
  let at = |i: usize| canvas[i].as_f64().unwrap() as f32 + 150.0;
  for tool in ["pen", "eraser", "lasso"] {
    c.ok(json!({"cmd": "tool", "name": tool}));
    hover(&mut c, (at(0), at(1)), Value::Null, tool);
  }
  std::fs::remove_file(&placeholder).unwrap();
  hover(&mut c, (at(0), at(1)), "lasso", "edits go on");
  stop(app, c);
}

/// M18-3: a mouse moving over the canvas does not disturb a pen stroke in progress, its hold timer or its shape.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn hovering_leaves_a_held_stroke_alone() {
  let dir = TempDir::new("hover-hold");
  let notebook = fixture_notebook(&dir);
  let old = new_strokes(&notebook, &[]);
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let canvas = state(&mut c)["canvas"].clone();
  let at = |i: usize| {
    let (x, y) = (canvas[0].as_f64().unwrap() as f32, canvas[1].as_f64().unwrap() as f32);
    (x + 100.0 + i as f32, y + 100.0)
  };
  hover(&mut c, at(0), "pen", "before the stroke");
  let (_, held, _) = crooked_box(&mut c, "pen", 300.0);
  let mut i = 0;
  while !snapped(&mut c) {
    assert!(held.elapsed() < Duration::from_secs(5), "never snapped");
    c.ok(json!({"cmd": "hover", "x": at(i).0, "y": at(i).1}));
    assert_eq!(state(&mut c)["preview"], Value::Null, "a stroke is being drawn");
    i += 1;
    std::thread::sleep(Duration::from_millis(10));
  }
  assert!(held.elapsed() >= Duration::from_millis(450), "{:?}", held.elapsed());
  assert!(i > 1, "{i} moves");
  c.ok(pen("up", &[]));
  stop(app, c);
  let new = new_strokes(&notebook, &old);
  assert_eq!(new.iter().map(|s| s.points.len()).collect::<Vec<_>>(), [5], "one box");
}

/// The frames of a trace file, without its two head lines.
fn trace_frames(path: &Path) -> Vec<Value> {
  let text = std::fs::read_to_string(path).unwrap();
  assert!(!text.contains("Lecture"), "no titles in a trace");
  assert!(!text.contains("oxnote-gui-"), "no paths in a trace");
  let mut lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
  assert_eq!(lines[0]["trace"], 1);
  assert!(lines[1]["adapter"].is_string(), "{}", lines[1]);
  lines.split_off(2)
}

/// M19-1: every frame built an element per page of the notebook. Scrolling a page costs the rows in view now, in a
/// notebook of any size.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_long_page_list_builds_only_the_rows_in_view() {
  let dir = TempDir::new("page-list");
  let mut nb = oxnote_core::Notebook::new("Long");
  let pages = (0..3000)
    .map(|i| {
      let mut page = ink_page(1);
      page.title = format!("Lecture {i}");
      page.blocks[0].position.x += 10.0 * (i % 50) as f32;
      page
    })
    .collect();
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Lectures".into(),
    color: None,
    pages,
  }));
  let notebook = dir.join("long.oxnote");
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  drop(store);
  let trace = dir.join("trace.jsonl");
  let mut app = App::start_env(&dir, &["--readback"], &[("OXNOTE_TRACE", trace.to_str().unwrap())]);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  let rows = |c: &mut Client| c.ok(json!({"cmd": "stats"}))["tree_rows_built"].as_u64().unwrap();
  let before = rows(&mut c);
  for i in 0..60 {
    let dy = if i % 2 == 0 { -20.0 } else { 20.0 };
    c.ok(json!({"cmd": "wheel", "x": 400.0, "y": 300.0, "dy": dy, "unit": "pixels"}));
    c.ok(json!({"cmd": "wait_idle"}));
  }
  let built = rows(&mut c) - before;
  // a click still opens the page of its row: the third below the notebook and its section
  let state = c.ok(json!({"cmd": "state"}));
  let v = |i: usize| state["canvas"][i].as_f64().unwrap() as f32;
  let before = state["content"].clone();
  c.ok(json!({"cmd": "click", "x": v(0) / 2.0, "y": v(1) + 100.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_ne!(c.ok(json!({"cmd": "state"}))["content"], before, "another page is open");
  stop(app, c);

  let frames = trace_frames(&trace);
  let wheel: Vec<_> = frames.iter().filter(|f| f["input"] == "wheel").collect();
  assert!(wheel.len() >= 30, "{} wheel frames of {}", wheel.len(), frames.len());
  let mut gpui: Vec<f64> = wheel.iter().map(|f| f["gpui_ms"].as_f64().unwrap()).collect();
  gpui.sort_by(f64::total_cmp);
  println!("GPUI part of a frame with 3000 pages: p50 {} ms", gpui[gpui.len() / 2]);
  assert!(built / 60 < 200, "{} rows a frame", built / 60);
}

/// Ctrl+Shift+T starts a frame trace in the data folder and ends it. Moving the mouse over a page redraws nothing of
/// it, and queued commands are input like any other.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_shortcut_traces_frames() {
  let (dir, _, _, app, mut c) = open_fixture("trace");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(pen("down", &[(300.0, 300.0)]));
  c.ok(pen("move", &[(340.0, 320.0), (380.0, 300.0)]));
  c.ok(pen("up", &[]));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "key", "keys": "ctrl-shift-t"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let state = c.ok(json!({"cmd": "state"}));
  let (x, y) = centre(&state["canvas"]);
  let renders = c.ok(json!({"cmd": "stats"}))["page_renders"].clone();
  for i in 0..10 {
    c.ok(json!({"cmd": "hover", "x": x + 7.0 * i as f32, "y": y}));
    c.ok(json!({"cmd": "wait_idle"}));
  }
  assert_eq!(c.ok(json!({"cmd": "stats"}))["page_renders"], renders);
  for keys in ["ctrl-z", "ctrl-y"] {
    c.ok(json!({"cmd": "key", "keys": keys}));
    c.ok(json!({"cmd": "wait_idle"}));
  }
  c.ok(json!({"cmd": "key", "keys": "ctrl-shift-t"}));
  c.ok(json!({"cmd": "wait_idle"}));
  stop(app, c);
  let traces = dir.join("config/oxnote/traces");
  let files: Vec<_> = std::fs::read_dir(&traces).unwrap().map(|f| f.unwrap().path()).collect();
  assert_eq!(files.len(), 1, "{files:?}");
  let frames = trace_frames(&files[0]);
  let moves = frames.iter().filter(|f| f["input"] == "mouse" && f["tip"] == true);
  let moves: Vec<_> = moves.collect();
  assert!(moves.len() >= 9, "{frames:?}");
  assert!(moves.iter().all(|f| f["redraw"].is_null()), "{moves:?}");
  // the pointer may move in the same frame and then names it
  let undone = |f: &Value| f["input"] == "key" && f["redraw"] == "edit" && f["input_to_present_ms"].is_number();
  assert!(frames.iter().any(undone), "{frames:?}");
}
