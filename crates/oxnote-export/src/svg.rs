use std::fmt::Write;

use oxnote_core::{InkContent, InkTool, Stroke};
use oxnote_ink::{HIGHLIGHTER_OPACITY, max_radius, radius_at};

/// Render ink as a standalone SVG. Coordinates stay in points; the SVG is sized to the ink's extent plus the
/// largest stroke width so round caps are not clipped. Highlighter ink is translucent and below the other strokes.
pub fn ink_svg(ink: &InkContent) -> String {
  svg(ink, true, true)
}

/// [`ink_svg`] with only the highlighter strokes, only the others or both, at the same size.
pub(crate) fn svg(ink: &InkContent, highlighter: bool, other: bool) -> String {
  let bounds = ink.bounds().unwrap_or_default();
  let pad = ink_pad(ink);
  let (x, y) = (bounds.origin.x - pad, bounds.origin.y - pad);
  let (w, h) = (bounds.size.width + 2.0 * pad, bounds.size.height + 2.0 * pad);
  let mut out = format!(
    r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}pt" height="{}pt" viewBox="{} {} {} {}" fill="none" stroke-linecap="round" stroke-linejoin="round">"#,
    num(w.max(1.0)),
    num(h.max(1.0)),
    num(x),
    num(y),
    num(w.max(1.0)),
    num(h.max(1.0))
  );
  if highlighter && has_highlighter(ink) {
    // one opacity for all, so strokes that overlap do not add up
    let _ = write!(out, r#"<g opacity="{HIGHLIGHTER_OPACITY}">"#);
    for s in ink.strokes.iter().filter(|s| s.tool == InkTool::Highlighter) {
      stroke_svg(s, &mut out);
    }
    out.push_str("</g>");
  }
  if other {
    for s in ink.strokes.iter().filter(|s| s.tool != InkTool::Highlighter) {
      stroke_svg(s, &mut out);
    }
  }
  out.push_str("</svg>");
  out
}

pub(crate) fn has_highlighter(ink: &InkContent) -> bool {
  ink.strokes.iter().any(|s| s.tool == InkTool::Highlighter)
}

/// Margin around the ink's points in [`ink_svg`], so round caps of the widest stroke are not clipped.
pub(crate) fn ink_pad(ink: &InkContent) -> f32 {
  ink.strokes.iter().map(max_radius).fold(0.0, f32::max)
}

/// Uniform strokes use one path. For varying widths each line averages its endpoint diameters.
pub(crate) fn stroke_svg(stroke: &Stroke, out: &mut String) {
  let color = stroke.color.hex_rgb();
  let opacity = stroke.color.opacity();
  let opacity_attr = if opacity < 1.0 {
    format!(r#" stroke-opacity="{}""#, num(opacity))
  } else {
    String::new()
  };
  let cap = if stroke.tool == InkTool::Highlighter {
    r#" stroke-linecap="square""#
  } else {
    ""
  };
  let pts = &stroke.points;
  if !stroke.has_variable_width() || pts.len() < 2 {
    let mut d = String::new();
    for (i, p) in pts.iter().enumerate() {
      let _ = write!(d, "{}{} {}", if i == 0 { "M" } else { " L" }, num(p.x), num(p.y));
    }
    if pts.len() == 1 {
      // a dot: zero-length segment so the round cap is drawn
      let _ = write!(d, " l0 0");
    }
    let _ = write!(
      out,
      r#"<path d="{d}" stroke="{color}" stroke-width="{}"{opacity_attr}{cap}/>"#,
      num(2.0 * max_radius(stroke))
    );
    return;
  }
  let _ = write!(out, r#"<g stroke="{color}"{opacity_attr}{cap}>"#);
  let xy = pts.xy();
  for i in 0..xy.len() - 1 {
    let (p, q) = (xy[i], xy[i + 1]);
    let (rp, rq) = (radius_at(stroke.width, pts, i), radius_at(stroke.width, pts, i + 1));
    let (p, q, width) = match oxnote_ink::hit::containing_disc(p, q, rp, rq) {
      Some((center, r)) => (center, center, 2. * r),
      None => (p, q, rp + rq),
    };
    let _ = write!(
      out,
      r#"<line x1="{}" y1="{}" x2="{}" y2="{}" stroke-width="{}"/>"#,
      num(p[0]),
      num(p[1]),
      num(q[0]),
      num(q[1]),
      num(width.max(0.1))
    );
  }
  out.push_str("</g>");
}

/// Short decimal: at most two fractional digits, no trailing zeros.
pub(crate) fn num(v: f32) -> String {
  let s = format!("{v:.2}");
  let s = s.trim_end_matches('0').trim_end_matches('.');
  if s == "-0" { "0".into() } else { s.to_string() }
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_core::{Color, InkPoint, StrokeId};

  fn stroke(points: Vec<InkPoint>, tool: InkTool) -> Stroke {
    Stroke {
      id: StrokeId::new(),
      tool,
      color: Color::rgb(0, 0, 255),
      width: 2.0,
      fit_to_curve: false,
      points: points.into(),
    }
  }

  #[test]
  fn number_format() {
    assert_eq!(num(1.0), "1");
    assert_eq!(num(1.256), "1.26");
    assert_eq!(num(-0.001), "0");
  }

  #[test]
  fn path_without_pressure() {
    let ink = InkContent {
      strokes: vec![stroke(
        vec![InkPoint::new(0.0, 0.0), InkPoint::new(10.0, 5.0)],
        InkTool::Pen,
      )],
    };
    let svg = ink_svg(&ink);
    assert!(
      svg.contains(r##"<path d="M0 0 L10 5" stroke="#0000ff" stroke-width="2"/>"##),
      "{svg}"
    );
    assert!(svg.contains(r#"viewBox="-1 -1 12 7""#), "{svg}");
  }

  #[test]
  fn wide_dot_uses_outer_disc() {
    for x in [0., 0.125] {
      let points = vec![InkPoint::new(x, 0.), InkPoint::with_pressure(0., 0., 1.)];
      let svg = ink_svg(&InkContent {
        strokes: vec![stroke(points, InkTool::Pen)],
      });
      assert!(
        svg.contains(r#"x1="0" y1="0" x2="0" y2="0" stroke-width="3.5""#),
        "{svg}"
      );
    }
  }

  #[test]
  fn stored_width_without_pressure() {
    let points = vec![
      InkPoint::new(0., 0.),
      InkPoint {
        width_factor: Some(3.),
        ..InkPoint::new(5., 0.)
      },
    ];
    let svg = ink_svg(&InkContent {
      strokes: vec![stroke(points, InkTool::Pen)],
    });
    assert!(svg.contains(r#"stroke-width="4""#), "{svg}");
  }

  #[test]
  fn pressure_varies_width() {
    let ink = InkContent {
      strokes: vec![stroke(
        vec![
          InkPoint::with_pressure(0.0, 0.0, 0.2),
          InkPoint::with_pressure(5.0, 0.0, 0.4),
          InkPoint::with_pressure(10.0, 0.0, 1.0),
        ],
        InkTool::Pen,
      )],
    };
    let svg = ink_svg(&ink);
    // the shared pressure curve (oxnote_ink::radius) at the mean pressure of each segment, 0.3 and 0.7
    assert!(svg.contains(r#"stroke-width="1.4""#), "{svg}");
    assert!(svg.contains(r#"stroke-width="2.6""#), "{svg}");
    assert_eq!(svg.matches("<line").count(), 2);
  }

  #[test]
  fn highlighter_first_and_translucent() {
    let mut hl = stroke(
      vec![InkPoint::new(0.0, 0.0), InkPoint::new(1.0, 1.0)],
      InkTool::Highlighter,
    );
    hl.color = Color::rgba(255, 255, 0, 128);
    let pen = stroke(vec![InkPoint::new(0.0, 0.0)], InkTool::Pen);
    let svg = ink_svg(&InkContent { strokes: vec![pen, hl] });
    let hl_pos = svg.find("#ffff00").unwrap();
    let pen_pos = svg.find("#0000ff").unwrap();
    assert!(hl_pos < pen_pos);
    assert!(svg.contains(r#"stroke-opacity="0.5""#));
    // as translucent as on the canvas, once where strokes overlap
    let (group, pen) = svg.split_once("</g>").expect("a group");
    assert!(
      group.contains(r#"<g opacity="0.45">"#) && group.contains("#ffff00"),
      "{svg}"
    );
    assert!(pen.contains("#0000ff"), "{svg}");
    assert!(svg.contains("l0 0"));
  }

  #[test]
  fn pressure_dot_follows_the_curve() {
    let ink = InkContent {
      strokes: vec![stroke(vec![InkPoint::with_pressure(1.0, 1.0, 0.75)], InkTool::Pen)],
    };
    let svg = ink_svg(&ink);
    assert!(svg.contains(r##"l0 0" stroke="#0000ff" stroke-width="2.75""##), "{svg}");
    assert!(
      svg.contains(r#"viewBox="-0.38 -0.38 2.75 2.75""#),
      "round caps fit: {svg}"
    );
  }
}
