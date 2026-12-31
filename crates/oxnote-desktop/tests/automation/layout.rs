//! The layout of the desktop, read from the running app at every size of `oxnote-editor/contracts/layout.json`. The rules
//! are those of `web/test/layout.js`, in the same words.

use std::collections::{BTreeMap, BTreeSet};

use oxnote_core::synthetic::{Hard, hard_notebook};

use super::*;

/// Narrower windows have the commands under "More".
const MORE_BELOW: u32 = 1140;

fn fixture(dir: &Path, kind: Hard) -> PathBuf {
  let book = hard_notebook(kind);
  let path = dir.join("layout.oxnote");
  let mut store = Store::create(FsStorage::new(&path), book.id, Uuid::parse_str(DEVICE).unwrap()).unwrap();
  store.apply(into_ops(book), 0).unwrap();
  path
}

/// The layout in this size, once it is drawn.
fn drawn(c: &mut Client, size: [u32; 2]) -> Value {
  let start = Instant::now();
  loop {
    let v = c.ok(json!({"cmd": "read_layout"}));
    if v["size"] == json!(size.map(f64::from)) {
      return v;
    }
    assert!(start.elapsed() < QUICK, "{size:?}: {v}");
  }
}

fn within([x, y, w, h]: [f64; 4], [a, b, width, height]: [f64; 4]) -> bool {
  x >= a - 0.5 && y >= b - 0.5 && x + w <= a + width + 0.5 && y + h <= b + height + 0.5
}

/// Opens `state` and reads it, scrolled down as far as something is hidden below.
fn read(c: &mut Client, state: &str, profile: &str, size: [u32; 2]) -> Vec<Value> {
  c.ok(json!({"cmd": "layout", "state": state, "double": profile == "double", "lost": profile == "de"}));
  let mut frames = vec![drawn(c, size)];
  while let Some(frame) = frames.last()
    && let Some([x, y, w, h]) = frame["controls"].as_object().unwrap().values().find_map(|v| {
      let ([_, top, _, height], clip) = (rect_of(&v["rect"]), rect_of(&v["clip"]));
      let below = top + height > clip[1] + clip[3] + 0.5;
      // the window itself does not scroll
      (below && clip[2] < f64::from(size[0]) - 0.5).then_some(clip)
    })
  {
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    c.ok(json!({"cmd": "trackpad", "pad": "scroll", "phase": "move", "x": x, "y": y, "d": -h / 2.0}));
    c.ok(json!({"cmd": "layout_again"}));
    let next = drawn(c, size);
    if next["controls"] == frame["controls"] {
      break;
    }
    frames.push(next);
  }
  frames
}

/// What a frame has of a control.
struct Area<'a> {
  id: &'a str,
  key: &'a str,
  /// A part around controls, not one itself.
  region: bool,
  rect: [f64; 4],
  clip: [f64; 4],
  covered: bool,
  cut: bool,
}

/// Whether two areas to hit share more than half a pixel, as far as they are seen.
fn overlap(a: &Area, b: &Area) -> bool {
  let shared = |i: usize| {
    let side = |r: &[f64; 4]| (r[i], r[i] + r[i + 2]);
    let all = [&a.rect, &a.clip, &b.rect, &b.clip].map(side);
    all.iter().fold(f64::MAX, |v, s| v.min(s.1)) - all.iter().fold(f64::MIN, |v, s| v.max(s.0))
  };
  shared(0) > 0.5 && shared(1) > 0.5
}

/// The cases a pattern `profile/width/height` with `*` for any names: every one must have the problem.
fn named(cases: &BTreeSet<String>, patterns: &Value) -> BTreeSet<String> {
  let mut all = BTreeSet::new();
  for pattern in patterns.as_array().into_iter().flatten() {
    let pattern = pattern.as_str().unwrap();
    let fits = |case: &str| pattern.split('/').zip(case.split('/')).all(|(p, c)| p == "*" || p == c);
    let some: Vec<_> = cases.iter().filter(|c| fits(c)).cloned().collect();
    assert!(!some.is_empty(), "no case {pattern}");
    all.extend(some);
  }
  all
}

#[derive(Default)]
struct Results {
  found: BTreeSet<String>,
  issues: BTreeSet<String>,
  cases: BTreeSet<String>,
}

impl Results {
  fn scan(&mut self, contract: &Value, state: &str, profile: &str, [w, h]: [u32; 2], frames: &[Value]) {
    let case = format!("{profile}/{w}/{h}");
    self.cases.insert(case.clone());
    let case = format!("{case}/{state}");
    let touch = profile == "touch";
    let mut keys = Vec::new();
    for control in contract["controls"].as_array().unwrap() {
      let Some(key) = control["desktop"].as_str() else {
        continue;
      };
      let id = control["id"].as_str().unwrap();
      if control["sync"]
        .as_str()
        .is_some_and(|sync| (sync == "seen") != (profile == "de"))
      {
        continue;
      }
      let under = control["via"].as_str().filter(|_| w < MORE_BELOW);
      let state_of = under.or(control["state"].as_str()).unwrap();
      if state_of != state || id == "more" && w >= MORE_BELOW {
        continue;
      }
      keys.push((id, key, control["region"] == true));
    }
    let mut best = BTreeMap::new();
    let mut fail = |rule: &str, id: &str| self.issues.insert(format!("{case}/{rule}/{id}"));
    for frame in frames {
      let mut areas = Vec::new();
      for (key, v) in frame["controls"].as_object().unwrap() {
        let family = |k: &str| key == k || k.ends_with([':', '-']) && key.starts_with(k);
        let Some(&(id, _, region)) = keys.iter().find(|(_, k, _)| family(k)) else {
          continue;
        };
        let [covered, cut] = ["covered", "cut"].map(|k| v[k] == true);
        let [rect, clip] = ["rect", "clip"].map(|k| rect_of(&v[k]));
        areas.push(Area {
          id,
          key,
          region,
          rect,
          clip,
          covered,
          cut,
        });
      }
      for (i, a) in areas.iter().enumerate() {
        for b in areas[..i].iter().filter(|b| !a.region && !b.region && overlap(a, b)) {
          let (a, b) = (a.id.min(b.id), a.id.max(b.id));
          fail("overlap", &format!("{a}+{b}"));
        }
      }
      // read where it is seen whole, if it is anywhere
      for a in areas {
        if !best.get(a.key).is_some_and(|(whole, _)| *whole) {
          best.insert(a.key, (within(a.rect, a.clip), a));
        }
      }
    }
    for &(id, key, _) in &keys {
      assert!(best.values().any(|(_, a)| a.id == id), "{case}: missing {key}");
      self.found.insert(id.to_owned());
    }
    for (
      whole,
      Area {
        id,
        region,
        rect,
        covered,
        cut,
        ..
      },
    ) in best.values()
    {
      let [_, _, width, height] = *rect;
      if !whole || !within(*rect, [0.0, 0.0, w.into(), h.into()]) {
        fail("outside", id);
      }
      if *region {
        continue;
      }
      if *covered {
        fail("covered", id);
      }
      if *cut {
        fail("cut", id);
      }
      let small = match *id {
        "row" | "expand" => height < if touch { 34.0 } else { 26.0 },
        _ => width.min(height) < if touch { 44.0 } else { 32.0 },
      };
      if small {
        fail("small", id);
      }
    }
    if state == "list" && frames[0]["sideways"] == true {
      fail("sideways", "tree");
    }
    let [_, _, width, height] = rect_of(&frames[0]["canvas"]);
    if matches!(state, "settings" | "list" | "sync") && width.min(height) < 200.0 {
      fail("canvas", state);
    }
  }
}

#[test]
#[cfg_attr(not(gui_test), ignore = "needs a display: build with OXNOTE_GUI_TEST=1 and the GUI")]
fn layout_at_every_size() {
  let contract: Value = serde_json::from_str(include_str!("../../../oxnote-editor/contracts/layout.json")).unwrap();
  let list = |v: &Value| v.as_array().unwrap().clone();
  let sizes: Vec<[u32; 2]> = serde_json::from_value(contract["sizes"].clone()).unwrap();
  let few = [[320, 568], [768, 1024], [1280, 800]];
  assert!(few.iter().all(|size| sizes.contains(size)));
  let edges: Vec<u32> = serde_json::from_value(contract["breakpoints"]["desktop"].clone()).unwrap();
  let edges = edges.iter().flat_map(|w| [w - 1, *w, w + 1].map(|w| [w, 800]));
  let all: Vec<_> = sizes.iter().copied().chain(edges).collect();
  // what the desktop has no controls for
  let states: Vec<_> = list(&contract["states"])
    .iter()
    .map(|s| s.as_str().unwrap().to_owned())
    .filter(|s| {
      let any = |c: &Value| c["state"] == **s && !c["desktop"].is_null();
      list(&contract["controls"]).iter().any(any)
    })
    .collect();
  assert_eq!(states, ["plain", "list", "settings", "menu", "sync"]);
  let mut results = Results::default();
  for (profile, kind, sizes) in [
    ("mouse", Hard::OnePage, &all[..]),
    ("touch", Hard::OnePage, &few),
    ("double", Hard::OnePage, &few),
    ("de", Hard::OnePage, &few),
    ("pseudo", Hard::OnePage, &few),
    ("long-titles", Hard::LongTitles, &[few[0], few[2]]),
    ("scripts", Hard::Scripts, &[few[0], few[2]]),
    ("deep", Hard::Deep, &[few[0], few[2]]),
  ] {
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
    ];
    let (app, mut c) = start_fixture_env(&dir, &path, &env);
    c.ok(json!({"cmd": "tool", "name": "pen"}));
    for &[w, h] in sizes {
      c.ok(json!({"cmd": "resize", "width": w, "height": h}));
      let more = (w < MORE_BELOW).then_some("more");
      for state in states.iter().map(String::as_str).chain(more) {
        let frames = read(&mut c, state, profile, [w, h]);
        results.scan(&contract, state, profile, [w, h], &frames);
      }
    }
    stop(app, c);
  }
  for control in list(&contract["controls"]) {
    if control["desktop"].is_null() {
      assert!(
        control["missing"].as_str().is_some_and(|v| !v.is_empty()),
        "no reason: {control}"
      );
    } else {
      assert!(
        results.found.contains(control["id"].as_str().unwrap()),
        "missing {control}"
      );
    }
  }
  let known: BTreeSet<String> = list(&contract["known"])
    .iter()
    .filter(|k| k["host"] == "desktop")
    .flat_map(|k| {
      assert!(k["why"].as_str().is_some_and(|v| !v.is_empty()), "no reason: {k}");
      let [state, rule] = ["state", "rule"].map(|key| k[key].as_str().unwrap());
      let (cases, except) = (named(&results.cases, &k["cases"]), named(&results.cases, &k["except"]));
      let cases: Vec<_> = cases.difference(&except).collect();
      let ids = list(&k["ids"]);
      assert!(!cases.is_empty() && !ids.is_empty(), "names nothing: {k}");
      let ids = ids.iter().map(|id| id.as_str().unwrap());
      let all = ids.flat_map(|id| cases.iter().map(move |c| format!("{c}/{state}/{rule}/{id}")));
      all.collect::<Vec<_>>()
    })
    .collect();
  let list = |v: Vec<&String>| v.iter().map(|v| format!("\n  {v}")).collect::<String>();
  let (new, gone) = (results.issues.difference(&known), known.difference(&results.issues));
  let (new, gone) = (list(new.collect()), list(gone.collect()));
  assert!(
    new.is_empty() && gone.is_empty(),
    "not known:{new}\nno longer there:{gone}\n"
  );
}
