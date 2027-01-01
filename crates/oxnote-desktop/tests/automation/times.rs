//! One visit of `web/test/measure.js desktop` to the app. Each group of scenarios gets an app of its own and a new copy of
//! the notebook, so that it finds the same whether it runs alone or not. What starts and ends each time is written down in
//! `docs/research/interface-baseline.md`; change both together.
//!
//! The app is the shipped one and is measured from outside, as a user meets it: keys, buttons and the pointer come through
//! the X server, and a time ends when the server has new pixels of the window that show the result. The automation channel
//! says where the controls are and whether the right thing opened, never within a time.

use std::cell::Cell;

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::damage::{ConnectionExt as _, ReportLevel};
use x11rb::protocol::xproto::{
  BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConfigureWindowAux, ConnectionExt as _, ImageFormat, InputFocus,
  KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT, MapState, Window,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use super::*;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 800;
const FRAME: Duration = Duration::from_micros(16_667);
/// With no new pixels for so long the app is done.
const CALM: Duration = Duration::from_millis(120);
/// The layout changes today between 1160 and 1120, 1080 and 1040, 960 and 840, 680 and 640, 640 and 600.
const WIDTHS: [u32; 12] = [1280, 1160, 1120, 1080, 1040, 1000, 960, 840, 800, 680, 640, 600];
const CHANGES: [(u32, u32); 5] = [(1160, 1120), (1080, 1040), (960, 840), (680, 640), (640, 600)];
/// Where things are in a window of `WIDTH`: the settings, the menu of the touch switch, the details of the sync, the pen
/// and the touch switch in the tool bar, and what only the pen has there.
const SETTINGS: Area = (1040, 250, 200, 300);
const TOUCH_MENU: Area = (640, 100, 200, 200);
const DETAILS: Area = (1000, 250, 200, 300);
const PEN: (f32, f32) = (110.0, 56.0);
const TOUCH: (f32, f32) = (598.0, 56.0);
const PEN_ROW: Area = (640, 44, 400, 24);
const ENTER: u32 = 0xff0d;
const ESCAPE: u32 = 0xff1b;
const CONTROL: u32 = 0xffe3;
const HOME: u32 = 0xff50;
const END: u32 = 0xff57;

/// A part of the window: x, y, width, height.
type Area = (i16, i16, u16, u16);

/// The user in front of the window: hands and eyes.
struct User {
  x: RustConnection,
  root: Window,
  window: Window,
  /// Where the window lies on the display.
  corner: (i16, i16),
  keys: HashMap<u32, u8>,
  /// Where in a frame the next input comes: anywhere, as from a person, but the same in each run.
  phase: f32,
  /// No input since the last watch ended, which waited until nothing moved.
  rested: Cell<bool>,
  pid: u32,
}

/// The pixels of some areas at the times they were new, and how long the app's main thread had run by then.
struct Seen {
  start: Instant,
  work: f64,
  before: Vec<u8>,
  after: Vec<(Instant, f64, Vec<u8>)>,
}

impl Seen {
  fn since(&self, i: usize) -> Time {
    let (at, work, _) = &self.after[i];
    Time {
      ms: ms(self.start, *at),
      work: work - self.work,
    }
  }

  /// When it looked different for the first time.
  fn first(&self) -> Time {
    let new = self.after.iter().position(|(.., now)| *now != self.before);
    self.since(new.expect("something changes"))
  }

  /// When it looked as it did in the end.
  fn last(&self) -> Time {
    let (.., end) = self.after.last().expect("something changes");
    assert!(*end != self.before, "something changes for good");
    let settled = self.after.iter().rposition(|(.., now)| now != end).map_or(0, |i| i + 1);
    self.since(settled)
  }
}

/// Until a picture, and what the app's main thread ran in that time.
#[derive(Clone, Copy)]
struct Time {
  ms: f64,
  work: f64,
}

impl User {
  /// Waits for the window of the app, which is the only one on its display.
  fn meet(pid: u32) -> User {
    let (x, screen) = x11rb::connect(None).expect("an X display");
    let root = x.setup().roots[screen].root;
    x.damage_query_version(1, 1).unwrap().reply().unwrap();
    x.xtest_get_version(2, 2).unwrap().reply().unwrap();
    let (first, count) = (x.setup().min_keycode, x.setup().max_keycode - x.setup().min_keycode + 1);
    let map = x.get_keyboard_mapping(first, count).unwrap().reply().unwrap();
    let per = usize::from(map.keysyms_per_keycode);
    let codes = map.keysyms.chunks(per).zip(first..).map(|(syms, code)| (syms[0], code));
    let mut user = User {
      keys: codes.collect(),
      x,
      root,
      window: 0,
      corner: (0, 0),
      phase: 0.0,
      rested: Cell::new(false),
      pid,
    };
    let started = Instant::now();
    user.window = loop {
      let children = user.x.query_tree(root).unwrap().reply().unwrap().children;
      let window = children.into_iter().find(|w| {
        let shown = user.x.get_window_attributes(*w).unwrap().reply();
        let size = user.x.get_geometry(*w).unwrap().reply();
        shown.is_ok_and(|s| s.map_state == MapState::VIEWABLE) && size.is_ok_and(|s| s.width > 200)
      });
      if let Some(window) = window {
        break window;
      }
      assert!(started.elapsed() < START, "no window");
      std::thread::sleep(Duration::from_micros(500));
    };
    let place = user.x.get_geometry(user.window).unwrap().reply().unwrap();
    user.corner = (place.x, place.y);
    let damage = user.x.generate_id().unwrap();
    let every = ReportLevel::RAW_RECTANGLES;
    user
      .x
      .damage_create(damage, user.window, every)
      .unwrap()
      .check()
      .unwrap();
    user
  }

  /// The pixels of all areas in a row, none while the window is too small for them.
  fn see(&self, areas: &[Area]) -> Vec<u8> {
    let mut all = Vec::new();
    for &(x, y, w, h) in areas {
      let image = self.x.get_image(ImageFormat::Z_PIXMAP, self.window, x, y, w, h, !0);
      match image.unwrap().reply() {
        Ok(image) => all.extend(image.data),
        Err(_) => return Vec::new(),
      }
    }
    all
  }

  /// Milliseconds the app's main thread ran until now.
  fn work(&self) -> f64 {
    let pid = self.pid;
    let text = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/schedstat")).unwrap();
    text.split(' ').next().unwrap().parse::<f64>().unwrap() / 1e6
  }

  /// Whether the window has new pixels, and when the server said so.
  fn new_pixels(&self) -> Option<Instant> {
    let mut at = None;
    while let Some(event) = self.x.poll_for_event().unwrap() {
      if matches!(event, Event::DamageNotify(_)) {
        at.get_or_insert_with(Instant::now);
      }
    }
    at
  }

  fn send(&self, kind: u8, detail: u8, at: (f32, f32)) {
    let (x, y) = (self.corner.0 + at.0 as i16, self.corner.1 + at.1 as i16);
    self.rested.set(false);
    self.x.xtest_fake_input(kind, detail, 0, self.root, x, y, 0).unwrap();
    self.x.flush().unwrap();
  }

  fn point(&self, at: (f32, f32)) {
    self.send(MOTION_NOTIFY_EVENT, 0, at);
  }

  fn button(&self, down: bool, button: u8) {
    self.send(
      if down { BUTTON_PRESS_EVENT } else { BUTTON_RELEASE_EVENT },
      button,
      (0.0, 0.0),
    );
  }

  fn key(&self, sym: u32) {
    let code = self.keys[&sym];
    self.send(KEY_PRESS_EVENT, code, (0.0, 0.0));
    self.send(KEY_RELEASE_EVENT, code, (0.0, 0.0));
  }

  /// Ctrl+Z.
  fn undo(&self) {
    let control = self.keys[&CONTROL];
    self.send(KEY_PRESS_EVENT, control, (0.0, 0.0));
    self.key(u32::from(b'z'));
    self.send(KEY_RELEASE_EVENT, control, (0.0, 0.0));
  }

  /// Until there are no new pixels for a while; then up to one frame on.
  fn calm(&mut self) {
    let started = Instant::now();
    let mut last = Instant::now();
    while !self.rested.get() && last.elapsed() < CALM {
      if self.new_pixels().is_some() {
        last = Instant::now();
      }
      assert!(started.elapsed() < QUICK, "the window never rests");
      std::thread::sleep(Duration::from_micros(500));
    }
    self.phase = (self.phase + 0.618) % 1.0;
    std::thread::sleep(FRAME.mul_f32(self.phase));
  }

  /// What the areas show from `act` on until the window rests.
  fn watch(&mut self, areas: &[Area], act: impl FnOnce(&User)) -> Seen {
    self.calm();
    let mut seen = Seen {
      before: self.see(areas),
      after: Vec::new(),
      work: self.work(),
      start: Instant::now(),
    };
    act(self);
    let mut last = seen.start;
    loop {
      if let Some(at) = self.new_pixels() {
        last = at;
        let work = self.work();
        let now = self.see(areas);
        if !now.is_empty() {
          seen.after.push((at, work, now));
        }
      }
      let changed = seen.after.iter().any(|(.., now)| *now != seen.before);
      if changed && last.elapsed() > CALM {
        self.rested.set(true);
        return seen;
      }
      assert!(seen.start.elapsed() < QUICK, "nothing changes in {areas:?}");
      std::thread::sleep(Duration::from_micros(200));
    }
  }

  /// Lifts the pen: until the next picture. `work` is all that comes of it, until the window rests.
  fn lift(&mut self) -> Time {
    self.calm();
    let (work, start) = (self.work(), Instant::now());
    self.button(false, 1);
    let (mut first, mut last) = (None, start);
    while first.is_none() || last.elapsed() < CALM {
      if let Some(at) = self.new_pixels() {
        first.get_or_insert(at);
        last = at;
      }
      assert!(start.elapsed() < QUICK, "no picture after the lift, or no rest");
      std::thread::sleep(Duration::from_micros(200));
    }
    self.rested.set(true);
    Time {
      ms: ms(start, first.unwrap()),
      work: self.work() - work,
    }
  }

  fn click(&self, at: (f32, f32)) {
    self.point(at);
    self.button(true, 1);
    self.button(false, 1);
  }

  fn resize(&self, width: u32) {
    let size = ConfigureWindowAux::new().width(width).height(HEIGHT);
    self.rested.set(false);
    self.x.configure_window(self.window, &size).unwrap();
    self.x.flush().unwrap();
  }
}

/// Values of one scenario. `work`: time of the app's main thread for each; `frames`: pictures a display of 60 Hz did not
/// get, and how many it had room for.
struct Row {
  group: &'static str,
  scenario: String,
  unit: &'static str,
  values: Vec<f64>,
  works: Vec<f64>,
  frames: Option<(usize, usize)>,
  /// Inputs of a stream, also those that cannot be seen.
  sent: usize,
}

/// Many inputs in a row.
struct Stream {
  begin: Instant,
  sent: usize,
  /// From each input that can be seen to its picture.
  times: Vec<f64>,
  /// What the app's main thread ran for all of them.
  work: f64,
  shown: Vec<Instant>,
}

impl Row {
  fn new(group: &'static str, scenario: &str, unit: &'static str) -> Row {
    Row {
      group,
      scenario: scenario.into(),
      unit,
      values: Vec::new(),
      works: Vec::new(),
      frames: None,
      sent: 0,
    }
  }

  fn add_stream(&mut self, stream: Stream) {
    let (lost, room) = missed(stream.begin, &stream.shown);
    self.works.push(stream.work / stream.sent as f64);
    self.sent += stream.sent;
    self.values.extend(stream.times);
    let (l, r) = self.frames.unwrap_or_default();
    self.frames = Some((l + lost, r + room));
  }
}

struct Visit {
  app: App,
  c: Client,
  user: User,
  group: &'static str,
  rows: Vec<Row>,
}

fn ms(from: Instant, to: Instant) -> f64 {
  to.duration_since(from).as_secs_f64() * 1000.0
}

/// As `missedFrames` of `web/test/measure-trace.js`.
fn missed(from: Instant, shown: &[Instant]) -> (usize, usize) {
  let gaps = std::iter::once(&from).chain(shown).zip(shown);
  let frames = gaps.map(|(a, b)| (ms(*a, *b) / (FRAME.as_secs_f64() * 1000.0)).round() as usize);
  let missed = frames.map(|n| n.saturating_sub(1)).sum();
  (missed, missed + shown.len())
}

impl Visit {
  fn row(&mut self, scenario: &str, unit: &'static str) -> &mut Row {
    let at = self
      .rows
      .iter()
      .position(|r| r.scenario == scenario)
      .unwrap_or_else(|| {
        self.rows.push(Row::new(self.group, scenario, unit));
        self.rows.len() - 1
      });
    &mut self.rows[at]
  }

  /// Values of the same scenario are put together.
  fn add(&mut self, scenario: &str, time: Time) {
    let row = self.row(scenario, "ms");
    row.values.push(time.ms);
    row.works.push(time.work);
  }

  fn state(&mut self) -> Value {
    state(&mut self.c)
  }

  fn text(&mut self, key: &str) -> String {
    self.state()[key].as_str().unwrap_or_default().to_string()
  }

  fn idle(&mut self) {
    self.user.calm();
    self.c.ok(json!({"cmd": "wait_idle"}));
  }
}

/// The middle of the row of a page, counted from the first, which lies below its section and the group of that.
fn page_row(state: &Value, n: u64) -> (f32, f32) {
  let above = if small(state) { 1 } else { 2 };
  (100.0, f32::from(canvas(state).1) + 49.0 + 32.0 * (above + n) as f32)
}

/// One section without a group around it.
fn small(state: &Value) -> bool {
  state["tree_rows"].as_u64().expect("an open notebook") < 10
}

fn canvas(state: &Value) -> Area {
  let v = |i: usize| state["canvas"][i].as_f64().unwrap();
  (v(0) as i16, v(1) as i16, v(2) as u16, v(3) as u16)
}

fn press(user: &User) {
  user.button(true, 1);
  user.button(false, 1);
}

/// One colour only.
fn plain(pixels: &[u8]) -> bool {
  pixels.chunks(4).all(|p| p[..3] == pixels[..3])
}

fn launch(dir: &Path, notebook: &Path, env: &[(&str, &str)]) -> App {
  App::start_env(dir, &["--readback", notebook.to_str().unwrap()], env)
}

fn connect(app: &mut App) -> Client {
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "wait_idle"}));
  c
}

/// The app with the notebook open, at rest, with the pen chosen.
fn opened(group: &'static str, dir: &Path, notebook: &Path, env: &[(&str, &str)]) -> Visit {
  let mut app = launch(dir, notebook, env);
  let mut c = connect(&mut app);
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  let user = User::meet(app.child.id());
  user.x.set_input_focus(InputFocus::PARENT, user.window, 0u32).unwrap();
  user.resize(WIDTH);
  let mut v = Visit {
    app,
    c,
    user,
    group,
    rows: Vec::new(),
  };
  v.idle();
  v
}

/// Cold: with empty folders for settings and caches. Warm: with those of a start before, and the notebook as it was then.
fn start(dir: &Path, source: &Path, rows: &mut Vec<Row>) {
  for kind in ["cold", "warm"] {
    let dir = dir.join(kind);
    let notebook = dir.join(source.file_name().unwrap());
    copy(source, &notebook);
    if kind == "warm" {
      let mut app = launch(&dir, &notebook, &[]);
      let c = connect(&mut app);
      stop(app, c);
      std::fs::remove_dir_all(&notebook).unwrap();
      copy(source, &notebook);
    }
    let started = Instant::now();
    let mut app = launch(&dir, &notebook, &[]);
    let user = User::meet(app.child.id());
    let page = [(0, 76, 900, 500)];
    let (mut first, mut answers, mut seen) = (None, None, Vec::new());
    let c = std::thread::scope(|threads| {
      let ready = threads.spawn(|| connect(&mut app));
      // the pen is chosen in every frame until it is: it stays chosen
      let (mut next, mut last) = (Instant::now(), Instant::now());
      while !ready.is_finished() || last.elapsed() < CALM || answers.is_none() {
        if answers.is_none() && Instant::now() >= next {
          user.click(PEN);
          next = Instant::now() + FRAME;
        }
        if let Some(at) = user.new_pixels() {
          last = Instant::now();
          let work = user.work();
          let time = Time {
            ms: ms(started, at),
            work,
          };
          let there = |area: Area| {
            let now = user.see(&[area]);
            !now.is_empty() && !plain(&now)
          };
          if first.is_none() && there((0, 0, 600, 36)) {
            first = Some(time);
          }
          if answers.is_none() && there(PEN_ROW) {
            answers = Some(time);
          }
          seen.push((at, work, user.see(&page)));
        }
        assert!(started.elapsed() < START, "no control answers");
        std::thread::sleep(Duration::from_micros(500));
      }
      ready.join().unwrap()
    });
    let mut v = Visit {
      app,
      c,
      user,
      group: "start",
      rows: std::mem::take(rows),
    };
    let s = v.state();
    assert_eq!(s["tool"], "pen", "the pen is chosen");
    assert!(
      !small(&s) || s["tree_rows"].as_u64() > Some(1),
      "the pages are in the list"
    );
    assert!(!v.text("page").is_empty(), "a page is open");
    let opened = Seen {
      start: started,
      work: 0.0,
      before: Vec::new(),
      after: seen,
    };
    assert!(!plain(&opened.after.last().unwrap().2), "page and list are drawn");
    v.add(&format!("start: first picture, {kind}"), first.unwrap());
    v.add(&format!("start: first control that answers, {kind}"), answers.unwrap());
    v.add(
      &format!("start with a notebook: its page and list are there, {kind}"),
      opened.last(),
    );
    let (x, y, ..) = canvas(&s);
    for (n, name) in ["first", "next"].into_iter().enumerate() {
      let at = (f32::from(x) + 300.0, f32::from(y) + 200.0 + 40.0 * n as f32);
      v.user.point(at);
      let area = (at.0 as i16 + 4, at.1 as i16 - 6, 12, 12);
      let seen = v.user.watch(&[area], |user| {
        user.button(true, 1);
        user.point((at.0 + 14.0, at.1));
      });
      v.user.button(false, 1);
      v.add(&format!("first point of the {name} stroke, {kind}"), seen.first());
    }
    v.idle();
    *rows = std::mem::take(&mut v.rows);
    stop(v.app, v.c);
  }
}

fn page(v: &mut Visit) {
  let s = v.state();
  let (cx, cy, ..) = canvas(&s);
  let ink = small(&s);
  // there and back, so each page is met for the first time and again
  let way: &[u64] = if ink {
    &[1, 0, 1, 0, 1, 0]
  } else {
    &[1, 2, 3, 4, 5, 6, 7, 6, 5, 4, 3, 2, 1, 0]
  };
  let mut met: HashMap<u64, String> = [(0, v.text("page"))].into();
  let title = [(cx + 20, cy + 10, 500, 60)];
  let whole = [title[0], (cx + 20, cy + 70, 700, 430)];
  for &n in way {
    v.user.point(page_row(&s, n));
    let seen = v.user.watch(if ink { &whole } else { &title }, press);
    let name = v.text("page");
    let when = if met.contains_key(&n) {
      "again"
    } else {
      "for the first time"
    };
    assert_eq!(*met.entry(n).or_insert(name.clone()), name, "the page is open");
    let what = match (ink, n) {
      (false, _) => "change of page",
      (true, 0) => "to the empty page",
      (true, _) => "to the page with 20,000 strokes",
    };
    let first = if ink { seen.first() } else { seen.last() };
    v.add(&format!("{what}, {when}: first picture"), first);
    if ink && n > 0 {
      v.add(&format!("{what}, {when}: nothing left to do"), seen.last());
    }
  }
  let names: std::collections::HashSet<_> = met.values().collect();
  assert_eq!(names.len(), met.len(), "every row is a page of its own");
}

/// The lines of a picture, each as one number, and whether it has more than one colour.
fn lines(pixels: &[u8], width: u16) -> Vec<(u64, bool)> {
  use std::hash::{DefaultHasher, Hash, Hasher};
  let line = |p: &[u8]| {
    let mut hasher = DefaultHasher::new();
    p.hash(&mut hasher);
    (hasher.finish(), !plain(p))
  };
  pixels.chunks(usize::from(width) * 4).map(line).collect()
}

/// Whether `now` is `before` moved up by `by` lines. The row under the pointer has another colour.
fn moved(before: &[(u64, bool)], now: &[(u64, bool)], by: usize) -> bool {
  let both = before[by..].iter().zip(now).filter(|(a, b)| a.1 || b.1);
  let (same, all) = both.fold((0, 0), |(same, all), (a, b)| (same + usize::from(a == b), all + 1));
  all > 0 && same * 10 >= all * 8
}

fn list(v: &mut Visit) {
  let s = v.state();
  let (cx, cy, _, h) = canvas(&s);
  let area = (10, cy + 40, cx as u16 - 40, h - 80);
  v.user.click(page_row(&s, 0));
  v.idle();
  let look = |v: &Visit| lines(&v.user.see(&[area]), area.2);
  let turn = |user: &User, button: u8| {
    user.button(true, button);
    user.button(false, button);
  };
  // how far one turn of the wheel goes
  let before = look(v);
  v.user.watch(&[area], |user| turn(user, 5));
  let now = look(v);
  let step = (1..before.len() / 2).find(|by| moved(&before, &now, *by));
  let step = step.expect("a turn of the wheel moves the list");
  for button in [5, 4] {
    v.idle();
    let mut last = look(v);
    let work = v.user.work();
    let begin = Instant::now();
    let (mut sent, mut open, mut times, mut shown) = (0, Vec::new(), Vec::new(), Vec::new());
    let mut spent = 0.0;
    while sent < 60 || !open.is_empty() {
      if sent < 60 && begin.elapsed() >= FRAME / 2 * sent {
        open.push(Instant::now());
        turn(&v.user, button);
        sent += 1;
      }
      if let Some(at) = v.user.new_pixels() {
        let now = look(v);
        let (up, down) = if button == 5 { (&last, &now) } else { (&now, &last) };
        // as many turns as it moved by, with a row at the edge that came in
        let turns = (1..=open.len()).find(|n| n * step < now.len() && moved(up, down, n * step));
        let edge = if button == 5 {
          &now[now.len() - 40..]
        } else {
          &now[..40]
        };
        if let Some(turns) = turns.filter(|_| edge.iter().any(|line| line.1)) {
          times.extend(open.drain(..turns).map(|from| ms(from, at)));
          shown.push(at);
          spent = v.user.work() - work;
          last = now;
        }
      }
      assert!(
        begin.elapsed() < QUICK,
        "{} turns of the wheel are not shown",
        open.len()
      );
      std::thread::sleep(Duration::from_micros(200));
    }
    let sent = sent as usize;
    v.row("scrolling the list", "ms").add_stream(Stream {
      begin,
      sent,
      times,
      work: spent,
      shown,
    });
  }
  let mut rows = Vec::new();
  for i in 0..6 {
    let seen = v
      .user
      .watch(&[area], |user| user.key(if i % 2 == 0 { END } else { HOME }));
    v.add("jump to the end or the start of the list", seen.last());
    let now = look(v);
    let edges = [&now[..40], &now[now.len() - 40..]];
    assert!(edges.iter().all(|e| e.iter().any(|line| line.1)), "the list is full");
    rows.push(v.text("tree_cursor"));
  }
  let (end, home) = (&rows[0], &rows[1]);
  assert!(
    end != home && rows.chunks(2).all(|r| r == [end.clone(), home.clone()]),
    "{rows:?}"
  );
}

/// The bars, and a line across list, page and what is open at the right.
fn around(width: u32) -> [Area; 2] {
  [(0, 0, width as u16, 116), (0, 300, width as u16, 24)]
}

/// Opens the page with the strokes, if the notebook has one.
fn to_the_strokes(v: &mut Visit) {
  let s = v.state();
  if s["tree_rows"].as_u64() == Some(3) {
    v.user.click(page_row(&s, 1));
    v.idle();
    assert_eq!(v.text("page"), "Written");
  }
}

fn resize(v: &mut Visit) {
  to_the_strokes(v);
  let narrower: Vec<_> = WIDTHS.windows(2).map(|w| (w[0], w[1])).collect();
  let wider: Vec<_> = narrower.iter().rev().map(|&(a, b)| (b, a)).collect();
  let sweep = |v: &mut Visit, more: &str| {
    for (name, way) in [("narrower", &narrower), ("wider", &wider)].repeat(2) {
      for &(from, to) in way {
        let seen = v.user.watch(&around(to), |user| user.resize(to));
        let which = if CHANGES.iter().any(|&c| c == (from, to) || c == (to, from)) {
          format!("{from} to {to}")
        } else {
          "steps without a change".into()
        };
        v.add(&format!("{name}{more}: {which}"), seen.last());
      }
    }
  };
  sweep(v, "");
  for (from, to) in CHANGES.into_iter().flat_map(|(a, b)| [(a, b), (b, a)]) {
    v.user.resize(from);
    v.idle();
    let sync = centre(&v.state()["sync_button"]);
    v.user.point(sync);
    // the menu opens below its button, at the right
    v.user.watch(&[(from as i16 - 200, 90, 150, 60)], press);
    let seen = v.user.watch(&around(to), |user| user.resize(to));
    v.add(&format!("menu open: {from} to {to}"), seen.last());
    v.user.key(ESCAPE);
  }
  v.user.resize(WIDTH);
  v.idle();
  let gear = centre(&v.state()["settings_button"]);
  v.user.point(gear);
  v.user.watch(&[SETTINGS], press);
  assert_eq!(v.state()["settings_open"], true);
  sweep(v, ", settings open");
  assert_eq!(v.state()["settings_open"], true, "the settings stay open");
}

fn panels(v: &mut Visit) {
  let s = v.state();
  let (cx, cy, ..) = canvas(&s);
  let menu = [(WIDTH as i16 - 200, 90, 150, 60)];
  let escape = |user: &User| user.key(ESCAPE);
  // opens it five times, and it goes away again
  let opens = |v: &mut Visit, name: &str, at: (f32, f32), area: &[Area], open: fn(&User), close: &dyn Fn(&User)| {
    v.user.point(at);
    v.idle();
    let without = v.user.see(area);
    for _ in 0..5 {
      let seen = v.user.watch(area, open);
      v.add(&format!("open: {name}"), seen.first());
      assert_eq!(v.state()["settings_open"], name == "settings");
      v.user.watch(area, close);
      assert!(v.user.see(area) == without, "{name} is closed");
    }
  };
  let gear = centre(&s["settings_button"]);
  opens(v, "settings", gear, &[SETTINGS], press, &escape);
  opens(
    v,
    "menu of the sync button",
    centre(&s["sync_button"]),
    &menu,
    press,
    &escape,
  );
  let right = |user: &User| {
    user.button(true, 3);
    user.button(false, 3);
  };
  opens(v, "menu of the touch switch", TOUCH, &[TOUCH_MENU], right, &escape);
  v.user.point(centre(&s["sync_button"]));
  for _ in 0..5 {
    v.user.watch(&menu, press);
    let seen = v.user.watch(&[DETAILS], |user| user.key(ENTER));
    v.add("open: sync details, from its menu", seen.first());
    v.user.watch(&[DETAILS], escape);
  }
  let nav = centre(&s["nav_button"]);
  v.user.point(nav);
  let list = [(10, cy + 10, cx as u16 - 40, 200)];
  v.user.watch(&list, press);
  opens(v, "page list", nav, &list, press, &press);
}

fn pen_samples(v: &mut Visit) {
  const SAMPLES: usize = 120;
  const WIDTH: usize = 560;
  // The line ends a little short of the newest sample. So the last one goes on this far, and it is there with the first
  // new ink further than `REACH` from the sample before: only the last one can bring ink there.
  const JUMP: usize = 44;
  const REACH: usize = 12;
  to_the_strokes(v);
  let s = v.state();
  let (cx, cy, ..) = canvas(&s);
  for k in 0..4 {
    let (x, y) = (f32::from(cx) + 200.0, f32::from(cy) + 150.0 + 60.0 * k as f32);
    let place = |i: usize| (x + 4.0 * i as f32, (y + 12.0 * (i as f32 / 5.0).sin()).round());
    v.user.point(place(0));
    v.user.button(true, 1);
    v.user.point(place(1));
    v.user.calm();
    let area = [(x as i16, y as i16 - 16, WIDTH as u16, 32)];
    // the darkest pixel at the place of a sample or beside it
    let ink = |pixels: &[u8], i: usize| {
      let (px, py) = place(i);
      let (px, py) = ((px - x) as usize, (py - (y - 16.0)) as usize);
      let around = (py - 1..=py + 1).flat_map(|y| (px - 1..=px + 1).map(move |x| (y * WIDTH + x) * 4));
      around.map(|p| pixels[p]).min().unwrap()
    };
    let before = v.user.see(&area);
    let mut last = before.clone();
    let empty = |px: usize, py: usize| before[(py * WIDTH + px) * 4] > 200;
    // the last sample goes where most of its line lies on empty paper, the same way in each run of a notebook
    let (from, middle) = ((place(SAMPLES).0 - x) as usize, (place(SAMPLES).1 - y) as i32 + 16);
    let end = from + REACH..from + JUMP;
    let paper = |to: i32| {
      let at = |px: usize| middle + (to - middle) * (px - from) as i32 / JUMP as i32;
      // the line is a curve and ends a little short of the sample
      let clear = |px: &usize| (at(*px) - 2..=at(*px) + 2).all(|py| empty(*px, py as usize));
      (end.start..end.end - 8).filter(clear).count()
    };
    let to = (3..29).max_by_key(|to| (paper(*to), -(to - middle).abs())).unwrap();
    assert!(paper(to) >= 6, "no empty paper where the stroke ends");
    let tip = (x + end.end as f32, y + (to - 16) as f32);
    let at_end = |now: &[u8]| {
      let mut lines = before.chunks(WIDTH * 4).zip(now.chunks(WIDTH * 4));
      lines.any(|(a, b)| a[end.start * 4..end.end * 4] != b[end.start * 4..end.end * 4])
    };
    let work = v.user.work();
    let mut spent = 0.0;
    let begin = Instant::now();
    let (mut sent, mut open, mut times, mut shown) = (0, Vec::new(), Vec::new(), Vec::new());
    // 120 samples a second, as from a pen
    while sent < SAMPLES || !open.is_empty() {
      if sent < SAMPLES && begin.elapsed() >= FRAME / 2 * sent as u32 {
        sent += 1;
        let i = sent + 1;
        // ink over ink cannot be seen
        if sent == SAMPLES || ink(&before, i) > 200 {
          open.push((i, Instant::now()));
        }
        v.user.point(if sent == SAMPLES { tip } else { place(i) });
      }
      if let Some(at) = v.user.new_pixels() {
        let ran = v.user.work() - work;
        let now = v.user.see(&area);
        // a sample is there when the ink has reached its place
        let (there, rest): (Vec<_>, Vec<_>) = open
          .drain(..)
          .partition(|&(i, _)| if i > SAMPLES { at_end(&now) } else { ink(&now, i) < 128 });
        open = rest;
        times.extend(there.iter().map(|(_, from)| ms(*from, at)));
        // only ink changes here, also where a sample does not count
        if now != last {
          last = now;
          shown.push(at);
          spent = ran;
        }
      }
      assert!(begin.elapsed() < QUICK, "{} samples are not shown", open.len());
      std::thread::sleep(Duration::from_micros(200));
    }
    let lifted = v.user.lift();
    assert!(times.len() >= 40, "only {} samples can be seen", times.len());
    // the first stroke starts a layer
    if k > 0 {
      v.add("the pen is lifted", lifted);
      v.row("a sample of the pen", "ms").add_stream(Stream {
        begin,
        sent,
        times,
        work: spent,
        shown,
      });
    }
  }
  // the pen rests before the lift, so a stroke is a held shape: one undo gives the ink back, one more removes it
  for strokes in [4, 1, 1, 1, 1, 1] {
    for _ in 0..2 * strokes {
      v.user.undo();
      v.idle();
    }
    let (x, y) = (f32::from(cx) + 200.0, f32::from(cy) + 400.0);
    v.user.point((x, y));
    v.user.button(true, 1);
    for i in 1..=10 {
      v.user.point((x + 10.0 * i as f32, y + 2.0 * i as f32));
    }
    let lifted = v.user.lift();
    v.add("the pen is lifted, the first stroke to undo", lifted);
  }
}

fn memory(v: &mut Visit) {
  let add = |v: &mut Visit, scenario: &str, key: &str| {
    let text = std::fs::read_to_string(format!("/proc/{}/status", v.app.child.id())).unwrap();
    let line = text.lines().find_map(|l| l.strip_prefix(key)).unwrap();
    let kb = line.trim().trim_end_matches(" kB").parse::<f64>().unwrap();
    v.row(scenario, "MB").values.push(kb * 1024.0 / 1e6);
  };
  add(v, "whole program, notebook open, at rest", "VmRSS:");
  let s = v.state();
  v.user.click(page_row(&s, 0));
  for sym in [END, HOME, END, HOME] {
    v.user.key(sym);
    v.idle();
  }
  let above = if small(&s) { 1 } else { 2 };
  for n in 0..10.min(s["tree_rows"].as_u64().unwrap() - above) {
    v.user.click(page_row(&s, n));
    v.idle();
  }
  add(v, "whole program, after the walk", "VmRSS:");
  add(v, "whole program, most since its start", "VmHWM:");
}

/// The app in `OXNOTE_APP`, the notebook in `MEASURE_NOTEBOOK` and the groups in `MEASURE_GROUPS`; writes the rows as JSON
/// to `MEASURE_OUT`. The group `facts` says what draws. `web/test/measure.js desktop` calls it.
#[test]
#[ignore = "takes times: run by web/test/measure.js"]
fn interface_times() {
  let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name}: see web/test/measure.js"));
  let (source, groups, out) = (var("MEASURE_NOTEBOOK"), var("MEASURE_GROUPS"), var("MEASURE_OUT"));
  let source = Path::new(&source);
  let mut rows = Vec::new();
  for group in groups.split(',') {
    let dir = TempDir::new("times");
    if group == "start" {
      start(&dir, source, &mut rows);
      continue;
    }
    // the app writes to it
    let notebook = dir.join(source.file_name().unwrap());
    copy(source, &notebook);
    let had = strokes(&notebook);
    let (name, run): (_, fn(&mut Visit)) = match group {
      "page" => ("page", page),
      "list" => ("list", list),
      "resize" => ("resize", resize),
      "panels" => ("panels", panels),
      "pen" => ("pen", pen_samples),
      "memory" => ("memory", memory),
      "facts" => ("facts", |_| {}),
      other => panic!("no group {other}"),
    };
    // with the input of a pen there is a switch for touch
    let env: &[_] = if name == "panels" {
      &[("OXNOTE_PEN_INPUT", "1")]
    } else {
      &[]
    };
    let mut v = opened(name, &dir, &notebook, env);
    if name == "facts" {
      let software = v.c.ok(json!({"cmd": "stats"}))["software_adapter"].clone();
      std::fs::write(&out, json!({"software": software.as_bool().unwrap()}).to_string()).unwrap();
      return stop(v.app, v.c);
    }
    run(&mut v);
    rows.append(&mut v.rows);
    stop(v.app, v.c);
    if group == "pen" {
      assert_eq!(strokes(&notebook), had + 1, "each stroke but the last was undone");
    }
  }
  let rows = rows.iter().map(|r| {
    let mut row = json!({"group": r.group, "scenario": r.scenario, "unit": r.unit, "values": r.values});
    if !r.works.is_empty() {
      row["work"] = json!(r.works.iter().sum::<f64>() / r.works.len() as f64);
    }
    if let Some(frames) = r.frames {
      row["frames"] = json!(frames);
      row["sent"] = json!(r.sent);
    }
    row
  });
  std::fs::write(out, Value::Array(rows.collect()).to_string()).unwrap();
}

fn copy(from: &Path, to: &Path) {
  std::fs::create_dir_all(to).unwrap();
  for entry in std::fs::read_dir(from).unwrap() {
    let entry = entry.unwrap();
    let to = to.join(entry.file_name());
    if entry.path().is_dir() {
      copy(&entry.path(), &to);
    } else {
      std::fs::copy(entry.path(), to).unwrap();
    }
  }
}

#[test]
fn the_work_of_a_stream_is_that_of_all_inputs() {
  let begin = Instant::now();
  for visible in [119, 40] {
    let mut row = Row::new("pen", "a sample", "ms");
    row.add_stream(Stream {
      begin,
      sent: 120,
      times: vec![10.0; visible],
      work: 120.0,
      shown: vec![begin + FRAME],
    });
    assert_eq!((row.works[0], row.values.len(), row.sent), (1.0, visible, 120));
  }
}
