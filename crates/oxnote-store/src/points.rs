//! Compact encoding of a stroke's points: one base64url string per stroke instead of a JSON object per point.
//! Layout in `docs/superpowers/specs/2026-12-04-m2-store-design.md` ("Compact strokes").
//!
//! Values are steps on the grid of [`oxnote_core::ink::quant`]; [`encode`] snaps points onto it, so
//! `decode(encode(p)) == p.canonical()`. [`decode`] accepts only what [`encode`] produces (no overlong varints, no
//! off-grid steps, no trailing bytes), so a decoded string encodes back to the same string.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use oxnote_core::ink::packed::{self, PackedError};
use oxnote_core::{InkPoint, StrokePoints};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PointsError {
  #[error("not base64url")]
  Base64,
  #[error("truncated")]
  Truncated,
  #[error("bad varint")]
  Varint,
  #[error("bad channel flags {0:#04x}")]
  Flags(u8),
  #[error("value off the grid or out of range")]
  Value,
  #[error("{0} bytes left over")]
  Trailing(usize),
}

impl From<PackedError> for PointsError {
  fn from(e: PackedError) -> Self {
    match e {
      PackedError::Truncated => Self::Truncated,
      PackedError::Varint => Self::Varint,
      PackedError::Flags(f) => Self::Flags(f),
      PackedError::Value => Self::Value,
      PackedError::Trailing(n) => Self::Trailing(n),
    }
  }
}

pub fn encode_points(points: &StrokePoints) -> String {
  base64_encode(&packed::encode_raw(points))
}

pub fn decode_points(s: &str) -> Result<StrokePoints, PointsError> {
  let bytes = base64_decode(s)?;
  Ok(packed::decode_raw(&bytes)?)
}

pub fn encode(points: &[InkPoint]) -> String {
  base64_encode(&packed::encode_slice(points))
}

pub fn decode(s: &str) -> Result<Vec<InkPoint>, PointsError> {
  decode_points(s).map(|pts| pts.to_vec())
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// RFC 4648 base64url without padding: nothing in it needs escaping in JSON, file names or URLs.
#[expect(
  clippy::indexing_slicing,
  reason = "as_chunks::<3> yields 3-byte arrays, rem is 1 or 2 bytes, and `& 63` stays inside the 64-byte alphabet"
)]
fn base64_encode(data: &[u8]) -> String {
  let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
  let (chunks, rem) = data.as_chunks::<3>();
  out.resize(chunks.len() * 4, 0);
  for (c, o) in chunks.iter().zip(out.as_chunks_mut::<4>().0) {
    let n = (u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2]);
    *o = [
      ALPHABET[(n >> 18) as usize & 63],
      ALPHABET[(n >> 12) as usize & 63],
      ALPHABET[(n >> 6) as usize & 63],
      ALPHABET[n as usize & 63],
    ];
  }
  if !rem.is_empty() {
    let n = (u32::from(rem[0]) << 16) | (u32::from(*rem.get(1).unwrap_or(&0)) << 8);
    out.push(ALPHABET[(n >> 18) as usize & 63]);
    out.push(ALPHABET[(n >> 12) as usize & 63]);
    if rem.len() == 2 {
      out.push(ALPHABET[(n >> 6) as usize & 63]);
    }
  }
  // ALPHABET is pure ASCII, so UTF-8 conversion is infallible.
  String::from_utf8(out).unwrap_or_default()
}

/// What a character stands for; [`NO_SEXTET`] for one that is not in the alphabet.
#[expect(clippy::indexing_slicing, reason = "worked out when it is compiled")]
const SEXTETS: [u8; 256] = {
  let mut out = [NO_SEXTET; 256];
  let mut i = 0;
  while i < 64 {
    out[ALPHABET[i] as usize] = i as u8;
    i += 1;
  }
  out
};
const NO_SEXTET: u8 = 0x80;

/// Strict: no padding, no other characters, unused low bits of the last character must be zero.
fn base64_decode(s: &str) -> Result<Vec<u8>, PointsError> {
  let s = s.as_bytes();
  if s.len() % 4 == 1 {
    return Err(PointsError::Base64);
  }
  let mut out = Vec::with_capacity(s.len() / 4 * 3 + 2);
  #[expect(clippy::indexing_slicing, reason = "a byte is an index into 256 values")]
  let decode = |chunk: &[u8; 4]| {
    let [a, b, c, d] = chunk.map(|c| SEXTETS[c as usize]);
    let n = u32::from(a) << 18 | u32::from(b) << 12 | u32::from(c) << 6 | u32::from(d);
    ((a | b | c | d) < NO_SEXTET).then_some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
  };
  let (chunks, rest) = s.as_chunks::<4>();
  for chunk in chunks {
    out.extend_from_slice(&decode(chunk).ok_or(PointsError::Base64)?);
  }
  if !rest.is_empty() {
    let mut chunk = *b"AAAA";
    chunk.iter_mut().zip(rest).for_each(|(to, c)| *to = *c);
    let bytes = decode(&chunk).ok_or(PointsError::Base64)?;
    let (used, unused) = bytes.split_at_checked(rest.len() - 1).ok_or(PointsError::Base64)?;
    if unused.iter().any(|&b| b != 0) {
      return Err(PointsError::Base64);
    }
    out.extend_from_slice(used);
  }
  Ok(out)
}

#[cfg(test)]
mod tests {
  use oxnote_core::ink::quant;

  use super::*;

  const ALL: u8 = 1;
  const SOME: u8 = 2;

  fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
  }

  fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
      out.push(v as u8 | 0x80);
      v >>= 7;
    }
    out.push(v as u8);
  }

  /// SplitMix64: a small seeded generator, so failures reproduce.
  struct Rng(u64);

  impl Rng {
    fn next(&mut self) -> u64 {
      self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
      let mut z = self.0;
      z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
      z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
      z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
      self.next() % n
    }

    fn f32(&mut self) -> f32 {
      match self.below(10) {
        0 => f32::from_bits(self.next() as u32),
        1 => [
          0.0,
          -0.0,
          f32::NAN,
          f32::INFINITY,
          f32::NEG_INFINITY,
          f32::MAX,
          f32::MIN,
          1e-30,
        ][self.below(8) as usize],
        2 => quant::COORD_MAX * if self.below(2) == 0 { 1.0 } else { -1.0 },
        3 => (self.below(1 << 20) as f32 - 524_288.0) / 3.0,
        _ => (self.below(100_000) as f32) / 100.0,
      }
    }
  }

  fn random_points(rng: &mut Rng) -> Vec<InkPoint> {
    let n = match rng.below(6) {
      0 => 0,
      1 => 1,
      2 => rng.below(2000) as usize,
      _ => rng.below(40) as usize,
    };
    // per channel: never, always, sometimes
    let mode: [u64; 5] = std::array::from_fn(|_| rng.below(3));
    let opt = |rng: &mut Rng, m: u64| m == 1 || (m == 2 && rng.below(2) == 0);
    let mut x = rng.f32();
    (0..n)
      .map(|_| {
        // mostly smooth paths, sometimes jumps
        x = if rng.below(8) == 0 {
          rng.f32()
        } else {
          x + (rng.below(200) as f32 - 100.0) / 37.0
        };
        InkPoint {
          x,
          y: rng.f32(),
          width_factor: opt(rng, mode[4]).then(|| rng.f32()),
          pressure: opt(rng, mode[0]).then(|| rng.f32()),
          tilt: opt(rng, mode[1]).then(|| rng.f32()),
          azimuth: opt(rng, mode[2]).then(|| rng.f32()),
          t_ms: opt(rng, mode[3]).then(|| {
            if rng.below(4) == 0 {
              u32::MAX
            } else {
              rng.below(100_000) as u32
            }
          }),
        }
      })
      .collect()
  }

  #[test]
  fn mixed_width_factors() {
    for factors in [
      [None, None, None],
      [Some(1.), None, Some(1.)],
      [Some(0.), Some(1.23456), Some(4.)],
      [Some(3.21), None, Some(0.25)],
    ] {
      let points = factors.map(|width_factor| InkPoint {
        width_factor,
        ..InkPoint::default()
      });
      let back = decode(&encode(&points)).unwrap();
      assert_eq!(back, points.map(InkPoint::canonical));
      for (p, f) in back.iter().zip(factors) {
        assert_eq!(p.width_factor.is_some(), f.is_some());
        assert!((p.width_factor.unwrap_or_default() - f.unwrap_or_default()).abs() <= 1. / 1024.);
      }
    }
  }

  #[test]
  fn round_trip_is_the_canonical_form() {
    let mut rng = Rng(0x0c0ffee);
    for _ in 0..20_000 {
      let points = random_points(&mut rng);
      let s = encode(&points);
      let back = decode(&s).unwrap_or_else(|e| panic!("{e}: {points:?}"));
      let canonical: Vec<InkPoint> = points.iter().map(|p| p.canonical()).collect();
      assert_eq!(back, canonical);
      assert_eq!(encode(&back), s);
    }
  }

  #[test]
  fn every_channel_combination() {
    for mask in 0..243u32 {
      let modes: Vec<u32> = (0..5).map(|i| mask / 3u32.pow(i) % 3).collect();
      let points: Vec<InkPoint> = (0..9)
        .map(|i| {
          let on = |m: u32| m == 1 || (m == 2 && i % 2 == 0);
          InkPoint {
            x: i as f32,
            y: -(i as f32) / 2.0,
            width_factor: on(modes[4]).then_some(1.125),
            pressure: on(modes[0]).then_some(0.25),
            tilt: on(modes[1]).then_some(0.5),
            azimuth: on(modes[2]).then_some(-1.0),
            t_ms: on(modes[3]).then_some(i * 8),
          }
        })
        .collect();
      assert_eq!(decode(&encode(&points)).unwrap(), points, "modes {modes:?}");
    }
  }

  #[test]
  fn small_cases() {
    assert_eq!(encode(&[]), "AAA");
    assert_eq!(decode("AAA").unwrap(), vec![]);
    let one = [InkPoint::new(1.0, -1.0)];
    assert_eq!(decode(&encode(&one)).unwrap(), one);
    // a typical pen stroke: about 2 bytes per coordinate and point
    let pts: Vec<InkPoint> = (0..100)
      .map(|i| InkPoint::new(i as f32 * 0.7, (i as f32 * 0.1).sin() * 20.0))
      .collect();
    let pts: Vec<InkPoint> = pts.iter().map(|p| p.canonical()).collect();
    let s = encode(&pts);
    assert!(s.len() < 100 * 6, "{}", s.len());
    assert_eq!(decode(&s).unwrap(), pts);
  }

  #[test]
  fn mutated_strings_never_panic() {
    let mut rng = Rng(42);
    for _ in 0..20_000 {
      let mut raw = base64_decode(&encode(&random_points(&mut rng))).unwrap();
      for _ in 0..=rng.below(3) {
        match rng.below(3) {
          0 if !raw.is_empty() => {
            let i = rng.below(raw.len() as u64) as usize;
            raw[i] ^= 1 << rng.below(8);
          }
          1 => raw.truncate(rng.below(raw.len() as u64 + 1) as usize),
          _ => raw.push(rng.next() as u8),
        }
      }
      let s = base64_encode(&raw);
      if let Ok(points) = decode(&s) {
        assert!(points.iter().all(|p| p.canonical() == *p));
        assert_eq!(encode(&points), s);
      }
    }
  }

  #[test]
  fn base64_matches_rfc4648() {
    for (raw, enc) in [
      ("", ""),
      ("f", "Zg"),
      ("fo", "Zm8"),
      ("foo", "Zm9v"),
      ("foob", "Zm9vYg"),
      ("fooba", "Zm9vYmE"),
    ] {
      assert_eq!(base64_encode(raw.as_bytes()), enc);
      assert_eq!(base64_decode(enc).unwrap(), raw.as_bytes());
    }
    assert_eq!(base64_encode(&[0xfb, 0xff]), "-_8");
    for bad in ["Z", "Zh", "Zm9=", "Zm+v", "Zm/v", "Zm9v Yg", "ü"] {
      assert_eq!(base64_decode(bad), Err(PointsError::Base64), "{bad}");
    }
  }

  #[test]
  fn every_truncation_is_an_error() {
    let points: Vec<InkPoint> = (0..20)
      .map(|i| InkPoint {
        pressure: (i % 3 == 0).then_some(0.5),
        t_ms: Some(i * 7),
        ..InkPoint::new(i as f32, -(i as f32))
      })
      .collect();
    let good = encode(&points);
    let raw = base64_decode(&good).unwrap();
    for cut in 0..raw.len() {
      assert!(decode(&base64_encode(&raw[..cut])).is_err(), "cut {cut}");
    }
    for cut in 0..good.len() {
      assert!(decode(&good[..cut]).is_err(), "cut {cut}");
    }
  }

  #[test]
  fn corrupt_input_is_an_error() {
    let good = encode(&[
      InkPoint::with_pressure(1.0, 2.0, 0.5),
      InkPoint::with_pressure(3.0, 4.0, 1.0),
    ]);
    let raw = base64_decode(&good).unwrap();
    let cases: Vec<Vec<u8>> = vec![
      vec![],
      raw[..raw.len() - 1].to_vec(),
      [raw.as_slice(), &[0]].concat(),
      vec![0xff, 0],
      vec![0, 0x80, 0x00],
      vec![0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f],
      vec![0, 200],
      // a coordinate beyond the clamp range
      [
        &[0u8, 1][..],
        &{
          let mut v = Vec::new();
          put_varint(&mut v, zigzag(1 << 40));
          v
        },
        &[0],
      ]
      .concat(),
      // pressure above 1.0
      vec![ALL, 1, 0, 0, 0x82, 0x80, 0x02],
      // SOME with every point present, bitmap with stray bits
      vec![SOME, 1, 0, 0, 1, 0],
      vec![SOME, 2, 0, 0, 0, 0, 0b101, 0],
    ];
    for bytes in cases {
      assert!(decode(&base64_encode(&bytes)).is_err(), "{bytes:?}");
    }
    assert!(decode("not base64!").is_err());
  }
}

/// Base64url without padding, for other binary values in log lines (text updates).
pub(crate) fn base64(data: &[u8]) -> String {
  base64_encode(data)
}

pub(crate) fn unbase64(s: &str) -> Option<Vec<u8>> {
  base64_decode(s).ok()
}

/// Serde for binary fields as [`base64`] strings.
pub(crate) mod bytes64 {
  pub fn serialize<S: serde::Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&super::base64(data))
  }

  pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    d.deserialize_str(Text)
  }

  /// Decodes the text where it is, without a copy.
  struct Text;

  impl serde::de::Visitor<'_> for Text {
    type Value = Vec<u8>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
      f.write_str("a string")
    }

    fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Vec<u8>, E> {
      super::unbase64(s).ok_or_else(|| E::custom("invalid base64"))
    }
  }
}
