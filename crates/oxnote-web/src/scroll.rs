//! What the page's scroll bars show and do.

use oxnote_canvas::{View, nav};
use oxnote_core::{Point, Rect};

/// The visible area and all that scrolling can bring into view, wherever the view is now, as JSON
/// `{view: {x, y, w, h}, range: {x, y, w, h}}` in page points.
pub fn view_extent(view: &View, content: Option<Rect>) -> String {
  let rect = |r: Rect| serde_json::json!({ "x": r.origin.x, "y": r.origin.y, "w": r.size.width, "h": r.size.height });
  let seen = view.visible();
  let (x, y) = nav::scroll_range(view, content);
  let range = Rect::new(
    *x.start(),
    *y.start(),
    x.end() - x.start() + seen.size.width,
    y.end() - y.start() + seen.size.height,
  );
  serde_json::json!({ "view": rect(seen), "range": rect(range) }).to_string()
}

/// Puts the top left of the view at a page point, as far as scrolling goes.
pub fn scroll_to(view: &mut View, content: Option<Rect>, to: Point) {
  if to.x.is_finite() && to.y.is_finite() {
    view.origin = to;
    nav::clamp(view, content);
  }
}

/// A number for what the page shows of the view, so that it asks for the JSON only when that is another one.
#[derive(Debug, Default)]
pub struct ViewVersion {
  /// Zoom, the visible area, the content and whether the view moves by itself: a canvas with more pixels for the same
  /// area shows nothing else.
  last: Option<(f32, Rect, Option<Rect>, bool)>,
  number: u32,
}

impl ViewVersion {
  pub fn of(&mut self, view: &View, content: Option<Rect>, animating: bool) -> u32 {
    let now = Some((view.zoom, view.visible(), content, animating));
    if self.last != now {
      self.last = now;
      self.number = self.number.wrapping_add(1);
    }
    self.number
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::{Value, json};

  fn extent(view: &View, content: Option<Rect>) -> Value {
    serde_json::from_str(&view_extent(view, content)).unwrap()
  }

  #[test]
  fn the_view_and_the_range_are_in_page_points() {
    let mut view = View::new((960, 480), 1.0);
    view.zoom = 2.0;
    view.origin = Point::new(10.0, -5.0);
    let seen = json!({ "x": 10.0, "y": -5.0, "w": 360.0, "h": 180.0 });
    // the margin, and an end of the content that goes up to the start of the view
    let empty = json!({ "x": -24.0, "y": -24.0, "w": 384.0, "h": 204.0 });
    assert_eq!(extent(&view, None), json!({ "view": seen, "range": empty }));
    let content = Rect::new(1.0, -2.0, 300.0, 4000.0);
    let all = json!({ "x": -24.0, "y": -26.0, "w": 685.0, "h": 4204.0 });
    assert_eq!(extent(&view, Some(content)), json!({ "view": seen, "range": all }));
  }

  #[test]
  fn the_range_is_where_the_view_can_go_and_does_not_depend_on_where_it_is() {
    let mut view = View::new((960, 480), 1.0);
    for content in [
      None,
      Some(Rect::new(-40.0, 30.0, 200.0, 50.0)),
      Some(Rect::new(0.0, 0.0, 300.0, 4000.0)),
    ] {
      let range = extent(&view, content)["range"].clone();
      let side = |r: &Value, name: &str| r[name].as_f64().unwrap();
      for (far, end) in [(-1e9, 0.0), (0.0, 0.5), (1e9, 1.0)] {
        view.origin = Point::new(far, far);
        assert_eq!(extent(&view, content)["range"], range, "also outside of it");
        nav::clamp(&mut view, content);
        let now = extent(&view, content);
        assert_eq!(now["range"], range);
        for (at, size) in [("x", "w"), ("y", "h")] {
          if end != 0.5 {
            let to = side(&range, at) + end * (side(&range, size) - side(&now["view"], size));
            assert!((side(&now["view"], at) - to).abs() < 1e-2, "{at}: {now}");
          }
        }
      }
    }
  }

  #[test]
  fn the_version_is_another_one_when_the_page_shows_something_else() {
    let mut view = View::new((960, 480), 1.0);
    let mut version = ViewVersion::default();
    let mut last = version.of(&view, None, false);
    let mut content = None;
    let changes: [fn(&mut View, &mut Option<Rect>); 6] = [
      |v, _| v.zoom = 2.0,
      |v, _| v.origin.y += 0.25,
      |v, _| v.size_px.1 = 400,
      |v, _| v.scale = 2.0,
      // the same area with another zoom
      |v, _| (v.zoom, v.scale) = (4.0, 1.0),
      |_, c| *c = Some(Rect::new(0.0, 0.0, 1.0, 1.0)),
    ];
    for change in changes {
      change(&mut view, &mut content);
      let now = version.of(&view, content, false);
      assert_eq!(now, last + 1);
      assert_eq!(version.of(&view, content, false), now);
      last = now;
    }
    assert_eq!(version.of(&view, content, true), last + 1);
  }

  #[test]
  fn the_version_stays_when_only_the_pixels_are_others() {
    let mut view = View::new((960, 480), 1.0);
    view.origin = Point::new(3.0, 5.0);
    let mut version = ViewVersion::default();
    let before = (version.of(&view, None, false), view_extent(&view, None));
    // a window moved to a screen with twice the pixels
    (view.size_px, view.scale) = ((1920, 960), 2.0 * view.scale);
    assert_eq!((version.of(&view, None, false), view_extent(&view, None)), before);
  }

  #[test]
  fn scrolling_stops_where_a_wheel_does() {
    let mut view = View::new((960, 480), 1.0);
    let content = Some(Rect::new(0.0, 0.0, 300.0, 4000.0));
    scroll_to(&mut view, content, Point::new(0.0, 1234.0));
    assert_eq!(view.origin, Point::new(0.0, 1234.0));
    for far in [-1e9, 1e9] {
      let mut wheel = view;
      wheel.origin = Point::new(far, far);
      nav::clamp(&mut wheel, content);
      scroll_to(&mut view, content, Point::new(far, far));
      assert_eq!(view.origin, wheel.origin);
    }
    let before = view.origin;
    scroll_to(&mut view, content, Point::new(f32::NAN, 0.0));
    assert_eq!(view.origin, before);
  }
}
