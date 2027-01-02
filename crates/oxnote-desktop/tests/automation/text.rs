//! Selecting typed text on the page, with the mouse, a pen, a finger and the keys.

use super::*;

pub const LINE: f32 = 248.0;

/// The app with these words in a text box at (520, 240), which is closed.
fn with_words(name: &str, words: &str) -> (TempDir, PathBuf, App, Client) {
  let (dir, notebook, _, app, mut c) = open_fixture(name);
  c.ok(json!({"cmd": "type", "x": 520.0, "y": 240.0, "text": words}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert!(state(&mut c)["text_caret"].is_null());
  (dir, notebook, app, c)
}

/// The point of the window over page point `at`.
fn over(c: &mut Client, at: (f32, f32)) -> (f32, f32) {
  let s = state(c);
  let ([left, top, ..], (x, y), k) = (rect_of(&s["canvas"]), origin(&s), logical_px_per_pt(&s));
  (
    (left + (f64::from(at.0) - x) * k) as f32,
    (top + (f64::from(at.1) - y) * k) as f32,
  )
}

fn button(c: &mut Client, phase: &str, at: (f32, f32), extra: Value) {
  let (x, y) = over(c, at);
  let mut event = json!({"cmd": "mouse", "phase": phase, "x": x, "y": y});
  event
    .as_object_mut()
    .unwrap()
    .extend(extra.as_object().unwrap().clone());
  c.ok(event);
}

pub fn press(c: &mut Client, at: (f32, f32), extra: Value) {
  button(c, "down", at, extra.clone());
  button(c, "up", at, extra);
}

fn selected(c: &mut Client) -> Option<String> {
  c.ok(json!({"cmd": "wait_idle"}));
  state(c)["text_caret"]["selected"].as_str().map(String::from)
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn hand_edits_the_title_and_undo_restores_it() {
  let (_dir, _, _, app, mut c) = open_fixture("title-hand");
  let before = state(&mut c)["page"].clone();
  c.ok(json!({"cmd":"tool", "name":"hand"}));
  press(&mut c, (65.0, 26.0), json!({}));
  assert!(!state(&mut c)["text_caret"].is_null());
  for key in ["ctrl-a", "x->x", "enter"] {
    c.ok(json!({"cmd":"key", "keys":key}));
  }
  c.ok(json!({"cmd":"wait_idle"}));
  assert_eq!(state(&mut c)["page"], "x");
  c.ok(json!({"cmd":"key", "keys":"ctrl-z"}));
  c.ok(json!({"cmd":"wait_idle"}));
  assert_eq!(state(&mut c)["page"], before);
  stop(app, c);
}

fn apart() {
  std::thread::sleep(Duration::from_millis(600));
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_mouse_selects_by_characters_words_and_paragraphs() {
  let (_dir, _, app, mut c) = with_words("text-mouse", "one two three");
  c.ok(json!({"cmd": "tool", "name": "text"}));
  let (start, end) = ((520.5, LINE), (700.0, LINE));
  button(&mut c, "down", start, json!({}));
  button(&mut c, "move", (560.0, LINE), json!({}));
  button(&mut c, "move", end, json!({}));
  assert_eq!(selected(&mut c).as_deref(), Some("one two three"));
  button(&mut c, "up", end, json!({}));
  apart();
  press(&mut c, start, json!({}));
  assert_eq!(selected(&mut c), None, "one press");
  press(&mut c, start, json!({}));
  assert_eq!(selected(&mut c).as_deref(), Some("one"), "two");
  press(&mut c, start, json!({}));
  assert_eq!(selected(&mut c).as_deref(), Some("one two three"), "three");
  apart();
  press(&mut c, start, json!({}));
  button(&mut c, "down", start, json!({}));
  button(&mut c, "move", end, json!({}));
  assert_eq!(
    selected(&mut c).as_deref(),
    Some("one two three"),
    "on by words from the second press"
  );
  button(&mut c, "up", end, json!({}));
  apart();
  press(&mut c, start, json!({}));
  apart();
  press(&mut c, (565.0, LINE), json!({"shift": true}));
  let more = selected(&mut c).unwrap();
  assert!(more.starts_with("one t"), "Shift: {more}");
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn ctrl_a_takes_the_whole_text_box() {
  let (_dir, notebook, app, mut c) = with_words("text-all", "one two");
  c.ok(json!({"cmd": "tool", "name": "text"}));
  press(&mut c, (524.0, LINE), json!({}));
  c.ok(json!({"cmd": "key", "keys": "end"}));
  c.ok(json!({"cmd": "key", "keys": "enter"}));
  c.ok(json!({"cmd": "key", "keys": "x->x"}));
  c.ok(json!({"cmd": "key", "keys": "ctrl-a"}));
  assert_eq!(selected(&mut c).as_deref(), Some("one two\nx"));
  c.ok(json!({"cmd": "key", "keys": "y->y"}));
  c.ok(json!({"cmd": "key", "keys": "ctrl-a"}));
  assert_eq!(selected(&mut c).as_deref(), Some("y"), "what is typed takes its place");
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  stop(app, c);
  assert!(has_text(&notebook, "y"));
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn the_right_button_takes_the_word_with_any_tool_which_comes_back() {
  let (_dir, notebook, app, mut c) = with_words("text-right", "one two three");
  let before = strokes(&notebook);
  let right = json!({"button": "right"});
  c.ok(json!({"cmd": "tool", "name": "pen"}));
  press(&mut c, (524.0, LINE), right.clone());
  assert_eq!(selected(&mut c).as_deref(), Some("one"));
  assert_eq!(state(&mut c)["tool"], "text");
  c.ok(json!({"cmd": "key", "keys": "ctrl-a"}));
  press(&mut c, (524.0, LINE), right.clone());
  assert_eq!(
    selected(&mut c).as_deref(),
    Some("one two three"),
    "what it is in stays"
  );
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  c.ok(json!({"cmd": "wait_idle"}));
  let s = state(&mut c);
  assert_eq!((&s["tool"], &s["text_caret"]), (&json!("pen"), &Value::Null));
  // beside the text nothing happens
  press(&mut c, (700.0, 500.0), right.clone());
  c.ok(json!({"cmd": "wait_idle"}));
  let s = state(&mut c);
  assert_eq!((&s["tool"], &s["text_caret"]), (&json!("pen"), &Value::Null));
  // but it closes the box that is open
  press(&mut c, (524.0, LINE), right.clone());
  assert_eq!(state(&mut c)["tool"], "text");
  press(&mut c, (700.0, 500.0), right.clone());
  c.ok(json!({"cmd": "wait_idle"}));
  let s = state(&mut c);
  assert_eq!((&s["tool"], &s["text_caret"]), (&json!("pen"), &Value::Null));
  // the next press there draws
  press(&mut c, (524.0, LINE), right);
  button(&mut c, "down", (700.0, 500.0), json!({}));
  button(&mut c, "move", (720.0, 510.0), json!({}));
  button(&mut c, "up", (720.0, 510.0), json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  let s = state(&mut c);
  assert_eq!((&s["tool"], &s["text_caret"]), (&json!("pen"), &Value::Null));
  assert_eq!(quit(app, c, &notebook), before + 1);
}

/// With the hand a pen writes and a finger does not: so it is for the press that closes the box as well.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn beside_text_picked_with_the_hand_a_pen_writes_and_a_finger_does_not() {
  let (_dir, notebook, app, mut c) = with_words("text-hand", "one two three");
  let before = strokes(&notebook);
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  for kind in ["touch", "pen"] {
    press(&mut c, (524.0, LINE), json!({"button": "right"}));
    assert_eq!(selected(&mut c).as_deref(), Some("one"));
    for (phase, x) in [("down", 700.0), ("move", 740.0), ("up", 740.0)] {
      c.ok(pointer(kind, phase, &[(x, 500.0)], json!({})));
    }
    c.ok(json!({"cmd": "wait_idle"}));
    let s = state(&mut c);
    assert_eq!((&s["tool"], &s["text_caret"]), (&json!("hand"), &Value::Null), "{kind}");
  }
  assert_eq!(quit(app, c, &notebook), before + 1, "the pen alone");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_pen_and_a_finger_take_words_with_two_presses() {
  let (_dir, _, app, mut c) = with_words("text-twice", "one two three");
  c.ok(json!({"cmd": "tool", "name": "text"}));
  for (kind, from) in [("touch", 1000.0), ("pen", 5000.0)] {
    for t in [from, from + 250.0] {
      for (phase, t) in [("down", t), ("up", t + 40.0)] {
        c.ok(json!({"cmd": "pointer", "kind": kind, "phase": phase,
          "samples": [{"x": 524.0, "y": LINE, "t_ms": t}]}));
      }
    }
    assert_eq!(selected(&mut c).as_deref(), Some("one"), "{kind}");
    c.ok(json!({"cmd": "key", "keys": "escape"}));
  }
  stop(app, c);
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn while_edits_are_paused_text_is_selected_and_nothing_is_typed() {
  let (dir, notebook, app, c) = with_words("text-select-paused", "one two three");
  stop(app, c);
  // part of the own log is only in the cloud
  let own = std::fs::read_dir(notebook.join("log"))
    .unwrap()
    .map(|e| e.unwrap().path())
    .find(|p| !p.ends_with(DEVICE))
    .unwrap();
  std::fs::write(own.join(".00000009.jsonl.icloud"), "").unwrap();
  let (app, mut c) = start_fixture(&dir, &notebook);
  c.ok(json!({"cmd": "tool", "name": "text"}));
  for _ in 0..2 {
    press(&mut c, (524.0, LINE), json!({}));
  }
  assert_eq!(selected(&mut c).as_deref(), Some("one"));
  press(&mut c, (700.0, 500.0), json!({}));
  c.ok(json!({"cmd": "wait_idle"}));
  assert_eq!(
    state(&mut c)["text_caret"]["selected"].as_str(),
    Some("one"),
    "no new box"
  );
  c.ok(json!({"cmd": "key", "keys": "x->x"}));
  c.ok(json!({"cmd": "key", "keys": "ctrl-a"}));
  assert_eq!(selected(&mut c).as_deref(), Some("one two three"), "nothing is typed");
  let status = state(&mut c)["status"].clone();
  assert!(status.as_str().unwrap().contains("paused"), "{status}");
  stop(app, c);
}

/// A pen always writes, unless the text tool was chosen: on the word, and where the box is empty.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_pen_writes_on_picked_text() {
  let (_dir, notebook, app, mut c) = with_words("text-pen", "one two three");
  let before = strokes(&notebook);
  c.ok(json!({"cmd": "tool", "name": "pencil"}));
  c.ok(json!({"cmd": "tool", "name": "hand"}));
  for (x, tool) in [(524.0, "hand"), (600.0, "hand"), (524.0, "text")] {
    c.ok(json!({"cmd": "tool", "name": tool}));
    press(&mut c, (524.0, LINE), json!({"button": "right"}));
    assert_eq!(selected(&mut c).as_deref(), Some("one"));
    for (phase, x) in [("down", x), ("move", x + 15.0), ("up", x + 15.0)] {
      c.ok(pointer("pen", phase, &[(x, LINE)], json!({})));
    }
    c.ok(json!({"cmd": "wait_idle"}));
    let s = state(&mut c);
    assert_eq!(s["tool"], tool);
    assert_eq!(s["text_caret"].is_null(), tool == "hand", "{tool}");
  }
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  assert_eq!(quit(app, c, &notebook), before + 2, "not with the text tool");
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_press_on_another_page_is_a_first_one() {
  let (dir, notebook, app, c) = with_words("text-page", "one two three");
  stop(app, c);
  {
    let mut store = Store::open(FsStorage::new(&notebook), Uuid::parse_str(DEVICE).unwrap()).unwrap();
    let section = store.notebook().sections()[0].1.id;
    store.apply(vec![page_op(section, "Second", "z0")], 0).unwrap();
  }
  let (app, mut c) = start_fixture(&dir, &notebook);
  let tap = |c: &mut Client, t: f64| {
    for (phase, t) in [("down", t), ("up", t + 10.0)] {
      c.ok(json!({"cmd": "pointer", "kind": "pen", "phase": phase,
        "samples": [{"x": 524.0, "y": LINE, "t_ms": t}]}));
    }
  };
  c.ok(json!({"cmd": "tool", "name": "text"}));
  tap(&mut c, 5000.0);
  c.ok(json!({"cmd": "page", "index": 1}));
  c.ok(json!({"cmd": "wait_idle"}));
  c.ok(json!({"cmd": "page", "index": 0}));
  c.ok(json!({"cmd": "wait_idle"}));
  tap(&mut c, 5300.0);
  assert_eq!(selected(&mut c), None);
  tap(&mut c, 5600.0);
  assert_eq!(selected(&mut c).as_deref(), Some("one"));
  c.ok(json!({"cmd": "key", "keys": "escape"}));
  stop(app, c);
}

/// Where a press beside the text opens no other box, it only closes the one that is open.
#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn a_press_beside_the_text_of_a_read_only_file_closes_its_box() {
  let dir = TempDir::new("text-read-only");
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
  let (app, mut c) = start_fixture(&dir, &source);
  let [left, top, width, height] = rect_of(&state(&mut c)["canvas"]);
  let click = |c: &mut Client, (x, y): (f64, f64)| {
    for phase in ["down", "up"] {
      c.ok(json!({"cmd": "mouse", "phase": phase, "x": x, "y": y}));
    }
    c.ok(json!({"cmd": "wait_idle"}));
    !state(c)["text_caret"].is_null()
  };
  c.ok(json!({"cmd": "tool", "name": "text"}));
  let places = (2..19).flat_map(|i| (1..10).map(move |k| (f64::from(k) / 10.0, f64::from(i) / 20.0)));
  let places: Vec<_> = places.map(|(x, y)| (left + width * x, top + height * y)).collect();
  let word = places.iter().copied().find(|p| click(&mut c, *p)).expect("typed text");
  let beside = places.iter().rev().copied().find(|p| !click(&mut c, *p));
  assert!(beside.is_some(), "a press beside {word:?} closes the box");
  stop(app, c);
}
