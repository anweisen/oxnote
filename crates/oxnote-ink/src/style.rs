use oxnote_core::ink::quant;
use oxnote_core::{Color, InkPoint, InkTool, Stroke};
use serde::{Deserialize, Serialize};

/// Width factor at pressure 0. With [`PRESSURE_PEAK`] measured from OneNote (M15-3): OneNote draws a point
/// `width * (0.25 + 1.5 p)` wide, linear in pressure, so p 0.5 is the nominal width.
pub const PRESSURE_FLOOR: f32 = 0.25;
/// Width factor at pressure 1.
pub const PRESSURE_PEAK: f32 = 1.75;
/// The pressure drawn at the nominal width: what a point without pressure counts as wherever pressure is interpolated.
pub const NOMINAL_PRESSURE: f32 = 0.5;

/// Opacity of highlighter ink (times the stroke colour's own alpha).
pub const HIGHLIGHTER_OPACITY: f32 = 0.45;

/// Translucent text-highlight colour matching highlighter ink of `color` on the page (M18-11).
pub fn highlighter_text_color(color: Color) -> Color {
  let a = (f32::from(color.a) * HIGHLIGHTER_OPACITY).round().clamp(0.0, 255.0) as u8;
  Color::rgba(color.r, color.g, color.b, a)
}

/// The pressure `pressure` is drawn with: clamped to 0..1, [`NOMINAL_PRESSURE`] when missing or not finite.
pub fn drawn_pressure(pressure: Option<f32>) -> f32 {
  match pressure {
    Some(p) if p.is_finite() => p.clamp(0.0, 1.0),
    _ => NOMINAL_PRESSURE,
  }
}

/// OneNote's response, [`Response::Normal`].
pub fn pressure_width(p: f32) -> f32 {
  PRESSURE_FLOOR + (PRESSURE_PEAK - PRESSURE_FLOOR) * p
}

/// Stored diameter multiplier, falling back to the original response only for unresolved points.
pub fn point_factor(point: &InkPoint) -> f32 {
  point.factor()
}

/// Shared by rendering and hit testing, including single-point dots.
pub fn radius(width: f32, factor: f32) -> f32 {
  (width.max(0.) * 0.5 * factor).max(0.01)
}

/// Radius at a stored point, indexed alongside its coordinates.
pub fn radius_at(width: f32, points: &oxnote_core::StrokePoints, i: usize) -> f32 {
  radius(width, points.factor_at(i))
}

pub fn max_radius(stroke: &Stroke) -> f32 {
  (0..stroke.points.len())
    .map(|i| radius_at(stroke.width, &stroke.points, i))
    .fold(0., f32::max)
}

/// How pressure changes the width of new strokes. It is applied when a stroke is made and stored as its point widths,
/// so changing it leaves existing ink alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
  /// The nominal width everywhere.
  Off,
  /// OneNote's, [`pressure_width`].
  #[default]
  Normal,
  /// For pens that hardly get past half pressure (the S Pen: about 0.56): the full width at 0.62.
  Strong,
}

impl Response {
  pub const ALL: [Response; 3] = [Response::Off, Response::Normal, Response::Strong];

  /// The width factor at `pressure` (0..=1), on the grid the store keeps, so wet and stored ink are equally wide.
  pub fn factor(self, pressure: f32) -> f32 {
    let p = quant::pressure_value(quant::pressure(pressure));
    let factor = match self {
      Response::Off => 1.0,
      Response::Normal => pressure_width(p),
      Response::Strong => (0.15 + 2.6 * p).min(PRESSURE_PEAK),
    };
    quant::factor_value(quant::factor(factor))
  }
}

/// Pen widths are chosen in millimetres.
pub const fn mm_to_pt(mm: f32) -> f32 {
  mm * 72.0 / 25.4
}

/// Tool, colour, nominal width and pressure response of new strokes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct InkStyle {
  pub tool: InkTool,
  pub color: Color,
  /// Nominal width in points: drawn without pressure and at pressure 0.5.
  pub width: f32,
  pub response: Response,
}

impl InkStyle {
  pub const fn pen() -> Self {
    Self {
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: mm_to_pt(0.5),
      response: Response::Normal,
    }
  }

  pub const fn pencil() -> Self {
    Self {
      tool: InkTool::Pencil,
      color: Color::rgb(64, 64, 64),
      width: mm_to_pt(0.5),
      response: Response::Normal,
    }
  }

  /// Yellow; the canvas draws highlighters translucent and below other ink. Pressure does not change their width.
  pub const fn highlighter() -> Self {
    Self {
      tool: InkTool::Highlighter,
      color: Color::rgb(255, 235, 0),
      width: mm_to_pt(4.0),
      response: Response::Off,
    }
  }

  pub fn for_tool(tool: InkTool) -> Self {
    match tool {
      InkTool::Pen => Self::pen(),
      InkTool::Pencil => Self::pencil(),
      InkTool::Highlighter => Self::highlighter(),
    }
  }
}

/// What the active end of a pointer looks like on the page, sizes in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tip {
  /// A round dot `width` wide.
  Ink {
    tool: InkTool,
    color: Color,
    width: f32,
  },
  Eraser {
    radius: f32,
  },
  Lasso,
}

impl Default for InkStyle {
  fn default() -> Self {
    Self::pen()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn responses_draw_the_decided_widths() {
    // design, "Decided 2026-12-22"
    for (response, at) in [
      (Response::Off, [(0., 1.), (0.35, 1.), (1., 1.)]),
      (Response::Normal, [(0., 0.25), (0.5, 1.), (1., 1.75)]),
      (Response::Strong, [(0.1, 0.41), (0.35, 1.06), (1., 1.75)]),
    ] {
      for (p, want) in at {
        let got = response.factor(p);
        assert!((got - want).abs() < 1e-4, "{response:?} at {p}: {got}, not {want}");
      }
    }
    assert!(Response::Strong.factor(0.61) < 1.75 && Response::Strong.factor(0.62) == 1.75);
    assert_eq!(InkStyle::pen().response, Response::Normal);
    assert_eq!(InkStyle::highlighter().response, Response::Off);
  }

  /// What is drawn wet is what the store reads back: the factor is on the stored grid from the start.
  #[test]
  fn response_factors_are_stored_exactly() {
    for response in Response::ALL {
      for i in 0..=1000 {
        let p = i as f32 / 1000.;
        let sample = crate::Sample::with_pressure(1., 2., p, 0);
        let wet = sample.point(0, response);
        assert_eq!(wet.pressure, Some(p), "the raw pressure is kept");
        assert_eq!(wet.factor(), wet.canonical().factor(), "{response:?} at {p}");
      }
    }
  }

  #[test]
  fn captured_response_is_independent_of_the_default() {
    let alternate = |p: f32| 1. + 2. * p;
    let mut point = InkPoint::with_pressure(0., 0., 0.75);
    assert_eq!(point_factor(&point), 1.375);
    point.width_factor = point.pressure.map(alternate);
    assert_ne!(pressure_width(0.75), point_factor(&point));
    assert_eq!(point_factor(&point), 2.5);
    point.pressure = None;
    assert_eq!(
      max_radius(&Stroke {
        id: oxnote_core::StrokeId::new(),
        tool: InkTool::Pen,
        color: Color::BLACK,
        width: 4.,
        fit_to_curve: false,
        flat_ends: false,
        points: vec![point].into()
      }),
      5.
    );
  }

  #[test]
  fn radius_monotone_and_finite() {
    let radii: Vec<f32> = [0.0, 0.1, 0.25, 0.5, 0.75, 1.0]
      .iter()
      .map(|&p| radius(4.0, pressure_width(p)))
      .collect();
    assert!(radii.iter().all(|r| r.is_finite() && *r > 0.0), "{radii:?}");
    assert!(radii.windows(2).all(|w| w[0] < w[1]), "not increasing: {radii:?}");
    assert!((radii[0] - 2.0 * PRESSURE_FLOOR).abs() < 1e-6);
    assert!((radii[5] - 2.0 * PRESSURE_PEAK).abs() < 1e-6);
    assert_eq!(
      radius(4.0, point_factor(&InkPoint::default())),
      2.0,
      "no pressure draws the nominal width"
    );
    assert_eq!(radius(4.0, pressure_width(NOMINAL_PRESSURE)), 2.0);
  }

  /// Median OneNote width / nominal width per pressure, measured at 400 % with a 9.92 pt pen (M15-3, oracle W1).
  #[test]
  fn radius_matches_oracle() {
    let measured = [
      (0.130, 0.440),
      (0.227, 0.586),
      (0.317, 0.721),
      (0.424, 0.882),
      (0.544, 1.061),
      (0.656, 1.228),
      (0.750, 1.371),
    ];
    let width = 9.921258;
    for (p, ratio) in measured {
      let got = radius(width, pressure_width(p)) * 2.0 / width;
      assert!((got / ratio - 1.0).abs() < 0.02, "p {p}: {got} vs OneNote {ratio}");
    }
    // pressure-free ink is drawn at the nominal width (4.008 pt for a 4 pt pen in OneNote's PDF export)
    assert_eq!(radius(4.0, point_factor(&InkPoint::default())) * 2.0, 4.0);
  }

  #[test]
  fn highlighter_text_color_matches_ink_opacity() {
    let hl = highlighter_text_color(Color::rgb(255, 235, 0));
    assert_eq!(hl, Color::rgba(255, 235, 0, 115));
    assert!((hl.opacity() - HIGHLIGHTER_OPACITY).abs() < 0.005);
  }
}
