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

#[cfg(target_os = "linux")]
#[path = "automation/controls.rs"]
mod controls;
#[path = "automation/counts.rs"]
mod counts;
#[cfg(target_os = "linux")]
#[path = "automation/layout.rs"]
mod layout;
#[path = "automation/text.rs"]
mod text;
#[cfg(target_os = "linux")]
#[path = "automation/times.rs"]
mod times;

#[cfg(not(target_os = "linux"))]
#[test]
#[ignore = "reads the pixels of an X11 window: only Linux runs it, the layout here is not checked"]
fn layout_at_every_size() {}

#[cfg(not(target_os = "linux"))]
#[test]
#[ignore = "knows the window buttons that the app draws on Linux: elsewhere the controls are not pressed"]
fn every_control_does_what_it_says() {}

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
    let info = dir.join(format!("automation-{}.json", Uuid::new_v4().simple()));
    let this = || env!("CARGO_BIN_EXE_oxnote-desktop").into();
    let mut command = Command::new(std::env::var_os("OXNOTE_APP").unwrap_or_else(this));
    if cfg!(target_os = "macos") {
      // its config and cache folders have no variables of their own
      command.env("HOME", dir.join("home"));
    }
    let child = command
      .args(args)
      .env("OXNOTE_PEN_EXPECTED", "0")
      .env("OXNOTE_TEST_LANGUAGE", "en")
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
fn logical_px_per_pt(state: &Value) -> f64 {
  f64::from(side(&state["canvas"], 2)) / state["viewport_pt"][0].as_f64().unwrap()
}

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
  c.ok(pointer("pen", "move", &[(350.0, 325.0)], eraser));
  c.ok(pointer("pen", "up", &[], json!({})));
  let s = c.ok(json!({"cmd": "state"}));
  assert_eq!(s["shown_tool"], "pen", "{s}");
  assert_eq!(quit(app, c, &notebook), before, "the stroke was erased");
}

/// The same cases as in `oxnote-editor/tests/contracts.rs`, through the whole app.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_buttons_of_the_pen_do_what_the_shared_cases_say() {
  let (_dir, notebook, _, app, mut c) = open_fixture("pen-buttons");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let cases: Value = serde_json::from_str(include_str!("../../oxnote-editor/contracts/pen-buttons.json")).unwrap();
  let cases = cases["cases"].as_array().unwrap();
  let row = |i: usize| 300.0 + 40.0 * i as f32;
  for (i, case) in cases.iter().enumerate() {
    let mut down = false;
    for (n, e) in case["events"].as_array().unwrap().iter().enumerate() {
      let phase = match e["tip"].as_str().unwrap() {
        _ if e["lost"] == true => "cancel",
        "lands" => "down",
        // a contact that nobody saw begin begins with its first event
        "on" if !down => "down",
        "on" => "move",
        _ if down => "up",
        _ => "move",
      };
      down = e["tip"] != "air";
      let report = match e.get("report") {
        None => "same",
        Some(Value::Null) => "away",
        Some(on) if on == true => "erases",
        Some(_) => "draws",
      };
      let is = |name: &str| e[name] == true;
      let t = &e["t"];
      let event = json!({"cmd": "pointer", "kind": "pen", "phase": phase, "eraser": is("eraser"),
        "barrel": is("barrel"), "report": report, "samples": [{"x": 700.0 + 40.0 * n as f32, "y": row(i), "t_ms": t}]});
      let answer = c.ok(event);
      assert_eq!(answer["inking"], down, "{}: {e}", case["name"]);
      let shown = c.ok(json!({"cmd": "state"}))["shown_tool"].clone();
      let tool = if is("shows") { "eraser" } else { "pen" };
      assert_eq!(shown, tool, "{}: {e}", case["name"]);
    }
  }
  quit(app, c, &notebook);
  // a stroke that a button ended stays, one that it took back does not
  let strokes = stroke_starts(&notebook);
  for (i, case) in cases.iter().enumerate() {
    let left = strokes
      .iter()
      .filter(|(_, at)| at.0 > 690.0 && (at.1 - row(i)).abs() < 1.0);
    assert_eq!(case["strokes"], left.count(), "{}", case["name"]);
  }
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn pen_text_tool_tip_selects_and_eraser_erases() {
  let (_dir, notebook, _, app, mut c) = open_fixture("pen-text-eraser");
  c.ok(json!({"cmd": "type", "x": 520.0, "y": 240.0, "text": "hello world"}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  for y in [300.0, 360.0] {
    c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "samples": [{"x": 700.0, "y": y, "t_ms": 10.0}]}));
    c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "samples": [{"x": 780.0, "y": y, "t_ms": 20.0}]}));
    c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up", "samples": [{"x": 780.0, "y": y, "t_ms": 30.0}]}));
  }
  c.ok(json!({"cmd": "tool", "name": "text"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["text_caret"], Value::Null);

  // pen tip drags across the text box and creates a real text selection
  let down = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 100.0}]}));
  assert_eq!(down["route"], "pointer", "tip routes through pen events: {down}");
  assert_eq!(down["inking"], true, "tip owns contact: {down}");
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 565.0, "y": 248.0, "t_ms": 140.0}]}));
  let up = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 565.0, "y": 248.0, "t_ms": 180.0}]}));
  assert_eq!(up["inking"], false, "lift closes text selection drag: {up}");
  let after_tip = state(&mut c);
  let selected = after_tip["text_caret"]["selected"]
    .as_str()
    .unwrap_or_else(|| panic!("tip must select text: {after_tip}"))
    .to_string();
  assert!(!selected.is_empty(), "real text selection: {after_tip}");
  // hovering move after lift must not change the selection
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 620.0, "y": 248.0, "t_ms": 220.0}]}));
  assert_eq!(
    state(&mut c)["text_caret"]["selected"].as_str(),
    Some(selected.as_str()),
    "hover after lift does not extend selection"
  );

  // side button and eraser end erase with the text tool too, showing the eraser while active
  for (label, flag, y, t0) in [("barrel", "barrel", 300.0, 300.0), ("eraser", "eraser", 360.0, 500.0)] {
    let down = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", flag: true,
      "samples": [{"x": 700.0, "y": y, "t_ms": t0}]}));
    assert_eq!(down["route"], "pointer", "{label} routed: {down}");
    assert_eq!(down["inking"], true, "{label} erases: {down}");
    assert_eq!(state(&mut c)["shown_tool"], "eraser", "{label} shows eraser");
    c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", flag: true,
      "samples": [{"x": 780.0, "y": y, "t_ms": t0 + 30.0}]}));
    let up = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
      "samples": [{"x": 780.0, "y": y, "t_ms": t0 + 60.0}]}));
    assert_eq!(up["inking"], false, "{label} ends on lift: {up}");
    assert_eq!(state(&mut c)["shown_tool"], "text", "{label} back to text");
  }
  quit(app, c, &notebook);
  let left = stroke_starts(&notebook)
    .into_iter()
    .filter(|(_, at)| at.0 > 690.0 && at.1 >= 290.0 && at.1 <= 370.0)
    .count();
  assert_eq!(left, 0, "both strokes were erased under the text tool");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn pen_text_tool_switches_mid_contact_and_reenters() {
  let dir = tempfile::tempdir().unwrap();
  let notebook = fixture_notebook(dir.path());
  let (app, mut c) = start_fixture_env(dir.path(), &notebook, &[("OXNOTE_PEN_INPUT", "1")]);
  c.ok(json!({"cmd": "type", "x": 520.0, "y": 240.0, "text": "hello world"}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  for y in [300.0, 360.0, 420.0] {
    c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "samples": [{"x": 700.0, "y": y, "t_ms": 10.0}]}));
    c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "samples": [{"x": 780.0, "y": y, "t_ms": 20.0}]}));
    c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up", "samples": [{"x": 780.0, "y": y, "t_ms": 30.0}]}));
  }
  c.ok(json!({"cmd": "tool", "name": "text"}));
  c.ok(json!({"cmd": "wait_idle"}));

  // One contact: tip (select text) -> barrel (erase y=300) -> tip (select text) -> barrel again (erase y=360) -> up
  let down = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 100.0}]}));
  assert_eq!(down["inking"], true, "tip down: {down}");
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 555.0, "y": 248.0, "t_ms": 140.0}]}));
  let s1 = state(&mut c);
  assert!(
    s1["text_caret"]["selected"].as_str().is_some_and(|s| !s.is_empty()),
    "tip phase 1 selected text: {s1}"
  );

  // Press barrel mid-contact (> 50 ms after down -> Switches): ends selection, starts erasing stroke at y=300
  let to_barrel = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 700.0, "y": 300.0, "t_ms": 200.0}]}));
  assert_eq!(to_barrel["inking"], true, "tip->barrel keeps erasing: {to_barrel}");
  assert_eq!(state(&mut c)["shown_tool"], "eraser");
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 780.0, "y": 300.0, "t_ms": 240.0}]}));

  // Release barrel mid-contact (> 50 ms -> Switches): stops erasing, selects text in box again
  let to_tip = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 320.0}]}));
  assert_eq!(to_tip["inking"], true, "barrel->tip selects text: {to_tip}");
  assert_eq!(state(&mut c)["shown_tool"], "text");
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 565.0, "y": 248.0, "t_ms": 360.0}]}));
  let s2 = state(&mut c);
  assert!(
    s2["text_caret"]["selected"].as_str().is_some_and(|s| !s.is_empty()),
    "barrel->tip selected text: {s2}"
  );

  // Second barrel press before lift: switches back to erasing and removes stroke at y=360
  let second_barrel = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 700.0, "y": 360.0, "t_ms": 440.0}]}));
  assert_eq!(
    second_barrel["inking"], true,
    "second barrel press erases: {second_barrel}"
  );
  assert_eq!(state(&mut c)["shown_tool"], "eraser");
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 780.0, "y": 360.0, "t_ms": 480.0}]}));
  let up = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 780.0, "y": 360.0, "t_ms": 520.0}]}));
  assert_eq!(up["inking"], false);
  assert_eq!(state(&mut c)["shown_tool"], "text");

  // Separate contact: barrel down (erases y=420) -> release barrel mid-contact -> select text -> lift
  let bdown = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "barrel": true,
    "samples": [{"x": 700.0, "y": 420.0, "t_ms": 700.0}]}));
  assert_eq!(bdown["inking"], true);
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 780.0, "y": 420.0, "t_ms": 740.0}]}));
  let rel = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 820.0}]}));
  assert_eq!(rel["inking"], true);
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 565.0, "y": 248.0, "t_ms": 860.0}]}));
  let up2 = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 565.0, "y": 248.0, "t_ms": 900.0}]}));
  assert_eq!(up2["inking"], false);
  let s3 = state(&mut c);
  assert!(
    s3["text_caret"]["selected"].as_str().is_some_and(|s| !s.is_empty()),
    "barrel->tip->up keeps selection: {s3}"
  );

  quit(app, c, &notebook);
  let left = stroke_starts(&notebook)
    .into_iter()
    .filter(|(_, at)| at.0 > 690.0 && at.1 >= 290.0 && at.1 <= 430.0)
    .count();
  assert_eq!(left, 0, "all three strokes erased across switches and re-entry");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_page_scrolls_after_the_pen_tried_to_erase_in_a_read_only_file() {
  let dir = tempfile::tempdir().unwrap();
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
  let (app, mut c) = start_fixture_env(dir.path(), &source, &[("OXNOTE_PEN_INPUT", "1")]);
  let wheel = json!({"cmd": "wheel", "x": 400, "y": 300, "dy": -3, "unit": "lines"});
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "barrel": true,
    "samples": [{"x": 700.0, "y": 300.0, "t_ms": 100.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 700.0, "y": 300.0, "t_ms": 130.0}]}));
  let before = origin(&state(&mut c)).1;
  c.ok(wheel);
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(origin(&state(&mut c)).1 > before, "the wheel scrolls");
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn pen_text_tool_cancel_in_each_phase() {
  let dir = tempfile::tempdir().unwrap();
  let notebook = fixture_notebook(dir.path());
  {
    let mut store = Store::open(FsStorage::new(&notebook), Uuid::parse_str(DEVICE).unwrap()).unwrap();
    let section = store.notebook().sections()[0].1.id;
    store.apply(vec![page_op(section, "Second", "z0")], 0).unwrap();
  }
  let (app, mut c) = start_fixture_env(dir.path(), &notebook, &[("OXNOTE_PEN_INPUT", "1")]);
  c.ok(json!({"cmd": "type", "x": 520.0, "y": 240.0, "text": "hello world"}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "text"}));
  c.ok(json!({"cmd": "wait_idle"}));

  // 1. Cancel during tip selection closes the selection drag
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 100.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 545.0, "y": 248.0, "t_ms": 130.0}]}));
  let sel_before = state(&mut c)["text_caret"]["selected"].clone();
  let cancelled = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "cancel", "samples": []}));
  assert_eq!(cancelled["inking"], false, "cancel ends tip selection: {cancelled}");
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 620.0, "y": 248.0, "t_ms": 160.0}]}));
  assert_eq!(
    state(&mut c)["text_caret"]["selected"],
    sel_before,
    "moves after cancel do not extend selection"
  );

  // 2. Cancel during barrel erasing
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "barrel": true,
    "samples": [{"x": 700.0, "y": 300.0, "t_ms": 200.0}]}));
  assert_eq!(state(&mut c)["shown_tool"], "eraser");
  let cancelled = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "cancel", "samples": []}));
  assert_eq!(cancelled["inking"], false, "cancel ends barrel erase: {cancelled}");
  assert_eq!(state(&mut c)["shown_tool"], "text");

  // 3. Cancel during eraser-end erasing
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "eraser": true,
    "samples": [{"x": 700.0, "y": 300.0, "t_ms": 300.0}]}));
  assert_eq!(state(&mut c)["shown_tool"], "eraser");
  let cancelled = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "cancel", "samples": []}));
  assert_eq!(cancelled["inking"], false, "cancel ends eraser-end erase: {cancelled}");
  assert_eq!(state(&mut c)["shown_tool"], "text");

  // 4. Cancel after tip -> barrel switch
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 400.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 700.0, "y": 300.0, "t_ms": 500.0}]}));
  assert_eq!(state(&mut c)["shown_tool"], "eraser");
  let cancelled = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "cancel", "samples": []}));
  assert_eq!(cancelled["inking"], false, "cancel after tip->barrel: {cancelled}");
  assert_eq!(state(&mut c)["shown_tool"], "text");

  // 5. Cancel after barrel -> tip switch
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "barrel": true,
    "samples": [{"x": 700.0, "y": 300.0, "t_ms": 600.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 700.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 545.0, "y": 248.0, "t_ms": 740.0}]}));
  let sel_before = state(&mut c)["text_caret"]["selected"].clone();
  let cancelled = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "cancel", "samples": []}));
  assert_eq!(cancelled["inking"], false, "cancel after barrel->tip: {cancelled}");
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 620.0, "y": 248.0, "t_ms": 780.0}]}));
  assert_eq!(
    state(&mut c)["text_caret"]["selected"],
    sel_before,
    "moves after cancel of barrel->tip do not extend selection"
  );

  // 6. Tool change mid-contact leaves no selection open
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 800.0}]}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let mv = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 565.0, "y": 248.0, "t_ms": 840.0}]}));
  assert_eq!(mv["inking"], false, "tool change closed text selection: {mv}");
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 565.0, "y": 248.0, "t_ms": 880.0}]}));

  // 7. Page change mid-contact leaves no selection or stroke open
  c.ok(json!({"cmd": "tool", "name": "text"}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 900.0}]}));
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  let mv = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 565.0, "y": 248.0, "t_ms": 940.0}]}));
  assert_eq!(mv["inking"], false, "page change closed text selection: {mv}");
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 565.0, "y": 248.0, "t_ms": 980.0}]}));

  quit(app, c, &notebook);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn pen_text_tool_button_switch_after_page_notebook_or_tool_change_is_silent() {
  let dir = tempfile::tempdir().unwrap();
  let notebook1 = fixture_notebook(dir.path());
  {
    let mut store = Store::open(FsStorage::new(&notebook1), Uuid::parse_str(DEVICE).unwrap()).unwrap();
    let section = store.notebook().sections()[0].1.id;
    store.apply(vec![page_op(section, "Second", "z0")], 0).unwrap();
  }
  let dir2 = tempfile::tempdir().unwrap();
  let notebook2 = dir2.path().join("other.oxnote");
  {
    let mut store = Store::create(
      FsStorage::new(&notebook2),
      oxnote_core::NotebookId::new(),
      Uuid::parse_str(DEVICE).unwrap(),
    )
    .unwrap();
    let sec_id = oxnote_core::SectionId::new();
    let sec = section_op(sec_id, "S");
    let page = page_op(sec_id, "Other", "a0");
    store.apply(vec![sec, page], 0).unwrap();
  }

  let (app, mut c) = start_fixture_env(dir.path(), &notebook1, &[("OXNOTE_PEN_INPUT", "1")]);
  // Put a stroke and a text box on page 1 (index 1) of notebook1
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "type", "x": 520.0, "y": 240.0, "text": "page two"}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "samples": [{"x": 700.0, "y": 300.0, "t_ms": 10.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "samples": [{"x": 780.0, "y": 300.0, "t_ms": 20.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up", "samples": [{"x": 780.0, "y": 300.0, "t_ms": 30.0}]}));
  c.ok(json!({"cmd": "wait_idle"}));

  // Also put a stroke and text box on notebook2
  c.ok(json!({"cmd": "open", "path": notebook2.to_str().unwrap()}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "type", "x": 520.0, "y": 240.0, "text": "other book"}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "samples": [{"x": 700.0, "y": 300.0, "t_ms": 10.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "samples": [{"x": 780.0, "y": 300.0, "t_ms": 20.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up", "samples": [{"x": 780.0, "y": 300.0, "t_ms": 30.0}]}));
  c.ok(json!({"cmd": "wait_idle"}));

  // Back to notebook1 page 0
  c.ok(json!({"cmd": "open", "path": notebook1.to_str().unwrap()}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "text"}));

  // 1a. Page change: tip down on page 0 -> switch to page 1 -> press barrel over stroke: must NOT erase on page 1
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 100.0}]}));
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  let mv = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 700.0, "y": 300.0, "t_ms": 200.0}]}));
  assert_eq!(
    mv["inking"], false,
    "barrel after page change must not start erasing: {mv}"
  );
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 780.0, "y": 300.0, "t_ms": 240.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 780.0, "y": 300.0, "t_ms": 280.0}]}));

  // 1b. Page change (reverse direction): barrel down on page 0 -> switch to page 1 -> release barrel over text box
  c.ok(json!({"cmd": "page", "index": 0}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "barrel": true,
    "samples": [{"x": 700.0, "y": 300.0, "t_ms": 300.0}]}));
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  let mv = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 400.0}]}));
  assert_eq!(
    mv["inking"], false,
    "release barrel after page change must stay silent: {mv}"
  );
  assert_eq!(
    state(&mut c)["text_caret"],
    Value::Null,
    "must not open text box on page 1"
  );
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 565.0, "y": 248.0, "t_ms": 440.0}]}));

  // 2. Tool change: tip down on Text -> switch to Pen -> press barrel: must NOT erase on page 1
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 500.0}]}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let mv = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 700.0, "y": 300.0, "t_ms": 600.0}]}));
  assert_eq!(mv["inking"], false, "barrel after tool change must stay silent: {mv}");
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 780.0, "y": 300.0, "t_ms": 640.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 780.0, "y": 300.0, "t_ms": 680.0}]}));

  // 3a. Notebook change: tip down on notebook1 -> open notebook2 -> press barrel over stroke: must NOT erase
  c.ok(json!({"cmd": "tool", "name": "text"}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 700.0}]}));
  c.ok(json!({"cmd": "open", "path": notebook2.to_str().unwrap()}));
  c.ok(json!({"cmd": "wait_idle"}));
  let mv = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 700.0, "y": 300.0, "t_ms": 800.0}]}));
  assert_eq!(
    mv["inking"], false,
    "barrel after notebook change must stay silent: {mv}"
  );
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move", "barrel": true,
    "samples": [{"x": 780.0, "y": 300.0, "t_ms": 840.0}]}));
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 780.0, "y": 300.0, "t_ms": 880.0}]}));

  // 3b. Notebook change (reverse direction): barrel down on notebook2 -> open notebook1 -> release barrel
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "down", "barrel": true,
    "samples": [{"x": 500.0, "y": 500.0, "t_ms": 900.0}]}));
  c.ok(json!({"cmd": "open", "path": notebook1.to_str().unwrap()}));
  c.ok(json!({"cmd": "wait_idle"}));
  let mv = c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "move",
    "samples": [{"x": 522.0, "y": 248.0, "t_ms": 1000.0}]}));
  assert_eq!(
    mv["inking"], false,
    "release barrel after notebook change must stay silent: {mv}"
  );
  assert_eq!(state(&mut c)["text_caret"], Value::Null);
  c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 565.0, "y": 248.0, "t_ms": 1040.0}]}));

  quit(app, c, &notebook1);
  // Both strokes (on notebook1 page 1 and notebook2) survived untouched
  for (label, nb) in [("notebook1", &notebook1), ("notebook2", &notebook2)] {
    let kept = stroke_starts(nb)
      .into_iter()
      .filter(|(_, at)| at.0 > 690.0 && (at.1 - 300.0).abs() < 5.0)
      .count();
    assert_eq!(kept, 1, "{label} stroke must survive silenced contacts");
  }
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
  let full = 120.0 / logical_px_per_pt(&s0);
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
        flat_ends: false,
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
      flat_ends: false,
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
    while !self.shown(c) {
      assert!(start.elapsed() < 2 * QUICK, "never shown");
      std::thread::sleep(Duration::from_millis(20));
    }
    start.elapsed()
  }

  fn shown(&self, c: &mut Client) -> bool {
    let content = state(c)["content"].clone();
    content[1].as_f64().unwrap() + content[3].as_f64().unwrap() > f64::from(self.y)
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

/// The folder is looked at between two strokes: soon after the lift if that is quick, else a whole interval after the
/// look that the stroke put off. The app says how long a look waited: how late it shows depends on the machine.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_stroke_puts_the_look_at_the_folder_off_only_while_it_is_drawn() {
  // every look counts as quick, or none
  for (limit, waited_ms) in [("60000", 200), ("0", 2000)] {
    let dir = TempDir::new("look");
    let (app, mut c, notebook, mut other) = synced_ink(&dir, &[("OXNOTE_QUICK_LOOK_MS", limit)]);
    c.ok(json!({"cmd": "tool", "name": "pen"}));
    c.ok(pointer("pen", "down", &[(300.0, 300.0)], json!({})));
    other.draw();
    let start = Instant::now();
    while state(&mut c)["looks"]["put_off"] == 0 {
      assert!(!other.shown(&mut c), "looked during the stroke");
      assert!(start.elapsed() < 2 * QUICK, "never put off");
      std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!other.shown(&mut c), "looked during the stroke");
    c.ok(pointer("pen", "up", &[(330.0, 330.0)], json!({})));
    other.wait(&mut c);
    assert_eq!(state(&mut c)["looks"]["waited_ms"], waited_ms, "limit {limit}");
    assert_eq!(quit(app, c, &notebook), 3);
  }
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
  let placeholder = own.join(".00000000.jsonl.icloud");
  std::fs::write(&placeholder, "").unwrap();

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

  // single-finger drag past 16 px and 300 ms where no text is is refused once: inking clears and later moves do not redraw
  c.ok(touch("down", 0, (800.0, 560.0), 3000.0));
  let committed = c.ok(touch("move", 0, (860.0, 560.0), 3400.0));
  assert_eq!(
    committed["inking"], false,
    "refused drag must clear inking: {committed}"
  );
  c.ok(json!({"cmd": "wait_idle"}));
  let before_extra = c.ok(json!({"cmd": "stats", "reset": true}));
  let extra1 = c.ok(touch("move", 0, (880.0, 560.0), 3450.0));
  let extra2 = c.ok(touch("move", 0, (900.0, 560.0), 3500.0));
  assert_eq!(extra1["inking"], false);
  assert_eq!(extra2["inking"], false);
  c.ok(touch("up", 0, (900.0, 560.0), 3550.0));
  c.ok(json!({"cmd": "wait_idle"}));
  let after_extra = c.ok(json!({"cmd": "stats"}));
  assert_eq!(
    after_extra["frame_ms"]["n"], 0,
    "swallowed moves after refusal must not trigger redraws: before={before_extra} after={after_extra}"
  );
  let s = state(&mut c);
  assert_eq!(s["text_caret"], Value::Null);

  // the status says so for as long as it is true
  let paused = &s["status"];
  assert!(paused.as_str().unwrap().contains("paused"), "{paused}");
  std::fs::remove_file(placeholder).unwrap();
  let start = Instant::now();
  while state(&mut c)["status"] == *paused {
    assert!(start.elapsed() < Duration::from_secs(10), "still {paused}");
    std::thread::sleep(Duration::from_millis(50));
  }
  assert!(state(&mut c)["status"].as_str().unwrap().contains("1 page, "));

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
  let (added, before, after) = finger_stroke_then_click("palm-fit", |s| centre(&s["controls"]["fit:0"]));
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

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn language_changes_in_the_open_window() {
  let (dir, notebook, before, app, mut c) = open_fixture("language");
  let (second, mut other) = start_fixture(&dir, &notebook);
  activation(&mut other, false);
  let config = if cfg!(target_os = "macos") {
    "home/Library/Application Support"
  } else {
    "config"
  };
  let path = dir.join(config).join("oxnote/settings.json");
  let switch = |c: &mut Client, other: &mut Client, tag: &str, lang: &str, word: &str| {
    if state(c)["settings_open"] != true {
      click_settings_button(c);
    }
    click_settings_item(c, tag);
    let shown = state(c);
    assert_eq!(shown["settings_open"], true);
    assert!(shown["status"].as_str().unwrap().contains(word), "{shown}");
    let start = Instant::now();
    loop {
      if let Ok(bytes) = std::fs::read(&path)
        && let Ok(saved) = serde_json::from_slice::<Value>(&bytes)
        && saved["language"] == shown["settings"]["language"]
      {
        break;
      }
      assert!(start.elapsed() < Duration::from_secs(3), "language not saved");
      std::thread::sleep(Duration::from_millis(25));
    }
    std::thread::sleep(Duration::from_millis(650));
    assert_ne!(
      state(other)["settings"]["language"],
      shown["settings"]["language"],
      "background window polled"
    );
    activation(c, false);
    activation(other, true);
    let start = Instant::now();
    loop {
      if state(other)["title_bar"]
        .as_str()
        .unwrap()
        .contains(&format!("lang: {lang}"))
      {
        break;
      }
      assert!(
        start.elapsed() < Duration::from_secs(3),
        "second window still in old language"
      );
      std::thread::sleep(Duration::from_millis(25));
    }
    for part in ["title_bar", "tree_pane", "dock"] {
      assert!(
        shown[part].as_str().unwrap().contains(&format!("lang: {lang}")),
        "{part}: {}",
        shown[part]
      );
    }
  };
  switch(&mut c, &mut other, "de", "De", "Seite");
  switch(&mut other, &mut c, "system", "En", "read-only");
  switch(&mut c, &mut other, "de", "De", "Seite");
  stop(second, other);
  assert_eq!(quit(app, c, &notebook), before);
  let (app, mut c) = start_fixture(&dir, &notebook);
  assert_eq!(state(&mut c)["settings"]["language"], "de");
  assert_eq!(quit(app, c, &notebook), before);
}

#[test]
#[cfg(debug_assertions)]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn pseudo_language_reaches_the_window() {
  let dir = TempDir::new("pseudo");
  let notebook = fixture_notebook(&dir);
  let (app, mut c) = start_fixture_env(&dir, &notebook, &[("OXNOTE_TEST_LANGUAGE", "pseudo")]);
  let shown = state(&mut c);
  assert!(shown["status"].as_str().unwrap().starts_with('['));
  assert!(shown["title_bar"].as_str().unwrap().contains("tooltip: \"["));
  for part in ["title_bar", "tree_pane", "dock"] {
    assert!(shown[part].as_str().unwrap().contains("lang: Pseudo"));
  }
  stop(app, c);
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
fn keyboard_disclosure_leaves_the_current_page_open() {
  let (_dir, _, _, app, mut c) = open_fixture("tree-disclosure");
  let initial = state(&mut c);
  for keys in ["shift-tab", "home", "left"] {
    c.ok(json!({"cmd":"key","keys":keys}));
    c.ok(json!({"cmd":"wait_idle"}));
  }
  let folded = state(&mut c);
  assert_eq!(folded["focus"], "tree");
  assert!(folded["tree_rows"].as_u64().unwrap() < initial["tree_rows"].as_u64().unwrap());
  assert_eq!(folded["content"], initial["content"]);
  c.ok(json!({"cmd":"key","keys":"right"}));
  c.ok(json!({"cmd":"wait_idle"}));
  assert_eq!(state(&mut c)["tree_rows"], initial["tree_rows"]);
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn narrow_settings_lie_over_the_page_and_a_side_dock() {
  let (_dir, _, _, app, mut c) = open_fixture("side-settings");
  click_settings_button(&mut c);
  click_settings_item(&mut c, "right");
  c.ok(json!({"cmd":"resize","width":440.0,"height":500.0}));
  c.ok(json!({"cmd":"wait_idle"}));
  let narrow = state(&mut c);
  assert_eq!(
    side(&narrow["canvas"], 2),
    440.0 - 40.0,
    "nothing takes the page its width"
  );
  assert_eq!(
    narrow["settings_panel"],
    json!([0.0, 36.0, 440.0, 500.0 - 36.0]),
    "all but the title bar"
  );
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shell_controls_preserve_the_page_and_reserve_the_dock() {
  let (_dir, _, _, app, mut c) = open_fixture("shell-layout");
  let initial = state(&mut c);
  let canvas = &initial["canvas"];
  eprintln!("Initial canvas {canvas}");
  assert_eq!(
    initial["appearance"],
    json!({"dock":"top","light":false,"list":null,"text_size":100})
  );
  let (x, y) = centre(&initial["nav_button"]);
  c.ok(json!({"cmd":"click","x":x,"y":y}));
  c.ok(json!({"cmd":"wait_idle"}));
  let full = state(&mut c);
  eprintln!("Collapsed canvas {}", full["canvas"]);
  assert!(full["canvas"][2].as_f64().unwrap() > canvas[2].as_f64().unwrap());
  click_settings_button(&mut c);
  click_settings_item(&mut c, "light");
  assert_eq!(state(&mut c)["appearance"]["light"], true);
  for dock in ["left", "right", "top"] {
    click_settings_item(&mut c, dock);
    assert_eq!(state(&mut c)["appearance"]["dock"], dock);
    click_settings_button(&mut c);
    let before = state(&mut c);
    eprintln!("{dock} canvas {}", before["canvas"]);
    assert_eq!(before["content"], initial["content"]);
    if dock == "top" {
      assert_eq!(before["canvas"], full["canvas"]);
    } else {
      assert!(before["canvas"][3].as_f64().unwrap() > canvas[3].as_f64().unwrap());
    }
    for name in ["pen", "eraser"] {
      c.ok(json!({"cmd":"tool","name":name}));
      c.ok(json!({"cmd":"wait_idle"}));
      assert_eq!(state(&mut c)["canvas"], before["canvas"]);
    }
    click_settings_button(&mut c);
  }
  stop(app, c);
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
  c.ok(json!({"cmd": "key_up", "keys": "enter"}));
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
  c.ok(json!({"cmd": "key_up", "keys": "space"}));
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
fn tab_stays_in_a_panel_only_where_it_covers_the_window() {
  let (_dir, _, _, app, mut c) = open_fixture("settings-tab");
  let tabs = |c: &mut Client, stays: bool, what: &str| {
    for tab in ["tab", "shift-tab"] {
      let mut left = false;
      for _ in 0..60 {
        shell_key(c, tab);
        left |= state(c)["focus"] == "nav_button";
      }
      assert_eq!(left, !stays, "{tab} in {what}");
    }
  };
  for (width, stays) in [(1000., false), (800., false), (500., true), (220., true)] {
    c.ok(json!({"cmd": "resize", "width": width, "height": 700.}));
    c.ok(json!({"cmd": "wait_idle"}));
    c.ok(json!({"cmd": "key", "keys": "ctrl-,"}));
    c.ok(json!({"cmd": "wait_idle"}));
    let open = state(&mut c);
    assert_eq!(open["settings_open"], true);
    assert_eq!(open["settings_panel"][2].as_f64().unwrap() >= width - 1., stays);
    tabs(&mut c, stays, &format!("the settings at {width}"));
    assert_eq!(state(&mut c)["settings_open"], true);
    shell_key(&mut c, "ctrl-,");
    assert_eq!(state(&mut c)["settings_open"], false);
    if width < 500. {
      continue;
    }
    let sync = state(&mut c)["sync_button"].clone();
    shell_click(&mut c, &sync);
    let details = state(&mut c)["card_items"]["show_details"].clone();
    shell_click(&mut c, &details);
    tabs(&mut c, stays, &format!("Sync at {width}"));
    assert_eq!(state(&mut c)["sync_open"], true);
    shell_key(&mut c, "escape");
    let closed = state(&mut c);
    assert_eq!(
      [&closed["sync_open"], &closed["focus"]],
      [&json!(false), &json!("sync")]
    );
  }
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_pressure_button_acts_once_when_its_key_comes_up() {
  let (_dir, _, _, app, mut c) = open_fixture("pressure-key");
  c.ok(json!({"cmd": "key", "keys": "ctrl-,"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["focus"], "response:normal");
  for (key, tabs, wanted) in [("enter", &["tab"][..], "strong"), ("space", &["shift-tab"; 2], "off")] {
    let before = state(&mut c)["settings"]["pen"]["response"].clone();
    for tab in tabs {
      c.ok(json!({"cmd": "key", "keys": tab}));
    }
    assert_eq!(state(&mut c)["focus"], format!("response:{wanted}"));
    for held in [false, true, true] {
      c.ok(json!({"cmd": "key", "keys": key, "held": held}));
      assert_eq!(
        state(&mut c)["settings"]["pen"]["response"],
        before,
        "{key} is still down"
      );
    }
    c.ok(json!({"cmd": "key_up", "keys": key}));
    assert_eq!(state(&mut c)["settings"]["pen"]["response"], wanted, "{key}");
  }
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
  let (fx, fy) = centre(&state(&mut c)["controls"]["fit:0"]);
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

  // 5. Clicking Sync button closes Settings (mutual exclusion), its card takes the keys; Escape goes to its button
  click_settings_button(&mut c);
  assert_eq!(state(&mut c)["settings_open"], true);
  let (sx, sy) = centre(&state(&mut c)["sync_button"]);
  c.ok(json!({"cmd": "click", "x": sx, "y": sy}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], false, "Sync closes Settings");
  assert_eq!(state(&mut c)["focus"], "card", "the card takes the keys");
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["focus"], "sync", "closed by a key, back to its button");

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

/// Nobody sees the page behind a panel that fills the window, so it is drawn again when the panel goes. Windows cuts
/// the panel out of a canvas that has the size of the screen.
#[cfg(not(windows))]
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_page_behind_a_whole_panel_is_not_drawn() {
  let (_dir, _, _, app, mut c) = open_fixture("covered");
  let resize = |c: &mut Client, width: f64| {
    c.ok(json!({"cmd": "resize", "width": width, "height": 800.0}));
    c.ok(json!({"cmd": "wait_idle"}));
  };
  resize(&mut c, 640.0);
  click_settings_button(&mut c);
  c.ok(json!({"cmd": "wait_idle"}));
  let frames = canvas_frames(&mut c);
  for width in [600.0, 640.0, 660.0] {
    resize(&mut c, width);
  }
  assert_eq!(canvas_frames(&mut c), frames, "drawn behind the settings");
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let s = state(&mut c);
  assert_eq!(s["settings_open"], false);
  assert!(canvas_frames(&mut c) > frames, "the page has its new size");
  // beside the panel it is in sight
  click_settings_button(&mut c);
  let frames = canvas_frames(&mut c);
  resize(&mut c, 700.0);
  assert!(canvas_frames(&mut c) > frames);
  stop(app, c);
}

#[cfg(windows)]
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
#[allow(unsafe_code, reason = "Win32 FFI: inspect and dismiss the app's system menu")]
fn right_click_on_the_caption_opens_the_system_menu() {
  use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
  use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GUI_INMENUMODE, GUITHREADINFO, GetGUIThreadInfo, GetWindowThreadProcessId, PostMessageW,
    WM_CANCELMODE,
  };

  let dir = TempDir::new("caption-menu");
  let (app, mut c) = start_fixture(&dir, &fixture_notebook(&dir));
  let (x, y) = centre(&state(&mut c)["caption"]["Drag"]);
  let mut window = HWND::default();
  let thread = loop {
    // SAFETY: the PID is written into a local and the window belongs to the test process.
    window = unsafe { FindWindowExW(None, Some(window), None, None) }.unwrap();
    let mut pid = 0;
    let thread = unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    if pid == app.child.id() {
      break thread;
    }
  };
  c.ok(json!({"cmd":"hover","x":x,"y":y}));
  c.ok(json!({"cmd":"mouse","phase":"down","button":"right","x":x,"y":y}));
  c.post(&json!({"cmd":"mouse","phase":"up","button":"right","x":x,"y":y}))
    .unwrap();
  let start = Instant::now();
  loop {
    let mut info = GUITHREADINFO {
      cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
      ..Default::default()
    };
    // SAFETY: info is writable and the menu belongs to the app's thread.
    unsafe { GetGUIThreadInfo(thread, &mut info) }.unwrap();
    if info.flags.contains(GUI_INMENUMODE) {
      assert_eq!(unsafe { GetWindowThreadProcessId(info.hwndMenuOwner, None) }, thread);
      unsafe { PostMessageW(Some(info.hwndMenuOwner), WM_CANCELMODE, WPARAM(0), LPARAM(0)) }.unwrap();
      break;
    }
    assert!(start.elapsed() < QUICK, "no system menu on the caption");
    std::thread::sleep(Duration::from_millis(10));
  }
  c.answers(1);
  stop(app, c);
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

/// The notice that a page is coming goes with the frame that shows the page, on one without pictures too.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_loading_notice_goes_when_the_page_shows() {
  let dir = TempDir::new("loading-notice");
  let notebook = fixture_notebook(&dir);
  let mut app = App::start_env(&dir, &["--readback"], &[]);
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "open", "path": notebook}));
  // not wait_idle: it asks for frames
  until_state(&mut c, "blank", json!(false));
  until_state(&mut c, "said_loading", json!(false));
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
  let at = |x: f32| (x, y);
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
    status(&mut c);
    let said = state(&mut c)["notice"].to_string();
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
  let drawn = strokes(&notebook);
  // closes it first
  c.ok(json!({"cmd": "open", "path": notebook}));
  assert_eq!(state(&mut c)["pen_wet"], Value::Null);
  c.ok(pointer_at("pen", "up", (340.0, 320.0), 1016));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(strokes(&notebook), drawn + 1);

  // one that has to stay open shows the stroke itself, and once
  c.ok(pointer_at("pen", "down", (300.0, 300.0), 2000));
  c.ok(pointer_at("pen", "move", (340.0, 320.0), 2008));
  let header = notebook.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  std::fs::write(&header, b"damaged").unwrap();
  let answer = c.send(&json!({"cmd": "open", "path": notebook})).unwrap();
  assert_eq!(answer["ok"], false, "{answer}");
  let s = state(&mut c);
  assert_eq!([&s["pen_wet"], &s["blank"]], [&Value::Null, &json!(false)]);
  assert_ne!(s["close_error"], Value::Null);
  c.ok(pointer_at("pen", "up", (340.0, 320.0), 2016));
  std::fs::write(&header, &good).unwrap();
  until_state(&mut c, "close_error", Value::Null);
  assert_eq!(strokes(&notebook), drawn + 2);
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
  let toolbar = centre(&s["controls"]["open-folder:0"]);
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

fn shell_key(c: &mut Client, keys: &str) {
  c.ok(json!({"cmd":"key","keys":keys}));
  c.ok(json!({"cmd":"wait_idle"}));
}

fn shell_click(c: &mut Client, bounds: &Value) {
  let (x, y) = centre(bounds);
  c.ok(json!({"cmd":"click","x":x,"y":y}));
  c.ok(json!({"cmd":"wait_idle"}));
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shell_dismissal_440() {
  check_dismissal(440.);
}
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shell_dismissal_800() {
  check_dismissal(800.);
}
fn check_dismissal(width: f32) {
  let (_dir, _, _, app, mut c) = open_fixture("dismissal");
  c.ok(json!({"cmd":"resize","width":width,"height":700.}));
  c.ok(json!({"cmd":"tool","name":"pen"}));
  c.ok(json!({"cmd":"wait_idle"}));
  click_settings_button(&mut c);
  let before = state(&mut c);
  c.ok(pen("down", &[(30., 140.)]));
  c.ok(json!({"cmd":"wait_idle"}));
  let after = state(&mut c);
  assert_eq!(after["settings_open"], false);
  assert_eq!(before["canvas"][0], after["canvas"][0]);
  c.ok(pen("up", &[]));
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shell_scrolled_pressure() {
  let (_dir, _, _, app, mut c) = open_fixture("pressure-scroll");
  c.ok(json!({"cmd":"resize","width":800.,"height":320.}));
  c.ok(json!({"cmd":"wait_idle"}));
  click_settings_button(&mut c);
  let panel = state(&mut c)["settings_panel"].clone();
  let (x, y) = centre(&panel);
  let below = centre(&state(&mut c)["settings_items"]["response:strong"]).1 - y;
  c.ok(json!({"cmd":"scroll_window","x":x,"y":y,"dy":-below}));
  c.ok(json!({"cmd":"wait_idle"}));
  let strong = state(&mut c)["settings_items"]["response:strong"].clone();
  assert!(centre(&strong).1 < 320., "{strong}");
  shell_click(&mut c, &strong);
  let after = state(&mut c);
  assert_eq!(after["settings_open"], true);
  assert_eq!(after["settings"]["pen"]["response"], "strong");
  assert_eq!(after["settings_panel"], panel);
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shell_delete_tree() {
  check_shell_delete("tree", &["shift-tab"]);
}
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shell_delete_appearance() {
  check_shell_delete("appearance", &["ctrl-,", "end", "tab"]);
}
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shell_delete_dock() {
  check_shell_delete("dock", &["ctrl-,", "end", "tab", "tab", "tab"]);
}
fn check_shell_delete(name: &str, keys: &[&str]) {
  let (_dir, _, _, app, mut c) = open_fixture(name);
  c.ok(json!({"cmd":"tool","name":"pen"}));
  c.ok(pen("down", &[(200., 220.)]));
  c.ok(pen("move", &[(220., 220.)]));
  c.ok(pen("up", &[]));
  c.ok(json!({"cmd":"wait_idle"}));
  c.ok(json!({"cmd":"tool","name":"lasso"}));
  c.ok(pen("down", &[(160., 190.)]));
  c.ok(pen("move", &[(260., 190.), (260., 250.), (160., 250.), (160., 190.)]));
  c.ok(pen("up", &[]));
  c.ok(json!({"cmd":"wait_idle"}));
  let selected = state(&mut c)["selection_count"].clone();
  assert!(selected.as_u64().unwrap() > 0);
  for key in keys {
    shell_key(&mut c, key);
  }
  assert_ne!(state(&mut c)["focus"], "viewer");
  if name == "tree" {
    shell_key(&mut c, "ctrl-,");
    shell_key(&mut c, "escape");
    shell_key(&mut c, "delete");
    assert_eq!(
      state(&mut c)["selection_count"],
      selected,
      "Settings must return to the tree"
    );
    assert_eq!(state(&mut c)["focus"], "tree");
    c.ok(json!({"cmd":"resize","width":800.,"height":700.}));
    c.ok(json!({"cmd":"wait_idle"}));
    shell_key(&mut c, "ctrl-,");
    shell_key(&mut c, "escape");
    assert_eq!(state(&mut c)["focus"], "tree", "the temporarily hidden tree returns");
  }
  for key in ["backspace", "delete"] {
    shell_key(&mut c, key);
    assert_eq!(state(&mut c)["selection_count"], selected, "{name}: {key}");
  }
  if name == "tree" {
    c.ok(pen("down", &[(300., 320.)]));
    c.ok(pen("up", &[]));
    c.ok(json!({"cmd":"wait_idle"}));
    assert_eq!(
      state(&mut c)["focus"],
      "viewer",
      "A fresh pen gesture returns keyboard editing to the page"
    );
  } else {
    shell_key(&mut c, "escape");
    assert_eq!(state(&mut c)["focus"], "viewer");
    shell_key(&mut c, "delete");
    assert_eq!(state(&mut c)["selection_count"], 0);
  }
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shell_hidden_navigation_feedback() {
  let (_dir, _, _, app, mut c) = open_fixture("feedback");
  let nav = state(&mut c)["nav_button"].clone();
  shell_click(&mut c, &nav);
  let replace = state(&mut c)["controls"]["replace-pdf:0"].clone();
  shell_click(&mut c, &replace);
  assert!(state(&mut c)["notice"].as_str().is_some_and(|s| s.contains("PDF page")));
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shell_notice_during_stroke_keeps_the_canvas_origin() {
  let (_dir, _, _, app, mut c) = open_fixture("notice-origin");
  c.ok(json!({"cmd":"tool","name":"pen"}));
  c.ok(pen("down", &[(180., 200.)]));
  c.ok(json!({"cmd":"wait_idle"}));
  let before = state(&mut c);
  let long = "writing the snapshot cache: directory is unavailable ".repeat(10);
  for message in [
    Some("writing the snapshot cache: unavailable"),
    Some(long.as_str()),
    None,
  ] {
    c.ok(json!({"cmd":"notice","message":message}));
    c.ok(json!({"cmd":"wait_idle"}));
    let after = state(&mut c);
    match message {
      Some(m) => assert!(after["notice"].as_str().unwrap().contains(m)),
      None => assert_eq!(after["notice"], Value::Null),
    }
    assert_eq!(after["canvas"], before["canvas"]);
    assert_eq!(after["origin"], before["origin"]);
    c.ok(pen("move", &[(210., 200.)]));
  }
  c.ok(pen("up", &[]));
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shell_missing_settings_opener_returns_to_gear() {
  let (_dir, _, _, app, mut c) = open_fixture("removed-opener");
  c.ok(json!({"cmd":"resize","width":640.,"height":700.}));
  c.ok(json!({"cmd":"wait_idle"}));
  for key in ["tab", "tab", "tab", "ctrl-,"] {
    shell_key(&mut c, key);
  }
  assert_eq!(state(&mut c)["settings_open"], true);
  c.ok(json!({"cmd":"resize","width":1280.,"height":700.}));
  c.ok(json!({"cmd":"wait_idle"}));
  shell_key(&mut c, "escape");
  assert_eq!(state(&mut c)["focus"], "settings_button");
  stop(app, c);
}

fn mouse(phase: &str, at: (f32, f32)) -> Value {
  json!({"cmd": "mouse", "phase": phase, "x": at.0, "y": at.1})
}

/// A click whose press gets a frame before the release.
fn slow_click(c: &mut Client, at: (f32, f32)) {
  c.ok(mouse("down", at));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(mouse("up", at));
  c.ok(json!({"cmd": "wait_idle"}));
}

fn press_button(c: &mut Client, key: &str) {
  c.ok(json!({"cmd": "key", "keys": key}));
  c.ok(json!({"cmd": "key_up", "keys": key}));
  c.ok(json!({"cmd": "wait_idle"}));
}

fn side(rect: &Value, i: usize) -> f32 {
  rect[i].as_f64().unwrap() as f32
}

/// Without `wait_idle`, which asks for frames of its own.
/// Until a message lies over the page, or none does any more.
fn until_messages(c: &mut Client, shown: bool) {
  let start = Instant::now();
  while state(c)["messages"].is_null() == shown {
    assert!(start.elapsed() < Duration::from_secs(2), "never shown: {shown}");
    std::thread::sleep(Duration::from_millis(20));
  }
}

/// Feedback arrives while a stroke is drawn along the bottom edge of the canvas, where it will lie.
fn stroke_along_the_bottom(name: &str, kind: &str, feedback: &[Value]) {
  let dir = TempDir::new(name);
  let notebook = fixture_notebook(&dir);
  let before = new_strokes(&notebook, &[]);
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let start = state(&mut c);
  let canvas = start["canvas"].clone();
  // up and down, or the points between would be left out
  let y = |x: f32| {
    side(&canvas, 3)
      - if ((x / 10.0) as u32).is_multiple_of(2) {
        8.0
      } else {
        20.0
      }
  };
  let send = |c: &mut Client, phase: &str, x: f32| match kind {
    "mouse" => c.ok(mouse(phase, (side(&canvas, 0) + x, side(&canvas, 1) + y(x)))),
    _ => c.ok(json!({"cmd": "pointer", "kind": kind, "phase": phase, "px": true, "samples": [{"x": x, "y": y(x)}]})),
  };
  send(&mut c, "down", 200.0);
  send(&mut c, "move", 210.0);
  c.ok(json!({"cmd": "wait_idle"}));
  let renders = c.ok(json!({"cmd": "stats"}))["page_renders"].clone();
  let mut x = 210.0;
  for message in feedback {
    c.ok(message.clone());
    c.ok(json!({"cmd": "wait_idle"}));
    assert_eq!(state(&mut c)["messages"], Value::Null, "{message}");
    for _ in 0..4 {
      x += 10.0;
      send(&mut c, "move", x);
    }
  }
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(
    c.ok(json!({"cmd": "stats"}))["page_renders"],
    renders,
    "the page was drawn again"
  );
  send(&mut c, "up", x);
  until_messages(&mut c, true);
  let shown = state(&mut c);
  assert_eq!(shown["canvas"], canvas, "the page moved");
  quit(app, c, &notebook);
  let drawn = new_strokes(&notebook, &before);
  assert_eq!(drawn.len(), 1);
  let k = if kind == "mouse" {
    logical_px_per_pt(&start)
  } else {
    px_per_pt(&start)
  } as f32;
  let (ox, oy) = origin(&start);
  let points: Vec<_> = drawn[0]
    .points
    .iter()
    .map(|p| ((p.x - ox as f32) * k, (p.y - oy as f32) * k))
    .collect();
  for i in 0..=4 * feedback.len() {
    // a mouse stroke is smoothed
    let want = 210.0 + 10.0 * i as f32;
    assert!(points.iter().any(|p| (p.0 - want).abs() < 12.0), "{want}: {points:?}");
  }
}

fn arriving_notices() -> Vec<Value> {
  let long = "writing the snapshot cache: directory is unavailable ".repeat(30);
  vec![
    json!({"cmd": "notice", "message": "writing the snapshot cache: unavailable"}),
    json!({"cmd": "notice", "message": long}),
  ]
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_notice_waits_for_a_mouse_stroke_along_the_bottom() {
  stroke_along_the_bottom("notice-mouse", "mouse", &arriving_notices());
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_notice_waits_for_a_pen_stroke_along_the_bottom() {
  stroke_along_the_bottom("notice-pen", "pen", &arriving_notices());
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_save_error_leaves_the_origin_and_goes_after_the_stroke() {
  let (_dir, _, _, app, mut c) = open_fixture("close-error");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let canvas = state(&mut c)["canvas"].clone();
  c.ok(json!({"cmd": "notice", "close": true, "message": "Text not saved. Notebook kept open."}));
  c.ok(json!({"cmd": "wait_idle"}));
  until_messages(&mut c, true);
  let at = |x: f32| (side(&canvas, 0) + x, side(&canvas, 1) + 100.0);
  c.ok(mouse("down", at(200.0)));
  c.ok(mouse("move", at(230.0)));
  c.ok(json!({"cmd": "wait_idle"}));
  let drawing = state(&mut c);
  assert_eq!(drawing["close_error"], Value::Null, "a write worked again");
  assert!(!drawing["messages"].is_null(), "it went away during the stroke");
  assert_eq!(drawing["canvas"], canvas);
  c.ok(mouse("up", at(230.0)));
  until_messages(&mut c, false);
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_notice_waits_for_a_pan_and_keeps_every_error() {
  let (_dir, _, _, app, mut c) = open_fixture("notice-pan");
  let canvas = state(&mut c)["canvas"].clone();
  let at = |dy: f32| (side(&canvas, 0) + 200.0, side(&canvas, 1) + side(&canvas, 3) - 8.0 - dy);
  c.ok(mouse("down", at(0.0)));
  c.ok(mouse("move", at(20.0)));
  c.ok(json!({"cmd": "notice", "message": "first error"}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "notice", "message": "second error"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["messages"], Value::Null);
  c.ok(mouse("up", at(20.0)));
  until_messages(&mut c, true);
  let s = state(&mut c);
  assert_eq!(
    [&s["notice"], &s["notices"]],
    [&json!("second error"), &json!(["first error", "second error"])]
  );
  // one that goes away waits as well
  c.ok(mouse("down", at(150.0)));
  c.ok(json!({"cmd": "notice", "message": null}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(!state(&mut c)["messages"].is_null());
  assert_eq!(state(&mut c)["canvas"], canvas);
  c.ok(mouse("up", at(150.0)));
  until_messages(&mut c, false);
  stop(app, c);
}

/// The middle of the `i`th tool of a side dock.
fn side_tool(s: &Value, dock: &str, i: usize) -> (f32, f32) {
  let canvas = &s["canvas"];
  let x = match dock {
    "left" => side(canvas, 0) - 20.0,
    _ => side(canvas, 0) + side(canvas, 2) + 20.0,
  };
  (x, side(canvas, 1) + 4.0 + 34.0 * i as f32 + 16.0)
}

fn side_dock_click(name: &str, dock: &str, width: f32) {
  let (_dir, _, _, app, mut c) = open_fixture(name);
  click_settings_button(&mut c);
  click_settings_item(&mut c, dock);
  // high enough for all colours and widths: the last ones are scrolled away at 800
  c.ok(json!({"cmd": "resize", "width": width, "height": 1000.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let open = state(&mut c);
  assert_eq!(open["settings_open"], true);
  slow_click(&mut c, side_tool(&open, dock, 1));
  let after = state(&mut c);
  assert_eq!(after["tool"], "pen", "the click on the tool was lost");
  assert_eq!(after["settings_open"], false);
  for (control, tool, value) in [("color:red", "color", "red"), ("width:1", "width", "1")] {
    click_settings_button(&mut c);
    let open = state(&mut c);
    slow_click(&mut c, centre(&open["pen_row"][control]));
    let after = state(&mut c);
    let chosen = after["settings"]["pen"].to_string();
    assert!(chosen.contains(value), "{tool} {value}: {chosen}");
    assert_eq!(after["settings_open"], false);
  }
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_right_dock_takes_the_click_that_closes_settings() {
  side_dock_click("dock-right", "right", 1280.0);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_left_dock_in_a_narrow_window_takes_the_click_that_closes_settings() {
  side_dock_click("dock-left", "left", 800.0);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn undo_and_redo_work_from_the_gear_and_the_tree() {
  let (_dir, notebook, before, app, mut c) = open_fixture("undo-focus");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(strokes(&notebook), before + 1);
  click_settings_button(&mut c);
  shell_key(&mut c, "escape");
  for focus in ["settings_button", "tree"] {
    if focus == "tree" {
      shell_key(&mut c, "shift-tab");
    }
    assert_eq!(state(&mut c)["focus"], focus);
    shell_key(&mut c, "ctrl-z");
    assert_eq!(strokes(&notebook), before, "undo from {focus}");
    shell_key(&mut c, "ctrl-y");
    assert_eq!(strokes(&notebook), before + 1, "redo from {focus}");
    shell_key(&mut c, "ctrl-z");
    shell_key(&mut c, "ctrl-shift-z");
    assert_eq!(strokes(&notebook), before + 1, "Ctrl+Shift+Z from {focus}");
  }
  stop(app, c);
}

/// Shortcuts go on working after `lose` took the focused control away, and Delete removes no selection.
fn check_lost_focus(name: &str, selected: bool, lose: impl Fn(&mut Client)) {
  let (_dir, _, _, app, mut c) = open_fixture(name);
  c.ok(json!({"cmd": "resize", "width": 1000.0, "height": 700.0}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  if selected {
    c.ok(pen("down", &[(200.0, 220.0)]));
    c.ok(pen("move", &[(220.0, 220.0)]));
    c.ok(pen("up", &[]));
    c.ok(json!({"cmd": "tool", "name": "lasso"}));
    c.ok(pen("down", &[(160.0, 190.0)]));
    c.ok(pen(
      "move",
      &[(260.0, 190.0), (260.0, 250.0), (160.0, 250.0), (160.0, 190.0)],
    ));
    c.ok(pen("up", &[]));
  }
  c.ok(json!({"cmd": "tool", "name": if selected { "lasso" } else { "hand" }}));
  c.ok(json!({"cmd": "wait_idle"}));
  let count = state(&mut c)["selection_count"].clone();
  assert_eq!(count.as_u64().unwrap() > 0, selected);
  lose(&mut c);
  shell_key(&mut c, "delete");
  let after = state(&mut c);
  assert_eq!(after["selection_count"], count, "{after}");
  assert_eq!(after["focus"], if selected { "nav_button" } else { "viewer" });
  shell_key(&mut c, "ctrl-,");
  assert_eq!(state(&mut c)["settings_open"], true, "shortcuts died");
  stop(app, c);
}

fn close_more_with_focus_in_it(c: &mut Client) {
  c.ok(json!({"cmd": "resize", "width": 640.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  for key in ["tab", "tab", "tab"] {
    shell_key(c, key);
  }
  press_button(c, "enter");
  assert_eq!(state(c)["more"], true);
  tab_until(c, "open-file:0");
  shell_key(c, "escape");
  assert_eq!(state(c)["more"], false);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shortcuts_survive_the_more_menu_closing() {
  check_lost_focus("lost-more", false, close_more_with_focus_in_it);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn delete_keeps_the_selection_after_the_more_menu_closed() {
  check_lost_focus("lost-more-selection", true, close_more_with_focus_in_it);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shortcuts_survive_a_notice_dismissed_by_key() {
  check_lost_focus("lost-dismiss", false, |c| {
    c.ok(json!({"cmd": "notice", "message": "something happened"}));
    c.ok(json!({"cmd": "wait_idle"}));
    shell_key(c, "shift-tab");
    shell_key(c, "shift-tab");
    press_button(c, "enter");
    assert_eq!(state(c)["notice"], Value::Null);
  });
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn shortcuts_survive_the_focused_tree_being_hidden() {
  check_lost_focus("lost-tree", true, |c| {
    shell_key(c, "shift-tab");
    assert_eq!(state(c)["focus"], "tree");
    let nav = centre(&state(c)["nav_button"]);
    slow_click(c, nav);
  });
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_navigation_button_shows_the_tree_when_settings_hid_it() {
  let (_dir, _, _, app, mut c) = open_fixture("nav-settings");
  drag_list_to(&mut c, 480.0);
  c.ok(json!({"cmd": "resize", "width": 1000.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let shown = side(&state(&mut c)["canvas"], 0);
  assert!(shown > 100.0);
  click_settings_button(&mut c);
  let open = state(&mut c);
  assert_eq!(side(&open["canvas"], 0), 0.0);
  slow_click(&mut c, centre(&open["nav_button"]));
  let after = state(&mut c);
  assert_eq!(after["settings_open"], false);
  assert_eq!(side(&after["canvas"], 0), shown, "the tree went away again");
  slow_click(&mut c, centre(&open["nav_button"]));
  assert_eq!(
    side(&state(&mut c)["canvas"], 0),
    0.0,
    "the button still hides the tree"
  );
  stop(app, c);
}

/// Drags the edge of the page list to this place.
fn drag_list_to(c: &mut Client, x: f32) {
  let from = (side(&state(c)["canvas"], 0) - 3.0, 300.0);
  c.ok(mouse("down", from));
  c.ok(json!({"cmd": "wait_idle"}));
  for x in [(from.0 + x) / 2.0, x] {
    c.ok(mouse("move", (x - 3.0, 300.0)));
    c.ok(json!({"cmd": "wait_idle"}));
  }
  c.ok(mouse("up", (x - 3.0, 300.0)));
  c.ok(json!({"cmd": "wait_idle"}));
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_width_of_the_list_is_dragged_and_kept() {
  let (dir, notebook, _, app, mut c) = open_fixture("list-width");
  let list = |c: &mut Client| side(&state(c)["canvas"], 0);
  assert_eq!(list(&mut c), 248.0);
  for (to, is) in [(400.0, 400.0), (900.0, 560.0), (20.0, 180.0), (320.0, 320.0)] {
    drag_list_to(&mut c, to);
    assert_eq!(list(&mut c), is, "to {to}");
  }
  // over the page, where the canvas has the pointer
  c.ok(mouse("move", (700.0, 300.0)));
  assert_eq!(list(&mut c), 320.0, "let go");
  quit(app, c, &notebook);
  let (app, mut c) = start_fixture(&dir, &notebook);
  assert_eq!(list(&mut c), 320.0, "after a restart");
  // a panel beside the page leaves it its width, and the list stays open however far it is dragged
  c.ok(json!({"cmd": "resize", "width": 1000.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let sync = state(&mut c)["sync_button"].clone();
  shell_click(&mut c, &sync);
  let details = state(&mut c)["card_items"]["show_details"].clone();
  shell_click(&mut c, &details);
  drag_list_to(&mut c, 500.0);
  let s = state(&mut c);
  assert_eq!(s["places"], json!(["Beside(376.0)", "Beside(304.0)"]));
  assert_eq!(side(&s["canvas"], 2), 320.0);
  for phase in ["down", "up"] {
    c.ok(json!({"cmd": "mouse", "phase": phase, "x": 373.0, "y": 300.0, "again": true}));
  }
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(list(&mut c), 248.0, "a double click");
  stop(app, c);
}

/// What lies over the page is told to the host, which on Windows cuts it out of the canvas, and leaves the page alone.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn nothing_squeezes_the_page_in_a_narrow_window() {
  let (_dir, _, _, app, mut c) = open_fixture("narrow");
  c.ok(json!({"cmd": "layout_again"}));
  for (width, list, panel) in [
    (440.0, json!([0.0, 36.0, 304.0]), json!([0.0, 36.0, 440.0])),
    (800.0, Value::Null, json!([496.0, 36.0, 304.0])),
  ] {
    c.ok(json!({"cmd": "resize", "width": width, "height": 700.0}));
    c.ok(json!({"cmd": "wait_idle"}));
    let before = state(&mut c);
    let told = |c: &mut Client, wanted: &Value| {
      let s = state(c);
      assert_eq!(s["canvas"], before["canvas"], "the page moved");
      let overlays = s["overlays"].as_array().unwrap();
      let is = |o: &Value| o.as_array().unwrap()[..3] == wanted.as_array().unwrap()[..3];
      assert!(overlays.iter().any(is), "{wanted} is not told: {overlays:?}");
    };
    if !list.is_null() {
      assert_eq!(side(&before["canvas"], 0), 0.0, "closed at the start");
      shell_click(&mut c, &before["nav_button"]);
      told(&mut c, &list);
      shell_click(&mut c, &before["nav_button"]);
      assert_eq!(state(&mut c)["list"], false);
    }
    click_settings_button(&mut c);
    told(&mut c, &panel);
    shell_key(&mut c, "escape");
    shell_click(&mut c, &before["sync_button"]);
    let details = state(&mut c)["card_items"]["show_details"].clone();
    shell_click(&mut c, &details);
    told(&mut c, &panel);
    shell_key(&mut c, "escape");
    c.ok(json!({"cmd": "notice", "message": "something happened"}));
    until_messages(&mut c, true);
    let messages = state(&mut c)["messages"].clone();
    told(&mut c, &messages);
    c.ok(json!({"cmd": "notice", "message": null}));
    until_messages(&mut c, false);
    assert_eq!(state(&mut c)["overlays"].as_array().unwrap().len(), 1, "the zoom alone");
  }
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_notice_leaves_the_zoom_in_sight() {
  let (_dir, _, _, app, mut c) = open_fixture("notice-zoom");
  let mut hidden = Vec::new();
  for width in [390.0, 700.0, 768.0, 900.0, 1280.0] {
    c.ok(json!({"cmd": "resize", "width": width, "height": 800.0}));
    c.ok(json!({"cmd": "wait_idle"}));
    let before = state(&mut c);
    let [zoom] = &before["overlays"].as_array().unwrap()[..] else {
      panic!("not the zoom alone: {}", before["overlays"]);
    };
    for words in [1, 10, 60] {
      c.ok(json!({"cmd": "notice", "message": "something happened ".repeat(words)}));
      until_messages(&mut c, true);
      let s = state(&mut c);
      assert_eq!(s["canvas"], before["canvas"], "{width}: the page moved");
      assert!(
        s["overlays"].as_array().unwrap().contains(zoom),
        "{width}: the zoom moved"
      );
      let (messages, page) = (&s["messages"], &s["canvas"]);
      let [ends, begins] = [|r: &Value, i| side(r, i) + side(r, i + 2), |r: &Value, i| side(r, i)];
      let apart = (0..2).any(|i| ends(messages, i) <= begins(zoom, i) || ends(zoom, i) <= begins(messages, i));
      if !apart {
        hidden.push(format!("{width}, {words} times: {messages} over {zoom}"));
      }
      assert!((0..2).all(|i| begins(messages, i) >= begins(page, i) && ends(messages, i) <= ends(page, i)));
      if words == 60 {
        let wide = (side(page, 2) - 26.0).min(478.0);
        assert!(
          side(messages, 2) >= wide - 1.0,
          "{width}: narrower than it could be: {messages}"
        );
      }
      c.ok(json!({"cmd": "notice", "message": null}));
      until_messages(&mut c, false);
    }
  }
  assert!(hidden.is_empty(), "{hidden:#?}");
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_press_beside_the_drawer_closes_it_and_draws_nothing() {
  let (_dir, _, _, app, mut c) = open_fixture("drawer");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "resize", "width": 500.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let start = state(&mut c);
  let nav = start["nav_button"].clone();
  let open = |c: &mut Client| {
    shell_click(c, &nav);
    assert_eq!(state(c)["list"], true);
  };
  let closed = |c: &mut Client, how: &str| {
    c.ok(json!({"cmd": "wait_idle"}));
    let s = state(c);
    assert_eq!(s["list"], false, "{how}");
    assert_eq!(s["strokes"], start["strokes"], "{how} drew");
    let focus = if how == "Escape" { "nav_button" } else { "viewer" };
    assert_eq!(s["focus"], focus, "{how}");
  };
  open(&mut c);
  c.ok(mouse("down", (420.0, 300.0)));
  closed(&mut c, "a press of the mouse");
  c.ok(mouse("move", (440.0, 340.0)));
  c.ok(mouse("up", (440.0, 340.0)));
  closed(&mut c, "the mouse");
  open(&mut c);
  c.ok(pen("down", &[(400.0, 200.0)]));
  closed(&mut c, "a press of the pen");
  c.ok(pen("move", &[(420.0, 240.0)]));
  c.ok(pen("up", &[]));
  closed(&mut c, "the pen");
  open(&mut c);
  shell_key(&mut c, "escape");
  closed(&mut c, "Escape");
  open(&mut c);
  // below the section
  let (x, y) = centre(&state(&mut c)["controls"]["expand:0"]);
  let page = (x + 60.0, y + 32.0);
  slow_click(&mut c, page);
  closed(&mut c, "a page");
  // the next press draws
  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_ne!(state(&mut c)["strokes"], start["strokes"]);
  // beside the page it is as it was, and the drawer does not come back
  open(&mut c);
  for (width, list) in [(900.0, true), (500.0, false)] {
    c.ok(json!({"cmd": "resize", "width": width, "height": 700.0}));
    c.ok(json!({"cmd": "wait_idle"}));
    assert_eq!(state(&mut c)["list"], list, "{width}");
  }
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_list_that_goes_for_a_panel_hands_the_focus_on() {
  let (_dir, _, _, app, mut c) = open_fixture("list-focus");
  let is = |c: &mut Client, list: bool, focus: &str, when: &str| {
    let s = state(c);
    assert_eq!([&s["list"], &s["focus"]], [&json!(list), &json!(focus)], "{when}");
  };
  c.ok(json!({"cmd": "resize", "width": 500.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let nav = state(&mut c)["nav_button"].clone();
  shell_click(&mut c, &nav);
  is(&mut c, true, "viewer", "opened by a click");
  shell_click(&mut c, &nav);
  is(&mut c, false, "viewer", "closed by a click");
  shell_click(&mut c, &nav);
  shell_key(&mut c, "escape");
  is(&mut c, false, "nav_button", "Escape");
  press_button(&mut c, "enter");
  is(&mut c, true, "tree", "opened by a key");
  shell_key(&mut c, "ctrl-,");
  is(&mut c, false, "response:normal", "the settings take its place");
  shell_key(&mut c, "escape");
  is(&mut c, false, "settings_button", "it does not come back over the page");
  c.ok(json!({"cmd": "resize", "width": 1000.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  drag_list_to(&mut c, 480.0);
  shell_key(&mut c, "shift-tab");
  is(&mut c, true, "tree", "beside the page");
  shell_key(&mut c, "ctrl-,");
  is(&mut c, false, "response:normal", "it gives way");
  shell_key(&mut c, "escape");
  is(&mut c, true, "tree", "and comes back with the focus");
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_page_opened_by_a_key_closes_the_drawer_and_no_list_beside() {
  let dir = TempDir::new("drawer-enter");
  let notebook = dir.join("n.oxnote");
  let mut nb = Notebook::new("N");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![ink_page(3), Page::new("b"), Page::new("c")],
  }));
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  drop(store);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let is = |c: &mut Client, page: &str, list: bool, focus: &str, when: &str| {
    let s = state(c);
    assert_eq!(
      [&s["page"], &s["list"], &s["focus"]],
      [&json!(page), &json!(list), &json!(focus)],
      "{when}"
    );
  };
  // beside the page one goes on through the list
  shell_key(&mut c, "shift-tab");
  shell_key(&mut c, "home");
  shell_key(&mut c, "down");
  for page in ["b", "c"] {
    shell_key(&mut c, "down");
    press_button(&mut c, "enter");
    is(&mut c, page, true, "tree", "beside the page");
  }
  c.ok(json!({"cmd": "resize", "width": 500.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let nav = state(&mut c)["nav_button"].clone();
  for (keys, page) in [
    (&["up", "enter"][..], "b"),
    (&["enter"], "b"),
    (&["down", "space"], "c"),
    (&["space"], "c"),
  ] {
    shell_click(&mut c, &nav);
    shell_key(&mut c, "escape");
    press_button(&mut c, "enter");
    assert_eq!(
      [&state(&mut c)["list"], &state(&mut c)["focus"]],
      [&json!(true), &json!("tree")]
    );
    for key in keys {
      press_button(&mut c, key);
    }
    is(&mut c, page, false, "viewer", &format!("{keys:?} in the drawer"));
  }
  // the keys are for the page now
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let strokes = state(&mut c)["strokes"].clone();
  pen_stroke(&mut c, json!({}));
  assert_ne!(state(&mut c)["strokes"], strokes);
  shell_key(&mut c, "ctrl-z");
  assert_eq!(state(&mut c)["strokes"], strokes);
  stop(app, c);
}

/// Presses the last button of the window: the one that dismisses the lowest message.
fn dismiss_last(c: &mut Client) {
  shell_key(c, "shift-tab");
  shell_key(c, "shift-tab");
  press_button(c, "enter");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_dismissed_refresh_error_stays_away_until_something_changes() {
  let dir = TempDir::new("refresh-error");
  // an import has no folder that is looked at every 2 s
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
  let (app, mut c) = start_fixture(&dir, &source);
  let refreshed = |c: &mut Client, error: Option<&str>| {
    c.ok(json!({"cmd": "refreshed", "error": error}));
    c.ok(json!({"cmd": "wait_idle"}));
    state(c)["failure"].clone()
  };
  assert_eq!(refreshed(&mut c, Some("disk full")), "disk full");
  dismiss_last(&mut c);
  assert_eq!(refreshed(&mut c, Some("disk full")), Value::Null, "dismissed and back");
  assert_eq!(refreshed(&mut c, Some("share gone")), "share gone", "another error");
  dismiss_last(&mut c);
  assert_eq!(refreshed(&mut c, None), Value::Null);
  assert_eq!(refreshed(&mut c, Some("share gone")), "share gone", "after a success");
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_click_in_the_tree_takes_the_keyboard_cursor_along() {
  let dir = TempDir::new("tree-click");
  let notebook = dir.join("sync.oxnote");
  let mut nb = Notebook::new("Sync");
  for (name, pages) in [("One", ["a1", "a2"]), ("Two", ["b1", "b2"])] {
    nb.entries.push(SectionEntry::Section(Section {
      id: SectionId::new(),
      name: name.into(),
      color: None,
      pages: pages.map(Page::new).into(),
    }));
  }
  let device = Uuid::parse_str(DEVICE).unwrap();
  let mut other = Store::create(FsStorage::new(&notebook), nb.id, device).unwrap();
  other.apply(into_ops(nb), 0).unwrap();
  let (app, mut c) = start_fixture(&dir, &notebook);
  let top = side(&state(&mut c)["canvas"], 1) + 49.0;
  let click = |c: &mut Client, x: f32, row: usize| slow_click(c, (x, top + 32.0 * row as f32));
  let at = |c: &mut Client| {
    let s = state(c);
    [&s["tree_cursor"], &s["page"]].map(|v| v.as_str().unwrap().to_string())
  };

  shell_key(&mut c, "shift-tab");
  assert_eq!(state(&mut c)["focus"], "tree");
  click(&mut c, 120.0, 4);
  assert_eq!(at(&mut c), ["b1", "b1"], "a click on a page");
  shell_key(&mut c, "down");
  assert_eq!(at(&mut c), ["b2", "b1"], "the arrow starts there and opens nothing");

  let section = SectionId::new();
  let new = Op::CreateSection {
    id: section,
    parent: None,
    pos: "1".into(),
    name: "New".into(),
    color: None,
  };
  other.apply(vec![new], 0).unwrap();
  let start = Instant::now();
  while state(&mut c)["tree_rows"] != 7 {
    assert!(start.elapsed() < QUICK, "the new row never came");
    std::thread::sleep(Duration::from_millis(50));
  }
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(at(&mut c), ["b2", "b1"], "a row came above");
  click(&mut c, 120.0, 3);
  assert_eq!(at(&mut c), ["a2", "a2"], "a click after the refresh");
  shell_key(&mut c, "down");
  assert_eq!(at(&mut c), ["Two", "a2"]);
  shell_key(&mut c, "home");
  assert_eq!(at(&mut c), ["New", "a2"], "the new row is the first");
  click(&mut c, 20.0, 4);
  assert_eq!(state(&mut c)["tree_rows"], 5);
  assert_eq!(at(&mut c), ["Two", "a2"], "a click on a disclosure");
  shell_key(&mut c, "up");
  assert_eq!(at(&mut c), ["a2", "a2"]);
  stop(app, c);
}

/// The stats early in a stroke and at its end, and how many strokes that took. `sample` makes the request for a phase
/// and the number of the sample; the last stroke stays down.
///
/// GPUI draws all of a window again when it gets or loses the focus or the pointer, which the windows of other tests
/// cause: such a stroke says nothing about what the app builds, and another one follows. If the app itself has the whole
/// window drawn during each stroke, there is none without. Nor does one with hardly a frame, for which the machine was busy.
fn undisturbed_stroke(c: &mut Client, sample: impl Fn(&str, usize) -> Value) -> (Value, Value, usize) {
  const TRIES: usize = 20;
  // at the rate of a pen: waiting for each answer makes the stroke long, and the more often disturbed. Slower where a
  // frame takes long, so that enough of them are drawn
  let moves = |c: &mut Client, range: std::ops::Range<usize>, pause: f64| {
    let n = range.len();
    for i in range {
      c.post(&sample("move", i)).unwrap();
      std::thread::sleep(Duration::from_secs_f64(pause / 1e3));
    }
    c.answers(n);
    c.ok(json!({"cmd": "stats"}))
  };
  for tries in 1..=TRIES {
    c.ok(sample("down", 0));
    let first = moves(c, 1..6, 25.0);
    let frame = first["frame_ms"]["p50"].as_f64().unwrap_or(100.0);
    let last = moves(c, 6..31, (0.6 * frame).clamp(25.0, 200.0));
    let [early, all] = [&first, &last].map(|s| s["frame_ms"]["n"].as_u64().unwrap());
    if last["refreshes"] == first["refreshes"] && all >= early + 8 {
      return (first, last, tries);
    }
    println!("disturbed, {early} and {all} frames");
    c.ok(sample("up", 30));
  }
  panic!("the whole window was drawn again, or hardly a frame, in every one of {TRIES} strokes");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_pen_stroke_builds_no_controls_and_no_rows() {
  let (_dir, notebook, before, app, mut c) = open_fixture("chrome-stroke");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let mut drawn = 0;
  for kind in ["pen", "mouse"] {
    let sample = |phase: &str, i: usize| {
      let at = (300.0 + 4.0 * i as f32, 300.0 + 20.0 * (i % 2) as f32);
      pointer(kind, phase, &[at], json!({"px": true}))
    };
    let (first, last, tries) = undisturbed_stroke(&mut c, sample);
    c.ok(sample("up", 30));
    drawn += tries;
    for k in ["chrome_built", "tree_rows_built"] {
      let [first, last] = [&first, &last].map(|s| s[k].as_u64().unwrap());
      assert!(first > 0, "{k} is counted");
      assert_eq!(last, first, "{k} during a {kind} stroke");
    }
  }
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(quit(app, c, &notebook), before + drawn);
}

/// The controls are built again only when what they show changes: each such change must reach them at once.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn controls_kept_between_frames_show_every_change() {
  let dir = TempDir::new("chrome-state");
  let notebook = dir.join("many.oxnote");
  let mut nb = Notebook::new("Many");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: (0..60).map(|i| Page::new(format!("p{i}"))).collect(),
  }));
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  drop(store);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let drawn = |c: &mut Client, part: &str, want: &str| {
    let s = state(c);
    let is = s[part].as_str().unwrap();
    assert!(is.contains(want), "{part} without {want}: {is}");
  };
  let built = |c: &mut Client| {
    c.ok(json!({"cmd": "wait_idle"}));
    let s = c.ok(json!({"cmd": "stats"}));
    ["chrome_built", "tree_rows_built"].map(|k| s[k].as_u64().unwrap())
  };
  drawn(&mut c, "title_bar", "name: \"p0  ·  Many\"");
  drawn(&mut c, "title_bar", "state: InSync");
  drawn(&mut c, "dock", "touch: None");

  // the tool, its colour, the eraser end of the pen
  c.ok(json!({"cmd": "tool", "name": "pencil"}));
  c.ok(json!({"cmd": "wait_idle"}));
  drawn(&mut c, "dock", "tool: Some(Pencil), shown: Some(Pencil)");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let dock = state(&mut c)["dock"].clone();
  let colour = state(&mut c)["pen_row"]
    .as_object()
    .unwrap()
    .keys()
    .filter(|k| k.starts_with("color:"))
    .nth(2)
    .cloned();
  click_pen_row(&mut c, &colour.unwrap());
  c.ok(json!({"cmd": "wait_idle"}));
  assert_ne!(state(&mut c)["dock"], dock, "the colour chosen");
  let eraser = json!({"eraser": true});
  c.ok(pointer("pen", "down", &[(350.0, 305.0)], eraser));
  std::thread::sleep(Duration::from_millis(100));
  drawn(&mut c, "dock", "tool: Some(Pen), shown: Some(Eraser)");
  c.ok(pointer("pen", "up", &[(350.0, 305.0)], json!({})));
  c.ok(json!({"cmd": "wait_idle"}));
  drawn(&mut c, "dock", "tool: Some(Pen), shown: Some(Pen)");

  // zoom and page
  c.ok(json!({"cmd": "wheel", "x": 400.0, "y": 300.0, "dy": 60.0, "unit": "pixels", "ctrl": true}));
  c.ok(json!({"cmd": "wait_idle"}));
  let percent = (zoom(&state(&mut c)) * 100.0).round();
  assert_ne!(percent, 100.0);
  drawn(&mut c, "tree_pane", &format!("zoom_percent: {percent}"));
  let selected = |c: &mut Client| {
    let s = state(c)["tree_pane"].as_str().unwrap().to_string();
    s.split("selected: ")
      .nth(1)
      .unwrap()
      .split(", ")
      .next()
      .unwrap()
      .to_string()
  };
  let page = selected(&mut c);
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  drawn(&mut c, "title_bar", "name: \"p1  ·  Many\"");
  assert_ne!(selected(&mut c), page);

  // focus and the cursor; the pointer over a row; a cursor that only scrolls into view
  shell_key(&mut c, "shift-tab");
  assert_eq!(state(&mut c)["focus"], "tree");
  c.ok(json!({"cmd": "wait_idle"}));
  drawn(&mut c, "tree_pane", "focused: true");
  shell_key(&mut c, "home");
  c.ok(json!({"cmd": "wait_idle"}));
  drawn(&mut c, "tree_pane", "cursor: 0, focused: true");
  let top = side(&state(&mut c)["canvas"], 1);
  let before = built(&mut c);
  c.ok(json!({"cmd": "hover", "x": 120.0, "y": top + 49.0 + 64.0}));
  std::thread::sleep(Duration::from_millis(100));
  let hovered = built(&mut c);
  assert!(hovered[1] > before[1], "a row under the pointer");
  // GPUI builds all of the window when the keyboard follows the pointer: not what is tested below
  shell_key(&mut c, "home");
  std::thread::sleep(Duration::from_millis(100));
  let hovered = built(&mut c);
  c.ok(json!({"cmd": "scroll_window", "x": 120.0, "y": top + 120.0, "dy": -400.0}));
  std::thread::sleep(Duration::from_millis(100));
  let scrolled = built(&mut c);
  assert!(scrolled[1] > hovered[1], "the list scrolled");
  shell_key(&mut c, "home");
  std::thread::sleep(Duration::from_millis(100));
  assert!(built(&mut c)[1] > scrolled[1], "back to the cursor at the top");
  drawn(&mut c, "tree_pane", "cursor: 0, focused: true");
  drawn(&mut c, "tree_pane", "rows: 61");
  shell_key(&mut c, "left");
  c.ok(json!({"cmd": "wait_idle"}));
  drawn(&mut c, "tree_pane", "rows: 1, cursor: 0");

  // the look, the panels, the width
  click_settings_button(&mut c);
  drawn(&mut c, "title_bar", "settings_open: true");
  click_settings_item(&mut c, "light");
  c.ok(json!({"cmd": "wait_idle"}));
  for part in ["title_bar", "tree_pane", "dock"] {
    drawn(&mut c, part, "light: true");
  }
  click_settings_item(&mut c, "left");
  c.ok(json!({"cmd": "wait_idle"}));
  drawn(&mut c, "dock", "place: Left");
  click_settings_button(&mut c);
  c.ok(json!({"cmd": "wait_idle"}));
  drawn(&mut c, "title_bar", "settings_open: false");
  let (x, y) = centre(&state(&mut c)["sync_button"]);
  c.ok(json!({"cmd": "click", "x": x, "y": y}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["card"], "sync");
  let (dx, dy) = centre(&state(&mut c)["card_items"]["show_details"]);
  c.ok(json!({"cmd": "click", "x": dx, "y": dy}));
  c.ok(json!({"cmd": "wait_idle"}));
  drawn(&mut c, "title_bar", "sync_open: true");

  // a log that has not come yet: the waiting state on the sync icon
  std::fs::write(
    notebook.join(format!("log/{DEVICE}/.00000001.jsonl.icloud")),
    "bplist00",
  )
  .unwrap();
  let start = Instant::now();
  // the title bar shows it a frame after the app knows it
  loop {
    let s = state(&mut c);
    let bar = s["title_bar"].as_str().unwrap();
    if bar.contains("state: Waiting") {
      break;
    }
    assert!(start.elapsed() < QUICK, "sync is {}, shown is {bar}", s["sync_state"]);
    std::thread::sleep(Duration::from_millis(50));
  }
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn passing_feedback_leaves_a_failure_until_it_is_dismissed() {
  let dir = TempDir::new("failure-stays");
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
  let (app, mut c) = start_fixture(&dir, &source);
  let send = |c: &mut Client, v: Value| {
    c.ok(v);
    c.ok(json!({"cmd": "wait_idle"}));
    let s = state(c);
    [s["failure"].clone(), s["notice"].clone()]
  };
  let refresh = json!({"cmd": "refreshed", "error": "share gone"});
  assert_eq!(send(&mut c, refresh.clone()), [json!("share gone"), Value::Null]);
  let one = side(&state(&mut c)["messages"], 3);
  assert_eq!(
    send(&mut c, json!({"cmd": "notice", "message": "PDF replaced"})),
    [json!("share gone"), json!("PDF replaced")]
  );
  assert!(side(&state(&mut c)["messages"], 3) > one, "both are on screen");
  assert_eq!(send(&mut c, refresh.clone())[0], "share gone", "the next look");
  dismiss_last(&mut c);
  assert_eq!(send(&mut c, refresh.clone()), [json!("share gone"), Value::Null]);
  dismiss_last(&mut c);
  assert_eq!(send(&mut c, refresh), [Value::Null, Value::Null], "dismissed and back");
  stop(app, c);
}

/// Windows asks GPUI for these with every move of the mouse, and GPUI forgets them with every frame.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn frames_that_keep_the_title_bar_still_have_its_caption_areas() {
  let dir = TempDir::new("caption");
  let notebook = fixture_notebook(&dir);
  let (app, mut c) = start_fixture_env(&dir, &notebook, &[("OXNOTE_CAPTION", "1")]);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let areas = state(&mut c)["caption"].clone();
  assert_eq!(areas.as_object().unwrap().len(), 4, "{areas}");
  for (area, bounds) in areas.as_object().unwrap() {
    let (x, y) = centre(bounds);
    c.ok(json!({"cmd": "hover", "x": x, "y": y}));
    let (first, last, _) = undisturbed_stroke(&mut c, |phase, i| {
      let at = [(200.0 + 4.0 * i as f32, 300.0 + 20.0 * (i % 2) as f32)];
      pen(phase, if phase == "up" { &[] } else { &at })
    });
    assert_eq!(
      last["built"], first["built"],
      "title bar, page list, dock: built again over {area}"
    );
    let s = state(&mut c);
    assert_eq!(s["caption"], areas);
    assert_eq!(s["caption_under"], json!([area]));
    c.ok(pen("up", &[]));
  }
  stop(app, c);
}

fn activation(c: &mut Client, active: bool) {
  c.ok(json!({"cmd": "activation", "active": active}));
}

/// Another window takes the focus while the mouse is down; its release never comes.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn losing_the_window_ends_what_the_mouse_began() {
  let dir = TempDir::new("deactivated");
  let (app, mut c, notebook, mut other) = synced_ink(&dir, &[]);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let mut seen = new_strokes(&notebook, &[]);
  let canvas = state(&mut c)["canvas"].clone();
  let at = |x: f32, y: f32| (side(&canvas, 0) + x, side(&canvas, 1) + y);
  let zigzag = |c: &mut Client, y: f32| {
    c.ok(mouse("down", at(300.0, y)));
    for i in 1..8 {
      c.ok(mouse("move", at(300.0 + 20.0 * i as f32, y + 30.0 * (i % 2) as f32)));
    }
  };
  let mut drawn = |n: usize, what: &str| {
    let new = new_strokes(&notebook, &seen);
    assert_eq!(new.len(), n, "{what}");
    seen.extend(new.iter().cloned());
    new
  };

  // a stroke: kept as with a release, and what waited for it goes on
  zigzag(&mut c, 100.0);
  c.ok(json!({"cmd": "notice", "message": "something happened"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["messages"], Value::Null);
  activation(&mut c, false);
  until_messages(&mut c, true);
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(drawn(1, "the stroke")[0].points.len() > 4);
  other.shown_after(&mut c);
  drawn(1, "of the other device");
  activation(&mut c, true);
  c.ok(mouse("up", at(450.0, 100.0)));
  c.ok(json!({"cmd": "notice", "message": null}));
  until_messages(&mut c, false);

  // Space and the drag it began
  shell_key(&mut c, "space");
  c.ok(mouse("down", at(300.0, 200.0)));
  c.ok(mouse("move", at(280.0, 180.0)));
  activation(&mut c, false);
  c.ok(json!({"cmd": "notice", "message": "something happened"}));
  until_messages(&mut c, true);
  c.ok(json!({"cmd": "notice", "message": null}));
  until_messages(&mut c, false);
  activation(&mut c, true);
  let still = origin(&state(&mut c));
  zigzag(&mut c, 200.0);
  c.ok(mouse("up", at(440.0, 230.0)));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(origin(&state(&mut c)), still, "Space is not held any more");
  drawn(1, "the stroke after Space");

  // the pen took over from the mouse: its stroke goes on
  zigzag(&mut c, 300.0);
  let px = |phase: &str, x: f32, y: f32| json!({"cmd": "pointer", "kind": "pen", "phase": phase, "px": true, "samples": [{"x": x, "y": y}]});
  c.ok(px("down", 500.0, 400.0));
  c.ok(px("move", 520.0, 430.0));
  activation(&mut c, false);
  for i in 0..6 {
    let answer = c.ok(px("move", 540.0 + 20.0 * i as f32, 400.0 + 30.0 * (i % 2) as f32));
    assert_eq!(answer["inking"], true, "the pen's stroke was ended");
  }
  c.ok(px("up", 640.0, 430.0));
  c.ok(json!({"cmd": "wait_idle"}));
  activation(&mut c, true);
  let pen = new_strokes(&notebook, &seen);
  let wide = |s: &Stroke| {
    let x = s.points.iter().map(|p| p.x);
    (x.clone().fold(f32::MIN, f32::max) - x.fold(f32::MAX, f32::min)) * px_per_pt(&state(&mut c)) as f32
  };
  let mut wide = wide;
  assert!(pen.iter().any(|s| wide(s) > 130.0), "{pen:?}");

  // the lasso selects what it is around
  c.ok(json!({"cmd": "tool", "name": "lasso"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let (w, h) = (side(&canvas, 2), side(&canvas, 3));
  c.ok(mouse("down", at(5.0, 5.0)));
  for (x, y) in [(w - 5.0, 5.0), (w - 5.0, h - 5.0), (5.0, h - 5.0), (5.0, 10.0)] {
    c.ok(mouse("move", at(x, y)));
  }
  activation(&mut c, false);
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(state(&mut c)["selection_count"].as_u64().unwrap() > 0);
  stop(app, c);
}

/// What changes the layout waits for the pen, however it is asked for.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn commands_that_move_the_canvas_wait_for_the_end_of_a_stroke() {
  let (_dir, _, _, app, mut c) = open_fixture("layout-waits");
  c.ok(json!({"cmd": "resize", "width": 800.0, "height": 700.0}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let shown = state(&mut c);
  assert!(side(&shown["canvas"], 0) > 100.0, "the navigation is open");
  type Ask = fn(&mut Client, &Value);
  let nav: Ask = |c, s| shell_click(c, &s["nav_button"]);
  let sync: Ask = |c, s| {
    shell_click(c, &s["sync_button"]);
    let details = state(c)["card_items"]["show_details"].clone();
    shell_click(c, &details);
  };
  let settings: Ask = |c, _| shell_key(c, "ctrl-,");
  let more: Ask = |c, _| {
    for _ in 0..3 {
      shell_key(c, "tab");
    }
    press_button(c, "enter");
  };
  let escape: Ask = |c, _| shell_key(c, "escape");
  for (name, ask, undo) in [
    ("settings", settings, escape),
    ("navigation", nav, nav),
    ("sync", sync, escape),
    ("more", more, escape),
  ] {
    if name == "more" {
      c.ok(json!({"cmd": "resize", "width": 640.0, "height": 700.0}));
      c.ok(json!({"cmd": "wait_idle"}));
    }
    let before = state(&mut c);
    c.ok(pen("down", &[(180.0, 200.0)]));
    c.ok(pen("move", &[(190.0, 220.0)]));
    c.ok(json!({"cmd": "wait_idle"}));
    ask(&mut c, &before);
    std::thread::sleep(Duration::from_millis(100));
    for i in 0..4 {
      c.ok(pen("move", &[(200.0 + 10.0 * i as f32, 200.0 + 20.0 * (i % 2) as f32)]));
      c.ok(json!({"cmd": "wait_idle"}));
      let during = state(&mut c);
      for k in ["canvas", "origin", "places", "settings_open", "more"] {
        assert_eq!(during[k], before[k], "{k} during the stroke: {name}");
      }
    }
    c.ok(pen("up", &[]));
    let start = Instant::now();
    let around = |s: &Value| [&s["canvas"], &s["places"]].map(Value::clone);
    while around(&state(&mut c)) == around(&before) {
      assert!(start.elapsed() < Duration::from_secs(2), "{name} never came");
      std::thread::sleep(Duration::from_millis(20));
    }
    c.ok(json!({"cmd": "wait_idle"}));
    undo(&mut c, &before);
    assert_eq!(around(&state(&mut c)), around(&before), "{name} and back");
  }
  c.ok(json!({"cmd": "resize", "width": 800.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  // twice is there and back, Escape twice is one
  let before = state(&mut c);
  c.ok(pen("down", &[(180.0, 200.0)]));
  for key in ["ctrl-,", "ctrl-,"] {
    shell_key(&mut c, key);
  }
  c.ok(pen("up", &[]));
  std::thread::sleep(Duration::from_millis(200));
  assert_eq!(state(&mut c)["settings_open"], false);
  assert_eq!(state(&mut c)["canvas"], before["canvas"]);
  c.ok(pen("down", &[(180.0, 200.0)]));
  for _ in 0..2 {
    shell_click(&mut c, &before["nav_button"]);
  }
  c.ok(pen("up", &[]));
  std::thread::sleep(Duration::from_millis(200));
  assert_eq!(state(&mut c)["canvas"], before["canvas"], "the navigation twice");
  // Escape closes what still waits to open
  c.ok(pen("down", &[(180.0, 200.0)]));
  shell_click(&mut c, &before["sync_button"]);
  let details = state(&mut c)["card_items"]["show_details"].clone();
  shell_click(&mut c, &details);
  shell_key(&mut c, "escape");
  c.ok(pen("up", &[]));
  std::thread::sleep(Duration::from_millis(200));
  assert_eq!(state(&mut c)["canvas"], before["canvas"], "sync and Escape");
  // a window that becomes too narrow for the navigation
  c.ok(pen("down", &[(180.0, 200.0)]));
  c.ok(json!({"cmd": "resize", "width": 600.0, "height": 700.0}));
  std::thread::sleep(Duration::from_millis(200));
  c.ok(pen("move", &[(190.0, 220.0)]));
  c.ok(json!({"cmd": "wait_idle"}));
  let narrow = side(&state(&mut c)["canvas"], 0);
  assert!(narrow > 100.0, "the navigation went away during the stroke");
  c.ok(pen("up", &[]));
  std::thread::sleep(Duration::from_millis(200));
  assert_eq!(side(&state(&mut c)["canvas"], 0), 0.0);
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_notice_waits_for_fingers_on_a_trackpad() {
  let dir = TempDir::new("trackpad");
  let notebook = fixture_notebook(&dir);
  let (app, mut c) = start_fixture_env(&dir, &notebook, &[("OXNOTE_PEN_INPUT", "1")]);
  let canvas = state(&mut c)["canvas"].clone();
  let (x, y) = centre(&canvas);
  let pad = |c: &mut Client, pad: &str, phase: &str, d: f32| {
    c.ok(json!({"cmd": "trackpad", "pad": pad, "phase": phase, "x": x, "y": y, "d": d}));
    // what the host sees counts from the next frame on
    if phase == "down" {
      until_state(c, "touched", json!(true));
    }
  };
  let notice = |c: &mut Client, message: Option<&str>| {
    c.ok(json!({"cmd": "notice", "message": message}));
  };
  let gone = |c: &mut Client| {
    notice(c, None);
    until_messages(c, false);
  };
  for (name, end) in [
    ("scroll", "up"),
    ("scroll", "cancel"),
    ("pinch", "up"),
    ("pinch", "cancel"),
    ("host", "up"),
    ("scroll", "deactivated"),
    ("pinch", "deactivated"),
    ("host", "deactivated"),
  ] {
    pad(&mut c, name, "down", 0.0);
    pad(&mut c, name, "move", 5.0);
    notice(&mut c, Some("something happened"));
    for d in [-5.0, 5.0, -5.0] {
      std::thread::sleep(Duration::from_millis(200));
      assert_eq!(state(&mut c)["messages"], Value::Null, "during {name}");
      pad(&mut c, name, "move", d);
    }
    if end == "deactivated" {
      let start = Instant::now();
      activation(&mut c, false);
      until_messages(&mut c, true);
      assert!(
        start.elapsed() < Duration::from_secs(1),
        "only given up as lost: {name}"
      );
      activation(&mut c, true);
      pad(&mut c, name, "up", 0.0);
    } else {
      pad(&mut c, name, end, 0.0);
      until_messages(&mut c, true);
    }
    gone(&mut c);
  }
  // X11: fingers in parts of a line, each event like the one before, and nothing at the end
  let line =
    |d: f32| json!({"cmd": "trackpad", "pad": "scroll", "phase": "move", "x": x, "y": y, "d": d, "lines": true});
  // without waiting for the answers, which take 50 ms each. A busy machine can hold the events up for so long that the
  // pan is over, so one try of a few has to do; without the fix, none does.
  let pan = |c: &mut Client| {
    c.post(&line(0.4)).unwrap();
    c.post(&json!({"cmd": "notice", "message": "something happened"}))
      .unwrap();
    for i in 0..25 {
      std::thread::sleep(Duration::from_millis(20));
      c.post(&line(if i % 2 == 0 { -0.7 } else { 0.7 })).unwrap();
    }
    c.answers(27);
    // the last event is as old as the answers
    state(c)["messages"].is_null()
  };
  let held = (0..5).any(|_| {
    let held = pan(&mut c);
    until_messages(&mut c, true);
    gone(&mut c);
    held
  });
  assert!(held, "during a pan on X11");
  let start = Instant::now();
  notice(&mut c, Some("something happened"));
  while state(&mut c)["messages"].is_null() {
    c.ok(line(3.0));
    assert!(start.elapsed() < Duration::from_secs(2), "a wheel holds it back");
    std::thread::sleep(Duration::from_millis(20));
  }
  gone(&mut c);
  // a press ends it too: its click is answered at once
  pad(&mut c, "scroll", "down", 0.0);
  let start = Instant::now();
  click_settings_button(&mut c);
  while state(&mut c)["settings_open"] == false {
    assert!(start.elapsed() < Duration::from_secs(1), "the click waited");
    std::thread::sleep(Duration::from_millis(20));
  }
  click_settings_button(&mut c);
  // the end is lost
  for name in ["scroll", "pinch", "host"] {
    pad(&mut c, name, "down", 0.0);
    notice(&mut c, Some("something happened"));
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(state(&mut c)["messages"], Value::Null, "resting fingers: {name}");
    until_messages(&mut c, true);
    pad(&mut c, name, "up", 0.0);
    gone(&mut c);
  }
  stop(app, c);
}

/// M6: the closed sync control tells that an edit was lost, also when nothing else is wrong with the folder.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_lost_edit_shows_in_the_closed_sync_button() {
  let dir = TempDir::new("lost-edit");
  let [ours, theirs] = ["ours.oxnote", "theirs.oxnote"].map(|n| dir.join(n));
  let mut nb = Notebook::new("N");
  let id = SectionId::new();
  nb.entries.push(SectionEntry::Section(Section {
    id,
    name: "S".into(),
    color: None,
    pages: vec![Page::new("p")],
  }));
  let [a, b] = [1, 2].map(|i| Uuid::from_u128(0x40008000000000000000 + i));
  let mut one = Store::create(FsStorage::new(&ours), nb.id, a).unwrap();
  one.apply(into_ops(nb), 0).unwrap();
  let copy = |from: &Path, to: &Path, log: Uuid| {
    let dir = format!("log/{log}");
    std::fs::create_dir_all(to.join(&dir)).unwrap();
    for f in std::fs::read_dir(from.join(&dir)).unwrap() {
      let f = f.unwrap();
      std::fs::copy(f.path(), to.join(&dir).join(f.file_name())).unwrap();
    }
  };
  copy(&ours, &theirs, a);
  std::fs::copy(ours.join("oxnote.json"), theirs.join("oxnote.json")).unwrap();
  let mut two = Store::open(FsStorage::new(&theirs), b).unwrap();
  let rename = |name: &str| Op::SetNotebook {
    name: Some(name.into()),
    color: None,
  };
  one.apply(vec![rename("ours")], 0).unwrap();
  two.apply(vec![rename("theirs")], 0).unwrap();
  copy(&theirs, &ours, b);
  drop((one, two));

  let (app, mut c) = start_fixture(&dir, &ours);
  let title = state(&mut c)["title_bar"].as_str().unwrap().to_string();
  assert!(title.contains("state: LostEdits"), "{title}");
  assert!(title.contains("tooltip: \"Sync: A change was replaced\""), "{title}");
  stop(app, c);
}

/// As on the web: the arrows go on from the page that was clicked, and the canvas keeps its keys.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_arrows_go_on_from_a_clicked_page() {
  let dir = TempDir::new("tree-arrows");
  let notebook = dir.join("n.oxnote");
  let mut nb = Notebook::new("N");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![ink_page(3), Page::new("b"), Page::new("c")],
  }));
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  drop(store);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let canvas = state(&mut c)["canvas"].clone();
  let top = side(&canvas, 1) + 49.0;
  let row = |c: &mut Client, i: usize| slow_click(c, (120.0, top + 32.0 * i as f32));
  let at = |x: f32, y: f32| (side(&canvas, 0) + x, side(&canvas, 1) + y);
  assert_eq!(state(&mut c)["focus"], "viewer");
  row(&mut c, 2);
  assert_eq!(state(&mut c)["page"], "b");
  shell_key(&mut c, "down");
  let s = state(&mut c);
  assert_eq!([&s["tree_cursor"], &s["page"]], ["c", "b"]);
  shell_key(&mut c, "space");
  assert_eq!(state(&mut c)["page"], "c", "Space opens another page");

  // Space and a drag pan the page that was opened by the click
  row(&mut c, 1);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let before = origin(&state(&mut c));
  shell_key(&mut c, "space");
  c.ok(mouse("down", at(300.0, 300.0)));
  c.ok(mouse("move", at(250.0, 200.0)));
  c.ok(mouse("up", at(250.0, 200.0)));
  c.ok(json!({"cmd": "key_up", "keys": "space"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_ne!(origin(&state(&mut c)), before, "Space no longer pans");

  // a text box typed into after a click on the page takes the arrows and letters
  row(&mut c, 2);
  c.ok(json!({"cmd": "tool", "name": "text"}));
  slow_click(&mut c, at(200.0, 200.0));
  for key in ["h", "i", "left", "space"] {
    shell_key(&mut c, key);
  }
  let s = state(&mut c);
  assert_eq!([&s["focus"], &s["tree_cursor"]], ["viewer", "b"]);
  assert_eq!(s["text_caret"]["caret"], json!([0, 2]), "{}", s["text_caret"]);
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_text_that_cannot_be_saved_keeps_the_keys_when_a_page_is_clicked() {
  let dir = TempDir::new("text-click");
  let notebook = fixture_notebook(&dir);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let device = std::fs::read_to_string(dir.join("config/oxnote/device-id")).unwrap();
  let blocker = notebook.join("log").join(device.trim());
  std::fs::write(&blocker, []).unwrap();
  c.ok(json!({"cmd": "type", "x": 40.0, "y": 600.0, "text": "draft"}));
  let top = side(&state(&mut c)["canvas"], 1) + 49.0;
  let at = (120.0, top + 32.0);
  c.ok(mouse("down", at));
  c.ok(mouse("up", at));
  std::thread::sleep(Duration::from_millis(200));
  let s = state(&mut c);
  assert_ne!(s["text_caret"], Value::Null, "the box was closed: {s}");
  assert_eq!(s["focus"], "viewer");
  let status = s["status"].as_str().unwrap();
  assert!(
    status.contains("log cannot be read") || s["failure"].as_str().is_some_and(|v| v.starts_with("Page not opened.")),
    "{s}"
  );
  std::fs::remove_file(blocker).unwrap();
  let until = Instant::now() + Duration::from_secs(30);
  while c.send(&json!({"cmd": "quit"})).unwrap()["ok"] != true {
    assert!(Instant::now() < until, "still not saved");
    std::thread::sleep(Duration::from_millis(100));
  }
  let mut app = app;
  assert!(app.wait_exit(Duration::from_secs(30)).success());
}

/// The middle of the button that dismisses the lowest message.
fn dismiss_button(c: &mut Client) -> (f32, f32) {
  let box_ = state(c)["messages"].clone();
  (
    side(&box_, 0) + side(&box_, 2) - 30.0,
    side(&box_, 1) + side(&box_, 3) / 2.0,
  )
}

/// The pen writes while the mouse dismisses: only what was on screen goes, the newer one still comes.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn dismissing_during_a_stroke_keeps_what_was_not_on_screen() {
  let dir = TempDir::new("dismiss-stroke");
  let notebook = fixture_notebook(&dir);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let window = (1000.0, 700.0);
  c.ok(json!({"cmd": "resize", "width": window.0, "height": window.1}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let full = state(&mut c)["canvas"].clone();
  for (list, first, second) in [
    (
      "failures",
      json!({"cmd": "refreshed", "error": "failure A"}),
      json!({"cmd": "refreshed", "error": "failure B"}),
    ),
    (
      "notices",
      json!({"cmd": "notice", "message": "notice A"}),
      json!({"cmd": "notice", "message": "notice B"}),
    ),
  ] {
    c.ok(first);
    until_messages(&mut c, true);
    let button = dismiss_button(&mut c);
    let shown = state(&mut c)["messages"].clone();
    c.ok(pen("down", &[(180.0, 200.0)]));
    c.ok(pen("move", &[(190.0, 220.0)]));
    c.ok(second);
    c.ok(json!({"cmd": "wait_idle"}));
    slow_click(&mut c, button);
    c.ok(pen("move", &[(200.0, 200.0)]));
    let s = state(&mut c);
    assert_eq!(s["messages"], shown, "it went away under the pen");
    assert_eq!(s["canvas"], full, "the canvas moved under the pen");
    let left: Vec<&str> = s[list]
      .as_array()
      .unwrap()
      .iter()
      .map(|m| m.as_str().unwrap())
      .collect();
    assert!(left.len() == 1 && left[0].ends_with('B'), "{list}: {left:?}");
    c.ok(pen("up", &[]));
    std::thread::sleep(Duration::from_millis(200));
    assert_ne!(state(&mut c)["messages"], Value::Null, "B is on screen");
    let button = dismiss_button(&mut c);
    slow_click(&mut c, button);
    until_messages(&mut c, false);
    assert_eq!(state(&mut c)[list], json!([]));
  }
  stop(app, c);
}

/// Each failure stays one entry, and what a message said does not stay behind as the state of the notebook.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn failures_follow_one_another_and_leave_the_status_alone() {
  let dir = TempDir::new("failure-list");
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
  let (app, mut c) = start_fixture(&dir, &source);
  let full = state(&mut c)["canvas"].clone();
  let status = state(&mut c)["status"].clone();
  assert!(status.as_str().unwrap().starts_with("1 page, 1 warning, "), "{status}");
  for error in ["disk full (code 28)", "disk full", "share gone", "disk full"] {
    c.ok(json!({"cmd": "refreshed", "error": error}));
    c.ok(json!({"cmd": "wait_idle"}));
  }
  let one = state(&mut c)["messages"].clone();
  for left in [
    vec!["disk full (code 28)", "share gone", "disk full"],
    vec!["disk full (code 28)", "share gone"],
    vec!["disk full (code 28)"],
  ] {
    let s = state(&mut c);
    assert_eq!(s["failures"], json!(left));
    assert_eq!(s["failure"], json!(left.last()));
    assert_eq!(s["status"], status);
    assert_eq!(s["canvas"], full);
    assert_eq!(
      side(&s["messages"], 3),
      side(&one, 3),
      "one line, however many there are"
    );
    // the button keeps the focus for the next one
    if left.len() == 3 {
      shell_key(&mut c, "shift-tab");
      shell_key(&mut c, "shift-tab");
    }
    press_button(&mut c, "enter");
    c.ok(json!({"cmd": "wait_idle"}));
  }
  assert_eq!(state(&mut c)["messages"], Value::Null);
  for i in 0..50 {
    c.ok(json!({"cmd": "refreshed", "error": format!("error {i}")}));
  }
  assert_eq!(state(&mut c)["failures"].as_array().unwrap().len(), 5);

  let missing = dir.join("missing.one");
  assert_eq!(c.send(&json!({"cmd": "open", "path": missing})).unwrap()["ok"], false);
  c.ok(json!({"cmd": "wait_idle"}));
  let s = state(&mut c);
  assert!(
    s["failure"].as_str().unwrap().contains("missing.one"),
    "{}",
    s["failure"]
  );
  assert_eq!(s["status"], status, "after a notebook that did not open");
  c.ok(json!({"cmd": "notice", "close": true, "message": "Text not saved."}));
  assert_eq!(state(&mut c)["status"], "Notebook kept open");
  c.ok(json!({"cmd": "notice", "close": true, "message": null}));
  assert_eq!(state(&mut c)["status"], status);
  let tree = state(&mut c)["tree_pane"].as_str().unwrap().to_string();
  assert!(tree.contains(&format!("status: {status}")), "{tree}");
  stop(app, c);
}

/// The sync panel asked for during a stroke is that of the notebook it was asked for.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_panel_that_waits_is_not_opened_for_another_notebook() {
  let (dir, _, _, app, mut c) = open_fixture("panel-notebook");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let before = state(&mut c);
  assert!(before["title_bar"].as_str().unwrap().contains("sync_open: false"));
  c.ok(pen("down", &[(180.0, 200.0)]));
  c.ok(pen("move", &[(190.0, 220.0)]));
  shell_click(&mut c, &before["sync_button"]);
  let other = fixture_notebook(&dir.join("other"));
  c.ok(json!({"cmd": "open", "path": other}));
  c.ok(pen("up", &[]));
  std::thread::sleep(Duration::from_millis(300));
  c.ok(json!({"cmd": "wait_idle"}));
  let after = state(&mut c);
  assert!(
    after["title_bar"].as_str().unwrap().contains("sync_open: false"),
    "{}",
    after["title_bar"]
  );
  assert_eq!(after["canvas"], before["canvas"]);
  stop(app, c);
}

/// The smallest window with all that can be around the canvas.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn messages_leave_a_canvas_in_the_smallest_window() {
  let dir = TempDir::new("smallest");
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
  let (app, mut c) = start_fixture(&dir, &source);
  let window = (440.0, 320.0);
  c.ok(json!({"cmd": "resize", "width": window.0, "height": window.1}));
  c.ok(json!({"cmd": "wait_idle"}));
  for _ in 0..3 {
    shell_key(&mut c, "tab");
  }
  press_button(&mut c, "enter");
  c.ok(json!({"cmd": "wait_idle"}));
  let bare = state(&mut c);
  assert_eq!(bare["more"], true);
  let long = "The folder of the notebook cannot be written. ".repeat(20);
  c.ok(json!({"cmd": "refreshed", "error": long}));
  c.ok(json!({"cmd": "notice", "message": long}));
  c.ok(json!({"cmd": "notice", "close": true, "message": long}));
  c.ok(json!({"cmd": "wait_idle"}));
  let full = state(&mut c);
  assert_eq!(full["canvas"], bare["canvas"]);
  let (page, messages) = (&full["canvas"], &full["messages"]);
  let height = side(messages, 3);
  assert!(height > 40.0 && height < side(page, 3) / 2.0, "{messages} {page}");
  // the ones below are reached by scrolling
  let top = side(messages, 1);
  let below = side(&full["banners"][1], 1) - top;
  assert!(below > height);
  c.ok(json!({"cmd": "scroll_window", "x": 60.0, "y": top + 20.0, "dy": -below}));
  std::thread::sleep(Duration::from_millis(100));
  slow_click(&mut c, (side(messages, 0) + side(messages, 2) - 30.0, top + 18.0));
  assert_eq!(state(&mut c)["notices"], json!([]));
  stop(app, c);
}

/// One region scrolls: the text of a message does not move on its own inside it.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_long_failure_scrolls_together_with_the_message_below_it() {
  let dir = TempDir::new("one-scroll");
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
  let (app, mut c) = start_fixture(&dir, &source);
  for (width, height) in [(440.0, 320.0), (1000.0, 700.0)] {
    c.ok(json!({"cmd": "resize", "width": width, "height": height}));
    let long = "The folder of the notebook cannot be read. ".repeat(60);
    c.ok(json!({"cmd": "refreshed", "error": null}));
    c.ok(json!({"cmd": "refreshed", "error": long}));
    c.ok(json!({"cmd": "notice", "message": "PDF replaced"}));
    c.ok(json!({"cmd": "wait_idle"}));
    let messages = state(&mut c)["messages"].clone();
    let top = side(&messages, 1);
    let bottom = top + side(&messages, 3);
    let x = side(&messages, 0) + 60.0;
    let tops = |c: &mut Client| {
      let b = state(c)["banners"].clone();
      [side(&b[0], 1), side(&b[1], 1)]
    };
    let scroll = |c: &mut Client, dy: f32| {
      c.ok(json!({"cmd": "scroll_window", "x": x, "y": top + 20.0, "dy": dy}));
      std::thread::sleep(Duration::from_millis(100));
      tops(c)
    };
    // to the start, wherever the last round left it
    let [failure, notice] = scroll(&mut c, 9000.0);
    assert!((failure - top).abs() < 1.0, "{failure} {top}");
    for step in 1..=3 {
      let by = 20.0 * step as f32;
      assert_eq!(scroll(&mut c, -20.0), [failure - by, notice - by]);
    }
    assert!(notice > bottom, "it began below what is in view");
    let end = scroll(&mut c, -9000.0)[1];
    assert!(end >= top && end < bottom - 20.0, "{end}");
    slow_click(&mut c, (side(&messages, 0) + side(&messages, 2) - 30.0, end + 18.0));
    let s = state(&mut c);
    assert_eq!([&s["notice"], &s["failure"]], [&Value::Null, &json!(long)]);
  }
  stop(app, c);
}

/// A stroke that could not be stored is told however many smaller errors follow it at once.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_failed_write_is_not_pushed_out_by_other_errors() {
  let dir = TempDir::new("lost-write");
  let notebook = fixture_notebook(&dir);
  let before = strokes(&notebook);
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let canvas = state(&mut c)["canvas"].clone();
  let closed = ClosedLog::new(&notebook);
  c.ok(pen("down", &[(180.0, 200.0)]));
  c.ok(pen("move", &[(220.0, 220.0)]));
  // resting fingers hold the messages back: none has been on screen
  let (x, y) = centre(&canvas);
  let fingers = |c: &mut Client, phase: &str| {
    c.ok(json!({"cmd": "trackpad", "pad": "scroll", "phase": phase, "x": x, "y": y}));
  };
  fingers(&mut c, "down");
  c.ok(pen("up", &[]));
  let lost = state(&mut c)["failure"]
    .as_str()
    .expect("the stroke failed")
    .to_string();
  c.ok(json!({"cmd": "refreshed", "error": "share gone"}));
  for i in 0..5 {
    let missing = dir.join(format!("missing{i}.pdf"));
    fingers(&mut c, "move");
    c.ok(json!({"cmd": "insert", "paths": [missing]}));
    let start = Instant::now();
    while !state(&mut c)["failure"]
      .as_str()
      .unwrap()
      .contains(&format!("missing{i}"))
    {
      assert!(start.elapsed() < QUICK, "no error for file {i}");
      std::thread::sleep(Duration::from_millis(10));
    }
  }
  let s = state(&mut c);
  assert_eq!(s["messages"], Value::Null, "nothing was shown yet");
  let failures = s["failures"].as_array().unwrap();
  assert_eq!(failures.len(), 6, "{failures:?}");
  assert_eq!(failures[0], *lost);
  // the look at the folder still fails: told again, as it was pushed out and not dismissed
  c.ok(json!({"cmd": "refreshed", "error": "share gone"}));
  assert_eq!(state(&mut c)["failure"], "share gone");
  c.ok(json!({"cmd": "refreshed", "error": "share gone"}));
  let mut told = state(&mut c)["failures"].as_array().unwrap().clone();
  drop(closed);
  told.retain(|t| *t != lost);
  assert_eq!(told.len(), 5);
  fingers(&mut c, "cancel");
  // the stroke is stored now, which takes its message away and no other
  until_state(&mut c, "failures", json!(told));
  assert_eq!(strokes(&notebook), before + 1);
  until_messages(&mut c, true);
  c.ok(json!({"cmd": "wait_idle"}));
  let s = state(&mut c);
  let (messages, at) = (&s["messages"], side(&s["banners"][0], 1));
  slow_click(&mut c, (side(messages, 0) + side(messages, 2) - 30.0, at + 18.0));
  told.pop();
  assert_eq!(state(&mut c)["failures"], json!(told), "dismissed");
  stop(app, c);
}

/// On Windows each query for the size of a notch is two calls of the system.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_wheel_event_asks_for_the_size_of_a_notch_at_most_once() {
  let (_dir, _, _, app, mut c) = open_fixture("notch-queries");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let (x, y) = centre(&state(&mut c)["canvas"]);
  let queries = |c: &mut Client| state(c)["notch_queries"].as_u64().unwrap();
  let wheel = |c: &mut Client, d: f32, lines: bool, ctrl: bool| {
    let before = queries(c);
    for _ in 0..3 {
      c.ok(json!({"cmd": "trackpad", "pad": "scroll", "phase": "move", "x": x, "y": y, "d": d, "lines": lines, "ctrl": ctrl}));
    }
    queries(c) - before
  };
  assert_eq!(wheel(&mut c, -3.0, true, false), 3, "a wheel");
  let zoomed = zoom(&state(&mut c));
  assert_eq!(wheel(&mut c, 3.0, true, true), 0, "Ctrl and a wheel");
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(zoom(&state(&mut c)) > zoomed);
  assert_eq!(wheel(&mut c, 5.0, false, false), 0, "pixels");
  c.ok(pen("down", &[(180.0, 200.0)]));
  assert_eq!(wheel(&mut c, 3.0, true, false), 0, "during a stroke");
  c.ok(pen("up", &[]));
  stop(app, c);
}

fn section_op(id: SectionId, name: &str) -> Op {
  Op::CreateSection {
    id,
    parent: None,
    pos: "a0".into(),
    name: name.into(),
    color: None,
  }
}

fn page_op(section: SectionId, title: &str, pos: &str) -> Op {
  Op::CreatePage {
    id: oxnote_core::PageId::new(),
    section,
    pos: pos.into(),
    title: title.into(),
    level: 0,
    created_ms: None,
    modified_ms: None,
    author: None,
    background: None,
  }
}

/// Until `field` of the state is `value`: the folder is looked at every 2 s.
fn until_state(c: &mut Client, field: &str, value: Value) -> Value {
  let start = Instant::now();
  loop {
    let s = state(c);
    if s[field] == value {
      return s;
    }
    assert!(start.elapsed() < 2 * QUICK, "{field} stays {}, not {value}", s[field]);
    std::thread::sleep(Duration::from_millis(30));
  }
}

/// A sync client takes the log of the device that made the open page out of the folder for a moment.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_page_whose_log_is_away_stays_open_with_what_is_typed_and_drawn() {
  let dir = TempDir::new("page-away");
  let notebook = dir.join("sync.oxnote");
  let [a, by, d] = [1, 2, 3].map(|i| Uuid::from_u128(0x40008000000000000000 + i));
  let section = SectionId::new();
  let mut store = Store::create(FsStorage::new(&notebook), Notebook::new("N").id, a).unwrap();
  store
    .apply(vec![section_op(section, "S"), page_op(section, "First", "a0")], 0)
    .unwrap();
  drop(store);
  // sorts before what comes below: with it all logs are read again
  let copy = dir.join("copy");
  std::fs::create_dir_all(copy.join("log").join(a.to_string())).unwrap();
  let segment = format!("log/{a}/00000000.jsonl");
  for file in ["oxnote.json", &segment] {
    std::fs::copy(notebook.join(file), copy.join(file)).unwrap();
  }
  let rename = |name: &str| Op::SetNotebook {
    name: Some(name.into()),
    color: None,
  };
  let mut other = Store::open(FsStorage::new(&copy), d).unwrap();
  other.apply(vec![rename("From d")], 0).unwrap();
  let mut other = Store::open(FsStorage::new(&notebook), by).unwrap();
  other.apply(vec![page_op(section, "Away", "a1")], 0).unwrap();
  drop(other);

  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "tool", "name": "text"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["marked_row"], "Away");
  c.ok(json!({"cmd": "type", "x": 100.0, "y": 100.0, "text": "kept"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let caret = state(&mut c)["text_caret"]["block"].clone();
  let log = |id: Uuid| notebook.join("log").join(id.to_string());
  let elsewhere = dir.join("elsewhere");
  std::fs::rename(log(by), &elsewhere).unwrap();
  std::fs::rename(copy.join("log").join(d.to_string()), log(d)).unwrap();
  let away = until_state(&mut c, "tree_rows", json!(2));
  assert_eq!([&away["marked_row"], &away["page"]], [&Value::Null, &json!("Away")]);
  assert_eq!([&away["blank"], &away["awaits_page"]], [&json!(false), &json!(false)]);
  assert_eq!(away["text_caret"]["block"], caret, "the text box");
  shell_key(&mut c, "s");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(pen("down", &[(100.0, 200.0)]));
  c.ok(pen("move", &[(200.0, 220.0)]));
  std::fs::rename(&elsewhere, log(by)).unwrap();
  std::thread::sleep(Duration::from_millis(2300));
  c.ok(pen("move", &[(240.0, 200.0)]));
  c.ok(pen("up", &[]));
  let back = until_state(&mut c, "tree_rows", json!(3));
  assert_eq!([&back["marked_row"], &back["page"]], ["Away", "Away"]);
  assert_eq!([&back["failures"], &back["notices"]], [&json!([]), &json!([])]);
  assert_eq!(quit(app, c, &notebook), 1);
  assert!(has_text(&notebook, "kepts"));
}

/// Another device deletes the open page, then all there is, then makes something new.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_page_deleted_elsewhere_makes_room_for_the_first_or_for_an_empty_canvas() {
  let dir = TempDir::new("deleted-elsewhere");
  let notebook = dir.join("sync.oxnote");
  let mut nb = Notebook::new("N");
  let section = SectionId::new();
  nb.entries.push(SectionEntry::Section(Section {
    id: section,
    name: "S".into(),
    color: None,
    pages: vec![Page::new("One"), ink_page(500)],
  }));
  let SectionEntry::Section(s) = &nb.entries[0] else {
    unreachable!()
  };
  let inked = s.pages[1].id;
  let device = Uuid::parse_str(DEVICE).unwrap();
  let mut other = Store::create(FsStorage::new(&notebook), nb.id, device).unwrap();
  other.apply(into_ops(nb), 0).unwrap();
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let ink = |c: &mut Client| {
    let png = canvas_png(c, &dir);
    let back = *png.get_pixel(3, 3);
    png
      .enumerate_pixels()
      .filter(|(_, y, p)| *y > 200 && **p != back)
      .count()
  };
  let blank = |c: &mut Client| {
    let s = state(c);
    assert_eq!([&s["marked_row"], &s["content"]], [&Value::Null; 2]);
    assert_eq!([&s["page"], &s["awaits_page"]], [&json!(""), &json!(false)]);
    assert!(s["title_bar"].as_str().unwrap().contains("name: \"N\""));
  };
  assert!(ink(&mut c) > 100);
  other.apply(vec![Op::DeletePage { id: inked }], 0).unwrap();
  let s = until_state(&mut c, "tree_rows", json!(2));
  assert_eq!([&s["marked_row"], &s["page"]], ["One", "One"]);
  other.apply(vec![Op::DeleteEntry { id: section.0 }], 0).unwrap();
  until_state(&mut c, "tree_rows", json!(0));
  c.ok(json!({"cmd": "wait_idle"}));
  blank(&mut c);
  let empty = canvas_png(&mut c, &dir);
  let first = *empty.get_pixel(3, 3);
  assert!(empty.pixels().all(|p| *p == first), "the page is still there");
  c.ok(pen("down", &[(100.0, 200.0)]));
  c.ok(pen("move", &[(200.0, 220.0)]));
  c.ok(pen("up", &[]));
  c.ok(json!({"cmd": "wait_idle"}));
  blank(&mut c);
  let section = SectionId::new();
  other
    .apply(vec![section_op(section, "T"), page_op(section, "New", "a0")], 0)
    .unwrap();
  let s = until_state(&mut c, "tree_rows", json!(2));
  assert_eq!([&s["marked_row"], &s["page"]], ["New", "New"]);
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(pen("down", &[(100.0, 200.0)]));
  c.ok(pen("move", &[(200.0, 220.0)]));
  c.ok(pen("up", &[]));
  assert_eq!(quit(app, c, &notebook), 1);
}

/// A missing, incomplete or incompatible header pauses edits and the sync panel says why.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_header_that_does_not_fit_pauses_edits_and_is_no_failure() {
  let dir = TempDir::new("header");
  let (app, mut c, notebook, _other) = synced_ink(&dir, &[]);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let status = state(&mut c)["status"].clone();
  let header = notebook.join("oxnote.json");
  let good = std::fs::read_to_string(&header).unwrap();
  let format = oxnote_store::FOLDER_FORMAT;
  let newer = good.replace(&format!("\"format\":{format}"), &format!("\"format\":{}", format + 1));
  assert_ne!(newer, good);
  let id = serde_json::from_str::<Value>(&good).unwrap()["notebook"]
    .as_str()
    .unwrap()
    .to_string();
  let another = good.replace(&id, &Uuid::new_v4().to_string());
  let mut drawn = strokes(&notebook);
  for (bad, why) in [
    (None, "oxnote.json is missing"),
    (Some(newer.as_str()), "has format"),
    (Some(another.as_str()), "another notebook"),
    (Some(&good[..good.len() / 2]), "oxnote.json"),
  ] {
    let (label, before) = (
      |s: &Value| s["title_bar"].as_str().unwrap().contains("state: Paused"),
      state(&mut c),
    );
    assert!(!label(&before));
    match bad {
      Some(bytes) => std::fs::write(&header, bytes).unwrap(),
      None => std::fs::remove_file(&header).unwrap(),
    }
    let start = Instant::now();
    while !label(&state(&mut c)) {
      assert!(start.elapsed() < 2 * QUICK, "never noticed: {why}");
      std::thread::sleep(Duration::from_millis(30));
    }
    // more than one look
    std::thread::sleep(Duration::from_millis(2500));
    let s = state(&mut c);
    assert_eq!([&s["failures"], &s["notices"]], [&json!([]), &json!([])], "{why}");
    assert_eq!(s["canvas"], before["canvas"]);
    pen_stroke(&mut c, json!({}));
    let s = state(&mut c);
    assert!(s["status"].as_str().unwrap().contains(why), "{why}: {}", s["status"]);
    assert!(s["title_bar"].as_str().unwrap().contains("sync_open: true"));
    assert_eq!([&s["failures"], &s["notices"]], [&json!([]), &json!([])], "{why}");
    std::fs::write(&header, &good).unwrap();
    until_state(&mut c, "status", status.clone());
    shell_key(&mut c, "escape");
    c.ok(json!({"cmd": "wait_idle"}));
    pen_stroke(&mut c, json!({}));
    drawn += 1;
  }
  assert_eq!(quit(app, c, &notebook), drawn);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_stroke_paused_on_lift_blocks_switch_and_quit_until_saved() {
  let dir = TempDir::new("paused-lift");
  let (app, mut c, notebook, _other) = synced_ink(&dir, &[]);
  let other = TempDir::new("other");
  let target = fixture_notebook(&other);
  let header = notebook.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  let drawn = strokes(&notebook);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let status = state(&mut c)["status"].clone();
  c.ok(pen("down", &[(180.0, 200.0)]));
  c.ok(pen("move", &[(220.0, 220.0)]));
  std::fs::remove_file(&header).unwrap();
  c.ok(pen("up", &[]));
  let s = state(&mut c);
  assert!(s["status"].as_str().unwrap().contains("oxnote.json"), "{s}");
  assert_eq!(s["failures"], json!([]));
  for request in [json!({"cmd":"open", "path":target}), json!({"cmd":"quit"})] {
    let response = c.send(&request).unwrap();
    assert_eq!(response["ok"], false, "{response}");
    let message = response["error"].as_str().unwrap();
    assert!(
      message.contains("Notebook kept open") && message.contains("oxnote.json"),
      "{message}"
    );
    assert!(!message.contains("Text not saved"));
    c.ok(json!({"cmd":"tool", "name":"pen"}));
    assert_eq!(state(&mut c)["close_error"], message);
  }
  std::fs::write(&header, &good).unwrap();
  until_state(&mut c, "status", status);
  assert_eq!(state(&mut c)["close_error"], Value::Null);
  assert_eq!(quit(app, c, &notebook), drawn + 1);
}

/// What was made as edits paused stays in sight on its page, also when another page is asked for, and is stored and
/// shown by the first look after the pause, without anything new from others.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn what_a_pause_keeps_stays_on_its_page_until_it_is_stored() {
  let dir = TempDir::new("pause-keeps");
  let notebook = dir.join("sync.oxnote");
  let mut nb = Notebook::new("N");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![Page::new("One"), Page::new("Two")],
  }));
  let device = Uuid::parse_str(DEVICE).unwrap();
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, device).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  drop(store);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let header = notebook.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  let status = state(&mut c)["status"].clone();
  // below the page header
  let ink = |c: &mut Client| {
    let png = canvas_png(c, &dir);
    let back = *png.get_pixel(3, 3);
    let of = |(x, y, p): (u32, u32, &image::Rgba<u8>)| (y > 200 && *p != back).then_some((x, y));
    png.enumerate_pixels().filter_map(of).collect::<Vec<_>>()
  };
  let gesture = |c: &mut Client, tool: &str, pause: bool, at: [(f32, f32); 3]| {
    c.ok(json!({"cmd": "tool", "name": tool}));
    c.ok(json!({"cmd": "wait_idle"}));
    c.ok(pen("down", &at[..1]));
    if pause {
      std::fs::remove_file(&header).unwrap();
    }
    c.ok(pen("move", &at[1..]));
    c.ok(pen("up", &[]));
  };
  let resume = |c: &mut Client| {
    std::fs::write(&header, &good).unwrap();
    until_state(c, "status", status.clone());
  };

  gesture(&mut c, "pen", true, [(180.0, 300.0), (260.0, 300.0), (340.0, 300.0)]);
  // the sync panel, which takes room from the canvas
  shell_key(&mut c, "escape");
  let drawn = ink(&mut c);
  assert!(drawn.len() > 100, "the stroke is gone: {}", drawn.len());
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  let s = state(&mut c);
  assert_eq!([&s["marked_row"], &s["page"]], ["One", "One"]);
  assert!(s["title_bar"].as_str().unwrap().contains("One"), "{}", s["title_bar"]);
  shell_key(&mut c, "escape");
  assert_eq!(ink(&mut c), drawn, "after another page was asked for");
  resume(&mut c);
  assert_eq!(strokes(&notebook), 1);
  let stored = ink(&mut c);
  assert!(
    stored.len().abs_diff(drawn.len()) * 10 < drawn.len(),
    "{} {}",
    stored.len(),
    drawn.len()
  );

  gesture(&mut c, "eraser", true, [(260.0, 230.0), (260.0, 300.0), (260.0, 340.0)]);
  resume(&mut c);
  assert_eq!(strokes(&notebook), 0);
  // no input since the lift: the look itself has to show it
  assert_eq!(ink(&mut c), [], "what was erased is still shown");

  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["marked_row"], "Two");
  stop(app, c);
}

/// Text that waits is tried again four times a second; the panel that says why it cannot be saved opens once.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_sync_panel_stays_closed_while_text_waits_for_a_pause_to_end() {
  let dir = TempDir::new("pause-panel");
  let (app, mut c, notebook, _other) = synced_ink(&dir, &[]);
  let header = notebook.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  let status = state(&mut c)["status"].clone();
  let open = |c: &mut Client| {
    let s = state(c);
    s["title_bar"].as_str().unwrap().contains("sync_open: true")
  };
  c.ok(json!({"cmd": "type", "x": 100.0, "y": 300.0, "text": "kept"}));
  std::fs::remove_file(&header).unwrap();
  let start = Instant::now();
  while !open(&mut c) {
    assert!(start.elapsed() < 2 * QUICK, "never said why");
    std::thread::sleep(Duration::from_millis(30));
  }
  let button = centre(&state(&mut c)["sync_button"]);
  // not idle while the text waits
  c.ok(mouse("down", button));
  std::thread::sleep(Duration::from_millis(200));
  c.ok(mouse("up", button));
  std::thread::sleep(Duration::from_millis(1500));
  assert!(!open(&mut c), "opened again");
  let s = state(&mut c);
  assert!(s["status"].as_str().unwrap().contains("oxnote.json is missing"), "{s}");
  std::fs::write(&header, &good).unwrap();
  until_state(&mut c, "status", status);
  stop(app, c);
  assert!(has_text(&notebook, "kept"));
}

const WAITING: &str = "Changes are waiting to be saved. oxnote keeps trying.";

fn no_longer_waiting(c: &mut Client) {
  let start = Instant::now();
  while state(c)["failures"].to_string().contains(WAITING) {
    assert!(start.elapsed() < 2 * QUICK, "still told");
    std::thread::sleep(Duration::from_millis(30));
  }
}

/// Refuse appends to the first segment. A read-only directory still accepts new files on Windows.
struct ClosedLog(PathBuf, std::fs::Permissions);

impl ClosedLog {
  fn new(notebook: &Path) -> Self {
    let own = std::fs::read_to_string(notebook.parent().unwrap().join("config/oxnote/device-id")).unwrap();
    let log = notebook.join("log").join(own.trim());
    std::fs::create_dir_all(&log).unwrap();
    let segment = log.join("00000000.jsonl");
    std::fs::File::options()
      .create(true)
      .append(true)
      .open(&segment)
      .unwrap();
    Self::of(segment)
  }

  /// A file or folder of a log.
  fn of(log: PathBuf) -> Self {
    let was = std::fs::metadata(&log).unwrap().permissions();
    let mut closed = was.clone();
    closed.set_readonly(true);
    std::fs::set_permissions(&log, closed).unwrap();
    Self(log, was)
  }
}

impl Drop for ClosedLog {
  fn drop(&mut self) {
    let _ = std::fs::set_permissions(&self.0, self.1.clone());
  }
}

/// The write that a pause put off fails with the look that ends the pause: told as long as others push each other out,
/// until the stroke is stored.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_stroke_that_cannot_be_stored_after_a_pause_is_told_to_the_end() {
  let dir = TempDir::new("lost-resume");
  let notebook = fixture_notebook(&dir);
  let before = strokes(&notebook);
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let (x, y) = centre(&state(&mut c)["canvas"]);
  let header = notebook.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  c.ok(pen("down", &[(180.0, 200.0)]));
  c.ok(pen("move", &[(220.0, 220.0)]));
  std::fs::remove_file(&header).unwrap();
  c.ok(pen("up", &[]));
  let closed = ClosedLog::new(&notebook);
  // resting fingers hold the messages back: none has been on screen
  let fingers = |c: &mut Client, phase: &str| {
    c.ok(json!({"cmd": "trackpad", "pad": "scroll", "phase": phase, "x": x, "y": y}));
  };
  fingers(&mut c, "down");
  std::fs::write(&header, &good).unwrap();
  let start = Instant::now();
  while state(&mut c)["failures"] == json!([]) {
    assert!(start.elapsed() < 2 * QUICK, "never told");
    fingers(&mut c, "move");
    std::thread::sleep(Duration::from_millis(50));
  }
  let lost = state(&mut c)["failures"][0].as_str().unwrap().to_string();
  assert!(lost.contains(WAITING), "{lost}");
  for i in 0..6 {
    fingers(&mut c, "move");
    c.ok(json!({"cmd": "insert", "paths": [dir.join(format!("missing{i}.pdf"))]}));
    std::thread::sleep(Duration::from_millis(100));
  }
  let failures = state(&mut c)["failures"].clone();
  let failures: Vec<&str> = failures.as_array().unwrap().iter().filter_map(Value::as_str).collect();
  assert!(failures.contains(&lost.as_str()), "{failures:?}");
  assert_eq!(failures.len(), 6, "{failures:?}");
  drop(closed);
  fingers(&mut c, "cancel");
  no_longer_waiting(&mut c);
  assert_eq!(quit(app, c, &notebook), before + 1);
}

/// Leaving the text tool writes the text first. Where that is refused the editor takes the new tool over afterwards.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_tool_chosen_while_text_cannot_be_written_draws_once_it_can() {
  let dir = TempDir::new("tool-in-pause");
  let (app, mut c, notebook, _other) = synced_ink(&dir, &[]);
  let header = notebook.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  let status = state(&mut c)["status"].clone();
  let mut drawn = strokes(&notebook);
  // with the hand the pen writes too
  for (tool, y) in [("pen", 420.0), ("hand", 520.0)] {
    c.ok(json!({"cmd": "tool", "name": "text"}));
    c.ok(json!({"cmd": "wait_idle"}));
    c.ok(json!({"cmd": "type", "x": 100.0, "y": y, "text": tool}));
    std::fs::remove_file(&header).unwrap();
    let start = Instant::now();
    while state(&mut c)["status"] == status {
      assert!(start.elapsed() < 2 * QUICK, "never paused");
      std::thread::sleep(Duration::from_millis(30));
    }
    c.ok(json!({"cmd": "tool", "name": tool}));
    let s = state(&mut c);
    assert_eq!(s["tool"], tool);
    assert_eq!(s["text_caret"], Value::Null, "it still takes typing");
    std::fs::write(&header, &good).unwrap();
    until_state(&mut c, "status", status.clone());
    c.ok(json!({"cmd": "wait_idle"}));
    assert_eq!(
      state(&mut c)["text_caret"],
      Value::Null,
      "{tool}: the box is still open"
    );
    pen_stroke(&mut c, json!({}));
    drawn += 1;
    assert_eq!(strokes(&notebook), drawn, "{tool}");
    assert!(has_text(&notebook, tool));
  }
  stop(app, c);
}

/// What was typed before cannot be written: the next letter still goes into the box.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_letter_typed_while_the_text_cannot_be_written_is_kept() {
  let dir = TempDir::new("letter");
  let notebook = fixture_notebook(&dir);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let closed = ClosedLog::new(&notebook);
  c.ok(json!({"cmd": "type", "x": 40.0, "y": 600.0, "text": "dra"}));
  let start = Instant::now();
  while state(&mut c)["failure"] == Value::Null {
    assert!(start.elapsed() < 2 * QUICK, "the write did not fail");
    std::thread::sleep(Duration::from_millis(30));
  }
  // longer than the text waits after a letter
  for key in ["f", "t"] {
    std::thread::sleep(Duration::from_millis(1500));
    c.ok(json!({"cmd": "key", "keys": key}));
  }
  drop(closed);
  stop(app, c);
  assert!(has_text(&notebook, "draft"));
}

/// A stroke ends with the window and cannot be stored: the notebook stays open until it is, or the user gives it up.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn closing_with_a_stroke_that_cannot_be_stored_is_the_users_choice() {
  for (give_up, then) in [(false, None), (true, None), (true, Some("other"))] {
    let dir = TempDir::new("close-waits");
    let notebook = fixture_notebook(&dir);
    let drawn = strokes(&notebook);
    let other = dir.join("elsewhere");
    std::fs::create_dir(&other).unwrap();
    let other = fixture_notebook(&other);
    let (mut app, mut c) = start_fixture(&dir, &notebook);
    c.ok(json!({"cmd": "tool", "name": "pen"}));
    c.ok(json!({"cmd": "wait_idle"}));
    c.ok(pen("down", &[(180.0, 200.0)]));
    c.ok(pen("move", &[(220.0, 220.0)]));
    let closed = ClosedLog::new(&notebook);
    let close = match then {
      None => json!({"cmd": "quit"}),
      Some(_) => json!({"cmd": "open", "path": other}),
    };
    for _ in 0..3 {
      let answer = c.send(&close).unwrap();
      assert_eq!(answer["ok"], false, "{answer}");
      let why = answer["error"].as_str().unwrap();
      assert!(
        why.contains("Changes not saved") && why.contains("Notebook kept open"),
        "{why}"
      );
    }
    c.ok(pen("up", &[]));
    c.ok(json!({"cmd": "wait_idle"}));
    let s = state(&mut c);
    assert_ne!(s["give_up"], Value::Null, "{s}");
    if !give_up {
      drop(closed);
      // at once, not with the next look at the folder
      assert_eq!(quit(app, c, &notebook), drawn + 1);
      continue;
    }
    let (x, y) = centre(&s["give_up"]);
    c.ok(mouse("down", (x, y)));
    if then.is_none() {
      let _ = c.send(&mouse("up", (x, y)));
      assert!(app.wait_exit(Duration::from_secs(30)).success());
    } else {
      c.ok(mouse("up", (x, y)));
      c.ok(json!({"cmd": "wait_idle"}));
      let s = state(&mut c);
      assert_eq!([&s["close_error"], &s["failures"]], [&Value::Null, &json!([])]);
      assert_eq!(s["blank"], false);
      c.ok(pen("down", &[(180.0, 200.0)]));
      c.ok(pen("move", &[(220.0, 220.0)]));
      c.ok(pen("up", &[]));
      assert_eq!(quit(app, c, &other), drawn + 1);
    }
    drop(closed);
    assert_eq!(strokes(&notebook), drawn);
  }
}

/// The button that gives up what is not saved, once nothing touches the canvas.
fn give_up_button(c: &mut Client) -> (f32, f32) {
  // not idle while text waits
  let start = Instant::now();
  loop {
    let s = state(c);
    if s["give_up"] != Value::Null {
      return centre(&s["give_up"]);
    }
    assert!(start.elapsed() < QUICK, "{s}");
    std::thread::sleep(Duration::from_millis(20));
  }
}

/// The user agreed to lose what waited when they were asked: not a stroke, a text or a file that came after it, and
/// nothing once all of that is saved.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn giving_up_loses_only_what_was_asked_about() {
  for newer in ["stroke", "text", "text that was left", "delete", "file"] {
    let dir = TempDir::new("stale-give-up");
    let notebook = fixture_notebook(&dir);
    let drawn = strokes(&notebook);
    let (app, mut c) = start_fixture(&dir, &notebook);
    if newer == "delete" {
      c.ok(json!({"cmd": "tool", "name": "lasso"}));
      c.ok(pointer("mouse", "down", &[(10.0, 10.0)], json!({})));
      for p in [(700.0, 10.0), (700.0, 700.0), (10.0, 700.0)] {
        c.ok(pointer("mouse", "move", &[p], json!({})));
      }
      c.ok(pointer("mouse", "up", &[(10.0, 10.0)], json!({})));
      c.ok(json!({"cmd": "wait_idle"}));
      assert!(state(&mut c)["selection_count"].as_u64().unwrap() > 0);
    }
    let closed = ClosedLog::new(&notebook);
    c.ok(json!({"cmd": "type", "x": 40.0, "y": 600.0, "text": "draft"}));
    if newer != "text" {
      c.ok(json!({"cmd": "tool", "name": "pen"}));
    }
    assert_eq!(c.send(&json!({"cmd": "quit"})).unwrap()["ok"], false);
    give_up_button(&mut c);
    let first = state(&mut c)["at_stake"].clone();
    assert!(!first.is_null());
    let mut more = "";
    let file = (newer == "file").then(|| {
      let file = SlowFile::new(dir.join("late.png"));
      c.ok(json!({"cmd": "insert", "paths": [file.0]}));
      file
    });
    match newer {
      "stroke" => pen_stroke(&mut c, json!({})),
      "delete" => {
        c.ok(json!({"cmd": "key", "keys": "delete"}));
      }
      "text" => {
        more = "more";
        c.ok(json!({"cmd": "type", "x": 40.0, "y": 600.0, "text": more}));
      }
      // no caret is left when the button is pressed, as when the question came
      "text that was left" => {
        more = "added";
        c.ok(json!({"cmd": "tool", "name": "text"}));
        c.ok(json!({"cmd": "type", "x": 40.0, "y": 600.0, "text": more}));
        c.ok(json!({"cmd": "tool", "name": "pen"}));
        assert_eq!(state(&mut c)["text_caret"], Value::Null);
      }
      _ => {}
    }
    // Delete can move the button when the failure message changes. Pending text prevents wait_idle.
    c.ok(json!({"cmd": "layout_again"}));
    let start = Instant::now();
    while c.ok(json!({"cmd": "read_layout"}))["size"].is_null() {
      assert!(start.elapsed() < QUICK, "{newer}: no layout");
    }
    let at = give_up_button(&mut c);
    c.ok(mouse("down", at));
    c.ok(mouse("up", at));
    let s = state(&mut c);
    assert_ne!(s["at_stake"], first, "{newer}: still the first question");
    assert!(!s["at_stake"].is_null());
    assert!(
      s["close_error"]
        .as_str()
        .is_some_and(|e| e.contains("Notebook kept open")),
      "{newer}: not asked again: {s}"
    );
    if let Some(file) = file {
      assert!(s["close_error"].as_str().unwrap().contains("late.png"), "{s}");
      file.arrive(b"no image");
    }
    drop(closed);
    no_longer_waiting(&mut c);
    let before = strokes(&notebook);
    assert_eq!(before, drawn + usize::from(newer == "stroke"), "{newer}");
    assert_eq!(quit(app, c, &notebook), before);
    assert!(has_text(&notebook, "draft") && has_text(&notebook, more), "{newer}");
  }
}

/// The question is still on screen, held there by the pen, when its reason is gone: the button closes like any other
/// close, with the stroke that is being drawn.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_question_without_its_reason_loses_nothing() {
  let dir = TempDir::new("no-reason");
  let notebook = fixture_notebook(&dir);
  let drawn = strokes(&notebook);
  let (mut app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let closed = ClosedLog::new(&notebook);
  c.ok(pen("down", &[(180.0, 200.0)]));
  c.ok(pen("move", &[(220.0, 220.0)]));
  assert_eq!(c.send(&json!({"cmd": "quit"})).unwrap()["ok"], false);
  c.ok(pen("up", &[]));
  let at = give_up_button(&mut c);
  drop(closed);
  c.ok(pen("down", &[(340.0, 200.0)]));
  c.ok(pen("move", &[(420.0, 220.0)]));
  assert_ne!(state(&mut c)["give_up"], Value::Null, "gone before it can be pressed");
  c.ok(mouse("down", at));
  let _ = c.send(&mouse("up", at));
  assert!(app.wait_exit(Duration::from_secs(30)).success());
  assert_eq!(strokes(&notebook), drawn + 2);
}

/// A file accepted for the notebook is work of the user until it is read, however long that takes.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_file_still_being_read_keeps_the_notebook_open() {
  let mut png = std::io::Cursor::new(Vec::new());
  image::RgbaImage::new(8, 8)
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
  let png = png.into_inner();
  for arrives in [true, false] {
    let dir = TempDir::new("slow-close");
    let notebook = fixture_notebook(&dir);
    let (mut app, mut c) = start_fixture(&dir, &notebook);
    let assets = || {
      let store = Store::open(FsStorage::new(&notebook), Uuid::new_v4()).unwrap();
      store.meta().assets.len()
    };
    let before = assets();
    let file = SlowFile::new(dir.join("slow.png"));
    c.ok(json!({"cmd": "insert", "paths": [file.0]}));
    let answer = c.send(&json!({"cmd": "quit"})).unwrap();
    assert_eq!(answer["ok"], false, "{answer}");
    assert!(answer["error"].as_str().unwrap().contains("slow.png"), "{answer}");
    let at = give_up_button(&mut c);
    if arrives {
      file.arrive(&png);
      let start = Instant::now();
      while state(&mut c)["close_error"] != Value::Null {
        assert!(start.elapsed() < QUICK, "still told");
        std::thread::sleep(Duration::from_millis(20));
      }
      stop(app, c);
      assert_eq!(assets(), before + 1);
    } else {
      c.ok(mouse("down", at));
      let _ = c.send(&mouse("up", at));
      assert!(
        app.wait_exit(Duration::from_secs(30)).success(),
        "held by a read without an end"
      );
      assert_eq!(assets(), before);
    }
  }
}

/// The page of the last stroke is gone when the window closes: said before it does, once.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_stroke_lost_with_its_page_is_told_before_the_window_closes() {
  let dir = TempDir::new("gone-close");
  let (mut app, mut c, notebook, mut other) = synced_ink(&dir, &[]);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let header = notebook.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  let page = other.store.notebook().pages().next().unwrap().id;
  c.ok(pen("down", &[(180.0, 200.0)]));
  c.ok(pen("move", &[(220.0, 220.0)]));
  std::fs::remove_file(&header).unwrap();
  c.ok(pen("up", &[]));
  // before the next look at the folder
  std::fs::write(&header, &good).unwrap();
  other.store.apply(vec![Op::DeletePage { id: page }], 0).unwrap();
  let answer = c.send(&json!({"cmd": "quit"})).unwrap();
  assert_eq!(answer["ok"], false, "{answer}");
  let s = state(&mut c);
  assert!(s["failures"].to_string().contains("deleted on another device"), "{s}");
  c.ok(json!({"cmd": "quit"}));
  assert!(app.wait_exit(Duration::from_secs(30)).success());
}

/// Pen is chosen while a plain error keeps the text from being written: from then on a letter belongs to no text, and
/// the pen draws. The text is saved with the stroke once that is possible.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn after_the_pen_is_chosen_nothing_goes_into_text_that_waits() {
  let dir = TempDir::new("pen-after-text");
  let notebook = fixture_notebook(&dir);
  let drawn = strokes(&notebook);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let closed = ClosedLog::new(&notebook);
  c.ok(json!({"cmd": "tool", "name": "text"}));
  c.ok(json!({"cmd": "type", "x": 40.0, "y": 600.0, "text": "draft"}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let nothing_typed = |c: &mut Client, when: &str| {
    let s = state(c);
    assert_eq!([&s["text_caret"], &s["notices"]], [&Value::Null, &json!([])], "{when}");
    assert_eq!(s["tool"], "pen");
  };
  nothing_typed(&mut c, "chosen");
  c.ok(json!({"cmd": "key", "keys": "a"}));
  nothing_typed(&mut c, "a letter");
  let stroke = |c: &mut Client, x: f32| {
    c.ok(pen("down", &[(x, 300.0)]));
    c.ok(pen("move", &[(x + 40.0, 320.0)]));
    c.ok(pen("up", &[]));
  };
  stroke(&mut c, 100.0);
  nothing_typed(&mut c, "a stroke");
  let failures = state(&mut c)["failures"].clone();
  assert_eq!(failures.as_array().unwrap().len(), 1, "{failures}");
  assert!(failures[0].as_str().unwrap().contains(WAITING), "{failures}");
  drop(closed);
  stroke(&mut c, 300.0);
  c.ok(json!({"cmd": "key", "keys": "b"}));
  nothing_typed(&mut c, "a letter afterwards");
  no_longer_waiting(&mut c);
  assert_eq!(quit(app, c, &notebook), drawn + 2);
  assert!(has_text(&notebook, "draft"));
}

/// Typing and drawing go on while nothing can be written: one message, which stays away once it is dismissed.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn one_message_tells_that_changes_wait() {
  let dir = TempDir::new("one-message");
  let notebook = fixture_notebook(&dir);
  let drawn = strokes(&notebook);
  let (app, mut c) = start_with_pen_input(&dir);
  c.ok(json!({"cmd": "open", "path": notebook}));
  c.ok(json!({"cmd": "wait_idle"}));
  let closed = ClosedLog::new(&notebook);
  c.ok(json!({"cmd": "type", "x": 40.0, "y": 600.0, "text": "d"}));
  let failures = |c: &mut Client| state(c)["failures"].as_array().unwrap().clone();
  for key in ["r", "a", "f", "t"] {
    c.ok(json!({"cmd": "key", "keys": key}));
    std::thread::sleep(Duration::from_millis(1300));
  }
  assert_eq!(failures(&mut c).len(), 1);
  let at = dismiss_button(&mut c);
  c.ok(mouse("down", at));
  std::thread::sleep(Duration::from_millis(200));
  c.ok(mouse("up", at));
  std::thread::sleep(Duration::from_millis(2500));
  assert_eq!(failures(&mut c), Vec::<Value>::new(), "told again");
  // the first stroke waits as well, the second one cannot begin: that says why
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  pen_stroke(&mut c, json!({}));
  assert_eq!(failures(&mut c), Vec::<Value>::new(), "told again");
  c.ok(pointer("pen", "down", &[(300.0, 500.0)], json!({})));
  c.ok(pointer("pen", "move", &[(340.0, 520.0)], json!({})));
  assert_eq!(state(&mut c)["pen_wet"], Value::Null, "ink of a stroke that is none");
  c.ok(pointer("pen", "up", &[(340.0, 520.0)], json!({})));
  // however often it is tried
  for _ in 0..3 {
    pen_stroke(&mut c, json!({}));
  }
  let told = failures(&mut c);
  assert_eq!(told.len(), 1, "{told:?}");
  assert!(
    told[0].as_str().unwrap().contains("The last stroke was not drawn"),
    "{told:?}"
  );
  drop(closed);
  no_longer_waiting(&mut c);
  assert_eq!(quit(app, c, &notebook), drawn + 1);
  assert!(has_text(&notebook, "draft"));
}

/// Undo and Delete are not kept: said, and nothing is changed later.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn an_undo_that_cannot_be_written_is_refused() {
  let dir = TempDir::new("undo-refused");
  let notebook = fixture_notebook(&dir);
  let drawn = strokes(&notebook);
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  pen_stroke(&mut c, json!({}));
  let own = std::fs::read_to_string(dir.join("config/oxnote/device-id")).unwrap();
  let segment = notebook.join("log").join(own.trim()).join("00000000.jsonl");
  let closed = ClosedLog::of(segment);
  c.ok(json!({"cmd": "key", "keys": "ctrl-z"}));
  let s = until_failure(&mut c, "Could not undo the change");
  assert!(!s["failures"].to_string().contains(WAITING), "{s}");
  drop(closed);
  std::thread::sleep(Duration::from_millis(2300));
  assert_eq!(quit(app, c, &notebook), drawn + 1);
}

fn until_failure(c: &mut Client, text: &str) -> Value {
  let start = Instant::now();
  loop {
    let s = state(c);
    if s["failures"].to_string().contains(text) {
      return s;
    }
    assert!(start.elapsed() < QUICK, "{text}: {}", s["failures"]);
    std::thread::sleep(Duration::from_millis(20));
  }
}

/// A file that is read slowly: its bytes come with [`SlowFile::arrive`].
struct SlowFile(PathBuf);

impl SlowFile {
  fn new(path: PathBuf) -> Self {
    std::fs::write(path.with_extension("waiting"), []).unwrap();
    Self(path)
  }

  fn arrive(&self, bytes: &[u8]) {
    std::fs::write(&self.0, bytes).unwrap();
    std::fs::remove_file(self.0.with_extension("waiting")).unwrap();
  }
}

/// Opens `notebook` although `file` is still being read for the one before.
fn open_and_give_up(c: &mut Client, notebook: &Path, file: &str) {
  let answer = c.send(&json!({"cmd": "open", "path": notebook})).unwrap();
  assert!(answer["error"].as_str().is_some_and(|e| e.contains(file)), "{answer}");
  let at = give_up_button(c);
  c.ok(mouse("down", at));
  c.ok(mouse("up", at));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(c)["close_error"], Value::Null);
}

/// An insert belongs to the page it was made on. Its file comes when another page is open, or another notebook, here
/// one with the same pages.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_file_read_slowly_lands_on_its_page_or_nowhere() {
  let dir = TempDir::new("slow-insert");
  let mut nb = Notebook::new("N");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![Page::new("One"), Page::new("Two")],
  }));
  let device = Uuid::parse_str(DEVICE).unwrap();
  let [first, copy] = ["first.oxnote", "copy.oxnote"].map(|name| {
    let path = dir.join(name);
    let mut store = Store::create(FsStorage::new(&path), Notebook::new("N").id, device).unwrap();
    store.apply(into_ops(nb.clone()), 0).unwrap();
    path
  });
  let blocks = |notebook: &Path| {
    let store = Store::open(FsStorage::new(notebook), Uuid::new_v4()).unwrap();
    store.notebook().pages().map(|p| p.blocks.len()).collect::<Vec<_>>()
  };
  let mut png = std::io::Cursor::new(Vec::new());
  image::RgbaImage::new(8, 8)
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
  let png = png.into_inner();
  let (app, mut c) = start_fixture(&dir, &first);
  let insert = |c: &mut Client, name: &str| {
    let file = SlowFile::new(dir.join(name));
    c.ok(json!({"cmd": "insert", "paths": [file.0]}));
    file
  };
  let told = |c: &mut Client, name: &str| {
    let start = Instant::now();
    loop {
      let s = state(c);
      if s["failure"]
        .as_str()
        .is_some_and(|f| f.contains(name) && f.contains("not inserted"))
      {
        return;
      }
      assert!(start.elapsed() < QUICK, "{name}: {}", s["failures"]);
      std::thread::sleep(Duration::from_millis(20));
    }
  };

  let page = insert(&mut c, "page.png");
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  page.arrive(&png);
  told(&mut c, "page.png");
  assert_eq!(blocks(&first), [0, 0]);

  // back in time
  let back = insert(&mut c, "back.png");
  c.ok(json!({"cmd": "page", "index": 0}));
  c.ok(json!({"cmd": "page", "index": 1}));
  back.arrive(&png);
  let start = Instant::now();
  while blocks(&first) != [0, 1] {
    assert!(start.elapsed() < QUICK, "{:?}", blocks(&first));
    std::thread::sleep(Duration::from_millis(20));
  }

  // the pause begins while the file is read
  let paused = insert(&mut c, "paused.png");
  let header = first.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  std::fs::remove_file(&header).unwrap();
  paused.arrive(&png);
  told(&mut c, "paused.png");
  std::fs::write(&header, &good).unwrap();
  std::thread::sleep(Duration::from_millis(2500));
  assert_eq!(blocks(&first), [0, 1]);

  c.ok(json!({"cmd": "page", "index": 0}));
  let notebook = insert(&mut c, "notebook.png");
  open_and_give_up(&mut c, &copy, "notebook.png");
  notebook.arrive(&png);
  told(&mut c, "notebook.png");
  let failures = state(&mut c)["failures"].to_string();
  assert!(failures.contains("page.png"), "gone with its notebook: {failures}");
  assert_eq!([blocks(&first), blocks(&copy)], [[0, 1], [0, 0]]);
  stop(app, c);
}

/// A PDF is replaced in the notebook it was chosen for, not in a copy of it opened meanwhile.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_pdf_read_slowly_replaces_nothing_in_another_notebook() {
  use oxnote_editor::{Editor, PdfInsert};
  let dir = TempDir::new("slow-replace");
  let first = dir.join("first.oxnote");
  let mut nb = Notebook::new("N");
  let page = Page::new("One");
  let id = page.id;
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let notebook = nb.id.0;
  let mut store = Store::create(FsStorage::new(&first), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut ed = Editor::new(store);
  ed.open_page(id).unwrap();
  let (old, new) = (oxnote_pdf::testpdf::lecture_v1(), oxnote_pdf::testpdf::lecture_v2());
  ed.insert_pdf(&old, oxnote_core::Point::new(0.0, 60.0), PdfInsert::default())
    .unwrap();
  drop(ed);
  let copy = dir.join("copy.oxnote");
  fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
      let entry = entry.unwrap();
      let dest = to.join(entry.file_name());
      if entry.file_type().unwrap().is_dir() {
        copy_tree(&entry.path(), &dest);
      } else {
        std::fs::copy(entry.path(), dest).unwrap();
      }
    }
  }
  copy_tree(&first, &copy);
  // its own id: one notebook is written by one window
  let header = copy.join("oxnote.json");
  let text = std::fs::read_to_string(&header).unwrap();
  std::fs::write(
    &header,
    text.replace(&notebook.to_string(), &Uuid::new_v4().to_string()),
  )
  .unwrap();
  let assets = |notebook: &Path| {
    let store = Store::open(FsStorage::new(notebook), Uuid::new_v4()).unwrap();
    store.meta().assets.len()
  };
  let (app, mut c) = start_fixture(&dir, &first);
  let ask = |c: &mut Client, name: &str| {
    c.ok(json!({"cmd": "tool", "name": "lasso"}));
    c.ok(json!({"cmd": "wait_idle"}));
    c.ok(pen("down", &[(200.0, 300.0)]));
    c.ok(pen("up", &[]));
    assert_eq!(state(c)["selection_count"], 1);
    let file = SlowFile::new(dir.join(name));
    c.ok(json!({"cmd": "replace_pdf", "path": file.0}));
    file
  };
  let file = ask(&mut c, "same.pdf");
  file.arrive(&new);
  let start = Instant::now();
  while assets(&first) != 2 {
    assert!(start.elapsed() < 2 * QUICK, "not replaced: {}", state(&mut c));
    std::thread::sleep(Duration::from_millis(50));
  }
  let file = ask(&mut c, "other.pdf");
  open_and_give_up(&mut c, &copy, "other.pdf");
  file.arrive(&new);
  let start = Instant::now();
  while !state(&mut c)["failure"]
    .as_str()
    .is_some_and(|f| f.contains("PDF not replaced by other.pdf"))
  {
    assert!(start.elapsed() < QUICK, "never told: {}", state(&mut c)["notices"]);
    std::thread::sleep(Duration::from_millis(20));
  }
  assert_eq!([assets(&first), assets(&copy)], [2, 1]);
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn sync_icon_retry_reconciles_the_page_and_tree() {
  let dir = TempDir::new("retry-page");
  let (app, mut c, notebook, mut other) = synced_ink(&dir, &[]);
  let header = notebook.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  std::fs::remove_file(&header).unwrap();
  until_state(&mut c, "sync_state", json!("paused"));
  click_control(&mut c, "sync:0");
  let retry = state(&mut c)["card_items"]["retry"].clone();
  std::fs::write(&header, good).unwrap();
  let id = other.store.notebook().pages().next().unwrap().id;
  other.store.apply(vec![Op::DeletePage { id }], 0).unwrap();
  shell_click(&mut c, &retry);
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["tree_rows"], 1);
  stop(app, c);
}

/// The page of a stroke is deleted on another device while edits are paused: the stroke has nowhere to go.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_stroke_whose_page_was_deleted_in_a_pause_is_told() {
  let dir = TempDir::new("gone-page");
  let (app, mut c, notebook, mut other) = synced_ink(&dir, &[]);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let header = notebook.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  let page = other.store.notebook().pages().next().unwrap().id;
  other.store.apply(vec![Op::DeletePage { id: page }], 0).unwrap();
  c.ok(pen("down", &[(180.0, 200.0)]));
  c.ok(pen("move", &[(220.0, 220.0)]));
  std::fs::remove_file(&header).unwrap();
  c.ok(pen("up", &[]));
  std::fs::write(&header, &good).unwrap();
  until_state(&mut c, "tree_rows", json!(1));
  let told = json!(["Your last stroke was not saved: its page was deleted on another device."]);
  assert_eq!(state(&mut c)["failures"], told);
  // more looks at the folder, and it does not keep the notebook open
  std::thread::sleep(Duration::from_millis(2500));
  assert_eq!(state(&mut c)["failures"], told);
  stop(app, c);
}

/// A text box or page is deleted on another device before what was made on it could be written: told once, by name.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn text_whose_box_or_page_was_deleted_is_told() {
  let of_box = "Your last text was not saved: its text box or page was deleted on another device.";
  let of_page = "Your last text and stroke were not saved: what they were on was deleted on another device.";
  for (page_too, told) in [(false, of_box), (true, of_page)] {
    let dir = TempDir::new("gone-text");
    let (app, mut c, notebook, mut other) = synced_ink(&dir, &[]);
    c.ok(json!({"cmd": "type", "x": 100.0, "y": 420.0, "text": "draft"}));
    c.ok(json!({"cmd": "wait_idle"}));
    let own = std::fs::read_to_string(dir.join("config/oxnote/device-id")).unwrap();
    let closed = ClosedLog::of(notebook.join("log").join(own.trim()).join("00000000.jsonl"));
    c.ok(json!({"cmd": "key", "keys": "s"}));
    if page_too {
      until_failure(&mut c, WAITING);
      c.ok(json!({"cmd": "tool", "name": "pen"}));
      pen_stroke(&mut c, json!({}));
    }
    until_failure(&mut c, WAITING);
    other.store.refresh().unwrap();
    let page = other.store.notebook().pages().next().unwrap().clone();
    let text = page.blocks.iter().find(|b| matches!(b.content, BlockContent::Text(_)));
    let op = match page_too {
      true => Op::DeletePage { id: page.id },
      false => Op::DeleteBlock { id: text.unwrap().id },
    };
    other.store.apply(vec![op], 0).unwrap();
    until_failure(&mut c, "deleted on another device");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(state(&mut c)["failures"], json!([told]));
    drop(closed);
    stop(app, c);
  }
}

/// The text is gone with its box when the window closes, and only that notices it.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn text_lost_with_its_box_is_told_before_the_window_closes() {
  let dir = TempDir::new("gone-text-close");
  let (mut app, mut c, notebook, mut other) = synced_ink(&dir, &[]);
  let status = state(&mut c)["status"].clone();
  c.ok(json!({"cmd": "type", "x": 100.0, "y": 420.0, "text": "draft"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let header = notebook.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  c.ok(json!({"cmd": "key", "keys": "s"}));
  std::fs::remove_file(&header).unwrap();
  let start = Instant::now();
  while state(&mut c)["status"] == status {
    assert!(start.elapsed() < 2 * QUICK, "never paused");
    std::thread::sleep(Duration::from_millis(20));
  }
  // before the next look at the folder
  std::fs::write(&header, &good).unwrap();
  other.store.refresh().unwrap();
  let page = other.store.notebook().pages().next().unwrap().clone();
  let text = page.blocks.iter().find(|b| matches!(b.content, BlockContent::Text(_)));
  let id = text.unwrap().id;
  other.store.apply(vec![Op::DeleteBlock { id }], 0).unwrap();
  let answer = c.send(&json!({"cmd": "quit"})).unwrap();
  assert_eq!(answer["ok"], false, "{answer}");
  let failures = state(&mut c)["failures"].to_string();
  assert!(failures.contains("Your last text was not saved"), "{failures}");
  c.ok(json!({"cmd": "quit"}));
  assert!(app.wait_exit(Duration::from_secs(30)).success());
}

/// What waits for the end of a pause is undone at once; the step before it is refused like any edit, without a message
/// about lost work.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn undo_takes_back_a_stroke_that_waits_for_a_pause_to_end() {
  let dir = TempDir::new("undo-pause");
  let (app, mut c, notebook, _other) = synced_ink(&dir, &[]);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  pen_stroke(&mut c, json!({}));
  let stored = strokes(&notebook);
  let status = state(&mut c)["status"].clone();
  let header = notebook.join("oxnote.json");
  let good = std::fs::read(&header).unwrap();
  c.ok(pen("down", &[(180.0, 400.0)]));
  c.ok(pen("move", &[(220.0, 420.0)]));
  std::fs::remove_file(&header).unwrap();
  c.ok(pen("up", &[]));
  let start = Instant::now();
  while state(&mut c)["status"] == status {
    assert!(start.elapsed() < 2 * QUICK, "never paused");
    std::thread::sleep(Duration::from_millis(20));
  }
  for _ in 0..3 {
    c.ok(json!({"cmd": "key", "keys": "ctrl-z"}));
  }
  std::thread::sleep(Duration::from_millis(300));
  let s = state(&mut c);
  assert_eq!(s["failures"], json!([]), "{s}");
  std::fs::write(&header, &good).unwrap();
  until_state(&mut c, "status", status);
  assert_eq!(quit(app, c, &notebook), stored);
}

/// Highlighting typed text stores it as text highlight style with no ink; first undo restores the drawn stroke,
/// redo restores the text highlight, and the eraser removes it (M18-11).
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn highlighter_marks_typed_text_and_eraser_removes_it() {
  let dir = TempDir::new("mark-typed-text");
  let (app, mut c, notebook, _other) = synced_ink(&dir, &[]);
  let before_strokes = strokes(&notebook);
  c.ok(json!({"cmd": "type", "x": 100.0, "y": 420.0, "text": "Hello desktop highlight"}));
  c.ok(json!({"cmd": "tool", "name": "highlighter"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let y = 427.0f32;
  let pts: Vec<(f32, f32)> = (0..=20).map(|i| (102.0 + i as f32 * 5.0, y)).collect();
  c.ok(pen("down", &pts[..1]));
  c.ok(pen("move", &pts[1..]));
  c.ok(pen("up", &[]));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(strokes(&notebook), before_strokes, "marking typed text adds no ink");
  let has_highlight = || {
    let store = Store::open(FsStorage::new(&notebook), Uuid::new_v4()).unwrap();
    store.notebook().pages().any(|p| {
      p.blocks.iter().any(|b| match &b.content {
        BlockContent::Text(t) => t.items.iter().any(|i| match i {
          oxnote_core::TextItem::Paragraph(p) => p.runs.iter().any(|r| r.style.highlight.is_some()),
          _ => false,
        }),
        _ => false,
      })
    })
  };
  assert!(has_highlight(), "text highlight stored");
  // First undo restores the drawn stroke and removes the text highlight.
  c.ok(json!({"cmd": "key", "keys": "ctrl-z"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(!has_highlight(), "undo removes text highlight");
  assert_eq!(strokes(&notebook), before_strokes + 1, "undo restores drawn stroke");
  // Redo puts the text highlight back and removes the drawn stroke.
  c.ok(json!({"cmd": "key", "keys": "ctrl-y"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(has_highlight(), "redo restores text highlight");
  assert_eq!(strokes(&notebook), before_strokes);
  // Eraser removes the text highlight.
  c.ok(json!({"cmd": "tool", "name": "eraser"}));
  c.ok(pen("down", &pts[..1]));
  c.ok(pen("move", &pts[1..]));
  c.ok(pen("up", &[]));
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(!has_highlight(), "eraser removes text highlight");
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn one_page_has_a_singular_opening_status() {
  let dir = TempDir::new("one-page");
  let notebook = dir.join("one.oxnote");
  let mut nb = Notebook::new("One");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![ink_page(1)],
  }));
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  drop(store);
  let (app, mut c) = start_fixture(&dir, &notebook);
  let shown = state(&mut c);
  stop(app, c);
  let status = shown["status"].as_str().unwrap();
  assert!(status.starts_with("1 page, "), "{status}");
}

/// The same cases as in `oxnote-editor/tests/contracts.rs`, through the keyboard of the app.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_keys_of_the_tools_do_what_the_shared_cases_say() {
  let (_dir, notebook, _, app, mut c) = open_fixture("tool-keys");
  let cases: Value = serde_json::from_str(include_str!("../../oxnote-editor/contracts/tool-keys.json")).unwrap();
  // for the cases that pick it
  c.ok(json!({"cmd": "type", "x": 520.0, "y": 240.0, "text": "typed"}));
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  for case in cases["cases"].as_array().unwrap() {
    c.ok(json!({"cmd": "tool", "name": case["start"]}));
    for e in case["events"].as_array().unwrap() {
      let t = &e["t"];
      // with the character that a system sends along: it is typed where nothing takes the key
      let key = |name: &str| {
        let k = e[name].as_str()?;
        Some(match e["mods"].as_str() {
          None => format!("{k}->{k}"),
          Some("altgr") => format!("ctrl-alt-{k}->ł"),
          Some(m) => format!("{m}-{k}"),
        })
      };
      let caret = state(&mut c)["text_caret"].clone();
      if let Some(keys) = key("press") {
        c.ok(json!({"cmd": "key", "keys": keys, "t_ms": t, "types": e["mods"] == "altgr"}));
      } else if let Some(keys) = key("repeat") {
        c.ok(json!({"cmd": "key", "keys": keys, "held": true, "t_ms": t}));
        c.ok(json!({"cmd": "wait_idle"}));
        assert_eq!(state(&mut c)["text_caret"], caret, "nothing is typed, {}", case["name"]);
      } else if let Some(keys) = key("release") {
        c.ok(json!({"cmd": "key_up", "keys": keys, "t_ms": t}));
      } else if let Some(name) = e["choose"].as_str() {
        click_control(&mut c, &format!("t-{name}:0"));
      } else if e["focus"] == "lost" {
        c.ok(json!({"cmd": "activation", "active": false}));
        c.ok(json!({"cmd": "activation", "active": true}));
      } else if e["text"] == "opens" {
        let canvas = rect_of(&state(&mut c)["canvas"]);
        let (x, y) = (canvas[0] + canvas[2] - 120., canvas[1] + canvas[3] - 160.);
        c.ok(json!({"cmd": "click", "x": x, "y": y}));
      } else if e["text"] == "picked" {
        text::press(&mut c, (526.0, text::LINE), json!({"button": "right"}));
      } else if e["text"] == "closes" || e["settings"] == "closes" {
        c.ok(json!({"cmd": "key", "keys": "escape"}));
      } else if e["settings"] == "opens" {
        c.ok(json!({"cmd": "key", "keys": "ctrl-,"}));
        c.ok(json!({"cmd": "wait_idle"}));
        // beyond the choices of the pressure
        c.ok(json!({"cmd": "key", "keys": "tab"}));
      } else if e["selects"] == true {
        c.ok(pointer("pen", "down", &[(520.0, 700.0)], json!({})));
        c.ok(pointer("pen", "up", &[(520.0, 700.0)], json!({})));
        c.ok(json!({"cmd": "wait_idle"}));
        assert_eq!(state(&mut c)["selection_count"], 1, "{}", case["name"]);
      } else if e["drag"] == "begins" {
        c.ok(pointer("pen", "down", &[(520.0, 700.0)], json!({})));
        c.ok(pointer("pen", "move", &[(620.0, 700.0)], json!({})));
      } else if e["drag"] == "ends" {
        c.ok(pointer("pen", "up", &[(620.0, 700.0)], json!({})));
      } else {
        let phase = if e["stroke"] == "begins" { "down" } else { "up" };
        let at = match phase {
          _ if e["on_text"] == true => (526.0, text::LINE),
          "down" => (500.0, 700.0),
          _ => (540.0, 700.0),
        };
        c.ok(pointer("pen", phase, &[at], json!({})));
      }
      if e["at_once"] == true {
        continue;
      }
      c.ok(json!({"cmd": "wait_idle"}));
      let s = state(&mut c);
      assert_eq!(s["tool"], e["tool"], "{}: {e}", case["name"]);
      if e.get("text").is_some() {
        assert_eq!(
          s["text_caret"].is_object(),
          e["text"] != "closes",
          "{}: {e}",
          case["name"]
        );
      }
    }
    assert!(state(&mut c)["text_caret"].is_null(), "{}", case["name"]);
  }
  let expected = |tool: &str| {
    let events = cases["cases"].as_array().unwrap().iter();
    let events = events.flat_map(|case| case["events"].as_array().unwrap());
    let (drew, undone): (Vec<_>, Vec<_>) = events
      .filter(|e| e["drew"] == tool || e["undone"] == tool)
      .partition(|e| e["drew"] == tool);
    drew.len() - undone.len()
  };
  let count = |tool: InkTool| {
    let store = Store::open(FsStorage::new(&notebook), Uuid::new_v4()).unwrap();
    let blocks = store
      .notebook()
      .pages()
      .flat_map(|p| p.blocks.clone())
      .collect::<Vec<_>>();
    let strokes = blocks.into_iter().filter_map(|b| match b.content {
      BlockContent::Ink(ink) => Some(ink.strokes),
      _ => None,
    });
    // the strokes of the test alone are there
    strokes
      .flatten()
      .filter(|s| s.tool == tool && s.points.iter().any(|p| p.y > 690.0 && p.y < 710.0))
      .count()
  };
  stop(app, c);
  assert_eq!(
    [InkTool::Pen, InkTool::Pencil].map(count),
    ["pen", "pencil"].map(expected)
  );
}

fn rect_of(v: &Value) -> [f64; 4] {
  std::array::from_fn(|i| v[i].as_f64().unwrap_or_else(|| panic!("no rectangle: {v}")))
}

fn center_of(c: &mut Client, control: &str) -> (f64, f64) {
  let [x, y, w, h] = rect_of(&state(c)["controls"][control]);
  (x + w / 2.0, y + h / 2.0)
}

fn click_control(c: &mut Client, control: &str) {
  let (x, y) = center_of(c, control);
  c.ok(json!({"cmd": "click", "x": x, "y": y}));
}

fn hover_control(c: &mut Client, control: &str) {
  let (x, y) = center_of(c, control);
  c.ok(json!({"cmd": "hover", "x": x, "y": y}));
}

/// Waits for the tooltip with this name; an empty one: for none.
fn tooltip(c: &mut Client, name: &str) -> Value {
  let started = Instant::now();
  loop {
    let tip = state(c)["tooltip"].clone();
    // drawn as well
    if tip["name"].as_str().unwrap_or("") == name && (name.is_empty() || !tip["bounds"].is_null()) {
      return tip;
    }
    assert!(started.elapsed() < QUICK, "{name:?} expected, there is {tip}");
    std::thread::sleep(Duration::from_millis(20));
  }
}

fn canvas_frames(c: &mut Client) -> u64 {
  c.ok(json!({"cmd": "stats"}))["frame_ms"]["n"].as_u64().unwrap()
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn tooltips_name_the_controls_and_their_keys() {
  let (_dir, _notebook, _, app, mut c) = open_fixture("tooltips");
  for (dock, width) in [("top", 1500.0), ("left", 1200.0), ("right", 1200.0), ("top", 600.0)] {
    c.ok(json!({"cmd": "resize", "width": width, "height": 800.0}));
    click_control(&mut c, "settings:0");
    c.ok(json!({"cmd": "wait_idle"}));
    let [x, y, w, h] = rect_of(&state(&mut c)["settings_items"][dock]);
    c.ok(json!({"cmd": "click", "x": x + w / 2.0, "y": y + h / 2.0}));
    c.ok(json!({"cmd": "wait_idle"}));
    c.ok(json!({"cmd": "key", "keys": "escape"}));
    c.ok(json!({"cmd": "tool", "name": "pen"}));
    c.ok(json!({"cmd": "wait_idle"}));
    let frames = canvas_frames(&mut c);
    let mut controls = vec![
      ("t-hand:0", "Hand", json!(["Space"])),
      ("t-pen:0", "Pen", json!(["P"])),
      ("t-pencil:0", "Pencil", json!(["N"])),
      ("t-marker:0", "Highlighter", json!(["H"])),
      ("t-eraser:0", "Eraser", json!(["E"])),
      ("t-lasso:0", "Lasso", json!(["L"])),
      ("t-text:0", "Text", json!(["T"])),
      ("color:1", "Dark grey", Value::Null),
      ("redo:0", "Redo", json!(["Ctrl", "Shift", "Z"])),
      ("settings:0", "Settings", json!(["Ctrl", ","])),
      ("navigation:0", "Notebook navigation", Value::Null),
    ];
    // there it is under More, and the widths are scrolled away
    if width > 600.0 {
      controls.push(("width:0", "0.25 mm", Value::Null));
      controls.push(("insert:0", "Insert…", Value::Null));
    }
    for (control, name, keys) in controls {
      hover_control(&mut c, control);
      let tip = tooltip(&mut c, name);
      assert_eq!(tip["keys"], keys, "{tip}");
      let [a, b] = ["control", "bounds"].map(|k| rect_of(&tip[k]));
      assert!(
        b[0] >= 0.0 && b[1] >= 0.0 && b[0] + b[2] <= width && b[1] + b[3] <= 800.0,
        "{dock} {tip}"
      );
      let apart = b[0] >= a[0] + a[2] || b[0] + b[2] <= a[0] || b[1] >= a[1] + a[3] || b[1] + b[3] <= a[1];
      assert!(apart, "{dock} {tip}");
    }
    assert_eq!(canvas_frames(&mut c), frames, "the canvas is not drawn again for them");
  }
  // a low window has no room for key caps in the row of commands
  c.ok(json!({"cmd": "resize", "width": 640.0, "height": 400.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  click_control(&mut c, "more:0");
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["more"], true);
  hover_control(&mut c, "fit:0");
  assert_eq!(tooltip(&mut c, "Fit width")["keys"], json!(["Ctrl", "0"]));
  stop(app, c);
}

/// Presses Tab until the focus is on this control.
fn tab_until(c: &mut Client, key: &str) {
  c.ok(json!({"cmd": "layout_again"}));
  for _ in 0..60 {
    shell_key(c, "tab");
    if state(c)["focus_key"] == key {
      return;
    }
  }
  panic!("Tab does not come to {key}");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_tool_out_of_sight_comes_into_view_with_the_focus() {
  let (_dir, _, _, app, mut c) = open_fixture("strip-focus");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "resize", "width": 440.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let seen = |c: &mut Client, control: &str| {
    let controls = state(c)["controls"].clone();
    let [x, _, w, _] = rect_of(&controls[control]);
    let end = rect_of(&controls["previous:0"])[0];
    (x >= 0.0 && x + w <= end, side(&controls["width:4"], 0))
  };
  assert!(!seen(&mut c, "width:4").0, "the row does not fit");
  tab_until(&mut c, "width:4");
  c.ok(json!({"cmd": "wait_idle"}));
  let (shown, at) = seen(&mut c, "width:4");
  assert!(shown);
  // a wheel over the row scrolls it, and the focus does not hold it
  let (x, y) = center_of(&mut c, "width:4");
  c.ok(json!({"cmd": "scroll_window", "x": x - 60.0, "y": y, "dy": 90.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(seen(&mut c, "width:4").1 > at, "held by the focus");
  tab_until(&mut c, "t-hand:0");
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(seen(&mut c, "t-hand:0").0);
  c.ok(json!({"cmd": "resize", "width": 1280.0, "height": 700.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let dock = state(&mut c)["dock"].clone();
  assert!(
    dock.as_str().unwrap().contains("scrolls: false"),
    "all of it fits: {dock}"
  );
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_tooltip_of_a_long_name_wraps() {
  let dir = TempDir::new("long-name");
  let notebook = dir.join("long.oxnote");
  let mut store = Store::create(FsStorage::new(&notebook), Notebook::new("N").id, Uuid::from_u128(1)).unwrap();
  for (name, pos) in [("many short words ".repeat(12), "a0"), ("one".repeat(60), "a1")] {
    let section = SectionId::new();
    let mut op = section_op(section, &name);
    if let Op::CreateSection { pos: at, .. } = &mut op {
      *at = pos.into();
    }
    store.apply(vec![op, page_op(section, "Page", "a0")], 0).unwrap();
  }
  drop(store);
  let (app, mut c) = start_fixture(&dir, &notebook);
  for width in [1200.0, 600.0] {
    c.ok(json!({"cmd": "resize", "width": width, "height": 800.0}));
    c.ok(json!({"cmd": "wait_idle"}));
    let s = state(&mut c);
    if s["list"] == false {
      // over the page in a narrow window
      shell_click(&mut c, &s["nav_button"]);
    }
    let shown = state(&mut c)["controls"].clone();
    let rows = shown.as_object().unwrap().keys().filter(|k| k.starts_with("expand:"));
    let mut wrapped = 0;
    for row in rows {
      c.ok(json!({"cmd": "hover", "x": width - 20.0, "y": 500.0}));
      hover_control(&mut c, row);
      let started = Instant::now();
      let tip = loop {
        let tip = state(&mut c)["tooltip"].clone();
        if !tip["bounds"].is_null() {
          break tip;
        }
        assert!(started.elapsed() < QUICK, "{row}: {tip}");
        std::thread::sleep(Duration::from_millis(20));
      };
      let [x, y, w, h] = rect_of(&tip["bounds"]);
      assert!(x >= 0.0 && x + w <= width && y >= 0.0 && y + h <= 800.0, "{tip}");
      assert!(w <= f64::from(oxnote_ui::hint::look::MAX_WIDTH), "{tip}");
      wrapped += usize::from(h > 40.0);
    }
    assert_eq!(wrapped, 2, "{shown}");
  }
  stop(app, c);
}

/// What the combinations of `contracts/shortcuts.json` do in a text box, and in the settings.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn alt_gr_types_and_the_settings_keep_the_keys_of_the_page() {
  let (_dir, _notebook, _, app, mut c) = open_fixture("alt-gr");
  let cases: Value = serde_json::from_str(include_str!("../../oxnote-editor/contracts/shortcuts.json")).unwrap();
  let cases = cases["cases"].as_array().unwrap();
  let press = |c: &mut Client, case: &Value| {
    let held = case["held"].as_array().unwrap().iter();
    let held: String = held.map(|h| format!("{}-", h.as_str().unwrap())).collect();
    let key = case["key"].as_str().unwrap().to_lowercase().replace(' ', "space");
    let types = case["types"].as_str();
    let char = types.map_or(String::new(), |t| format!("->{t}"));
    c.ok(json!({"cmd": "key", "keys": format!("{held}{key}{char}"), "types": types.is_some()}));
    c.ok(json!({"cmd": "key_up", "keys": format!("{held}{key}")}));
    c.ok(json!({"cmd": "wait_idle"}));
  };
  c.ok(json!({"cmd": "wheel", "x": 400, "y": 300, "dy": 1, "unit": "lines", "ctrl": true}));
  until_still(&mut c);
  let before = state(&mut c);
  let mut expected = String::from("a");
  c.ok(json!({"cmd": "tool", "name": "text"}));
  c.ok(json!({"cmd": "type", "x": 300.0, "y": 700.0, "text": "a"}));
  c.ok(json!({"cmd": "wait_idle"}));
  for case in cases.iter().filter(|case| case["place"] == "text") {
    let Some(char) = case["types"].as_str() else { continue };
    press(&mut c, case);
    expected += char;
  }
  c.ok(json!({"cmd": "key", "keys": "shift-home"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let s = state(&mut c);
  assert_eq!(s["text_caret"]["selected"], expected);
  assert_eq!(s["zoom"], before["zoom"], "AltGr+0 does not fit the page");
  c.ok(json!({"cmd": "key", "keys": "escape"}));

  c.ok(json!({"cmd": "tool", "name": "lasso"}));
  c.ok(json!({"cmd": "key", "keys": "ctrl-,"}));
  c.ok(json!({"cmd": "wait_idle"}));
  // from the choices of the pressure through everything else that is in the panel
  for _ in 0..4 {
    for case in cases.iter().filter(|case| case["place"] == "settings") {
      if !case["desktop"].is_null() {
        continue;
      }
      press(&mut c, case);
      let s = state(&mut c);
      assert_eq!((&s["tool"], &s["zoom"]), (&json!("lasso"), &before["zoom"]), "{case}");
      assert_eq!(s["settings_open"], true);
    }
    c.ok(json!({"cmd": "key", "keys": "tab"}));
    c.ok(json!({"cmd": "wait_idle"}));
  }
  // a shortcut of the window works there
  c.ok(json!({"cmd": "key", "keys": "ctrl-0"}));
  until_still(&mut c);
  assert_ne!(state(&mut c)["zoom"], before["zoom"]);
  c.ok(json!({"cmd": "key", "keys": "ctrl-,"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], false);
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_pen_in_the_air_gets_tooltips_a_finger_and_a_drag_do_not() {
  let (_dir, _notebook, _, app, mut c) = open_fixture("tooltip-by");
  let by = |c: &mut Client, control: &str, by: &str| {
    let (x, y) = center_of(c, control);
    c.ok(json!({"cmd": "hover", "x": x, "y": y, "by": by}));
  };
  let none = |c: &mut Client, what: &str| {
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(700) {
      assert!(state(c)["tooltip"].is_null(), "{what}: {}", state(c)["tooltip"]);
      std::thread::sleep(Duration::from_millis(20));
    }
  };
  by(&mut c, "t-pencil:0", "pen");
  tooltip(&mut c, "Pencil");
  c.ok(json!({"cmd": "hover", "x": 700.0, "y": 500.0}));
  tooltip(&mut c, "");
  std::thread::sleep(Duration::from_millis(350));
  by(&mut c, "t-pencil:0", "touch");
  none(&mut c, "a finger");

  // where the finger was, another control comes: GPUI tells of it without an event of the system
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let (x, y) = center_of(&mut c, "color:1");
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "hover", "x": x, "y": y, "by": "touch"}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  none(&mut c, "a control under a finger that is gone");

  // from the canvas onto the toolbar with the button down
  let (x, y) = center_of(&mut c, "t-pencil:0");
  for (phase, x, y) in [("down", 700.0, 500.0), ("move", 690.0, 400.0), ("move", x, y)] {
    c.ok(json!({"cmd": "mouse", "phase": phase, "x": x, "y": y}));
  }
  none(&mut c, "a drag");
  c.ok(json!({"cmd": "mouse", "phase": "up", "x": x, "y": y}));
  c.ok(json!({"cmd": "hover", "x": 700.0, "y": 500.0}));

  // a pen that draws while the mouse is moved
  c.ok(pen("down", &[(500.0, 700.0)]));
  hover_control(&mut c, "t-pencil:0");
  none(&mut c, "a stroke");
  c.ok(pen("up", &[(500.0, 700.0)]));

  // and the mouse has them again
  c.ok(json!({"cmd": "hover", "x": 700.0, "y": 500.0}));
  hover_control(&mut c, "t-pencil:0");
  tooltip(&mut c, "Pencil");
  let (x, y) = (700.0, 500.0);
  c.ok(json!({"cmd": "trackpad", "pad": "pinch", "phase": "down", "x": x, "y": y}));
  tooltip(&mut c, "");
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_tooltip_waits_for_the_pointer_and_goes_with_a_press_a_key_or_a_scroll() {
  let (_dir, _notebook, _, app, mut c) = open_fixture("tooltip-goes");
  let away = |c: &mut Client| c.ok(json!({"cmd": "hover", "x": 700.0, "y": 500.0}));
  let none_for = |c: &mut Client, ms: u64| {
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(ms) {
      assert!(state(c)["tooltip"].is_null(), "{}", state(c)["tooltip"]);
      std::thread::sleep(Duration::from_millis(20));
    }
  };
  let wait = Duration::from_millis(u64::from(oxnote_ui::hint::SHOW_MS));
  let started = Instant::now();
  hover_control(&mut c, "t-pen:0");
  let first = state(&mut c)["tooltip"].clone();
  assert!(first.is_null() || started.elapsed() >= wait, "{first}");
  tooltip(&mut c, "Pen");
  assert!(started.elapsed() >= wait);
  // the next one at once: it is there with the first answer
  hover_control(&mut c, "t-pencil:0");
  c.ok(json!({"cmd": "modifiers", "shift": false, "control": false}));
  assert_eq!(state(&mut c)["tooltip"]["name"], "Pencil");
  away(&mut c);
  tooltip(&mut c, "");

  for what in ["press", "key", "modifier", "scroll", "menu", "focus", "pen"] {
    // so long ago that the next one waits
    std::thread::sleep(Duration::from_millis(350));
    hover_control(&mut c, "t-pen:0");
    tooltip(&mut c, "Pen");
    let (x, y) = center_of(&mut c, "t-pen:0");
    match what {
      "press" => drop(c.ok(json!({"cmd": "click", "x": x, "y": y}))),
      "key" => drop(c.ok(json!({"cmd": "key", "keys": "x"}))),
      "modifier" => drop(c.ok(json!({"cmd": "modifiers", "shift": false, "control": true}))),
      "scroll" => drop(c.ok(json!({"cmd": "scroll_window", "x": x, "y": y, "dy": -10.0}))),
      "menu" => drop(c.ok(json!({"cmd": "key", "keys": "ctrl-,"}))),
      "focus" => drop(c.ok(json!({"cmd": "activation", "active": false}))),
      _ => drop(c.ok(pen("down", &[(500.0, 700.0)]))),
    }
    tooltip(&mut c, "");
    none_for(&mut c, 700);
    match what {
      "modifier" => drop(c.ok(json!({"cmd": "modifiers", "shift": false, "control": false}))),
      "menu" => drop(c.ok(json!({"cmd": "key", "keys": "escape"}))),
      "focus" => drop(c.ok(json!({"cmd": "activation", "active": true}))),
      "pen" => drop(c.ok(pen("up", &[(500.0, 700.0)]))),
      _ => {}
    }
    c.ok(json!({"cmd": "wait_idle"}));
    away(&mut c);
  }

  // pressed before it showed: none comes
  std::thread::sleep(Duration::from_millis(350));
  hover_control(&mut c, "t-pen:0");
  click_control(&mut c, "t-pen:0");
  none_for(&mut c, 700);
  stop(app, c);
}

/// A selection dragged with the key of the lasso held is dropped where the pointer lets go, then the tool goes back.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_tool_key_does_not_end_a_drag_of_the_selection() {
  let (_dir, _notebook, _, app, mut c) = open_fixture("key-drag");
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  pen_stroke(&mut c, json!({}));
  c.ok(json!({"cmd": "key", "keys": "l", "t_ms": 0}));
  // a tap on the stroke selects it, the next touch drags it
  c.ok(pointer("pen", "down", &[(350.0, 315.0)], json!({})));
  c.ok(pointer("pen", "up", &[(350.0, 315.0)], json!({})));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["selection_count"], 1);
  c.ok(pointer("pen", "down", &[(350.0, 315.0)], json!({})));
  c.ok(pointer("pen", "move", &[(350.0, 415.0)], json!({})));
  c.ok(json!({"cmd": "key", "keys": "e", "t_ms": 500}));
  c.ok(json!({"cmd": "key_up", "keys": "e", "t_ms": 550}));
  assert_eq!(state(&mut c)["tool"], "lasso", "another key does nothing now");
  c.ok(json!({"cmd": "key_up", "keys": "l", "t_ms": 900}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["tool"], "lasso", "until the drag is over");
  c.ok(pointer("pen", "up", &[(350.0, 415.0)], json!({})));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["tool"], "pen");
  // it is where it was dropped
  c.ok(json!({"cmd": "tool", "name": "lasso"}));
  c.ok(pointer("pen", "down", &[(350.0, 700.0)], json!({})));
  c.ok(pointer("pen", "up", &[(350.0, 700.0)], json!({})));
  c.ok(pointer("pen", "down", &[(350.0, 415.0)], json!({})));
  c.ok(pointer("pen", "up", &[(350.0, 415.0)], json!({})));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["selection_count"], 1);
  stop(app, c);
}

/// Sync icon shows each state at fixed 32x32 size, opens the sync card with Mark as seen (persisted across restart),
/// confirms Ctrl+S when allowed, and settles with zero idle repaints.
/// A menu lies over the page: what is done on it stays there. The zoom level is only to read, a stroke goes on under it.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_menu_keeps_the_pointer_and_the_wheel_from_the_page() {
  let dir = TempDir::new("over-the-page");
  let notebook = fixture_notebook(&dir);
  let (app, mut c) = start_fixture_env(&dir, &notebook, &[("OXNOTE_PEN_INPUT", "1")]);
  c.ok(json!({"cmd": "sync_preview", "state": "paused", "reduced_motion": true}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let canvas = state(&mut c)["canvas"].clone();
  let mouse = |c: &mut Client, steps: &[(&str, f32, f32)], button: &str, by: &Value| {
    for (phase, x, y) in steps {
      c.ok(json!({"cmd": "mouse", "phase": phase, "x": x, "y": y, "button": button, "by": by}));
    }
    c.ok(json!({"cmd": "wait_idle"}));
  };
  let open = |c: &mut Client, control: &str| {
    let (x, y) = centre(&state(c)["controls"][control]);
    mouse(c, &[("down", x, y), ("up", x, y)], "right", &Value::Null);
    let items = state(c)["card_items"].as_object().unwrap().clone();
    assert!(items.len() > 1, "{control}: {items:?}");
    items
  };
  let drawn = |c: &mut Client| state(c)["undone"][0] == true;
  let view = |c: &mut Client| [state(c)["origin"].clone(), state(c)["zoom"].clone()];
  let mut leaks = Vec::new();
  for control in ["sync:0", "touch:0"] {
    let items = open(&mut c, control);
    let (x, y) = centre(items.values().next().unwrap());
    let beside = (side(&canvas, 0) + 40.0, side(&canvas, 1) + side(&canvas, 3) - 40.0);
    for (pad, ctrl) in [("scroll", false), ("scroll", true), ("pinch", false)] {
      let mut moves = |at: (f32, f32)| {
        let before = view(&mut c);
        for (phase, d) in [("down", 0.0), ("move", -90.0), ("up", 0.0)] {
          c.ok(json!({"cmd": "trackpad", "pad": pad, "phase": phase, "x": at.0, "y": at.1, "d": d, "ctrl": ctrl}));
        }
        c.ok(json!({"cmd": "wait_idle"}));
        view(&mut c) != before
      };
      if moves((x, y)) {
        leaks.push(format!("{control}: {pad}, ctrl {ctrl}"));
      }
      assert!(moves(beside), "{pad}, ctrl {ctrl}: the page beside the menu");
    }
    c.ok(json!({"cmd": "key", "keys": "escape"}));
    for name in items.keys() {
      for by in [Value::Null, json!("touch"), json!("pen")] {
        for (what, dx) in [("a click", 12.0), ("a press that ends on the page", -400.0)] {
          let (x, y) = centre(&open(&mut c, control)[name]);
          let steps = [
            ("down", x, y),
            ("move", x + dx / 2.0, y),
            ("move", x + dx, y),
            ("up", x + dx, y),
          ];
          mouse(&mut c, &steps, "left", &by);
          if drawn(&mut c) {
            leaks.push(format!("{control}: {what} on {name}, by {by}"));
            c.ok(json!({"cmd": "key", "keys": "ctrl-z"}));
            c.ok(json!({"cmd": "wait_idle"}));
          }
          let s = state(&mut c);
          if s["settings_open"] == true || !s["card"].is_null() {
            c.ok(json!({"cmd": "key", "keys": "escape"}));
          }
          c.ok(json!({"cmd": "tool", "name": "pen"}));
        }
      }
    }
  }
  assert!(leaks.is_empty(), "came through to the page:\n{}", leaks.join("\n"));
  let (x, y) = (
    side(&canvas, 0) + side(&canvas, 2) - 30.0,
    side(&canvas, 1) + side(&canvas, 3) - 24.0,
  );
  mouse(
    &mut c,
    &[("down", x, y), ("move", x - 5.0, y), ("up", x - 9.0, y)],
    "left",
    &Value::Null,
  );
  assert!(drawn(&mut c), "the zoom level is in the way");
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn sync_icon_card_mark_seen_and_touch_switch_menu() {
  use oxnote_store::{FsStorage, Store};

  let dir = TempDir::new("sync-touch");
  let notebook = dir.join("conflict.oxnote");
  let mut nb = Notebook::new("Shared");
  let page = Page::new("P0");
  let page_id = page.id;
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Sec".into(),
    color: None,
    pages: vec![page],
  }));
  let nb_id = nb.id;
  let dev_a = Uuid::from_u128(0xaaaa);
  let dev_b = Uuid::from_u128(0xbbbb);
  let mut store_a = Store::create(FsStorage::new(&notebook), nb_id, dev_a).unwrap();
  store_a.apply(oxnote_store::into_ops(nb), 1).unwrap();
  // Create a concurrent overwrite conflict on the page title between dev_a and dev_b.
  let mut store_b = Store::open(FsStorage::new(&notebook), dev_b).unwrap();
  store_a
    .apply(
      vec![oxnote_store::Op::UpdatePage {
        id: page_id,
        title: Some("Title A".into()),
        level: None,
        section: None,
        pos: None,
        modified_ms: Some(10),
      }],
      10,
    )
    .unwrap();
  store_b
    .apply(
      vec![oxnote_store::Op::UpdatePage {
        id: page_id,
        title: Some("Title B".into()),
        level: None,
        section: None,
        pos: None,
        modified_ms: Some(10),
      }],
      10,
    )
    .unwrap();
  drop(store_a);
  drop(store_b);

  let (app, mut c) = start_fixture_env(&dir, &notebook, &[("OXNOTE_PEN_INPUT", "1")]);
  let s0 = state(&mut c);
  assert_eq!(s0["sync_state"], "lost_edits");
  let sync_box = s0["controls"]["sync:0"].as_array().unwrap();
  assert_eq!(
    (sync_box[2].as_f64().unwrap(), sync_box[3].as_f64().unwrap()),
    (32.0, 32.0)
  );

  // Hover tooltip on sync icon shows state in English
  hover_control(&mut c, "sync:0");
  tooltip(&mut c, "Sync: A change was replaced");

  // Click sync icon -> opens sync card with Mark as seen and Show details
  shell_click(&mut c, &s0["sync_button"]);
  let s1 = state(&mut c);
  assert_eq!(s1["card"], "sync");
  assert!(s1["card_items"]["mark_seen"].is_array());
  assert!(s1["card_items"]["show_details"].is_array());

  // Another overwrite with the same count arrives while the card is open.
  let mut a = Store::open(FsStorage::new(&notebook), dev_a).unwrap();
  let mut b = Store::open(FsStorage::new(&notebook), dev_b).unwrap();
  for (store, title) in [(&mut a, "New A"), (&mut b, "New B")] {
    store
      .apply(
        vec![Op::UpdatePage {
          id: page_id,
          title: Some(title.into()),
          level: None,
          section: None,
          pos: None,
          modified_ms: Some(20),
        }],
        20,
      )
      .unwrap();
  }
  until_state(&mut c, "page", json!("New B"));
  shell_click(&mut c, &s1["card_items"]["mark_seen"]);
  assert_eq!(state(&mut c)["sync_state"], "lost_edits");
  shell_click(&mut c, &s0["sync_button"]);
  let s1 = state(&mut c);

  // Click Mark as seen -> transitions to in_sync, keeps 32x32 size, and settles with zero animations
  shell_click(&mut c, &s1["card_items"]["mark_seen"]);
  let s2 = state(&mut c);
  assert_eq!(s2["sync_state"], "in_sync");
  assert_eq!(s2["card"], Value::Null);
  let sync_box2 = s2["controls"]["sync:0"].as_array().unwrap();
  assert_eq!(sync_box2[2], sync_box[2]);
  assert_eq!(sync_box2[3], sync_box[3]);
  // Wait for 600 ms morph to finish and confirm idle
  let start = Instant::now();
  while state(&mut c)["sync_animating"] == true {
    assert!(start.elapsed() < Duration::from_secs(2), "morph did not finish");
    std::thread::sleep(Duration::from_millis(30));
  }

  // Touch switch in dock: 32x32, click toggles draw/pan, right click opens touch menu
  let tb = state(&mut c)["controls"]["touch:0"].clone();
  assert!(tb.is_array(), "touch button present in dock: {tb}");
  assert_eq!((tb[2].as_f64().unwrap(), tb[3].as_f64().unwrap()), (32.0, 32.0));
  hover_control(&mut c, "touch:0");
  tooltip(&mut c, "Finger draws (auto)");

  shell_click(&mut c, &tb);
  assert_eq!(state(&mut c)["settings"]["touch"], "pan");
  // Right click opens touch menu with auto, draw, pan, settings
  let (tx, ty) = centre(&tb);
  c.ok(json!({"cmd": "mouse", "button": "right", "phase": "down", "x": tx, "y": ty}));
  c.ok(json!({"cmd": "mouse", "button": "right", "phase": "up", "x": tx, "y": ty}));
  c.ok(json!({"cmd": "wait_idle"}));
  let s3 = state(&mut c);
  assert_eq!(s3["card"], "touch");
  for k in ["auto", "draw", "pan", "settings"] {
    assert!(
      s3["card_items"][k].is_array(),
      "touch menu missing {k}: {}",
      s3["card_items"]
    );
  }
  shell_click(&mut c, &s3["card_items"]["auto"]);
  assert_eq!(state(&mut c)["settings"]["touch"], "auto");

  // Context key and arrows operate the same menu as a pointer, with focus returned to the trigger.
  for _ in 0..50 {
    if state(&mut c)["focus"] == "touch" {
      break;
    }
    shell_key(&mut c, "tab");
  }
  assert_eq!(state(&mut c)["focus"], "touch");
  shell_key(&mut c, "shift-f10");
  assert_eq!(state(&mut c)["card"], "touch");
  shell_key(&mut c, "down");
  press_button(&mut c, "enter");
  assert_eq!(state(&mut c)["settings"]["touch"], "draw");
  assert_eq!(state(&mut c)["focus"], "touch");
  shell_key(&mut c, "shift-f10");
  shell_key(&mut c, "escape");
  assert_eq!(state(&mut c)["focus"], "touch");

  // Re-open touch menu and click Open in Settings; right-clicking Touch while Settings is open dismisses Settings
  c.ok(json!({"cmd": "mouse", "button": "right", "phase": "down", "x": tx, "y": ty}));
  c.ok(json!({"cmd": "mouse", "button": "right", "phase": "up", "x": tx, "y": ty}));
  c.ok(json!({"cmd": "wait_idle"}));
  let settings_row = state(&mut c)["card_items"]["settings"].clone();
  shell_click(&mut c, &settings_row);
  assert_eq!(state(&mut c)["settings_open"], true);
  c.ok(json!({"cmd": "mouse", "button": "right", "phase": "down", "x": tx, "y": ty}));
  c.ok(json!({"cmd": "mouse", "button": "right", "phase": "up", "x": tx, "y": ty}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["settings_open"], false);
  assert_eq!(state(&mut c)["card"], "touch");
  // Switching directly from Touch card to Sync card moves focus to Sync's first item and Escape closes cleanly
  shell_click(&mut c, &s0["sync_button"]);
  assert_eq!(state(&mut c)["card"], "sync");
  assert_eq!(state(&mut c)["focus"], "card");
  shell_key(&mut c, "escape");
  assert_eq!(state(&mut c)["card"], Value::Null);
  stop(app, c);

  // Restart with the same config dir: marked-as-seen conflict stays in_sync
  let (app2, mut c2) = start_fixture_env(&dir, &notebook, &[("OXNOTE_PEN_INPUT", "1")]);
  assert_eq!(state(&mut c2)["sync_state"], "in_sync");
  stop(app2, c2);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn sync_icon_motion_reduced_motion_and_german_tooltips() {
  use oxnote_store::{FsStorage, Store};

  let dir = TempDir::new("sync_icon_motion");
  let notebook = dir.join("nb.oxnote");
  let mut nb = Notebook::new("Motion");
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Notes".into(),
    color: None,
    pages: vec![Page::new("P1")],
  }));
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::from_u128(0xaaaa)).unwrap();
  store.apply(oxnote_store::into_ops(nb), 1).unwrap();
  drop(store);

  let (app, mut c) = start_fixture_env(&dir, &notebook, &[("OXNOTE_PEN_INPUT", "1")]);
  assert_eq!(state(&mut c)["sync_state"], "in_sync");

  // Ctrl+S triggers confirm animation on in_sync and settles cleanly
  c.ok(json!({"cmd": "key", "keys": "ctrl-s"}));
  assert_eq!(state(&mut c)["sync_animating"], true);
  let start = Instant::now();
  while state(&mut c)["sync_animating"] == true {
    assert!(start.elapsed() < Duration::from_secs(2), "confirm did not finish");
    std::thread::sleep(Duration::from_millis(20));
  }

  // Interruption: in_sync -> lost_edits -> waiting settles cleanly to waiting
  c.ok(json!({"cmd": "sync_preview", "state": "lost_edits"}));
  assert_eq!(state(&mut c)["sync_state"], "lost_edits");
  std::thread::sleep(Duration::from_millis(80));
  c.ok(json!({"cmd": "sync_preview", "state": "waiting"}));
  assert_eq!(state(&mut c)["sync_state"], "waiting");
  let start = Instant::now();
  while state(&mut c)["sync_animating"] == true {
    assert!(
      start.elapsed() < Duration::from_secs(2),
      "interrupted morph did not finish"
    );
    std::thread::sleep(Duration::from_millis(30));
  }

  // Zero idle repaints once settled
  let r0 = c.ok(json!({"cmd": "stats"}))["refreshes"].as_u64().unwrap();
  std::thread::sleep(Duration::from_millis(250));
  let r1 = c.ok(json!({"cmd": "stats"}))["refreshes"].as_u64().unwrap();
  assert!(
    r1 <= r0 + 1,
    "idle refreshes grew while sync icon was settled: {r0} -> {r1}"
  );

  // Ctrl+S does NOT animate on read_only or paused
  c.ok(json!({"cmd": "sync_preview", "state": "read_only", "reduced_motion": true}));
  c.ok(json!({"cmd": "sync_preview", "state": "read_only", "reduced_motion": false}));
  c.ok(json!({"cmd": "key", "keys": "ctrl-s"}));
  assert_eq!(state(&mut c)["sync_animating"], false);
  c.ok(json!({"cmd": "sync_preview", "state": "paused", "reduced_motion": true}));
  c.ok(json!({"cmd": "sync_preview", "state": "paused", "reduced_motion": false}));
  c.ok(json!({"cmd": "key", "keys": "ctrl-s"}));
  assert_eq!(state(&mut c)["sync_animating"], false);

  // Reduced motion skips morph animation immediately
  c.ok(json!({"cmd": "sync_preview", "state": "in_sync", "reduced_motion": true}));
  assert_eq!(state(&mut c)["sync_animating"], false);
  c.ok(json!({"cmd": "sync_preview", "state": "read_error", "reduced_motion": true}));
  assert_eq!(state(&mut c)["sync_state"], "read_error");
  assert_eq!(state(&mut c)["sync_animating"], false);

  // Stroke guard: a state change while inking does not animate
  c.ok(json!({"cmd": "sync_preview", "state": "in_sync", "reduced_motion": false}));
  let start = Instant::now();
  while state(&mut c)["sync_animating"] == true {
    assert!(start.elapsed() < Duration::from_secs(2));
    std::thread::sleep(Duration::from_millis(20));
  }
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({
    "cmd": "pointer", "kind": "pen", "phase": "down",
    "samples": [{"x": 100.0, "y": 140.0, "pressure": 0.5, "t_ms": 1}]
  }));
  c.ok(json!({"cmd": "sync_preview", "state": "waiting"}));
  assert_eq!(state(&mut c)["sync_animating"], false);
  c.ok(json!({
    "cmd": "pointer", "kind": "pen", "phase": "up",
    "samples": [{"x": 120.0, "y": 140.0, "pressure": 0.5, "t_ms": 20}]
  }));
  stop(app, c);

  // German tooltips on desktop
  let (app_de, mut c_de) = start_fixture_env(
    &dir,
    &notebook,
    &[("OXNOTE_PEN_INPUT", "1"), ("OXNOTE_TEST_LANGUAGE", "de")],
  );
  hover_control(&mut c_de, "sync:0");
  tooltip(&mut c_de, "Synchronisierung: Alles aktuell");
  hover_control(&mut c_de, "touch:0");
  // The pen stroke above persists the automatic switch to panning.
  tooltip(&mut c_de, "Finger bewegt die Seite (Auto)");
  stop(app_de, c_de);
}

/// Switching between mouse and finger changes control sizes only after all pointers release, keeps 44 px at 390 px by
/// moving Undo and Redo under More, and redraws the canvas at most once per switch.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn controls_switch_between_mouse_and_finger_only_after_release() {
  let (_dir, _notebook, _, app, mut c) = open_fixture("touch-targets");
  c.ok(json!({"cmd": "resize", "width": 1280.0, "height": 800.0}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));

  let box_of = |c: &mut Client, key: &str| {
    let s = state(c);
    let r = &s["controls"][key];
    assert!(!r.is_null(), "missing {key} in {s}");
    [side(r, 2).round() as i32, side(r, 3).round() as i32]
  };
  assert_eq!(state(&mut c)["touch_targets"], false);
  assert_eq!(box_of(&mut c, "settings:0"), [32, 32]);
  assert_eq!(box_of(&mut c, "color:0"), [32, 32]);
  assert_eq!(box_of(&mut c, "width:0"), [32, 32]);

  // finger down on the canvas does not resize controls while held
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  c.ok(json!({"cmd": "mouse", "phase": "down", "x": 600.0, "y": 400.0, "by": "touch"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["touch_targets"], false);
  assert_eq!(state(&mut c)["touch_targets_pending"], true);
  assert_eq!(box_of(&mut c, "settings:0"), [32, 32]);

  // releasing switches to 44 px and draws the canvas at most once
  c.ok(json!({"cmd": "stats", "reset": true}));
  c.ok(json!({"cmd": "mouse", "phase": "up", "x": 600.0, "y": 400.0, "by": "touch"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let touch_draws = c.ok(json!({"cmd": "stats"}))["canvas_draws"].as_u64().unwrap();
  assert!(
    touch_draws <= 1,
    "switching to touch drew the canvas {touch_draws} times"
  );
  assert_eq!(state(&mut c)["touch_targets"], true);
  assert_eq!(state(&mut c)["touch_targets_pending"], false);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(box_of(&mut c, "settings:0"), [44, 44]);
  assert_eq!(box_of(&mut c, "color:0"), [44, 44]);
  assert_eq!(box_of(&mut c, "width:0"), [44, 44]);

  // a second finger tap redraws nothing
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "stats", "reset": true}));
  c.ok(json!({"cmd": "mouse", "phase": "down", "x": 600.0, "y": 400.0, "by": "touch"}));
  c.ok(json!({"cmd": "mouse", "phase": "up", "x": 600.0, "y": 400.0, "by": "touch"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(c.ok(json!({"cmd": "stats"}))["canvas_draws"].as_u64().unwrap(), 0);

  let live_layout = |c: &mut Client| {
    c.ok(json!({"cmd": "layout_again"}));
    let start = Instant::now();
    loop {
      let v = c.ok(json!({"cmd": "read_layout"}));
      if !v["size"].is_null() {
        return v;
      }
      assert!(start.elapsed() < QUICK, "layout did not settle: {v}");
    }
  };
  let has_live = |frame: &Value, key: &str| frame["controls"].as_array().unwrap().iter().any(|v| v["key"] == key);
  let live_box = |frame: &Value, key: &str| {
    let r = &frame["controls"]
      .as_array()
      .unwrap()
      .iter()
      .find(|v| v["key"] == key)
      .unwrap_or_else(|| panic!("missing {key} in {frame}"))["rect"];
    [side(r, 2).round() as i32, side(r, 3).round() as i32]
  };

  // at 390 px with touch, Undo and Redo move under More and every bar button keeps 44 px
  c.ok(json!({"cmd": "resize", "width": 390.0, "height": 844.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let narrow = live_layout(&mut c);
  assert!(
    !has_live(&narrow, "undo:0"),
    "undo moves under More at 390 px with touch"
  );
  assert_eq!(live_box(&narrow, "more:0"), [44, 44]);
  assert_eq!(live_box(&narrow, "settings:0"), [44, 44]);

  // mouse press waits for release, then switches back with at most one canvas redraw
  c.ok(json!({"cmd": "mouse", "phase": "down", "x": 200.0, "y": 400.0, "by": "mouse"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["touch_targets"], true);
  assert_eq!(state(&mut c)["touch_targets_pending"], true);
  c.ok(json!({"cmd": "stats", "reset": true}));
  c.ok(json!({"cmd": "mouse", "phase": "up", "x": 200.0, "y": 400.0, "by": "mouse"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let mouse_draws = c.ok(json!({"cmd": "stats"}))["canvas_draws"].as_u64().unwrap();
  assert!(
    mouse_draws <= 1,
    "switching to mouse drew the canvas {mouse_draws} times"
  );
  assert_eq!(state(&mut c)["touch_targets"], false);
  let narrow_mouse = live_layout(&mut c);
  assert_eq!(live_box(&narrow_mouse, "settings:0"), [32, 32]);
  assert!(has_live(&narrow_mouse, "undo:0"), "undo returns at 390 px with mouse");

  // a mouse that hovers switches back right away when nothing is pressed, a pen never does
  c.ok(json!({"cmd": "hover", "x": 200.0, "y": 400.0, "by": "touch"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["touch_targets"], true);
  c.ok(json!({"cmd": "hover", "x": 200.0, "y": 400.0, "by": "pen"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["touch_targets"], true);
  c.ok(json!({"cmd": "hover", "x": 210.0, "y": 400.0, "by": "mouse"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["touch_targets"], false);
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn cut_off_titles_show_hints_on_hover_and_long_press() {
  let dir = TempDir::new("cut-titles");
  let notebook = dir.join("cut.oxnote");
  let long_sec = "long section title ".repeat(12);
  let long_page = "a".repeat(200);
  let mut store = Store::create(FsStorage::new(&notebook), Notebook::new("N").id, Uuid::from_u128(1)).unwrap();
  let s1 = SectionId::new();
  let s2 = SectionId::new();
  let mut op1 = section_op(s1, &long_sec);
  if let Op::CreateSection { pos, .. } = &mut op1 {
    *pos = "a0".into();
  }
  let mut op2 = section_op(s2, "Sec");
  if let Op::CreateSection { pos, .. } = &mut op2 {
    *pos = "a1".into();
  }
  store
    .apply(
      vec![
        Op::SetNotebook {
          name: Some("N".into()),
          color: None,
        },
        op1,
        page_op(s1, "Short", "a0"),
        page_op(s1, &long_page, "a1"),
        op2,
        page_op(s2, "Tiny", "a0"),
      ],
      0,
    )
    .unwrap();
  drop(store);
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "resize", "width": 1280.0, "height": 800.0}));
  c.ok(json!({"cmd": "wait_idle"}));

  // short page and section rows show no tooltip on hover
  for key in ["row:1", "row:3"] {
    c.ok(json!({"cmd": "hover", "x": 900.0, "y": 500.0}));
    hover_control(&mut c, key);
    std::thread::sleep(Duration::from_millis(550));
    assert!(state(&mut c)["tooltip"].is_null(), "{key} is not cut off");
  }

  // cut-off section and lowercase page rows show the exact full title on hover
  c.ok(json!({"cmd": "hover", "x": 900.0, "y": 500.0}));
  hover_control(&mut c, "row:0");
  tooltip(&mut c, &long_sec);
  c.ok(json!({"cmd": "hover", "x": 900.0, "y": 500.0}));
  hover_control(&mut c, "row:2");
  tooltip(&mut c, &long_page);

  // touch long press on a cut-off row shows its full title without switching pages, and stays after lift
  c.ok(json!({"cmd": "hover", "x": 900.0, "y": 500.0}));
  tooltip(&mut c, "");
  assert_eq!(state(&mut c)["page"], "Short");
  let row2 = state(&mut c)["controls"]["row:2"].clone();
  let (rx, ry) = centre(&row2);
  c.ok(json!({"cmd": "mouse", "phase": "down", "x": rx, "y": ry, "by": "touch"}));
  tooltip(&mut c, &long_page);
  c.ok(json!({"cmd": "mouse", "phase": "up", "x": rx, "y": ry, "by": "touch"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["tooltip"]["name"], long_page);
  assert_eq!(state(&mut c)["page"], "Short", "long press did not open the row");
  // next press dismisses it
  c.ok(json!({"cmd": "mouse", "phase": "down", "x": 900.0, "y": 500.0, "by": "touch"}));
  c.ok(json!({"cmd": "mouse", "phase": "up", "x": 900.0, "y": 500.0, "by": "touch"}));
  tooltip(&mut c, "");

  // touch long press on a non-cut-off row shows no tooltip
  let row1 = state(&mut c)["controls"]["row:1"].clone();
  let (sx, sy) = centre(&row1);
  c.ok(json!({"cmd": "mouse", "phase": "down", "x": sx, "y": sy, "by": "touch"}));
  std::thread::sleep(Duration::from_millis(650));
  assert!(state(&mut c)["tooltip"].is_null(), "short row shows no long-press hint");
  c.ok(json!({"cmd": "mouse", "phase": "up", "x": sx, "y": sy, "by": "touch"}));
  c.ok(json!({"cmd": "wait_idle"}));

  // title bar: short title shows no hint; cut-off title shows on hover and touch long press
  c.ok(json!({"cmd": "resize", "width": 600.0, "height": 800.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "hover", "x": 300.0, "y": 500.0, "by": "mouse"}));
  hover_control(&mut c, "title:0");
  std::thread::sleep(Duration::from_millis(550));
  assert!(state(&mut c)["tooltip"].is_null(), "short title bar shows no hint");

  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  let bar_title = format!("{long_page}  ·  N");
  c.ok(json!({"cmd": "hover", "x": 300.0, "y": 500.0, "by": "mouse"}));
  hover_control(&mut c, "title:0");
  tooltip(&mut c, &bar_title);
  c.ok(json!({"cmd": "hover", "x": 300.0, "y": 500.0, "by": "mouse"}));
  tooltip(&mut c, "");
  let title_box = state(&mut c)["controls"]["title:0"].clone();
  let (tx, ty) = centre(&title_box);
  c.ok(json!({"cmd": "mouse", "phase": "down", "x": tx, "y": ty, "by": "touch"}));
  tooltip(&mut c, &bar_title);
  c.ok(json!({"cmd": "mouse", "phase": "up", "x": tx, "y": ty, "by": "touch"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(state(&mut c)["tooltip"]["name"], bar_title);
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn list_rows_indent_14_then_4_and_keep_title_room() {
  let dir = TempDir::new("deep-indent");
  let book = oxnote_core::synthetic::hard_notebook(oxnote_core::synthetic::Hard::Deep);
  let path = dir.join("deep.oxnote");
  let mut store = Store::create(FsStorage::new(&path), book.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(book), 0).unwrap();
  let (app, mut c) = start_fixture(&dir, &path);
  c.ok(json!({"cmd": "resize", "width": 1280.0, "height": 800.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let controls = state(&mut c)["controls"].clone();
  let row = |i: usize| rect_of(&controls[format!("row:{i}")]);
  for d in 1..=4 {
    let step = row(d)[0] - row(d - 1)[0];
    assert!((step - 14.0).abs() < 0.5, "depth {d} step {step}");
  }
  for d in 5..=12 {
    let step = row(d)[0] - row(d - 1)[0];
    assert!((step - 4.0).abs() < 0.5, "depth {d} step {step}");
  }
  for i in 0..=18 {
    let inner_w = row(i)[2] - 4.0;
    assert!(inner_w >= 95.5, "row {i} title width {inner_w} < 96");
  }
  // narrow drawer at 320 px still leaves at least 96 px for every title
  c.ok(json!({"cmd": "resize", "width": 320.0, "height": 568.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let nav = state(&mut c)["nav_button"].clone();
  shell_click(&mut c, &nav);
  c.ok(json!({"cmd": "wait_idle"}));
  let narrow = state(&mut c)["controls"].clone();
  for i in 0..=12 {
    let inner_w = rect_of(&narrow[format!("row:{i}")])[2] - 4.0;
    assert!(inner_w >= 95.5, "narrow row {i} title width {inner_w} < 96");
  }
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn text_size_setting_scales_chrome_and_persists_without_moving_page() {
  let dir = TempDir::new("text-size");
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
  let (app, mut c) = start_fixture(&dir, &source);
  c.ok(json!({"cmd": "resize", "width": 1280.0, "height": 800.0}));
  c.ok(json!({"cmd": "wait_idle"}));

  let zoom_before = state(&mut c)["zoom"].as_f64().unwrap();
  assert_eq!(state(&mut c)["appearance"]["text_size"], 100);
  assert_eq!(state(&mut c)["places"][0], "Beside(248.0)");
  let h100 = rect_of(&state(&mut c)["controls"]["settings:0"])[3];
  assert!((h100 - 32.0).abs() < 1.0, "100% button height {h100}");

  // open Settings and step through 125 %, 150 %, 200 %
  let gear = state(&mut c)["settings_button"].clone();
  shell_click(&mut c, &gear);
  c.ok(json!({"cmd": "wait_idle"}));

  for (pct, key, expected_h, expected_panel) in [
    (125, "text-size-125", 40.0, "Beside(380.0)"),
    (150, "text-size-150", 48.0, "Over(456.0)"),
    (200, "text-size-200", 64.0, "Whole"),
  ] {
    let btn = state(&mut c)["settings_items"][key].clone();
    shell_click(&mut c, &btn);
    c.ok(json!({"cmd": "wait_idle"}));
    let s = state(&mut c);
    assert_eq!(s["appearance"]["text_size"], pct);
    let h = rect_of(&s["controls"]["settings:0"])[3];
    assert!((h - expected_h).abs() < 1.0, "{pct}% button height {h}");
    assert_eq!(s["places"][1], expected_panel, "panel place at {pct}%");
    let zoom_now = s["zoom"].as_f64().unwrap();
    assert!((zoom_now - zoom_before).abs() < 1e-4, "page zoom moved at {pct}%");
  }

  // restart with the same settings directory: 200 % persists
  stop(app, c);
  let (app, mut c) = start_fixture(&dir, &source);
  c.ok(json!({"cmd": "resize", "width": 1280.0, "height": 800.0}));
  c.ok(json!({"cmd": "wait_idle"}));
  let s = state(&mut c);
  assert_eq!(s["appearance"]["text_size"], 200);
  let h = rect_of(&s["controls"]["settings:0"])[3];
  assert!((h - 64.0).abs() < 1.0, "persisted 200% button height {h}");
  assert_eq!(
    s["places"][0], "Closed",
    "1280 px at 200% is narrow so list starts closed"
  );
  stop(app, c);
}
