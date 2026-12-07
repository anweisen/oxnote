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
    let info = dir.join("automation.json");
    let child = Command::new(env!("CARGO_BIN_EXE_oxnote-desktop"))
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
