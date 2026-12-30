use std::sync::{Arc, LazyLock, OnceLock};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::curve::{self, Piece};
use crate::geom::{Color, Point, Rect};
use crate::id::StrokeId;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InkContent {
  pub strokes: Vec<Stroke>,
}

impl InkContent {
  pub fn bounds(&self) -> Option<Rect> {
    Self::extend_bounds(None, &self.strokes)
  }

  /// Extends a partially laid out ink block by the next batch of strokes.
  pub fn extend_bounds(mut all: Option<Rect>, strokes: &[Stroke]) -> Option<Rect> {
    for s in strokes {
      let inside = |all: &Rect| {
        let within = |[x0, y0, x1, y1]: [f32; 4]| {
          x0 >= all.origin.x && y0 >= all.origin.y && x1 <= all.right() && y1 <= all.bottom()
        };
        curve::area(&s.points).is_some_and(within)
      };
      // where a curve lies exactly takes long to find out
      if s.is_curved() && all.as_ref().is_some_and(inside) {
        continue;
      }
      all = match (all, s.bounds()) {
        (Some(a), Some(b)) => Some(a.union(&b)),
        (a, b) => a.or(b),
      };
    }
    all
  }

  /// Snaps every point onto the stored grid, see [`InkPoint::canonical`].
  pub fn canonicalize(&mut self) {
    self.strokes.iter_mut().for_each(Stroke::canonicalize);
  }

  /// Move every point by (`dx`, `dy`).
  pub fn translate(&mut self, dx: f32, dy: f32) {
    for s in &mut self.strokes {
      s.points.translate(dx, dy);
    }
  }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InkTool {
  #[default]
  Pen,
  Pencil,
  /// Drawn translucent and below other ink.
  Highlighter,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
  pub id: StrokeId,
  pub tool: InkTool,
  pub color: Color,
  /// Nominal width in points: drawn without pressure and at pressure 0.5.
  pub width: f32,
  /// Drawn as a smooth curve through the points ([`crate::curve`]): OneNote's fit-to-curve, and strokes written here.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub fit_to_curve: bool,
  /// Straight ends at the first and last point instead of round caps (M18-10). Made only for marks of two points: in a
  /// longer stroke the round joint next to an end can reach past it, as with butt caps in SVG.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub flat_ends: bool,
  pub points: StrokePoints,
}

impl Stroke {
  /// Flat ends belong to straight marks, even when both flags were set.
  pub fn is_curved(&self) -> bool {
    self.fit_to_curve && !self.flat_ends
  }

  /// Around the drawn line, without its width.
  pub fn bounds(&self) -> Option<Rect> {
    if self.is_curved() {
      return *self
        .points
        .inner
        .curve_bounds
        .get_or_init(|| curve::bounds(&self.points).map(|[x0, y0, x1, y1]| Rect::new(x0, y0, x1 - x0, y1 - y0)));
    }
    Rect::bounding(self.points.xy().iter().map(|&[x, y]| Point::new(x, y)))
  }

  /// Calls `f` with the drawn line, piece by piece.
  pub fn pieces(&self, f: impl FnMut(&Piece)) {
    match self.is_curved() {
      true => curve::pieces(&self.points, f),
      false => curve::lines(&self.points, f),
    }
  }

  /// Whether any channel can change the nominal width, including unresolved legacy pressure.
  pub fn has_variable_width(&self) -> bool {
    self
      .points
      .inner
      .extras
      .as_ref()
      .is_some_and(|e| e.width_factor.is_some())
      || self.has_pressure()
  }

  pub fn has_pressure(&self) -> bool {
    self.points.has_pressure()
  }

  /// Snaps every point onto the stored grid, see [`InkPoint::canonical`].
  pub fn canonicalize(&mut self) {
    self.points.canonicalize();
  }
}

/// Sentinel value in [`StrokePoints::pressure`] representing `None`.
const PRESSURE_NONE: u16 = u16::MAX;

#[derive(Clone, Debug, Default)]
struct StrokeExtras {
  width_factor: Option<Vec<Option<f32>>>,
  exact_pressure: Option<Vec<Option<f32>>>,
  tilt: Option<Vec<Option<f32>>>,
  azimuth: Option<Vec<Option<f32>>>,
  t_ms: Option<Vec<Option<u32>>>,
}

impl StrokeExtras {
  fn is_empty(&self) -> bool {
    self.width_factor.is_none()
      && self.exact_pressure.is_none()
      && self.tilt.is_none()
      && self.azimuth.is_none()
      && self.t_ms.is_none()
  }
}

#[derive(Clone, Debug, Default)]
struct StrokePointsInner {
  xy: Vec<[f32; 2]>,
  curve_bounds: OnceLock<Option<Rect>>,
  pressure: Option<Vec<u16>>,
  extras: Option<Box<StrokeExtras>>,
  /// True once `canonicalize()` has run and no mutation has occurred since.
  canonical: bool,
}

static EMPTY_POINTS: LazyLock<Arc<StrokePointsInner>> = LazyLock::new(|| {
  Arc::new(StrokePointsInner {
    xy: Vec::new(),
    pressure: None,
    extras: None,
    canonical: true,
    curve_bounds: Default::default(),
  })
});

/// Compact copy-on-write SoA storage for a stroke's sample points.
///
/// Coordinates use 8 B/pt and canonical pressure adds 2 B/pt. Resolved widths, tilt, azimuth, time and off-grid
/// pressures each use an optional vector in a boxed `extras` struct that stays absent when unused. Sharing via `Arc`
/// makes cloning a stroke (for undo history, page snapshots and canvas deltas) O(1).
///
/// Invariant: `pressure` and `extras.exact_pressure` are mutually exclusive (at most one is `Some`), and every
/// present channel vector has length `xy.len()`.
#[derive(Clone, Debug)]
pub struct StrokePoints {
  inner: Arc<StrokePointsInner>,
}

impl Default for StrokePoints {
  fn default() -> Self {
    Self {
      inner: Arc::clone(&EMPTY_POINTS),
    }
  }
}

fn packed_pressure_at(pressure: Option<&[u16]>, i: usize) -> Option<f32> {
  pressure?
    .get(i)
    .copied()
    .filter(|&q| q != PRESSURE_NONE)
    .map(|q| quant::pressure_value(i64::from(q)))
}

fn exact_quant_pressure(p: f32) -> Option<u16> {
  if !p.is_finite() || !(0.0..=1.0).contains(&p) {
    return None;
  }
  let q = quant::pressure(p);
  if quant::pressure_value(q).to_bits() == p.to_bits() {
    u16::try_from(q).ok().filter(|&v| v != PRESSURE_NONE)
  } else {
    None
  }
}

impl StrokePoints {
  /// Exact curve bounds if the curve has already been measured.
  pub fn measured_curve_bounds(&self) -> Option<Rect> {
    self.inner.curve_bounds.get().copied().flatten()
  }

  /// Use the measurements from the fitter while the points are still unique.
  pub fn remember_curve_bounds(&mut self, bounds: [f32; 4]) {
    debug_assert_eq!(curve::bounds(self), Some(bounds));
    let [x0, y0, x1, y1] = bounds;
    if let Some(inner) = Arc::get_mut(&mut self.inner) {
      let _ = inner.curve_bounds.set(Some(Rect::new(x0, y0, x1 - x0, y1 - y0)));
    }
  }

  pub fn new() -> Self {
    Self::default()
  }

  pub fn with_capacity(capacity: usize) -> Self {
    if capacity == 0 {
      return Self::default();
    }
    Self {
      inner: Arc::new(StrokePointsInner {
        xy: Vec::with_capacity(capacity),
        pressure: None,
        extras: None,
        canonical: false,
        curve_bounds: Default::default(),
      }),
    }
  }

  /// `points`, `n` of them, which are all on the stored grid ([`InkPoint::canonical`]).
  pub fn of_canonical(n: usize, points: impl Iterator<Item = InkPoint>) -> Self {
    let mut out = Self::with_capacity(n);
    out.extend(points);
    #[cfg(debug_assertions)]
    {
      let mut snapped = out.clone();
      snapped.canonicalize();
      debug_assert_eq!(out, snapped);
    }
    if let Some(inner) = Arc::get_mut(&mut out.inner) {
      inner.canonical = true;
    }
    out
  }

  fn make_mut(&mut self) -> &mut StrokePointsInner {
    let inner = Arc::make_mut(&mut self.inner);
    inner.curve_bounds.take();
    inner.canonical = false;
    inner
  }

  pub fn len(&self) -> usize {
    self.inner.xy.len()
  }

  pub fn is_empty(&self) -> bool {
    self.inner.xy.is_empty()
  }

  pub fn xy(&self) -> &[[f32; 2]] {
    &self.inner.xy
  }

  /// Drawn diameter relative to stroke width, without reading unrelated channels.
  pub fn factor_at(&self, i: usize) -> f32 {
    self
      .inner
      .extras
      .as_ref()
      .and_then(|e| e.width_factor.as_ref())
      .and_then(|v| v.get(i).copied().flatten())
      .unwrap_or_else(|| legacy_factor(self.pressure_at(i)))
  }

  /// [`Self::factor_at`] from `from` on into `out`.
  pub fn factors(&self, from: usize, out: &mut [f32]) {
    match (&self.inner.extras, &self.inner.pressure) {
      (Some(e), _) if e.width_factor.is_some() || e.exact_pressure.is_some() => {
        out.iter_mut().zip(from..).for_each(|(f, i)| *f = self.factor_at(i));
      }
      (_, Some(pressure)) => {
        for (f, p) in out.iter_mut().zip(&pressure[from..]) {
          *f = legacy_factor((*p != PRESSURE_NONE).then(|| quant::pressure_value(i64::from(*p))));
        }
      }
      _ => out.fill(legacy_factor(None)),
    }
  }

  /// No [`Self::factor_at`] is larger; found without looking at each pressure.
  pub fn factor_at_most(&self) -> f32 {
    let stored = self.inner.extras.as_ref().and_then(|e| e.width_factor.as_ref());
    let stored = stored.into_iter().flatten().flatten().copied();
    stored.fold(legacy_factor(Some(1.0)), f32::max)
  }

  pub fn pressure_at(&self, i: usize) -> Option<f32> {
    if let Some(ep) = self.inner.extras.as_ref().and_then(|e| e.exact_pressure.as_ref()) {
      return ep.get(i).copied().flatten();
    }
    packed_pressure_at(self.inner.pressure.as_deref(), i)
  }

  pub fn has_pressure(&self) -> bool {
    if let Some(ep) = self.inner.extras.as_ref().and_then(|e| e.exact_pressure.as_ref()) {
      return ep.iter().any(Option::is_some);
    }
    self
      .inner
      .pressure
      .as_ref()
      .is_some_and(|pr| pr.iter().any(|&q| q != PRESSURE_NONE))
  }

  pub fn get(&self, i: usize) -> Option<InkPoint> {
    let inner = &self.inner;
    let &[x, y] = inner.xy.get(i)?;
    let (pressure, tilt, azimuth, t_ms) = match &inner.extras {
      Some(ex) => (
        match &ex.exact_pressure {
          Some(ep) => ep.get(i).copied().flatten(),
          None => inner
            .pressure
            .as_ref()
            .and_then(|pr| pr.get(i).copied())
            .filter(|&q| q != PRESSURE_NONE)
            .map(|q| quant::pressure_value(i64::from(q))),
        },
        ex.tilt.as_ref().and_then(|v| v.get(i).copied().flatten()),
        ex.azimuth.as_ref().and_then(|v| v.get(i).copied().flatten()),
        ex.t_ms.as_ref().and_then(|v| v.get(i).copied().flatten()),
      ),
      None => (
        inner
          .pressure
          .as_ref()
          .and_then(|pr| pr.get(i).copied())
          .filter(|&q| q != PRESSURE_NONE)
          .map(|q| quant::pressure_value(i64::from(q))),
        None,
        None,
        None,
      ),
    };
    Some(InkPoint {
      x,
      y,
      pressure,
      width_factor: inner
        .extras
        .as_ref()
        .and_then(|e| e.width_factor.as_ref())
        .and_then(|v| v[i]),
      tilt,
      azimuth,
      t_ms,
    })
  }

  pub fn first(&self) -> Option<InkPoint> {
    self.get(0)
  }

  pub fn last(&self) -> Option<InkPoint> {
    self.len().checked_sub(1).and_then(|i| self.get(i))
  }

  pub fn iter(&self) -> StrokePointsIter<'_> {
    StrokePointsIter {
      points: self,
      front: 0,
      back: self.inner.xy.len(),
    }
  }

  pub fn push(&mut self, mut p: InkPoint) {
    p.elide_default_factor();
    self.make_mut().push_channels(p);
  }

  pub fn set(&mut self, i: usize, mut p: InkPoint) {
    p.elide_default_factor();
    let inner = self.make_mut();
    assert!(i < inner.xy.len(), "index {i} out of bounds for len {}", inner.xy.len());
    let len = inner.xy.len();
    inner.xy[i] = [p.x, p.y];

    // pressure
    if let Some(ep) = inner.extras.as_mut().and_then(|e| e.exact_pressure.as_mut()) {
      ep[i] = p.pressure;
    } else if let Some(pr) = &mut inner.pressure {
      match p.pressure {
        None => pr[i] = PRESSURE_NONE,
        Some(v) => match exact_quant_pressure(v) {
          Some(q) => pr[i] = q,
          None => {
            let mut ep: Vec<Option<f32>> = pr
              .iter()
              .map(|&q| (q != PRESSURE_NONE).then(|| quant::pressure_value(i64::from(q))))
              .collect();
            ep[i] = Some(v);
            inner.pressure = None;
            inner.extras.get_or_insert_with(Default::default).exact_pressure = Some(ep);
          }
        },
      }
    } else if let Some(v) = p.pressure {
      match exact_quant_pressure(v) {
        Some(q) => {
          let mut pr = vec![PRESSURE_NONE; len];
          pr[i] = q;
          inner.pressure = Some(pr);
        }
        None => {
          let mut ep = vec![None; len];
          ep[i] = Some(v);
          inner.extras.get_or_insert_with(Default::default).exact_pressure = Some(ep);
        }
      }
    }

    if inner.extras.is_some() || p.width_factor.is_some() || p.tilt.is_some() || p.azimuth.is_some() || p.t_ms.is_some()
    {
      let ex = inner.extras.get_or_insert_with(Default::default);
      let removing = p.width_factor.is_none() && ex.width_factor.as_ref().is_some_and(|v| v[i].is_some());
      set_opt(&mut ex.width_factor, i, p.width_factor, len);
      if removing && ex.width_factor.as_ref().is_some_and(|v| v.iter().all(Option::is_none)) {
        ex.width_factor = None;
      }
      set_opt(&mut ex.tilt, i, p.tilt, len);
      set_opt(&mut ex.azimuth, i, p.azimuth, len);
      set_opt(&mut ex.t_ms, i, p.t_ms, len);
      if ex.is_empty() {
        inner.extras = None;
      }
    }
  }

  pub fn truncate(&mut self, len: usize) {
    if len == 0 {
      self.clear();
      return;
    }
    if len >= self.inner.xy.len() {
      return;
    }
    let inner = self.make_mut();
    inner.xy.truncate(len);
    if let Some(pr) = &mut inner.pressure {
      pr.truncate(len);
    }
    if let Some(ex) = &mut inner.extras {
      if let Some(v) = &mut ex.exact_pressure {
        v.truncate(len);
      }
      if let Some(v) = &mut ex.width_factor {
        v.truncate(len);
      }
      if let Some(v) = &mut ex.tilt {
        v.truncate(len);
      }
      if let Some(v) = &mut ex.azimuth {
        v.truncate(len);
      }
      if let Some(v) = &mut ex.t_ms {
        v.truncate(len);
      }
    }
  }

  pub fn clear(&mut self) {
    if self.inner.xy.is_empty() && self.inner.pressure.is_none() && self.inner.extras.is_none() {
      return;
    }
    if Arc::strong_count(&self.inner) == 1 {
      let inner = self.make_mut();
      inner.xy.clear();
      inner.pressure = None;
      inner.extras = None;
      inner.canonical = false;
    } else {
      self.inner = Arc::clone(&EMPTY_POINTS);
    }
  }

  pub fn translate(&mut self, dx: f32, dy: f32) {
    if self.inner.xy.is_empty() || (dx == 0.0 && dy == 0.0) {
      return;
    }
    let inner = self.make_mut();
    for xy in &mut inner.xy {
      xy[0] += dx;
      xy[1] += dy;
    }
  }

  pub fn canonicalize(&mut self) {
    if self.inner.canonical {
      return;
    }
    let inner = Arc::make_mut(&mut self.inner);
    for xy in &mut inner.xy {
      let snapped = xy.map(|v| quant::coord_value(quant::coord(v)));
      if *xy != snapped {
        inner.curve_bounds.take();
      }
      *xy = snapped;
    }
    if let Some(ex) = &mut inner.extras {
      if let Some(ep) = ex.exact_pressure.take() {
        if ep.iter().any(Option::is_some) {
          let pr: Vec<u16> = ep
            .into_iter()
            .map(|p| p.map_or(PRESSURE_NONE, |v| quant::pressure(v) as u16))
            .collect();
          inner.pressure = Some(pr);
        } else {
          inner.pressure = None;
        }
      }
      if let Some(v) = &mut ex.width_factor {
        for (i, factor) in v.iter_mut().enumerate() {
          if let Some(f) = factor {
            let pressure = packed_pressure_at(inner.pressure.as_deref(), i);
            let value = quant::factor_value(quant::factor(*f));
            *factor = (value != legacy_factor(pressure)).then_some(value);
          }
        }
        if v.iter().all(Option::is_none) {
          ex.width_factor = None;
        }
      }
      if let Some(tilt) = &mut ex.tilt {
        if tilt.iter().any(Option::is_some) {
          for t in tilt.iter_mut().flatten() {
            *t = quant::angle_value(quant::tilt(*t));
          }
        } else {
          ex.tilt = None;
        }
      }
      if let Some(az) = &mut ex.azimuth {
        if az.iter().any(Option::is_some) {
          for a in az.iter_mut().flatten() {
            *a = quant::angle_value(quant::azimuth(*a));
          }
        } else {
          ex.azimuth = None;
        }
      }
      if let Some(t_ms) = &ex.t_ms
        && t_ms.iter().all(Option::is_none)
      {
        ex.t_ms = None;
      }
      if ex.is_empty() {
        inner.extras = None;
      }
    }
    if let Some(pr) = &inner.pressure
      && pr.iter().all(|&q| q == PRESSURE_NONE)
    {
      inner.pressure = None;
    }
    inner.shrink_to_fit();
    inner.canonical = true;
  }

  pub fn shrink_to_fit(&mut self) {
    if self.inner.xy.is_empty() && self.inner.xy.capacity() == 0 {
      return;
    }
    Arc::make_mut(&mut self.inner).shrink_to_fit();
  }

  pub fn to_vec(&self) -> Vec<InkPoint> {
    self.iter().collect()
  }

  /// Allocated heap bytes held by this stroke's point buffers.
  pub fn heap_bytes(&self) -> usize {
    let inner = &self.inner;
    let mut bytes = inner.xy.capacity() * std::mem::size_of::<[f32; 2]>();
    if let Some(pr) = &inner.pressure {
      bytes += pr.capacity() * std::mem::size_of::<u16>();
    }
    if let Some(ex) = &inner.extras {
      bytes += std::mem::size_of::<StrokeExtras>();
      if let Some(v) = &ex.exact_pressure {
        bytes += v.capacity() * std::mem::size_of::<Option<f32>>();
      }
      if let Some(v) = &ex.width_factor {
        bytes += v.capacity() * std::mem::size_of::<Option<f32>>();
      }
      if let Some(v) = &ex.tilt {
        bytes += v.capacity() * std::mem::size_of::<Option<f32>>();
      }
      if let Some(v) = &ex.azimuth {
        bytes += v.capacity() * std::mem::size_of::<Option<f32>>();
      }
      if let Some(v) = &ex.t_ms {
        bytes += v.capacity() * std::mem::size_of::<Option<u32>>();
      }
    }
    bytes
  }
}

impl StrokePointsInner {
  fn push_channels(&mut self, p: InkPoint) {
    let prev_len = self.xy.len();
    self.xy.push([p.x, p.y]);
    let cap = self.xy.capacity();

    // pressure
    if let Some(ep) = self.extras.as_mut().and_then(|e| e.exact_pressure.as_mut()) {
      ep.push(p.pressure);
    } else if let Some(pr) = &mut self.pressure {
      match p.pressure {
        None => pr.push(PRESSURE_NONE),
        Some(v) => match exact_quant_pressure(v) {
          Some(q) => pr.push(q),
          None => {
            let mut ep = Vec::with_capacity(cap);
            for &q in pr.iter() {
              ep.push((q != PRESSURE_NONE).then(|| quant::pressure_value(i64::from(q))));
            }
            ep.push(Some(v));
            self.pressure = None;
            self.extras.get_or_insert_with(Default::default).exact_pressure = Some(ep);
          }
        },
      }
    } else if let Some(v) = p.pressure {
      match exact_quant_pressure(v) {
        Some(q) => {
          let mut pr = Vec::with_capacity(cap);
          pr.resize(prev_len, PRESSURE_NONE);
          pr.push(q);
          self.pressure = Some(pr);
        }
        None => {
          let mut ep = Vec::with_capacity(cap);
          ep.resize(prev_len, None);
          ep.push(Some(v));
          self.extras.get_or_insert_with(Default::default).exact_pressure = Some(ep);
        }
      }
    }

    // width_factor, tilt, azimuth, t_ms
    if self.extras.is_some() || p.width_factor.is_some() || p.tilt.is_some() || p.azimuth.is_some() || p.t_ms.is_some()
    {
      let ex = self.extras.get_or_insert_with(Default::default);
      push_opt(&mut ex.width_factor, p.width_factor, prev_len, cap);
      push_opt(&mut ex.tilt, p.tilt, prev_len, cap);
      push_opt(&mut ex.azimuth, p.azimuth, prev_len, cap);
      push_opt(&mut ex.t_ms, p.t_ms, prev_len, cap);
    }
  }

  fn shrink_to_fit(&mut self) {
    self.xy.shrink_to_fit();
    if let Some(pr) = &mut self.pressure {
      pr.shrink_to_fit();
    }
    if let Some(ex) = &mut self.extras {
      if let Some(v) = &mut ex.exact_pressure {
        v.shrink_to_fit();
      }
      if let Some(v) = &mut ex.width_factor {
        v.shrink_to_fit();
      }
      if let Some(v) = &mut ex.tilt {
        v.shrink_to_fit();
      }
      if let Some(v) = &mut ex.azimuth {
        v.shrink_to_fit();
      }
      if let Some(v) = &mut ex.t_ms {
        v.shrink_to_fit();
      }
    }
  }
}

fn push_opt<T: Copy>(slot: &mut Option<Vec<Option<T>>>, val: Option<T>, prev_len: usize, cap: usize) {
  if let Some(v) = slot {
    v.push(val);
  } else if val.is_some() {
    let mut v = Vec::with_capacity(cap);
    v.resize(prev_len, None);
    v.push(val);
    *slot = Some(v);
  }
}

fn set_opt<T: Copy>(slot: &mut Option<Vec<Option<T>>>, i: usize, val: Option<T>, len: usize) {
  if let Some(v) = slot {
    v[i] = val;
  } else if val.is_some() {
    let mut v = vec![None; len];
    v[i] = val;
    *slot = Some(v);
  }
}

impl PartialEq for StrokePoints {
  fn eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.inner, &other.inner) || (self.len() == other.len() && self.iter().eq(other.iter()))
  }
}

impl From<Vec<InkPoint>> for StrokePoints {
  fn from(points: Vec<InkPoint>) -> Self {
    points.into_iter().collect()
  }
}

impl From<&[InkPoint]> for StrokePoints {
  fn from(points: &[InkPoint]) -> Self {
    points.iter().copied().collect()
  }
}

impl FromIterator<InkPoint> for StrokePoints {
  fn from_iter<T: IntoIterator<Item = InkPoint>>(iter: T) -> Self {
    let iter = iter.into_iter();
    let mut out = Self::with_capacity(iter.size_hint().0);
    for p in iter {
      out.push(p);
    }
    out
  }
}

impl Extend<InkPoint> for StrokePoints {
  fn extend<T: IntoIterator<Item = InkPoint>>(&mut self, iter: T) {
    let iter = iter.into_iter();
    let (lo, _) = iter.size_hint();
    let inner = self.make_mut();
    inner.xy.reserve(lo);
    if let Some(pr) = &mut inner.pressure {
      pr.reserve(lo);
    }
    if let Some(ex) = &mut inner.extras {
      if let Some(v) = &mut ex.exact_pressure {
        v.reserve(lo);
      }
      if let Some(v) = &mut ex.width_factor {
        v.reserve(lo);
      }
      if let Some(v) = &mut ex.tilt {
        v.reserve(lo);
      }
      if let Some(v) = &mut ex.azimuth {
        v.reserve(lo);
      }
      if let Some(v) = &mut ex.t_ms {
        v.reserve(lo);
      }
    }
    for mut p in iter {
      p.elide_default_factor();
      inner.push_channels(p);
    }
  }
}

#[derive(Clone, Debug)]
pub struct StrokePointsIter<'a> {
  points: &'a StrokePoints,
  front: usize,
  back: usize,
}

impl Iterator for StrokePointsIter<'_> {
  type Item = InkPoint;

  fn next(&mut self) -> Option<Self::Item> {
    if self.front >= self.back {
      return None;
    }
    let i = self.front;
    self.front += 1;
    self.points.get(i)
  }

  fn size_hint(&self) -> (usize, Option<usize>) {
    let rem = self.back - self.front;
    (rem, Some(rem))
  }
}

impl DoubleEndedIterator for StrokePointsIter<'_> {
  fn next_back(&mut self) -> Option<Self::Item> {
    if self.front >= self.back {
      return None;
    }
    self.back -= 1;
    self.points.get(self.back)
  }
}

impl ExactSizeIterator for StrokePointsIter<'_> {}
impl std::iter::FusedIterator for StrokePointsIter<'_> {}

impl<'a> IntoIterator for &'a StrokePoints {
  type Item = InkPoint;
  type IntoIter = StrokePointsIter<'a>;

  fn into_iter(self) -> Self::IntoIter {
    self.iter()
  }
}

impl Serialize for StrokePoints {
  fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeSeq;
    let mut seq = s.serialize_seq(Some(self.len()))?;
    for p in self.iter() {
      seq.serialize_element(&p)?;
    }
    seq.end()
  }
}

impl<'de> Deserialize<'de> for StrokePoints {
  fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
    struct Visitor;

    impl<'de> serde::de::Visitor<'de> for Visitor {
      type Value = StrokePoints;

      fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a sequence of ink points")
      }

      fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = StrokePoints::with_capacity(seq.size_hint().unwrap_or(0).min(4096));
        while let Some(p) = seq.next_element::<InkPoint>()? {
          out.push(p);
        }
        out.shrink_to_fit();
        Ok(out)
      }
    }

    d.deserialize_seq(Visitor)
  }
}

/// One sample of a stroke. Coordinates are points relative to the owning block's origin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InkPoint {
  pub x: f32,
  pub y: f32,
  /// Normalized 0.0..=1.0. `None` when the input device or source format had none.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub pressure: Option<f32>,
  /// Drawn diameter relative to stroke width. Unresolved points use the legacy pressure response.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub width_factor: Option<f32>,
  /// Angle between pen and the surface normal, radians (0 = upright).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tilt: Option<f32>,
  /// Pen direction projected on the surface, radians clockwise from the +x axis.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub azimuth: Option<f32>,
  /// Milliseconds since the first point of the stroke.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub t_ms: Option<u32>,
}

// Frozen storage default, independent of the current pen response.
fn legacy_factor(pressure: Option<f32>) -> f32 {
  const LEGACY_FLOOR: f32 = 0.25;
  const LEGACY_PEAK: f32 = 1.75;
  match pressure {
    Some(p) if p.is_finite() => LEGACY_FLOOR + (LEGACY_PEAK - LEGACY_FLOOR) * p.clamp(0., 1.),
    _ => 1.,
  }
}

impl InkPoint {
  #[inline]
  pub fn factor(&self) -> f32 {
    self.width_factor.unwrap_or_else(|| legacy_factor(self.pressure))
  }

  fn elide_default_factor(&mut self) {
    self.width_factor = self.width_factor.filter(|&f| f != legacy_factor(self.pressure));
  }

  pub fn new(x: f32, y: f32) -> Self {
    Self {
      x,
      y,
      ..Default::default()
    }
  }

  pub fn with_pressure(x: f32, y: f32, pressure: f32) -> Self {
    Self {
      x,
      y,
      pressure: Some(pressure),
      ..Default::default()
    }
  }

  /// Position shared by wet ink and the stored curve.
  #[inline]
  pub fn grid_position(&self) -> [f32; 2] {
    [self.x, self.y].map(|v| quant::coord_value(quant::coord(v)))
  }

  /// This point on the fixed-point grid of [`quant`]: coordinates in steps of 1/256 pt, pressure in 1/16384,
  /// factors in 1/32768, angles in 1/4096 rad, each clamped to its range, NaN as 0. Idempotent.
  /// Ink entering the model (importers, the store) is canonical, so it survives the store's compact encoding exactly.
  #[inline]
  pub fn canonical(self) -> Self {
    let [x, y] = self.grid_position();
    Self {
      x,
      y,
      pressure: self.pressure.map(|v| quant::pressure_value(quant::pressure(v))),
      width_factor: self.width_factor.map(|v| quant::factor_value(quant::factor(v))),
      tilt: self.tilt.map(|v| quant::angle_value(quant::tilt(v))),
      azimuth: self.azimuth.map(|v| quant::angle_value(quant::azimuth(v))),
      t_ms: self.t_ms,
    }
  }
}

/// Fixed-point grid of ink points. Every channel is stored as an integer number of steps (see the store's compact
/// stroke encoding); [`InkPoint::canonical`] snaps a point onto this grid so that what is stored reads back exactly.
///
/// Steps are powers of two, so a canonical `f32` times its step count is an exact integer and canonicalizing twice
/// changes nothing. Resolutions sit well below what input hardware delivers: OneNote stores 0.01 mm (0.028 pt),
/// pen digitizers report about 0.005 mm (0.014 pt) at best, 8192 pressure levels and tilt in whole degrees.
pub mod quant {
  use std::f32::consts::{FRAC_PI_2, TAU};

  /// Coordinate steps per point: 1/256 pt = 0.0014 mm.
  pub const COORD_STEPS: f64 = 256.0;
  /// Coordinates are clamped to +-2^23 pt (about 3 km), so steps fit in 32 bits.
  pub const COORD_MAX: f32 = 8_388_608.0;
  /// Pressure steps for 0.0..=1.0 (16384 levels).
  pub const PRESSURE_STEPS: f64 = 16384.0;
  /// Angle steps per radian: 1/4096 rad = 0.014 degrees.
  pub const ANGLE_STEPS: f64 = 4096.0;
  /// Tilt is clamped to 0..=pi/2, azimuth to -2pi..=2pi (both common conventions fit).
  pub const TILT_MAX: f32 = FRAC_PI_2;
  pub const AZIMUTH_MAX: f32 = TAU;

  fn steps(v: f32, lo: f32, hi: f32, per_unit: f64) -> i64 {
    if v.is_nan() {
      return 0;
    }
    // A scaled f32 has enough spare bits in f64 for the half step at every rounding boundary.
    let scaled = f64::from(v.clamp(lo, hi)) * per_unit;
    (scaled + 0.5_f64.copysign(scaled)) as i64
  }

  fn value(q: i64, per_unit: f64) -> f32 {
    (q as f64 / per_unit) as f32
  }

  pub fn coord(v: f32) -> i64 {
    steps(v, -COORD_MAX, COORD_MAX, COORD_STEPS)
  }

  pub fn coord_value(q: i64) -> f32 {
    value(q, COORD_STEPS)
  }

  pub fn pressure(v: f32) -> i64 {
    steps(v, 0.0, 1.0, PRESSURE_STEPS)
  }

  pub fn pressure_value(q: i64) -> f32 {
    value(q, PRESSURE_STEPS)
  }

  // Exactly represents the pen response at every canonical pressure.
  pub fn factor(v: f32) -> i64 {
    steps(v, 0., 4., 32768.)
  }
  pub fn factor_value(q: i64) -> f32 {
    value(q, 32768.)
  }

  pub fn tilt(v: f32) -> i64 {
    steps(v, 0.0, TILT_MAX, ANGLE_STEPS)
  }

  pub fn azimuth(v: f32) -> i64 {
    steps(v, -AZIMUTH_MAX, AZIMUTH_MAX, ANGLE_STEPS)
  }

  pub fn angle_value(q: i64) -> f32 {
    value(q, ANGLE_STEPS)
  }
}

/// Raw delta-varint binary codec for [`StrokePoints`] on the [`quant`] grid.
///
/// Layout: `flags` (u8, 2 bits per optional channel: pressure, tilt, azimuth, t_ms), point count (LEB128), zigzag
/// delta-varint x steps, y steps, then for each present optional channel an optional presence bitmap (mode `SOME`)
/// followed by zigzag delta-varint steps. Prefix 0x03 announces an appended width channel with its own mode byte.
pub mod packed {
  use std::sync::Arc;

  use super::{EMPTY_POINTS, PRESSURE_NONE, StrokeExtras, StrokePoints, StrokePointsInner, quant};

  #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
  pub enum PackedError {
    #[error("truncated")]
    Truncated,
    #[error("bad varint")]
    Varint,
    #[error("bad channel flags {0:#04x}")]
    Flags(u8),
    #[error("value off the grid or out of range")]
    Value,
    #[error("{0} bytes left over")]
    Trailing(usize),
  }

  /// Channel present on no point / every point / some points (a presence bitmap follows).
  const NONE: u8 = 0;
  const ALL: u8 = 1;
  const SOME: u8 = 2;

  fn mode_for(present: usize, total: usize) -> u8 {
    match present {
      0 => NONE,
      n if n == total => ALL,
      _ => SOME,
    }
  }

  // Reserved legacy flags. A cut immediately before the extra channel must fail too.
  const WITH_FACTORS: u8 = 3;

  /// Preserve explicit channels when re-encoding a decoded slice, including redundant factors from older writers.
  pub fn encode_slice(points: &[super::InkPoint]) -> Vec<u8> {
    let mut stored = StrokePoints::with_capacity(points.len());
    for &p in points {
      stored.make_mut().push_channels(p);
    }
    encode_raw(&stored)
  }

  pub fn encode_raw(points: &StrokePoints) -> Vec<u8> {
    let mut out = encode_base(points);
    let base_len = out.len();
    append_factors(points, &mut out);
    if out.len() != base_len {
      out.insert(0, WITH_FACTORS);
    }
    out
  }

  /// The log stores this channel separately so older readers still understand the base string.
  pub fn append_factors(points: &StrokePoints, out: &mut Vec<u8>) {
    let Some(v) = points.inner.extras.as_ref().and_then(|e| e.width_factor.as_ref()) else {
      return;
    };
    let mode = mode_for(v.iter().flatten().count(), points.len());
    if mode == NONE {
      return;
    }
    out.push(mode);
    if mode == SOME {
      write_bitmap(out, points.len(), v.iter().map(Option::is_some));
    }
    put_deltas(out, v.iter().flatten().copied().map(quant::factor));
  }

  pub fn encode_base(points: &StrokePoints) -> Vec<u8> {
    let inner = &points.inner;
    debug_assert!(
      !(inner.pressure.is_some() && inner.extras.as_ref().is_some_and(|e| e.exact_pressure.is_some())),
      "StrokePoints::pressure and extras.exact_pressure are mutually exclusive"
    );
    let n = inner.xy.len();
    let mut out = Vec::with_capacity(n * 4 + 8);

    let p_count = if let Some(pr) = &inner.pressure {
      pr.iter().filter(|&&q| q != PRESSURE_NONE).count()
    } else if let Some(ep) = inner.extras.as_ref().and_then(|e| e.exact_pressure.as_ref()) {
      ep.iter().filter(|p| p.is_some()).count()
    } else {
      0
    };
    let tilt_slice = inner.extras.as_ref().and_then(|e| e.tilt.as_deref());
    let az_slice = inner.extras.as_ref().and_then(|e| e.azimuth.as_deref());
    let t_slice = inner.extras.as_ref().and_then(|e| e.t_ms.as_deref());

    let modes = [
      mode_for(p_count, n),
      mode_for(tilt_slice.map_or(0, |v| v.iter().filter(|x| x.is_some()).count()), n),
      mode_for(az_slice.map_or(0, |v| v.iter().filter(|x| x.is_some()).count()), n),
      mode_for(t_slice.map_or(0, |v| v.iter().filter(|x| x.is_some()).count()), n),
    ];
    let mut flags = 0u8;
    for (i, &mode) in modes.iter().enumerate() {
      flags |= mode << (2 * i);
    }

    out.push(flags);
    put_varint(&mut out, n as u64);
    for axis in 0..2 {
      if inner.canonical {
        put_deltas(
          &mut out,
          inner.xy.iter().map(|xy| (xy[axis] * quant::COORD_STEPS as f32) as i64),
        );
      } else {
        put_deltas(&mut out, inner.xy.iter().map(|xy| quant::coord(xy[axis])));
      }
    }

    // Channel 0: pressure
    if modes[0] != NONE {
      if let Some(pr) = &inner.pressure {
        if modes[0] == SOME {
          write_bitmap(&mut out, n, pr.iter().map(|&q| q != PRESSURE_NONE));
        }
        put_deltas(
          &mut out,
          pr.iter().copied().filter(|&q| q != PRESSURE_NONE).map(i64::from),
        );
      } else if let Some(ep) = inner.extras.as_ref().and_then(|e| e.exact_pressure.as_deref()) {
        if modes[0] == SOME {
          write_bitmap(&mut out, n, ep.iter().map(Option::is_some));
        }
        put_deltas(&mut out, ep.iter().filter_map(|p| p.map(quant::pressure)));
      }
    }

    // Channel 1: tilt
    if modes[1] != NONE
      && let Some(v) = tilt_slice
    {
      if modes[1] == SOME {
        write_bitmap(&mut out, n, v.iter().map(Option::is_some));
      }
      put_deltas(&mut out, v.iter().filter_map(|x| x.map(quant::tilt)));
    }

    // Channel 2: azimuth
    if modes[2] != NONE
      && let Some(v) = az_slice
    {
      if modes[2] == SOME {
        write_bitmap(&mut out, n, v.iter().map(Option::is_some));
      }
      put_deltas(&mut out, v.iter().filter_map(|x| x.map(quant::azimuth)));
    }

    // Channel 3: t_ms
    if modes[3] != NONE
      && let Some(v) = t_slice
    {
      if modes[3] == SOME {
        write_bitmap(&mut out, n, v.iter().map(Option::is_some));
      }
      put_deltas(&mut out, v.iter().filter_map(|x| x.map(i64::from)));
    }

    out
  }

  /// Decodes directly into [`StrokePoints`] (`xy` + packed `u16` `pressure`, zero intermediate `Vec<InkPoint>`).
  pub fn decode_raw(bytes: &[u8]) -> Result<StrokePoints, PackedError> {
    let mut r = Reader { data: bytes, pos: 0 };
    let first = r.byte()?;
    let with_factors = first == WITH_FACTORS;
    let flags = if with_factors { r.byte()? } else { first };
    let modes: [u8; 4] = std::array::from_fn(|i| (flags >> (2 * i)) & 3);
    if modes.contains(&3) {
      return Err(PackedError::Flags(flags));
    }
    let n = r.varint()?;
    if n == 0 && flags != 0 {
      return Err(PackedError::Flags(flags));
    }
    // every point takes at least one byte per coordinate
    if n > (bytes.len() - r.pos) as u64 {
      return Err(PackedError::Truncated);
    }
    let n = n as usize;
    let mut xy = vec![[0.0f32; 2]; n];
    let mut acc = Deltas::default();
    for p in &mut xy {
      p[0] = on_grid(acc.next(&mut r)?, quant::coord, quant::coord_value)?;
    }
    acc = Deltas::default();
    for p in &mut xy {
      p[1] = on_grid(acc.next(&mut r)?, quant::coord, quant::coord_value)?;
    }

    // Channel 0: pressure (packed u16 directly)
    let pressure = match modes[0] {
      NONE => None,
      ALL => {
        let mut pr = Vec::with_capacity(n);
        let mut acc = Deltas::default();
        for _ in 0..n {
          let q = acc.next(&mut r)?;
          let _ = on_grid(q, quant::pressure, quant::pressure_value)?;
          let q16 = u16::try_from(q).map_err(|_| PackedError::Value)?;
          if q16 == PRESSURE_NONE {
            return Err(PackedError::Value);
          }
          pr.push(q16);
        }
        Some(pr)
      }
      _ => {
        let bits = read_bitmap(&mut r, n, flags)?;
        let mut pr = Vec::with_capacity(n);
        let mut acc = Deltas::default();
        for i in 0..n {
          if bit_is_set(bits, i) {
            let q = acc.next(&mut r)?;
            let _ = on_grid(q, quant::pressure, quant::pressure_value)?;
            let q16 = u16::try_from(q).map_err(|_| PackedError::Value)?;
            if q16 == PRESSURE_NONE {
              return Err(PackedError::Value);
            }
            pr.push(q16);
          } else {
            pr.push(PRESSURE_NONE);
          }
        }
        Some(pr)
      }
    };

    let mut extras: Option<Box<StrokeExtras>> = None;

    // Channel 1: tilt
    if modes[1] != NONE {
      let v = decode_opt_channel(&mut r, modes[1], n, flags, |q| {
        on_grid(q, quant::tilt, quant::angle_value)
      })?;
      extras.get_or_insert_with(Default::default).tilt = Some(v);
    }

    // Channel 2: azimuth
    if modes[2] != NONE {
      let v = decode_opt_channel(&mut r, modes[2], n, flags, |q| {
        on_grid(q, quant::azimuth, quant::angle_value)
      })?;
      extras.get_or_insert_with(Default::default).azimuth = Some(v);
    }

    // Channel 3: t_ms
    if modes[3] != NONE {
      let v = decode_opt_channel(&mut r, modes[3], n, flags, |q| {
        u32::try_from(q).map_err(|_| PackedError::Value)
      })?;
      extras.get_or_insert_with(Default::default).t_ms = Some(v);
    }

    let mut points = if xy.is_empty() && pressure.is_none() && extras.is_none() {
      StrokePoints {
        inner: Arc::clone(&EMPTY_POINTS),
      }
    } else {
      StrokePoints {
        inner: Arc::new(StrokePointsInner {
          xy,
          pressure,
          extras,
          canonical: false,
          curve_bounds: Default::default(),
        }),
      }
    };
    if with_factors {
      decode_factors(&mut points, &bytes[r.pos..])?;
    } else if r.pos != bytes.len() {
      return Err(PackedError::Trailing(bytes.len() - r.pos));
    }
    Ok(points)
  }

  pub fn decode_factors(points: &mut StrokePoints, bytes: &[u8]) -> Result<(), PackedError> {
    let mut r = Reader { data: bytes, pos: 0 };
    let mode = r.byte()?;
    if points.is_empty()
      || !matches!(mode, ALL | SOME)
      || points.inner.extras.as_ref().is_some_and(|e| e.width_factor.is_some())
    {
      return Err(PackedError::Flags(mode));
    }
    let v = decode_opt_channel(&mut r, mode, points.len(), mode, |q| {
      on_grid(q, quant::factor, quant::factor_value)
    })?;
    if r.pos != bytes.len() {
      return Err(PackedError::Trailing(bytes.len() - r.pos));
    }
    points
      .make_mut()
      .extras
      .get_or_insert_with(Default::default)
      .width_factor = Some(v);
    Ok(())
  }

  fn decode_opt_channel<T>(
    r: &mut Reader<'_>,
    mode: u8,
    n: usize,
    flags: u8,
    convert: impl Fn(i64) -> Result<T, PackedError>,
  ) -> Result<Vec<Option<T>>, PackedError> {
    let mut out = Vec::with_capacity(n);
    let mut acc = Deltas::default();
    match mode {
      ALL => {
        for _ in 0..n {
          out.push(Some(convert(acc.next(r)?)?));
        }
      }
      _ => {
        let bits = read_bitmap(r, n, flags)?;
        for i in 0..n {
          if bit_is_set(bits, i) {
            out.push(Some(convert(acc.next(r)?)?));
          } else {
            out.push(None);
          }
        }
      }
    }
    Ok(out)
  }

  fn write_bitmap(out: &mut Vec<u8>, n: usize, present: impl Iterator<Item = bool>) {
    let mut bits = vec![0u8; n.div_ceil(8)];
    for (i, on) in present.enumerate() {
      if on && let Some(byte) = bits.get_mut(i / 8) {
        *byte |= 1 << (i % 8);
      }
    }
    out.extend_from_slice(&bits);
  }

  fn read_bitmap<'a>(r: &mut Reader<'a>, n: usize, flags: u8) -> Result<&'a [u8], PackedError> {
    let bits = r.take(n.div_ceil(8))?;
    if !n.is_multiple_of(8) && bits.get(n / 8).is_some_and(|&b| b >> (n % 8) != 0) {
      return Err(PackedError::Value);
    }
    let ones: usize = bits.iter().map(|&b| b.count_ones() as usize).sum();
    // all or none present would have been written as ALL or NONE
    if ones == 0 || ones == n {
      return Err(PackedError::Flags(flags));
    }
    Ok(bits)
  }

  fn bit_is_set(bits: &[u8], i: usize) -> bool {
    bits.get(i / 8).is_some_and(|&b| b & (1 << (i % 8)) != 0)
  }

  /// The value of step `q`, if `q` is exactly what [`encode_raw`] writes for it (on the grid and in range).
  fn on_grid(q: i64, steps: fn(f32) -> i64, value: fn(i64) -> f32) -> Result<f32, PackedError> {
    let v = value(q);
    if steps(v) == q { Ok(v) } else { Err(PackedError::Value) }
  }

  fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
  }

  fn unzigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
  }

  fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
      out.push(v as u8 | 0x80);
      v >>= 7;
    }
    out.push(v as u8);
  }

  fn put_deltas(out: &mut Vec<u8>, values: impl Iterator<Item = i64>) {
    let mut prev = 0i64;
    for v in values {
      put_varint(out, zigzag(v.wrapping_sub(prev)));
      prev = v;
    }
  }

  #[derive(Default)]
  struct Deltas(i64);

  impl Deltas {
    fn next(&mut self, r: &mut Reader<'_>) -> Result<i64, PackedError> {
      self.0 = self.0.wrapping_add(unzigzag(r.varint()?));
      Ok(self.0)
    }
  }

  struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
  }

  impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, PackedError> {
      let b = *self.data.get(self.pos).ok_or(PackedError::Truncated)?;
      self.pos += 1;
      Ok(b)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], PackedError> {
      let end = self.pos.checked_add(n).ok_or(PackedError::Truncated)?;
      let out = self.data.get(self.pos..end).ok_or(PackedError::Truncated)?;
      self.pos = end;
      Ok(out)
    }

    /// LEB128, at most 10 bytes, no redundant trailing zero groups.
    fn varint(&mut self) -> Result<u64, PackedError> {
      let mut v = 0u64;
      for i in 0..10 {
        let b = self.byte()?;
        if i == 9 && b > 1 {
          return Err(PackedError::Varint);
        }
        v |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
          if b == 0 && i > 0 {
            return Err(PackedError::Varint);
          }
          return Ok(v);
        }
      }
      Err(PackedError::Varint)
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn curve_bounds_follow_copy_on_write_edits() {
    let mut stroke = Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 1.0,
      fit_to_curve: true,
      flat_ends: false,
      points: [InkPoint::new(0., 0.), InkPoint::new(1., 1.), InkPoint::new(2., 0.)]
        .into_iter()
        .collect(),
    };
    let original = stroke.bounds().unwrap();
    let copy = stroke.clone();
    stroke.points.translate(4., 2.);
    assert_eq!(stroke.bounds().unwrap().origin, Point::new(4., 2.));
    assert_eq!(copy.bounds(), Some(original));
    stroke.points.set(0, InkPoint::new(0.0001, 0.0001));
    let before = stroke.bounds();
    assert!(stroke.points.measured_curve_bounds().is_some());
    stroke.canonicalize();
    assert_ne!(stroke.bounds(), before);
    stroke.points.clear();
    assert_eq!(stroke.bounds(), None);
    stroke.points.push(InkPoint::new(1., 1.));
    assert_eq!(stroke.bounds().unwrap().origin, Point::new(1., 1.));
  }

  #[test]
  fn bounds_and_translate() {
    let stroke = |pts: &[(f32, f32)]| Stroke {
      id: StrokeId::new(),
      tool: InkTool::Pen,
      color: Color::BLACK,
      width: 1.0,
      fit_to_curve: false,
      flat_ends: false,
      points: pts.iter().map(|&(x, y)| InkPoint::new(x, y)).collect(),
    };
    let mut ink = InkContent {
      strokes: vec![stroke(&[(1.0, 1.0), (3.0, 2.0)]), stroke(&[(-1.0, 5.0)])],
    };
    assert_eq!(ink.bounds(), Some(Rect::new(-1.0, 1.0, 4.0, 4.0)));
    ink.translate(1.0, -1.0);
    assert_eq!(ink.bounds(), Some(Rect::new(0.0, 0.0, 4.0, 4.0)));
    assert!(!ink.strokes[0].has_pressure());
  }

  #[test]
  fn optional_fields_are_omitted() {
    let json = serde_json::to_string(&InkPoint::new(1.0, 2.0)).unwrap();
    assert_eq!(json, r#"{"x":1.0,"y":2.0}"#);
    let p: InkPoint = serde_json::from_str(r#"{"x":1,"y":2,"pressure":0.5,"t_ms":12}"#).unwrap();
    assert_eq!(p.pressure, Some(0.5));
    assert_eq!(p.t_ms, Some(12));
  }

  fn interesting_f32(state: &mut u64) -> f32 {
    *state = state
      .wrapping_mul(6364136223846793005)
      .wrapping_add(1442695040888963407);
    let r = (*state >> 33) as u32;
    match r % 8 {
      0 => f32::from_bits(r.rotate_left(7)),
      1 => [
        0.0,
        -0.0,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        f32::MIN,
        f32::EPSILON,
      ][r as usize % 8],
      2 => (r % 2000) as f32 / 1000.0,
      3 => quant::COORD_MAX + (r % 5) as f32 - 2.0,
      _ => (r as i32) as f32 / 977.0,
    }
  }

  #[test]
  fn canonical_is_idempotent_and_on_the_grid() {
    let mut state = 7;
    for _ in 0..200_000 {
      let mut f = || interesting_f32(&mut state);
      let p = InkPoint {
        x: f(),
        y: f(),
        width_factor: Some(f()),
        pressure: Some(f()),
        tilt: Some(f()),
        azimuth: Some(f()),
        t_ms: Some(f().to_bits()),
      };
      let c = p.canonical();
      assert_eq!(c.canonical(), c, "{p:?}");
      for v in [
        c.x,
        c.y,
        c.pressure.unwrap(),
        c.width_factor.unwrap(),
        c.tilt.unwrap(),
        c.azimuth.unwrap(),
      ] {
        assert!(v.is_finite() && v.to_bits() != (-0.0f32).to_bits(), "{p:?} -> {c:?}");
      }
      assert_eq!(quant::coord_value(quant::coord(c.x)), c.x);
      assert!((0.0..=1.0).contains(&c.pressure.unwrap()));
      assert_eq!(c.t_ms, p.t_ms);
      if p.x.is_finite() && p.x.abs() < 1e6 {
        assert!(
          (c.x - p.x).abs() <= 1.0 / 512.0 + p.x.abs() * f32::EPSILON,
          "{} -> {}",
          p.x,
          c.x
        );
      }
    }
  }

  #[test]
  fn half_steps_and_packed_coordinates_match_rounding() {
    let mut points = StrokePoints::new();
    for n in [-2147483648., -8388608., -200., -1., 0., 1., 200., 8388608., 2147483648.] {
      let x = ((n + 0.5) / quant::COORD_STEPS) as f32;
      for v in [x.next_down(), x, x.next_up()] {
        let clamped = v.clamp(-quant::COORD_MAX, quant::COORD_MAX);
        assert_eq!(
          quant::coord(v),
          (f64::from(clamped) * quant::COORD_STEPS).round() as i64
        );
        points.push(InkPoint::new(v, -v));
      }
    }
    let bytes = packed::encode_base(&points);
    points.canonicalize();
    assert_eq!(packed::encode_base(&points), bytes);
  }

  #[test]
  fn canonical_values() {
    let p = InkPoint::with_pressure(1.0 / 3.0, -2.5, 0.5).canonical();
    assert_eq!((p.x, p.y, p.pressure), (85.0 / 256.0, -2.5, Some(0.5)));
    let p = InkPoint {
      x: f32::NAN,
      y: f32::INFINITY,
      tilt: Some(9.0),
      azimuth: Some(-9.0),
      ..Default::default()
    }
    .canonical();
    assert_eq!((p.x, p.y), (0.0, quant::COORD_MAX));
    assert_eq!(p.tilt, Some(quant::angle_value(quant::tilt(quant::TILT_MAX))));
    assert_eq!(p.azimuth, Some(quant::angle_value(quant::azimuth(-quant::AZIMUTH_MAX))));
    assert_eq!(p.pressure, None);
  }

  #[test]
  fn stroke_points_roundtrip_all_channels() {
    for mask in 0..81u32 {
      let modes: [u32; 4] = std::array::from_fn(|i| mask / 3u32.pow(i as u32) % 3);
      for exact_grid in [false, true] {
        let raw: Vec<InkPoint> = (0..11)
          .map(|i| {
            let on = |m: u32| m == 1 || (m == 2 && i % 2 == 0);
            let p = if exact_grid {
              quant::pressure_value((i as i64 * 1234) % 16385)
            } else {
              0.1 + i as f32 * 0.07
            };
            InkPoint {
              x: i as f32 + 0.125,
              y: -(i as f32) / 3.0,
              width_factor: on(modes[1]).then_some(1.25),
              pressure: on(modes[0]).then_some(p),
              tilt: on(modes[1]).then_some(0.2 + i as f32 * 0.05),
              azimuth: on(modes[2]).then_some(-0.5 + i as f32 * 0.1),
              t_ms: on(modes[3]).then_some(i * 8),
            }
          })
          .collect();

        let sp = StrokePoints::from(raw.clone());
        assert_eq!(sp.len(), raw.len());
        assert_eq!(sp.to_vec(), raw, "exact roundtrip failed for modes {modes:?}");
        for (i, expected) in raw.iter().enumerate() {
          assert_eq!(sp.get(i), Some(*expected));
          assert_eq!(sp.pressure_at(i), expected.pressure);
        }
        assert_eq!(sp.has_pressure(), raw.iter().any(|p| p.pressure.is_some()));

        assert_eq!(
          serde_json::to_string(&sp).unwrap(),
          serde_json::to_string(&raw).unwrap()
        );
        let from_json: StrokePoints = serde_json::from_str(&serde_json::to_string(&sp).unwrap()).unwrap();
        assert_eq!(from_json, sp);

        let mut canon = sp.clone();
        canon.canonicalize();
        let expected_canon: Vec<InkPoint> = raw.iter().map(|p| p.canonical()).collect();
        assert_eq!(canon.to_vec(), expected_canon);
        if modes[1] == 0 && modes[2] == 0 && modes[3] == 0 {
          assert!(canon.inner.extras.is_none());
        }
      }
    }

    // Quant and Exact representations of equal grid values compare equal
    let mut exact = StrokePoints::from(vec![
      InkPoint::with_pressure(1.0, 2.0, 0.3),
      InkPoint::with_pressure(3.0, 4.0, 0.5),
    ]);
    exact.set(0, InkPoint::with_pressure(1.0, 2.0, 0.25));
    let quant_pts = StrokePoints::from(vec![
      InkPoint::with_pressure(1.0, 2.0, 0.25),
      InkPoint::with_pressure(3.0, 4.0, 0.5),
    ]);
    assert_eq!(exact, quant_pts);

    // pressure: Some([u16::MAX]) equals pressure: None
    let mut cleared = StrokePoints::from(vec![InkPoint::with_pressure(1.0, 2.0, 0.5)]);
    cleared.set(0, InkPoint::new(1.0, 2.0));
    let none = StrokePoints::from(vec![InkPoint::new(1.0, 2.0)]);
    assert_eq!(cleared, none);
    assert!(!cleared.has_pressure());
  }

  #[test]
  fn redundant_factors_need_no_extra_storage() {
    let mut pts = StrokePoints::default();
    let mut p = InkPoint::with_pressure(1., 2., 0.25);
    p.width_factor = Some(0.625);
    pts.push(p);
    pts.push(InkPoint {
      width_factor: Some(1.),
      ..InkPoint::default()
    });
    assert!(pts.inner.extras.is_none());
    pts.set(
      0,
      InkPoint {
        width_factor: Some(2.),
        ..p
      },
    );
    assert_eq!(pts.factor_at(0), 2.);
    assert_eq!(pts.factor_at(1), 1.);
    pts.set(0, p);
    assert_eq!(pts.factor_at(0), 0.625);
    assert!(pts.inner.extras.is_none());
    pts.set(
      0,
      InkPoint {
        width_factor: Some(0.625001),
        ..p
      },
    );
    assert!(pts.inner.extras.is_some());
    pts.canonicalize();
    assert!(pts.inner.extras.is_none());
  }

  #[test]
  fn canonical_pressure_stroke_is_ten_bytes_per_point() {
    let mut pts: StrokePoints = (0..10_000)
      .map(|i| InkPoint::with_pressure(i as f32 * 0.5, (i as f32 * 0.1).sin(), (i % 100) as f32 / 100.0))
      .collect();
    pts.canonicalize();
    assert!(pts.inner.extras.is_none());
    assert_eq!(pts.heap_bytes(), 100_000);
    // Clones share the underlying point buffer and canonicalize() is a no-op once canonical.
    let mut cloned = pts.clone();
    assert!(Arc::ptr_eq(&pts.inner, &cloned.inner));
    cloned.canonicalize();
    assert!(Arc::ptr_eq(&pts.inner, &cloned.inner));
    cloned.translate(1.0, 0.0);
    assert!(!Arc::ptr_eq(&pts.inner, &cloned.inner));
  }

  #[test]
  fn packed_raw_roundtrip_and_strict_reject() {
    let pts: StrokePoints = (0..25)
      .map(|i| InkPoint {
        x: i as f32 * 0.75,
        y: -(i as f32) * 0.25,
        width_factor: (i % 4 == 0).then_some(2.5),
        pressure: (i % 3 != 0).then_some(0.25),
        tilt: (i % 2 == 0).then_some(0.5),
        azimuth: Some(-1.0),
        t_ms: Some(i * 10),
      })
      .collect();
    let raw = packed::encode_raw(&pts);
    let back = packed::decode_raw(&raw).unwrap();
    let mut expected = pts.clone();
    expected.canonicalize();
    assert_eq!(back, expected);
    assert_eq!(packed::encode_raw(&back), raw);

    for cut in 0..raw.len() {
      assert!(packed::decode_raw(&raw[..cut]).is_err(), "cut {cut}");
    }
    let mut trailing = raw.clone();
    trailing.push(0);
    assert_eq!(packed::decode_raw(&trailing), Err(packed::PackedError::Trailing(1)));
    assert_eq!(packed::decode_raw(&[0xff, 0]), Err(packed::PackedError::Flags(0xff)));
    assert_eq!(packed::decode_raw(&[0, 0x80, 0x00]), Err(packed::PackedError::Varint));
    assert_eq!(
      packed::decode_raw(&[1, 1, 0, 0, 0x82, 0x80, 0x02]),
      Err(packed::PackedError::Value)
    );
  }
}
