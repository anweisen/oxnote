//! Animated and static 18 px sync-state and touch-switch icons for GPUI. All paths, timings and curves come from
//! `oxnote_ui::{icons, motion}`. Static layers use cached SVG byte slices (never generated per frame); partial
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
use oxnote_editor::route::TouchMode;
use oxnote_store::SyncState;
use oxnote_ui::icons::{self, Icon, Tone};
use oxnote_ui::motion::{self, morph};
use oxnote_ui::values::size as values;

use super::chrome::Palette;

const SIZE: f32 = values::ICON;
const SCALE: f32 = SIZE / icons::VIEWBOX;

/// Static SVG byte cache keyed by raw path data: at most ~20 static layer SVGs for the whole app.
pub(super) fn static_svg_bytes(d: &'static str) -> &'static [u8] {
  static CACHE: OnceLock<Mutex<HashMap<&'static str, &'static [u8]>>> = OnceLock::new();
  let mut map = CACHE.get_or_init(Default::default).lock().unwrap();
  map
    .entry(d)
    .or_insert_with(|| Box::leak(icons::svg_doc(&[d]).into_boxed_str()).as_bytes())
}

pub(super) fn static_icon_svg_bytes(icon: Icon) -> &'static [u8] {
  static CACHE: [OnceLock<&'static [u8]>; Icon::ALL.len()] = [const { OnceLock::new() }; Icon::ALL.len()];
  CACHE[icon as usize].get_or_init(|| Box::leak(icons::svg_doc(&[icon.path()]).into_boxed_str()).as_bytes())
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
  started: Instant,
  partial: Option<(SyncState, f32)>,
}

#[derive(Clone, Debug)]
pub(super) struct SyncMorph {
  frame_started: Option<Instant>,
  pub to: SyncState,
  pub started: Instant,
  pub duration: Duration,
  from_color: u32,
  to_tone: Tone,
  leaving: Vec<LeavingLayer>,
}

impl SyncMorph {
  fn frame_alpha(&self, now: Instant) -> f32 {
    let Some(started) = self.frame_started else {
      return 1.;
    };
    let t = (now.saturating_duration_since(started).as_secs_f32() / self.duration.as_secs_f32()).min(1.);
    let delay = morph::FRAME_IN_DELAY_FRAC;
    motion::ease_out(((t - delay) / (1. - delay)).max(0.))
  }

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
  start_out: f32,
  start_in: f32,
}

impl TouchMorph {
  fn visible(&self, now: Instant) -> (f32, f32) {
    let t = self.progress(now);
    let out = motion::ease_in_out((t / morph::FRAME_OUT_FRAC).min(1.));
    let delay = morph::MARK_BLEND_DELAY_FRAC;
    let incoming = motion::ease_out(((t - delay) / (1. - delay)).max(0.));
    (
      self.start_out * (1. - out),
      self.start_in + (1. - self.start_in) * incoming,
    )
  }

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

#[derive(Clone, Copy)]
struct Press {
  kind: super::card::CardKind,
  start: Instant,
  from: f32,
  down: bool,
}

impl Press {
  fn progress(self, now: Instant) -> f32 {
    (now.saturating_duration_since(self.start).as_secs_f32() * 1000. / motion::PRESS_MS as f32).min(1.)
  }
  fn scale(self, now: Instant) -> f32 {
    let to = if self.down { motion::PRESS_SCALE } else { 1. };
    self.from + (to - self.from) * motion::ease_out(self.progress(now))
  }
}

/// Active icon animations on the desktop window. Idle = all `None` -> zero repaints and zero frame requests.
#[derive(Default)]
pub(super) struct Glyphs {
  press: Option<Press>,
  pub sync_morph: Option<SyncMorph>,
  pub sync_confirm: Option<Instant>,
  pub touch_morph: Option<TouchMorph>,
  /// Monotonic frame counter while an animation is active so cached chrome parts rebuild per animation frame.
  pub frame: u64,
  /// Reduced-motion flag reported by GPUI (`App::reduce_motion`).
  gpui_reduce_motion: bool,
  /// Optional override for automation tests and screenshots.
  #[cfg(gui_test)]
  pub reduced_motion_override: Option<bool>,
  #[cfg(gui_test)]
  pub sync_preview: Option<SyncState>,
}

impl Glyphs {
  pub fn press(&mut self, kind: super::card::CardKind, now: Instant) {
    self.press = Some(Press {
      kind,
      start: now,
      from: self.press_scale(kind, now),
      down: true,
    });
  }
  pub fn release(&mut self, now: Instant) -> bool {
    if let Some(p) = self.press
      && p.down
    {
      self.press = Some(Press {
        from: p.scale(now),
        start: now,
        down: false,
        ..p
      });
      return true;
    }
    false
  }
  pub fn pressing(&self, kind: super::card::CardKind) -> bool {
    self.press.is_some_and(|p| p.kind == kind)
  }
  pub fn press_scale(&self, kind: super::card::CardKind, now: Instant) -> f32 {
    self.press.filter(|p| p.kind == kind).map_or(1., |p| p.scale(now))
  }

  pub fn set_gpui_reduce_motion(&mut self, value: bool) {
    self.gpui_reduce_motion = value;
  }

  pub fn reduced_motion(&self) -> bool {
    #[cfg(gui_test)]
    if let Some(v) = self.reduced_motion_override {
      return v;
    }
    // not in unit tests: a Windows server has its animations off
    !cfg!(test) && crate::pen::reduced_motion() || self.gpui_reduce_motion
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
    let old = self.sync_morph.take();
    let frame_started = if prev.frame == next.frame {
      old.as_ref().and_then(|m| m.frame_started)
    } else {
      Some(now)
    };
    let color = old.as_ref().map_or_else(
      || tone_rgb(palette, prev.tone),
      |m| {
        lerp_rgb(
          m.from_color,
          tone_rgb(palette, m.to_tone),
          motion::ease(m.progress(now)),
        )
      },
    );
    let frame = old.as_ref().map_or(1., |m| m.frame_alpha(now));
    let elapsed = old.as_ref().map(|m| m.progress(now) * motion::STATE_CHANGE_MS as f32);
    let mut leaving = old.map(|m| m.leaving).unwrap_or_default();
    let frame_out_ms = (motion::STATE_CHANGE_MS as f32 * morph::FRAME_OUT_FRAC).round() as u128;
    leaving.retain(|l| {
      let dur = if l.turns {
        u128::from(morph::TURN_END_MS)
      } else {
        frame_out_ms
      };
      now.saturating_duration_since(l.started).as_millis() < dur
    });
    let layer = LeavingLayer {
      started: now,
      path: prev.frame,
      color,
      turns: prev.frameless,
      round: false,
      open: prev.frameless,
      start_opacity: 1.,
      start_scale: 1.,
      partial: None,
    };
    if prev.frameless
      && let Some(ms) = elapsed
    {
      if ms > morph::LOST_STEM.0 as f32 {
        leaving.push(LeavingLayer {
          partial: Some((from, ms)),
          ..layer
        });
      }
    } else {
      if prev.frame != next.frame && frame > 0. {
        leaving.push(LeavingLayer {
          start_opacity: frame,
          start_scale: morph::GONE_SCALE + (1. - morph::GONE_SCALE) * frame,
          ..layer
        });
      }
      if prev.sign != next.sign && elapsed.is_none_or(|ms| ms > morph::SIGN_DRAW_START_MS as f32) {
        leaving.push(LeavingLayer {
          path: prev.sign,
          turns: true,
          round: prev.round_sign,
          partial: elapsed.map(|ms| (from, ms)),
          ..layer
        });
      }
    }
    self.sync_morph = Some(SyncMorph {
      frame_started,
      to,
      started: now,
      duration: Duration::from_millis(u64::from(motion::STATE_CHANGE_MS)),
      from_color: color,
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
    let (start_in, start_out) = self.touch_morph.as_ref().map_or((0., 1.), |m| m.visible(now));
    self.touch_morph = Some(TouchMorph {
      from_draws,
      to_draws,
      started: now,
      duration: Duration::from_millis(u64::from(motion::CLICK_MS)),
      start_out,
      start_in,
    });
    self.frame = self.frame.wrapping_add(1).max(1);
  }

  /// Cancels any active icon animation when a stroke begins so nothing animates during inking.
  pub fn cancel_for_stroke(&mut self) -> bool {
    let had = self.is_animating() || self.press.is_some();
    self.press = None;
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
    if let Some(p) = self.press {
      if p.progress(now) < 1. {
        self.frame = self.frame.wrapping_add(1).max(1);
        return true;
      }
      if !p.down {
        self.press = None;
      }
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

fn layer_svg(path: &'static str, color: u32, px_size: f32, transform: Transformation) -> gpui::Svg {
  svg()
    .data(static_svg_bytes(path))
    .size(px(px_size))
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

/// Static sync glyph for cards and menus (zero animation).
pub(super) fn static_sync_glyph(state: SyncState, p: Palette) -> AnyElement {
  let icon = icons::sync_icon(state);
  let color = tone_rgb(p, icon.tone);
  div()
    .relative()
    .size(px(p.icon))
    .flex_none()
    .child(
      div()
        .absolute()
        .inset_0()
        .child(layer_svg(icon.frame, color, p.icon, Transformation::default())),
    )
    .child(
      div()
        .absolute()
        .inset_0()
        .child(layer_svg(icon.sign, color, p.icon, Transformation::default())),
    )
    .into_any_element()
}

/// Static touch glyph for menus (finger + mode sign).
pub(super) fn static_touch_glyph(mode: TouchMode, color: u32, px_size: f32) -> AnyElement {
  div()
    .relative()
    .size(px(px_size))
    .flex_none()
    .child(
      div()
        .absolute()
        .inset_0()
        .child(layer_svg(icons::FINGER, color, px_size, Transformation::default())),
    )
    .child(div().absolute().inset_0().child(layer_svg(
      icons::touch_mode_sign(mode),
      color,
      px_size,
      Transformation::default(),
    )))
    .into_any_element()
}

/// Live sync glyph for the title bar button (static cached layers when idle, 3-step morph when transitioning).
pub(super) fn sync_glyph(
  state: SyncState,
  morph_state: Option<&SyncMorph>,
  confirm: Option<Instant>,
  press: f32,
  p: Palette,
  now: Instant,
) -> AnyElement {
  let press_s = press * confirm_scale(confirm, now);
  let Some(m) = morph_state.filter(|m| !m.done(now)) else {
    let icon = icons::sync_icon(state);
    let color = tone_rgb(p, icon.tone);
    let tr = Transformation::scale(size(press_s, press_s));
    return div()
      .relative()
      .size(px(p.icon))
      .flex_none()
      .child(
        div()
          .absolute()
          .inset_0()
          .child(layer_svg(icon.frame, color, p.icon, tr)),
      )
      .child(
        div()
          .absolute()
          .inset_0()
          .child(layer_svg(icon.sign, color, p.icon, tr)),
      )
      .into_any_element();
  };

  let t = m.progress(now);
  let elapsed_ms = t * motion::STATE_CHANGE_MS as f32;
  let to_icon = icons::sync_icon(m.to);
  let color = lerp_rgb(m.from_color, tone_rgb(p, m.to_tone), motion::ease(t));

  let mut box_el = div().relative().size(px(p.icon)).flex_none();

  // 1. Outgoing layers (frame blends out; sign turns away in first 300 ms).
  for layer in &m.leaving {
    let dur = if layer.turns {
      morph::TURN_END_MS as f32
    } else {
      motion::STATE_CHANGE_MS as f32 * morph::FRAME_OUT_FRAC
    };
    let u = (now.saturating_duration_since(layer.started).as_secs_f32() * 1000. / dur).clamp(0.0, 1.0);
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
      let deg = far * e;
      (op, sc, deg)
    } else {
      let op = layer.start_opacity * (1.0 - e);
      let sc = layer.start_scale + (morph::GONE_SCALE - layer.start_scale) * e;
      (op, sc, 0.0)
    };
    if opacity > 0.01 {
      if let Some((state, ms)) = layer.partial {
        box_el = box_el.child(draw_ink(state, ms, layer.color, sc * press_s, opacity, deg));
        continue;
      }
      let tr = Transformation::rotate(radians(deg * PI / 180.0))
        .with_scaling(size(sc * press_s, sc * press_s))
        .with_alpha(opacity);
      box_el = box_el.child(
        div()
          .absolute()
          .inset_0()
          .child(layer_svg(layer.path, layer.color, p.icon, tr)),
      );
    }
  }

  // 2. Incoming frame: stays if shared, blends in if framed, or drawn in order if frameless (LostEdits).
  if !to_icon.frameless {
    let e = m.frame_alpha(now);
    let sc = (morph::GONE_SCALE + (1.0 - morph::GONE_SCALE) * e) * press_s;
    let tr = Transformation::scale(size(sc, sc)).with_alpha(e);
    box_el = box_el.child(
      div()
        .absolute()
        .inset_0()
        .child(layer_svg(to_icon.frame, color, p.icon, tr)),
    );
  }
  box_el = box_el.child(draw_ink(m.to, elapsed_ms, color, press_s, 1., 0.));
  box_el.into_any_element()
}

/// Live touch switch glyph: finger stays completely still, sign blends in 180 ms.
pub(super) fn touch_glyph(
  draws: bool,
  morph_state: Option<&TouchMorph>,
  color: u32,
  px_size: f32,
  press: f32,
  now: Instant,
) -> AnyElement {
  let Some(m) = morph_state.filter(|m| !m.done(now)) else {
    return div()
      .relative()
      .size(px(px_size))
      .flex_none()
      .child(div().absolute().inset_0().child(layer_svg(
        icons::FINGER,
        color,
        px_size,
        Transformation::scale(size(press, press)),
      )))
      .child(div().absolute().inset_0().child(layer_svg(
        icons::touch_sign(draws),
        color,
        px_size,
        Transformation::scale(size(press, press)),
      )))
      .into_any_element();
  };

  let (outgoing, incoming) = m.visible(now);
  let mut box_el = div()
    .relative()
    .size(px(px_size))
    .flex_none()
    .child(div().absolute().inset_0().child(layer_svg(
      icons::FINGER,
      color,
      px_size,
      Transformation::scale(size(press, press)),
    )));

  for (draws, alpha) in [(m.from_draws, outgoing), (m.to_draws, incoming)] {
    if alpha > 0. {
      let sc = press * (morph::GONE_SCALE + (1. - morph::GONE_SCALE) * alpha);
      let tr = Transformation::scale(size(sc, sc)).with_alpha(alpha);
      box_el = box_el.child(
        div()
          .absolute()
          .inset_0()
          .child(layer_svg(icons::touch_sign(draws), color, px_size, tr)),
      );
    }
  }
  box_el.into_any_element()
}

type Strokes = Vec<Vec<[f32; 2]>>;

// Flatten only the line and circular arc commands used by the compiled-in signs, once per state.
fn sign_polylines(state: SyncState) -> &'static Strokes {
  static CACHE: [OnceLock<Strokes>; SyncState::ALL.len()] = [const { OnceLock::new() }; SyncState::ALL.len()];
  CACHE[state as usize].get_or_init(|| {
    let icon = icons::sync_icon(state);
    let mut paths = Vec::new();
    if icon.frameless {
      flatten(icon.frame, &mut paths);
    }
    flatten(icon.sign, &mut paths);
    paths
  })
}

fn flatten(mut data: &str, paths: &mut Strokes) {
  fn number(s: &mut &str) -> f32 {
    *s = s.trim_start();
    let end = s
      .char_indices()
      .skip(1)
      .find(|(_, c)| !c.is_ascii_digit() && *c != '.')
      .map_or(s.len(), |(i, _)| i);
    let (n, rest) = s.split_at(end);
    *s = rest;
    n.parse().expect("number in icon")
  }
  let (mut x, mut y) = (0., 0.);
  let mut cmd = b'M';
  while !data.trim_start().is_empty() {
    data = data.trim_start();
    if data.as_bytes()[0].is_ascii_alphabetic() {
      cmd = data.as_bytes()[0];
      data = &data[1..];
    }
    let mut n = || number(&mut data);
    match cmd {
      b'M' => {
        paths.push(vec![]);
        x = n();
        y = n();
      }
      b'L' => {
        x = n();
        y = n();
      }
      b'l' => {
        x += n();
        y += n();
      }
      b'v' => y += n(),
      b'V' => y = n(),
      b'h' => x += n(),
      b'a' => {
        let r = n();
        assert_eq!((n(), n()), (r, 0.));
        let (large, sweep) = (n() != 0., n() != 0.);
        let (dx, dy) = (n(), n());
        let k = (r * r / (dx * dx + dy * dy) - 0.25).max(0.).sqrt() * if large == sweep { -1. } else { 1. };
        let (cx, cy) = (x + dx * 0.5 - dy * k, y + dy * 0.5 + dx * k);
        let start = (y - cy).atan2(x - cx);
        x += dx;
        y += dy;
        let mut delta = (y - cy).atan2(x - cx) - start;
        if sweep && delta < 0. {
          delta += 2. * PI;
        } else if !sweep && delta > 0. {
          delta -= 2. * PI;
        }
        for i in 1..16 {
          let angle = start + delta * i as f32 / 16.;
          paths
            .last_mut()
            .unwrap()
            .push([cx + r * angle.cos(), cy + r * angle.sin()]);
        }
      }
      _ => unreachable!("unsupported icon command"),
    }
    paths.last_mut().unwrap().push([x, y]);
  }
}

fn paint_partial_polylines(
  bounds: Bounds<Pixels>,
  polylines: &[Vec<[f32; 2]>],
  frac: f32,
  alpha: f32,
  color: u32,
  (scale_around_center, deg): (f32, f32),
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
  let unit = (f32::from(bounds.size.width) / 24.).max(SCALE);
  let (sin, cos) = deg.to_radians().sin_cos();
  let map = |pt: [f32; 2]| {
    let (dx, dy) = (pt[0] - 12., pt[1] - 12.);
    let x = (dx * cos - dy * sin) * scale_around_center + 12.;
    let y = (dx * sin + dy * cos) * scale_around_center + 12.;
    point(px(ox + x * unit), px(oy + y * unit))
  };
  let mut builder = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
    line_width: icons::STROKE_WIDTH * unit * scale_around_center,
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

fn draw_ink(state: SyncState, elapsed_ms: f32, color: u32, scale: f32, opacity: f32, deg: f32) -> AnyElement {
  canvas(
    |_, _, _| {},
    move |bounds, (), window, _| {
      if state != SyncState::LostEdits {
        let u = ((elapsed_ms - morph::SIGN_DRAW_START_MS as f32) / morph::SIGN_DRAW_DURATION_MS as f32).clamp(0., 1.);
        if u > 0. {
          paint_partial_polylines(
            bounds,
            sign_polylines(state),
            motion::ease_out(u),
            opacity * (u / 0.08).min(1.),
            color,
            (scale, deg),
            window,
          );
        }
        return;
      }
      for (i, pts) in sign_polylines(state).iter().enumerate() {
        let (start, dur) = match i {
          0 => morph::LOST_STEM,
          1 | 2 => morph::LOST_ARMS,
          _ => morph::LOST_HEADS,
        };
        let u = ((elapsed_ms - start as f32) / dur as f32).clamp(0.0, 1.0);
        if u <= 0.0 {
          continue;
        }
        let frac = motion::step_curve(u);
        let alpha = (u / 0.1).min(1.0);
        paint_partial_polylines(
          bounds,
          std::slice::from_ref(pts),
          frac,
          alpha * opacity,
          color,
          (scale, deg),
          window,
        );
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
  fn each_icon_svg_document_is_cached_by_variant() {
    for icon in Icon::ALL {
      let first = static_icon_svg_bytes(*icon);
      let second = static_icon_svg_bytes(*icon);
      assert!(std::str::from_utf8(first).unwrap().contains(icon.path()));
      assert_eq!(first, second);
      assert_eq!(first.as_ptr(), second.as_ptr());
    }
  }

  #[test]
  fn press_reverses_at_the_visible_scale_and_stops() {
    let kind = super::super::card::CardKind::Touch;
    let mut g = Glyphs::default();
    let now = Instant::now();
    g.press(kind, now);
    let at = now + Duration::from_millis(45);
    let mid = g.press_scale(kind, at);
    assert!(mid > motion::PRESS_SCALE && mid < 1.);
    assert!(g.release(at));
    assert_eq!(g.press_scale(kind, at), mid);
    let end = at + Duration::from_millis(motion::PRESS_MS.into());
    assert!(!g.tick(end));
    assert_eq!(g.press_scale(kind, end), 1.);
  }

  #[test]
  fn partial_strokes_use_the_static_icon_geometry() {
    for state in SyncState::ALL {
      let paths = sign_polylines(state);
      let icon = icons::sync_icon(state);
      assert_eq!(
        paths.len(),
        icons::split_subpaths(icon.sign).len() + usize::from(icon.frameless)
      );
      assert!(
        paths
          .iter()
          .all(|p| p.len() >= 2 && p.iter().flatten().all(|x| (0.0..=24.).contains(x)))
      );
    }
    assert_eq!(sign_polylines(SyncState::InSync)[0][2], [16.5, 9.]);
    assert_eq!(sign_polylines(SyncState::ReadOnly)[0].last(), Some(&[16.5, 10.5]));
  }

  #[test]
  fn glyphs_skip_when_reduced_motion_or_inking_and_settle_at_deadline() {
    let p = Palette::new(true, false, 1.);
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
    let layers = &g.sync_morph.as_ref().unwrap().leaving;
    assert!(
      layers
        .iter()
        .any(|l| l.path == icons::sync_icon(SyncState::InSync).sign)
    );
    assert!(
      !layers
        .iter()
        .any(|l| l.path == icons::sync_icon(SyncState::LostEdits).frame)
    );
    assert!(g.cancel_for_stroke());
    assert!(!g.is_animating());

    // A non-turning leaving frame runs for 330 ms (STATE_CHANGE_MS * 0.55) and survives an interrupt at 310 ms.
    g.start_sync(SyncState::Paused, SyncState::InSync, p, false, t0);
    g.start_sync(
      SyncState::InSync,
      SyncState::Waiting,
      p,
      false,
      t0 + Duration::from_millis(310),
    );
    assert!(
      g.sync_morph
        .as_ref()
        .unwrap()
        .leaving
        .iter()
        .any(|l| !l.turns && l.path == icons::sync_icon(SyncState::Paused).frame)
    );
    assert!(g.cancel_for_stroke());
    assert!(!g.is_animating());

    // Touch switch morph runs for 180 ms
    g.start_touch(true, false, false, t0);
    let at = t0 + Duration::from_millis(18);
    let (outgoing, incoming) = g.touch_morph.as_ref().unwrap().visible(at);
    g.start_touch(false, true, false, at);
    assert_eq!(g.touch_morph.as_ref().unwrap().visible(at), (incoming, outgoing));
    assert!(outgoing > 0. && incoming == 0.);
    assert!(g.tick(t0 + Duration::from_millis(90)));
    assert!(!g.tick(at + Duration::from_millis(motion::CLICK_MS.into())));

    // Confirm press respects allows_save_confirm
    g.start_confirm(SyncState::Paused, false, t0);
    assert!(!g.is_animating());
    g.start_confirm(SyncState::ReadOnly, false, t0);
    assert!(!g.is_animating());
    g.start_confirm(SyncState::InSync, false, t0);
    assert!(g.is_animating());
    assert!(!g.tick(t0 + Duration::from_millis(motion::CONFIRM_MS.into())));

    // GPUI reduced-motion preference suppresses all icon animations
    g.set_gpui_reduce_motion(true);
    assert!(g.reduced_motion());
    g.start_sync(SyncState::InSync, SyncState::LostEdits, p, false, t0);
    g.start_touch(true, false, false, t0);
    g.start_confirm(SyncState::InSync, false, t0);
    assert!(!g.is_animating());
  }
}
