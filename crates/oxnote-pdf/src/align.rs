//! Aligning the pages of an old and a new version of a PDF: a monotone sequence alignment (Needleman-Wunsch) on page
//! similarity, banded around the diagonal, then a global pass that pairs moved pages. The result is a reviewable
//! [`ReplacePlan`] that maps the old version's page indices to the new one's.

use std::collections::{HashMap, HashSet};

use oxnote_core::{AssetId, PdfDocument, PdfPage, PdfPageId, RemovedReason, Size};

use crate::signature::{PageSignature, similarity};

/// A pair only counts as a match above this similarity; the alignment maximizes the sum of `similarity - MATCH`.
pub const MATCH: f32 = 0.35;
/// Between two matches, leftover removed and inserted pages are paired (as changed) above this similarity: a reflowed
/// page still shares a fifth of its word pairs, an unrelated one almost none.
pub const REFLOWED: f32 = 0.12;
/// Matched pages at least this similar are unchanged; below, changed.
pub const UNCHANGED: f32 = 0.9;
/// Pages left over by the ordered alignment are paired as moved at this similarity or above.
pub const MOVED: f32 = 0.9;
/// Matches are searched within `|old - new| + BAND` pages of the diagonal.
pub const BAND: usize = 64;
/// The moved-page pass is skipped when it would compare more pairs than this.
const MOVED_PAIRS_MAX: usize = 250_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlanEntry {
  Unchanged {
    old: u32,
    new: u32,
  },
  /// Matched, but the content differs (flag it for the user).
  Changed {
    old: u32,
    new: u32,
    similarity: f32,
  },
  /// A page of the new version without a counterpart.
  Inserted {
    new: u32,
  },
  /// A page of the old version without a counterpart.
  Removed {
    old: u32,
  },
}

/// The result of [`align`]: entries in the new version's order, removed pages at their old position.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReplacePlan {
  pub old_pages: u32,
  pub new_pages: u32,
  pub entries: Vec<PlanEntry>,
}

/// A document after [`ReplacePlan::apply`].
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
  pub document: PdfDocument,
  /// Logical pages created for inserted pages, in order.
  pub inserted: Vec<PdfPageId>,
  /// Logical pages moved to `removed`.
  pub removed: Vec<PdfPageId>,
}

impl ReplacePlan {
  /// Old page index -> new page index for every matched page.
  pub fn mapping(&self) -> HashMap<u32, u32> {
    self
      .entries
      .iter()
      .filter_map(|e| match *e {
        PlanEntry::Unchanged { old, new } | PlanEntry::Changed { old, new, .. } => Some((old, new)),
        _ => None,
      })
      .collect()
  }

  /// Counts of (unchanged, changed, inserted, removed) entries.
  pub fn counts(&self) -> (usize, usize, usize, usize) {
    let mut c = (0, 0, 0, 0);
    for e in &self.entries {
      match e {
        PlanEntry::Unchanged { .. } => c.0 += 1,
        PlanEntry::Changed { .. } => c.1 += 1,
        PlanEntry::Inserted { .. } => c.2 += 1,
        PlanEntry::Removed { .. } => c.3 += 1,
      }
    }
    c
  }

  /// `doc` switched to the new version `new_asset`: matched logical pages keep their ids with the new index and size
  /// (`new_sizes[i]` = size of new page `i`, where known), unmatched ones move to `removed` (recording the old
  /// asset), and with `insert_new` every inserted page gets a fresh logical page. Pages are kept in source order.
  pub fn apply(&self, doc: &PdfDocument, new_asset: AssetId, new_sizes: &[Size], insert_new: bool) -> Applied {
    let map = self.mapping();
    let mut document = doc.clone();
    let removed = document.hide_pages(RemovedReason::NotInNewVersion, |p| map.contains_key(&p.source_index));
    document.asset = new_asset;
    for p in &mut document.pages {
      if let Some(&index) = map.get(&p.source_index) {
        p.source_index = index;
      }
      if let Some(s) = new_sizes.get(p.source_index as usize) {
        p.size = Some(*s);
      }
    }
    let mut inserted = Vec::new();
    if insert_new {
      for e in &self.entries {
        if let PlanEntry::Inserted { new } = *e {
          let id = PdfPageId::new();
          inserted.push(id);
          document.pages.push(PdfPage {
            id,
            source_index: new,
            size: new_sizes.get(new as usize).copied(),
          });
        }
      }
    }
    document.pages.sort_by_key(|p| p.source_index);
    Applied {
      document,
      inserted,
      removed,
    }
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
  Match,
  SkipOld,
  SkipNew,
}

type Path = Vec<(Option<usize>, Option<usize>)>;

/// Needleman-Wunsch over the pages `oi` of `old` and `ni` of `new`: maximizes the sum of `similarity - threshold`
/// over matched pairs, matches only within `band` of the diagonal. Records the similarity of every match candidate.
#[allow(clippy::too_many_arguments)]
#[expect(
  clippy::indexing_slicing,
  reason = "i <= n, j <= m bound score, step ((n + 1) * (m + 1)), oi (n), ni (m); oi, ni index old, new"
)]
fn nw(
  old: &[PageSignature],
  new: &[PageSignature],
  oi: &[usize],
  ni: &[usize],
  threshold: f32,
  band: usize,
  sims: &mut HashMap<(usize, usize), f32>,
) -> Path {
  let (n, m) = (oi.len(), ni.len());
  let half = n.abs_diff(m).saturating_add(band);
  let in_band = |i: usize, j: usize| {
    let center = (i * m).checked_div(n).unwrap_or(0);
    center.abs_diff(j) <= half
  };
  // score[i][j]: best total for oi[..i] vs ni[..j]
  let w = m + 1;
  let mut score = vec![0f32; (n + 1) * w];
  let mut step = vec![Step::SkipOld; (n + 1) * w];
  for s in step.iter_mut().take(w).skip(1) {
    *s = Step::SkipNew;
  }
  for i in 1..=n {
    for j in 1..=m {
      // on ties the trace back skips new pages first, so removed pages come before inserted ones
      let mut best = (score[i * w + j - 1], Step::SkipNew);
      let skip_old = score[(i - 1) * w + j];
      if skip_old > best.0 {
        best = (skip_old, Step::SkipOld);
      }
      if in_band(i - 1, j - 1) {
        let (a, b) = (oi[i - 1], ni[j - 1]);
        let s = *sims.entry((a, b)).or_insert_with(|| similarity(&old[a], &new[b]));
        if s > threshold {
          let diag = score[(i - 1) * w + j - 1] + s - threshold;
          if diag >= best.0 {
            best = (diag, Step::Match);
          }
        }
      }
      score[i * w + j] = best.0;
      step[i * w + j] = best.1;
    }
  }
  let mut path = Vec::with_capacity(n + m);
  let (mut i, mut j) = (n, m);
  while i > 0 || j > 0 {
    let s = if i == 0 {
      Step::SkipNew
    } else if j == 0 {
      Step::SkipOld
    } else {
      step[i * w + j]
    };
    match s {
      Step::Match => {
        path.push((Some(oi[i - 1]), Some(ni[j - 1])));
        i -= 1;
        j -= 1;
      }
      Step::SkipOld => {
        path.push((Some(oi[i - 1]), None));
        i -= 1;
      }
      Step::SkipNew => {
        path.push((None, Some(ni[j - 1])));
        j -= 1;
      }
    }
  }
  path.reverse();
  path
}

/// Aligns the pages of an old version (`old`) to a new one (`new`).
#[expect(
  clippy::indexing_slicing,
  reason = "every path index comes from 0..n or 0..m, and nw scored every matched pair into sims"
)]
pub fn align(old: &[PageSignature], new: &[PageSignature]) -> ReplacePlan {
  let (n, m) = (old.len(), new.len());
  let mut sims = HashMap::new();
  let all_old: Vec<usize> = (0..n).collect();
  let all_new: Vec<usize> = (0..m).collect();
  let main = nw(old, new, &all_old, &all_new, MATCH, BAND, &mut sims);

  // between two matches, removed and inserted pages that still share some text are the same page reflowed
  let mut path = Path::with_capacity(main.len());
  let (mut gap_old, mut gap_new) = (Vec::new(), Vec::new());
  for p in main.into_iter().chain([(None, None)]) {
    match p {
      (Some(a), None) => gap_old.push(a),
      (None, Some(b)) => gap_new.push(b),
      _ => {
        if !gap_old.is_empty() && !gap_new.is_empty() && gap_old.len() * gap_new.len() <= MOVED_PAIRS_MAX {
          path.extend(nw(old, new, &gap_old, &gap_new, REFLOWED, usize::MAX, &mut sims));
        } else {
          path.extend(gap_old.iter().map(|a| (Some(*a), None)));
          path.extend(gap_new.iter().map(|b| (None, Some(*b))));
        }
        gap_old.clear();
        gap_new.clear();
        if p != (None, None) {
          path.push(p);
        }
      }
    }
  }

  // moved pages: best pairs among what is left, greedily by similarity
  let left_old: Vec<usize> = path
    .iter()
    .filter_map(|p| match p {
      (Some(a), None) => Some(*a),
      _ => None,
    })
    .collect();
  let left_new: Vec<usize> = path
    .iter()
    .filter_map(|p| match p {
      (None, Some(b)) => Some(*b),
      _ => None,
    })
    .collect();
  let mut moved: HashMap<usize, (usize, f32)> = HashMap::new();
  if !left_old.is_empty() && !left_new.is_empty() && left_old.len() * left_new.len() <= MOVED_PAIRS_MAX {
    let mut pairs = Vec::new();
    for &a in &left_old {
      for &b in &left_new {
        let s = similarity(&old[a], &new[b]);
        if s >= MOVED {
          pairs.push((s, a, b));
        }
      }
    }
    pairs.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
    let mut used_old = HashSet::new();
    for (s, a, b) in pairs {
      if !moved.contains_key(&b) && used_old.insert(a) {
        moved.insert(b, (a, s));
      }
    }
  }
  let moved_old: HashSet<usize> = moved.values().map(|(a, _)| *a).collect();

  let matched = |a: usize, b: usize, s: f32| match s >= UNCHANGED {
    true => PlanEntry::Unchanged {
      old: a as u32,
      new: b as u32,
    },
    false => PlanEntry::Changed {
      old: a as u32,
      new: b as u32,
      similarity: s,
    },
  };
  let entries = path
    .into_iter()
    .filter_map(|p| match p {
      (Some(a), Some(b)) => Some(matched(a, b, sims[&(a, b)])),
      (Some(a), None) if moved_old.contains(&a) => None,
      (Some(a), None) => Some(PlanEntry::Removed { old: a as u32 }),
      (None, Some(b)) => Some(match moved.get(&b) {
        Some(&(a, s)) => matched(a, b, s),
        None => PlanEntry::Inserted { new: b as u32 },
      }),
      (None, None) => None,
    })
    .collect();
  ReplacePlan {
    old_pages: n as u32,
    new_pages: m as u32,
    entries,
  }
}
