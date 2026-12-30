use std::fmt::Write;

use oxnote_core::curve::Piece;
use oxnote_core::{InkContent, InkTool, Point, Rect, Stroke};
use oxnote_ink::{HIGHLIGHTER_OPACITY, max_radius, radius, stroke_bounds};

/// Painted bounding box of all strokes in `ink`, matching the canvas (flat-ended strokes have no cap overhang).
pub(crate) fn ink_painted_bounds(ink: &InkContent) -> Rect {
  ink
    .strokes
    .iter()
    .filter_map(|s| stroke_bounds(s, Point::ZERO))
    .reduce(|a, b| a.union(&b))
    .unwrap_or_default()
}

/// Render ink as a standalone SVG. Coordinates stay in points; the SVG is sized to the ink's painted extent so caps
/// are not clipped. Highlighter ink is translucent and below the other strokes.
pub fn ink_svg(ink: &InkContent) -> String {
  svg(ink, true, true)
}

/// [`ink_svg`] with only the highlighter strokes, only the others or both, at the same size.
pub(crate) fn svg(ink: &InkContent, highlighter: bool, other: bool) -> String {
  let bounds = ink_painted_bounds(ink);
  let (x, y) = (bounds.origin.x, bounds.origin.y);
  let (w, h) = (bounds.size.width, bounds.size.height);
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

/// Uniform strokes use one path. For varying widths each line averages its endpoint diameters.
pub(crate) fn stroke_svg(stroke: &Stroke, out: &mut String) {
  let color = stroke.color.hex_rgb();
  let opacity = stroke.color.opacity();
  let opacity_attr = if opacity < 1.0 {
    format!(r#" stroke-opacity="{}""#, num(opacity))
  } else {
    String::new()
  };
  let cap = if stroke.flat_ends {
    r#" stroke-linecap="butt""#
  } else {
    ""
  };
  if !stroke.has_variable_width() || stroke.points.len() < 2 {
    let mut d = String::new();
    stroke.pieces(|p| {
      if d.is_empty() {
        let _ = write!(d, "M{} {}", num(p.a[0]), num(p.a[1]));
      }
      if stroke.points.len() == 1 {
        // a dot: zero-length segment so the round cap is drawn
        d.push_str(" l0 0");
      } else {
        line_to(p, &mut d);
      }
    });
    let _ = write!(
      out,
      r#"<path d="{d}" stroke="{color}" stroke-width="{}"{opacity_attr}{cap}/>"#,
      num(2.0 * max_radius(stroke))
    );
    return;
  }
  let _ = write!(out, r#"<g stroke="{color}"{opacity_attr}{cap}>"#);
  stroke.pieces(|piece| {
    let [rp, rq] = piece.factors.map(|f| radius(stroke.width, f));
    if !piece.is_straight() {
      let _ = write!(out, r#"<path d="M{} {}"#, num(piece.a[0]), num(piece.a[1]));
      line_to(piece, out);
      let _ = write!(out, r#"" stroke-width="{}"/>"#, num((rp + rq).max(0.1)));
      return;
    }
    let (p, q, width) = match oxnote_ink::hit::containing_disc(piece.a, piece.b, rp, rq) {
      Some((center, r)) => (center, center, 2. * r),
      None => (piece.a, piece.b, rp + rq),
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
  });
  out.push_str("</g>");
}

/// Goes on with a path along `piece`.
fn line_to(piece: &Piece, d: &mut String) {
  if piece.is_straight() {
    d.push_str(" L");
  } else {
    let [x, y] = piece.control();
    let _ = write!(d, " Q{} {} ", num(x), num(y));
  }
  let _ = write!(d, "{} {}", num(piece.b[0]), num(piece.b[1]));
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
      flat_ends: false,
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

  #[test]
  fn flat_ends_uses_butt_cap_and_round_highlighter_keeps_round_ends() {
    let mut flat = stroke(
      vec![InkPoint::new(10.0, 27.0), InkPoint::new(50.0, 27.0)],
      InkTool::Highlighter,
    );
    flat.width = 14.0;
    flat.flat_ends = true;
    let svg = ink_svg(&InkContent { strokes: vec![flat] });
    assert!(svg.contains(r#"stroke-linecap="butt""#), "{svg}");
    assert!(svg.contains(r#"viewBox="10 20 40 14""#), "tight flat bounds: {svg}");

    let mut round = stroke(
      vec![InkPoint::new(10.0, 27.0), InkPoint::new(50.0, 27.0)],
      InkTool::Highlighter,
    );
    round.width = 14.0;
    let svg = ink_svg(&InkContent { strokes: vec![round] });
    assert!(!svg.contains(r#"stroke-linecap="square""#), "{svg}");
    assert!(!svg.contains(r#"stroke-linecap="butt""#), "{svg}");
    assert!(svg.contains(r#"viewBox="3 20 54 14""#), "round cap bounds: {svg}");
  }

  #[test]
  fn curves_are_curves() {
    let points = |pressure: Option<f32>| {
      [(0.0, 0.0), (8.0, 6.0), (16.0, 0.0), (24.0, 6.0)]
        .map(|(x, y)| InkPoint {
          pressure,
          ..InkPoint::new(x, y)
        })
        .to_vec()
    };
    for (pressure, starts) in [(None, 1), (Some(0.4), 3)] {
      let mut s = stroke(points(pressure), InkTool::Pen);
      s.fit_to_curve = true;
      let mut pieces = Vec::new();
      s.pieces(|p| pieces.push(*p));
      let mut out = String::new();
      stroke_svg(&s, &mut out);
      assert!(out.matches('M').count() >= starts, "{out}");
      let bent = pieces.iter().filter(|p| !p.is_straight()).count();
      assert_eq!(out.matches('Q').count(), bent, "{out}");
      let [x, y] = pieces[0].control();
      let (b, first) = (pieces[0].b, format!("M0 0 Q{} {} ", num(x), num(y)));
      assert!(out.contains(&format!("{first}{} {}", num(b[0]), num(b[1]))), "{out}");
    }
  }

  /// A bent piece whose chord is shorter than `|rp - rq|` still bulges past the end disc: do not collapse it.
  #[test]
  fn tapered_bent_piece_is_not_collapsed_to_a_disc() {
    let mut s = stroke(
      vec![
        InkPoint::with_pressure(0.0, 0.0, 0.0),
        InkPoint::with_pressure(1.0, 3.0, 1.0),
        InkPoint::with_pressure(4.0, 0.0, 0.0),
      ],
      InkTool::Pen,
    );
    s.width = 20.0;
    s.fit_to_curve = true;
    let mut bent = 0;
    s.pieces(|p| {
      if !p.is_straight() {
        bent += 1;
      }
    });
    assert!(bent > 0);
    let mut out = String::new();
    stroke_svg(&s, &mut out);
    assert_eq!(out.matches('Q').count(), bent, "{out}");
  }
}
