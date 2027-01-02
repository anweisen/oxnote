//! What handles a press in the desktop app goes through `OnPress::on_press`, which tells the tests of the control
//! (`oxnote-desktop/src/app/press.rs`). The rest is listed here, with how often it is there and why. It counts these
//! calls by their names: one that moves within its file, or another way to hear of a press, is not noticed.

use std::path::{Path, PathBuf};

use crate::Finding;

const APP: &str = "crates/oxnote-desktop/src";

const HANDLERS: [&str; 13] = [
  "on_click",
  "on_aux_click",
  "on_mouse_down",
  "on_any_mouse_down",
  "on_mouse_up",
  "on_any_mouse_up",
  "on_mouse_down_out",
  "on_mouse_up_out",
  "on_mouse_pressure",
  "capture_mouse_pressure",
  "capture_any_mouse_down",
  "capture_any_mouse_up",
  "on_mouse_event",
];

/// Does nothing but leave the focus where it is.
const KEEPS_FOCUS: &str = ".on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())";

const ELSEWHERE: &[(&str, &str, usize, &str)] = &[
  (
    "app/press.rs",
    "on_click",
    2,
    "on_press itself, in the app and in tests",
  ),
  (
    "app.rs",
    "on_mouse_down",
    2,
    "the finger button: a long press and the right button open its menu",
  ),
  ("app.rs", "on_mouse_up", 1, "the finger button: the end of a long press"),
  ("app.rs", "on_any_mouse_down", 1, "the page"),
  (
    "app.rs",
    "capture_any_mouse_down",
    1,
    "the window: a press beside the settings or the list over the page closes them",
  ),
  (
    "app.rs",
    "capture_any_mouse_up",
    2,
    "the window and the page: a drag ends wherever it is let go",
  ),
  (
    "app.rs",
    "on_mouse_up_out",
    5,
    "the finger button: the end of a long press; the window and the page: a drag ends outside too",
  ),
  (
    "app/around.rs",
    "on_mouse_down",
    1,
    "the edge of the page list: it is dragged",
  ),
  (
    "app/around.rs",
    "on_mouse_event",
    2,
    "the edge of the page list follows the mouse until it is let go",
  ),
  ("app/card.rs", "on_mouse_event", 1, "a press beside a menu closes it"),
  (
    "app/chrome.rs",
    "on_click",
    1,
    "the title bar, which the system would move",
  ),
  (
    "app/chrome.rs",
    "on_mouse_down",
    5,
    "the sync button, as the finger button; the title bar; the edges of the window",
  ),
  (
    "app/chrome.rs",
    "on_mouse_up",
    3,
    "the sync button, the title bar drag and the Windows system menu",
  ),
  (
    "app/chrome.rs",
    "on_mouse_up_out",
    1,
    "the sync button: the end of a long press",
  ),
  (
    "app/hints.rs",
    "on_mouse_down",
    1,
    "a cut-off title: a long press with a finger shows its tooltip",
  ),
  (
    "app/hints.rs",
    "on_mouse_up",
    1,
    "a cut-off title: the end of a long press",
  ),
  (
    "app/hints.rs",
    "on_mouse_up_out",
    1,
    "a cut-off title: the end of a long press outside",
  ),
  (
    "app/hints.rs",
    "on_mouse_event",
    3,
    "a tooltip follows the pointer and goes with a press",
  ),
];

pub fn check(files: &[(PathBuf, Vec<u8>)]) -> Vec<Finding> {
  let mut findings = Vec::new();
  let mut seen = 0;
  for (path, bytes) in files {
    let Ok(name) = path.strip_prefix(APP) else { continue };
    let name = name.to_string_lossy().replace('\\', "/");
    let text = String::from_utf8_lossy(bytes);
    let lines = text
      .lines()
      .enumerate()
      .filter(|(_, l)| !l.trim_start().starts_with("//"));
    let lines: Vec<_> = lines.map(|(i, l)| (i + 1, l.replace(KEEPS_FOCUS, ""))).collect();
    for handler in HANDLERS {
      let call = format!(".{handler}(");
      let there = lines.iter().flat_map(|(n, line)| line.matches(&call).map(|_| *n));
      let there: Vec<usize> = there.collect();
      let listed = ELSEWHERE.iter().find(|(file, h, ..)| *file == name && *h == handler);
      seen += usize::from(listed.is_some());
      let wanted = listed.map_or(0, |(_, _, n, _)| *n);
      if there.len() != wanted {
        let line = there.last().copied().unwrap_or(0);
        let what = format!(
          "{} times {handler}, {wanted} are listed: use OnPress::on_press, or list it",
          there.len()
        );
        findings.push(Finding {
          path: path.clone(),
          line,
          what,
        });
      }
    }
  }
  if seen != ELSEWHERE.len() {
    let what = "a file in the list of xtask/src/clicks.rs is gone".into();
    findings.push(Finding {
      path: Path::new(APP).into(),
      line: 0,
      what,
    });
  }
  findings
}

#[cfg(test)]
mod tests {
  use super::*;

  fn app(more: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    for (file, handler, n, _) in ELSEWHERE {
      let path = Path::new(APP).join(file);
      let text = format!("d.{handler}(x);\n").repeat(*n);
      match files.iter_mut().find(|(p, _)| *p == path) {
        Some((_, all)) => all.extend(text.bytes()),
        None => files.push((path, text.into_bytes())),
      }
    }
    files.push((Path::new(APP).join("app/new.rs"), more.as_bytes().to_vec()));
    files
  }

  #[test]
  fn only_the_listed_handlers_pass() {
    assert_eq!(check(&app("d.on_press(\"new\", act)")), []);
    assert_eq!(check(&app(&format!("d\n  {KEEPS_FOCUS}"))), []);
    let found = check(&app("\nd.on_click(act)"));
    assert_eq!((found.len(), found[0].line), (1, 2), "{found:?}");
    assert_eq!(check(&app("d.on_mouse_down(MouseButton::Left, act)")).len(), 1);
    assert_eq!(check(&app("d.on_mouse_down_out(act)")).len(), 1);
    // the call that is let through hides nothing beside it
    assert_eq!(check(&app(&format!("d{KEEPS_FOCUS}.on_click(act)"))).len(), 1);
    let found = check(&app(&format!("d{KEEPS_FOCUS}.on_mouse_down(MouseButton::Left, act)")));
    assert_eq!(found.len(), 1, "{found:?}");
  }

  #[test]
  fn each_call_of_a_line_counts() {
    let with = |line: &str| {
      let mut files = app("");
      let press = files.iter_mut().find(|(p, _)| p.ends_with("app/press.rs")).unwrap();
      press.1 = line.into();
      check(&files).len()
    };
    assert_eq!(with("d.on_click(a).on_click(b)"), 0);
    assert_eq!(with("d.on_click(a).on_click(b).on_click(c)"), 1);
  }

  #[test]
  fn what_is_listed_and_gone_is_found() {
    let mut files = app("");
    files[0].1.clear();
    assert_eq!(check(&files).len(), 1);
    files.remove(0);
    assert_eq!(check(&files).len(), 1);
  }
}
