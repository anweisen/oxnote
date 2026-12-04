//! Millisecond samples per metric, printed as percentiles.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::time::{Duration, Instant};

pub struct Stats {
  label: String,
  series: BTreeMap<&'static str, Vec<f64>>,
  counters: BTreeMap<&'static str, u64>,
  start: Instant,
  warmup: Duration,
}

impl Stats {
  pub fn new(label: impl Into<String>) -> Self {
    Self {
      label: label.into(),
      series: BTreeMap::new(),
      counters: BTreeMap::new(),
      start: Instant::now(),
      warmup: Duration::from_millis(env_u64("SPIKE_WARMUP_MS", 1500)),
    }
  }

  pub fn warm(&self) -> bool {
    self.start.elapsed() >= self.warmup
  }

  pub fn ms(&mut self, key: &'static str, d: Duration) {
    self.val(key, d.as_secs_f64() * 1e3);
  }

  pub fn val(&mut self, key: &'static str, v: f64) {
    if self.warm() {
      self.series.entry(key).or_default().push(v);
    }
  }

  pub fn count(&mut self, key: &'static str, n: u64) {
    if self.warm() {
      *self.counters.entry(key).or_default() += n;
    }
  }

  /// True once `SPIKE_SECONDS` (if set) have passed, so automated runs end by themselves.
  pub fn done(&self) -> bool {
    std::env::var("SPIKE_SECONDS")
      .ok()
      .and_then(|v| v.parse::<f64>().ok())
      .is_some_and(|s| self.start.elapsed().as_secs_f64() >= s)
  }

  pub fn summary(&self) -> String {
    let mut out = format!("== {} ({:.1}s)\n", self.label, self.start.elapsed().as_secs_f64());
    for (k, v) in &self.series {
      let mut s = v.clone();
      s.sort_by(|a, b| a.partial_cmp(b).unwrap());
      let p = |q: f64| s[((s.len() - 1) as f64 * q).round() as usize];
      let mean = s.iter().sum::<f64>() / s.len() as f64;
      out += &format!(
        "{k:<28} n={:<6} mean={mean:>7.2} p50={:>7.2} p95={:>7.2} p99={:>7.2} max={:>7.2}\n",
        s.len(),
        p(0.5),
        p(0.95),
        p(0.99),
        p(1.0)
      );
    }
    for (k, v) in &self.counters {
      out += &format!("{k:<28} {v}\n");
    }
    out
  }

  pub fn finish(&self) {
    let s = self.summary();
    println!("{s}");
    if let Ok(path) = std::env::var("SPIKE_OUT") {
      if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{s}");
      }
    }
  }
}

pub fn env_u64(key: &str, default: u64) -> u64 {
  std::env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

pub fn env_str(key: &str, default: &str) -> String {
  std::env::var(key).unwrap_or_else(|_| default.to_string())
}

pub fn present_mode() -> wgpu::PresentMode {
  match env_str("SPIKE_PRESENT", "fifo").as_str() {
    "mailbox" => wgpu::PresentMode::Mailbox,
    "immediate" => wgpu::PresentMode::Immediate,
    "fifo" => wgpu::PresentMode::Fifo,
    other => panic!("SPIKE_PRESENT={other}: fifo|mailbox|immediate"),
  }
}

pub fn backends() -> wgpu::Backends {
  wgpu::Backends::from_env().unwrap_or(wgpu::Backends::DX12)
}
