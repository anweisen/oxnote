//! A running hash of the bytes a store has read of a segment.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use serde::{Deserialize, Serialize};

const STRIPE: usize = 32;

/// Equal for equal bytes however they were split into [`PrefixHash::update`] calls, so it can go on where a snapshot
/// stopped. Fast instead of cryptographic (SHA-256 would nearly double the time a large log takes to open): it tells
/// versions of a file apart, nobody gains from forging one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PrefixHash {
  lanes: [u64; 4],
  /// Bytes after the last whole stripe.
  rest: Vec<u8>,
}

impl Default for PrefixHash {
  fn default() -> Self {
    PrefixHash {
      lanes: [
        0x9e37_79b9_7f4a_7c15,
        0xc2b2_ae3d_27d4_eb4f,
        0x1656_67b1_9e37_79f9,
        0x27d4_eb2f_1656_67c5,
      ],
      rest: Vec::new(),
    }
  }
}

impl PrefixHash {
  pub(crate) fn of(data: &[u8]) -> Self {
    let mut hash = Self::default();
    hash.update(data);
    hash
  }

  /// Different for different hashes.
  pub(crate) fn to_bytes(&self) -> Vec<u8> {
    let lanes = self.lanes.iter().flat_map(|l| l.to_le_bytes());
    lanes.chain(self.rest.iter().copied()).collect()
  }

  pub(crate) fn update(&mut self, mut data: &[u8]) {
    if !self.rest.is_empty() {
      let (fill, after) = data.split_at(data.len().min(STRIPE - self.rest.len()));
      self.rest.extend_from_slice(fill);
      data = after;
      let Some(stripe) = self.rest.first_chunk().copied() else {
        return;
      };
      self.stripes(&[stripe]);
      self.rest.clear();
    }
    let (stripes, rest) = data.as_chunks();
    self.stripes(stripes);
    self.rest.extend_from_slice(rest);
  }

  fn stripes(&mut self, stripes: &[[u8; STRIPE]]) {
    let mut lanes = self.lanes;
    for stripe in stripes {
      for (lane, word) in lanes.iter_mut().zip(stripe.as_chunks().0) {
        *lane = (lane.rotate_left(29) ^ u64::from_le_bytes(*word)).wrapping_mul(0x9fb2_1c65_1e98_df25);
        // else a change in the top bits, which the product does not spread, can be undone one stripe later
        *lane ^= *lane >> 32;
      }
    }
    self.lanes = lanes;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn splitting_changes_nothing_and_every_byte_counts() {
    let data: Vec<u8> = (0..200u32).map(|i| (i * 37 % 251) as u8).collect();
    let whole = PrefixHash::of(&data);
    for a in 0..data.len() {
      for b in [a, (a + 5).min(data.len()), (a + 40).min(data.len())] {
        let mut hash = PrefixHash::of(&data[..a]);
        hash.update(&data[a..b]);
        hash.update(&data[b..]);
        assert_eq!(hash, whole, "{a} {b}");
      }
      let mut other = data.clone();
      other[a] ^= 1;
      assert_ne!(PrefixHash::of(&other), whole, "{a}");
      assert_ne!(PrefixHash::of(&data[..a]), whole, "{a}");
    }
    let json = serde_json::to_string(&whole).unwrap();
    assert_eq!(serde_json::from_str::<PrefixHash>(&json).unwrap(), whole);
  }

  #[test]
  fn two_changed_digits_do_not_cancel_out() {
    // the last byte of a word and the one its bits are rotated to in the next stripe
    for base in 0..200u32 {
      let mut data: Vec<u8> = (0..64).map(|i| b'0' + ((base * 7 + i * i) % 10) as u8).collect();
      let mut seen = std::collections::BTreeSet::new();
      for (a, b) in (b'0'..=b'9').flat_map(|a| (b'0'..=b'9').map(move |b| (a, b))) {
        (data[7], data[35]) = (a, b);
        assert!(seen.insert(PrefixHash::of(&data).lanes), "{base} {a} {b}");
      }
    }
  }
}
