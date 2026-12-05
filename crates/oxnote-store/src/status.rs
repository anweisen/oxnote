//! What is missing or was merged in a notebook folder, for the sync panel and `oxnote status`. The display text lives
//! here so every frontend shows the same words.

use std::collections::BTreeMap;
use std::io;

use oxnote_core::AssetId;
use serde::Serialize;
use uuid::Uuid;

use crate::op::OrderKey;
use crate::storage::Storage;
use crate::store::{Store, Warning, asset_path};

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
  pub warnings: Vec<Warning>,
  /// [`Store::writable`]: false while this device's own log cannot be read.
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
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Conflict {
  pub kind: ConflictKind,
  pub item: Uuid,
  pub field: Option<String>,
  pub winner: OrderKey,
  pub loser: OrderKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
  Overwritten,
  DeleteWon,
  TextMerged,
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

/// `log/<device>/...` -> the device.
fn device_of(path: &str) -> Option<Uuid> {
  let mut parts = path.split('/');
  (parts.next() == Some("log")).then_some(())?;
  Uuid::parse_str(parts.next()?).ok()
}

impl SyncStatus {
  /// Missing assets, unreadable files, placeholders, sequence gaps, torn and broken segments, and paused edits.
  pub fn problems(&self) -> usize {
    let per_device: usize = self
      .devices
      .iter()
      .map(|d| d.missing.len() + d.placeholders.len() + d.torn.len() + d.broken.len())
      .sum();
    self.missing_assets.len() + self.unreadable.len() + per_device + usize::from(!self.writable)
  }

  /// `in sync (2 devices)`, `1 sync problem` or `3 sync problems`, plus `, M merged` with conflicts.
  pub fn summary(&self) -> String {
    let mut out = match self.problems() {
      0 if self.devices.len() == 1 => "in sync (1 device)".to_string(),
      0 => format!("in sync ({} devices)", self.devices.len()),
      1 => "1 sync problem".to_string(),
      n => format!("{n} sync problems"),
    };
    if self.conflict_count > 0 {
      out.push_str(&format!(", {} merged", self.conflict_count));
    }
    out
  }

  /// One line per device, then one per problem.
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
        (n, Some(s)) => format!("{name}: {n} ops, last seq {s}"),
      };
      push(Level::Ok, text);
    }
    if !self.writable {
      push(Level::Problem, "edits paused: this device's log cannot be read".into());
    }
    for d in &self.devices {
      for (a, b) in &d.missing {
        push(
          Level::Problem,
          format!("device {}: operations {a} to {b} missing", short(d.device)),
        );
      }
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
    for u in &self.unreadable {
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
    out
  }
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
  })
}

impl<S: Storage, C: Storage> Store<S, C> {
  /// Per-device progress and everything missing, incomplete or unreadable right now. Cheap: assets are checked by
  /// length only, never hashed.
  pub fn sync_status(&self) -> SyncStatus {
    let mut devices: BTreeMap<Uuid, DeviceStatus> = BTreeMap::new();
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
    for path in &self.placeholders {
      if let Some(device) = device_of(path) {
        device_entry(&mut devices, device, this).placeholders.push(path.clone());
      }
    }
    for (path, seg) in &self.segments {
      let Some(device) = device_of(path) else { continue };
      if let Some(line) = seg.broken_line() {
        device_entry(&mut devices, device, this)
          .broken
          .push((path.clone(), line));
      } else if seg.torn {
        device_entry(&mut devices, device, this).torn.push(path.clone());
      }
    }
    let mut devices: Vec<DeviceStatus> = devices.into_values().collect();
    devices.sort_by_key(|d| !d.this_device);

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
        .collect(),
      conflicts: Vec::new(),
      conflict_count: 0,
      warnings: self.warnings(),
      writable: self.writable(),
    }
  }

  fn missing_assets(&self) -> Vec<MissingAsset> {
    let mut out = Vec::new();
    for asset in self.state.assets.values() {
      let path = asset_path(&asset.hash);
      let problem = match self.storage.len(&path) {
        Ok(Some(have)) if have == asset.size => continue,
        Ok(Some(have)) => AssetProblem::Incomplete { have, want: asset.size },
        Ok(None) => self.absent_or_placeholder(&path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => self.absent_or_placeholder(&path),
        Err(e) => AssetProblem::Unreadable(e.to_string()),
      };
      out.push(MissingAsset {
        asset: asset.id,
        path,
        problem,
      });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
  }

  fn absent_or_placeholder(&self, path: &str) -> AssetProblem {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    match self.storage.len(&format!("{dir}/.{name}.icloud")) {
      Ok(Some(_)) => AssetProblem::Placeholder,
      _ => AssetProblem::Absent,
    }
  }
}
