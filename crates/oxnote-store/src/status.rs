//! What is missing or was merged in a notebook folder, for the sync panel and `oxnote status`. The display text lives
//! here so every frontend shows the same words.

use std::collections::{BTreeMap, HashSet};
use std::io;

use oxnote_core::{Asset, AssetId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::op::OrderKey;
use crate::segment::device_of;
use crate::storage::Storage;
use crate::store::{HEADER, SeqSet, Store, StoreError, Warning, asset_path};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SyncStatus {
  /// This device first, then by device id.
  pub devices: Vec<DeviceStatus>,
  /// Sorted by path.
  pub missing_assets: Vec<MissingAsset>,
  /// Log folders and segments that could not be read, sorted by path.
  pub unreadable: Vec<Unreadable>,
  /// Newest first, at most 200.
  pub conflicts: Vec<Conflict>,
  pub conflict_count: u64,
  /// Of `conflict_count` those where nothing was lost: typing that was merged.
  pub merged_count: u64,
  pub warnings: Vec<Warning>,
  /// [`Store::writable`]: false while this device's own log cannot be read or the folder's header is not right.
  pub writable: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DeviceStatus {
  pub device: Uuid,
  pub this_device: bool,
  pub ops: u64,
  pub last_seq: Option<u64>,
  pub last_clock: Option<u64>,
  pub last_time_ms: Option<i64>,
  /// Sequence ranges not read (inclusive).
  pub missing: Vec<(u64, u64)>,
  /// Segment paths that are cloud placeholders.
  pub placeholders: Vec<String>,
  /// Segment paths whose last line is incomplete.
  pub torn: Vec<String>,
  /// Segment paths with an unreadable line in the middle, and that line (1-based).
  pub broken: Vec<(String, u64)>,
  /// Sequence ranges (inclusive) of operations that this version cannot read; the warnings say why.
  pub skipped: Vec<(u64, u64)>,
  /// Sequence ranges (inclusive) with more than one operation: several installations write as this device.
  pub clashes: Vec<(u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MissingAsset {
  pub asset: AssetId,
  pub path: String,
  pub problem: AssetProblem,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetProblem {
  Absent,
  Placeholder,
  Incomplete { have: u64, want: u64 },
  Unreadable(String),
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Unreadable {
  pub path: String,
  pub error: String,
}

/// An edit that lost to, or was merged with, a concurrent edit from another device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Conflict {
  pub kind: ConflictKind,
  pub item: Uuid,
  pub field: Option<String>,
  pub winner: OrderKey,
  pub loser: OrderKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
  Overwritten,
  DeleteWon,
  TextMerged,
  /// Typed into a text that the winner replaced as a whole.
  TextReplaced,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StatusLine {
  pub level: Level,
  pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
  Ok,
  Info,
  Problem,
}

fn short(device: Uuid) -> String {
  device.simple().to_string()[..8].to_string()
}

impl SyncStatus {
  /// Missing assets, unreadable files, placeholders, sequence gaps, torn and broken segments, devices with
  /// skipped operations or whose id is used twice, and paused edits.
  pub fn problems(&self) -> usize {
    let per_device: usize = self
      .devices
      .iter()
      .map(|d| {
        let clash = usize::from(!d.clashes.is_empty());
        let skipped = usize::from(!d.skipped.is_empty());
        d.missing.len() + d.placeholders.len() + d.torn.len() + d.broken.len() + skipped + clash
      })
      .sum();
    // the header is why edits pause: one problem
    let unreadable = self.unreadable.len() - usize::from(self.header_problem().is_some());
    self.missing_assets.len() + unreadable + per_device + usize::from(!self.writable)
  }

  /// Edits that another device's change replaced or deleted. No problem of the folder, so not in [`Self::problems`].
  pub fn lost_edits(&self) -> u64 {
    self.conflict_count.saturating_sub(self.merged_count)
  }

  /// What is wrong with `oxnote.json`, if that pauses edits.
  fn header_problem(&self) -> Option<&str> {
    let header = self.unreadable.iter().find(|u| !self.writable && u.path == HEADER);
    header.map(|u| u.error.as_str())
  }

  /// `in sync (2 devices)`, `1 sync problem` or `3 sync problems`, plus what became of concurrent edits:
  /// `, 1 conflict with lost edits, 3 merged`. Counted are conflicts, not edits: one edit can lose in several fields.
  pub fn summary(&self) -> String {
    let mut out = match self.problems() {
      0 if self.devices.len() == 1 => "in sync (1 device)".to_string(),
      0 => format!("in sync ({} devices)", self.devices.len()),
      1 => "1 sync problem".to_string(),
      n => format!("{n} sync problems"),
    };
    match self.lost_edits() {
      0 => {}
      1 => out.push_str(", 1 conflict with lost edits"),
      n => out.push_str(&format!(", {n} conflicts with lost edits")),
    }
    if self.merged_count > 0 {
      out.push_str(&format!(", {} merged", self.merged_count));
    }
    out
  }

  /// One line per device, then one per problem, then one per conflict.
  pub fn lines(&self) -> Vec<StatusLine> {
    let mut out = Vec::new();
    let mut push = |level, text: String| out.push(StatusLine { level, text });
    for d in &self.devices {
      let name = if d.this_device {
        "this device".to_string()
      } else {
        format!("device {}", short(d.device))
      };
      let text = match (d.ops, d.last_seq) {
        (0, _) | (_, None) => format!("{name}: no ops"),
        (1, Some(s)) => format!("{name}: 1 op, last seq {s}"),
        (n, Some(s)) => format!("{name}: {n} ops, last seq {s}"),
      };
      push(Level::Ok, text);
    }
    if !self.writable {
      let why = self.header_problem().unwrap_or("this device's log cannot be read");
      push(Level::Problem, format!("edits paused: {why}"));
    }
    for d in &self.devices {
      for (a, b) in &d.missing {
        push(
          Level::Problem,
          format!("device {}: {}", short(d.device), missing_operations(*a, *b)),
        );
      }
    }
    for d in self.devices.iter().filter(|d| !d.clashes.is_empty()) {
      let n = d.clashes.iter().map(|(a, b)| b - a + 1).sum();
      push(Level::Problem, format!("device {}: {}", short(d.device), clash_text(n)));
    }
    for d in &self.devices {
      for p in &d.placeholders {
        push(Level::Problem, format!("{p}: not downloaded yet"));
      }
    }
    for d in &self.devices {
      for p in &d.torn {
        push(Level::Problem, format!("{p}: last line incomplete, still syncing"));
      }
    }
    for d in &self.devices {
      for (p, line) in &d.broken {
        push(Level::Problem, format!("{p}: unreadable from line {line}"));
      }
    }
    for d in self.devices.iter().filter(|d| !d.skipped.is_empty()) {
      let n: u64 = d.skipped.iter().map(|(a, b)| b - a + 1).sum();
      let what = if n == 1 { "operation" } else { "operations" };
      let text = format!(
        "device {}: {n} {what} skipped that this version cannot read",
        short(d.device)
      );
      push(Level::Problem, text);
    }
    let header = self.header_problem();
    for u in self.unreadable.iter().filter(|u| header.is_none() || u.path != HEADER) {
      push(Level::Problem, format!("{}: cannot be read: {}", u.path, u.error));
    }
    for a in &self.missing_assets {
      let what = match &a.problem {
        AssetProblem::Absent => "missing".to_string(),
        AssetProblem::Placeholder => "not downloaded yet".to_string(),
        AssetProblem::Incomplete { have, want } => format!("incomplete ({have} of {want} bytes)"),
        AssetProblem::Unreadable(e) => format!("cannot be read: {e}"),
      };
      push(Level::Problem, format!("asset {}: {what}", a.path));
    }
    for c in &self.conflicts {
      let kind = match c.kind {
        ConflictKind::Overwritten => "edited on two devices, later edit kept",
        ConflictKind::DeleteWon => "edit lost to a delete",
        ConflictKind::TextMerged => "typed on two devices, merged",
        ConflictKind::TextReplaced => "typing lost to a replaced text",
      };
      let field = c.field.as_ref().map(|f| format!(" {f}")).unwrap_or_default();
      push(
        Level::Info,
        format!(
          "{kind} on {}{field}: device {} over device {}",
          short(c.item),
          short(c.winner.device),
          short(c.loser.device)
        ),
      );
    }
    let earlier = self.conflict_count.saturating_sub(self.conflicts.len() as u64);
    if earlier > 0 {
      push(Level::Info, format!("and {earlier} earlier"));
    }
    out
  }
}

pub(crate) fn missing_operations(a: u64, b: u64) -> impl std::fmt::Display {
  std::fmt::from_fn(move |f| {
    if a == b {
      write!(f, "operation {a} missing")
    } else {
      write!(f, "operations {a} to {b} missing")
    }
  })
}

/// What `lines` and the warnings say about a device whose id several installations use, for `n` sequence numbers.
pub(crate) fn clash_text(n: u64) -> String {
  let operations = if n == 1 { "operation" } else { "operations" };
  // text typed by versions before M12 used character ids made from the device id, which clash too
  format!(
    "{n} {operations} written twice with different content (device id used by two installations), text typed in both \
     may be incomplete"
  )
}

fn device_entry(devices: &mut BTreeMap<Uuid, DeviceStatus>, device: Uuid, this: Uuid) -> &mut DeviceStatus {
  devices.entry(device).or_insert_with(|| DeviceStatus {
    device,
    this_device: device == this,
    ops: 0,
    last_seq: None,
    last_clock: None,
    last_time_ms: None,
    missing: Vec::new(),
    placeholders: Vec::new(),
    torn: Vec::new(),
    broken: Vec::new(),
    skipped: Vec::new(),
    clashes: Vec::new(),
  })
}

impl<S: Storage, C: Storage> Store<S, C> {
  /// Per-device progress and everything missing, incomplete or unreadable right now. Assets are checked by
  /// length only, never hashed, and with checks apart ([`Store::set_checks_apart`]) not in here.
  pub fn sync_status(&self) -> SyncStatus {
    let mut devices: BTreeMap<Uuid, DeviceStatus> = BTreeMap::new();
    let mut skipped: BTreeMap<Uuid, SeqSet> = BTreeMap::new();
    let this = self.device;
    // a nil device id only reads (CLI, viewer): it is not a device of this notebook unless it wrote
    if !self.device.is_nil() {
      device_entry(&mut devices, self.device, this);
    }
    for (&device, seqs) in &self.applied {
      let d = device_entry(&mut devices, device, this);
      d.ops = seqs.count();
      d.missing = seqs.gaps();
      d.last_seq = seqs.max();
      if let Some(l) = self.latest.get(&device).filter(|l| Some(l.seq) == d.last_seq) {
        d.last_clock = Some(l.clock);
        d.last_time_ms = Some(l.time);
      }
    }
    for (&device, seqs) in &self.clashes {
      device_entry(&mut devices, device, this).clashes = seqs.ranges().to_vec();
    }
    for path in &self.placeholders {
      if let Some(device) = device_of(path) {
        device_entry(&mut devices, device, this).placeholders.push(path.clone());
      }
    }
    for (path, seg) in &self.segments {
      let Some(device) = device_of(path) else { continue };
      // one in two copies of a segment counts once
      if !seg.skipped.seqs.ranges().is_empty() {
        let all = skipped.entry(device).or_default();
        for seq in seg.skipped.seqs.ranges().iter().flat_map(|(a, b)| *a..=*b) {
          all.insert(seq);
        }
      }
      if let Some(line) = seg.broken_line() {
        device_entry(&mut devices, device, this)
          .broken
          .push((path.clone(), line));
      } else if seg.incomplete() {
        device_entry(&mut devices, device, this).torn.push(path.clone());
      }
    }
    for (device, seqs) in skipped {
      device_entry(&mut devices, device, this).skipped = seqs.ranges().to_vec();
    }
    let mut devices: Vec<DeviceStatus> = devices.into_values().collect();
    devices.sort_by_key(|d| !d.this_device);

    let (conflicts, merged_count, conflict_count) = self.conflicts.list();
    SyncStatus {
      devices,
      missing_assets: self.missing_assets(),
      unreadable: self
        .unreadable
        .iter()
        .map(|(path, error)| Unreadable {
          path: path.clone(),
          error: error.clone(),
        })
        .chain(self.moved_header())
        .collect(),
      conflicts,
      conflict_count,
      merged_count,
      warnings: self.warnings(),
      writable: self.writable(),
    }
  }

  /// `oxnote.json`, if it is why the folder is not read any more.
  fn moved_header(&self) -> Option<Unreadable> {
    let error = match self.moved.as_ref()?.error() {
      StoreError::MissingHeader => "oxnote.json is missing or unreadable".into(),
      e => e.to_string(),
    };
    Some(Unreadable {
      path: HEADER.into(),
      error,
    })
  }

  /// With checks apart what the last [`crate::CheckJob`] found, else it asks the folder for every asset.
  fn missing_assets(&self) -> Vec<MissingAsset> {
    let assets = &self.state.meta.assets;
    let mut out: Vec<MissingAsset> = match self.checks_apart {
      true => {
        let missing = self.asset_looks.missing.values();
        missing.filter(|m| assets.contains_key(&m.asset)).cloned().collect()
      }
      false => assets
        .values()
        .filter_map(|a| missing_asset(&self.storage, a))
        .collect(),
    };
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
  }
}

/// What looks in the background found of the assets.
#[derive(Default)]
pub(crate) struct AssetLooks {
  /// The files do not change: these are not looked at again.
  whole: HashSet<AssetId>,
  missing: BTreeMap<AssetId, MissingAsset>,
}

impl AssetLooks {
  /// The assets to look at now.
  pub(crate) fn due(&self, assets: &BTreeMap<AssetId, Asset>) -> Vec<Asset> {
    if self.whole.len() + self.missing.len() == assets.len() {
      return self.missing.keys().filter_map(|id| assets.get(id)).cloned().collect();
    }
    let new = assets.values().filter(|a| !self.whole.contains(&a.id));
    new.cloned().collect()
  }

  /// Drops assets that are no longer in `assets` (after a replay).
  pub(crate) fn retain(&mut self, assets: &BTreeMap<AssetId, Asset>) {
    self.whole.retain(|id| assets.contains_key(id));
    self.missing.retain(|id, _| assets.contains_key(id));
  }

  /// Takes in what a look at some of `assets` found; whether that changed what is missing.
  pub(crate) fn note(
    &mut self,
    looked: Vec<(AssetId, Option<MissingAsset>)>,
    assets: &BTreeMap<AssetId, Asset>,
  ) -> bool {
    let mut changed = false;
    for (id, missing) in looked {
      if !assets.contains_key(&id) {
        continue;
      }
      changed |= self.missing.get(&id) != missing.as_ref();
      match missing {
        Some(m) => {
          self.missing.insert(id, m);
        }
        None => {
          self.missing.remove(&id);
          self.whole.insert(id);
        }
      }
    }
    // a replay can have lost some
    self.retain(assets);
    changed
  }
}

/// What is wrong with the file of `asset`, by its length.
pub(crate) fn missing_asset(storage: &impl Storage, asset: &Asset) -> Option<MissingAsset> {
  let path = asset_path(&asset.hash);
  let problem = match storage.len(&path) {
    Ok(Some(have)) if have == asset.size => return None,
    Ok(Some(have)) => AssetProblem::Incomplete { have, want: asset.size },
    Ok(None) => absent_or_placeholder(storage, &path),
    Err(e) if e.kind() == io::ErrorKind::NotFound => absent_or_placeholder(storage, &path),
    Err(e) => AssetProblem::Unreadable(e.to_string()),
  };
  Some(MissingAsset {
    asset: asset.id,
    path,
    problem,
  })
}

fn absent_or_placeholder(storage: &impl Storage, path: &str) -> AssetProblem {
  let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
  match storage.len(&format!("{dir}/.{name}.icloud")) {
    Ok(Some(_)) => AssetProblem::Placeholder,
    _ => AssetProblem::Absent,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn conflict_lines() {
    let key = |device: u128| OrderKey {
      clock: 1,
      device: Uuid::from_u128(device << 96),
      seq: 1,
    };
    let conflict = |kind, field: Option<&str>| Conflict {
      kind,
      item: Uuid::from_u128(0xabcdef12 << 96),
      field: field.map(str::to_string),
      winner: key(0x22),
      loser: key(0x11),
    };
    let status = SyncStatus {
      devices: Vec::new(),
      missing_assets: Vec::new(),
      unreadable: Vec::new(),
      conflicts: vec![
        conflict(ConflictKind::Overwritten, Some("title")),
        conflict(ConflictKind::DeleteWon, None),
        conflict(ConflictKind::TextMerged, None),
        conflict(ConflictKind::TextReplaced, None),
      ],
      conflict_count: 250,
      merged_count: 249,
      warnings: Vec::new(),
      writable: true,
    };
    let lines: Vec<_> = status.lines().into_iter().map(|l| (l.level, l.text)).collect();
    let info = |t: &str| (Level::Info, t.to_string());
    assert_eq!(
      lines,
      [
        info("edited on two devices, later edit kept on abcdef12 title: device 00000022 over device 00000011"),
        info("edit lost to a delete on abcdef12: device 00000022 over device 00000011"),
        info("typed on two devices, merged on abcdef12: device 00000022 over device 00000011"),
        info("typing lost to a replaced text on abcdef12: device 00000022 over device 00000011"),
        info("and 246 earlier"),
      ]
    );
    assert_eq!(
      status.summary(),
      "in sync (0 devices), 1 conflict with lost edits, 249 merged"
    );
    let lost = SyncStatus {
      merged_count: 0,
      ..status
    };
    assert_eq!(lost.summary(), "in sync (0 devices), 250 conflicts with lost edits");
  }
}
