//! What a user does, as phases whose cost is taken on their own: picking a selection up may cost what moving it may not.

use oxnote_core::{BlockContent, Point};
use oxnote_editor::{Item, Tool};

use super::pages::{FREE, OWN_INK, OWN_STROKES, PICTURE_AT, TEXT_AT};
use super::{App, Work};

/// Name of the action, all its phases.
pub const ACTIONS: [&str; 19] = [
  "hover",
  "stroke",
  "highlighter",
  "erase",
  "lasso",
  "drag ink",
  "drag highlighter",
  "drag picture",
  "type",
  "undo",
  "wheel",
  "pan",
  "fling",
  "zoom in",
  "zoom out",
  "deep zoom",
  "jump",
  "switch",
  "undo held",
];

const MOVES: usize = 30;

fn wave(i: usize, from: (f32, f32)) -> Point {
  Point::new(from.0 + i as f32 * 4.0, from.1 + (i as f32 * 0.4).sin() * 12.0)
}

/// The phases `run` gives for `action`.
pub fn phases(action: &str) -> Vec<String> {
  let of = |parts: &[&str]| parts.iter().map(|p| format!("{action} {p}")).collect();
  match action {
    "hover" => of(&["pen", "pencil", "highlighter", "eraser", "lasso"]),
    "stroke" | "highlighter" => of(&["first", "write", "lift"]),
    "lasso" => of(&["draw", "close"]),
    "type" => of(&["click", "keys", "commit", "close", "after ink"]),
    "undo" => vec!["undo burst".into(), "redo burst".into()],
    "undo held" => vec!["undo held over scattered strokes".into()],
    a if a.starts_with("drag") => of(&["pick up", "move", "drop"]),
    a => vec![a.into()],
  }
}

/// Runs `action` on the page of `app` and gives the cost of each phase to `out`. The page is as before afterwards.
pub fn run(app: &mut App, action: &str, mut out: impl FnMut(&str, Work, &App)) {
  let mut phase = |app: &mut App, name: &str, f: &mut dyn FnMut(&mut App)| {
    let work = app.phase(f);
    out(name, work, app);
  };
  let mut undo = 0;
  match action {
    "hover" => {
      for (name, tool) in [
        ("hover pen", Tool::Pen),
        ("hover pencil", Tool::Pencil),
        ("hover highlighter", Tool::Highlighter),
        ("hover eraser", Tool::Eraser),
        ("hover lasso", Tool::Lasso),
      ] {
        app.set_tool(Some(tool));
        phase(app, name, &mut |a| {
          for i in 0..MOVES {
            a.step(|a| a.hover(wave(i, FREE)));
          }
        });
      }
    }
    "stroke" | "highlighter" => {
      app.set_tool(Some(if action == "stroke" {
        Tool::Pen
      } else {
        Tool::Highlighter
      }));
      // the first one starts a new layer
      phase(app, &format!("{action} first"), &mut |a| {
        a.gesture(&[wave(0, FREE), wave(1, FREE)])
      });
      phase(app, &format!("{action} write"), &mut |a| {
        a.step(|a| a.down(wave(0, FREE)));
        for i in 1..MOVES {
          a.step(|a| a.drag_to(wave(i, FREE)));
        }
      });
      phase(app, &format!("{action} lift"), &mut |a| a.step(App::up));
      undo = 2;
    }
    "erase" => {
      app.set_tool(Some(Tool::Eraser));
      phase(app, "erase", &mut |a| {
        let x = OWN_INK.0 + 50.0;
        a.step(|a| a.down(Point::new(x, OWN_INK.1 - 5.0)));
        for i in 0..MOVES {
          a.step(|a| a.drag_to(Point::new(x, OWN_INK.1 + i as f32)));
        }
        a.step(App::up);
      });
      undo = 1;
    }
    "lasso" => {
      app.set_tool(Some(Tool::Lasso));
      let (x, y) = (OWN_INK.0 - 10.0, OWN_INK.1 - 8.0);
      let (w, h) = (140.0, OWN_STROKES as f32 * 8.0 + 8.0);
      let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)];
      phase(app, "lasso draw", &mut |a| {
        a.step(|a| a.down(Point::new(x, y)));
        for side in corners.windows(2) {
          for i in 1..=8 {
            let t = i as f32 / 8.0;
            let ((x0, y0), (x1, y1)) = (side[0], side[1]);
            a.step(|a| a.drag_to(Point::new(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t)));
          }
        }
      });
      phase(app, "lasso close", &mut |a| a.step(App::up));
      assert!(
        !app.editor.selection().is_empty(),
        "the lasso selects the user's strokes"
      );
    }
    "drag ink" | "drag highlighter" | "drag picture" => {
      app.set_tool(Some(Tool::Lasso));
      let strokes = |(block, ids): &(_, Vec<_>)| ids.iter().map(|s| Item::Stroke(*block, *s)).collect::<Vec<_>>();
      let (items, grip) = match action {
        "drag ink" => (strokes(&app.page.pen), (OWN_INK.0 + 60.0, OWN_INK.1 + 30.0)),
        "drag highlighter" => (strokes(&app.page.highlighter), (OWN_INK.0 + 60.0, OWN_INK.1 + 108.0)),
        _ => (
          vec![Item::Block(app.page.picture)],
          (PICTURE_AT.0 + 50.0, PICTURE_AT.1 + 30.0),
        ),
      };
      app.select(items);
      phase(app, &format!("{action} pick up"), &mut |a| {
        a.step(|a| a.down(Point::new(grip.0, grip.1)));
        a.step(|a| a.drag_to(Point::new(grip.0 + 4.0, grip.1 + 4.0)));
      });
      assert!(app.editor.drag_offset().is_some(), "{action}: the selection moves");
      phase(app, &format!("{action} move"), &mut |a| {
        for i in 2..MOVES {
          a.step(|a| a.drag_to(Point::new(grip.0 + i as f32 * 4.0, grip.1 + i as f32 * 4.0)));
        }
      });
      phase(app, &format!("{action} drop"), &mut |a| a.step(App::up));
      undo = 1;
    }
    "type" => {
      app.set_tool(Some(Tool::Text));
      phase(app, "type click", &mut |a| {
        a.step(|a| a.edit(|e| e.text_click(Point::new(TEXT_AT.0 + 20.0, TEXT_AT.1 + 5.0))))
      });
      phase(app, "type keys", &mut |a| {
        for key in "box".chars() {
          a.step(|a| a.edit(|e| e.text_insert(&key.to_string())));
        }
      });
      phase(app, "type commit", &mut |a| {
        a.step(|a| {
          let now = a.now_ms() as i64 + 600;
          a.edit(|e| e.tick(now));
        });
      });
      phase(app, "type close", &mut |a| a.step(|a| a.edit(|e| e.text_blur())));
      app.set_tool(Some(Tool::Pen));
      for i in 0..2 {
        app.gesture(&[wave(i, FREE), wave(i + 1, FREE)]);
      }
      app.set_tool(Some(Tool::Text));
      phase(app, "type after ink", &mut |a| {
        a.step(|a| a.edit(|e| e.text_click(Point::new(TEXT_AT.0 + 20.0, TEXT_AT.1 + 5.0))))
      });
      app.edit(|e| e.text_blur());
      undo = 3;
    }
    "undo" => {
      app.set_tool(Some(Tool::Pen));
      let strokes = 20;
      app.step(|a| {
        for i in 0..strokes {
          let from = (FREE.0, FREE.1 + i as f32 * 3.0);
          a.down(wave(0, from));
          a.drag_to(wave(1, from));
          a.drag_to(wave(2, from));
          a.up();
        }
      });
      phase(app, "undo burst", &mut |a| a.step(|a| a.undo(strokes)));
      phase(app, "redo burst", &mut |a| a.step(|a| a.redo(strokes)));
      undo = strokes;
    }
    "undo held" => {
      app.set_tool(Some(Tool::Pen));
      let strokes = 24;
      app.step(|a| {
        for i in 0..strokes {
          let from = (FREE.0, FREE.1 + i as f32 * 3.0);
          a.down(wave(0, from));
          a.drag_to(wave(1, from));
          a.up();
        }
      });
      app.settle();
      // each lay between two that stay: more places than the page draws strokes at
      let page = app.editor.page().expect("page");
      let mut last = page.blocks.iter().rev().filter_map(|b| match &b.content {
        BlockContent::Ink(ink) => Some((b.id, &ink.strokes)),
        _ => None,
      });
      let (block, ink) = last.next().expect("the strokes just written");
      let ids = ink.iter().rev().take(strokes).skip(1).step_by(2);
      let apart: Vec<_> = ids.map(|s| Item::Stroke(block, s.id)).collect();
      assert_eq!(apart.len(), strokes / 2);
      for item in &apart {
        app.select(vec![*item]);
        app.edit(|e| e.delete_selection());
      }
      app.reprepare();
      phase(app, "undo held over scattered strokes", &mut |a| {
        for _ in &apart {
          a.step(|a| a.undo(1));
        }
        for _ in &apart {
          a.step(|a| a.redo(1));
        }
        for _ in &apart {
          a.step(|a| a.undo(1));
        }
      });
      undo = strokes;
    }
    "wheel" => phase(app, "wheel", &mut |a| {
      for _ in 0..4 {
        a.step(|a| {
          let now = a.now_ms();
          a.nav.scroll(&mut a.view, 0.0, -120.0, true, now);
        });
        for _ in 0..4 {
          a.step(|_| {});
        }
      }
    }),
    "pan" => phase(app, "pan", &mut |a| {
      for _ in 0..MOVES {
        a.step(|a| a.nav.pan(&mut a.view, 0.0, -20.0));
      }
    }),
    "fling" => phase(app, "fling", &mut |a| {
      for _ in 0..8 {
        a.step(|a| {
          let now = a.now_ms();
          a.nav.touch_pan(&mut a.view, 0.0, -40.0, now);
        });
      }
      let now = a.now_ms();
      a.nav.release(now);
      assert!(a.nav.animating(), "the view glides on");
      while a.nav.animating() {
        a.step(|_| {});
      }
    }),
    "zoom in" | "zoom out" => phase(app, action, &mut |a| {
      let factor = if action == "zoom in" { 1.05 } else { 1.0 / 1.05 };
      for _ in 0..MOVES {
        a.step(|a| a.nav.zoom_by(&mut a.view, factor, Point::new(300.0, 200.0)));
      }
    }),
    // wide ink from edge to edge
    "deep zoom" => {
      app.look_at(16.0, Point::new(OWN_INK.0 + 10.0, OWN_INK.1 + 98.0));
      phase(app, action, &mut |a| {
        for _ in 0..MOVES {
          a.step(|a| a.nav.pan(&mut a.view, -20.0, 0.0));
        }
      });
    }
    "jump" => {
      let to = Point::new(0.0, app.page.height - 1200.0);
      phase(app, "jump", &mut |a| a.step(|a| a.look_at(1.0, to)));
    }
    "switch" => {
      let (page, empty) = (app.page.page, app.page.empty);
      app.open(empty);
      phase(app, "switch", &mut |a| a.step(|a| a.open(page)));
    }
    _ => panic!("no action {action}"),
  }
  app.set_tool(None);
  app.select(Vec::new());
  if undo > 0 {
    app.undo(undo);
    if matches!(action, "erase" | "undo held" | "drag ink" | "drag highlighter") {
      app.reprepare();
    }
  }
  app.look_at(1.0, Point::ZERO);
  app.settle();
}
