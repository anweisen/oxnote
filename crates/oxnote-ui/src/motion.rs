//! Shared motion timings, curves and icon morph schedules, from
//! `docs/superpowers/specs/2026-12-30-m20-motion-and-hints-design.md`. Every platform takes its values from here; web
//! tests check `web/shell.css` and `web/` against these constants.

/// Strong ease-out curve for UI entrances and shapes: `cubic-bezier(.23, 1, .32, 1)`.
pub const EASE_OUT: [f32; 4] = [0.23, 1.0, 0.32, 1.0];
pub const EASE_OUT_CSS: &str = "cubic-bezier(.23, 1, .32, 1)";

/// Curve for ordered pen-stroke segments in the frameless lost-edits icon: `cubic-bezier(.3, 0, .3, 1)`.
pub const STEP_CURVE: [f32; 4] = [0.3, 0.0, 0.3, 1.0];
pub const STEP_CURVE_CSS: &str = "cubic-bezier(.3, 0, .3, 1)";

/// Standard CSS `ease-in-out`: `cubic-bezier(.42, 0, .58, 1)`.
pub const EASE_IN_OUT: [f32; 4] = [0.42, 0.0, 0.58, 1.0];

/// Standard CSS `ease`: `cubic-bezier(.25, .1, .25, 1)`.
pub const EASE: [f32; 4] = [0.25, 0.1, 0.25, 1.0];

/// Press of a button: its icon shrinks to [`PRESS_SCALE`].
pub const PRESS_MS: u32 = 120;
pub const PRESS_SCALE: f32 = 0.92;

/// Switching by a click: toggle (touch switch), selected tool, colours.
pub const CLICK_MS: u32 = 180;

/// Menu or small card opens from [`MENU_START_SCALE`], from the side of its button.
pub const MENU_OPEN_MS: u32 = 150;
pub const MENU_START_SCALE: f32 = 0.97;

/// First tooltip fade-in duration after [`crate::hint::SHOW_MS`] (400 ms).
pub const TOOLTIP_SHOW_MS: u32 = 125;

/// Ctrl+S confirms: one press of the sync icon to [`CONFIRM_SCALE`].
pub const CONFIRM_MS: u32 = 200;
pub const CONFIRM_SCALE: f32 = 0.86;

/// A state changes by itself (sync icon).
pub const STATE_CHANGE_MS: u32 = 600;

/// Long press duration on touch to open a control's menu.
pub const LONG_PRESS_MS: u32 = 500;

/// Parameters for morphing one icon into the next.
pub mod morph {
  /// Frame crossfade / blend endpoints.
  pub const GONE_SCALE: f32 = 0.72;
  pub const GONE_BLUR_PX: f32 = 1.5;

  /// Old sign turns away and fades in the second half; gone after 300 ms (half of 600 ms).
  pub const TURN_END_MS: u32 = 300;
  pub const TURN_SCALE: f32 = 0.8;
  pub const TURN_BLUR_PX: f32 = 0.5;
  pub const TURN_DEG: f32 = 90.0;
  pub const TURN_ROUND_DEG: f32 = 270.0;

  /// Old frame fade-out duration fraction of total time.
  pub const FRAME_OUT_FRAC: f32 = 0.55;
  /// Delay fraction before incoming frame / blended mark begins.
  pub const FRAME_IN_DELAY_FRAC: f32 = 0.1;
  pub const MARK_BLEND_DELAY_FRAC: f32 = 0.2;

  /// New sign draw-in starts at 240 ms and runs to the end (360 ms).
  pub const SIGN_DRAW_START_MS: u32 = 240;
  pub const SIGN_DRAW_DURATION_MS: u32 = 360;

  /// Frameless icon ("A change was replaced") drawn in order within 600 ms: (start_ms, duration_ms).
  pub const LOST_STEM: (u32, u32) = (180, 170);
  pub const LOST_ARMS: (u32, u32) = (290, 190);
  pub const LOST_HEADS: (u32, u32) = (420, 180);
}

/// Evaluates CSS `cubic-bezier(x1, y1, x2, y2)` at `t` in `[0, 1]`.
pub fn cubic_bezier([x1, y1, x2, y2]: [f32; 4], t: f32) -> f32 {
  let t = t.clamp(0.0, 1.0);
  if t <= 0.0 || t >= 1.0 {
    return t;
  }
  let sample = |a: f32, b: f32, u: f32| {
    let inv = 1.0 - u;
    3.0 * inv * inv * u * a + 3.0 * inv * u * u * b + u * u * u
  };
  let slope = |a: f32, b: f32, u: f32| {
    let inv = 1.0 - u;
    3.0 * inv * inv * a + 6.0 * inv * u * (b - a) + 3.0 * u * u * (1.0 - b)
  };
  // Newton-Raphson with bisection fallback
  let mut u = t;
  for _ in 0..6 {
    let err = sample(x1, x2, u) - t;
    if err.abs() < 1e-6 {
      return sample(y1, y2, u);
    }
    let du = slope(x1, x2, u);
    if du.abs() < 1e-6 {
      break;
    }
    u = (u - err / du).clamp(0.0, 1.0);
  }
  let (mut lo, mut hi) = (0.0f32, 1.0f32);
  u = t;
  for _ in 0..12 {
    let x = sample(x1, x2, u);
    if (x - t).abs() < 1e-6 {
      break;
    }
    if x < t {
      lo = u;
    } else {
      hi = u;
    }
    u = 0.5 * (lo + hi);
  }
  sample(y1, y2, u)
}

pub fn ease_out(t: f32) -> f32 {
  cubic_bezier(EASE_OUT, t)
}

pub fn ease_in_out(t: f32) -> f32 {
  cubic_bezier(EASE_IN_OUT, t)
}

pub fn ease(t: f32) -> f32 {
  cubic_bezier(EASE, t)
}

pub fn step_curve(t: f32) -> f32 {
  cubic_bezier(STEP_CURVE, t)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn curves_hit_endpoints_and_stay_monotonic() {
    for curve in [EASE_OUT, STEP_CURVE, EASE_IN_OUT, EASE] {
      assert_eq!(cubic_bezier(curve, 0.0), 0.0);
      assert_eq!(cubic_bezier(curve, 1.0), 1.0);
      let mut prev = 0.0;
      for i in 1..=20 {
        let v = cubic_bezier(curve, i as f32 / 20.0);
        assert!(v >= prev && v <= 1.0001, "{curve:?} at {i}: {v} < {prev}");
        prev = v;
      }
    }
    // ease-out starts fast: > 0.7 at t = 0.25
    assert!(ease_out(0.25) > 0.7);
    // ease-in-out is symmetric at 0.5
    assert!((ease_in_out(0.5) - 0.5).abs() < 0.01);
  }

  #[test]
  fn lost_steps_end_with_state_change() {
    assert_eq!(morph::LOST_HEADS.0 + morph::LOST_HEADS.1, STATE_CHANGE_MS);
    assert_eq!(
      morph::SIGN_DRAW_START_MS + morph::SIGN_DRAW_DURATION_MS,
      STATE_CHANGE_MS
    );
    assert_eq!(morph::TURN_END_MS * 2, STATE_CHANGE_MS);
  }
}
