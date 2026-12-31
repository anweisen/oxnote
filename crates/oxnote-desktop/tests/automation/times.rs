//! One visit of `web/test/measure.js desktop` to the app: an app of its own, one notebook, some groups of scenarios. What
//! starts and ends each time is written down in `docs/research/interface-baseline.md`; change both together.
//!
//! The app is the shipped one and is measured from outside, as a user meets it: keys, buttons and the pointer come through
//! the X server, and a time ends when the server has new pixels of the window that show the result. The automation channel
//! only says where the controls are, never within a time.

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
/// Where the settings open, at the right of a window of `WIDTH`.
const SETTINGS: Area = (1040, 250, 200, 300);
const ESCAPE: u32 = 0xff1b;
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
}

/// The pixels of an area at the times they were new.
struct Seen {
  before: Vec<u8>,
  after: Vec<(Instant, Vec<u8>)>,
}

impl Seen {
  /// When it looked different for the first time.
  fn first(&self) -> Instant {
    let new = self.after.iter().find(|(_, now)| *now != self.before);
    new.expect("something changes").0
  }

  /// When it looked as it did in the end.
  fn last(&self) -> Instant {
    let (_, end) = self.after.last().expect("something changes");
    assert!(*end != self.before, "something changes");
    let settled = self.after.iter().rposition(|(_, now)| now != end).map_or(0, |i| i + 1);
    self.after[settled].0
  }
}

impl User {
  /// Waits for the window of the app, which is the only one on its display.
  fn meet() -> User {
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

  fn see(&self, (x, y, w, h): Area) -> Vec<u8> {
    let image = self.x.get_image(ImageFormat::Z_PIXMAP, self.window, x, y, w, h, !0);
    // a part of the area is outside while the window gets smaller
    image.unwrap().reply().map(|i| i.data).unwrap_or_default()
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

  /// Until there are no new pixels for a while; then up to one frame on.
  fn calm(&mut self) {
    let started = Instant::now();
    let mut last = Instant::now();
    while last.elapsed() < CALM {
      if self.new_pixels().is_some() {
        last = Instant::now();
      }
      assert!(started.elapsed() < QUICK, "the window never rests");
      std::thread::sleep(Duration::from_micros(500));
    }
    self.phase = (self.phase + 0.618) % 1.0;
    std::thread::sleep(FRAME.mul_f32(self.phase));
  }

  /// What `area` shows from `act` on until the window rests.
  fn watch(&mut self, area: Area, act: impl FnOnce(&User)) -> (Instant, Seen) {
    let before = self.see(area);
    let start = Instant::now();
    act(self);
    let mut after: Vec<(Instant, Vec<u8>)> = Vec::new();
    let mut last = start;
    loop {
      if let Some(at) = self.new_pixels() {
        last = at;
        let now = self.see(area);
        if !now.is_empty() {
          after.push((at, now));
        }
      }
      let changed = after.iter().any(|(_, now)| *now != before);
      if changed && last.elapsed() > CALM {
        break;
      }
      assert!(start.elapsed() < QUICK, "nothing changes in {area:?}");
      std::thread::sleep(Duration::from_micros(200));
    }
    (start, Seen { before, after })
  }

  fn click(&self, at: (f32, f32)) {
    self.point(at);
    self.button(true, 1);
    self.button(false, 1);
  }

  fn resize(&self, width: u32) {
    let size = ConfigureWindowAux::new().width(width).height(HEIGHT);
    self.x.configure_window(self.window, &size).unwrap();
    self.x.flush().unwrap();
  }
}

/// Values of one scenario, `work`: time of the app's main thread per action, `frames`: pictures a display of 60 Hz did
/// not get, and how many it had room for.
struct Row {
  group: &'static str,
  scenario: String,
  unit: &'static str,
  values: Vec<f64>,
  work: Option<f64>,
  frames: Option<(usize, usize)>,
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

fn missed(shown: &[Instant]) -> (usize, usize) {
  let gaps = shown
    .windows(2)
    .map(|w| ms(w[0], w[1]) / (FRAME.as_secs_f64() * 1000.0));
  let missed = gaps.map(|n| (n.round() as usize).saturating_sub(1)).sum();
  (missed, missed + shown.len())
}

impl Visit {
  fn add(&mut self, scenario: impl Into<String>, values: Vec<f64>, work: Option<f64>) {
    self.rows.push(Row {
      group: self.group,
      scenario: scenario.into(),
      unit: "ms",
      values,
      work,
      frames: None,
    });
  }

  /// Milliseconds the app's main thread ran until now.
  fn work(&self) -> f64 {
    let pid = self.app.child.id();
    let text = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/schedstat")).unwrap();
    text.split(' ').next().unwrap().parse::<f64>().unwrap() / 1e6
  }

  fn state(&mut self) -> Value {
    state(&mut self.c)
  }

  fn page(&mut self) -> String {
    self.state()["page"].as_str().unwrap_or_default().to_string()
  }

  /// Every number is the time from `act` to the first or to the final picture of `area`.
  fn one(&mut self, area: Area, act: impl FnOnce(&User)) -> (f64, f64, f64) {
    self.user.calm();
    let work = self.work();
    let (start, seen) = self.user.watch(area, act);
    (ms(start, seen.first()), ms(start, seen.last()), self.work() - work)
  }
}

/// The middle of the row of a page, counted from the first, which lies below its section and the group of that.
fn page_row(state: &Value, n: u64) -> (f32, f32) {
  let above = if state["tree_rows"].as_u64() < Some(10) { 1 } else { 2 };
  (100.0, f32::from(canvas(state).1) + 49.0 + 32.0 * (above + n) as f32)
}

fn canvas(state: &Value) -> Area {
  let v = |i: usize| state["canvas"][i].as_f64().unwrap();
  (v(0) as i16, v(1) as i16, v(2) as u16, v(3) as u16)
}

fn mean(work: &[f64]) -> Option<f64> {
  Some(work.iter().sum::<f64>() / work.len() as f64)
}

fn open(dir: &Path, notebook: &Path) -> (App, Instant) {
  let started = Instant::now();
  let app = App::start_env(dir, &["--readback", notebook.to_str().unwrap()], &[]);
  (app, started)
}

fn connect(app: &mut App) -> Client {
  let (port, token) = app.info();
  let mut c = Client::connect(port, ANSWER).unwrap();
  c.ok(json!({"token": token}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  c
}

/// Cold: with empty folders for settings and caches. Warm: with those of the start before.
fn start(notebook: &Path, gear: (f32, f32)) -> Vec<Row> {
  let dir = TempDir::new("times-start");
  let mut rows = Vec::new();
  for kind in ["cold", "warm"] {
    let (mut app, started) = open(&dir, notebook);
    let mut user = User::meet();
    let bar = (0, 0, 600, 36);
    let plain = |pixels: &[u8]| pixels.chunks(4).all(|p| p[..3] == pixels[..3]);
    // the bar is there when it has more than one colour
    let first = loop {
      let at = user.new_pixels().unwrap_or_else(Instant::now);
      let now = user.see(bar);
      if !now.is_empty() && !plain(&now) {
        break at;
      }
      assert!(started.elapsed() < START, "no picture");
      std::thread::sleep(Duration::from_micros(500));
    };
    // a press in each frame until the settings open
    let before = user.see(SETTINGS);
    let mut press = Instant::now() - FRAME;
    let answers = loop {
      if press.elapsed() >= FRAME * 4 {
        press = Instant::now();
        user.click(gear);
      }
      if let Some(at) = user.new_pixels() {
        let now = user.see(SETTINGS);
        let edges = now.chunks(4).zip(before.chunks(4)).filter(|(a, b)| a != b).count();
        if edges * 4 > before.len() / 4 * 3 {
          break at;
        }
      }
      assert!(started.elapsed() < START, "no control answers");
      std::thread::sleep(Duration::from_micros(500));
    };
    let c = connect(&mut app);
    user.calm();
    let mut visit = Visit {
      app,
      c,
      user,
      group: "start",
      rows: Vec::new(),
    };
    if visit.state()["settings_open"] == true {
      visit.user.key(ESCAPE);
    }
    visit.add(format!("start: first picture, {kind}"), vec![ms(started, first)], None);
    visit.add(
      format!("start: first control that answers, {kind}"),
      vec![ms(started, answers)],
      None,
    );
    for (n, name) in ["first", "next"].into_iter().enumerate() {
      let (x, y, ..) = canvas(&visit.state());
      let at = (f32::from(x) + 300.0, f32::from(y) + 200.0 + 40.0 * n as f32);
      visit.user.point(at);
      let area = (at.0 as i16 + 4, at.1 as i16 - 6, 12, 12);
      let (time, ..) = visit.one(area, |user| {
        user.button(true, 1);
        user.point((at.0 + 14.0, at.1));
      });
      visit.user.button(false, 1);
      visit.add(format!("first point of the {name} stroke, {kind}"), vec![time], None);
    }
    visit.c.ok(json!({"cmd": "wait_idle"}));
    rows.append(&mut visit.rows);
    stop(visit.app, visit.c);
  }
  // when the notebook is there, in a start that nobody presses anything in
  let dir = TempDir::new("times-open");
  for kind in ["cold", "warm"] {
    let (mut app, started) = open(&dir, notebook);
    let mut user = User::meet();
    let mut seen = Seen {
      before: Vec::new(),
      after: Vec::new(),
    };
    let mut last = Instant::now();
    while last.elapsed() < CALM * 4 || seen.after.is_empty() {
      if let Some(at) = user.new_pixels() {
        last = at;
        seen.after.push((at, user.see((0, 40, 900, 500))));
      }
      std::thread::sleep(Duration::from_micros(500));
    }
    user.calm();
    let c = connect(&mut app);
    rows.push(Row {
      group: "start",
      scenario: format!("start with a notebook: its page and list are there, {kind}"),
      unit: "ms",
      values: vec![ms(started, seen.last())],
      work: None,
      frames: None,
    });
    stop(app, c);
  }
  rows
}

fn page(v: &mut Visit) {
  let s = v.state();
  let (cx, cy, ..) = canvas(&s);
  let ink = s["tree_rows"].as_u64() < Some(10);
  let mut found = Vec::new();
  for n in 0..2 {
    let at = page_row(&s, n);
    v.user.click(at);
    v.user.calm();
    v.c.ok(json!({"cmd": "wait_idle"}));
    found.push((v.page(), at));
  }
  assert_ne!(found[0].0, found[1].0, "two pages in the list");
  let title = (cx + 20, cy + 10, 500, 120);
  let mut times: HashMap<&str, [Vec<f64>; 3]> = HashMap::new();
  for i in 0..if ink { 6 } else { 10 } {
    let (name, at) = found[i % 2].clone();
    let what = match (ink, name.as_str()) {
      (false, _) => "change of page",
      (true, "Written") => "to the page with 20,000 strokes",
      _ => "to an empty page",
    };
    let area = if ink { (cx + 20, cy + 10, 700, 500) } else { title };
    v.user.point(at);
    let (first, whole, work) = v.one(area, |user| {
      user.button(true, 1);
      user.button(false, 1);
    });
    assert_eq!(v.page(), name, "the page is open");
    let t = times.entry(what).or_default();
    t[0].push(first);
    t[1].push(whole);
    t[2].push(work);
  }
  for (what, [first, whole, work]) in times {
    v.add(format!("{what}: first picture"), first, mean(&work));
    if what.contains("strokes") {
      v.add(format!("{what}: nothing left to do"), whole, None);
    }
  }
}

fn list(v: &mut Visit) {
  let (cx, cy, _, h) = canvas(&v.state());
  let area = (10, cy + 40, cx as u16 - 40, h - 80);
  let row = page_row(&v.state(), 0);
  v.user.click(row);
  v.user.calm();
  let work = v.work();
  let (mut open, mut times, mut shown) = (Vec::new(), Vec::new(), Vec::new());
  let mut before = v.user.see(area);
  let begin = Instant::now();
  let mut sent = 0;
  // a turn of the wheel in each frame, back not as far as down: at the top nothing would move
  while sent < 50 || !open.is_empty() {
    if sent < 50 && begin.elapsed() >= FRAME * sent {
      let button = if sent < 30 { 5 } else { 4 };
      open.push(Instant::now());
      v.user.button(true, button);
      v.user.button(false, button);
      sent += 1;
    }
    if let Some(at) = v.user.new_pixels() {
      let now = v.user.see(area);
      if now != before {
        before = now;
        shown.push(at);
        times.extend(open.drain(..).filter(|from| *from < at).map(|from| ms(from, at)));
      }
    }
    assert!(begin.elapsed() < QUICK, "the list scrolls");
    std::thread::sleep(Duration::from_micros(200));
  }
  let work = (v.work() - work) / 50.0;
  v.add("scrolling the list", times, Some(work));
  v.rows.last_mut().unwrap().frames = Some(missed(&shown));
  let (mut times, mut works) = (Vec::new(), Vec::new());
  for i in 0..6 {
    let (_, last, work) = v.one(area, |user| user.key(if i % 2 == 0 { END } else { HOME }));
    times.push(last);
    works.push(work);
  }
  v.add("jump to the end or the start of the list", times, mean(&works));
}

fn resize(v: &mut Visit) {
  // everything at the right edge follows from the width, the bars and the canvas alike
  let edge = |width: u32| (width as i16 - 80, 0, 80, 600);
  let both = |v: &mut Visit, name: &str| {
    let sweep = |v: &mut Visit, widths: Vec<u32>, what: &str| {
      let (mut times, mut works) = (Vec::new(), Vec::new());
      for width in widths {
        let (_, last, work) = v.one(edge(width), |user| user.resize(width));
        times.push(last);
        works.push(work);
      }
      v.add(format!("{what}{name}"), times, mean(&works));
    };
    let steps: Vec<u32> = (0..=17).map(|i| WIDTH - 40 * i).collect();
    sweep(v, steps[1..].to_vec(), "narrower");
    sweep(v, steps.into_iter().rev().skip(1).collect(), "wider");
  };
  both(v, "");
  let at = centre(&v.state()["settings_button"]);
  v.user.click(at);
  v.user.calm();
  assert_eq!(v.state()["settings_open"], true);
  both(v, ", settings open");
  assert_eq!(v.state()["settings_open"], true, "the settings stay open");
  v.user.key(ESCAPE);
  let (mut times, mut works) = (Vec::new(), Vec::new());
  for (from, to) in [
    (1060, 1040),
    (1040, 1060),
    (1150, 1130),
    (1130, 1150),
    (630, 600),
    (600, 630),
  ] {
    v.user.resize(from);
    v.user.calm();
    let at = centre(&v.state()["sync_button"]);
    v.user.click(at);
    let (_, last, work) = v.one(edge(to), |user| user.resize(to));
    times.push(last);
    works.push(work);
    v.user.key(ESCAPE);
    v.user.calm();
  }
  v.add("over a change of the layout, menu open", times, mean(&works));
  v.user.resize(WIDTH);
  v.user.calm();
}

fn panels(v: &mut Visit) {
  let s = v.state();
  let (cx, cy, ..) = canvas(&s);
  let sync = centre(&s["sync_button"]);
  let panels = [
    ("settings", centre(&s["settings_button"]), SETTINGS),
    (
      "menu of the sync button",
      sync,
      (sync.0 as i16 - 60, cy.max(sync.1 as i16 + 30), 100, 60),
    ),
    (
      "page list",
      centre(&s["nav_button"]),
      (10, cy + 10, cx as u16 - 40, 200),
    ),
  ];
  for (name, at, area) in panels {
    let (mut times, mut works) = (Vec::new(), Vec::new());
    v.user.point(at);
    for _ in 0..5 {
      let press = |user: &User| {
        user.button(true, 1);
        user.button(false, 1);
      };
      if name == "page list" {
        v.one(area, press);
      }
      let (first, _, work) = v.one(area, press);
      times.push(first);
      works.push(work);
      if name != "page list" {
        v.one(area, |user| user.key(ESCAPE));
      }
    }
    v.add(format!("open: {name}"), times, mean(&works));
  }
}

fn pen_samples(v: &mut Visit) {
  let s = v.state();
  if s["tree_rows"].as_u64() == Some(3) {
    // the page with the strokes
    v.user.click(page_row(&s, 1));
    v.user.calm();
    v.c.ok(json!({"cmd": "wait_idle"}));
    assert_eq!(v.page(), "Written");
  }
  let (cx, cy, ..) = canvas(&s);
  for k in 0..4 {
    let (x, y) = (f32::from(cx) + 200.0, f32::from(cy) + 150.0 + 60.0 * k as f32);
    let place = |i: usize| (x + 4.0 * i as f32, (y + 12.0 * (i as f32 / 5.0).sin()).round());
    v.user.point(place(0));
    v.user.button(true, 1);
    v.user.point(place(1));
    v.user.calm();
    let area = (x as i16, y as i16 - 16, 500, 32);
    let pixel = |i: usize| {
      let (px, py) = place(i);
      ((py - (y - 16.0)) as usize * 500 + (px - x) as usize) * 4
    };
    let before = v.user.see(area);
    let work = v.work();
    let begin = Instant::now();
    let (mut sent, mut open, mut times, mut shown) = (0, Vec::new(), Vec::new(), Vec::new());
    // 120 samples a second, as from a pen
    while sent < 120 || !open.is_empty() {
      if sent < 120 && begin.elapsed() >= FRAME / 2 * sent as u32 {
        sent += 1;
        // ink over ink cannot be seen
        if before[pixel((sent + 1).min(120))] > 128 {
          open.push((sent + 1, Instant::now()));
        }
        v.user.point(place(sent + 1));
      }
      if let Some(at) = v.user.new_pixels() {
        let now = v.user.see(area);
        shown.push(at);
        // a sample is there when the ink has reached its place; the last one lies at the end of the line
        open.retain(|&(i, from)| {
          let p = pixel(i.min(120));
          let there = now[p..p + 3] != before[p..p + 3];
          if there {
            times.push(ms(from, at));
          }
          !there
        });
      }
      assert!(begin.elapsed() < QUICK, "{} samples are not shown", open.len());
      std::thread::sleep(Duration::from_micros(200));
    }
    let work = (v.work() - work) / 120.0;
    v.user.button(false, 1);
    // the first stroke starts a layer
    if k > 0 {
      v.add("a sample of the pen", times, Some(work));
      v.rows.last_mut().unwrap().frames = Some(missed(&shown));
    }
  }
}

fn memory(v: &mut Visit) {
  let read = |v: &Visit, key: &str| {
    let text = std::fs::read_to_string(format!("/proc/{}/status", v.app.child.id())).unwrap();
    let line = text.lines().find_map(|l| l.strip_prefix(key)).unwrap();
    line.trim().trim_end_matches(" kB").parse::<f64>().unwrap() * 1024.0 / 1e6
  };
  let add = |v: &mut Visit, scenario: &str, key: &str| {
    let value = read(v, key);
    v.rows.push(Row {
      group: "memory",
      scenario: scenario.into(),
      unit: "MB",
      values: vec![value],
      work: None,
      frames: None,
    });
  };
  add(v, "whole app, notebook open, at rest", "VmRSS:");
  let s = v.state();
  for n in 0..10.min(s["tree_rows"].as_u64().unwrap() - 1) {
    v.user.click(page_row(&s, n));
    v.user.calm();
  }
  for sym in [END, HOME, END, HOME] {
    v.user.key(sym);
    v.user.calm();
  }
  v.c.ok(json!({"cmd": "wait_idle"}));
  add(v, "whole app, after the walk", "VmRSS:");
  add(v, "whole app, at most", "VmHWM:");
}

/// The app in `OXNOTE_APP`, the notebook in `MEASURE_NOTEBOOK` and the groups in `MEASURE_GROUPS`; adds a line of JSON per
/// scenario to `MEASURE_OUT`. `web/test/measure.js desktop` calls it.
#[test]
#[ignore = "takes times: run by web/test/measure.js"]
fn interface_times() {
  let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name}: see web/test/measure.js"));
  let (source, groups, out) = (var("MEASURE_NOTEBOOK"), var("MEASURE_GROUPS"), var("MEASURE_OUT"));
  let dir = TempDir::new("times");
  // the app writes to it
  let notebook = dir.join(Path::new(&source).file_name().unwrap());
  copy(Path::new(&source), &notebook);
  let mut app = open(&dir, &notebook).0;
  let c = connect(&mut app);
  let user = User::meet();
  user.x.set_input_focus(InputFocus::PARENT, user.window, 0u32).unwrap();
  user.resize(WIDTH);
  let mut v = Visit {
    app,
    c,
    user,
    group: "",
    rows: Vec::new(),
  };
  v.user.calm();
  let gear = centre(&v.state()["settings_button"]);
  type Group = (&'static str, fn(&mut Visit));
  let all: [Group; 6] = [
    ("memory", memory),
    ("page", page),
    ("list", list),
    ("resize", resize),
    ("panels", panels),
    ("pen", pen_samples),
  ];
  for (name, run) in all {
    if groups.split(',').any(|g| g == name) {
      v.group = name;
      run(&mut v);
    }
  }
  let mut rows = std::mem::take(&mut v.rows);
  stop(v.app, v.c);
  if groups.split(',').any(|g| g == "start") {
    rows.extend(start(&notebook, gear));
  }
  let mut file = std::fs::File::create(out).unwrap();
  for r in rows {
    let line = json!({"group": r.group, "scenario": r.scenario, "unit": r.unit, "values": r.values, "work": r.work,
      "frames": r.frames});
    writeln!(file, "{line}").unwrap();
  }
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
