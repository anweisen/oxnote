//! Ink input without a GPU: turning pointer samples into strokes ([`StrokeBuilder`]), tool presets ([`InkStyle`]),
//! hit testing with stored widths ([`hit`]), lasso selection and a uniform-grid [`StrokeIndex`] for fast erasing.
//! All coordinates are page points. Design and measurements: `docs/superpowers/specs/2026-12-04-m4-editor-design.md`.

pub mod builder;
pub mod fit;
pub mod hit;
pub mod index;
pub mod sample;
pub mod shape;
pub mod style;
pub mod synthetic;

pub use builder::{Smoothing, StrokeBuilder, WetStroke};
pub use fit::{FIT_TOLERANCE, fit};
pub use hit::{lasso_selects, point_in_polygon, segment_bounds, stroke_bounds, stroke_hits_point, stroke_hits_segment};
pub use index::{FastMap, FastSet, StrokeIndex};
pub use sample::{PointerKind, Sample};
pub use style::{
  HIGHLIGHTER_OPACITY, InkStyle, NOMINAL_PRESSURE, PRESSURE_FLOOR, PRESSURE_PEAK, Response, Tip, drawn_pressure,
  highlighter_text_color, max_radius, mm_to_pt, point_factor, pressure_width, radius, radius_at,
};
