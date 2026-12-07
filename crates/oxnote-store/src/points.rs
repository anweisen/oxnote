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

use oxnote_core::InkPoint;
use oxnote_core::ink::quant;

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

/// Channel present on no point / every point / some points (a presence bitmap follows).
const NONE: u8 = 0;
const ALL: u8 = 1;
const SOME: u8 = 2;

/// Optional channels in flag order: pressure, tilt, azimuth, t_ms.
type Channel = fn(&InkPoint) -> Option<i64>;

pub fn encode(points: &[InkPoint]) -> String {
  let mut out = Vec::with_capacity(points.len() * 4 + 8);
  let channels: [Channel; 4] = [
    |p| p.pressure.map(quant::pressure),
    |p| p.tilt.map(quant::tilt),
    |p| p.azimuth.map(quant::azimuth),
    |p| p.t_ms.map(i64::from),
  ];
  let mut flags = 0u8;
  let mut modes = [NONE; 4];
  for (i, (ch, mode)) in channels.iter().zip(modes.iter_mut()).enumerate() {
    let present = points.iter().filter(|p| ch(p).is_some()).count();
    *mode = match present {
      0 => NONE,
      n if n == points.len() => ALL,
      _ => SOME,
    };
    flags |= *mode << (2 * i);
  }
  out.push(flags);
  put_varint(&mut out, points.len() as u64);
  put_deltas(&mut out, points.iter().map(|p| quant::coord(p.x)));
  put_deltas(&mut out, points.iter().map(|p| quant::coord(p.y)));
  for (ch, mode) in channels.iter().zip(modes) {
    if mode == SOME {
      let mut bits = vec![0u8; points.len().div_ceil(8)];
      for (i, p) in points.iter().enumerate() {
        if ch(p).is_some()
          && let Some(byte) = bits.get_mut(i / 8)
        {
          *byte |= 1 << (i % 8);
        }
      }
      out.extend_from_slice(&bits);
    }
    if mode != NONE {
      put_deltas(&mut out, points.iter().filter_map(ch));
    }
  }
  base64_encode(&out)
}

pub fn decode(s: &str) -> Result<Vec<InkPoint>, PointsError> {
  let bytes = base64_decode(s)?;
  let mut r = Reader { data: &bytes, pos: 0 };
  let flags = r.byte()?;
  let modes: [u8; 4] = std::array::from_fn(|i| (flags >> (2 * i)) & 3);
  if modes.contains(&3) {
    return Err(PointsError::Flags(flags));
  }
  let n = r.varint()?;
  if n == 0 && flags != 0 {
    return Err(PointsError::Flags(flags));
  }
  // every point takes at least one byte per coordinate
  if n > (bytes.len() - r.pos) as u64 {
    return Err(PointsError::Truncated);
  }
  let n = n as usize;
  let mut points = vec![InkPoint::default(); n];
  let mut acc = Deltas::default();
  for p in &mut points {
    p.x = on_grid(acc.next(&mut r)?, quant::coord, quant::coord_value)?;
  }
  acc = Deltas::default();
  for p in &mut points {
    p.y = on_grid(acc.next(&mut r)?, quant::coord, quant::coord_value)?;
  }
  for (ch, mode) in modes.into_iter().enumerate() {
    let present: Vec<bool> = match mode {
      NONE => continue,
      ALL => vec![true; n],
      _ => {
        let bits = r.take(n.div_ceil(8))?;
        if !n.is_multiple_of(8) && bits.get(n / 8).is_some_and(|&b| b >> (n % 8) != 0) {
          return Err(PointsError::Value);
        }
        let present: Vec<bool> = (0..n)
          .map(|i| bits.get(i / 8).is_some_and(|&b| b & (1 << (i % 8)) != 0))
          .collect();
        // all or none present would have been written as ALL or NONE
        if present.iter().all(|&b| b) || !present.iter().any(|&b| b) {
          return Err(PointsError::Flags(flags));
        }
        present
      }
    };
    let mut acc = Deltas::default();
    for (p, _) in points.iter_mut().zip(present).filter(|(_, b)| *b) {
      let q = acc.next(&mut r)?;
      match ch {
        0 => p.pressure = Some(on_grid(q, quant::pressure, quant::pressure_value)?),
        1 => p.tilt = Some(on_grid(q, quant::tilt, quant::angle_value)?),
        2 => p.azimuth = Some(on_grid(q, quant::azimuth, quant::angle_value)?),
        _ => p.t_ms = Some(u32::try_from(q).map_err(|_| PointsError::Value)?),
      }
    }
  }
  if r.pos != bytes.len() {
    return Err(PointsError::Trailing(bytes.len() - r.pos));
  }
  Ok(points)
}

/// The value of step `q`, if `q` is exactly what [`encode`] writes for it (on the grid and in range).
fn on_grid(q: i64, steps: fn(f32) -> i64, value: fn(i64) -> f32) -> Result<f32, PointsError> {
  let v = value(q);
  if steps(v) == q { Ok(v) } else { Err(PointsError::Value) }
}

fn zigzag(v: i64) -> u64 {
  ((v << 1) ^ (v >> 63)) as u64
}

fn unzigzag(v: u64) -> i64 {
  ((v >> 1) as i64) ^ -((v & 1) as i64)
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
  while v >= 0x80 {
    out.push(v as u8 | 0x80);
    v >>= 7;
  }
  out.push(v as u8);
}

fn put_deltas(out: &mut Vec<u8>, values: impl Iterator<Item = i64>) {
  let mut prev = 0i64;
  for v in values {
    put_varint(out, zigzag(v.wrapping_sub(prev)));
    prev = v;
  }
}

#[derive(Default)]
struct Deltas(i64);

impl Deltas {
  fn next(&mut self, r: &mut Reader) -> Result<i64, PointsError> {
    self.0 = self.0.wrapping_add(unzigzag(r.varint()?));
    Ok(self.0)
  }
}

struct Reader<'a> {
  data: &'a [u8],
  pos: usize,
}

impl Reader<'_> {
  fn byte(&mut self) -> Result<u8, PointsError> {
    let b = *self.data.get(self.pos).ok_or(PointsError::Truncated)?;
    self.pos += 1;
    Ok(b)
  }

  fn take(&mut self, n: usize) -> Result<&[u8], PointsError> {
    let end = self.pos.checked_add(n).ok_or(PointsError::Truncated)?;
    let out = self.data.get(self.pos..end).ok_or(PointsError::Truncated)?;
    self.pos = end;
    Ok(out)
  }

  /// LEB128, at most 10 bytes, no redundant trailing zero groups.
  fn varint(&mut self) -> Result<u64, PointsError> {
    let mut v = 0u64;
    for i in 0..10 {
      let b = self.byte()?;
      if i == 9 && b > 1 {
        return Err(PointsError::Varint);
      }
      v |= u64::from(b & 0x7f) << (7 * i);
      if b & 0x80 == 0 {
        if b == 0 && i > 0 {
          return Err(PointsError::Varint);
        }
        return Ok(v);
      }
    }
    Err(PointsError::Varint)
  }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// RFC 4648 base64url without padding: nothing in it needs escaping in JSON, file names or URLs.
#[expect(
  clippy::indexing_slicing,
  reason = "chunks(3) yields non-empty chunks and `& 63` stays inside the 64-byte alphabet"
)]
fn base64_encode(data: &[u8]) -> String {
  let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
  for chunk in data.chunks(3) {
    let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
    let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    for i in 0..chunk.len() + 1 {
      out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
    }
  }
  out
}

fn sextet(c: u8) -> Option<u32> {
  Some(match c {
    b'A'..=b'Z' => c - b'A',
    b'a'..=b'z' => c - b'a' + 26,
    b'0'..=b'9' => c - b'0' + 52,
    b'-' => 62,
    b'_' => 63,
    _ => return None,
  } as u32)
}

/// Strict: no padding, no other characters, unused low bits of the last character must be zero.
fn base64_decode(s: &str) -> Result<Vec<u8>, PointsError> {
  let s = s.as_bytes();
  if s.len() % 4 == 1 {
    return Err(PointsError::Base64);
  }
  let mut out = Vec::with_capacity(s.len() / 4 * 3 + 2);
  for chunk in s.chunks(4) {
    let mut n = 0u32;
    for (i, &c) in chunk.iter().enumerate() {
      n |= sextet(c).ok_or(PointsError::Base64)? << (18 - 6 * i);
    }
    let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
    let (used, unused) = bytes.split_at_checked(chunk.len() - 1).ok_or(PointsError::Base64)?;
    if unused.iter().any(|&b| b != 0) {
      return Err(PointsError::Base64);
    }
    out.extend_from_slice(used);
  }
  Ok(out)
}

#[cfg(test)]
mod tests {
  use super::*;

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
    let mode: [u64; 4] = std::array::from_fn(|_| rng.below(3));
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
    for mask in 0..81u32 {
      let modes: Vec<u32> = (0..4).map(|i| mask / 3u32.pow(i) % 3).collect();
      let points: Vec<InkPoint> = (0..9)
        .map(|i| {
          let on = |m: u32| m == 1 || (m == 2 && i % 2 == 0);
          InkPoint {
            x: i as f32,
            y: -(i as f32) / 2.0,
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
    let s: String = serde::Deserialize::deserialize(d)?;
    super::unbase64(&s).ok_or_else(|| serde::de::Error::custom("invalid base64"))
  }
}
