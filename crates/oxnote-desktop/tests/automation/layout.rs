//! The layout of the desktop, read from the running app at every size of `oxnote-editor/contracts/layout.json`. The rules
//! are those of `web/test/layout.js`, in the same words. Linux with X11 only: there CI runs it, and there the pixels of
//! the window can be read.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use oxnote_core::synthetic::{Hard, hard_notebook};
use x11rb::connection::Connection;
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, ImageFormat, Window};
use x11rb::rust_connection::RustConnection;

use super::*;

const STATES: [&str; 9] = [
  "plain",
  "list",
  "settings",
  "menu",
  "sync",
  "menu-seen",
  "sync-seen",
  "more",
  "notice",
];

/// The window as it is seen, also where it is larger than the screen.
struct Picture {
  x11: RustConnection,
  window: Window,
}

impl Picture {
  fn of(app: &App) -> Self {
    let (x11, screen) = x11rb::connect(None).expect("the layout is read from the pixels of X11: run it under xvfb-run");
    let root = x11.setup().roots[screen].root;
    let pid = x11.intern_atom(false, b"_NET_WM_PID").unwrap().reply().unwrap().atom;
    let windows = x11.query_tree(root).unwrap().reply().unwrap().children;
    let owner = |w: Window| {
      let id = x11
        .get_property(false, w, pid, AtomEnum::CARDINAL, 0, 1)
        .unwrap()
        .reply()
        .ok()?;
      id.value32()?.next()
    };
    let window = windows.into_iter().find(|w| owner(*w) == Some(app.child.id()));
    let window =
      window.expect("no window of the app; a window manager puts it into another one: run it under xvfb-run");
    x11.composite_query_version(0, 4).unwrap().reply().unwrap();
    x11
      .composite_redirect_window(window, Redirect::AUTOMATIC)
      .unwrap()
      .check()
      .unwrap();
    Self { x11, window }
  }

  /// The pixels once those of the frame `layout` are there.
  fn show(&self, layout: &Value) -> Pixels {
    let start = Instant::now();
    let scale = layout["scale"].as_f64().unwrap();
    loop {
      let size = self.x11.get_geometry(self.window).unwrap().reply().unwrap();
      let pixmap = self.x11.generate_id().unwrap();
      self.x11.composite_name_window_pixmap(self.window, pixmap).unwrap();
      let read = |width, height| {
        let image = self
          .x11
          .get_image(ImageFormat::Z_PIXMAP, pixmap, 0, 0, width, height, !0);
        let bgrx = image.unwrap().reply().ok()?.data;
        let width = width.into();
        let pixels = Pixels { width, scale, bgrx };
        pixels.is([1.0, 1.0], &layout["corner"]).then_some(pixels)
      };
      // the corner alone first, as it often is of the frame before
      let pixels = read(8, 8).and_then(|_| read(size.width, size.height));
      self.x11.free_pixmap(pixmap).unwrap();
      if let Some(pixels) = pixels {
        return pixels;
      }
      assert!(
        start.elapsed() < QUICK,
        "the window does not show the frame {}",
        layout["corner"]
      );
    }
  }
}

struct Pixels {
  width: usize,
  scale: f64,
  bgrx: Vec<u8>,
}

impl Pixels {
  /// Whether the pixel at a point of the window has the colour of a mark.
  fn is(&self, [x, y]: [f64; 2], mark: &Value) -> bool {
    let [x, y] = [x, y].map(|v| (v * self.scale) as usize);
    let at = 4 * (y * self.width + x);
    let Some(bgr) = self.bgrx.get(at..at + 3).filter(|_| x < self.width) else {
      return false;
    };
    let rgb = [2, 1, 0].map(|i| f64::from(bgr[i]));
    let mark = [0, 1, 2].map(|i| mark[i].as_f64().unwrap());
    let is = |light: f64| (0..3).all(|i| (rgb[i] - mark[i] * light).abs() <= 2.0);
    // the shadow of a menu beside it covers nothing
    is(1.0) || is((rgb.iter().sum::<f64>() / mark.iter().sum::<f64>()).clamp(0.75, 1.0))
  }
}

fn fixture(dir: &Path, kind: Hard) -> PathBuf {
  let book = hard_notebook(kind);
  let path = dir.join("layout.oxnote");
  let mut store = Store::create(FsStorage::new(&path), book.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(book), 0).unwrap();
  path
}

/// The layout once it is drawn in this size, or in the one that the system gives the window instead.
fn drawn(c: &mut Client, size: [u32; 2]) -> Value {
  let start = Instant::now();
  loop {
    let v = c.ok(json!({"cmd": "read_layout"}));
    let fits = |i: usize| (v["size"][i].as_f64().unwrap() - f64::from(size[i])).abs() < 1.0;
    let ready = !v["size"].is_null();
    if ready && (fits(0) && fits(1) || start.elapsed() > QUICK / 2) {
      return v;
    }
    assert!(start.elapsed() < QUICK, "{size:?}: {v}");
  }
}

fn within([x, y, w, h]: [f64; 4], [a, b, width, height]: [f64; 4]) -> bool {
  x >= a - 0.5 && y >= b - 0.5 && x + w <= a + width + 0.5 && y + h <= b + height + 0.5
}

fn controls(frame: &Value) -> &Vec<Value> {
  frame["controls"].as_array().unwrap()
}

fn has(frame: &Value, key: &str) -> bool {
  controls(frame).iter().any(|v| v["key"] == key)
}

/// The first control in the row of tools.
const STRIP: &str = "t-hand:";
/// All that are in it.
const TOOLS: [&str; 10] = [
  "hand", "pen", "pencil", "marker", "eraser", "lasso", "text", "touch", "color", "width",
];

const MESSAGES: [&str; 3] = ["give-up", "dismiss-failure", "dismiss-notice"];

/// Shows all messages that there are below the page. That the app cannot close is held: it takes that back once it sees
/// that nothing waits to be written.
fn show_messages(c: &mut Client, size: [u32; 2]) -> Value {
  let start = Instant::now();
  loop {
    let all = [
      json!({"cmd": "notice", "message": "A message"}),
      json!({"cmd": "notice", "message": "A message", "close": true, "hold": true}),
      json!({"cmd": "refreshed", "error": "A message"}),
      json!({"cmd": "layout_again"}),
    ];
    c.ok(json!({"cmd": "several", "requests": all}));
    let frame = drawn(c, size);
    if MESSAGES
      .iter()
      .all(|key| controls(&frame).iter().any(|v| v["key"] == *key))
    {
      return frame;
    }
    assert!(start.elapsed() < QUICK, "not all messages: {frame}");
  }
}

fn dismiss_messages(c: &mut Client) {
  c.ok(json!({"cmd": "refreshed", "error": null}));
  // a failure goes only when it is dismissed
  c.ok(json!({"cmd": "tab_to", "key": "dismiss-failure"}));
  c.ok(json!({"cmd": "key", "keys": "enter"}));
  c.ok(json!({"cmd": "key_up", "keys": "enter"}));
  c.ok(json!({"cmd": "tab_to", "key": "page"}));
  c.ok(json!({"cmd": "notice", "message": null}));
  c.ok(json!({"cmd": "notice", "message": null, "close": true}));
}

fn profile_scale(profile: &str) -> f64 {
  match profile {
    "text-125" => 1.25,
    "text-150" => 1.5,
    "double" => 2.0,
    _ => 1.0,
  }
}

fn profile_text_size(profile: &str) -> Option<u16> {
  match profile {
    "text-125" => Some(125),
    "text-150" => Some(150),
    "double" => Some(200),
    _ => None,
  }
}

/// Opens `state` and reads it, from the top of what scrolls to its end.
fn read(c: &mut Client, picture: &Picture, state: &str, profile: &str, size: [u32; 2]) -> Vec<(Value, Pixels)> {
  let (name, lost) = match state.strip_suffix("-seen") {
    Some(name) => (name, true),
    None => (state, false),
  };
  let opened = if name == "notice" { "plain" } else { name };
  c.ok(json!({
    "cmd": "layout",
    "state": opened,
    "double": profile == "double",
    "text_size": profile_text_size(profile),
    "lost": lost,
  }));
  let mut frame = if name == "notice" {
    show_messages(c, size)
  } else {
    drawn(c, size)
  };
  let inside = match name {
    "list" => "row:",
    "settings" => "language:",
    "sync" => "sync-panel",
    "menu" => "show_details",
    "more" => "open-folder:0",
    "notice" => "give-up",
    // without the arrows nobody sees that the row of tools scrolls
    "plain" if has(&frame, "next:0") => STRIP,
    _ => "",
  };
  let scrolls = controls(&frame)
    .iter()
    .find(|v| !inside.is_empty() && v["key"].as_str().unwrap().starts_with(inside));
  let scrolls = scrolls.map(|v| rect_of(&v["clip"]));
  let mut frames = Vec::new();
  loop {
    let pixels = picture.show(&frame);
    frames.push((frame, pixels));
    let Some([x, y, w, h]) = scrolls else {
      return frames;
    };
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    let d = if inside == STRIP {
      w / 2.0
    } else {
      (h - 160.0).max(h / 2.0)
    };
    c.ok(json!({"cmd": "trackpad", "pad": "scroll", "phase": "move", "x": x, "y": y, "d": -d}));
    c.ok(json!({"cmd": "layout_again"}));
    frame = drawn(c, size);
    let places = |f: &Value| {
      controls(f)
        .iter()
        .map(|v| [&v["key"], &v["rect"]].map(Value::to_string))
        .collect::<Vec<_>>()
    };
    if places(&frame) == places(&frames.last().unwrap().0) {
      return frames;
    }
  }
}

/// What a frame has of a control.
#[derive(Clone)]
struct Area {
  id: String,
  /// Which one of several.
  part: String,
  region: bool,
  rect: [f64; 4],
  clip: [f64; 4],
  /// Something else is seen in its middle: whether that is what lies over the page.
  covered: Option<bool>,
  cut: bool,
  /// Belongs to what the state opened.
  own: bool,
}

impl Area {
  fn name(&self) -> String {
    let part = if self.part.is_empty() { "" } else { "#" };
    format!("{}{part}{}", self.id, self.part)
  }
}

/// The middle of what the clip and the window leave of an area.
fn seen(rect: &[f64; 4], clip: &[f64; 4], window: &[f64; 4]) -> Option<[f64; 2]> {
  let all = [rect, clip, window];
  let side = |i: usize| {
    let from = all.iter().fold(f64::MIN, |v, r| v.max(r[i]));
    let to = all.iter().fold(f64::MAX, |v, r| v.min(r[i] + r[i + 2]));
    (to - from >= 2.0).then_some((from + to) / 2.0)
  };
  Some([side(0)?, side(1)?])
}

/// The place that two areas to hit share, as far as they are seen.
fn overlap(a: &Area, b: &Area) -> Option<[f64; 4]> {
  let shared = |i: usize| {
    let side = |r: &[f64; 4]| (r[i], r[i] + r[i + 2]);
    let all = [&a.rect, &a.clip, &b.rect, &b.clip].map(side);
    let from = all.iter().fold(f64::MIN, |v, s| v.max(s.0));
    (from, all.iter().fold(f64::MAX, |v, s| v.min(s.1)) - from)
  };
  let ((x, w), (y, h)) = (shared(0), shared(1));
  (w.min(h) > 0.5).then_some([x, y, w, h])
}

fn text(v: &Value) -> &str {
  v.as_str().unwrap()
}

fn list(v: &Value) -> &[Value] {
  v.as_array().map_or(&[], Vec::as_slice)
}

/// The mistakes of one host, as `profile/width/height/state/rule/id`: a rule has the size it found, an id its part if
/// not all of them have the mistake.
#[derive(Default)]
struct Issues(BTreeMap<String, BTreeSet<String>>);

impl Issues {
  fn add(&mut self, rule: &str, id: &str, part: &str) {
    self
      .0
      .entry(format!("{rule}/{id}"))
      .or_default()
      .insert(part.to_owned());
  }

  fn keys(&self, parts: &BTreeMap<String, BTreeSet<String>>) -> Vec<String> {
    let key = |(key, bad): (&String, &BTreeSet<String>)| {
      let id = key.split_once('/').unwrap().1;
      match parts.get(id) {
        Some(all) if all.len() > 1 && all != bad && !bad.contains("") => {
          bad.iter().map(|part| format!("{key}#{part}")).collect()
        }
        _ => vec![key.clone()],
      }
    };
    self.0.iter().flat_map(key).collect()
  }
}

struct Results<'a> {
  contract: &'a Value,
  found: BTreeSet<String>,
  issues: BTreeSet<String>,
  /// What `may_cover` names and something does cover, as `state/id`.
  covered: BTreeSet<String>,
  cases: BTreeSet<String>,
  skipped: BTreeSet<String>,
}

impl Results<'_> {
  fn and(mut self, other: Self) -> Self {
    for (all, more) in [
      (&mut self.found, other.found),
      (&mut self.issues, other.issues),
      (&mut self.covered, other.covered),
      (&mut self.cases, other.cases),
      (&mut self.skipped, other.skipped),
    ] {
      all.extend(more);
    }
    self
  }

  /// Whether the control is to be there: `at` names the widths in which it is not always, and what is there only while
  /// the tools do not fit.
  fn expected(control: &Value, width: f64, scrolls: bool) -> bool {
    let at = &control["at"]["desktop"];
    at["below"].as_f64().is_none_or(|w| width < w) && (at["scrolls"] != true || scrolls)
  }

  fn named(&self, what: &str, state: &str, id: &str, width: f64) -> bool {
    let of = |v: &&Value| {
      let wide = v["up_to"].as_f64().is_some_and(|w| width > w);
      v["host"] == "desktop" && !wide && list(&v["states"]).contains(&json!(state))
    };
    list(&self.contract[what])
      .iter()
      .filter(of)
      .any(|v| list(&v["ids"]).contains(&json!(id)))
  }

  fn scan(&mut self, state: &str, profile: &str, [w, h]: [u32; 2], frames: &[(Value, Pixels)]) {
    let case = format!("{profile}/{w}/{h}");
    self.cases.insert(case.clone());
    let touch = profile == "touch";
    let scale = profile_scale(profile);
    let window = [
      0.0,
      0.0,
      frames[0].0["size"][0].as_f64().unwrap(),
      frames[0].0["size"][1].as_f64().unwrap(),
    ];
    let eff_width = window[2] / scale;
    let known = list(&self.contract["controls"]);
    let id_of = |key: &str| {
      let family = |k: &str| key == k || k.ends_with([':', '-']) && key.starts_with(k);
      let control = known.iter().find(|c| c["desktop"].as_str().is_some_and(family));
      let control = control.unwrap_or_else(|| panic!("{case}/{state}: {key} is not in the list"));
      let k = text(&control["desktop"]);
      (control, key.strip_prefix(k).unwrap().to_owned())
    };
    let mut best: BTreeMap<String, (bool, Area)> = BTreeMap::new();
    let mut issues = Issues::default();
    let mut parts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (frame, pixels) in frames {
      // each could be pressed, and no rule sees it
      assert!(
        list(&frame["not_once"]).is_empty(),
        "{case}/{state}: {}",
        frame["not_once"]
      );
      let over = |rect: &[f64; 4]| {
        let middle = [rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0, 0.0, 0.0];
        list(&frame["overlays"]).iter().any(|o| within(middle, rect_of(o)))
      };
      let mut areas = Vec::new();
      for v in controls(frame) {
        let key = text(&v["key"]);
        let (control, part) = id_of(key);
        let id = text(&control["id"]).to_owned();
        let region = control["region"] == true;
        let [rect, clip] = ["rect", "clip"].map(|k| rect_of(&v[k]));
        // the border of a part around controls is outside of what it clips
        let clip = if region { window } else { clip };
        areas.push(Area {
          id,
          part,
          region,
          rect,
          clip,
          covered: seen(&rect, &clip, &window)
            .filter(|middle| !region && !pixels.is(*middle, &v["mark"]))
            .map(|[x, y]| over(&[x, y, 0.0, 0.0])),
          own: control["state"] == state.trim_end_matches("-seen"),
          cut: v["cut"] == true,
        });
      }
      for (i, a) in areas.iter().enumerate() {
        parts.entry(a.id.clone()).or_default().insert(a.part.clone());
        // what a menu may lie over is named
        for b in areas[..i].iter().filter(|b| !a.region && !b.region) {
          let Some(shared) = overlap(a, b) else { continue };
          let may = |x: &Area, y: &Area| self.named("may_cover", state, &x.id, eff_width) && y.own && over(&shared);
          let (ma, mb) = (may(a, b), may(b, a));
          if ma {
            self.covered.insert(format!("{state}/{}", a.id));
          }
          if mb {
            self.covered.insert(format!("{state}/{}", b.id));
          }
          if !ma && !mb {
            let (a, b) = (a.name(), b.name());
            let rule = format!("overlap={:.0}x{:.0}", shared[2], shared[3]);
            issues.add(&rule, &format!("{}+{}", a.as_str().min(&b), a.as_str().max(&b)), "");
          }
        }
        // wider than what it scrolls in, up and down
        if a.clip[2] < window[2] - 0.5
          && !TOOLS.contains(&a.id.as_str())
          && (a.rect[0] < a.clip[0] - 0.5 || a.rect[0] + a.rect[2] > a.clip[0] + a.clip[2] + 0.5)
        {
          issues.add("sideways", &a.id, &a.part);
        }
      }
      // read where it is seen whole, if it is anywhere
      for a in areas {
        let key = format!("{}#{}", a.id, a.part);
        if !best.get(&key).is_some_and(|(whole, a)| *whole && a.covered.is_none()) {
          best.insert(key, (within(a.rect, a.clip) && within(a.rect, window), a));
        }
      }
    }
    let scrolls = frames[0].0["scrolls"] == true;
    for control in known
      .iter()
      .filter(|c| !c["desktop"].is_null() && Self::expected(c, eff_width, scrolls))
    {
      let id = text(&control["id"]);
      let below = if touch {
        control["via_below_touch"]
          .as_f64()
          .or_else(|| control["via_below"].as_f64())
      } else {
        control["via_below"].as_f64()
      };
      let under = control["via"].as_str().filter(|_| match below {
        Some(w) => eff_width < w,
        None => id_below(self.contract, eff_width),
      });
      let own = under.or(control["state"].as_str()).unwrap();
      let stays = own == "plain" && !self.named("hidden", state, id, eff_width);
      let sync = control["sync"]
        .as_str()
        .is_none_or(|s| (s == "seen") == state.ends_with("-seen"));
      if !sync || !(stays || own == state.trim_end_matches("-seen")) {
        continue;
      }
      let count = control["count"]["desktop"].as_u64().unwrap_or(1) as usize;
      let count = if id == "row" {
        frames[0].0["rows"].as_u64().unwrap() as usize
      } else {
        count
      };
      let there = parts.get(id).map_or(0, BTreeSet::len);
      if there < count {
        issues.add(&format!("missing={}", count - there), id, "");
      }
      if own != "plain" || state == "plain" {
        self.found.insert(id.to_owned());
      }
    }
    for (whole, a) in best.values() {
      // scrolled away, and read in the state that scrolls it
      let away = state != "plain" && TOOLS.contains(&a.id.as_str()) && has(&frames[0].0, "next:0");
      if !whole && !away {
        issues.add("outside", &a.id, &a.part);
      }
      if a.region {
        continue;
      }
      if a.covered == Some(true) && self.named("may_cover", state, &a.id, eff_width) {
        self.covered.insert(format!("{state}/{}", a.id));
      } else if a.covered.is_some() {
        issues.add("covered", &a.id, &a.part);
      }
      // which fonts the system has for other scripts is not known
      if a.cut && !(profile == "scripts" && a.id == "row") {
        issues.add("cut", &a.id, &a.part);
      }
      let [_, _, width, height] = a.rect;
      // what the arrow leaves of it
      if a.id == "row" && width < if touch { 44.0 } else { 32.0 } {
        issues.add(&format!("narrow={width:.0}"), "row", &a.part);
      }
      let (side, wanted) = match a.id.as_str() {
        "row" | "expand" => (height, if touch { 34.0 } else { 26.0 }),
        _ => (width.min(height), if touch { 44.0 } else { 32.0 }),
      };
      if side < wanted {
        issues.add(&format!("small={side:.0}"), &a.id, &a.part);
      }
    }
    let [_, _, width, height] = rect_of(&frames[0].0["canvas"]);
    if state != "plain" && width.min(height) < 200.0 {
      issues.add("canvas", state.trim_end_matches("-seen"), "");
    }
    for key in issues.keys(&parts) {
      // what the state did not bring is told once
      if state == "plain" || !self.issues.contains(&format!("{case}/plain/{key}")) {
        self.issues.insert(format!("{case}/{state}/{key}"));
      }
    }
  }
}

/// Whether the commands are under "More" in this width.
fn id_below(contract: &Value, width: f64) -> bool {
  let more = list(&contract["controls"]).iter().find(|c| c["id"] == "more").unwrap();
  Results::expected(more, width, false)
}

/// The mistakes that are known, each case by its name; `sets` has names for lists of them.
fn known(contract: &Value, cases: &BTreeSet<String>, skipped: &BTreeSet<String>) -> BTreeSet<String> {
  let mut all = BTreeSet::new();
  for k in list(&contract["known"]) {
    let host = text(&k["host"]);
    assert!(matches!(host, "desktop" | "web"), "no such host: {k}");
    assert!(k["why"].as_str().is_some_and(|v| !v.is_empty()), "no reason: {k}");
    if host == "web" {
      continue;
    }
    let of = |v: &Value| match contract["sets"][host].get(text(v)) {
      Some(set) => list(set).iter().map(|v| text(v).to_owned()).collect(),
      None => vec![text(v).to_owned()],
    };
    let cases_of: Vec<_> = list(&k["cases"]).iter().flat_map(of).collect();
    assert!(
      !cases_of.is_empty() && !list(&k["ids"]).is_empty(),
      "known of nothing: {k}"
    );
    for case in cases_of {
      assert!(cases.contains(&case) || skipped.contains(&case), "no case {case}: {k}");
      for id in list(&k["ids"]) {
        let key = format!("{case}/{}/{}/{}", text(&k["state"]), text(&k["rule"]), text(id));
        assert!(
          !text(&k["rule"]).starts_with("missing"),
          "a control that is not there is no known mistake: {k}"
        );
        assert!(all.insert(key.clone()), "named twice: {key}");
      }
    }
  }
  all.retain(|key| !skipped.iter().any(|case| key.starts_with(&format!("{case}/"))));
  all
}

type Profile<'a> = (&'a str, Hard, &'a [[u32; 2]]);

/// Apps at the same time.
const APPS: usize = 4;

/// Takes one profile after the other, until all are read.
fn read_all<'a>(contract: &'a Value, profiles: &[Profile], next: &AtomicUsize) -> Results<'a> {
  let mut results = Results {
    contract,
    found: BTreeSet::new(),
    issues: BTreeSet::new(),
    covered: BTreeSet::new(),
    cases: BTreeSet::new(),
    skipped: BTreeSet::new(),
  };
  while let Some(&(profile, kind, sizes)) = profiles.get(next.fetch_add(1, Ordering::Relaxed)) {
    let dir = TempDir::new("layout");
    let path = fixture(&dir, kind);
    let lang = if matches!(profile, "de" | "pseudo") {
      profile
    } else {
      "en"
    };
    let env = [
      ("OXNOTE_TEST_LANGUAGE", lang),
      ("OXNOTE_PEN_INPUT", "1"),
      ("OXNOTE_CAPTION", "1"),
      ("WAYLAND_DISPLAY", ""),
    ];
    let (app, mut c) = start_fixture_env(&dir, &path, &env);
    let picture = Picture::of(&app);
    c.ok(json!({"cmd": "tool", "name": "pen"}));
    if profile == "touch" {
      // enter touch mode through the real pointer path
      c.ok(json!({"cmd": "mouse", "phase": "down", "x": 10.0, "y": 10.0, "by": "touch"}));
      c.ok(json!({"cmd": "mouse", "phase": "up", "x": 10.0, "y": 10.0, "by": "touch"}));
      c.ok(json!({"cmd": "wait_idle"}));
    }
    for &[w, h] in sizes {
      c.ok(json!({"cmd": "resize", "width": w, "height": h}));
      for state in STATES {
        if state == "more" && !id_below(contract, f64::from(w) / profile_scale(profile)) {
          continue;
        }
        let frames = read(&mut c, &picture, state, profile, [w, h]);
        let got = &frames[0].0["size"];
        assert_eq!(text(&frames[0].0["lang"]).to_lowercase(), lang);
        if (0..2).any(|i| (got[i].as_f64().unwrap() - f64::from([w, h][i])).abs() >= 1.0) {
          println!("NOT RUN {profile}/{w}/{h}: the system gives the window {got}");
          results.skipped.insert(format!("{profile}/{w}/{h}"));
          break;
        }
        results.scan(state, profile, [w, h], &frames);
        if state == "notice" {
          dismiss_messages(&mut c);
        }
      }
    }
    stop(app, c);
  }
  results
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn layout_at_every_size() {
  let contract: Value = serde_json::from_str(include_str!("../../../oxnote-editor/contracts/layout.json")).unwrap();
  let sizes: Vec<[u32; 2]> = serde_json::from_value(contract["sizes"].clone()).unwrap();
  let few = [[320, 568], [768, 1024], [1280, 800]];
  let touch_sizes = [[320, 568], [390, 844], [768, 1024], [1280, 800]];
  assert!(touch_sizes.iter().all(|size| sizes.contains(size)));
  let edges: Vec<u32> = serde_json::from_value(contract["breakpoints"]["desktop"].clone()).unwrap();
  let edges = edges.iter().flat_map(|w| [w - 1, *w, w + 1].map(|w| [w, 800]));
  let all: Vec<_> = sizes.iter().copied().chain(edges).collect();
  let (small, large) = all.split_at(all.len() / 2);
  let profiles = [
    ("mouse", Hard::OnePage, small),
    ("mouse", Hard::OnePage, large),
    ("touch", Hard::OnePage, &touch_sizes),
    ("text-125", Hard::OnePage, &few),
    ("text-150", Hard::OnePage, &few),
    ("double", Hard::OnePage, &few),
    ("de", Hard::OnePage, &few),
    ("pseudo", Hard::OnePage, &few),
    ("long-titles", Hard::LongTitles, &[few[0], few[2]]),
    ("scripts", Hard::Scripts, &[few[0], few[2]]),
    ("deep", Hard::Deep, &[few[0], few[2]]),
  ];
  let next = AtomicUsize::new(0);
  let results = std::thread::scope(|s| {
    let lanes = [(); APPS].map(|()| s.spawn(|| read_all(&contract, &profiles, &next)));
    let lanes = lanes.map(|lane| lane.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
    lanes.into_iter().reduce(Results::and).unwrap()
  });
  if let Some(path) = std::env::var_os("OXNOTE_LAYOUT_ISSUES") {
    std::fs::write(
      path,
      results.issues.iter().map(|v| format!("{v}\n")).collect::<String>(),
    )
    .unwrap();
  }
  let skipped = &results.skipped;
  // xvfb gives every size
  assert!(
    skipped.is_empty() || std::env::var_os("OXNOTE_REQUIRE_GUI").is_none(),
    "not run: {skipped:?}"
  );
  for control in list(&contract["controls"]) {
    if control["desktop"].is_null() {
      let why = control["missing"].as_str();
      assert!(why.is_some_and(|v| !v.is_empty()), "no reason: {control}");
    } else {
      assert!(results.found.contains(text(&control["id"])), "never there: {control}");
    }
  }
  for v in list(&contract["may_cover"]).iter().filter(|v| v["host"] == "desktop") {
    assert!(v["why"].as_str().is_some_and(|v| !v.is_empty()), "no reason: {v}");
    for id in list(&v["ids"]) {
      let covered = |state: &Value| results.covered.contains(&format!("{}/{}", text(state), text(id)));
      assert!(list(&v["states"]).iter().any(covered), "never covered: {id} in {v}");
    }
  }
  let known = known(&contract, &results.cases, skipped);
  let list = |v: Vec<&String>| v.iter().map(|v| format!("\n  {v}")).collect::<String>();
  let (new, gone) = (results.issues.difference(&known), known.difference(&results.issues));
  let (new, gone) = (list(new.collect()), list(gone.collect()));
  assert!(
    new.is_empty() && gone.is_empty(),
    "not known:{new}\nno longer there:{gone}\n"
  );
}
