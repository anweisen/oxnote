//! Made-up handwriting as a pen reports it, for tests and measurements: loops, zigzags and lines with uneven speed,
//! pressure that rises and falls, and positions on the digitizer's grid of 0.01 mm. The same on every run.

use oxnote_core::synthetic::Rng;

use crate::sample::Sample;
use crate::style::mm_to_pt;

/// The grid pens report positions on.
const GRID_PT: f32 = mm_to_pt(0.01);
/// Time between two samples: 200 a second.
const STEP_MS: u32 = 5;

/// Stroke `n` of a hand that writes letters `height` points high, starting near `at`: about 15 pt long and 65 samples at
/// a height of 8 pt and a `speed` of 1.
pub fn handwriting(n: u64, at: (f32, f32), height: f32, speed: f32) -> Vec<Sample> {
  let mut rng = Rng::new(n.wrapping_mul(0x5851_F42D));
  let turns = rng.range(0.5, 1.4) * std::f32::consts::TAU;
  let (lean, wobble) = (rng.range(0.0, std::f32::consts::TAU), rng.range(0.0, 0.35));
  let (wide, advance) = (height * rng.range(0.1, 0.4), height * rng.range(0.02, 0.12));
  let pressed = rng.range(0.35, 0.6);
  let zigzag = n % 4 == 3;
  let samples = ((turns * 9.0 / speed) as usize).max(4);
  let grid = |v: f32| (v / GRID_PT).round() * GRID_PT;
  (0..=samples)
    .map(|i| {
      let t = i as f32 / samples as f32 * turns;
      let (x, y) = match zigzag {
        // down and up in straight lines, with a corner at each end
        true => {
          let leg = t / std::f32::consts::PI;
          let down = if (leg as u32).is_multiple_of(2) {
            leg.fract()
          } else {
            1.0 - leg.fract()
          };
          (advance * 2.0 * t, height * (down - 0.5))
        }
        false => (
          advance * t + wide * (t + lean).sin(),
          height * 0.5 * (t.sin() + wobble * (2.3 * t + lean).sin()),
        ),
      };
      let ends = (i.min(samples - i) as f32 / 6.0).min(1.0);
      let pressure = (0.15 + ends * (pressed - 0.15) + 0.06 * (t * 1.7 + lean).sin() * ends).clamp(0.0, 1.0);
      let mut noise = || rng.range(-0.012, 0.012);
      let (x, y) = (grid(at.0 + x + noise()), grid(at.1 + y + noise()));
      Sample::with_pressure(x, y, (pressure * 1024.0).round() / 1024.0, i as u32 * STEP_MS)
    })
    .collect()
}
