//! What is missing or was merged in a notebook folder, for the sync panel and `oxnote status`. The display text lives
//! here so every frontend shows the same words.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::io;
use std::str::FromStr;
use std::sync::{Arc, Mutex, Weak};

use oxnote_core::hash::sha256;
use oxnote_core::{Asset, AssetId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use crate::op::OrderKey;
use crate::segment::device_of;
use crate::storage::Storage;
use crate::store::{HEADER, SeqSet, Store, StoreError, Warning, asset_path};

/// Stable 128-bit identity of a conflict, derived from its kind, item, field, winner and loser.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConflictId(pub [u8; 16]);

impl ConflictId {
  pub fn of(kind: ConflictKind, item: Uuid, field: Option<&str>, winner: OrderKey, loser: OrderKey) -> Self {
    let field = field.unwrap_or("");
    let mut buf = Vec::with_capacity(1 + 16 + field.len() + 1 + 64);
    let tag = match kind {
      ConflictKind::Overwritten => 1u8,
      ConflictKind::DeleteWon => 2,
      ConflictKind::TextMerged => 3,
      ConflictKind::TextReplaced => 4,
    };
    buf.push(tag);
    buf.extend_from_slice(item.as_bytes());
    buf.extend_from_slice(field.as_bytes());
    buf.push(0xff);
    buf.extend_from_slice(&winner.clock.to_le_bytes());
    buf.extend_from_slice(winner.device.as_bytes());
    buf.extend_from_slice(&winner.seq.to_le_bytes());
    buf.extend_from_slice(&loser.clock.to_le_bytes());
    buf.extend_from_slice(loser.device.as_bytes());
    buf.extend_from_slice(&loser.seq.to_le_bytes());
    let digest = sha256(&buf);
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    Self(out)
  }

  pub fn of_conflict(c: &Conflict) -> Self {
    Self::of(c.kind, c.item, c.field.as_deref(), c.winner, c.loser)
  }

  pub fn to_hex(self) -> String {
    let mut out = String::with_capacity(32);
    for b in self.0 {
      use fmt::Write;
      let _ = write!(&mut out, "{b:02x}");
    }
    out
  }
}

impl fmt::Debug for ConflictId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.to_hex())
  }
}

impl fmt::Display for ConflictId {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.to_hex())
  }
}

impl FromStr for ConflictId {
  type Err = &'static str;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    if s.len() != 32 || !s.is_ascii() {
      return Err("conflict id must be 32 hex chars");
    }
    let mut out = [0u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
      let start = i * 2;
      let hex = s.get(start..start + 2).ok_or("conflict id must be 32 hex chars")?;
      *slot = u8::from_str_radix(hex, 16).map_err(|_| "invalid hex in conflict id")?;
    }
    Ok(Self(out))
  }
}

impl Serialize for ConflictId {
  fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&self.to_hex())
  }
}

impl<'de> Deserialize<'de> for ConflictId {
  fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
    let text = String::deserialize(d)?;
    text.parse().map_err(serde::de::Error::custom)
  }
}

/// Lost conflicts that the user has marked as seen on this device for one notebook.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SeenConflicts {
  #[serde(skip)]
  checked: Arc<Mutex<Option<CheckedLosses>>>,
  ids: BTreeSet<ConflictId>,
}

#[derive(Debug)]
struct CheckedLosses {
  ids: Weak<Vec<ConflictId>>,
  unseen: bool,
}

impl PartialEq for SeenConflicts {
  fn eq(&self, other: &Self) -> bool {
    self.ids == other.ids
  }
}
impl Eq for SeenConflicts {}

impl SeenConflicts {
  pub fn parse_json(json: &str) -> Self {
    serde_json::from_str(json).unwrap_or_default()
  }

  pub fn to_json(&self) -> String {
    serde_json::to_string(self).unwrap_or_else(|_| r#"{"ids":[]}"#.into())
  }

  pub fn contains(&self, id: &ConflictId) -> bool {
    self.ids.contains(id)
  }

  pub fn is_empty(&self) -> bool {
    self.ids.is_empty()
  }

  pub fn len(&self) -> usize {
    self.ids.len()
  }

  pub fn insert(&mut self, id: ConflictId) -> bool {
    self.checked = Default::default();
    self.ids.insert(id)
  }

  /// Freeze the scope of a bulk acknowledgement when the user opens the card or panel.
  pub fn presented(status: &SyncStatus) -> Self {
    Self {
      checked: Default::default(),
      ids: status.lost_ids.iter().copied().collect(),
    }
  }

  pub fn join(&mut self, presented: &Self) -> bool {
    self.checked = Default::default();
    let before = self.ids.len();
    self.ids.extend(presented.ids.iter().copied());
    self.ids.len() > before
  }

  /// Drops stored IDs the notebook no longer reports when `status` has nothing missing or unreadable.
  pub fn prune(&mut self, status: &SyncStatus) {
    if let Some(active) = status.reportable_lost_ids() {
      self.retain_reported(active);
    }
  }

  pub fn retain_reported(&mut self, active: &[ConflictId]) {
    self.checked = Default::default();
    let keep: HashSet<&ConflictId> = active.iter().collect();
    self.ids.retain(|id| keep.contains(id));
  }

  pub fn ids(&self) -> &BTreeSet<ConflictId> {
    &self.ids
  }
}

/// Extra state known only to the host, combined with [`SyncStatus`] by [`SyncState::resolve`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncHost {
  /// Durable local outbox has acknowledged edits that could not reach the folder yet (M24).
  pub on_device: bool,
  /// Committed browser copy with no linked folder (M24).
  pub browser_only: bool,
  /// No durable write destination is available (M24).
  pub no_destination: bool,
  /// Every active lost conflict has already been marked as seen on this device.
  pub lost_seen: bool,
  pub write: WriteState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WriteState {
  #[default]
  Saved,
  Pending,
  Delayed,
  Failed,
  Temporary,
}

impl WriteState {
  pub const DELAY_MS: u32 = 1000;

  pub fn of(temporary: bool, failed: bool, pending_ms: Option<u32>) -> Self {
    match (temporary, failed, pending_ms) {
      (true, _, _) => Self::Temporary,
      (_, true, _) => Self::Failed,
      (_, _, Some(ms)) if ms >= Self::DELAY_MS => Self::Delayed,
      (_, _, Some(_)) => Self::Pending,
      _ => Self::Saved,
    }
  }

  pub fn explains(self, state: SyncState) -> bool {
    self != Self::Saved && matches!(state, SyncState::Waiting | SyncState::InSync)
  }
}

/// Tracks host write facts (unwritten edits, active stroke, write failures, temporary opens) and decides
/// [`WriteState`] and the single deadline timeout (if any) the shell should schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteTracker<E = String> {
  temporary: bool,
  dirty: bool,
  inking_since: Option<u64>,
  pending_since: Option<u64>,
  failure: Option<E>,
}

impl<E> Default for WriteTracker<E> {
  fn default() -> Self {
    Self {
      temporary: false,
      dirty: false,
      inking_since: None,
      pending_since: None,
      failure: None,
    }
  }
}

impl<E> WriteTracker<E> {
  /// Resets state for a newly opened notebook (`temporary`: editable without a folder).
  pub fn open(&mut self, temporary: bool) {
    self.temporary = temporary;
    self.dirty = false;
    self.inking_since = None;
    self.pending_since = None;
    self.failure = None;
  }

  /// Clears state when the notebook closes so no pending timer remains.
  pub fn close(&mut self) {
    self.open(false);
  }

  /// Records whether the notebook currently has unwritten edits. Returns whether [`Self::state`] changed.
  pub fn set_dirty(&mut self, dirty: bool, now_ms: u64) -> bool {
    let before = self.state(now_ms);
    self.dirty = dirty;
    if !dirty {
      self.pending_since = None;
    } else if self.inking_since.is_none() && !self.temporary {
      self.pending_since.get_or_insert(now_ms);
    }
    self.state(now_ms) != before
  }

  /// Records stroke start/end. While a stroke is in progress, the visible delay threshold does not advance and no
  /// timer is requested, yet [`Self::state`] never reports [`WriteState::Saved`].
  pub fn set_inking(&mut self, inking: bool, now_ms: u64) -> bool {
    let before = self.state(now_ms);
    if inking {
      self.inking_since.get_or_insert(now_ms);
    } else if self.inking_since.take().is_some() {
      if self.dirty && !self.temporary {
        self.pending_since.get_or_insert(now_ms);
      } else if !self.dirty {
        self.pending_since = None;
      }
    }
    self.state(now_ms) != before
  }

  /// Records a write that succeeded (`still_dirty`: newer edits arrived while it ran).
  pub fn write_succeeded(&mut self, still_dirty: bool, now_ms: u64) -> bool {
    let before = self.state(now_ms);
    self.failure = None;
    self.dirty = still_dirty;
    if !still_dirty {
      self.pending_since = None;
    } else if self.inking_since.is_none() && !self.temporary {
      self.pending_since.get_or_insert(now_ms);
    }
    self.state(now_ms) != before
  }

  /// Records a failed write (or a write blocked on a missing log) with its reason.
  pub fn write_failed(&mut self, reason: E, still_dirty: bool, now_ms: u64) -> bool {
    let before = self.state(now_ms);
    self.failure = Some(reason);
    self.dirty = still_dirty;
    if still_dirty && self.inking_since.is_none() && !self.temporary {
      self.pending_since.get_or_insert(now_ms);
    }
    self.state(now_ms) != before
  }

  pub fn failure(&self) -> Option<&E> {
    self.failure.as_ref()
  }

  pub fn state(&self, now_ms: u64) -> WriteState {
    if self.temporary {
      return WriteState::Temporary;
    }
    if self.failure.is_some() {
      return WriteState::Failed;
    }
    let at = self.inking_since.unwrap_or(now_ms);
    if let Some(since) = self.pending_since {
      if at.saturating_sub(since) >= u64::from(WriteState::DELAY_MS) {
        WriteState::Delayed
      } else {
        WriteState::Pending
      }
    } else if self.dirty || self.inking_since.is_some() {
      WriteState::Pending
    } else {
      WriteState::Saved
    }
  }

  /// Milliseconds until [`Self::state`] flips from `Pending` to `Delayed`, or `None` when no timer is needed.
  pub fn next_check_ms(&self, now_ms: u64) -> Option<u32> {
    if self.temporary || self.failure.is_some() || self.inking_since.is_some() {
      return None;
    }
    let since = self.pending_since?;
    let elapsed = now_ms.saturating_sub(since);
    (elapsed < u64::from(WriteState::DELAY_MS)).then(|| WriteState::DELAY_MS - elapsed as u32)
  }
}

/// Which icon and explanation the sync control shows. Priority order (first match wins):
/// 1. [`SyncState::ReadOnly`]
/// 2. [`SyncState::Paused`]
/// 3. [`SyncState::OnDevice`]
/// 4. [`SyncState::ReadError`]
/// 5. [`SyncState::LostEdits`]
/// 6. [`SyncState::Waiting`]
/// 7. [`SyncState::BrowserOnly`]
/// 8. [`SyncState::InSync`]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncState {
  ReadOnly,
  Paused,
  OnDevice,
  ReadError,
  LostEdits,
  Waiting,
  BrowserOnly,
  InSync,
}

impl SyncState {
  pub const ALL: [Self; 8] = [
    Self::InSync,
    Self::Waiting,
    Self::OnDevice,
    Self::BrowserOnly,
    Self::LostEdits,
    Self::ReadError,
    Self::Paused,
    Self::ReadOnly,
  ];

  /// Resolves `status` (`None` is an explicit OneNote read-only import) and `host` into one state.
  pub fn resolve(status: Option<&SyncStatus>, host: SyncHost) -> Self {
    let Some(s) = status else {
      return Self::ReadOnly;
    };
    s.state(host)
  }

  /// Stable string key shared with web JS and automation.
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::InSync => "in_sync",
      Self::Waiting => "waiting",
      Self::OnDevice => "on_device",
      Self::BrowserOnly => "browser_only",
      Self::LostEdits => "lost_edits",
      Self::ReadError => "read_error",
      Self::Paused => "paused",
      Self::ReadOnly => "read_only",
    }
  }

  /// Whether Ctrl+S / Cmd+S may confirm with a short press of the sync icon.
  pub const fn allows_save_confirm(self) -> bool {
    !matches!(self, Self::Paused | Self::ReadOnly | Self::OnDevice)
  }
}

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
  /// Stable identities of every active lost conflict (unbounded, not capped at 200).
  #[serde(default, skip_serializing_if = "Vec::is_empty", serialize_with = "serialize_ids")]
  pub lost_ids: Arc<Vec<ConflictId>>,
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

fn serialize_ids<S: Serializer>(ids: &[ConflictId], serializer: S) -> Result<S::Ok, S::Error> {
  ids.serialize(serializer)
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

  /// Active lost IDs safe to prune against when marking conflicts as seen: only when nothing is missing or unreadable.
  pub fn reportable_lost_ids(&self) -> Option<&[ConflictId]> {
    (self.problems() == 0 && (!self.lost_ids.is_empty() || self.lost_edits() == 0)).then_some(self.lost_ids.as_slice())
  }

  /// Active lost conflicts that are not in `seen`. Falls back to [`Self::lost_edits`] if `lost_ids` was not populated.
  pub fn unseen_lost_edits(&self, seen: &SeenConflicts) -> u64 {
    if !self.lost_ids.is_empty() {
      self.lost_ids.iter().filter(|id| !seen.contains(id)).count() as u64
    } else {
      self.lost_edits()
    }
  }

  pub fn has_unseen_lost(&self, seen: &SeenConflicts) -> bool {
    if self.lost_ids.is_empty() {
      return self.lost_edits() > 0;
    }
    let mut checked = seen.checked.lock().unwrap();
    if let Some(last) = &*checked
      && std::ptr::eq(last.ids.as_ptr(), Arc::as_ptr(&self.lost_ids))
    {
      return last.unseen;
    }
    let unseen = self.lost_ids.iter().any(|id| !seen.contains(id));
    *checked = Some(CheckedLosses {
      ids: Arc::downgrade(&self.lost_ids),
      unseen,
    });
    unseen
  }

  /// Whether any file, asset or device log cannot be safely read or applied.
  pub fn has_read_error(&self) -> bool {
    !self.unreadable.is_empty()
      || self
        .missing_assets
        .iter()
        .any(|a| matches!(a.problem, AssetProblem::Unreadable(_)))
      || self
        .devices
        .iter()
        .any(|d| !d.broken.is_empty() || !d.skipped.is_empty() || !d.clashes.is_empty())
  }

  /// Whether any log range, placeholder, torn segment or asset is still waiting to arrive.
  pub fn is_waiting(&self) -> bool {
    self
      .devices
      .iter()
      .any(|d| !d.placeholders.is_empty() || !d.torn.is_empty() || !d.missing.is_empty())
      || self.missing_assets.iter().any(|a| {
        matches!(
          a.problem,
          AssetProblem::Absent | AssetProblem::Placeholder | AssetProblem::Incomplete { .. }
        )
      })
  }

  /// Resolves this store's status together with `host` into one [`SyncState`].
  pub fn state(&self, host: SyncHost) -> SyncState {
    if !self.writable || host.no_destination {
      SyncState::Paused
    } else if host.on_device {
      SyncState::OnDevice
    } else if self.has_read_error() {
      SyncState::ReadError
    } else if self.lost_edits() > 0 && !host.lost_seen {
      SyncState::LostEdits
    } else if self.is_waiting()
      || matches!(
        host.write,
        WriteState::Delayed | WriteState::Temporary | WriteState::Failed
      )
    {
      SyncState::Waiting
    } else if host.browser_only {
      SyncState::BrowserOnly
    } else {
      SyncState::InSync
    }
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
    self.sync_report(true)
  }

  /// Omit the list of conflicts when only the indicator is visible.
  pub fn sync_report(&self, details: bool) -> SyncStatus {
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

    let (conflicts, merged_count, conflict_count) = if details {
      self.conflicts.list()
    } else {
      (Vec::new(), self.conflicts.merged_count(), self.conflicts.total())
    };
    let lost_ids = self.conflicts.lost_ids();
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
      lost_ids,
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
      lost_ids: Default::default(),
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

  fn clean_status() -> SyncStatus {
    SyncStatus {
      devices: vec![DeviceStatus {
        device: Uuid::from_u128(1),
        this_device: true,
        ops: 1,
        last_seq: Some(1),
        last_clock: Some(1),
        last_time_ms: Some(0),
        missing: Vec::new(),
        placeholders: Vec::new(),
        torn: Vec::new(),
        broken: Vec::new(),
        skipped: Vec::new(),
        clashes: Vec::new(),
      }],
      missing_assets: Vec::new(),
      unreadable: Vec::new(),
      conflicts: Vec::new(),
      conflict_count: 0,
      merged_count: 0,
      lost_ids: Default::default(),
      warnings: Vec::new(),
      writable: true,
    }
  }

  #[test]
  fn unsaved_priority_and_delay() {
    let host = |write| SyncHost {
      write,
      ..Default::default()
    };
    let mut s = clean_status();
    assert_eq!(WriteState::of(false, false, Some(999)), WriteState::Pending);
    assert_eq!(WriteState::of(false, false, Some(1000)), WriteState::Delayed);
    for write in [WriteState::Delayed, WriteState::Failed, WriteState::Temporary] {
      assert_eq!(s.state(host(write)), SyncState::Waiting);
    }
    s.conflict_count = 1;
    assert_eq!(s.state(host(WriteState::Failed)), SyncState::LostEdits);
    s.writable = false;
    assert_eq!(s.state(host(WriteState::Temporary)), SyncState::Paused);
  }

  #[test]
  fn write_tracker_covers_strokes_saves_timers_failures_and_close() {
    let mut w = WriteTracker::default();
    assert_eq!(w.state(0), WriteState::Saved);
    assert_eq!(w.next_check_ms(0), None);

    // 1. Cancelled second stroke after a save must not strand pending_since.
    w.set_dirty(true, 100);
    assert_eq!(w.state(100), WriteState::Pending);
    assert_eq!(w.next_check_ms(100), Some(1000));
    w.set_inking(true, 200);
    assert_eq!(w.next_check_ms(200), None);
    w.write_succeeded(false, 250);
    assert_eq!(w.state(250), WriteState::Pending, "never Saved while inking");
    w.set_dirty(false, 300);
    w.set_inking(false, 300);
    assert_eq!(w.state(300), WriteState::Saved);
    assert_eq!(w.next_check_ms(300), None);

    // 2. Stroke begun during a save from clean state never reports Saved while inking.
    w.set_inking(true, 400);
    w.write_succeeded(false, 450);
    assert_eq!(w.state(450), WriteState::Pending);
    assert_eq!(w.next_check_ms(450), None);
    w.set_dirty(true, 500);
    w.set_inking(false, 500);
    assert_eq!(w.state(500), WriteState::Pending);
    assert_eq!(w.next_check_ms(500), Some(1000));

    // 3. Early timer re-arms for remaining delay, then flips at DELAY_MS with no further timer.
    assert_eq!(w.state(1499), WriteState::Pending);
    assert_eq!(w.next_check_ms(1499), Some(1));
    assert_eq!(w.state(1500), WriteState::Delayed);
    assert_eq!(w.next_check_ms(1500), None);

    // 4. Write that still waits on a missing log records failure and never clears to Saved.
    w.write_failed("waiting for another device's log".into(), true, 1600);
    assert_eq!(w.state(1600), WriteState::Failed);
    assert_eq!(
      w.failure().map(String::as_str),
      Some("waiting for another device's log")
    );
    assert_eq!(w.next_check_ms(1600), None);
    w.write_succeeded(false, 1700);
    assert_eq!(w.state(1700), WriteState::Saved);
    assert_eq!(w.failure(), None);

    // 5. Failed text box on Ctrl+S switches immediately to Failed (< 1 s) and clears on success.
    w.set_dirty(true, 2000);
    assert_eq!(w.state(2050), WriteState::Pending);
    w.write_failed("disk full".into(), true, 2100);
    assert_eq!(w.state(2100), WriteState::Failed);
    assert_eq!(w.failure().map(String::as_str), Some("disk full"));
    w.write_succeeded(false, 2200);
    assert_eq!(w.state(2200), WriteState::Saved);

    // 6. Visible delay does not flip mid-stroke, then flips immediately on lift.
    w.set_dirty(true, 3000);
    w.set_inking(true, 3500);
    assert_eq!(w.state(4500), WriteState::Pending, "icon stays put during stroke");
    assert_eq!(w.next_check_ms(4500), None);
    w.set_inking(false, 4500);
    assert_eq!(w.state(4500), WriteState::Delayed);
    assert_eq!(w.next_check_ms(4500), None);

    // 7. Closing the notebook resets state and cancels any pending timeout.
    w.set_dirty(true, 5000);
    w.close();
    assert_eq!(w.state(6500), WriteState::Saved);
    assert_eq!(w.next_check_ms(5000), None);

    // 8. Temporary notebook (no folder) reports Temporary with zero timers.
    w.open(true);
    assert_eq!(w.state(7000), WriteState::Temporary);
    assert_eq!(w.next_check_ms(7000), None);
  }

  #[test]
  fn sync_state_every_row_and_priority_pairs() {
    let default_host = SyncHost::default();
    // 1. ReadOnly wins over every host flag
    assert_eq!(
      SyncState::resolve(
        None,
        SyncHost {
          on_device: true,
          browser_only: true,
          no_destination: true,
          lost_seen: false,
          write: WriteState::Saved,
        }
      ),
      SyncState::ReadOnly
    );

    // 8. InSync when clean (even with merged typing conflicts)
    let mut clean = clean_status();
    assert_eq!(SyncState::resolve(Some(&clean), default_host), SyncState::InSync);
    clean.conflict_count = 5;
    clean.merged_count = 5;
    assert_eq!(SyncState::resolve(Some(&clean), default_host), SyncState::InSync);

    // 7. BrowserOnly
    let browser_host = SyncHost {
      browser_only: true,
      ..default_host
    };
    assert_eq!(SyncState::resolve(Some(&clean), browser_host), SyncState::BrowserOnly);

    // 6. Waiting (each cause: missing, placeholder, torn, absent/placeholder/incomplete asset)
    for mutate in [
      (|s: &mut SyncStatus| s.devices[0].missing.push((2, 3))) as fn(&mut SyncStatus),
      |s| s.devices[0].placeholders.push("log/a/00000001.jsonl".into()),
      |s| s.devices[0].torn.push("log/a/00000001.jsonl".into()),
      |s| {
        s.missing_assets.push(MissingAsset {
          asset: AssetId::new(),
          path: "assets/00/aa".into(),
          problem: AssetProblem::Absent,
        })
      },
      |s| {
        s.missing_assets.push(MissingAsset {
          asset: AssetId::new(),
          path: "assets/00/bb".into(),
          problem: AssetProblem::Placeholder,
        })
      },
      |s| {
        s.missing_assets.push(MissingAsset {
          asset: AssetId::new(),
          path: "assets/00/cc".into(),
          problem: AssetProblem::Incomplete { have: 10, want: 20 },
        })
      },
    ] {
      let mut s = clean_status();
      mutate(&mut s);
      assert_eq!(SyncState::resolve(Some(&s), default_host), SyncState::Waiting);
      // Waiting beats BrowserOnly
      assert_eq!(SyncState::resolve(Some(&s), browser_host), SyncState::Waiting);
    }

    // 5. LostEdits beats Waiting and BrowserOnly; clears when lost_seen is true
    let mut lost_and_waiting = clean_status();
    lost_and_waiting.devices[0].missing.push((2, 2));
    lost_and_waiting.conflict_count = 3;
    lost_and_waiting.merged_count = 2;
    assert_eq!(
      SyncState::resolve(Some(&lost_and_waiting), browser_host),
      SyncState::LostEdits
    );
    assert_eq!(
      SyncState::resolve(
        Some(&lost_and_waiting),
        SyncHost {
          lost_seen: true,
          ..browser_host
        }
      ),
      SyncState::Waiting
    );

    // 4. ReadError (each cause: unreadable, unreadable asset, broken, skipped, clashes) beats LostEdits and Waiting
    for mutate in [
      (|s: &mut SyncStatus| {
        s.unreadable.push(Unreadable {
          path: "log/a/00000001.jsonl".into(),
          error: "denied".into(),
        })
      }) as fn(&mut SyncStatus),
      |s| {
        s.missing_assets.push(MissingAsset {
          asset: AssetId::new(),
          path: "assets/00/dd".into(),
          problem: AssetProblem::Unreadable("denied".into()),
        })
      },
      |s| s.devices[0].broken.push(("log/a/00000001.jsonl".into(), 4)),
      |s| s.devices[0].skipped.push((5, 6)),
      |s| s.devices[0].clashes.push((1, 2)),
    ] {
      let mut s = lost_and_waiting.clone();
      mutate(&mut s);
      assert_eq!(SyncState::resolve(Some(&s), browser_host), SyncState::ReadError);
    }

    // 3. OnDevice beats ReadError and LostEdits
    let mut read_err = lost_and_waiting.clone();
    read_err.unreadable.push(Unreadable {
      path: "log/x".into(),
      error: "denied".into(),
    });
    assert_eq!(
      SyncState::resolve(
        Some(&read_err),
        SyncHost {
          on_device: true,
          ..browser_host
        }
      ),
      SyncState::OnDevice
    );

    // 2. Paused (!writable or no_destination) beats OnDevice and ReadError
    assert_eq!(
      SyncState::resolve(
        Some(&read_err),
        SyncHost {
          on_device: true,
          no_destination: true,
          ..browser_host
        }
      ),
      SyncState::Paused
    );
    let mut paused = read_err;
    paused.writable = false;
    assert_eq!(
      SyncState::resolve(
        Some(&paused),
        SyncHost {
          on_device: true,
          ..browser_host
        }
      ),
      SyncState::Paused
    );

    // Save confirm rule
    assert!(!SyncState::Paused.allows_save_confirm());
    assert!(!SyncState::ReadOnly.allows_save_confirm());
    assert!(!SyncState::OnDevice.allows_save_confirm());
    for s in [
      SyncState::InSync,
      SyncState::Waiting,
      SyncState::BrowserOnly,
      SyncState::LostEdits,
      SyncState::ReadError,
    ] {
      assert!(s.allows_save_confirm(), "{s:?}");
    }
  }

  #[test]
  fn seen_conflicts_track_identity_not_count() {
    let key = |d: u128, seq: u64| OrderKey {
      clock: seq,
      device: Uuid::from_u128(d),
      seq,
    };
    let id_a = ConflictId::of(
      ConflictKind::Overwritten,
      Uuid::from_u128(10),
      Some("title"),
      key(1, 2),
      key(2, 1),
    );
    let id_b = ConflictId::of(
      ConflictKind::Overwritten,
      Uuid::from_u128(11),
      Some("title"),
      key(1, 3),
      key(2, 2),
    );
    assert_ne!(id_a, id_b);
    assert_eq!(id_a.to_hex().parse::<ConflictId>().unwrap(), id_a);

    let mut status = clean_status();
    status.conflict_count = 1;
    status.lost_ids = vec![id_a].into();
    let mut seen = SeenConflicts::default();
    assert!(status.has_unseen_lost(&seen));
    assert!(seen.join(&SeenConflicts::presented(&status)));
    assert!(!seen.join(&SeenConflicts::presented(&status)));
    assert!(!status.has_unseen_lost(&seen));

    // Pruning drops inactive IDs only when nothing is missing or unreadable; an active unseen ID is never hidden.
    let mut status_with_b = status.clone();
    status_with_b.lost_ids = vec![id_b].into();
    let mut with_missing = status_with_b.clone();
    with_missing.unreadable.push(Unreadable {
      path: "log/x".into(),
      error: "offline".into(),
    });
    let mut kept = seen.clone();
    kept.prune(&with_missing);
    assert!(kept.contains(&id_a), "incomplete notebook keeps old seen IDs");
    assert!(with_missing.has_unseen_lost(&kept), "unseen id_b stays lit");

    let mut pruned = seen.clone();
    pruned.prune(&status_with_b);
    assert!(!pruned.contains(&id_a), "complete notebook drops unreported IDs");
    assert!(status_with_b.has_unseen_lost(&pruned), "unseen id_b stays lit");

    // Round-trip through JSON (no reader for older array format)
    assert!(SeenConflicts::parse_json(&format!(r#"["{}"]"#, id_a.to_hex())).is_empty());
    let seen = SeenConflicts::parse_json(&seen.to_json());
    assert!(!status.has_unseen_lost(&seen));

    // Same count (1), different conflict identity: unseen again
    status.lost_ids = vec![id_b].into();
    assert!(status.has_unseen_lost(&seen));

    // Seen {A, B}, then A withdrawn leaving {B}: stays seen
    let mut seen = seen;
    seen.join(&SeenConflicts::presented(&status));
    assert!(!status.has_unseen_lost(&seen));
  }
}
