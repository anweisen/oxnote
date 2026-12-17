#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::io;

use oxnote_core::{AssetId, AssetSource, ContentHash, Notebook, NotebookId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::conflict::ConflictTracker;
use crate::op::{Envelope, Op, OrderKey};
use crate::segment::parse_segment;
use crate::state::State;
use crate::storage::{MemoryStorage, Storage};

/// Version of the folder layout in `oxnote.json`.
pub const FOLDER_FORMAT: u32 = 1;
/// Version of the snapshot cache, apart from the folder format: bumped when ops or fields are added that an older
/// reader skipped while building its snapshot, so such snapshots are rebuilt from the logs (2: page backgrounds, M9;
/// 3: stroke fit-to-curve, M15).
pub const SNAPSHOT_FORMAT: u32 = 3;
/// A device starts a new log segment once its current one reaches this size.
pub const DEFAULT_SEGMENT_LIMIT: u64 = 4 * 1024 * 1024;
const HEADER: &str = "oxnote.json";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
  #[error("{path}: {source}")]
  Io {
    path: String,
    #[source]
    source: io::Error,
  },
  #[error("not an oxnote notebook folder (no oxnote.json)")]
  NotANotebook,
  #[error("oxnote.json: {0}")]
  BadHeader(String),
  #[error("notebook folder format {0} is not supported")]
  UnsupportedFormat(u32),
  #[error("there already is a notebook here")]
  AlreadyExists,
  #[error("operation cannot be stored: {0}")]
  InvalidOp(String),
  #[error("this device's log cannot be read right now, edits are paused until it can")]
  OwnLogUnreadable,
  #[error(transparent)]
  Json(#[from] serde_json::Error),
}

fn io_err(path: &str) -> impl FnOnce(io::Error) -> StoreError + '_ {
  move |source| StoreError::Io {
    path: path.to_string(),
    source,
  }
}

/// Something in the folder that was skipped or is incomplete; the rest of the notebook still loads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Warning {
  pub path: String,
  pub message: String,
}

impl fmt::Display for Warning {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}: {}", self.path, self.message)
  }
}

#[derive(Serialize, Deserialize)]
struct Header {
  format: u32,
  notebook: NotebookId,
}

/// Sequence numbers seen from one device, as sorted inclusive ranges.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SeqSet(Vec<(u64, u64)>);

impl SeqSet {
  pub fn contains(&self, seq: u64) -> bool {
    let i = self.0.partition_point(|r| r.1 < seq);
    self.0.get(i).is_some_and(|r| r.0 <= seq)
  }

  /// Adds `seq`; false if it was present.
  #[expect(
    clippy::indexing_slicing,
    reason = "joins_prev implies an element at i - 1, joins_next one at i"
  )]
  pub fn insert(&mut self, seq: u64) -> bool {
    let i = self.0.partition_point(|r| r.1 < seq);
    if self.0.get(i).is_some_and(|r| r.0 <= seq) {
      return false;
    }
    let joins_prev = i > 0 && self.0[i - 1].1 + 1 == seq;
    let joins_next = self.0.get(i).is_some_and(|r| r.0 == seq + 1);
    match (joins_prev, joins_next) {
      (true, true) => {
        self.0[i - 1].1 = self.0[i].1;
        self.0.remove(i);
      }
      (true, false) => self.0[i - 1].1 = seq,
      (false, true) => self.0[i].0 = seq,
      (false, false) => self.0.insert(i, (seq, seq)),
    }
    true
  }

  /// Number of sequence numbers in the set.
  pub fn count(&self) -> u64 {
    self.0.iter().map(|r| r.1 - r.0 + 1).sum()
  }

  pub fn max(&self) -> Option<u64> {
    self.0.last().map(|r| r.1)
  }

  /// Missing ranges between 1 and the highest seq.
  pub fn gaps(&self) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut next = 1;
    for &(a, b) in &self.0 {
      if a > next {
        out.push((next, a - 1));
      }
      next = b.saturating_add(1);
    }
    out
  }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct SegmentRead {
  offset: u64,
  lines: usize,
  #[serde(skip)]
  pub(crate) torn: bool,
  /// `line <n>: <error>`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub(crate) broken: Option<String>,
  /// Snapshots only: hash of the last [`TAIL_BYTES`] bytes before `offset`, so a different copy of the notebook whose
  /// segment is at least as long (the same notebook imported again) does not pass for the one the snapshot read.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  tail: Option<String>,
}

const TAIL_BYTES: u64 = 256;

/// Hex hash of the bytes of `path` in `[offset - TAIL_BYTES, offset)`; `None` if the file is missing or shorter.
fn segment_tail<S: Storage>(storage: &S, path: &str, offset: u64) -> io::Result<Option<String>> {
  let start = offset.saturating_sub(TAIL_BYTES);
  let Some(bytes) = storage.read_from(path, start)? else {
    return Ok(None);
  };
  let n = (offset - start) as usize;
  Ok(bytes.get(..n).map(|b| ContentHash::of(b).hex()))
}

impl SegmentRead {
  /// The 1-based line a broken segment stops being readable at.
  pub(crate) fn broken_line(&self) -> Option<u64> {
    let rest = self.broken.as_deref()?.strip_prefix("line ")?;
    rest.split(':').next()?.parse().ok()
  }
}

/// The envelope with the highest seq read from one device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Latest {
  pub(crate) seq: u64,
  pub(crate) clock: u64,
  pub(crate) time: i64,
}

#[derive(Deserialize)]
struct Snapshot {
  format: u32,
  notebook: NotebookId,
  last: Option<OrderKey>,
  clock: u64,
  applied: BTreeMap<Uuid, SeqSet>,
  segments: BTreeMap<String, SegmentRead>,
  #[serde(default)]
  latest: BTreeMap<Uuid, Latest>,
  #[serde(default)]
  conflicts: ConflictTracker,
  state: State,
}

#[derive(Serialize)]
struct SnapshotRef<'a> {
  format: u32,
  notebook: NotebookId,
  last: Option<OrderKey>,
  clock: u64,
  applied: &'a BTreeMap<Uuid, SeqSet>,
  segments: &'a BTreeMap<String, SegmentRead>,
  latest: &'a BTreeMap<Uuid, Latest>,
  conflicts: &'a ConflictTracker,
  state: &'a State,
}

fn segment_path(device: Uuid, n: u32) -> String {
  format!("log/{device}/{n:08}.jsonl")
}

fn segment_number(name: &str) -> Option<u32> {
  let digits = name.strip_suffix(".jsonl")?;
  (digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_digit()))
    .then(|| digits.parse().ok())
    .flatten()
}

/// For an iCloud placeholder `.<name>.icloud` of a segment or asset in `dir`, the path the real file would have.
pub(crate) fn placeholder_target(dir: &str, name: &str) -> Option<String> {
  let real = name.strip_prefix('.')?.strip_suffix(".icloud")?;
  let asset = real.len() == 64 && real.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
  (asset || segment_number(real).is_some()).then(|| format!("{dir}/{real}"))
}

/// `assets/<first two hex digits>/<64 hex digits>`.
pub fn asset_path(hash: &ContentHash) -> String {
  let hex = hash.hex();
  format!("assets/{}/{hex}", &hex[..2])
}

/// The id of the notebook in a folder, from its `oxnote.json` (e.g. to find its snapshot cache before opening).
pub fn notebook_id_in<S: Storage>(storage: &S) -> Result<NotebookId, StoreError> {
  let bytes = storage
    .read(HEADER)
    .map_err(io_err(HEADER))?
    .ok_or(StoreError::NotANotebook)?;
  let header: Header = serde_json::from_slice(&bytes).map_err(|e| StoreError::BadHeader(e.to_string()))?;
  if header.format != FOLDER_FORMAT {
    return Err(StoreError::UnsupportedFormat(header.format));
  }
  Ok(header.notebook)
}

/// A notebook folder opened by one device. See `docs/superpowers/specs/2026-12-04-m2-store-design.md`.
///
/// `C` is the optional snapshot cache: a local, unsynced place such as a cache directory (snapshots never go into
/// the notebook folder, where every device would sync every other device's copy).
pub struct Store<S: Storage, C: Storage = MemoryStorage> {
  pub(crate) storage: S,
  cache: Option<C>,
  pub(crate) device: Uuid,
  notebook: NotebookId,
  pub(crate) state: State,
  last: Option<OrderKey>,
  clock: u64,
  pub(crate) applied: BTreeMap<Uuid, SeqSet>,
  pub(crate) segments: BTreeMap<String, SegmentRead>,
  pub(crate) latest: BTreeMap<Uuid, Latest>,
  pub(crate) conflicts: ConflictTracker,
  own_segment: u32,
  own_size: u64,
  next_seq: u64,
  segment_limit: u64,
  events: Vec<Warning>,
  pub(crate) unreadable: BTreeMap<String, String>,
  pub(crate) placeholders: BTreeSet<String>,
}

/// An op read or written, with the `seen` of its envelope; `None` for an op that was skipped.
type NewOp = (OrderKey, Option<BTreeMap<Uuid, u64>>, Option<Op>);

impl<S: Storage> Store<S> {
  /// Start a new, empty notebook in `storage`. Fails if it already holds one. Add a snapshot cache with
  /// [`Store::with_cache`].
  pub fn create(mut storage: S, notebook: NotebookId, device: Uuid) -> Result<Self, StoreError> {
    let header = serde_json::to_vec(&Header {
      format: FOLDER_FORMAT,
      notebook,
    })?;
    storage.create_new(HEADER, &header).map_err(|e| match e.kind() {
      io::ErrorKind::AlreadyExists => StoreError::AlreadyExists,
      _ => io_err(HEADER)(e),
    })?;
    Ok(Self::empty(storage, None, notebook, device))
  }

  /// Open an existing notebook as `device` (the device whose log new operations go to) by replaying every log.
  pub fn open(storage: S, device: Uuid) -> Result<Self, StoreError> {
    Self::open_inner(storage, None, device)
  }
}

impl<S: Storage, C: Storage> Store<S, C> {
  /// [`Store::open`] with a snapshot cache: starts from a usable snapshot in `cache` (this device's first) and
  /// applies what came after it.
  pub fn open_with_cache(storage: S, cache: C, device: Uuid) -> Result<Self, StoreError> {
    Self::open_inner(storage, Some(cache), device)
  }

  fn open_inner(storage: S, cache: Option<C>, device: Uuid) -> Result<Self, StoreError> {
    let notebook = notebook_id_in(&storage)?;
    let mut store = Self::empty(storage, cache, notebook, device);
    let from_snapshot = store.load_snapshot()?;
    let new = store.read_new()?;
    if from_snapshot && new.iter().any(|(k, _, _)| store.last.is_some_and(|last| *k <= last)) {
      store.replay_all()?;
    } else {
      store.apply_sorted(new);
    }
    store.init_own_log()?;
    Ok(store)
  }

  /// Use `cache` for snapshots from now on (e.g. right after [`Store::create`]).
  pub fn with_cache<C2: Storage>(self, cache: C2) -> Store<S, C2> {
    Store {
      storage: self.storage,
      cache: Some(cache),
      device: self.device,
      notebook: self.notebook,
      state: self.state,
      last: self.last,
      clock: self.clock,
      applied: self.applied,
      segments: self.segments,
      latest: self.latest,
      conflicts: self.conflicts,
      own_segment: self.own_segment,
      own_size: self.own_size,
      next_seq: self.next_seq,
      segment_limit: self.segment_limit,
      events: self.events,
      unreadable: self.unreadable,
      placeholders: self.placeholders,
    }
  }

  pub fn cache(&self) -> Option<&C> {
    self.cache.as_ref()
  }

  pub fn cache_mut(&mut self) -> Option<&mut C> {
    self.cache.as_mut()
  }

  fn empty(storage: S, cache: Option<C>, notebook: NotebookId, device: Uuid) -> Self {
    Self {
      storage,
      cache,
      device,
      notebook,
      state: State::default(),
      last: None,
      clock: 0,
      applied: BTreeMap::new(),
      segments: BTreeMap::new(),
      latest: BTreeMap::new(),
      conflicts: ConflictTracker::new(notebook.0),
      own_segment: 0,
      own_size: 0,
      next_seq: 1,
      segment_limit: DEFAULT_SEGMENT_LIMIT,
      events: Vec::new(),
      unreadable: BTreeMap::new(),
      placeholders: BTreeSet::new(),
    }
  }

  /// Segment size limit in bytes (tests use small ones).
  pub fn set_segment_limit(&mut self, bytes: u64) {
    self.segment_limit = bytes.max(1);
  }

  pub fn device(&self) -> Uuid {
    self.device
  }

  pub fn notebook_id(&self) -> NotebookId {
    self.notebook
  }

  pub fn storage(&self) -> &S {
    &self.storage
  }

  pub fn storage_mut(&mut self) -> &mut S {
    &mut self.storage
  }

  pub fn into_storage(self) -> S {
    self.storage
  }

  /// The replay state (items with order keys and tombstones).
  pub fn state(&self) -> &State {
    &self.state
  }

  /// Order key of a group, section, page or block, for computing a neighbour's key with [`crate::key_between`].
  pub fn pos(&self, id: Uuid) -> Option<&str> {
    self.state.pos(id)
  }

  /// The notebook as of all operations applied so far.
  pub fn notebook(&self) -> Notebook {
    self.state.materialize(self.notebook)
  }

  /// Number of operations applied (including skipped unknown ones).
  pub fn op_count(&self) -> u64 {
    self.applied.values().map(SeqSet::count).sum()
  }

  /// Everything currently skipped or incomplete: torn tails, broken segments, missing sequence ranges, plus
  /// one-off events such as an unusable snapshot.
  pub fn warnings(&self) -> Vec<Warning> {
    let mut out = self.events.clone();
    for (path, seg) in &self.segments {
      if let Some(b) = &seg.broken {
        out.push(Warning {
          path: path.clone(),
          message: format!("unreadable, rest of the segment skipped: {b}"),
        });
      } else if seg.torn {
        out.push(Warning {
          path: path.clone(),
          message: "last line incomplete (still syncing?)".into(),
        });
      }
    }
    for (device, seqs) in &self.applied {
      for (a, b) in seqs.gaps() {
        out.push(Warning {
          path: format!("log/{device}"),
          message: format!("operations {a} to {b} missing (segment not synced yet?)"),
        });
      }
    }
    for (path, error) in &self.unreadable {
      out.push(Warning {
        path: path.clone(),
        message: format!("{error}, will retry"),
      });
    }
    for path in &self.placeholders {
      out.push(Warning {
        path: path.clone(),
        message: "not downloaded yet (cloud placeholder)".into(),
      });
    }
    out
  }

  /// Record local edits: assigns sequence numbers and clocks, appends them to this device's log, applies them.
  /// Ink is canonicalized first ([`Op::canonicalize_ink`]): the store keeps points on a fixed grid.
  pub fn apply(&mut self, ops: Vec<Op>, now_ms: i64) -> Result<(), StoreError> {
    if !self.writable() {
      return Err(StoreError::OwnLogUnreadable);
    }
    let mut buf = Vec::new();
    let mut pending: Vec<NewOp> = Vec::new();
    let frontier: BTreeMap<Uuid, u64> = self
      .applied
      .iter()
      .filter(|(d, _)| **d != self.device)
      .filter_map(|(d, seqs)| Some((*d, seqs.max()?)))
      .collect();
    let mut seen = (self.conflicts.last_seen_of(self.device) != Some(&frontier)).then_some(frontier);
    for mut op in ops {
      op.canonicalize_ink();
      let key = OrderKey {
        clock: self.clock + 1,
        device: self.device,
        seq: self.next_seq,
      };
      let env = Envelope {
        seq: key.seq,
        clock: key.clock,
        time: now_ms,
        seen: seen.take(),
        op,
      };
      let mut line = serde_json::to_vec(&env)?;
      check_round_trip(&line, &env)?;
      line.push(b'\n');
      if !buf.is_empty() && self.own_size + buf.len() as u64 >= self.segment_limit {
        self.flush(&mut buf, &mut pending)?;
      }
      if buf.is_empty() && self.own_size >= self.segment_limit {
        self.own_segment += 1;
        self.own_size = 0;
      }
      buf.extend_from_slice(&line);
      self.clock = key.clock;
      self.next_seq += 1;
      pending.push((key, env.seen, Some(env.op)));
      self.note_latest(key.device, key.seq, key.clock, now_ms);
    }
    self.flush(&mut buf, &mut pending)
  }

  fn note_latest(&mut self, device: Uuid, seq: u64, clock: u64, time: i64) {
    let latest = self.latest.entry(device).or_insert(Latest { seq, clock, time });
    if seq >= latest.seq {
      *latest = Latest { seq, clock, time };
    }
  }

  fn flush(&mut self, buf: &mut Vec<u8>, pending: &mut Vec<NewOp>) -> Result<(), StoreError> {
    if buf.is_empty() {
      return Ok(());
    }
    let path = segment_path(self.device, self.own_segment);
    self.storage.append(&path, buf).map_err(io_err(&path))?;
    self.own_size += buf.len() as u64;
    let seg = self.segments.entry(path).or_default();
    seg.offset += buf.len() as u64;
    seg.lines += pending.len();
    buf.clear();
    self.apply_sorted(std::mem::take(pending));
    Ok(())
  }

  /// Read what other devices wrote since the last read. Returns the number of new operations. Incremental while
  /// they all sort after what is applied, a full replay otherwise.
  pub fn refresh(&mut self) -> Result<usize, StoreError> {
    let was_writable = self.writable();
    let new = self.read_new()?;
    let n = new.len();
    if new.iter().any(|(k, _, _)| self.last.is_some_and(|last| *k <= last)) {
      self.replay_all()?;
    } else {
      self.apply_sorted(new);
    }
    if !was_writable {
      self.init_own_log()?;
    }
    Ok(n)
  }

  /// Store asset bytes under their hash (no-op if present) and return the hash. Register the metadata with an
  /// [`Op::AddAsset`].
  pub fn put_asset(&mut self, data: &[u8]) -> Result<ContentHash, StoreError> {
    let hash = ContentHash::of(data);
    let dest = asset_path(&hash);
    if self.storage.len(&dest).map_err(io_err(&dest))? == Some(data.len() as u64) {
      return Ok(hash);
    }
    let tmp = format!("log/{}/{}.tmp", self.device, hash.hex());
    self.storage.remove(&tmp).map_err(io_err(&tmp))?;
    self.storage.create_new(&tmp, data).map_err(io_err(&tmp))?;
    self.storage.rename(&tmp, &dest).map_err(io_err(&dest))?;
    Ok(hash)
  }

  /// Asset bytes, `None` if they have not arrived (or are incomplete).
  pub fn asset_bytes(&self, hash: &ContentHash) -> Result<Option<Vec<u8>>, StoreError> {
    let path = asset_path(hash);
    let data = self.storage.read(&path).map_err(io_err(&path))?;
    Ok(data.filter(|d| ContentHash::of(d) == *hash))
  }

  /// Write this device's snapshot into the cache (for faster opening; never the source of truth). Returns false
  /// when the store has no cache.
  pub fn write_snapshot(&mut self) -> Result<bool, StoreError> {
    if self.cache.is_none() {
      return Ok(false);
    }
    let mut segments = self.segments.clone();
    for (path, seg) in &mut segments {
      // an unreadable segment gets no tail, so the snapshot is not used until it is written again
      seg.tail = segment_tail(&self.storage, path, seg.offset).ok().flatten();
    }
    let Some(cache) = &mut self.cache else {
      return Ok(false);
    };
    let snap = SnapshotRef {
      format: SNAPSHOT_FORMAT,
      notebook: self.notebook,
      last: self.last,
      clock: self.clock,
      applied: &self.applied,
      segments: &segments,
      latest: &self.latest,
      conflicts: &self.conflicts,
      state: &self.state,
    };
    let path = format!("{}.json", self.device);
    let data = serde_json::to_vec(&snap)?;
    cache.replace(&path, &data).map_err(io_err(&path))?;
    Ok(true)
  }

  fn load_snapshot(&mut self) -> Result<bool, StoreError> {
    let Some(cache) = &self.cache else {
      return Ok(false);
    };
    let own = format!("{}.json", self.device);
    let mut names = cache.list("").map_err(io_err("snapshot cache"))?;
    names.retain(|n| n.len() == 41 && n.strip_suffix(".json").is_some_and(|id| Uuid::parse_str(id).is_ok()));
    names.sort_by_key(|n| *n != own);
    for name in names {
      let path = format!("snapshot cache: {name}");
      let Some(cache) = &self.cache else { break };
      let Some(data) = cache.read(&name).map_err(io_err(&path))? else {
        continue;
      };
      match serde_json::from_slice::<Snapshot>(&data) {
        Ok(s) if s.format == SNAPSHOT_FORMAT && s.notebook == self.notebook => {
          // a snapshot of a different copy of this notebook (or of a folder that lost data) does not fit
          if let Some(seg) = self.first_unfit_segment(&s.segments)? {
            self.event(&path, &format!("does not match {seg} in this folder, ignored"));
            continue;
          }
          self.state = s.state;
          self.last = s.last;
          self.clock = s.clock;
          self.applied = s.applied;
          self.segments = s.segments;
          self.latest = s.latest;
          self.conflicts = s.conflicts.with_notebook(self.notebook.0);
          return Ok(true);
        }
        Ok(_) => self.event(&path, "snapshot of another notebook or format, ignored"),
        Err(e) => self.event(&path, &format!("unreadable snapshot ignored: {e}")),
      }
    }
    Ok(false)
  }

  /// A segment the snapshot has read that is now missing, shorter than what was read or different in its last bytes
  /// read. Snapshots written before tails existed have none and do not fit.
  fn first_unfit_segment(&self, segments: &BTreeMap<String, SegmentRead>) -> Result<Option<String>, StoreError> {
    for (path, seg) in segments {
      // an unreadable segment cannot be checked; reading resumes at the snapshot's offset once it heals
      let len = match self.storage.len(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => continue,
        r => r.map_err(io_err(path))?,
      };
      if len.is_none_or(|l| l < seg.offset) {
        return Ok(Some(path.clone()));
      }
      if seg.offset == 0 {
        continue;
      }
      let tail = match segment_tail(&self.storage, path, seg.offset) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => continue,
        r => r.map_err(io_err(path))?,
      };
      if seg.tail.is_none() || tail != seg.tail {
        return Ok(Some(path.clone()));
      }
    }
    Ok(None)
  }

  fn event(&mut self, path: &str, message: &str) {
    let w = Warning {
      path: path.into(),
      message: message.into(),
    };
    if !self.events.contains(&w) {
      self.events.push(w);
    }
  }

  fn replay_all(&mut self) -> Result<(), StoreError> {
    self.state = State::default();
    self.last = None;
    self.applied.clear();
    self.segments.clear();
    self.latest.clear();
    self.conflicts.reset();
    let new = self.read_new()?;
    self.apply_sorted(new);
    Ok(())
  }

  /// The result of a read-path storage call; `None` (and `path` recorded as unreadable) for errors other than
  /// "not found", which reads as absent.
  fn readable<T: Default>(&mut self, path: &str, result: io::Result<T>) -> Option<T> {
    match result {
      Ok(v) => Some(v),
      Err(e) if e.kind() == io::ErrorKind::NotFound => Some(T::default()),
      Err(e) => {
        self.unreadable.insert(path.to_string(), e.to_string());
        None
      }
    }
  }

  /// Every complete line not read yet, from all devices' segments.
  fn read_new(&mut self) -> Result<Vec<NewOp>, StoreError> {
    self.unreadable.clear();
    self.placeholders.clear();
    let mut out = Vec::new();
    let mut seen: HashSet<(Uuid, u64)> = HashSet::new();
    let dirs = self.storage.list("log");
    let Some(dirs) = self.readable("log", dirs) else {
      return Ok(out);
    };
    for dir in dirs {
      let Ok(device) = Uuid::parse_str(&dir) else { continue };
      if device.to_string() != dir {
        continue;
      }
      let dir_path = format!("log/{dir}");
      let listed = self.storage.list(&dir_path);
      let Some(listed) = self.readable(&dir_path, listed) else {
        continue;
      };
      for name in &listed {
        let Some(target) = placeholder_target(&dir_path, name) else {
          continue;
        };
        let real = &target[dir_path.len() + 1..];
        // the real file wins over a stub the sync client has not removed yet
        if segment_number(real).is_some() && !listed.iter().any(|n| n == real) {
          self.placeholders.insert(target);
        }
      }
      let mut names: Vec<(u32, String)> = listed
        .into_iter()
        .filter_map(|n| Some((segment_number(&n)?, n)))
        .collect();
      names.sort();
      for (_, name) in names {
        let path = format!("{dir_path}/{name}");
        self.read_segment(device, &path, &mut out, &mut seen)?;
      }
    }
    out.sort_by_key(|(k, _, _)| *k);
    Ok(out)
  }

  fn read_segment(
    &mut self,
    device: Uuid,
    path: &str,
    out: &mut Vec<NewOp>,
    seen: &mut HashSet<(Uuid, u64)>,
  ) -> Result<(), StoreError> {
    let seg = self.segments.get(path).cloned().unwrap_or_default();
    if seg.broken.is_some() {
      return Ok(());
    }
    let len = self.storage.len(path);
    let Some(len) = self.readable(path, len) else {
      return Ok(());
    };
    let len = len.unwrap_or(0);
    if len < seg.offset {
      self.event(path, "segment shrank (replaced by an older copy?), not read again");
      return Ok(());
    }
    if len == seg.offset {
      return Ok(());
    }
    let data = self.storage.read_from(path, seg.offset);
    let Some(Some(data)) = self.readable(path, data) else {
      return Ok(());
    };
    let parsed = parse_segment(&data, seg.lines + 1);
    let lines = data.iter().take(parsed.consumed).filter(|&&b| b == b'\n').count();
    self.segments.insert(
      path.to_string(),
      SegmentRead {
        offset: seg.offset + parsed.consumed as u64,
        lines: seg.lines + lines,
        torn: parsed.torn,
        broken: parsed.broken.map(|(line, e)| format!("line {line}: {e}")),
        tail: None,
      },
    );
    for s in &parsed.skipped {
      self.event(path, &format!("line {}: operation skipped: {}", s.line, s.error));
    }
    let all = parsed
      .ops
      .into_iter()
      .map(|e| (e.seq, e.clock, e.time, e.seen, Some(e.op)));
    let all = all.chain(
      parsed
        .skipped
        .into_iter()
        .map(|s| (s.seq, s.clock, s.time, s.seen, None)),
    );
    for (seq, clock, time, frontier, op) in all {
      if self.applied.get(&device).is_some_and(|s| s.contains(seq)) || !seen.insert((device, seq)) {
        self.event(
          path,
          &format!("operation {seq} appears twice (device id shared?), copy ignored"),
        );
        continue;
      }
      self.clock = self.clock.max(clock);
      self.note_latest(device, seq, clock, time);
      out.push((OrderKey { clock, device, seq }, frontier, op));
    }
    Ok(())
  }

  fn apply_sorted(&mut self, ops: Vec<NewOp>) {
    for (key, seen, op) in ops {
      match op {
        Some(op) => {
          self.conflicts.observe(key, seen.as_ref(), &op, &self.state);
          self.state.apply(op);
        }
        None => self.conflicts.note_seen(key, seen.as_ref()),
      }
      self.applied.entry(key.device).or_default().insert(key.seq);
      self.clock = self.clock.max(key.clock);
      self.last = Some(self.last.map_or(key, |l| l.max(key)));
    }
  }

  /// Whether this device can write: false while the `log` folder, this device's log folder or one of its segments
  /// is unreadable or a cloud placeholder (its sequence numbers are unknown until it reads).
  pub fn writable(&self) -> bool {
    let dir = format!("log/{}", self.device);
    let own = |p: &String| *p == "log" || *p == dir || p.strip_prefix(&dir).is_some_and(|r| r.starts_with('/'));
    !self.unreadable.keys().any(own) && !self.placeholders.iter().any(own)
  }

  fn init_own_log(&mut self) -> Result<(), StoreError> {
    if !self.writable() {
      return Ok(());
    }
    let dir = format!("log/{}", self.device);
    let listed = self.storage.list(&dir);
    let Some(names) = self.readable(&dir, listed) else {
      return Ok(());
    };
    let last = names.iter().filter_map(|n| segment_number(n)).max();
    self.next_seq = self.applied.get(&self.device).and_then(SeqSet::max).unwrap_or(0) + 1;
    let Some(n) = last else { return Ok(()) };
    let path = segment_path(self.device, n);
    let len = self.storage.len(&path);
    let Some(len) = self.readable(&path, len) else {
      return Ok(());
    };
    let size = len.unwrap_or(0);
    let seg = self.segments.get(&path);
    // after a crash mid-write the last line is torn; appending to it would corrupt the next line too
    let damaged = seg.is_none_or(|s| s.torn || s.broken.is_some() || s.offset != size);
    if (damaged && size > 0) || size >= self.segment_limit {
      self.own_segment = n + 1;
      self.own_size = 0;
    } else {
      self.own_segment = n;
      self.own_size = size;
    }
    Ok(())
  }
}

/// serde_json writes non-finite floats as `null`, which would not read back; such ops are refused up front.
fn check_round_trip(line: &[u8], env: &Envelope) -> Result<(), StoreError> {
  if line.windows(4).any(|w| w == b"null") {
    let back: Envelope = serde_json::from_slice(line).map_err(|e| StoreError::InvalidOp(e.to_string()))?;
    if back != *env {
      return Err(StoreError::InvalidOp(
        "does not survive serialization (NaN or infinite number?)".into(),
      ));
    }
  }
  Ok(())
}

impl<S: Storage, C: Storage> AssetSource for Store<S, C> {
  fn asset_bytes(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>> {
    Store::asset_bytes(self, hash).ok().flatten().map(Cow::Owned)
  }

  fn has_asset(&self, hash: &ContentHash) -> bool {
    let Some(len) = self.storage.len(&asset_path(hash)).ok().flatten() else {
      return false;
    };
    match self.state.assets.get(&AssetId::for_hash(hash)) {
      Some(asset) => len == asset.size,
      None => Store::asset_bytes(self, hash).ok().flatten().is_some(),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::placeholder_target;

  #[test]
  fn placeholder_names() {
    let hex = "ab".repeat(32);
    assert_eq!(
      placeholder_target("log/d", ".00000003.jsonl.icloud").as_deref(),
      Some("log/d/00000003.jsonl")
    );
    assert_eq!(
      placeholder_target("assets/ab", &format!(".{hex}.icloud")),
      Some(format!("assets/ab/{hex}"))
    );
    for name in [
      "00000003.jsonl",
      ".00000003.jsonl",
      ".0003.jsonl.icloud",
      ".DS_Store",
      ".x.icloud",
      ".icloud",
    ] {
      assert_eq!(placeholder_target("log/d", name), None, "{name}");
    }
    assert_eq!(
      placeholder_target("assets/ab", &format!(".{}.icloud", "AB".repeat(32))),
      None
    );
  }
}
