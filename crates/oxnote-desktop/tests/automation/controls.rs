//! Every control of `oxnote-editor/contracts/controls.json` is pressed in every way it has, and does what the list says
//! and nothing else. The rules are those of `web/test/controls.js`, in the same words. A control that is not in the
//! list fails, and one of the list that is never seen. What lies over a control and is not painted is caught here: the
//! press does not arrive. Linux only, as the layout test: elsewhere the system has the window buttons.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use oxnote_core::PageId;
use oxnote_editor::{Editor, PdfInsert};

use super::*;

const PAUSE: Duration = Duration::from_secs(3);
const KEYS: [&str; 2] = ["enter", "space"];
const WAYS: [&str; 6] = ["click", "touch", "right", "long", "enter", "space"];
const PAGES: [&str; 4] = ["One", "Two", "Three", "Lecture"];
const OTHERS: [Uuid; 2] = [Uuid::from_u128(0xaaaa), Uuid::from_u128(0xbbbb)];

struct Control {
  name: String,
  state: String,
  key: String,
  press: Vec<String>,
  effect: String,
  /// Where the focus is after a pointer, and after a key.
  focus: [String; 2],
  also: Vec<String>,
  disabled: bool,
  /// What the members of a kind choose, in the order they have.
  values: Vec<Value>,
  /// How many strokes the page has more after it.
  strokes: Option<i64>,
}

impl Control {
  fn ways(&self) -> impl Iterator<Item = String> {
    self.press.iter().map(|how| format!("{}/{how}", self.name))
  }

  /// What `key` chooses, one of a kind.
  fn value(&self, key: &str) -> Value {
    let part = &key[self.key.len()..];
    match part.parse::<usize>() {
      Ok(i) if self.values.is_empty() => json!(PAGES[i - 1]),
      Ok(i) => self.values.get(i).cloned().unwrap_or_default(),
      Err(_) => json!(part),
    }
  }

  fn by_keys(&self) -> bool {
    !self.disabled && self.press.iter().any(|how| KEYS.contains(&how.as_str()))
  }
}

/// The part of the window that is there in a state, beside the bars.
fn part_of(state: &str) -> &str {
  match state {
    "list" | "touch-menu" => state,
    "settings" | "appearance" | "writing" => "settings",
    "problem" | "failure" | "close-error" => "messages",
    _ if state.ends_with("-menu") => "sync-menu",
    _ if state.ends_with("panel") => "panel",
    _ => "bars",
  }
}

/// Whether a control of the state `own` can be there in `state`.
fn there(own: &str, state: &str) -> bool {
  let rare = own.starts_with("retry-") || own.starts_with("seen-");
  own == state || part_of(own) == "bars" || part_of(own) == part_of(state) && !rare
}

fn text(v: &Value) -> String {
  v.as_str().unwrap_or_else(|| panic!("no text: {v}")).to_owned()
}

fn texts(v: &Value) -> Vec<String> {
  match v {
    Value::String(v) => vec![v.clone()],
    v => v.as_array().into_iter().flatten().map(text).collect(),
  }
}

fn listed(contract: &Value, layout: &Value) -> Vec<Control> {
  let all = contract["controls"].as_array().unwrap().iter();
  let here = all
    .filter(|c| c["only"].is_null() || c["only"] == "desktop")
    .filter_map(|c| {
      let id = text(&c["id"]);
      let own = layout["controls"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == c["id"]);
      let key = c.get("desktop").or_else(|| own?.get("desktop"))?.as_str()?.to_owned();
      let press = c["press"].get("desktop").unwrap_or(&c["press"]);
      // what is not pressed in any way would be missed by no check
      let can = |how: &Value| how.as_str().is_some_and(|how| WAYS.contains(&how));
      let some = press
        .as_array()
        .is_some_and(|ways| !ways.is_empty() && ways.iter().all(can));
      assert!(some, "no way to press, or an unknown one: {c}");
      let focus = texts(&c["focus"]);
      Some(Control {
        name: format!("{id}@{}", text(&c["in"])),
        state: text(&c["in"]),
        key,
        press: texts(press),
        effect: text(c["effect"].get("desktop").unwrap_or(&c["effect"])),
        focus: [focus[0].clone(), focus.last().unwrap().clone()],
        also: texts(&c["also"]),
        disabled: c["disabled"] == true,
        values: c["values"].as_array().cloned().unwrap_or_default(),
        strokes: c["strokes"].as_i64(),
      })
    });
  here.collect()
}

fn is_of(key: &str, family: &str) -> bool {
  key == family || family.ends_with([':', '-']) && key.starts_with(family)
}

/// A section with pages, the last with a PDF.
fn notebook(dir: &Path) -> (PathBuf, PageId) {
  let path = dir.join("controls.oxnote");
  let mut nb = Notebook::new("Controls");
  let pages: Vec<_> = PAGES.map(Page::new).into();
  let ids: Vec<_> = pages.iter().map(|p| p.id).collect();
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "Section".into(),
    color: None,
    pages,
  }));
  let mut store = Store::create(FsStorage::new(&path), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut editor = Editor::new(store);
  editor.open_page(ids[3]).unwrap();
  let pdf = oxnote_pdf::testpdf::lecture_v1();
  editor
    .insert_pdf(&pdf, oxnote_core::Point::new(0.0, 60.0), PdfInsert::default())
    .unwrap();
  (path, ids[2])
}

struct Test {
  c: Client,
  notebook: PathBuf,
  /// The page whose title others change at the same time.
  shared: PageId,
  conflicts: i64,
  /// What is drawn, until the next request changes it.
  drawn: Option<Drawn>,
  /// Nothing can be written for now.
  closed: Option<ClosedLog>,
}

/// Per control its place and what is let through of it.
type Drawn = BTreeMap<String, [Value; 2]>;
type Read = BTreeMap<&'static str, Value>;

impl Test {
  fn ask(&mut self, request: Value) -> Value {
    self.drawn = None;
    self.c.ok(request)
  }

  fn idle(&mut self) {
    self.ask(json!({"cmd": "wait_idle"}));
  }

  /// The controls as they are drawn now.
  fn look(&mut self) -> Drawn {
    if let Some(drawn) = &self.drawn {
      return drawn.clone();
    }
    self.ask(json!({"cmd": "layout_again"}));
    let start = Instant::now();
    loop {
      let v = self.ask(json!({"cmd": "read_layout"}));
      if !v["size"].is_null() {
        assert_eq!(v["not_once"], json!([]), "takes a click and is not in the layout once");
        let controls = v["controls"].as_array().unwrap().iter();
        let drawn: Drawn = controls
          .map(|v| (text(&v["key"]), [v["rect"].clone(), v["clip"].clone()]))
          .collect();
        self.drawn = Some(drawn.clone());
        return drawn;
      }
      assert!(start.elapsed() < QUICK, "not drawn");
    }
  }

  /// The middle of a control, scrolled to where it is seen.
  fn place(&mut self, key: &str) -> Option<(f32, f32)> {
    for _ in 0..8 {
      let seen = self.look();
      let [rect, clip] = seen.get(key)?;
      let ((x, y), (left, middle)) = (centre(rect), centre(clip));
      let (top, high) = (side(clip, 1), side(clip, 3));
      if y > top && y < top + high {
        return Some((x, y));
      }
      let pad = json!({"cmd": "trackpad", "pad": "scroll", "phase": "move", "x": left, "y": middle, "d": middle - y});
      self.ask(pad);
      self.idle();
    }
    panic!("{key} does not scroll into view");
  }

  fn mouse(&mut self, phases: &[&str], at: (f32, f32), button: &str, by: &str) {
    let by = if by == "touch" { json!("touch") } else { Value::Null };
    let event =
      |phase: &&str| json!({"cmd": "mouse", "phase": phase, "x": at.0, "y": at.1, "button": button, "by": by});
    self.ask(json!({"cmd": "several", "requests": phases.iter().map(event).collect::<Vec<_>>()}));
  }

  fn click(&mut self, key: &str, by: &str) {
    let at = self.place(key).unwrap_or_else(|| panic!("no {key}"));
    self.mouse(&["down", "up"], at, "left", by);
    self.idle();
  }

  fn key(&mut self, key: &str) {
    self.ask(json!({"cmd": "key", "keys": key}));
    self.ask(json!({"cmd": "key_up", "keys": key}));
  }

  /// With the way a press of the kind `how` opens it.
  fn open(&mut self, key: &str, how: &str) {
    if matches!(how, "enter" | "space") {
      self.ask(json!({"cmd": "tab_to", "key": key}));
      self.key("enter");
      self.idle();
    } else {
      self.click(key, how);
    }
  }

  fn state(&mut self) -> Value {
    state(&mut self.c)
  }

  /// What is open and set.
  fn read(&mut self) -> (Read, Value) {
    let s = self.state();
    let settings = &s["settings"];
    let tool = text(&s["tool"]);
    let pen = settings.get(&tool).cloned().unwrap_or_default();
    let round = |v: &Value| json!((v.as_f64().unwrap() * 100.0).round());
    let view = json!([round(&s["zoom"]), round(&s["origin"][0]), round(&s["origin"][1])]);
    let read = [
      ("list", s["list"].clone()),
      ("panel", s["sync_open"].clone()),
      ("settings", s["settings_open"].clone()),
      ("menu", s["card"].clone()),
      ("more", s["more"].clone()),
      ("strip", s["strip"].clone()),
      ("notice", s["notice"].clone()),
      ("failure", s["failure"].clone()),
      ("close_error", s["close_error"].clone()),
      ("tool", json!(if tool == "highlighter" { "marker" } else { &tool })),
      ("touch", settings["touch"].clone()),
      ("color", pen["color"].clone()),
      ("width", pen["width_mm"].clone()),
      ("pressure", pen["response"].clone()),
      (
        "theme",
        json!(if s["appearance"]["light"] == true {
          "light"
        } else {
          "dark"
        }),
      ),
      ("dock", json!(text(&s["appearance"]["dock"]).to_lowercase())),
      ("text_size", s["appearance"]["text_size"].clone()),
      ("language", json!(settings["language"].as_str().unwrap_or("system"))),
      ("page", s["page"].clone()),
      ("folded", s["folded"].clone()),
      ("rows", s["tree_rows"].clone()),
      ("view", view),
      ("edits", s["edits"].clone()),
      ("undone", s["undone"].clone()),
      ("selection", s["selection_count"].clone()),
      ("seen", s["sync_state"].clone()),
      ("asked", s["asked"].clone()),
    ];
    (read.into(), s)
  }

  /// Two other devices give the shared page a name at the same time.
  fn conflict(&mut self) {
    self.conflicts += 1;
    let mut stores = OTHERS.map(|device| Store::open(FsStorage::new(&self.notebook), device).unwrap());
    for (store, by) in stores.iter_mut().zip(["A", "B"]) {
      let title = format!("Title {by}{}", self.conflicts);
      let update = Op::UpdatePage {
        id: self.shared,
        title: Some(title),
        level: None,
        section: None,
        pos: None,
        modified_ms: Some(self.conflicts * 10),
      };
      store.apply(vec![update], self.conflicts * 10).unwrap();
    }
    until_state(&mut self.c, "sync_state", json!("lost_edits"));
    self.idle();
  }

  /// Brings the app into the state of `control`, from wherever the press before left it.
  fn enter(&mut self, control: &Control, how: &str) {
    if self.closed.take().is_some() && self.state()["page"].is_null() {
      self.ask(json!({"cmd": "open", "path": self.notebook}));
      self.idle();
    }
    let list = matches!(control.state.as_str(), "list");
    let state = if list { "list" } else { "plain" };
    let width = match control.state.as_str() {
      "narrow" | "more" => 640,
      "strip" | "strip-end" => 390,
      _ => 1280,
    };
    let tool = if control.effect == "tool:pen" { "hand" } else { "pen" };
    let calm = [
      json!({"cmd": "layout", "state": state, "double": false, "lost": false}),
      json!({"cmd": "notice", "message": null}),
      json!({"cmd": "notice", "message": null, "close": true}),
      json!({"cmd": "refreshed", "error": null}),
      json!({"cmd": "page", "index": if control.state == "pdf" { 3 } else { 0 }}),
      json!({"cmd": "tab_to", "key": "page"}),
      json!({"cmd": "tool", "name": tool}),
      json!({"cmd": "resize", "width": width, "height": 800}),
    ];
    self.ask(json!({"cmd": "several", "requests": calm}));
    let start = Instant::now();
    while self.state()["undone"][0] == true {
      assert!(start.elapsed() < QUICK, "not undone: {}", self.state());
      self.key("ctrl-z");
      self.idle();
    }
    self.idle();
    match control.state.as_str() {
      "plain" | "list" | "narrow" | "strip" => {}
      "strip-end" => self.click("next:0", how),
      "more" => self.click("more:0", how),
      "edited" => self.stroke(),
      "undone" => {
        self.stroke();
        self.key("ctrl-z");
      }
      "moved" => {
        self.ask(json!({"cmd": "wheel", "x": 300, "y": 300, "dy": 120, "unit": "pixels", "ctrl": true}));
      }
      "pdf" => {
        self.ask(json!({"cmd": "tool", "name": "lasso"}));
        self.idle();
        self.ask(pen("down", &[(200.0, 300.0)]));
        self.ask(pen("up", &[]));
        assert_eq!(self.state()["selection_count"], 1);
      }
      "settings" | "appearance" | "writing" => self.open("settings:0", how),
      "sync-menu" => self.open("sync:0", how),
      "panel" => self.panel(how),
      "retry-menu" => {
        self.ask(json!({"cmd": "sync_preview", "state": "paused"}));
        self.open("sync:0", how);
      }
      "retry-panel" => {
        self.ask(json!({"cmd": "sync_preview", "state": "paused"}));
        self.panel(how);
      }
      "seen-menu" => {
        self.conflict();
        self.open("sync:0", how);
      }
      "seen-panel" => {
        self.conflict();
        self.panel(how);
      }
      "touch-menu" => {
        if matches!(how, "enter" | "space") {
          self.ask(json!({"cmd": "tab_to", "key": "touch:0"}));
        }
        let at = self.place("touch:0").unwrap();
        self.mouse(&["down", "up"], at, "right", how);
      }
      "problem" => {
        self.ask(json!({"cmd": "notice", "message": "A notice"}));
      }
      "failure" => {
        self.ask(json!({"cmd": "refreshed", "error": "A failure"}));
      }
      "close-error" => {
        self.closed = Some(ClosedLog::new(&self.notebook));
        pen_stroke(&mut self.c, json!({}));
        self.click("close:0", "click");
        until_state(&mut self.c, "give_up_open", json!(true));
      }
      other => panic!("no way to {other}"),
    }
    self.idle();
  }

  fn panel(&mut self, how: &str) {
    self.open("sync:0", how);
    self.click("show_details", how);
  }

  fn stroke(&mut self) {
    pen_stroke(&mut self.c, json!({}));
    self.idle();
    assert_eq!(self.state()["undone"][0], true);
  }

  /// Puts the focus on the control as keys do, or says that they do not come there.
  fn reach(&mut self, control: &Control, key: &str) -> bool {
    if control.state.ends_with("-menu") {
      // the first entry has the focus
      let mut rows: Vec<_> = self.state()["card_items"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, rect)| (side(rect, 1) as i32, key.clone()))
        .collect();
      rows.sort();
      for _ in 0..rows.iter().position(|(_, k)| k == key).unwrap() {
        self.key("down");
      }
      return true;
    }
    if let Some(row) = key.strip_prefix("row:") {
      self.key("tab");
      let start = Instant::now();
      while self.state()["focus"] != "tree" {
        assert!(start.elapsed() < QUICK, "Tab does not come to the list");
        self.key("tab");
      }
      self.key("home");
      for _ in 0..row.parse().unwrap() {
        self.key("down");
      }
      return true;
    }
    let answer = self.c.send(&json!({"cmd": "tab_to", "key": key})).unwrap();
    answer["ok"] == true
  }
}

fn equal(a: &Value, b: &Value) -> bool {
  match (a.as_f64(), b.as_f64()) {
    (Some(a), Some(b)) => (a - b).abs() < 1e-3,
    _ => a == b,
  }
}

/// Whether what the list names came, and the name of what it changed. `one`: what this one of a kind chooses.
fn met(effect: &str, one: Option<&Value>, before: &Read, now: &Read) -> (bool, String) {
  let (verb, rest) = effect.split_once(':').unwrap_or((effect, ""));
  let (key, value) = rest.split_once('=').unwrap_or((rest, "*"));
  let key = match verb {
    "edits" => "edits",
    "asks" => "asked",
    "tool" => "tool",
    _ => key,
  };
  let (old, new) = (&before[key], &now[key]);
  let shown = !matches!(new, Value::Null | Value::Bool(false));
  let right = match one {
    Some(one) => equal(new, one),
    None => value == "*" || new == value,
  };
  let came = new != old
    && match verb {
      // a step that undo takes back as one
      "edits" => new.as_u64() == old.as_u64().map(|n| n + 1),
      "asks" => {
        let mut wanted = old.as_array().unwrap().clone();
        wanted.push(json!(rest));
        *new == Value::Array(wanted)
      }
      "tool" => new == rest,
      "opens" => shown && right,
      "closes" => !shown,
      "toggles" => right,
      _ => panic!("unknown effect {effect}"),
    };
  (came, key.to_owned())
}

struct Outcome {
  ms: f64,
  came: bool,
  value: Value,
  others: Vec<(&'static str, String)>,
  /// The names of the place that has the focus.
  focus: Vec<String>,
  menu: Value,
  /// How many strokes the page has more.
  strokes: i64,
}

/// The names of the place that has the focus; `key`: of the control that was pressed.
fn focused(s: &Value, key: &str) -> Vec<String> {
  let name = |v: &str| v.split(':').next().unwrap().replace("_button", "");
  let mut names = match (s["focus_key"].as_str(), s["focus"].as_str()) {
    (_, Some("card")) => vec!["menu".into()],
    (_, Some("tree")) => vec!["list".into()],
    (_, Some("viewer")) => vec!["page".into()],
    (Some(on), _) => {
      let mut names = vec![name(on)];
      names.extend((on == key).then(|| "self".into()));
      names
    }
    (None, Some(on)) => vec![name(on)],
    (None, None) => vec!["nothing".into()],
  };
  if s["in_settings"] == true {
    names.push("in-settings".into());
  }
  names
}

fn press(t: &mut Test, control: &Control, key: &str, how: &str, one: Option<&Value>) -> Result<Outcome, &'static str> {
  let by_key = KEYS.contains(&how);
  let at = if by_key {
    if !t.reach(control, key) {
      return Err("tab");
    }
    None
  } else {
    Some(t.place(key).ok_or("missing")?)
  };
  let (before, s) = t.read();
  let strokes = |s: &Value| s["strokes"].as_i64().unwrap_or(0);
  let had = strokes(&s);
  let start = Instant::now();
  let button = if how == "right" { "right" } else { "left" };
  match at {
    None => t.key(how),
    Some(at) => {
      let phases: &[&str] = if how == "long" { &["down"] } else { &["down", "up"] };
      t.mouse(phases, at, button, if how == "long" { "touch" } else { how });
    }
  }
  let mut ms = 0.0;
  let mut came = control.effect == "nothing";
  while !came && start.elapsed() < PAUSE {
    came = met(&control.effect, one, &before, &t.read().0).0;
    ms = start.elapsed().as_secs_f64() * 1000.0;
  }
  if how == "long" {
    t.mouse(&["up"], at.unwrap(), button, "touch");
  }
  t.idle();
  let (mut now, mut s) = t.read();
  // what went away under the focus gives it on with the frame after
  let wanted = &control.focus[usize::from(by_key)];
  while !focused(&s, key).contains(wanted) && start.elapsed() < PAUSE {
    (now, s) = t.read();
  }
  let mut own = String::new();
  if control.effect != "nothing" {
    let (still, name) = met(&control.effect, one, &before, &now);
    (came, own) = (came && still, name);
  }
  // the same read in another way
  let same = |k: &str| match own.as_str() {
    "tool" => matches!(k, "color" | "width" | "pressure"),
    "edits" => k == "undone",
    _ => false,
  };
  let others = now
    .keys()
    .copied()
    .filter(|k| *k != own && now[k] != before[k] && !same(k))
    .map(|k| (k, format!("{} -> {}", before[k], now[k])));
  Ok(Outcome {
    ms,
    came,
    value: now.get(own.as_str()).cloned().unwrap_or_default(),
    others: others.collect(),
    focus: focused(&s, key),
    menu: now["menu"].clone(),
    strokes: strokes(&s) - had,
  })
}

/// Apps at the same time.
const APPS: usize = 4;
/// Controls of one state that an app gets: the next ones have a new one, so none depends on many before it.
const GROUP: usize = 8;

#[derive(Default)]
struct Found {
  issues: BTreeMap<String, String>,
  times: Vec<(f64, String)>,
  tried: BTreeSet<String>,
}

fn start() -> (TempDir, App, Test) {
  let dir = TempDir::new("controls");
  let (path, shared) = notebook(&dir);
  let env = [
    ("OXNOTE_PEN_INPUT", "1"),
    ("OXNOTE_CAPTION", "1"),
    ("OXNOTE_TEST_QUICK", "1"),
    ("OXNOTE_TEST_LANGUAGE", "en"),
  ];
  let (app, mut c) = start_fixture_env(&dir, &path, &env);
  c.ok(json!({"cmd": "catch_asks"}));
  c.ok(json!({"cmd": "sync_preview", "reduced_motion": true}));
  let t = Test {
    c,
    notebook: path,
    shared,
    conflicts: 0,
    drawn: None,
    closed: None,
  };
  (dir, app, t)
}

/// Takes one group after the other, until all are pressed.
fn press_all(controls: &[Control], groups: &[&[Control]], next: &AtomicUsize) -> Found {
  let mut found = Found::default();
  while let Some(group) = groups.get(next.fetch_add(1, Ordering::Relaxed)) {
    let (_dir, app, mut t) = start();
    for control in *group {
      for how in &control.press {
        found.tried.insert(format!("{}/{how}", control.name));
        press_each(&mut t, controls, control, how, &mut found);
      }
    }
    t.closed = None;
    stop(app, t.c);
  }
  found
}

/// Presses the control in one way, and all of its kind.
fn press_each(t: &mut Test, controls: &[Control], control: &Control, how: &str, found: &mut Found) {
  let Found { issues, times, .. } = found;
  let mut fail = |rule: &str, what: String| {
    issues.insert(format!("{}/{how}/{rule}", control.name), what);
  };
  let exact = |key: &str| controls.iter().any(|c| c.key == key && c.state == control.state);
  let mine = |key: &&String| is_of(key, &control.key) && (control.key == **key || !exact(key));
  let listed = |key: &&String| {
    let here = |c: &Control| is_of(key, &c.key) && there(&c.state, &control.state);
    controls.iter().any(here) || part_of(&control.state) == "panel" && *key == "sync-panel"
  };
  let family = control.effect.ends_with("=*");
  let rows = control.effect == "toggles:page=*";
  let mut n = 1;
  let mut i = 0;
  while i < n {
    t.enter(control, how);
    let seen = t.look();
    let new: Vec<_> = seen.keys().filter(|key| !listed(key)).collect();
    assert!(new.is_empty(), "{}: not in the list: {new:?}", control.name);
    let mut keys: Vec<_> = seen.keys().filter(mine).cloned().collect();
    // the first page is the open one
    if rows && !keys.is_empty() {
      keys.remove(0);
    }
    let Some(key) = keys.get(i) else {
      return fail("missing", String::new());
    };
    if family {
      n = keys.len();
      if !rows && n != control.values.len() {
        fail("count", n.to_string());
      }
    }
    i += 1;
    // a choice is made from another one
    if family && !rows {
      t.click(&keys[i % n], "click");
      t.enter(control, how);
    } else if let Some((choice, value)) = control.effect.strip_prefix("toggles:").and_then(|e| e.split_once('='))
      && t.read().0.iter().any(|(k, v)| *k == choice && v == value)
    {
      let other = controls.iter().find(|c| {
        c.state == control.state && c.key != control.key && c.effect.starts_with(&format!("toggles:{choice}="))
      });
      t.click(&other.unwrap().key, "click");
      t.enter(control, how);
    }
    // Tab goes past what is off
    if control.disabled {
      let on = t.reach(control, key);
      if on {
        fail("enabled", String::new());
      }
      t.ask(json!({"cmd": "tab_to", "key": "page"}));
      if !on && KEYS.contains(&how) {
        continue;
      }
    }
    let one = family.then(|| control.value(key));
    let outcome = match press(t, control, key, how, one.as_ref()) {
      Ok(outcome) => outcome,
      Err(rule) => {
        fail(rule, key.clone());
        continue;
      }
    };
    if outcome.came {
      times.push((outcome.ms, format!("{}/{how}", control.name)));
    } else {
      fail("effect", format!("{key} {}", outcome.value));
    }
    if let Some(wanted) = control.strokes
      && outcome.strokes != wanted
    {
      fail(&format!("strokes={}", outcome.strokes), key.clone());
    }
    // a command closes the menu it is in
    let command = control.state.ends_with("-menu") && !control.disabled;
    if command && outcome.menu != Value::Null {
      fail("menu", outcome.menu.to_string());
    }
    for (other, what) in outcome.others {
      if !(command && other == "menu" || control.also.iter().any(|v| v == other)) {
        fail(&format!("other:{other}"), what);
      }
    }
    let wanted = &control.focus[usize::from(KEYS.contains(&how))];
    if !outcome.focus.contains(wanted) {
      fail(&format!("focus={}", outcome.focus[0]), key.clone());
    }
  }
  if control.key == "text-size:" {
    t.enter(control, "click");
    t.click("text-size:0", "click");
  }
}

/// The lists as both hosts read them. Checked here for what is only said of the desktop.
fn contracts() -> (Value, Vec<Control>) {
  let contract: Value = serde_json::from_str(include_str!("../../../oxnote-editor/contracts/controls.json")).unwrap();
  let layout: Value = serde_json::from_str(include_str!("../../../oxnote-editor/contracts/layout.json")).unwrap();
  let controls = listed(&contract, &layout);
  let mut ways = BTreeSet::new();
  for way in controls.iter().flat_map(Control::ways) {
    assert!(ways.insert(way.clone()), "twice in the list: {way}");
  }
  for c in contract["controls"].as_array().unwrap() {
    let own = controls
      .iter()
      .find(|v| v.name == format!("{}@{}", text(&c["id"]), text(&c["in"])));
    let one = own.is_none_or(|v| !v.key.ends_with([':', '-']) || v.effect.ends_with("=*"));
    assert!(
      one || c["each"] == true,
      "more than one, and only the first is pressed: {c}"
    );
    let only = c["only"].as_str().unwrap_or("web");
    assert!(matches!(only, "web" | "desktop"), "no such host: {c}");
  }
  for v in contract["left_out"].as_array().unwrap() {
    let host = text(&v["host"]);
    assert!(matches!(host.as_str(), "web" | "desktop" | "both"), "no such host: {v}");
    let file = Path::new("../..").join(text(&v["by"][0]));
    let there = || std::fs::read_to_string(&file).unwrap().contains(&text(&v["by"][1]));
    assert!(host == "web" || there(), "no longer there: {v}");
  }
  // what the layout knows is pressed too
  for v in layout["controls"].as_array().unwrap() {
    let pressed = |key: &str| controls.iter().any(|c| c.key == key);
    assert!(
      v["region"] == true || v["desktop"].as_str().is_none_or(pressed),
      "not pressed: {v}"
    );
  }
  (contract, controls)
}

/// The mistakes that are known, as `control@state/way/rule`.
fn known(contract: &Value, controls: &[Control]) -> BTreeSet<String> {
  let mut known = BTreeSet::new();
  for k in contract["known"].as_array().unwrap() {
    let host = text(&k["host"]);
    assert!(matches!(host.as_str(), "web" | "desktop"), "no such host: {k}");
    assert!(!text(&k["why"]).is_empty(), "no reason: {k}");
    let some = |list: &str| k[list].as_array().is_some_and(|v| !v.is_empty());
    assert!(
      some("ids") && some("press") && k["rule"].is_string(),
      "known of nothing: {k}"
    );
    for (id, how) in texts(&k["ids"])
      .iter()
      .flat_map(|id| texts(&k["press"]).into_iter().map(move |how| (id, how)))
      .filter(|_| host == "desktop")
    {
      let way = format!("{id}/{how}");
      assert!(
        controls.iter().any(|c| c.ways().any(|v| v == way)),
        "not pressed: {way}"
      );
      assert!(
        known.insert(format!("{way}/{}", text(&k["rule"]))),
        "known twice: {way}"
      );
    }
  }
  known
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn every_control_does_what_it_says() {
  let (contract, controls) = contracts();
  let known = known(&contract, &controls);
  let only = std::env::var("OXNOTE_CONTROL").unwrap_or_default();
  let part = |key: &str| key.contains(&only);
  // of one state each
  let states = controls.chunk_by(|a, b| a.state == b.state);
  let groups: Vec<_> = states
    .flat_map(|of| of.chunks(GROUP))
    .filter(|group| group.iter().any(|c| part(&c.name)))
    .collect();
  assert!(
    !groups.is_empty(),
    "OXNOTE_CONTROL={only}: no control has this in its name"
  );
  let next = AtomicUsize::new(0);
  let found = std::thread::scope(|s| {
    let apps = [(); APPS].map(|()| s.spawn(|| press_all(&controls, &groups, &next)));
    apps.map(|app| app.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
  });
  let mut issues = BTreeMap::new();
  let mut times = Vec::new();
  let mut tried = BTreeSet::new();
  for found in found {
    issues.extend(found.issues);
    times.extend(found.times);
    tried.extend(found.tried);
  }
  times.sort_by(|a, b| b.0.total_cmp(&a.0));
  let slowest = times.iter().take(12).map(|(ms, what)| format!("{what} {ms:.0}"));
  println!(
    "ms until the effect is there, the twelve slowest: {}",
    slowest.collect::<Vec<_>>().join(", ")
  );
  let list = |v: Vec<String>| v.iter().map(|v| format!("\n  {v}")).collect::<String>();
  let new = issues
    .iter()
    .filter(|(key, _)| !known.contains(*key))
    .map(|(key, what)| format!("{key} {what}"));
  let new = list(new.collect());
  let was = |key: &&String| tried.contains(key.rsplit_once('/').unwrap().0) && !issues.contains_key(*key);
  let gone = list(known.iter().filter(was).cloned().collect());
  let all = controls.iter().flat_map(Control::ways);
  let never = list(all.filter(|way| only.is_empty() && !tried.contains(way)).collect());
  assert!(
    new.is_empty() && gone.is_empty() && never.is_empty(),
    "not known:{new}\nno longer there:{gone}\nnever pressed:{never}\n"
  );
}

/// Presses Tab until it is where it began, and answers with the names of the places in between.
fn walk(t: &mut Test, controls: &[Control], state: &str) -> BTreeSet<String> {
  t.look();
  let stop = |t: &mut Test| {
    let s = t.state();
    let on = s["focus_key"].as_str().or(s["focus"].as_str());
    on.unwrap_or_else(|| panic!("Tab goes nowhere")).to_owned()
  };
  let mut stops: Vec<String> = Vec::new();
  loop {
    t.key("tab");
    let on = stop(t);
    if stops.first() == Some(&on) {
      break;
    }
    assert!(!stops.contains(&on), "Tab is held at {on}: {stops:?}");
    stops.push(on);
  }
  t.key("shift-tab");
  assert_eq!(stop(t), stops[stops.len() - 1], "Shift+Tab does not go back");
  let name = |on: &String| match on.as_str() {
    "tree" => "tree".to_owned(),
    "viewer" => "page".to_owned(),
    on => {
      let own = controls.iter().find(|c| is_of(on, &c.key) && there(&c.state, state));
      let own = own.unwrap_or_else(|| panic!("Tab comes to what is not in the list: {on}"));
      own.name.split('@').next().unwrap().to_owned()
    }
  };
  stops.iter().map(name).collect()
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn tab_goes_to_every_control_and_on() {
  let (_, controls) = contracts();
  let (_dir, app, mut t) = start();
  let wanted = |states: &[&str]| {
    let of = controls
      .iter()
      .filter(|c| states.contains(&c.state.as_str()) && c.by_keys());
    of.map(|c| match c.name.split('@').next().unwrap() {
      "row" | "section" => "tree".to_owned(),
      id => id.to_owned(),
    })
    .collect::<BTreeSet<_>>()
  };
  let missed = |all: BTreeSet<String>, stops: &BTreeSet<String>| {
    let missed: Vec<_> = all.difference(stops).cloned().collect();
    assert!(missed.is_empty(), "Tab does not come to {missed:?}: {stops:?}");
  };
  t.ask(json!({"cmd": "layout", "state": "list", "double": false, "lost": false}));
  t.ask(json!({"cmd": "resize", "width": 1280, "height": 800}));
  t.ask(json!({"cmd": "tool", "name": "pen"}));
  t.idle();
  let stops = walk(&mut t, &controls, "list");
  missed(wanted(&["plain", "list"]), &stops);
  t.open("settings:0", "enter");
  let stops = walk(&mut t, &controls, "settings");
  missed(wanted(&["plain", "settings", "appearance", "writing"]), &stops);
  stop(app, t.c);
}
