//! Every control of `oxnote-editor/contracts/controls.json` is pressed in every way it has, and does what the list says
//! and nothing else. The rules are those of `web/test/controls.js`, in the same words. A control that is not in the
//! list fails, and one of the list that is never seen.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use oxnote_core::PageId;
use oxnote_editor::{Editor, PdfInsert};

use super::*;

const PAUSE: Duration = Duration::from_secs(3);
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
  let pages: Vec<_> = ["One", "Two", "Three", "Lecture"].map(Page::new).into();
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
      ("language", settings["language"].clone()),
      ("page", s["page"].clone()),
      ("folded", s["folded"].clone()),
      ("rows", s["tree_rows"].clone()),
      ("view", view),
      ("edits", s["undone"].clone()),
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
    let list = matches!(control.state.as_str(), "list");
    let state = if list { "list" } else { "plain" };
    let width = if matches!(control.state.as_str(), "narrow" | "more") {
      900
    } else {
      1280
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
      "plain" | "list" | "narrow" => {}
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
        self.ask(json!({"cmd": "notice", "message": "Not closed", "close": true}));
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

/// Whether what the list names came, and the name of what it changed.
fn met(effect: &str, before: &Read, now: &Read) -> (bool, String) {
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
  let right = value == "*" || new == value;
  let came = new != old
    && match verb {
      "edits" => true,
      "asks" => new.as_array().and_then(|v| v.last()) == Some(&json!(rest)),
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
}

fn press(t: &mut Test, control: &Control, key: &str, how: &str) -> Result<Outcome, &'static str> {
  let (before, _) = t.read();
  let by_key = matches!(how, "enter" | "space");
  let at = if by_key {
    if !t.reach(control, key) {
      return Err("tab");
    }
    None
  } else {
    Some(t.place(key).ok_or("missing")?)
  };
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
    came = met(&control.effect, &before, &t.read().0).0;
    ms = start.elapsed().as_secs_f64() * 1000.0;
  }
  if how == "long" {
    t.mouse(&["up"], at.unwrap(), button, "touch");
  }
  t.idle();
  let (now, s) = t.read();
  let mut own = String::new();
  if control.effect != "nothing" {
    let (still, name) = met(&control.effect, &before, &now);
    (came, own) = (came && still, name);
  }
  // the same read in another way
  let same = |k: &str| own == "tool" && matches!(k, "color" | "width" | "pressure");
  let others = now
    .keys()
    .copied()
    .filter(|k| *k != own && now[k] != before[k] && !same(k))
    .map(|k| (k, format!("{} -> {}", before[k], now[k])));
  let mut focus = match (s["focus_key"].as_str(), s["focus"].as_str()) {
    (_, Some("card")) => vec!["menu".into()],
    (_, Some("tree")) => vec!["list".into()],
    (_, Some("viewer")) | (None, None) => vec!["page".into()],
    (Some(on), _) => {
      let mut names = vec![on.split(':').next().unwrap().to_owned()];
      names.extend((on == key).then(|| "self".into()));
      names
    }
    (None, Some(name)) => vec![name.split(':').next().unwrap().replace("_button", "")],
  };
  if s["settings_open"] == true && !matches!(focus[0].as_str(), "page" | "settings") {
    focus.push("in-settings".into());
  }
  Ok(Outcome {
    ms,
    came,
    value: now.get(own.as_str()).cloned().unwrap_or_default(),
    others: others.collect(),
    focus,
  })
}

/// Apps that share the list.
const APPS: usize = 4;

#[derive(Default)]
struct Found {
  issues: BTreeMap<String, String>,
  times: Vec<(f64, String)>,
  pressed: BTreeSet<String>,
}

/// Takes one control after the other, until all are pressed.
fn press_all(controls: &[Control], only: &str, next: &AtomicUsize) -> Found {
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
  let mut t = Test {
    c,
    notebook: path,
    shared,
    conflicts: 0,
    drawn: None,
  };
  let mut found = Found::default();
  let Found { issues, times, pressed } = &mut found;
  while let Some(control) = controls.get(next.fetch_add(1, Ordering::Relaxed)) {
    if !control.name.contains(only) {
      continue;
    }
    let mut fail = |how: &str, rule: &str, what: String| {
      issues.insert(format!("{}/{how}/{rule}", control.name), what);
    };
    for how in &control.press {
      t.enter(control, how);
      let seen = t.look();
      let exact = |key: &str| controls.iter().any(|c| c.key == key && c.state == control.state);
      let listed = |key: &&String| controls.iter().any(|c| is_of(key, &c.key)) || key.as_str() == "sync-panel";
      let new: Vec<_> = seen.keys().filter(|key| !listed(key)).collect();
      assert!(new.is_empty(), "{}: not in the list: {new:?}", control.name);
      let mine = |key: &&String| is_of(key, &control.key) && (control.key == **key || !exact(key));
      let mut keys: Vec<_> = seen.keys().filter(mine).cloned().collect();
      // the first page is the open one
      let rows = control.effect == "toggles:page=*";
      if rows && !keys.is_empty() {
        keys.remove(0);
      }
      if keys.is_empty() {
        fail(how, "missing", String::new());
        continue;
      }
      let family = control.effect.ends_with("=*");
      // the first way presses all of a kind, the others one
      let n = if family && matches!(how.as_str(), "click" | "touch") {
        keys.len()
      } else {
        1
      };
      let mut values = Vec::new();
      for (i, key) in keys.iter().enumerate().take(n) {
        if i > 0 {
          t.enter(control, how);
        }
        // a choice is made from another one
        if family && !rows {
          t.click(&keys[(i + 1) % keys.len()], "click");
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
          if t.reach(control, key) {
            fail(how, "enabled", String::new());
          }
          t.ask(json!({"cmd": "tab_to", "key": "page"}));
        }
        let outcome = match press(&mut t, control, key, how) {
          Ok(outcome) => outcome,
          Err(rule) => {
            fail(how, rule, String::new());
            continue;
          }
        };
        pressed.insert(control.name.clone());
        if !outcome.came {
          fail(how, "effect", outcome.value.to_string());
        } else {
          times.push((outcome.ms, format!("{}/{how}", control.name)));
        }
        if family {
          if values.contains(&outcome.value) {
            fail(how, "same", outcome.value.to_string());
          }
          values.push(outcome.value);
        }
        for (other, what) in outcome.others {
          let menu = other == "menu" && control.state.ends_with("-menu");
          if !menu && !control.also.iter().any(|v| v == other) {
            fail(how, &format!("other:{other}"), what);
          }
        }
        let wanted = &control.focus[usize::from(matches!(how.as_str(), "enter" | "space"))];
        if !outcome.focus.contains(wanted) {
          fail(how, "focus", outcome.focus.join(","));
        }
      }
    }
  }
  stop(app, t.c);
  found
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn every_control_does_what_it_says() {
  let contract: Value = serde_json::from_str(include_str!("../../../oxnote-editor/contracts/controls.json")).unwrap();
  let layout: Value = serde_json::from_str(include_str!("../../../oxnote-editor/contracts/layout.json")).unwrap();
  let controls = listed(&contract, &layout);
  let only = std::env::var("OXNOTE_CONTROL").unwrap_or_default();
  let next = AtomicUsize::new(0);
  let found = std::thread::scope(|s| {
    let apps = [(); APPS].map(|()| s.spawn(|| press_all(&controls, &only, &next)));
    apps.map(|app| app.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
  });
  let mut issues = BTreeMap::new();
  let mut times = Vec::new();
  let mut pressed = BTreeSet::new();
  for found in found {
    issues.extend(found.issues);
    times.extend(found.times);
    pressed.extend(found.pressed);
  }
  times.sort_by(|a, b| b.0.total_cmp(&a.0));
  let slowest = times.iter().take(12).map(|(ms, what)| format!("{what} {ms:.0}"));
  println!(
    "ms until the effect is there, slowest first: {}",
    slowest.collect::<Vec<_>>().join(", ")
  );
  let mut known = BTreeSet::new();
  for k in contract["known"]
    .as_array()
    .unwrap()
    .iter()
    .filter(|k| k["host"] == "desktop")
  {
    assert!(!text(&k["why"]).is_empty(), "no reason: {k}");
    for (id, how) in texts(&k["ids"])
      .iter()
      .flat_map(|id| texts(&k["press"]).into_iter().map(move |how| (id, how)))
    {
      known.insert(format!("{id}/{how}/{}", text(&k["rule"])));
    }
  }
  let list = |v: Vec<String>| v.iter().map(|v| format!("\n  {v}")).collect::<String>();
  let new = issues
    .iter()
    .filter(|(key, _)| !known.contains(*key))
    .map(|(key, what)| format!("{key} {what}"));
  let new = list(new.collect());
  let part = |key: &&String| key.contains(&only);
  let gone = list(
    known
      .iter()
      .filter(part)
      .filter(|key| !issues.contains_key(*key))
      .cloned()
      .collect(),
  );
  let named = issues
    .keys()
    .map(|key| key.split('/').next().unwrap())
    .collect::<BTreeSet<_>>();
  let all = controls.iter().map(|c| &c.name).filter(part);
  let never = list(
    all
      .filter(|n| !pressed.contains(*n) && !named.contains(n.as_str()))
      .cloned()
      .collect(),
  );
  assert!(
    new.is_empty() && gone.is_empty() && never.is_empty(),
    "not known:{new}\nno longer there:{gone}\nnever pressed:{never}\n"
  );
}
