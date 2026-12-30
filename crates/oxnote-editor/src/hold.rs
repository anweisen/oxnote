//! Hold to snap (M18-1): the stroke in progress, and the clean shape shown in its place while the pointer is held
//! still. The drawn ink goes on growing underneath, so moving on gives all of it back.

use oxnote_core::{BlockId, InkTool, Stroke, StrokeId};
use oxnote_ink::shape::{SegmentKind, Shape, fit};
use oxnote_ink::{Sample, StrokeBuilder, WetStroke};

/// The pointer rests while it stays this close to where it came to rest, screen pixels (at 96 dpi, zoom included).
const HOLD_RADIUS_PX: f32 = 3.0;
/// Resting this long snaps the stroke to a shape.
const HOLD_MS: u32 = 450;
/// Moving further than this from where the pointer was when the stroke snapped goes back to the drawn ink.
const LEAVE_PX: f32 = 8.0;

enum Hold {
  /// Snaps once the pointer has rested long enough.
  Waiting,
  /// No shape fits: not tried again before the pointer has left the radius.
  Refused,
  Snapped(WetStroke),
}

/// A rest the host reported from silence alone. The next event may still show that the app only had not seen it yet.
struct Claim {
  /// [`InkGesture::at`] before the claim.
  at: (f32, f32),
  /// How long the pointer had to be silent after its last sample.
  due: u32,
}

/// A finished stroke as drawn, and the strokes that replace it, the first with the same id; none: it stays.
pub(crate) struct Finished {
  pub drawn: Stroke,
  pub clean: Vec<Stroke>,
  /// Where a highlighter went, before thinning: that drops a way back along a straight line.
  pub path: Vec<[f32; 2]>,
  /// Sample times along `path` (ms from the first sample), for the fast-word vs slow-letter speed rule (M18-2).
  pub times: Vec<Option<u32>>,
  /// The new layer that a try that failed was to make for it: should that arrive later, the stroke is there once.
  pub layer: Option<BlockId>,
}

pub(crate) struct InkGesture {
  builder: StrokeBuilder,
  hold: Hold,
  /// Where the pointer came to rest, or was when the stroke snapped.
  at: (f32, f32),
  /// When it came to rest.
  since: u32,
  last: Sample,
  claim: Option<Claim>,
}

impl InkGesture {
  pub fn new(mut builder: StrokeBuilder, sample: Sample) -> Self {
    builder.push(&[sample]);
    Self {
      builder,
      hold: Hold::Waiting,
      at: (sample.x, sample.y),
      since: sample.t_ms,
      last: sample,
      claim: None,
    }
  }

  /// Samples of one event; `pixel` is the size of a screen pixel in page points.
  pub fn push(&mut self, samples: &[Sample], pixel: f32) {
    self.builder.push(samples);
    for s in samples.iter().filter(|s| !s.predicted) {
      self.heard(s.t_ms);
      let reach = match self.hold {
        Hold::Snapped(_) => LEAVE_PX,
        Hold::Waiting | Hold::Refused => HOLD_RADIUS_PX,
      };
      if (s.x - self.at.0).hypot(s.y - self.at.1) > reach * pixel {
        self.at = (s.x, s.y);
        self.since = s.t_ms;
        self.hold = Hold::Waiting;
      }
      self.last = *s;
    }
    self.rested(0, pixel);
  }

  /// How long after the last sample the stroke snaps if no other one comes, `None` while there is nothing to wait for.
  pub fn due(&self) -> Option<u32> {
    // samples of one event may be out of order
    let rested = (self.last.t_ms.wrapping_sub(self.since) as i32).max(0) as u32;
    matches!(self.hold, Hold::Waiting).then(|| HOLD_MS.saturating_sub(rested))
  }

  /// No sample came for `ms` after the last one.
  pub fn rested(&mut self, ms: u32, pixel: f32) {
    if let Some(due) = self.due().filter(|due| ms >= *due) {
      self.claim = (due > 0).then_some(Claim { at: self.at, due });
      self.at = (self.last.x, self.last.y);
      self.hold = self.fit(pixel).map_or(Hold::Refused, Hold::Snapped);
    }
  }

  /// The next event after a claimed rest is from `t_ms`. If that is within the rest, there was none: the drawn ink is
  /// back and the hold goes on as if nothing had been claimed. A clock that jumped back says nothing.
  pub fn heard(&mut self, t_ms: u32) {
    let Some(claim) = self.claim.take() else { return };
    let later = t_ms.wrapping_sub(self.last.t_ms) as i32;
    if (-(HOLD_MS as i32)..claim.due as i32).contains(&later) {
      self.at = claim.at;
      self.hold = Hold::Waiting;
    }
  }

  fn fit(&self, pixel: f32) -> Option<WetStroke> {
    let wet = self.builder.wet();
    let mut drawn = wet.points[..wet.committed].to_vec();
    // smoothing lags behind the pointer; the stroke ends where it is
    let end = drawn.last_mut()?;
    (end.x, end.y) = (self.last.x, self.last.y);
    let shape = fit(&drawn, wet.style.width, pixel)?;
    if wet.style.tool == InkTool::Highlighter && !is_line(&shape) {
      return None;
    }
    let points: Vec<_> = shape.points().iter().collect();
    let mut style = wet.style;
    style.width = shape.width;
    Some(WetStroke {
      style,
      committed: points.len(),
      curve: false,
      points,
    })
  }

  pub fn snapped(&self) -> bool {
    matches!(self.hold, Hold::Snapped(_))
  }

  pub fn wet(&self) -> &WetStroke {
    match &self.hold {
      Hold::Snapped(shape) => shape,
      Hold::Waiting | Hold::Refused => self.builder.wet(),
    }
  }

  pub fn finish(self, id: StrokeId) -> Option<Finished> {
    let wet = self.builder.wet();
    let (path, times) = match wet.style.tool {
      InkTool::Highlighter => (
        wet.points[..wet.committed].iter().map(|p| [p.x, p.y]).collect(),
        wet.points[..wet.committed].iter().map(|p| p.t_ms).collect(),
      ),
      InkTool::Pen | InkTool::Pencil => (Vec::new(), Vec::new()),
    };
    let drawn = self.builder.finish(id)?;
    let clean = match self.hold {
      Hold::Snapped(shape) => vec![Stroke {
        width: shape.style.width,
        fit_to_curve: false,
        points: shape.points.into(),
        ..drawn.clone()
      }],
      Hold::Waiting | Hold::Refused => Vec::new(),
    };
    Some(Finished {
      drawn,
      clean,
      path,
      times,
      layer: None,
    })
  }
}

fn is_line(shape: &Shape) -> bool {
  matches!(&shape.segments[..], [s] if s.kind == SegmentKind::Line)
}
