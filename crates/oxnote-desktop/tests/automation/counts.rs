//! What an action costs the interface (M25-1), with 3000 pages and with 300. `web/test/counts.js` counts the same
//! actions in the browser.

use oxnote_core::synthetic::{Hard, hard_notebook};

use super::*;

/// `built` of the title bar, the page list and the pen dock, the drawings of the canvas, the times GPUI drew all of the
/// window without its caches, the rows of the list that were built, and those made from the notebook, on screen or not.
const NAMES: [&str; 7] = [
  "title_bar",
  "tree_pane",
  "dock",
  "canvas_draws",
  "refreshes",
  "tree_rows",
  "tree_walked",
];
type Counts = [u64; NAMES.len()];
const REFRESHES: usize = 4;
const WALKED: usize = 6;

/// GPUI draws all of the window again when the focus or the pointer comes or goes, which the windows of other tests
/// cause. An action with more of those than its own is done again, and the quietest try counts: what the app itself does
/// is in every try, so one more than today's is too many.
const TRIES: usize = 20;
const ROW: f64 = 32.0;

struct Limit {
  action: &'static str,
  /// Of the first five; the parts are built once more in each refresh.
  most: [u64; 5],
  /// How often all rows are made from the notebook. Grows with the pages today; goes to 0 when that is repaired.
  walks: u64,
  /// Must be above 0, or the counter does not count. Each has a case for that, and one whose case is repaired away
  /// needs another.
  rises: &'static [&'static str],
}

const fn limit(action: &'static str, most: [u64; 5], walks: u64, rises: &'static [&'static str]) -> Limit {
  Limit {
    action,
    most,
    walks,
    rises,
  }
}

/// The counts of today, as "at most".
const LIMITS: [Limit; 10] = [
  // two more than samples, for the timer that snaps a stroke held still
  limit("stroke", [0, 0, 0, 62, 0], 0, &["canvas_draws"]),
  limit("page scroll", [0, 0, 0, 10, 0], 0, &["canvas_draws"]),
  // two rows on. GPUI keeps none in reserve, unlike the web: any step builds all rows in view anew
  limit("list step", [0, 1, 0, 0, 0], 0, &["tree_pane", "tree_rows"]),
  limit("new name", [2, 2, 0, 2, 0], 2, &["title_bar", "tree_walked"]),
  limit("new page", [0, 2, 0, 2, 0], 2, &["tree_walked"]),
  limit("resize inside", [0, 1, 1, 10, 10], 0, &["canvas_draws", "refreshes"]),
  limit("resize over", [1, 1, 1, 10, 10], 0, &["canvas_draws", "dock"]),
  // the tools no longer fit: drawn with the arrows at once, not in a second picture
  limit("resize to arrows", [0, 0, 1, 1, 1], 0, &["canvas_draws"]),
  limit("menu", [2, 0, 0, 0, 3], 0, &["title_bar"]),
  // the last one: what tells that it came to the end is collected in each frame from then on
  limit(JUMP, [0, 1, 0, 0, 0], 0, &["tree_pane", "tree_rows"]),
];
const JUMP: &str = "list jump";

fn read(c: &mut Client) -> Counts {
  let s = c.ok(json!({"cmd": "stats"}));
  let n = |v: &Value| v.as_u64().unwrap_or_else(|| panic!("not counted: {s}"));
  let [title, tree, dock] = [0, 1, 2].map(|i| n(&s["built"][i]));
  let [draws, refreshes, rows, walked] = ["canvas_draws", "refreshes", "tree_rows", "tree_walked"].map(|k| n(&s[k]));
  [title, tree, dock, draws, refreshes, rows, walked]
}

/// The counts once nothing is drawn any more: idle, and the same in several answers on end.
fn settled(c: &mut Client) -> Counts {
  let started = Instant::now();
  let (mut last, mut same) = (read(c), 0);
  while same < 5 {
    assert!(started.elapsed() < ANSWER, "the window is drawn again and again");
    std::thread::sleep(Duration::from_millis(10));
    c.ok(json!({"cmd": "wait_idle"}));
    let now = read(c);
    same = if now == last { same + 1 } else { 0 };
    last = now;
  }
  last
}

/// What an action cost, and what its limits depend on.
struct Cost {
  counts: Counts,
  /// The most rows that one building of the list may make, and all rows of the notebook.
  screen: u64,
  rows: u64,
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
  /// Until the canvas is drawn at this width, however late or in how many steps the window system says so.
  fn width(&mut self, width: f32) {
    self
      .c
      .ok(json!({"cmd": "resize", "width": width, "height": 700.0, "only": true}));
    until(&mut self.c, "the new width", |s| {
      (side(&s["canvas"], 0) + side(&s["canvas"], 2) - width).abs() < 1.0
    });
  }

  /// Scrolls the list by `dy` and waits until its top is where `there` says.
  fn list(&mut self, dy: f32, there: impl Fn(f64) -> bool) {
    let top = side(&state(&mut self.c)["canvas"], 1);
    self
      .c
      .ok(json!({"cmd": "scroll_window", "x": 100.0, "y": top + 200.0, "dy": dy}));
    until(&mut self.c, "the list scrolls", |s| {
      there(s["tree_top"].as_f64().unwrap())
    });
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
      "list step" => {
        self.list(1e6, |top| top == 0.0);
        self.list(-3200.0, |top| top == 3200.0);
      }
      JUMP => self.list(1e6, |top| top == 0.0),
      "page scroll" => {
        self
          .c
          .ok(json!({"cmd": "wheel", "x": 400.0, "y": 300.0, "dy": 200.0, "unit": "pixels"}));
      }
      "resize inside" => self.width(890.0),
      "resize over" => self.width(1290.0),
      "resize to arrows" => self.width(800.0),
      _ => {}
    }
  }

  fn act(&mut self, action: &str) {
    let c = &mut self.c;
    match action {
      "stroke" => {
        for i in 0..60 {
          let at = (101.0 + 3.0 * i as f32, 200.0 + 10.0 * (i % 2) as f32);
          assert_eq!(c.ok(pen("move", &[at]))["inking"], true, "a stroke is drawn");
          c.ok(json!({"cmd": "wait_idle"}));
        }
      }
      "page scroll" => {
        let from = origin(&state(c));
        one_by_one(
          c,
          (0..10).map(|_| json!({"cmd": "wheel", "x": 400.0, "y": 300.0, "dy": -20.0, "unit": "pixels"})),
        );
        assert_ne!(origin(&state(c)), from, "the page scrolled");
      }
      "list step" => self.list(-64.0, |top| top == 3264.0),
      JUMP => self.list(-1e6, |top| top > 3264.0),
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
      "resize inside" => {
        let from = state(c)["canvas"].clone();
        (1..=10).for_each(|i| self.width(890.0 + 6.0 * i as f32));
        let to = state(&mut self.c)["canvas"].clone();
        assert_eq!([&from[0], &from[1]], [&to[0], &to[1]], "the layout stays");
      }
      // below 1280 the tools lose their names, up to 1120 the commands
      "resize over" => {
        let bars = |c: &mut Client| {
          let s = state(c);
          ["title_bar", "dock"].map(|bar| s[bar].as_str().unwrap().contains(": Icons"))
        };
        assert_eq!(bars(c), [false; 2]);
        (1..=10).for_each(|i| self.width(1290.0 - 18.0 * i as f32));
        assert_eq!(bars(&mut self.c), [true; 2], "the layout changes");
      }
      "resize to arrows" => {
        let arrows = |c: &mut Client| state(c)["dock"].as_str().unwrap().contains("scrolls: true");
        assert!(!arrows(c));
        self.width(680.0);
        assert!(arrows(&mut self.c));
      }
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

  /// The last row is seen whole.
  fn at_end(&mut self) {
    let rows = state(&mut self.c)["tree_rows"].as_u64().unwrap();
    self.c.ok(json!({"cmd": "layout_again"}));
    let started = Instant::now();
    let layout = loop {
      let v = self.c.ok(json!({"cmd": "read_layout"}));
      if !v["size"].is_null() {
        break v;
      }
      assert!(started.elapsed() < QUICK, "not drawn");
    };
    let last = format!("row:{}", rows - 1);
    let row = layout["controls"]
      .as_array()
      .unwrap()
      .iter()
      .find(|v| v["key"] == last.as_str());
    let row = row.unwrap_or_else(|| panic!("the jump does not come to {last}: {}", state(&mut self.c)["tree_top"]));
    let edges = |r: &Value| [side(r, 1), side(r, 1) + side(r, 3)];
    let ([top, bottom], [above, below]) = (edges(&row["rect"]), edges(&row["clip"]));
    assert!(top >= above - 0.5 && bottom <= below + 0.5, "not at the end: {row}");
  }

  fn count(&mut self, limit: &Limit) -> Cost {
    let mut best = self.once(limit);
    for _ in 1..TRIES {
      if best.counts[REFRESHES] <= limit.most[REFRESHES] {
        break;
      }
      let next = self.once(limit);
      if next.counts[REFRESHES] < best.counts[REFRESHES] {
        best = next;
      }
    }
    best
  }

  fn once(&mut self, limit: &Limit) -> Cost {
    self.prepare(limit.action);
    let before = settled(&mut self.c);
    let from = state(&mut self.c);
    self.act(limit.action);
    let after = settled(&mut self.c);
    let to = state(&mut self.c);
    if limit.action == "stroke" {
      self.c.ok(pen("up", &[]));
    }
    let height = f64::from(side(&from["canvas"], 3).max(side(&to["canvas"], 3)));
    Cost {
      counts: std::array::from_fn(|i| after[i] - before[i]),
      // cut off at both ends, and the one GPUI measures
      screen: (height / ROW) as u64 + 3,
      rows: to["tree_rows"].as_u64().unwrap(),
    }
  }
}

fn counts_with(pages: usize) -> Vec<Cost> {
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
  // Measure cached views without a connected accessibility client. Include the touch switch so the tools
  // overflow at 680 px without crossing the 672 px breakpoint for the page list and title bar.
  let (app, c) = start_fixture_env(
    &dir,
    &notebook,
    &[("OXNOTE_TEST_CACHED_VIEWS", "1"), ("OXNOTE_PEN_INPUT", "1")],
  );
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
  run.at_end();
  stop(app, run.c);
  counts
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn an_action_builds_no_more_than_today() {
  let never = NAMES
    .iter()
    .filter(|name| !LIMITS.iter().any(|l| l.rises.contains(name)));
  assert_eq!(never.count(), 0, "a counter that never has to rise");
  let [many, few] = std::thread::scope(|s| {
    [3_000, 300]
      .map(|n| s.spawn(move || counts_with(n)))
      .map(|t| t.join().unwrap())
  });
  let mut wrong = String::new();
  println!("{:14} {NAMES:?}", "");
  for (l, costs) in LIMITS.iter().zip(many.iter().zip(&few)) {
    let mut say = |what: String| wrong += &format!("  {}: {what}\n", l.action);
    let (many, few) = (costs.0.counts, costs.1.counts);
    println!("{:14} {many:?} with 3000 pages, {few:?} with 300", l.action);
    for cost in [costs.0, costs.1] {
      let [_, tree, _, _, refreshes, ..] = cost.counts;
      let [title, list, dock, draws, own] = l.most;
      let most = [
        title + refreshes,
        list + refreshes,
        dock + refreshes,
        draws,
        own,
        tree * cost.screen,
        l.walks * cost.rows,
      ];
      for ((name, n), most) in NAMES.iter().zip(cost.counts).zip(most) {
        if n > most {
          say(format!("{name} {n}, at most {most}, with {} rows", cost.rows));
        }
        if l.rises.contains(name) && n == 0 {
          say(format!("{name} does not count"));
        }
      }
    }
    // no other limit depends on the number of pages
    if l.walks > 0 && many[WALKED] <= 3 * few[WALKED] {
      say("tree_walked does not grow any more: lower `walks`".into());
    }
  }
  assert!(wrong.is_empty(), "{wrong}");
}
