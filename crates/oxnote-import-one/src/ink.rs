use onenote_parser::contents::{Ink, InkStroke};
use oxnote_core::{Color, InkContent, InkPoint, InkTool, Rect, Stroke, StrokeId, StrokePoints};

use crate::PT_PER_INK_UNIT;
use crate::content::PageCtx;

// OneNote's pen-tip property: 0 = ball, 1 = rectangle (used by the highlighter).
const PEN_TIP_RECTANGLE: u8 = 1;

impl<S: crate::AssetSink> PageCtx<'_, '_, S> {
  /// Convert ink to strokes relative to their own bounding box; returns the box (in points, page space) too.
  /// Pressure comes from OneNote's normal-pressure channel unless the stroke is marked ignore-pressure; tilt and
  /// timing are not imported and stay `None`.
  /// Points are canonical ([`oxnote_core::InkPoint::canonical`]), as the store keeps them.
  pub fn ink(&mut self, ink: &Ink) -> (InkContent, Option<Rect>) {
    let mut strokes = Vec::new();
    self.collect(ink, &mut strokes);
    let mut content = InkContent { strokes };
    let bounds = content.bounds();
    if let Some(b) = bounds {
      content.translate(-b.origin.x, -b.origin.y);
    }
    content.canonicalize();
    (content, bounds)
  }

  fn collect(&mut self, ink: &Ink, out: &mut Vec<Stroke>) {
    for stroke in ink.ink_strokes() {
      if let Some(s) = self.stroke(stroke) {
        out.push(s);
      }
    }
    for child in ink.child_groups() {
      self.collect(child, out);
    }
  }

  fn stroke(&mut self, stroke: &InkStroke) -> Option<Stroke> {
    let ignore_pressure = stroke.ignore_pressure();
    let points: StrokePoints = stroke
      .absolute_path()
      .iter()
      .map(|p| {
        use oxnote_core::ink::quant;
        let pressure = point_pressure(ignore_pressure, p.pressure()).map(|v| quant::pressure_value(quant::pressure(v)));
        InkPoint {
          pressure,
          width_factor: pressure.map(oxnote_ink::pressure_width),
          ..InkPoint::new(p.x() * PT_PER_INK_UNIT, p.y() * PT_PER_INK_UNIT)
        }
      })
      .collect();
    if points.is_empty() {
      return None;
    }
    let highlighter = stroke.pen_tip() == Some(PEN_TIP_RECTANGLE);
    // Stored as a COLORREF (0x00BBGGRR).
    let rgb = stroke.color().unwrap_or(0);
    let (r, g, b) = (
      (rgb & 0xff) as u8,
      ((rgb >> 8) & 0xff) as u8,
      ((rgb >> 16) & 0xff) as u8,
    );
    // ISF transparency: 0 is opaque.
    let alpha = 255 - stroke.transparency().unwrap_or(0);
    let alpha = if highlighter && alpha == 255 { 128 } else { alpha };
    let width = stroke.width().max(stroke.height()) * PT_PER_INK_UNIT;
    Some(Stroke {
      id: StrokeId(self.next_id()),
      tool: if highlighter {
        InkTool::Highlighter
      } else {
        InkTool::Pen
      },
      color: Color::rgba(r, g, b, alpha),
      width: if width > 0.0 { width } else { 1.0 },
      fit_to_curve: stroke.fit_to_curve(),
      flat_ends: false,
      points,
    })
  }
}

/// The parser reports pressure even on strokes marked ignore-pressure; OneNote draws those at constant width.
fn point_pressure(ignore_pressure: bool, raw: Option<f32>) -> Option<f32> {
  if ignore_pressure { None } else { raw }
}

#[cfg(test)]
mod tests {
  use super::point_pressure;

  #[test]
  fn ignore_pressure_drops_the_pressure() {
    assert_eq!(point_pressure(true, Some(0.5)), None);
    assert_eq!(point_pressure(false, Some(0.5)), Some(0.5));
    assert_eq!(point_pressure(false, None), None);
    assert_eq!(point_pressure(true, None), None);
  }
}
