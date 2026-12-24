//! What the tests of the text format share.

use std::time::{Duration, Instant};

use oxnote_core::{NodeId, Paragraph};
use uuid::Uuid;

use super::marked;

pub(in crate::text) struct Rng(pub(in crate::text) u64);

impl Rng {
  pub(in crate::text) fn below(&mut self, n: usize) -> usize {
    self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = self.0;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) % n as u64) as usize
  }

  pub(in crate::text) fn one_in(&mut self, n: usize) -> bool {
    self.below(n) == 0
  }
}

/// Runs `f` with that many seeds, or as many as `OXNOTE_TEXT_ROUNDS` says.
pub(in crate::text) fn on_threads(rounds: u64, f: impl Fn(u64) + Sync) {
  let given = std::env::var("OXNOTE_TEXT_ROUNDS").ok().and_then(|n| n.parse().ok());
  let rounds = given.unwrap_or(rounds);
  std::thread::scope(|s| {
    for t in 0..4 {
      let f = &f;
      s.spawn(move || (0..rounds / 4).for_each(|n| f(n * 4 + t)));
    }
  });
}

pub(in crate::text) fn id(n: u128) -> NodeId {
  NodeId(Uuid::from_u128(n))
}

/// `raw` with `[n]` for the start of paragraph `n`, `{..}` for a mark, `~..}` for an object, `^` for the body,
/// `|` for the fence and `<` for a start without its id.
pub(in crate::text) fn raw(s: &str) -> String {
  let mut out = String::new();
  let mut rest = s;
  while let Some(c) = rest.chars().next() {
    rest = &rest[c.len_utf8()..];
    match c {
      '[' => {
        let (n, after) = rest.split_once(']').unwrap();
        let p = Paragraph {
          id: id(n.parse().unwrap()),
          ..Default::default()
        };
        let mut start = String::new();
        marked::encode(&p, p.id, &mut start);
        out.push_str(&start[..23]);
        rest = after;
      }
      '{' => out.push('\u{1}'),
      '}' => out.push('\u{2}'),
      '<' => out.push('\u{3}'),
      '^' => out.push('\u{4}'),
      '|' => out.push('\u{5}'),
      '~' => out.push('\u{6}'),
      c => out.push(c),
    }
  }
  out
}

/// Whether `time` of eight times as much, in ms, is far from 64 times that of `small`. Measured until it is, for up to
/// 20 s: something else can run on the machine, or a container's CPU limit pause the test over and over.
pub(in crate::text) fn is_linear(small: usize, time: impl Fn(usize) -> f64) -> bool {
  is_linear_within(Duration::from_secs(20), small, time)
}

fn is_linear_within(limit: Duration, small: usize, time: impl Fn(usize) -> f64) -> bool {
  let mut a = (0..5).map(|_| time(small)).fold(f64::MAX, f64::min);
  let mut b = f64::MAX;
  let start = Instant::now();
  let linear = loop {
    (a, b) = (a.min(time(small)), b.min(time(8 * small)));
    if b < a * 28. + 2. {
      break true;
    }
    if start.elapsed() >= limit {
      break false;
    }
    std::thread::sleep(Duration::from_millis(20));
  };
  println!("{small}: {a:.2} -> {b:.2} ms");
  linear
}

#[test]
fn quadratic_time_is_not_linear() {
  assert!(is_linear(10, |n| n as f64));
  assert!(!is_linear_within(Duration::from_millis(50), 10, |n| (n * n) as f64));
}
