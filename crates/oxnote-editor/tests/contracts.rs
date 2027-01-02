//! The contract cases of `contracts/` against the shared rules. The desktop runs the same files through its translation
//! and its automation channel.

use std::collections::BTreeSet;

use oxnote_core::{Block, BlockContent, InkTool, Notebook, Page, Point, Section, SectionEntry, SectionId};
use oxnote_editor::capability::{Host, Need, missing};
use oxnote_editor::pen::{PenButtons, PenFlags, PenStep, PenTip, usages_erase};
use oxnote_editor::shortcuts::{ALT, Action, CTRL, Key, Place, SHIFT, TYPES, find, mods};
use oxnote_editor::{Editor, PointerKind, Sample, TextHit, Tool, ToolKeys};
use oxnote_store::{MemoryStorage, Store, into_ops};
use serde_json::Value;

fn cases(text: &str) -> Vec<Value> {
  let file: Value = serde_json::from_str(text).unwrap();
  file["cases"].as_array().unwrap().clone()
}

fn is(e: &Value, name: &str) -> bool {
  e[name].as_bool().unwrap_or(false)
}

#[test]
fn every_need_of_a_case_is_known_and_the_desktop_runs_them_all() {
  let files = [
    include_str!("../contracts/pen-buttons.json"),
    include_str!("../contracts/tool-keys.json"),
    include_str!("../contracts/shortcuts.json"),
  ];
  let mut used = Vec::new();
  for case in files.into_iter().flat_map(cases) {
    for name in case["needs"].as_array().into_iter().flatten() {
      let need = Need::named(name.as_str().unwrap()).unwrap_or_else(|| panic!("{name}"));
      assert_eq!(missing(Host::Desktop, need), None);
      used.push(need);
    }
  }
  assert!(Need::ALL.iter().all(|n| used.contains(n)), "no case needs one of them");
}

/// What is pressed has a place that the layout test reads, or `not_read` says why it has none there.
#[test]
fn every_control_that_is_pressed_is_read_by_the_layout_too() {
  let [pressed, layout]: [Value; 2] = [
    include_str!("../contracts/controls.json"),
    include_str!("../contracts/layout.json"),
  ]
  .map(|text| serde_json::from_str(text).unwrap());
  fn ids(file: &Value) -> BTreeSet<&str> {
    let all = file["controls"].as_array().unwrap().iter();
    all.map(|c| c["id"].as_str().unwrap()).collect()
  }
  let (pressed, read) = (ids(&pressed), ids(&layout));
  let mut told = read.clone();
  for v in layout["not_read"].as_array().unwrap() {
    assert!(v["why"].as_str().is_some_and(|why| !why.is_empty()), "no reason: {v}");
    assert!(
      v["as"].is_null() || v["as"].as_str().is_some_and(|id| read.contains(id)),
      "not read either: {v}"
    );
    for id in v["ids"].as_array().unwrap().iter().map(|id| id.as_str().unwrap()) {
      assert!(pressed.contains(id), "not pressed any more: {id}");
      assert!(told.insert(id), "told twice: {id}");
    }
  }
  let missing: Vec<_> = pressed.difference(&told).collect();
  assert!(missing.is_empty(), "neither read nor in `not_read`: {missing:?}");
}

#[test]
fn what_a_host_lacks_is_the_same_for_tests_that_are_not_in_rust() {
  let file: Value = serde_json::from_str(include_str!("../contracts/missing.json")).unwrap();
  for host in Host::ALL {
    let lacks = Need::ALL
      .into_iter()
      .filter_map(|need| Some((need.name().to_owned(), missing(host, need)?.into())));
    assert_eq!(file[host.name()], Value::Object(lacks.collect()));
  }
}

#[test]
fn shortcuts() {
  for case in cases(include_str!("../contracts/shortcuts.json")) {
    let held = |name: &str| case["held"].as_array().unwrap().iter().any(|h| h == name);
    let types = case.get("types").is_some();
    let mods = mods(held("ctrl"), held("meta"), held("alt"), held("shift"), types);
    let place = match case["place"].as_str().unwrap() {
      "page" => Place::Page,
      "panel" => Place::Panel,
      "text" => Place::TextBox,
      "list" => Place::PageList,
      "settings" => Place::Settings,
      other => panic!("{other}"),
    };
    let key = Key::pressed(case["key"].as_str().unwrap(), case["code"].as_str().unwrap_or(""), mods);
    for (host, desktop) in [("desktop", true), ("web", false)] {
      let found = key.and_then(|key| find(place, mods, key, desktop));
      let found = found.map(|a: Action| format!("{a:?}"));
      assert_eq!(found.as_deref(), case[host].as_str(), "{host}: {case}");
    }
  }
}

#[test]
fn pen_buttons() {
  for case in cases(include_str!("../contracts/pen-buttons.json")) {
    let mut pen = PenButtons::default();
    let mut shown = false;
    let (mut draws, mut strokes) = (false, 0);
    for e in case["events"].as_array().unwrap() {
      let at = format!("{}: {e}", case["name"]);
      if let Some(report) = e.get("report") {
        pen.reports(report.as_bool());
      }
      if is(e, "lost") {
        pen.ends();
      }
      let tip = match e["tip"].as_str().unwrap() {
        "air" => PenTip::Air,
        "lands" => PenTip::Lands,
        "on" => PenTip::On,
        other => panic!("{other}"),
      };
      let kind = pen.kind(PenFlags::new(is(e, "barrel"), is(e, "eraser")));
      let name = if kind == PointerKind::Eraser { "eraser" } else { "pen" };
      assert_eq!(e["kind"], name, "{at}");
      if let Some(now) = pen.shows(kind, true) {
        assert_ne!(now, shown, "told once, {at}");
        shown = now;
      }
      assert_eq!(is(e, "shows"), shown, "{at}");
      let step = match pen.step(kind, tip, e["t"].as_u64().unwrap() as u32) {
        PenStep::Air => "air",
        PenStep::Begins => "begins",
        PenStep::GoesOn => "goes_on",
        PenStep::Restarts => "restarts",
        PenStep::Switches => "switches",
        PenStep::Lifts => "lifts",
      };
      assert_eq!(e["step"], step, "{at}");
      strokes += u32::from(draws && matches!(step, "lifts" | "switches" | "begins"));
      draws = kind == PointerKind::Pen && (draws || step != "air") && step != "lifts";
    }
    assert_eq!(case["strokes"], strokes, "{}", case["name"]);
  }
}

#[test]
fn the_reports_of_a_pen_that_erase() {
  // an S Pen: in range, tip down, button while hovering, button with the tip down
  assert!(!usages_erase(&[0x32]));
  assert!(!usages_erase(&[0x32, 0x42]));
  assert!(usages_erase(&[0x32, 0x3c]));
  assert!(usages_erase(&[0x32, 0x3c, 0x45]));
}

#[test]
fn a_pen_that_acts_as_the_mouse_shows_no_eraser() {
  let mut pen = PenButtons::default();
  assert_eq!(pen.shows(PointerKind::Eraser, false), None);
  assert_eq!(pen.shows(PointerKind::Eraser, true), Some(true));
  assert_eq!(pen.shows(PointerKind::Eraser, false), Some(false));
}

fn tool(name: &str) -> Option<Tool> {
  match name {
    "pen" => Some(Tool::Pen),
    "pencil" => Some(Tool::Pencil),
    "highlighter" => Some(Tool::Highlighter),
    "eraser" => Some(Tool::Eraser),
    "lasso" => Some(Tool::Lasso),
    "text" => Some(Tool::Text),
    "hand" => None,
    other => panic!("{other}"),
  }
}

fn editor() -> Editor<MemoryStorage> {
  let mut nb = Notebook::new("t");
  let page = Page::new("a");
  let id = page.id;
  nb.entries.push(SectionEntry::Section(Section {
    id: SectionId::new(),
    name: "S".into(),
    color: None,
    pages: vec![page],
  }));
  let mut store = Store::create(MemoryStorage::default(), nb.id, uuid::Uuid::from_u128(1)).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  let mut editor = Editor::new(store);
  editor.open_page(id).unwrap();
  editor
}

/// With a real editor behind it, as every host has one: which tool a stroke is drawn with shows in what is stored.
#[test]
fn tool_keys() {
  for case in cases(include_str!("../contracts/tool-keys.json")) {
    let mut ed = editor();
    let mut keys = ToolKeys::default();
    let mut selected = tool(case["start"].as_str().unwrap());
    let set = |ed: &mut Editor<MemoryStorage>, tool: Option<Tool>| {
      let tool = tool.unwrap_or_else(|| ed.pen_tool());
      ed.set_tool(tool).unwrap();
    };
    set(&mut ed, selected);
    let mut settings = false;
    for e in case["events"].as_array().unwrap() {
      let at = format!("{}: {e}", case["name"]);
      let t = e["t"].as_u64().unwrap() as u32;
      let typing = ed.text_caret().is_some();
      let keeps = typing || ed.in_gesture() && ed.drag_offset().is_some();
      let mods = match e["mods"].as_str() {
        None => 0,
        Some("shift") => SHIFT,
        Some("ctrl") => CTRL,
        Some("alt") => ALT,
        Some("altgr") => CTRL | ALT | TYPES,
        Some(other) => panic!("{other}"),
      };
      let letter = |name: &str| e[name].as_str().map(|k| Key::named(k).unwrap());
      let place = match (settings, typing) {
        (true, _) => Place::Settings,
        (_, true) => Place::TextBox,
        _ => Place::Page,
      };
      let now = if let Some(key) = letter("press") {
        let action = find(place, mods, key, true);
        assert_eq!(action == Some(Action::Undo), e.get("undone").is_some(), "{at}");
        if action == Some(Action::Undo) {
          assert!(ed.undo().unwrap(), "{at}");
        }
        let pressed = action.and_then(Action::tool);
        pressed.and_then(|tool| keys.press(tool, selected, keeps, t)).map(Some)
      } else if let Some(key) = letter("release") {
        let released = find(Place::Page, 0, key, true).and_then(Action::tool);
        released.and_then(|tool| keys.release(tool, t, keeps))
      } else if letter("repeat").is_some() {
        None
      } else if let Some(name) = e["choose"].as_str() {
        keys.chosen();
        Some(tool(name))
      } else if e["focus"] == "lost" {
        keys.blur(keeps)
      } else if e["text"] == "opens" {
        keys.used();
        ed.text_click(Point::new(50., 50.)).unwrap();
        None
      } else if e["text"] == "picked" {
        let text = [Point::new(50., 50.), Point::new(54., 54.)];
        ed.text_click(text[0]).unwrap();
        ed.text_insert("word").unwrap();
        ed.text_blur().unwrap();
        let under = |_, _| {
          Some(TextHit {
            item: 0,
            offset: 1,
            under: 1,
            inside: true,
          })
        };
        assert!(ed.text_pick(text[1], under).unwrap(), "{at}");
        keys.picked(selected).map(Some)
      } else if e["text"] == "closes" {
        ed.text_blur().unwrap();
        (!is(e, "at_once")).then(|| keys.freed()).flatten()
      } else if let Some(change) = e["settings"].as_str() {
        settings = change == "opens";
        None
      } else if is(e, "selects") {
        keys.used();
        ed.pointer_down(PointerKind::Pen, Sample::new(130., 110., t)).unwrap();
        ed.pointer_up().unwrap();
        assert_eq!(ed.selection().len(), 1, "{at}");
        None
      } else if e["drag"] == "begins" {
        keys.used();
        ed.pointer_down(PointerKind::Pen, Sample::new(130., 110., t)).unwrap();
        ed.pointer_move(&[Sample::new(180., 110., t)]).unwrap();
        None
      } else if e["drag"] == "ends" {
        ed.pointer_up().unwrap();
        assert!(!ed.in_gesture(), "{at}");
        (!is(e, "at_once")).then(|| keys.freed()).flatten()
      } else if e["stroke"] == "begins" {
        let at = if is(e, "on_text") { 54. } else { 100. };
        let inside = ed.typing_at(Point::new(at, at));
        let mut back = None;
        if keys.tool_for(selected, PointerKind::Pen, inside) != selected {
          ed.text_blur().unwrap();
          back = keys.freed();
          set(&mut ed, back.unwrap());
        }
        keys.used();
        ed.pointer_down(PointerKind::Pen, Sample::new(at, at, t)).unwrap();
        back
      } else {
        ed.pointer_move(&[Sample::new(160., 120., t)]).unwrap();
        ed.pointer_up().unwrap();
        let ink = |b: &Block| match &b.content {
          BlockContent::Ink(ink) => ink.strokes.last().map(|s| s.tool),
          _ => None,
        };
        let drew = ed.page().unwrap().blocks.iter().filter_map(ink).next_back();
        let expected = match e["drew"].as_str().unwrap() {
          "pen" => InkTool::Pen,
          "pencil" => InkTool::Pencil,
          other => panic!("{other}"),
        };
        assert_eq!(drew, Some(expected), "{at}");
        None
      };
      if let Some(now) = now {
        selected = now;
        set(&mut ed, now);
      }
      if !is(e, "at_once") {
        assert_eq!(selected, tool(e["tool"].as_str().unwrap()), "{at}");
      }
    }
  }
}
