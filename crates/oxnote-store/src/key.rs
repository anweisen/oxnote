//! Fractional index keys for ordering siblings: strings that compare bytewise, with a key between any two.
//!
//! The scheme follows rocicorp's `fractional-indexing` (CC0): a key is a variable-length integer part (a head letter
//! giving its length, then base-62 digits) plus an optional fraction without trailing zeros. Appending or prepending
//! changes the integer part, so the key length grows logarithmically for repeated appends; inserting between two
//! neighbours extends the fraction.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const ZERO: u8 = b'0';
const LAST: u8 = b'z';
/// The smallest integer part: nothing can be generated before a key equal to it.
const SMALLEST_INT: &str = "A00000000000000000000000000";

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
  #[error("invalid order key {0:?}")]
  Invalid(String),
  #[error("order keys out of order: {0:?} is not before {1:?}")]
  NotOrdered(String, String),
  #[error("order key space exhausted")]
  Exhausted,
}

fn digit(c: u8) -> Option<usize> {
  match c {
    b'0'..=b'9' => Some((c - b'0') as usize),
    b'A'..=b'Z' => Some((c - b'A') as usize + 10),
    b'a'..=b'z' => Some((c - b'a') as usize + 36),
    _ => None,
  }
}

fn integer_len(head: u8) -> Option<usize> {
  match head {
    b'a'..=b'z' => Some((head - b'a') as usize + 2),
    b'A'..=b'Z' => Some((b'Z' - head) as usize + 2),
    _ => None,
  }
}

/// Splits a key into integer and fraction part, validating it.
fn split(key: &str) -> Result<(&str, &str), KeyError> {
  let invalid = || KeyError::Invalid(key.to_string());
  let bytes = key.as_bytes();
  let len = integer_len(*bytes.first().ok_or_else(invalid)?).ok_or_else(invalid)?;
  if len > bytes.len() || key == SMALLEST_INT || !bytes.iter().skip(1).all(|&c| digit(c).is_some()) {
    return Err(invalid());
  }
  let (int, frac) = key.split_at(len);
  if frac.as_bytes().last() == Some(&ZERO) {
    return Err(invalid());
  }
  Ok((int, frac))
}

/// Whether `key` is a well-formed order key.
pub fn is_valid(key: &str) -> bool {
  split(key).is_ok()
}

/// A digit string strictly between fractions `a` and `b` (`None` = 1.0); neither may end in a zero digit. `None`
/// if `a` is not before `b`.
fn midpoint(a: &[u8], b: Option<&[u8]>) -> Option<Vec<u8>> {
  if let Some(b) = b {
    let n = b
      .iter()
      .enumerate()
      .take_while(|&(i, &c)| a.get(i).copied().unwrap_or(ZERO) == c)
      .count();
    if n > 0 {
      let (common, rest) = b.split_at_checked(n)?;
      let mut out = common.to_vec();
      out.extend(midpoint(a.get(n..).unwrap_or(&[]), Some(rest))?);
      return Some(out);
    }
  }
  let da = a.first().map_or(0, |&c| digit(c).unwrap_or(0));
  let db = b.map_or(DIGITS.len(), |b| b.first().and_then(|&c| digit(c)).unwrap_or(0));
  if db.checked_sub(da)? > 1 {
    Some(vec![*DIGITS.get((da + db).div_ceil(2))?])
  } else if let Some(b) = b.filter(|b| b.len() > 1) {
    Some(vec![*b.first()?])
  } else {
    let mut out = vec![*DIGITS.get(da)?];
    out.extend(midpoint(a.get(1..).unwrap_or(&[]), None)?);
    Some(out)
  }
}

fn increment(int: &str) -> Option<String> {
  let mut bytes = int.as_bytes().to_vec();
  let (head, digits) = bytes.split_first_mut()?;
  for d in digits.iter_mut().rev() {
    if *d == LAST {
      *d = ZERO;
    } else {
      *d = *DIGITS.get(digit(*d)? + 1)?;
      return String::from_utf8(bytes).ok();
    }
  }
  // carry out of the integer part: next head letter, one digit longer (positive) or shorter (negative)
  let head = *head;
  let mut digits = digits.to_vec();
  let next = match head {
    b'Z' => return Some("a0".into()),
    b'z' => return None,
    h => h + 1,
  };
  if next > b'a' {
    digits.push(ZERO);
  } else {
    digits.pop();
  }
  let mut out = vec![next];
  out.extend(digits);
  String::from_utf8(out).ok()
}

fn decrement(int: &str) -> Option<String> {
  let mut bytes = int.as_bytes().to_vec();
  let (head, digits) = bytes.split_first_mut()?;
  for d in digits.iter_mut().rev() {
    if *d == ZERO {
      *d = LAST;
    } else {
      *d = *DIGITS.get(digit(*d)?.checked_sub(1)?)?;
      return String::from_utf8(bytes).ok();
    }
  }
  let head = *head;
  let mut digits = digits.to_vec();
  let next = match head {
    b'a' => return Some("Zz".into()),
    b'A' => return None,
    h => h - 1,
  };
  if next < b'Z' {
    digits.push(LAST);
  } else {
    digits.pop();
  }
  let mut out = vec![next];
  out.extend(digits);
  String::from_utf8(out).ok()
}

/// A key strictly between `a` and `b`; `None` means before the first or after the last sibling.
pub fn key_between(a: Option<&str>, b: Option<&str>) -> Result<String, KeyError> {
  let pa = a.map(split).transpose()?;
  let pb = b.map(split).transpose()?;
  if let (Some(a), Some(b)) = (a, b)
    && a >= b
  {
    return Err(KeyError::NotOrdered(a.into(), b.into()));
  }
  let join = |int: &str, frac: Option<Vec<u8>>| {
    let invalid = || KeyError::Invalid(format!("{}..{}", a.unwrap_or_default(), b.unwrap_or_default()));
    let frac = String::from_utf8(frac.ok_or_else(invalid)?).map_err(|_| invalid())?;
    Ok(int.to_string() + &frac)
  };
  match (a, pa, b, pb) {
    (None, _, None, _) => Ok("a0".into()),
    (None, _, Some(b), Some((ib, fb))) => {
      if ib == SMALLEST_INT {
        return join(ib, midpoint(&[], Some(fb.as_bytes())));
      }
      if ib.len() < b.len() {
        return Ok(ib.to_string());
      }
      match decrement(ib) {
        Some(i) if i == SMALLEST_INT => join(&i, midpoint(&[], None)),
        Some(i) => Ok(i),
        None => Err(KeyError::Exhausted),
      }
    }
    (Some(_), Some((ia, fa)), None, _) => match increment(ia) {
      Some(i) => Ok(i),
      None => join(ia, midpoint(fa.as_bytes(), None)),
    },
    (Some(_), Some((ia, fa)), Some(b), Some((ib, fb))) => {
      if ia == ib {
        return join(ia, midpoint(fa.as_bytes(), Some(fb.as_bytes())));
      }
      let i = increment(ia).ok_or(KeyError::Exhausted)?;
      if i.as_str() < b {
        Ok(i)
      } else {
        join(ia, midpoint(fa.as_bytes(), None))
      }
    }
    _ => unreachable!("split succeeded for every given key"),
  }
}

/// A key after `base` for something that has `key` now. Keys made from one `base` are in the order of what they are made
/// from, also when two devices make them, and all come before what [`key_between`] puts after `base`.
pub fn key_above(base: &str, key: &str) -> Result<String, KeyError> {
  split(base)?;
  let (int, frac) = split(key)?;
  // a digit follows a one, the end is less than that: a key that begins like another one stays before it
  let digits = frac.chars().flat_map(|c| ['1', c]);
  Ok(
    base
      .chars()
      .chain(int.chars())
      .chain(digits)
      .chain(['0', '1'])
      .collect(),
  )
}

/// `n` ascending keys strictly between `a` and `b`, spread evenly so that a bulk insert stays short.
pub fn keys_between(a: Option<&str>, b: Option<&str>, n: usize) -> Result<Vec<String>, KeyError> {
  let mut out = Vec::with_capacity(n);
  fill(a, b, n, &mut out)?;
  Ok(out)
}

fn fill(a: Option<&str>, b: Option<&str>, n: usize, out: &mut Vec<String>) -> Result<(), KeyError> {
  match n {
    0 => Ok(()),
    1 => {
      out.push(key_between(a, b)?);
      Ok(())
    }
    _ if b.is_none() => {
      let mut c = key_between(a, None)?;
      for _ in 1..n {
        let next = key_between(Some(&c), None)?;
        out.push(std::mem::replace(&mut c, next));
      }
      out.push(c);
      Ok(())
    }
    _ if a.is_none() => {
      let start = out.len();
      let mut c = key_between(None, b)?;
      for _ in 1..n {
        let next = key_between(None, Some(&c))?;
        out.push(std::mem::replace(&mut c, next));
      }
      out.push(c);
      if let Some(added) = out.get_mut(start..) {
        added.reverse();
      }
      Ok(())
    }
    _ => {
      let mid = n / 2;
      let c = key_between(a, b)?;
      fill(a, Some(&c), mid, out)?;
      out.push(c.clone());
      fill(Some(&c), b, n - mid - 1, out)
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn between(a: Option<&str>, b: Option<&str>) -> String {
    let k = key_between(a, b).unwrap();
    assert!(is_valid(&k), "{k:?} invalid");
    if let Some(a) = a {
      assert!(a < k.as_str(), "{a:?} < {k:?}");
    }
    if let Some(b) = b {
      assert!(k.as_str() < b, "{k:?} < {b:?}");
    }
    k
  }

  #[test]
  fn known_values() {
    // same results as the reference implementation
    assert_eq!(between(None, None), "a0");
    assert_eq!(between(None, Some("a0")), "Zz");
    assert_eq!(between(Some("a0"), None), "a1");
    assert_eq!(between(Some("a0"), Some("a1")), "a0V");
    assert_eq!(between(Some("a1"), Some("a2")), "a1V");
    assert_eq!(between(Some("a0V"), Some("a1")), "a0l");
    assert_eq!(between(Some("Zz"), Some("a0")), "ZzV");
    assert_eq!(between(Some("Zz"), Some("a01")), "a0");
    assert_eq!(between(None, Some("a0V")), "a0");
    assert_eq!(between(None, Some("b999")), "b99");
    assert_eq!(between(Some("az"), None), "b00");
    assert_eq!(between(Some("Zy"), None), "Zz");
    assert_eq!(
      between(Some("zzzzzzzzzzzzzzzzzzzzzzzzzzz"), None),
      "zzzzzzzzzzzzzzzzzzzzzzzzzzzV"
    );
    assert_eq!(
      between(None, Some("A00000000000000000000000001")),
      "A00000000000000000000000000V"
    );
    assert_eq!(between(Some("a0"), Some("a0V")), "a0G");
  }

  #[test]
  fn rejects_bad_input() {
    for bad in [
      "",
      "0",
      "a",
      "a00",
      "A00000000000000000000000000",
      "a0 ",
      "a\u{e9}",
      "b1",
      "a0-",
    ] {
      assert!(!is_valid(bad), "{bad:?}");
      assert!(
        matches!(key_between(Some(bad), None), Err(KeyError::Invalid(_))),
        "{bad:?}"
      );
    }
    assert!(matches!(
      key_between(Some("a1"), Some("a0")),
      Err(KeyError::NotOrdered(..))
    ));
    assert!(matches!(
      key_between(Some("a1"), Some("a1")),
      Err(KeyError::NotOrdered(..))
    ));
  }

  #[test]
  fn appends_and_prepends_stay_short() {
    let mut last = between(None, None);
    for _ in 0..100_000 {
      last = between(Some(&last), None);
    }
    assert!(last.len() <= 5, "{last}");
    let mut first = "a0".to_string();
    for _ in 0..100_000 {
      first = between(None, Some(&first));
    }
    assert!(first.len() <= 5, "{first}");
  }

  #[test]
  fn many_inserts_at_the_same_spot() {
    // always right after the first key, as when typing at the start of a list
    let a = "a0".to_string();
    let mut b = "a1".to_string();
    let mut keys = vec![a.clone(), b.clone()];
    for _ in 0..2000 {
      b = between(Some(&a), Some(&b));
      keys.push(b.clone());
    }
    // always right before the last key
    let mut a2 = "a1".to_string();
    let b2 = "a2".to_string();
    for _ in 0..2000 {
      a2 = between(Some(&a2), Some(&b2));
      keys.push(a2.clone());
    }
    let mut sorted = keys.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), keys.len(), "all keys distinct");
    // growth is linear in the number of inserts at one spot, about one character per five or six
    assert!(keys.iter().all(|k| k.len() < 2000 / 4));
  }

  #[test]
  fn random_inserts_keep_order() {
    let mut rng = 0x2545_f491_4f6c_dd1du64;
    let mut next = || {
      rng ^= rng << 13;
      rng ^= rng >> 7;
      rng ^= rng << 17;
      rng
    };
    let mut list: Vec<String> = Vec::new();
    for _ in 0..5000 {
      let i = (next() % (list.len() as u64 + 1)) as usize;
      let a = i.checked_sub(1).map(|j| list[j].as_str());
      let b = list.get(i).map(String::as_str);
      let k = between(a, b);
      list.insert(i, k);
    }
    assert!(list.windows(2).all(|w| w[0] < w[1]));
    assert!(list.iter().map(String::len).max().unwrap() < 40);
  }

  #[test]
  fn bulk_keys() {
    for (a, b) in [
      (None, None),
      (Some("a0"), None),
      (None, Some("a0")),
      (Some("a0"), Some("a1")),
    ] {
      for n in [0, 1, 2, 3, 10, 1000] {
        let keys = keys_between(a, b, n).unwrap();
        assert_eq!(keys.len(), n);
        let mut all: Vec<&str> = a.into_iter().chain(keys.iter().map(String::as_str)).chain(b).collect();
        assert!(all.windows(2).all(|w| w[0] < w[1]), "{a:?} {b:?} {n}");
        all.dedup();
        assert!(keys.iter().all(|k| is_valid(k)));
      }
    }
    let keys = keys_between(Some("a0"), Some("a1"), 10_000).unwrap();
    assert!(keys.iter().all(|k| k.len() <= 6));
  }

  #[test]
  fn integer_carry() {
    assert_eq!(increment("az").as_deref(), Some("b00"));
    assert_eq!(increment("Zz").as_deref(), Some("a0"));
    assert_eq!(increment("Yzz").as_deref(), Some("Z0"));
    assert_eq!(decrement("a0").as_deref(), Some("Zz"));
    assert_eq!(decrement("b00").as_deref(), Some("az"));
    assert_eq!(decrement("Z0").as_deref(), Some("Yzz"));
    assert_eq!(increment("zzzzzzzzzzzzzzzzzzzzzzzzzzz"), None);
    assert_eq!(decrement(SMALLEST_INT), None);
  }

  #[test]
  fn hostile_valid_keys_never_panic() {
    let ints = [
      "a0",
      "az",
      "Zz",
      "b00",
      "bzz",
      "A0000000000000000000000001",
      "zzzzzzzzzzzzzzzzzzzzzzzzzzz",
    ];
    let fracs = ["", "1", "z", "01", "zz", "0z", "y", "zzzzzzz1", "000001"];
    let keys: Vec<String> = ints
      .iter()
      .flat_map(|i| fracs.iter().map(move |f| format!("{i}{f}")))
      .filter(|k| is_valid(k))
      .collect();
    for a in &keys {
      for b in &keys {
        if let Ok(k) = key_between(Some(a), Some(b)) {
          assert!(a < &k && &k < b, "{a} < {k} < {b}");
        }
      }
      let _ = key_between(Some(a), None);
      let _ = key_between(None, Some(a));
      let _ = keys_between(Some(a), None, 5);
      let _ = keys_between(None, Some(a), 5);
    }
  }

  #[test]
  fn keys_above_a_base_keep_their_order() {
    let mut keys = keys_between(Some("a0"), Some("a1"), 300).unwrap();
    keys.extend(["Zz", "a0", "a1", "a1V", "a101", "a1001", "a1V01", "az", "b00", "b00V"].map(String::from));
    keys.sort();
    keys.dedup();
    for base in ["Zz", "a3", "a3V", "azz", "b0zV"] {
      let next = between(Some(base), None);
      let above: Vec<String> = keys.iter().map(|k| key_above(base, k).unwrap()).collect();
      assert!(above.iter().all(|k| is_valid(k)), "{base}");
      assert!(above.windows(2).all(|w| w[0] < w[1]), "{base}");
      assert!(base < above[0].as_str() && *above.last().unwrap() < next, "{base}");
    }
    assert!(key_above("a0", "").is_err() && key_above("a00", "a0").is_err());
  }
}
