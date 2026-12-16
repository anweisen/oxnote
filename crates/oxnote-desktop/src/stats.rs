//! Percentiles for the `--bench` measurements and the automation `stats` command.

#[derive(Default)]
pub struct Samples(Vec<f64>);

impl Samples {
  pub fn push(&mut self, v: f64) {
    self.0.push(v);
  }

  pub fn clear(&mut self) {
    self.0.clear();
  }

  pub fn len(&self) -> usize {
    self.0.len()
  }

  /// Nearest-rank percentile.
  pub fn percentile(&self, p: f64) -> Option<f64> {
    let mut v = self.0.clone();
    v.sort_by(f64::total_cmp);
    let i = ((p / 100.0) * v.len() as f64).ceil() as usize;
    v.get(i.saturating_sub(1)).copied()
  }

  pub fn print(&self, what: &str) {
    let p = |q| self.percentile(q).unwrap_or(f64::NAN);
    println!(
      "{what}: n={} p50={:.2} ms p95={:.2} ms max={:.2} ms",
      self.0.len(),
      p(50.0),
      p(95.0),
      p(100.0)
    );
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn nearest_rank() {
    let mut s = Samples::default();
    (1..=20).for_each(|v| s.push(v as f64));
    assert_eq!(s.percentile(50.0), Some(10.0));
    assert_eq!(s.percentile(95.0), Some(19.0));
    assert_eq!(s.percentile(100.0), Some(20.0));
    assert_eq!(Samples::default().percentile(50.0), None);
  }
}
