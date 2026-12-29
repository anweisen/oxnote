//! The contract cases of `contracts/` against the shared rules. The desktop runs the same files through its translation
//! and its automation channel.

use oxnote_editor::PointerKind;
use oxnote_editor::pen::{PenButtons, PenFlags, PenStep, PenTip, usages_erase};
use serde_json::Value;

fn cases(text: &str) -> Vec<Value> {
  let file: Value = serde_json::from_str(text).unwrap();
  file["cases"].as_array().unwrap().clone()
}

fn is(e: &Value, name: &str) -> bool {
  e[name].as_bool().unwrap_or(false)
}

#[test]
fn pen_buttons() {
  for case in cases(include_str!("../contracts/pen-buttons.json")) {
    let mut pen = PenButtons::default();
    let mut shown = false;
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
    }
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
