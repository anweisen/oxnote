//! Open PDFs kept by a host for rendering tiles, under a budget of source bytes and a file count.

/// Source bytes of the PDFs a host keeps open by default.
pub const DEFAULT_PDF_FILE_BUDGET: u64 = 32 * 1024 * 1024;
/// PDFs a host keeps open at most by default.
pub const MAX_OPEN_PDFS: usize = 6;

/// Open files by key, least recently used closed first beyond `budget` bytes or `max_files` files; the most recent
/// one stays open whatever its size.
pub struct OpenFiles<K, F> {
  /// Least recently used first: key, file, bytes.
  entries: Vec<(K, F, u64)>,
  bytes: u64,
  budget: u64,
  max_files: usize,
}

impl<K: PartialEq, F> Default for OpenFiles<K, F> {
  fn default() -> Self {
    Self::new(DEFAULT_PDF_FILE_BUDGET, MAX_OPEN_PDFS)
  }
}

impl<K: PartialEq, F> OpenFiles<K, F> {
  pub fn new(budget: u64, max_files: usize) -> Self {
    Self {
      entries: Vec::new(),
      bytes: 0,
      budget,
      max_files,
    }
  }

  /// The file of `key`, marked as the most recently used.
  pub fn get(&mut self, key: &K) -> Option<&F> {
    let i = self.entries.iter().position(|(k, _, _)| k == key)?;
    let entry = self.entries.remove(i);
    self.entries.push(entry);
    self.entries.last().map(|(_, f, _)| f)
  }

  pub fn contains(&self, key: &K) -> bool {
    self.entries.iter().any(|(k, _, _)| k == key)
  }

  /// Keeps `file` (of `bytes` source bytes) as the most recently used, closing others beyond the limits.
  pub fn insert(&mut self, key: K, file: F, bytes: u64) {
    if let Some(i) = self.entries.iter().position(|(k, _, _)| *k == key) {
      self.bytes -= self.entries.remove(i).2;
    }
    self.entries.push((key, file, bytes));
    self.bytes += bytes;
    while self.entries.len() > 1 && (self.bytes > self.budget || self.entries.len() > self.max_files) {
      self.bytes -= self.entries.remove(0).2;
    }
  }

  /// Source bytes of the open files.
  pub fn bytes(&self) -> u64 {
    self.bytes
  }

  pub fn len(&self) -> usize {
    self.entries.len()
  }

  pub fn is_empty(&self) -> bool {
    self.entries.is_empty()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn least_recently_used_closes_first_and_the_newest_stays() {
    let mut open = OpenFiles::new(25, 3);
    for k in ["a", "b"] {
      open.insert(k, k, 10);
    }
    assert_eq!(open.get(&"a"), Some(&"a"));
    open.insert("c", "c", 10);
    assert!(open.contains(&"a") && !open.contains(&"b") && open.contains(&"c"));
    assert_eq!((open.len(), open.bytes()), (2, 20));
    open.insert("d", "d", 100);
    assert_eq!(
      (open.len(), open.bytes()),
      (1, 100),
      "the newest stays above the budget"
    );
    let mut few = OpenFiles::new(u64::MAX, 2);
    for k in ["a", "b", "c", "a"] {
      few.insert(k, k, 1);
    }
    assert!(few.contains(&"a") && few.contains(&"c") && !few.contains(&"b"));
    assert_eq!(few.bytes(), 2);
  }
}
