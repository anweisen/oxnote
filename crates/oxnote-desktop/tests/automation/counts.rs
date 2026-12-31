//! What an action costs the interface (M25-1), with 3000 pages and with 300. `web/test/counts.js` counts the same
//! actions in the browser.

use oxnote_core::synthetic::{Hard, hard_notebook};

use super::*;

/// `built` of the title bar, the page list and the pen dock, the drawings of the canvas, the rows of the list that were
/// built, and those made from the notebook, on screen or not.
const NAMES: [&str; 6] = [
  "title_bar",
  "tree_pane",
  "dock",
  "canvas_draws",
  "tree_rows",
  "tree_walked",
];
type Counts = [u64; NAMES.len()];

struct Limit {
  action: &'static str,
  most: Counts,
  /// Must be above 0, or the counter does not count.
  rises: &'static [&'static str],
  /// Grows with the number of pages today. An entry goes when that is repaired.
  grows: &'static [&'static str],
}

const fn limit(action: &'static str, most: Counts, rises: &'static [&'static str]) -> Limit {
  Limit {
    action,
    most,
    rises,
    grows: &[],
  }
}

/// The counts of today, as "at most".
const LIMITS: [Limit; 9] = [
  limit("stroke", [0, 0, 0, 63, 0, 0], &["canvas_draws"]),
  limit("page scroll", [0, 0, 0, 12, 0, 0], &["canvas_draws"]),
  limit("list step", [0, 1, 0, 0, 20, 0], &["tree_pane", "tree_rows"]),
  limit("list jump", [0, 1, 0, 0, 20, 0], &["tree_pane", "tree_rows"]),
  Limit {
    grows: &["tree_walked"],
    ..limit("new name", [2, 2, 0, 2, 40, 6440], &["title_bar", "tree_walked"])
  },
  Limit {
    grows: &["tree_walked"],
    ..limit("new page", [0, 2, 0, 2, 40, 6460], &["tree_walked"])
  },
  limit("resize inside", [10, 11, 11, 10, 220, 0], &["dock"]),
  limit("resize over", [10, 11, 11, 10, 220, 0], &["dock"]),
  limit("menu", [5, 3, 3, 0, 60, 0], &["title_bar"]),
];

fn read(c: &mut Client) -> Counts {
  let s = c.ok(json!({"cmd": "stats"}));
  let n = |v: &Value| v.as_u64().unwrap_or_else(|| panic!("not counted: {s}"));
  let [title, tree, dock] = [0, 1, 2].map(|i| n(&s["built"][i]));
  let [draws, rows, walked] = ["canvas_draws", "tree_rows", "tree_walked"].map(|k| n(&s[k]));
  [title, tree, dock, draws, rows, walked]
}

/// The counts once nothing is drawn any more: idle, and the same in several answers on end.
fn settled(c: &mut Client) -> Counts {
  let started = Instant::now();
  let (mut last, mut same) = (read(c), 0);
  while same < 5 {
    assert!(started.elapsed() < QUICK, "the window is drawn again and again");
    std::thread::sleep(Duration::from_millis(10));
    c.ok(json!({"cmd": "wait_idle"}));
    let now = read(c);
    same = if now == last { same + 1 } else { 0 };
    last = now;
  }
  last
}

fn until(c: &mut Client, what: &str, there: impl Fn(&Value) -> bool) {
  let started = Instant::now();
  loop {
    let s = state(c);
    if there(&s) {
      return;
    }
    assert!(started.elapsed() < 2 * QUICK, "{what}: {s}");
    std::thread::sleep(Duration::from_millis(10));
  }
}

struct Run {
  c: Client,
  /// Another device in the same folder.
  other: Store<FsStorage>,
  section: SectionId,
  page: oxnote_core::PageId,
  /// Makes names and places that are new.
  n: usize,
}

impl Run {
  fn width(&mut self, width: f32) {
    let was = state(&mut self.c)["size_px"].clone();
    self.c.ok(json!({"cmd": "resize", "width": width, "height": 700.0}));
    until(&mut self.c, "the new width", |s| s["size_px"] != was);
  }

  fn list(&mut self, dy: f32) {
    let top = side(&state(&mut self.c)["canvas"], 1);
    self
      .c
      .ok(json!({"cmd": "scroll_window", "x": 100.0, "y": top + 200.0, "dy": dy}));
  }

  /// Puts the window where the action begins.
  fn prepare(&mut self, action: &str) {
    match action {
      "stroke" => {
        self.c.ok(json!({"cmd": "tool", "name": "pen"}));
        // the first one starts a new layer
        pen_stroke(&mut self.c, json!({}));
        self.c.ok(pen("down", &[(100.0, 200.0)]));
      }
      "list step" => self.list(-3200.0),
      "list jump" => self.list(1e6),
      "resize inside" => self.width(890.0),
      "resize over" => self.width(850.0),
      _ => {}
    }
  }

  fn act(&mut self, action: &str) {
    let c = &mut self.c;
    match action {
      "stroke" => one_by_one(
        c,
        (0..60).map(|i| pen("move", &[(101.0 + 3.0 * i as f32, 200.0 + 10.0 * (i % 2) as f32)])),
      ),
      "page scroll" => one_by_one(
        c,
        (0..10).map(|i| {
          let dy = if i < 5 { -20.0 } else { 20.0 };
          json!({"cmd": "wheel", "x": 400.0, "y": 300.0, "dy": dy, "unit": "pixels"})
        }),
      ),
      "list step" | "list jump" => {
        let before = read(c)[4];
        self.list(if action == "list step" { -64.0 } else { -1e6 });
        let started = Instant::now();
        while read(&mut self.c)[4] == before {
          assert!(started.elapsed() < QUICK, "{action}: the list does not scroll");
          std::thread::sleep(Duration::from_millis(10));
        }
      }
      "new name" => {
        self.n += 1;
        let title = format!("Named {}", self.n);
        let op = Op::UpdatePage {
          id: self.page,
          title: Some(title.clone()),
          level: None,
          section: None,
          pos: None,
          modified_ms: None,
        };
        self.other.apply(vec![op], 0).unwrap();
        until(&mut self.c, "the new name", |s| s["page"] == title.as_str());
      }
      "new page" => {
        self.n += 1;
        let rows = state(c)["tree_rows"].as_u64().unwrap();
        let op = page_op(self.section, "New", &format!("z{:03}5", self.n));
        self.other.apply(vec![op], 0).unwrap();
        until(&mut self.c, "the new page", |s| s["tree_rows"] == rows + 1);
      }
      "resize inside" => (1..=10).for_each(|i| self.width(890.0 + 6.0 * i as f32)),
      // the title bar and the panels change at 820
      "resize over" => (1..=10).for_each(|i| self.width(850.0 - 6.0 * i as f32)),
      "menu" => {
        let closed = state(c)["card"].clone();
        let (x, y) = centre(&state(c)["sync_button"]);
        c.ok(json!({"cmd": "click", "x": x, "y": y}));
        until(c, "the menu", |s| s["card"] == "sync");
        c.ok(json!({"cmd": "wait_idle"}));
        c.ok(json!({"cmd": "key", "keys": "escape"}));
        until(c, "no menu", |s| s["card"] == closed);
      }
      _ => unreachable!("{action}"),
    }
  }

  /// The fewest of some tries: GPUI draws all of a window again when it gets or loses the focus or the pointer, which
  /// the windows of other tests cause.
  fn count(&mut self, limit: &Limit) -> Counts {
    const TRIES: usize = 6;
    let mut least = [u64::MAX; NAMES.len()];
    for _ in 0..TRIES {
      self.prepare(limit.action);
      let before = settled(&mut self.c);
      self.act(limit.action);
      let after = settled(&mut self.c);
      if limit.action == "stroke" {
        self.c.ok(pen("up", &[]));
      }
      let counts: Counts = std::array::from_fn(|i| after[i] - before[i]);
      if counts.iter().sum::<u64>() < least.iter().fold(0, |a: u64, b| a.saturating_add(*b)) {
        least = counts;
      }
      if counts.iter().zip(limit.most).all(|(n, most)| *n <= most) {
        return counts;
      }
    }
    least
  }
}

fn counts_with(pages: usize) -> Vec<Counts> {
  let dir = TempDir::new("counts");
  let notebook = dir.join("many.oxnote");
  let nb = hard_notebook(Hard::Many(pages));
  let SectionEntry::Group(group) = &nb.entries[0] else {
    panic!("a group first")
  };
  let SectionEntry::Section(section) = &group.entries[0] else {
    panic!("a section in it")
  };
  let (section, page) = (section.id, section.pages[0].id);
  let mut store = Store::create(FsStorage::new(&notebook), nb.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(nb), 0).unwrap();
  drop(store);
  let other = Store::open(FsStorage::new(&notebook), Uuid::from_u128(0xc0)).unwrap();
  let (app, c) = start_fixture(&dir, &notebook);
  let mut run = Run {
    c,
    other,
    section,
    page,
    n: 0,
  };
  // a fade has as many frames as the machine draws
  run
    .c
    .ok(json!({"cmd": "sync_preview", "state": null, "reduced_motion": true}));
  run.width(1000.0);
  let counts = LIMITS.iter().map(|l| run.count(l)).collect();
  stop(app, run.c);
  counts
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn an_action_builds_no_more_than_today() {
  let [many, few] = std::thread::scope(|s| {
    [3_000, 300]
      .map(|n| s.spawn(move || counts_with(n)))
      .map(|t| t.join().unwrap())
  });
  let mut wrong = String::new();
  println!("{:14} {NAMES:?}", "");
  for ((limit, many), few) in LIMITS.iter().zip(&many).zip(&few) {
    println!("{:14} {many:?} with 3000 pages, {few:?} with 300", limit.action);
    for (i, name) in NAMES.iter().enumerate() {
      let mut say = |what: String| wrong += &format!("  {}: {name} {what}\n", limit.action);
      let (most, n) = (limit.most[i], many[i].max(few[i]));
      if n > most {
        say(format!("{n}, at most {most}"));
      }
      if limit.rises.contains(name) && many[i].min(few[i]) == 0 {
        say("does not count".into());
      }
      match (many[i] > 3 * few[i] + 10, limit.grows.contains(name)) {
        (true, false) => say(format!("grows with the pages: {} and {}", few[i], many[i])),
        (false, true) => say("does not grow any more: take it out of `grows`".into()),
        _ => {}
      }
    }
  }
  assert!(wrong.is_empty(), "{wrong}");
}
