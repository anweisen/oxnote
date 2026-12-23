//! Fingerprints of the geometry a page puts on the GPU. A page is prepared again for every edit of its text, and what
//! has the same fingerprint as before is not sent again.

use crate::detail::LEVELS;

/// Of one build of a page, made while it is prepared.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prints {
  /// `Scene::shapes`, every level, with where the placeholders of pictures are in them.
  pub shapes: [u64; LEVELS],
  pub placeholders: u64,
  pub highlighter: u64,
  /// Of the strokes of each ink tile.
  pub tiles: Vec<u64>,
}

const LANES: [u64; 4] = [
  0x9E37_79B9_7F4A_7C15,
  0xC2B2_AE3D_27D4_EB4F,
  0x1656_67B1_9E37_79F9,
  0xD6E8_FEB8_6659_FD93,
];

/// `state` continued with `bytes`: several GB/s, for data that nobody chose to collide.
pub fn print(state: u64, bytes: &[u8]) -> u64 {
  let mut lanes = LANES.map(|l| l ^ state);
  let step = |lane: &mut u64, w: u64, k: u64| *lane = (lane.rotate_left(29) ^ w).wrapping_mul(k);
  let (blocks, remainder) = bytes.as_chunks::<32>();
  for block in blocks {
    let (words, _) = block.as_chunks::<8>();
    for (lane, w) in lanes.iter_mut().zip(words) {
      step(lane, u64::from_le_bytes(*w), LANES[0]);
    }
  }
  let mut out = bytes.len() as u64;
  let mut rest = [0; 32];
  rest[..remainder.len()].copy_from_slice(remainder);
  let (words, _) = rest.as_chunks::<8>();
  for (lane, w) in lanes.iter().zip(words) {
    for v in [*lane, u64::from_le_bytes(*w)] {
      step(&mut out, v, LANES[1]);
      out ^= out >> 32;
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn every_bit_and_the_length_count() {
    let bytes: Vec<u8> = (0..100).collect();
    let of = print(0, &bytes);
    for bit in 0..800 {
      let mut other = bytes.clone();
      other[bit / 8] ^= 1 << (bit % 8);
      assert_ne!(print(0, &other), of, "bit {bit}");
    }
    assert_ne!(print(1, &bytes), of);
    assert_ne!(print(0, &[0; 3]), print(0, &[0; 4]));
    let mut swapped = bytes.clone();
    swapped.swap(0, 32);
    assert_ne!(print(0, &swapped), of);
  }
}
