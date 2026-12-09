//! Page background lines (rule lines, grid, margin line) laid out for one frame, after OneNote's measured look (oracle
//! notes in `docs/superpowers/milestones/m9-import-fidelity.md`, M9-2).

use bytemuck::{Pod, Zeroable};
use oxnote_core::{Color, LineSet, Point, Rect, RuleLines};

use crate::view::View;

/// Every rule, grid and margin line passes through this page point; lines repeat from it in both directions.
pub(crate) const LINE_ORIGIN: Point = Point { x: 36.0, y: 17.25 };
/// The margin line is the vertical line through `LINE_ORIGIN`.
pub(crate) const MARGIN_X: f32 = LINE_ORIGIN.x;
/// Width of every background line in device pixels, at every zoom.
pub(crate) const LINE_PX: f32 = 1.0;
/// On-screen spacing (px) from which a line set is drawn in its full colour; below it the lines fade. OneNote keeps
/// full colour at least down to 4 px (12 pt grid at 25 %).
pub(crate) const FADE_FROM_PX: f32 = 2.0;
/// On-screen spacing (px) at or below which a line set is not drawn: lines closer than a pixel would fill the page.
pub(crate) const HIDDEN_AT_PX: f32 = 1.0;
/// Upper bound of lines per set and frame, whatever the inputs.
const MAX_LINES: usize = 1 << 16;

/// One background line in page space: horizontal at `y = at` or vertical at `x = at`, in `color` (faded).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Line {
  pub vertical: bool,
  pub at: f32,
  pub color: Color,
}

/// The lines of `bg` within `visible` (page points) at `scale` pixels per point: horizontal lines, vertical lines,
/// then the margin line. A set whose on-screen spacing is at or below [`HIDDEN_AT_PX`] or whose spacing is not a
/// finite positive number yields nothing.
pub(crate) fn background_lines(bg: &RuleLines, visible: Rect, scale: f32) -> impl Iterator<Item = Line> + use<> {
  let horizontal = bg.horizontal.and_then(|s| line_set(s, false, visible, scale));
  let vertical = bg.vertical.and_then(|s| line_set(s, true, visible, scale));
  let margin = bg
    .margin
    .filter(|_| visible.origin.x <= MARGIN_X && MARGIN_X <= visible.right())
    .map(|m| Line {
      vertical: true,
      at: MARGIN_X,
      color: m.color,
    });
  horizontal
    .into_iter()
    .flatten()
    .chain(vertical.into_iter().flatten())
    .chain(margin)
}

fn line_set(set: LineSet, vertical: bool, visible: Rect, scale: f32) -> Option<impl Iterator<Item = Line>> {
  if !(set.spacing.is_finite() && set.spacing > 0.0) {
    return None;
  }
  let alpha = (f32::from(set.color.a) * fade(set.spacing * scale)).round() as u8;
  let (lo, hi, origin) = if vertical {
    (visible.origin.x, visible.right(), LINE_ORIGIN.x)
  } else {
    (visible.origin.y, visible.bottom(), LINE_ORIGIN.y)
  };
  if alpha == 0 || !(lo.is_finite() && hi.is_finite()) {
    return None;
  }
  let (spacing, origin) = (f64::from(set.spacing), f64::from(origin));
  let first = ((f64::from(lo) - origin) / spacing).ceil() as i64;
  let last = ((f64::from(hi) - origin) / spacing).floor() as i64;
  let color = Color { a: alpha, ..set.color };
  Some((first..=last).take(MAX_LINES).map(move |i| Line {
    vertical,
    at: (origin + i as f64 * spacing) as f32,
    color,
  }))
}

/// Share of a line set's colour drawn at an on-screen spacing of `px`: 1 from [`FADE_FROM_PX`], falling linearly to
/// 0 at [`HIDDEN_AT_PX`].
pub(crate) fn fade(px: f32) -> f32 {
  if !px.is_finite() {
    return 0.0;
  }
  ((px - HIDDEN_AT_PX) / (FADE_FROM_PX - HIDDEN_AT_PX)).clamp(0.0, 1.0)
}

/// A background line as drawn: a rectangle in target pixels and a straight-alpha colour.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct LineRect {
  pub rect: [f32; 4],
  pub color: [f32; 4],
}

/// The lines of `bg` for `view`, each [`LINE_PX`] wide across the whole target, on the pixel that holds its position.
pub(crate) fn line_rects(bg: &RuleLines, view: &View) -> Vec<LineRect> {
  let k = view.px_per_pt();
  let (w, h) = (view.size_px.0 as f32, view.size_px.1 as f32);
  // the epsilon keeps a line that falls on a pixel edge (17.25 pt at 96/72 = 23 px) from rounding to the pixel above
  let snap = |px: f32| (px + 1.0 / 64.0).floor();
  background_lines(bg, view.visible(), k)
    .map(|l| {
      let rect = if l.vertical {
        [snap(view.to_px(Point::new(l.at, 0.0)).x), 0.0, LINE_PX, h]
      } else {
        [0.0, snap(view.to_px(Point::new(0.0, l.at)).y), w, LINE_PX]
      };
      let c = l.color;
      LineRect {
        rect,
        color: [c.r, c.g, c.b, c.a].map(|v| f32::from(v) / 255.0),
      }
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::view::PX_PER_PT;
  use oxnote_core::MarginLine;

  const BLUE: Color = Color::rgb(0xca, 0xeb, 0xfd);
  const RED: Color = Color::rgb(0xff, 0x50, 0x50);

  fn ruled(spacing: f32) -> RuleLines {
    RuleLines {
      horizontal: Some(LineSet { spacing, color: BLUE }),
      vertical: None,
      margin: Some(MarginLine { color: RED }),
    }
  }

  fn grid(spacing: f32) -> RuleLines {
    RuleLines {
      horizontal: Some(LineSet { spacing, color: BLUE }),
      vertical: Some(LineSet { spacing, color: BLUE }),
      margin: None,
    }
  }

  fn view(size: (u32, u32), zoom: f32, origin: Point) -> View {
    View {
      zoom,
      origin,
      ..View::new(size, 1.0)
    }
  }

  fn at(lines: &[Line], vertical: bool) -> Vec<f32> {
    lines.iter().filter(|l| l.vertical == vertical).map(|l| l.at).collect()
  }

  #[test]
  fn lines_pass_through_the_measured_origin_both_ways() {
    let lines: Vec<Line> = background_lines(&ruled(23.76), Rect::new(-50.0, -50.0, 200.0, 120.0), PX_PER_PT).collect();
    let rows = at(&lines, false);
    let expect = [-30.27, -6.51, 17.25, 41.01, 64.77];
    assert_eq!(rows.len(), expect.len(), "{rows:?}");
    for (a, e) in rows.iter().zip(expect) {
      assert!((a - e).abs() < 1e-3, "{rows:?}");
    }
    assert_eq!(at(&lines, true), vec![MARGIN_X]);
    assert_eq!(lines.last().unwrap().color, RED);

    let g: Vec<Line> = background_lines(&grid(28.3464), Rect::new(0.0, 0.0, 100.0, 50.0), PX_PER_PT).collect();
    let cols = at(&g, true);
    assert!((cols[0] - (36.0 - 28.3464)).abs() < 1e-3 && cols[1] == 36.0, "{cols:?}");
    assert!((at(&g, false)[0] - 17.25).abs() < 1e-6);
  }

  #[test]
  fn margin_line_only_when_visible_and_set() {
    let off = background_lines(&ruled(23.76), Rect::new(40.0, 0.0, 100.0, 100.0), PX_PER_PT);
    assert!(off.filter(|l| l.vertical).count() == 0);
    let without = RuleLines {
      margin: None,
      ..ruled(23.76)
    };
    let vertical = background_lines(&without, Rect::new(0.0, 0.0, 100.0, 100.0), PX_PER_PT).filter(|l| l.vertical);
    assert_eq!(vertical.count(), 0);
  }

  #[test]
  fn line_count_is_bounded_by_the_visible_rect() {
    let size = (1920, 1080);
    for zoom in [0.05, 1.0, 8.0] {
      let v = view(size, zoom, Point::new(-300.0, -200.0));
      for (bg, spacing) in [(grid(12.0), 12.0), (grid(56.6928), 56.6928), (ruled(13.4277), 13.4277)] {
        let n = background_lines(&bg, v.visible(), v.px_per_pt()).count();
        let on_screen = spacing * v.px_per_pt();
        let bound = if on_screen <= HIDDEN_AT_PX {
          1 // the margin line
        } else {
          (size.0 + size.1) as usize / on_screen as usize + 4
        };
        assert!(n <= bound, "zoom {zoom}, spacing {spacing}: {n} lines > {bound}");
        assert!(n <= (size.0 + size.1) as usize / HIDDEN_AT_PX as usize + 3);
        if on_screen <= HIDDEN_AT_PX {
          assert!(n <= 1, "zoom {zoom}, spacing {spacing}: only the margin line, got {n}");
        } else {
          assert!(n >= 2, "zoom {zoom}, spacing {spacing}: {n} lines");
        }
      }
    }
    // a visible rect far larger than the scale says still stops at the cap
    let huge = background_lines(&grid(1.0), Rect::new(-1e9, -1e9, 2e9, 2e9), 100.0)
      .take(2 * MAX_LINES + 1)
      .count();
    assert_eq!(huge, 2 * MAX_LINES);
  }

  #[test]
  fn lines_fade_below_the_threshold_instead_of_filling() {
    let alpha = |px: f32| {
      let bg = RuleLines {
        horizontal: Some(LineSet {
          spacing: px,
          color: BLUE,
        }),
        vertical: None,
        margin: None,
      };
      let mut l = background_lines(&bg, Rect::new(0.0, 0.0, 1000.0, 1000.0), 1.0);
      l.next().map_or(0, |l| l.color.a)
    };
    assert_eq!(alpha(FADE_FROM_PX), 255);
    assert_eq!(alpha(40.0), 255);
    assert_eq!(alpha(HIDDEN_AT_PX), 0);
    assert_eq!(alpha(0.5), 0);
    let mid = alpha((FADE_FROM_PX + HIDDEN_AT_PX) / 2.0);
    assert!((126..=129).contains(&mid), "{mid}");
    let ramp: Vec<u8> = (0..=40).map(|i| alpha(HIDDEN_AT_PX + i as f32 * 0.1)).collect();
    assert!(ramp.windows(2).all(|w| w[0] <= w[1]), "{ramp:?}");
    // a translucent line colour fades from its own alpha
    let half = RuleLines {
      horizontal: Some(LineSet {
        spacing: 1.5,
        color: Color::rgba(0, 0, 0, 100),
      }),
      vertical: None,
      margin: None,
    };
    let a = background_lines(&half, Rect::new(0.0, 0.0, 100.0, 100.0), 1.0)
      .next()
      .unwrap();
    assert_eq!(a.color.a, 50);
  }

  fn first_alpha(spacing: f32, scale: f32) -> u8 {
    let mut l = background_lines(&grid(spacing), Rect::new(0.0, 0.0, 1000.0, 1000.0), scale);
    l.next().map_or(0, |l| l.color.a)
  }

  #[test]
  fn a_12_pt_grid_at_25_percent_draws_in_full_colour() {
    // OneNote at 25 %: the 12 pt grid is 4 px apart on screen and every line keeps its full colour
    assert_eq!(first_alpha(12.0, PX_PER_PT * 0.25), 255);
    assert_eq!(first_alpha(4.0, 1.0), 255);
    assert_eq!(first_alpha(2.0, 1.0), 255);
  }

  #[test]
  fn lines_closer_than_two_pixels_fade_to_nothing_at_one() {
    let a = first_alpha(1.5, 1.0);
    assert!((126..=129).contains(&a), "{a}");
    assert!(first_alpha(1.9, 1.0) > first_alpha(1.2, 1.0));
    assert_eq!(first_alpha(1.0, 1.0), 0);
    assert_eq!(first_alpha(0.5, 1.0), 0);
  }

  #[test]
  fn invalid_spacing_is_ignored() {
    for bad in [0.0, -12.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
      let bg = RuleLines {
        horizontal: Some(LineSet {
          spacing: bad,
          color: BLUE,
        }),
        vertical: Some(LineSet {
          spacing: 28.3464,
          color: BLUE,
        }),
        margin: Some(MarginLine { color: RED }),
      };
      let lines: Vec<Line> = background_lines(&bg, Rect::new(0.0, 0.0, 200.0, 200.0), 1.0).collect();
      assert!(lines.iter().all(|l| l.vertical), "spacing {bad}: {lines:?}");
      assert!(
        lines.len() >= 2,
        "spacing {bad}: the other set and the margin still draw"
      );
    }
    let nan_view: Vec<Line> = background_lines(&grid(12.0), Rect::new(f32::NAN, 0.0, 10.0, 10.0), 1.0).collect();
    assert!(nan_view.iter().all(|l| !l.vertical), "{nan_view:?}");
    assert!(!nan_view.is_empty(), "the horizontal set still draws");
  }

  #[test]
  fn lines_are_one_device_pixel_at_every_zoom() {
    for scale in [1.0, 1.25, 2.0] {
      for zoom in [0.25, 1.0, 3.0, 8.0] {
        let v = View {
          zoom,
          origin: Point::new(-7.3, 11.1),
          ..View::new((800, 600), scale)
        };
        let rects = line_rects(&ruled(23.76), &v);
        assert!(!rects.is_empty());
        for r in &rects {
          let [x, y, w, h] = r.rect;
          let (pos, width) = if w == LINE_PX { (x, w) } else { (y, h) };
          assert_eq!(width, 1.0, "scale {scale}, zoom {zoom}: {r:?}");
          assert_eq!(pos.fract(), 0.0, "scale {scale}, zoom {zoom}: {r:?}");
        }
      }
    }
  }

  #[test]
  fn lines_follow_a_panned_and_zoomed_view() {
    // 4/3 px per pt; rows at (17.25 + n * 23.76 - 11.1) * 4/3 * zoom, columns at (36 + 7.3) * 4/3 * zoom
    let v = view((800, 600), 1.0, Point::new(-7.3, 11.1));
    let rects = line_rects(&ruled(23.76), &v);
    assert_eq!(rects[0].rect, [0.0, 8.0, 800.0, 1.0]); // 6.15 pt = 8.2 px
    assert_eq!(rects[1].rect[1], 39.0); // 29.91 pt = 39.88 px
    assert_eq!(rects.last().unwrap().rect, [57.0, 0.0, 1.0, 600.0]); // 43.3 pt = 57.73 px

    let v = view((800, 600), 2.5, Point::new(20.0, 30.5));
    let rects = line_rects(&ruled(23.76), &v);
    // first visible row 17.25 + 23.76 = 41.01 pt: (41.01 - 30.5) * 10/3 = 35.03 px; margin 36 pt: 53.33 px
    assert_eq!(rects[0].rect[1], 35.0);
    assert_eq!(rects[1].rect[1], 114.0); // 64.77 pt = 114.23 px
    assert_eq!(rects.last().unwrap().rect[0], 53.0);
  }

  #[test]
  fn origin_lands_on_the_measured_pixel_at_100_percent() {
    // OneNote at 100 % on a 100 % display: 17.25 pt = 23 px, 36 pt = 48 px
    let v = view((400, 300), 1.0, Point::ZERO);
    let rects = line_rects(&ruled(23.76), &v);
    assert_eq!(rects[0].rect, [0.0, 23.0, 400.0, 1.0]);
    assert_eq!(rects[1].rect[1], 54.0); // 41.01 pt = 54.68 px
    let margin = rects.last().unwrap();
    assert_eq!(margin.rect, [48.0, 0.0, 1.0, 300.0]);
    assert_eq!(margin.color, [1.0, 80.0 / 255.0, 80.0 / 255.0, 1.0]);
  }
}
