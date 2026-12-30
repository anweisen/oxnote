//! Animated and static 18 px sync-state and touch-switch icons for GPUI. All paths, timings and curves come from
//! `oxnote_editor::{icons, motion}`. Static layers use cached SVG byte slices (never generated per frame); partial
//! pen-stroke draw-in during the 360 ms reveal uses GPUI's `PathBuilder::stroke` with round caps and joins.
//! Note: GPUI `Svg` has no Gaussian blur filter, so the 1.5 px blur of the web spec is omitted in favour of the same
//! scale + opacity crossfade.

use std::collections::HashMap;
use std::f32::consts::PI;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui::{
  AnyElement, Bounds, LineCap, LineJoin, PathBuilder, PathStyle, Pixels, StrokeOptions, Transformation, canvas, div,
  point, prelude::*, px, radians, rgb, rgba, size, svg,
};
use oxnote_editor::icons::{self, Tone};
use oxnote_editor::motion::{self, morph};
use oxnote_editor::route::TouchMode;
use oxnote_store::SyncState;

use super::chrome::Palette;

const SIZE: f32 = icons::DISPLAY_PX;
const SCALE: f32 = SIZE / icons::VIEWBOX;
const STROKE_PX: f32 = icons::STROKE_WIDTH * SCALE;

/// Static SVG byte cache keyed by raw path data: at most ~15 static layer SVGs for the whole app.
fn static_svg_bytes(d: &'static str) -> &'static [u8] {
  static CACHE: OnceLock<Mutex<HashMap<&'static str, &'static [u8]>>> = OnceLock::new();
  let mut map = CACHE.get_or_init(Default::default).lock().unwrap();
  map
    .entry(d)
    .or_insert_with(|| Box::leak(icons::svg_doc(&[d]).into_boxed_str()).as_bytes())
}

pub(super) fn tone_rgb(p: Palette, tone: Tone) -> u32 {
  match tone {
    Tone::Muted => p.muted,
    Tone::Warn => p.warning,
    Tone::Bad => p.bad,
    Tone::Accent => p.accent,
  }
}

fn lerp_rgb(a: u32, b: u32, t: f32) -> u32 {
  let t = t.clamp(0.0, 1.0);
  let ch = |c: u32, shift: u32| ((c >> shift) & 0xff) as f32;
  let mix = |shift: u32| {
    (ch(a, shift) + (ch(b, shift) - ch(a, shift)) * t)
      .round()
      .clamp(0.0, 255.0) as u32
  };
  (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

#[derive(Clone, Copy, Debug)]
struct LeavingLayer {
  path: &'static str,
  color: u32,
  turns: bool,
  round: bool,
  open: bool,
  start_opacity: f32,
  start_scale: f32,
  start_deg: f32,
}

#[derive(Clone, Debug)]
pub(super) struct SyncMorph {
  pub from: SyncState,
  pub to: SyncState,
  pub started: Instant,
  pub duration: Duration,
  from_tone: Tone,
  to_tone: Tone,
  leaving: Vec<LeavingLayer>,
}

impl SyncMorph {
  fn progress(&self, now: Instant) -> f32 {
    let dur = self.duration.as_secs_f32().max(1e-3);
    (now.saturating_duration_since(self.started).as_secs_f32() / dur).clamp(0.0, 1.0)
  }

  fn done(&self, now: Instant) -> bool {
    now.saturating_duration_since(self.started) >= self.duration
  }
}

#[derive(Clone, Debug)]
pub(super) struct TouchMorph {
  pub from_draws: bool,
  pub to_draws: bool,
  pub started: Instant,
  pub duration: Duration,
  start_out_opacity: f32,
  start_out_scale: f32,
}

impl TouchMorph {
  fn progress(&self, now: Instant) -> f32 {
    let dur = self.duration.as_secs_f32().max(1e-3);
    (now.saturating_duration_since(self.started).as_secs_f32() / dur).clamp(0.0, 1.0)
  }

  fn done(&self, now: Instant) -> bool {
    now.saturating_duration_since(self.started) >= self.duration
  }
}

#[cfg(gui_test)]
pub(super) fn parse_sync_state(name: &str) -> Option<SyncState> {
  match name {
    "read_only" => Some(SyncState::ReadOnly),
    "paused" => Some(SyncState::Paused),
    "on_device" => Some(SyncState::OnDevice),
    "read_error" => Some(SyncState::ReadError),
    "lost_edits" => Some(SyncState::LostEdits),
    "waiting" => Some(SyncState::Waiting),
    "browser_only" => Some(SyncState::BrowserOnly),
    "in_sync" => Some(SyncState::InSync),
    _ => None,
  }
}

/// Active icon animations on the desktop window. Idle = all `None` -> zero repaints and zero frame requests.
#[derive(Default)]
pub(super) struct Glyphs {
  pub sync_morph: Option<SyncMorph>,
  pub sync_confirm: Option<Instant>,
  pub touch_morph: Option<TouchMorph>,
  /// Monotonic frame counter while an animation is active so cached chrome parts rebuild per animation frame.
  pub frame: u64,
  /// Optional override for automation tests and screenshots.
  #[cfg(gui_test)]
  pub reduced_motion_override: Option<bool>,
  #[cfg(gui_test)]
  pub sync_preview: Option<SyncState>,
}

impl Glyphs {
  pub fn reduced_motion(&self) -> bool {
    #[cfg(gui_test)]
    if let Some(v) = self.reduced_motion_override {
      return v;
    }
    crate::pen::reduced_motion()
  }

  /// Starts or interrupts a sync state transition. Never starts while reduced motion is on or a stroke is active.
  pub fn start_sync(&mut self, from: SyncState, to: SyncState, palette: Palette, inking: bool, now: Instant) {
    if from == to {
      return;
    }
    if inking || self.reduced_motion() {
      self.sync_morph = None;
      return;
    }
    let next = icons::sync_icon(to);
    let prev = icons::sync_icon(from);
    let mut leaving = Vec::new();
    let prev_color = self
      .sync_morph
      .as_ref()
      .map(|m| {
        let p = motion::ease(m.progress(now));
        lerp_rgb(tone_rgb(palette, m.from_tone), tone_rgb(palette, m.to_tone), p)
      })
      .unwrap_or_else(|| tone_rgb(palette, prev.tone));

    // Sample current visual state of outgoing layers when interrupting an active morph.
    let (frame_opacity, frame_scale, sign_opacity) = match &self.sync_morph {
      Some(m) => {
        let t = m.progress(now);
        let f_in = if icons::sync_icon(m.from).frame == prev.frame {
          (1.0, 1.0)
        } else {
          let local = ((t - morph::FRAME_IN_DELAY_FRAC) / (1.0 - morph::FRAME_IN_DELAY_FRAC)).clamp(0.0, 1.0);
          let e = motion::ease_out(local);
          (e, morph::GONE_SCALE + (1.0 - morph::GONE_SCALE) * e)
        };
        let s_in = if prev.frameless {
          ((t * motion::STATE_CHANGE_MS as f32 - morph::LOST_STEM.0 as f32) / morph::LOST_STEM.1 as f32).clamp(0.0, 1.0)
        } else {
          let s0 = morph::SIGN_DRAW_START_MS as f32 / motion::STATE_CHANGE_MS as f32;
          ((t - s0) / (1.0 - s0)).clamp(0.0, 1.0)
        };
        (f_in.0, f_in.1, s_in)
      }
      None => (1.0, 1.0, 1.0),
    };

    if prev.frame != next.frame && frame_opacity > 0.02 {
      leaving.push(LeavingLayer {
        path: prev.frame,
        color: prev_color,
        turns: prev.frameless,
        round: false,
        open: prev.frameless,
        start_opacity: frame_opacity,
        start_scale: frame_scale,
        start_deg: 0.0,
      });
    }
    if prev.sign != next.sign && sign_opacity > 0.02 {
      leaving.push(LeavingLayer {
        path: prev.sign,
        color: prev_color,
        turns: true,
        round: prev.round_sign,
        open: prev.frameless,
        start_opacity: sign_opacity,
        start_scale: 1.0,
        start_deg: 0.0,
      });
    }
    self.sync_morph = Some(SyncMorph {
      from,
      to,
      started: now,
      duration: Duration::from_millis(u64::from(motion::STATE_CHANGE_MS)),
      from_tone: prev.tone,
      to_tone: next.tone,
      leaving,
    });
    self.frame = self.frame.wrapping_add(1).max(1);
  }

  /// Starts the 200 ms Ctrl+S confirmation press on the sync icon when allowed.
  pub fn start_confirm(&mut self, state: SyncState, inking: bool, now: Instant) {
    if !state.allows_save_confirm() || inking || self.reduced_motion() {
      return;
    }
    self.sync_confirm = Some(now);
    self.frame = self.frame.wrapping_add(1).max(1);
  }

  /// Starts or interrupts the 180 ms touch switch sign blend (finger stays completely still).
  pub fn start_touch(&mut self, from_draws: bool, to_draws: bool, inking: bool, now: Instant) {
    if from_draws == to_draws {
      return;
    }
    if inking || self.reduced_motion() {
      self.touch_morph = None;
      return;
    }
    let (start_out_opacity, start_out_scale) = match &self.touch_morph {
      Some(m) => {
        let local =
          ((m.progress(now) - morph::MARK_BLEND_DELAY_FRAC) / (1.0 - morph::MARK_BLEND_DELAY_FRAC)).clamp(0.0, 1.0);
        let e = motion::ease_out(local);
        (e.max(0.05), morph::GONE_SCALE + (1.0 - morph::GONE_SCALE) * e)
      }
      None => (1.0, 1.0),
    };
    self.touch_morph = Some(TouchMorph {
      from_draws,
      to_draws,
      started: now,
      duration: Duration::from_millis(u64::from(motion::CLICK_MS)),
      start_out_opacity,
      start_out_scale,
    });
    self.frame = self.frame.wrapping_add(1).max(1);
  }

  /// Cancels any active icon animation when a stroke begins so nothing animates during inking.
  pub fn cancel_for_stroke(&mut self) -> bool {
    let had = self.sync_morph.is_some() || self.sync_confirm.is_some() || self.touch_morph.is_some();
    self.sync_morph = None;
    self.sync_confirm = None;
    self.touch_morph = None;
    had
  }

  /// Prunes finished animations; returns whether any animation still needs another frame.
  pub fn tick(&mut self, now: Instant) -> bool {
    if self.sync_morph.as_ref().is_some_and(|m| m.done(now)) {
      self.sync_morph = None;
    }
    if self
      .sync_confirm
      .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_millis(u64::from(motion::CONFIRM_MS)))
    {
      self.sync_confirm = None;
    }
    if self.touch_morph.as_ref().is_some_and(|m| m.done(now)) {
      self.touch_morph = None;
    }
    if self.is_animating() {
      self.frame = self.frame.wrapping_add(1).max(1);
      true
    } else {
      false
    }
  }

  pub fn is_animating(&self) -> bool {
    self.sync_morph.is_some() || self.sync_confirm.is_some() || self.touch_morph.is_some()
  }
}

fn layer_svg(path: &'static str, color: u32, transform: Transformation) -> gpui::Svg {
  svg()
    .data(static_svg_bytes(path))
    .size(px(SIZE))
    .text_color(rgb(color))
    .with_transformation(transform)
}

fn confirm_scale(confirm: Option<Instant>, now: Instant) -> f32 {
  let Some(started) = confirm else {
    return 1.0;
  };
  let dur = motion::CONFIRM_MS as f32;
  let t = (now.saturating_duration_since(started).as_secs_f32() * 1000.0 / dur).clamp(0.0, 1.0);
  if t >= 1.0 {
    return 1.0;
  }
  let dip = if t < 0.5 {
    motion::ease_in_out(t * 2.0)
  } else {
    1.0 - motion::ease_in_out((t - 0.5) * 2.0)
  };
  1.0 - (1.0 - motion::CONFIRM_SCALE) * dip
}

/// Static 18 px sync glyph for cards and menus (zero animation).
pub(super) fn static_sync_glyph(state: SyncState, p: Palette) -> AnyElement {
  let icon = icons::sync_icon(state);
  let color = tone_rgb(p, icon.tone);
  div()
    .relative()
    .size(px(SIZE))
    .flex_none()
    .child(
      div()
        .absolute()
        .inset_0()
        .child(layer_svg(icon.frame, color, Transformation::default())),
    )
    .child(
      div()
        .absolute()
        .inset_0()
        .child(layer_svg(icon.sign, color, Transformation::default())),
    )
    .into_any_element()
}

/// Static 18 px touch glyph for menus (finger + mode sign).
pub(super) fn static_touch_glyph(mode: TouchMode, color: u32) -> AnyElement {
  div()
    .relative()
    .size(px(SIZE))
    .flex_none()
    .child(
      div()
        .absolute()
        .inset_0()
        .child(layer_svg(icons::FINGER, color, Transformation::default())),
    )
    .child(div().absolute().inset_0().child(layer_svg(
      icons::touch_mode_sign(mode),
      color,
      Transformation::default(),
    )))
    .into_any_element()
}

/// Live 18 px sync glyph for the title bar button (static cached layers when idle, 3-step morph when transitioning).
pub(super) fn sync_glyph(
  state: SyncState,
  morph_state: Option<&SyncMorph>,
  confirm: Option<Instant>,
  p: Palette,
  now: Instant,
) -> AnyElement {
  let press_s = confirm_scale(confirm, now);
  let Some(m) = morph_state.filter(|m| !m.done(now)) else {
    let icon = icons::sync_icon(state);
    let color = tone_rgb(p, icon.tone);
    let tr = Transformation::scale(size(press_s, press_s));
    return div()
      .relative()
      .size(px(SIZE))
      .flex_none()
      .child(div().absolute().inset_0().child(layer_svg(icon.frame, color, tr)))
      .child(div().absolute().inset_0().child(layer_svg(icon.sign, color, tr)))
      .into_any_element();
  };

  let t = m.progress(now);
  let elapsed_ms = t * motion::STATE_CHANGE_MS as f32;
  let to_icon = icons::sync_icon(m.to);
  let from_icon = icons::sync_icon(m.from);
  let color = lerp_rgb(tone_rgb(p, m.from_tone), tone_rgb(p, m.to_tone), motion::ease(t));

  let mut box_el = div().relative().size(px(SIZE)).flex_none();

  // 1. Outgoing layers (frame blends out; sign turns away in first 300 ms).
  for layer in &m.leaving {
    let dur = if layer.turns {
      morph::TURN_END_MS as f32
    } else {
      motion::STATE_CHANGE_MS as f32 * morph::FRAME_OUT_FRAC
    };
    let u = (elapsed_ms / dur).clamp(0.0, 1.0);
    if u >= 1.0 {
      continue;
    }
    let e = motion::ease_in_out(u);
    let (opacity, sc, deg) = if layer.turns {
      let far = if layer.round {
        morph::TURN_ROUND_DEG
      } else {
        morph::TURN_DEG
      };
      // Fades in the second half (offset 0.5).
      let mid_op = if layer.open { 0.6 } else { 1.0 } * layer.start_opacity;
      let op = if u < 0.5 {
        layer.start_opacity + (mid_op - layer.start_opacity) * (u * 2.0)
      } else {
        mid_op * (1.0 - (u - 0.5) * 2.0)
      };
      let sc = layer.start_scale + (morph::TURN_SCALE - layer.start_scale) * e;
      let deg = layer.start_deg + (far - layer.start_deg) * e;
      (op, sc, deg)
    } else {
      let op = layer.start_opacity * (1.0 - e);
      let sc = layer.start_scale + (morph::GONE_SCALE - layer.start_scale) * e;
      (op, sc, 0.0)
    };
    if opacity > 0.01 {
      let tr = Transformation::rotate(radians(deg * PI / 180.0))
        .with_scaling(size(sc * press_s, sc * press_s))
        .with_alpha(opacity);
      box_el = box_el.child(div().absolute().inset_0().child(layer_svg(layer.path, layer.color, tr)));
    }
  }

  // 2. Incoming frame: stays if shared, blends in if framed, or drawn in order if frameless (LostEdits).
  if to_icon.frameless {
    box_el = box_el.child(draw_lost_strokes(elapsed_ms, color, press_s));
  } else {
    if from_icon.frame == to_icon.frame {
      let tr = Transformation::scale(size(press_s, press_s));
      box_el = box_el.child(div().absolute().inset_0().child(layer_svg(to_icon.frame, color, tr)));
    } else {
      let local = ((t - morph::FRAME_IN_DELAY_FRAC) / (1.0 - morph::FRAME_IN_DELAY_FRAC)).clamp(0.0, 1.0);
      if local > 0.0 {
        let e = motion::ease_out(local);
        let sc = (morph::GONE_SCALE + (1.0 - morph::GONE_SCALE) * e) * press_s;
        let tr = Transformation::scale(size(sc, sc)).with_alpha(e);
        box_el = box_el.child(div().absolute().inset_0().child(layer_svg(to_icon.frame, color, tr)));
      }
    }
    // 3. Incoming sign: drawn like a pen stroke from 240 ms to 600 ms.
    let draw_u =
      ((elapsed_ms - morph::SIGN_DRAW_START_MS as f32) / morph::SIGN_DRAW_DURATION_MS as f32).clamp(0.0, 1.0);
    if draw_u > 0.0 {
      let frac = motion::ease_out(draw_u);
      let alpha = (draw_u / 0.08).min(1.0);
      box_el = box_el.child(draw_sign_stroke(m.to, frac, alpha, color, press_s));
    }
  }

  box_el.into_any_element()
}

/// Live 18 px touch switch glyph: finger stays completely still, sign blends in 180 ms.
pub(super) fn touch_glyph(draws: bool, morph_state: Option<&TouchMorph>, color: u32, now: Instant) -> AnyElement {
  let Some(m) = morph_state.filter(|m| !m.done(now)) else {
    return div()
      .relative()
      .size(px(SIZE))
      .flex_none()
      .child(
        div()
          .absolute()
          .inset_0()
          .child(layer_svg(icons::FINGER, color, Transformation::default())),
      )
      .child(
        div()
          .absolute()
          .inset_0()
          .child(layer_svg(icons::touch_sign(draws), color, Transformation::default())),
      )
      .into_any_element();
  };

  let t = m.progress(now);
  let mut box_el = div()
    .relative()
    .size(px(SIZE))
    .flex_none()
    .child(
      div()
        .absolute()
        .inset_0()
        .child(layer_svg(icons::FINGER, color, Transformation::default())),
    );

  // Outgoing sign blends out.
  let out_u = (t / morph::FRAME_OUT_FRAC).clamp(0.0, 1.0);
  if out_u < 1.0 {
    let e = motion::ease_in_out(out_u);
    let op = m.start_out_opacity * (1.0 - e);
    let sc = m.start_out_scale + (morph::GONE_SCALE - m.start_out_scale) * e;
    if op > 0.01 {
      let tr = Transformation::scale(size(sc, sc)).with_alpha(op);
      box_el = box_el.child(
        div()
          .absolute()
          .inset_0()
          .child(layer_svg(icons::touch_sign(m.from_draws), color, tr)),
      );
    }
  }

  // Incoming sign blends in.
  let in_u = ((t - morph::MARK_BLEND_DELAY_FRAC) / (1.0 - morph::MARK_BLEND_DELAY_FRAC)).clamp(0.0, 1.0);
  if in_u > 0.0 {
    let e = motion::ease_out(in_u);
    let sc = morph::GONE_SCALE + (1.0 - morph::GONE_SCALE) * e;
    let tr = Transformation::scale(size(sc, sc)).with_alpha(e);
    box_el = box_el.child(
      div()
        .absolute()
        .inset_0()
        .child(layer_svg(icons::touch_sign(m.to_draws), color, tr)),
    );
  }

  box_el.into_any_element()
}

/// Polylines in 24-unit icon space for exact partial pen-stroke draw-in of each sync sign.
fn sign_polylines(state: SyncState) -> Vec<Vec<[f32; 2]>> {
  match state {
    SyncState::InSync => vec![vec![[7.5, 12.5], [10.5, 15.5], [16.5, 9.0]]],
    SyncState::Waiting => vec![vec![[12.0, 7.0], [12.0, 12.0], [15.5, 14.5]]],
    SyncState::OnDevice => {
      // Arc M15 20.3a4 4 0 1 0-.7-3.8 (center ~17.4, 17.1, r=4) + arrowhead M14 13v3.5h3.5
      let mut arc = Vec::with_capacity(17);
      let (cx, cy, r) = (17.5f32, 17.15f32, 4.0f32);
      let a0 = (20.3 - cy).atan2(15.0 - cx);
      let a1 = a0 - 1.52 * PI;
      for i in 0..=16 {
        let a = a0 + (a1 - a0) * (i as f32 / 16.0);
        arc.push([cx + r * a.cos(), cy + r * a.sin()]);
      }
      vec![arc, vec![[14.0, 13.0], [14.0, 16.5], [17.5, 16.5]]]
    }
    SyncState::BrowserOnly => vec![vec![[3.0, 9.0], [21.0, 9.0]], vec![[9.0, 14.5], [15.0, 14.5]]],
    SyncState::LostEdits => vec![],
    SyncState::ReadError => vec![vec![[12.0, 10.0], [12.0, 15.0]], vec![[12.0, 17.5], [12.0, 17.6]]],
    SyncState::Paused => vec![vec![[10.0, 9.0], [10.0, 15.0]], vec![[14.0, 9.0], [14.0, 15.0]]],
    SyncState::ReadOnly => {
      // Shackle M7.5 10.5V7.5a4.5 4.5 0 0 1 9 0v3 + keyhole M12 14.5v2.5
      let mut shackle = vec![[7.5, 10.5], [7.5, 7.5]];
      for i in 1..=12 {
        let a = PI + PI * (i as f32 / 12.0);
        shackle.push([12.0 + 4.5 * a.cos(), 7.5 + 4.5 * a.sin()]);
      }
      shackle.push([16.5, 10.5]);
      vec![shackle, vec![[12.0, 14.5], [12.0, 17.0]]]
    }
  }
}

fn paint_partial_polylines(
  bounds: Bounds<Pixels>,
  polylines: &[Vec<[f32; 2]>],
  frac: f32,
  alpha: f32,
  color: u32,
  scale_around_center: f32,
  window: &mut gpui::Window,
) {
  if frac <= 0.0 || alpha <= 0.01 {
    return;
  }
  let lengths: Vec<f32> = polylines
    .iter()
    .map(|pl| {
      pl.windows(2)
        .map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]))
        .sum()
    })
    .collect();
  let total: f32 = lengths.iter().sum();
  if total <= 1e-4 {
    return;
  }
  let mut remaining = total * frac.clamp(0.0, 1.0);
  let ox = f32::from(bounds.origin.x);
  let oy = f32::from(bounds.origin.y);
  let map = |pt: [f32; 2]| {
    let x = (pt[0] - 12.0) * scale_around_center + 12.0;
    let y = (pt[1] - 12.0) * scale_around_center + 12.0;
    point(px(ox + x * SCALE), px(oy + y * SCALE))
  };
  let mut builder = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
    line_width: STROKE_PX * scale_around_center,
    line_cap: LineCap::Round,
    line_join: LineJoin::Round,
    ..Default::default()
  }));
  let mut any = false;
  for pl in polylines {
    if remaining <= 0.0 || pl.len() < 2 {
      break;
    }
    builder.move_to(map(pl[0]));
    for seg in pl.windows(2) {
      let d = (seg[1][0] - seg[0][0]).hypot(seg[1][1] - seg[0][1]);
      if d <= 1e-5 {
        builder.line_to(map(seg[1]));
        any = true;
        continue;
      }
      if remaining >= d {
        builder.line_to(map(seg[1]));
        remaining -= d;
        any = true;
      } else {
        let u = remaining / d;
        builder.line_to(map([
          seg[0][0] + (seg[1][0] - seg[0][0]) * u,
          seg[0][1] + (seg[1][1] - seg[0][1]) * u,
        ]));
        remaining = 0.0;
        any = true;
        break;
      }
    }
  }
  if any && let Ok(path) = builder.build() {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    window.paint_path(path, rgba((color << 8) | a));
  }
}

fn draw_sign_stroke(state: SyncState, frac: f32, alpha: f32, color: u32, press_s: f32) -> AnyElement {
  let polylines = sign_polylines(state);
  canvas(
    |_, _, _| {},
    move |bounds, (), window, _| {
      paint_partial_polylines(bounds, &polylines, frac, alpha, color, press_s, window);
    },
  )
  .absolute()
  .inset_0()
  .into_any_element()
}

/// Ordered 3-step pen-stroke draw for `LostEdits`: stem 180..350 ms, arms 290..480 ms, arrowheads 420..600 ms.
fn draw_lost_strokes(elapsed_ms: f32, color: u32, press_s: f32) -> AnyElement {
  canvas(
    |_, _, _| {},
    move |bounds, (), window, _| {
      let steps: &[(u32, u32, &[[f32; 2]])] = &[
        (morph::LOST_STEM.0, morph::LOST_STEM.1, &[[12.0, 21.0], [12.0, 14.0]]),
        (morph::LOST_ARMS.0, morph::LOST_ARMS.1, &[[12.0, 14.0], [4.0, 4.5]]),
        (morph::LOST_ARMS.0, morph::LOST_ARMS.1, &[[12.0, 14.0], [20.0, 4.5]]),
        (morph::LOST_HEADS.0, morph::LOST_HEADS.1, &[[4.0, 4.5], [4.0, 10.0]]),
        (morph::LOST_HEADS.0, morph::LOST_HEADS.1, &[[4.0, 4.5], [9.5, 4.5]]),
        (morph::LOST_HEADS.0, morph::LOST_HEADS.1, &[[20.0, 4.5], [20.0, 10.0]]),
        (morph::LOST_HEADS.0, morph::LOST_HEADS.1, &[[20.0, 4.5], [14.5, 4.5]]),
      ];
      for &(start, dur, pts) in steps {
        let u = ((elapsed_ms - start as f32) / dur as f32).clamp(0.0, 1.0);
        if u <= 0.0 {
          continue;
        }
        let frac = motion::step_curve(u);
        let alpha = (u / 0.1).min(1.0);
        paint_partial_polylines(bounds, &[pts.to_vec()], frac, alpha, color, press_s, window);
      }
    },
  )
  .absolute()
  .inset_0()
  .into_any_element()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn glyphs_skip_when_reduced_motion_or_inking_and_settle_at_deadline() {
    let p = Palette::new(true);
    let t0 = Instant::now();
    let mut g = Glyphs::default();
    // No animation during a stroke
    g.start_sync(SyncState::InSync, SyncState::LostEdits, p, true, t0);
    assert!(!g.is_animating());

    // Normal state change animates for 600 ms and stops cleanly afterwards
    g.start_sync(SyncState::InSync, SyncState::LostEdits, p, false, t0);
    assert!(g.is_animating());
    assert!(g.tick(t0 + Duration::from_millis(300)));
    assert!(!g.tick(t0 + Duration::from_millis(motion::STATE_CHANGE_MS.into())));
    assert!(!g.is_animating());

    // Interruption starts a fresh morph without queueing
    g.start_sync(SyncState::InSync, SyncState::LostEdits, p, false, t0);
    g.start_sync(
      SyncState::LostEdits,
      SyncState::Waiting,
      p,
      false,
      t0 + Duration::from_millis(120),
    );
    assert_eq!(g.sync_morph.as_ref().unwrap().to, SyncState::Waiting);
    assert!(g.cancel_for_stroke());
    assert!(!g.is_animating());

    // Touch switch morph runs for 180 ms
    g.start_touch(true, false, false, t0);
    assert!(g.tick(t0 + Duration::from_millis(90)));
    assert!(!g.tick(t0 + Duration::from_millis(motion::CLICK_MS.into())));

    // Confirm press respects allows_save_confirm
    g.start_confirm(SyncState::Paused, false, t0);
    assert!(!g.is_animating());
    g.start_confirm(SyncState::ReadOnly, false, t0);
    assert!(!g.is_animating());
    g.start_confirm(SyncState::InSync, false, t0);
    assert!(g.is_animating());
    assert!(!g.tick(t0 + Duration::from_millis(motion::CONFIRM_MS.into())));
  }
}
