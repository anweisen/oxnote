#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::io;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use oxnote_core::{
  Asset, AssetId, AssetSource, BlockContent, BlockId, ContentHash, Notebook, NotebookId, NotebookIndex, Page, PageId,
  StrokeId, TextContent,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::before::PageBefore;
use crate::cache_codec::{self, BlockIndex, IndexParts, hash16};
use crate::conflict::{ConflictTracker, IdMap};
use crate::installation::{Installation, Lock, OwnLog};
use crate::op::{Envelope, Frontier, MAX_MISSING, Missing, More, Op, OrderKey, Stamp};
use crate::prefix::PrefixHash;
use crate::segment::{
  VOID, device_of, folder_device, is_void, original_of, parse_segment, segment_number, segment_path,
};
use crate::state::{BlockState, MetaState, PageData, State, next_turn};
use crate::status::{AssetLooks, MissingAsset, clash_text, missing_asset, missing_operations};
use crate::storage::{FileStat, MemoryStorage, Storage};
use crate::text::{TextBase, TextId, TextNames, TextRef, random_client};

/// Version of the notebook folder in `oxnote.json` (2: deterministic text bases, M12-5; 3: in-band marked text
/// format, M12-7; 4: updates name their text, M12-9; 5: strokes move between ink blocks, M18-5; 6: deleted blocks can be
/// restored, M12-14; 7: edits of the tree that belong together are one operation, M20; 8: any step of several operations
/// is one line, M20-9; 9: strokes with flat ends, M18-10).
pub const FOLDER_FORMAT: u32 = 9;
/// Version of the snapshot cache, apart from the folder format: bumped when ops or fields are added that an older
/// reader skipped while building its snapshot, so such snapshots are rebuilt from the logs (2: page backgrounds, M9;
/// 3: stroke fit-to-curve, M15; 4: binary per-page cache, M14; 5: point width factor, M15; 6: operations
/// of a shared device id, M12; 7: text bases, M12-5; 8: text documents that keep their marks, M19-8; 9: in-band marked
/// text documents, M12-7; 10: ids of texts, M12-9, and updates that wait or fail, M12-8; 11: the
/// newest write of each device and the conflicts found, M12-2; 12: entries made in a deleted group, M12-10; 14: where
/// erased strokes and those of deleted blocks were, M12-6; 15: moved strokes, M18-5; 16: what the writer of an operation
/// had not read, M12-11; 18: deleted blocks with their content, M12-14; 19: edits of the tree in one operation, M20;
/// 20: steps of several operations, M20-9; 21: strokes with flat ends, M18-10; 22: unbounded lost-conflict identities,
/// M20-12).
/// Bumped also when the folder format is: a reader that runs while the folder moves on can skip lines of the new format
/// before it sees the new header.
pub const SNAPSHOT_FORMAT: u32 = 22;
/// A device starts a new log segment once its current one reaches this size.
pub const DEFAULT_SEGMENT_LIMIT: u64 = 4 * 1024 * 1024;
/// Memory for loaded pages before the least recently used ones move to the snapshot cache.
pub const DEFAULT_PAGE_CACHE_BYTES: usize = 32 * 1024 * 1024;
/// While replaying logs, loaded pages move to the cache once they hold this much.
const COLD_SPILL_BYTES: usize = 64 * 1024 * 1024;
/// Ops between checks of [`COLD_SPILL_BYTES`].
const SPILL_EVERY: usize = 512;
/// No segment can follow this one, so a file with this number is not ours.
const NO_SEGMENT_AFTER: u32 = 99_999_999;
pub(crate) const HEADER: &str = "oxnote.json";
const OFFLINE: &str = "the notebook folder is not there";
/// A folder of moved-out pages counts as left over from a crash once nothing in it was written or read for this long.
const STALE_STAGED_SECS: u64 = 7 * 24 * 60 * 60;
/// A temporary cache file counts as left over from an interrupted save once it did not change for this long.
const STALE_TEMP_SECS: u64 = 10 * 60;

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
  #[error(
    "this notebook has format {0}, this oxnote reads format {FOLDER_FORMAT}: open it with a matching version or import it again"
  )]
  UnsupportedFormat(u32),
  #[error("the folder holds another notebook now: open it again")]
  AnotherNotebook,
  #[error("oxnote.json is missing or unreadable, edits are paused until it returns")]
  MissingHeader,
  #[error("there already is a notebook here")]
  AlreadyExists,
  #[error("operation cannot be stored: {0}")]
  InvalidOp(String),
  #[error("this device's log cannot be read right now, edits are paused until it can")]
  OwnLogUnreadable,
  /// Opened with [`Store::open_read_only`]: another process writes this notebook as this device.
  #[error("read-only: another oxnote window or command is writing this notebook as this device")]
  ReadOnly,
  /// A file of the local snapshot cache is missing or damaged (the store rebuilds from the logs where it can).
  #[error("snapshot cache: {0}")]
  Cache(String),
  #[error(transparent)]
  Json(#[from] serde_json::Error),
}

impl StoreError {
  /// Whether it is one of [`Store::pause_reason`]: nothing was written, and the same edit can go through later.
  pub fn is_pause(&self) -> bool {
    match self {
      Self::ReadOnly | Self::OwnLogUnreadable | Self::MissingHeader => true,
      Self::UnsupportedFormat(_) | Self::AnotherNotebook | Self::BadHeader(_) => true,
      Self::Io { .. } | Self::NotANotebook | Self::AlreadyExists | Self::InvalidOp(_) => false,
      Self::Cache(_) | Self::Json(_) => false,
    }
  }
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

/// An append that failed, see [`Store::failed_append`].
#[derive(Clone, Debug)]
pub struct FailedAppend(Arc<FailedWrite>);

#[derive(Debug)]
struct FailedWrite {
  device: Uuid,
  /// Of the first operation.
  seq: u64,
  path: String,
  /// Where in the file `lines` belong.
  offset: u64,
  /// With the line that this append was to make void.
  lines: Vec<u8>,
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

  /// [`SeqSet::gaps`] as [`Envelope::missing`] names them.
  fn missing(&self) -> Vec<(u64, u64)> {
    if matches!(self.0.as_slice(), [] | [(..=1, _)]) {
      return Vec::new();
    }
    let gaps = self.gaps();
    match gaps.split_at_checked(gaps.len().saturating_sub(MAX_MISSING - 1)) {
      Some(([(start, _), .., (_, end)], newer)) => [&[(*start, *end)], newer].concat(),
      _ => gaps,
    }
  }

  /// Sorted inclusive ranges.
  pub(crate) fn ranges(&self) -> &[(u64, u64)] {
    &self.0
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

/// What was read of a segment. It describes those bytes, not the file as it is now: a sync client may have put another
/// version in its place.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct SegmentRead {
  /// Bytes read, up to the end of the last line taken.
  offset: u64,
  lines: usize,
  /// The highest seq in them.
  seq: u64,
  hash: PrefixHash,
  /// [`FileStat::version`] of the file when it last held these bytes.
  version: Option<u128>,
  /// The file when the bytes after `offset` were last looked at, and what they were.
  #[serde(skip)]
  looked: Option<FileStat>,
  /// An incomplete last line.
  #[serde(skip)]
  torn: bool,
  /// The incomplete last line of this copy is whole in another version of the segment: nothing to wait for.
  #[serde(skip)]
  cut: bool,
  /// `line <n>: <error>`.
  #[serde(skip)]
  pub(crate) broken: Option<String>,
  /// Lines among those read whose operations count for nothing.
  #[serde(default, skip_serializing_if = "Skipped::is_empty")]
  pub(crate) skipped: Skipped,
  /// A [`CheckJob`] found other bytes in the file, or it could not be read when the store opened: all of it is read
  /// at the next look.
  #[serde(skip)]
  suspect: bool,
  /// Refreshes in a row that left its first `offset` bytes to a [`CheckJob`], since one compared them.
  #[serde(skip)]
  restless: u32,
}

/// Operations in a segment that this version cannot read. They count for nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Skipped {
  pub(crate) seqs: SeqSet,
  lines: u64,
  /// Of the first ones the line (1-based) and the error.
  first: Vec<(usize, String)>,
}

impl Skipped {
  const NAMED: usize = 20;

  fn is_empty(&self) -> bool {
    self.lines == 0
  }

  fn add(&mut self, seq: u64, line: usize, error: String) {
    self.seqs.insert(seq);
    self.lines += 1;
    if self.first.len() < Self::NAMED {
      self.first.push((line, error));
    }
  }

  fn warnings(&self) -> impl Iterator<Item = String> {
    let named = self.first.iter();
    let named = named.map(|(line, e)| format!("line {line}: operation skipped: {e}"));
    let more = self.lines - self.first.len() as u64;
    named.chain((more > 0).then(|| format!("{more} more operations skipped")))
  }
}

/// Refreshes after which a file that never rests is compared all the same: edits may be going behind bytes at which every
/// reader stops.
const CHECK_RESTLESS: u32 = 5;

/// How a log compares with what this installation remembers of it.
#[derive(Debug, PartialEq, Eq)]
enum OwnState {
  Ours,
  /// Cannot be told until it reads. The file that failed only now, and why, if the store does not know yet.
  Unreadable(Option<(String, String)>),
  /// Operations written here are missing: an older copy of the folder, or another one. Also when they are still
  /// arriving: nothing tells that apart from a line that stays cut off.
  Lacks,
  /// Somebody else wrote as this device.
  Foreign,
}

/// What may follow in a log after the recorded place without somebody else having written it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
  Nothing,
  /// In the same segment: what a failed append of this store left there.
  FailedAppend,
  /// Whatever the session that crashed wrote.
  Anything,
}

enum Pick {
  /// This id's log is what this installation wrote. `continued`: with more than it remembers, after a crash.
  Use {
    device: Uuid,
    continued: bool,
  },
  Paused(Uuid, Option<(String, String)>),
  Foreign(Uuid),
  Nothing,
}

/// The line at the end of the own log that a failed append of this session cut off. The next append makes it void, see
/// [`VOID`].
struct Tail {
  bytes: Vec<u8>,
  /// The file it is the end of.
  seen: Option<FileStat>,
}

/// Room for the line of a common stroke.
const LINE: usize = 2048;

/// How far [`Store::stream_replay`] came.
enum Streamed {
  All,
  /// A device's ops are not in order in its files; part of the ops is applied.
  Unsorted,
}

enum SegmentNews {
  Nothing,
  Read,
  /// The file does not hold what was read of it before.
  Replaced,
}

impl SegmentRead {
  /// More of the last line is still to come.
  pub(crate) fn incomplete(&self) -> bool {
    self.torn && !self.cut
  }

  /// Whether `stat` is surely the file these bytes were read from.
  fn is_version(&self, stat: &FileStat) -> bool {
    stat.version.is_some() && self.version == stat.version
  }

  /// The file whose first `offset` bytes nobody compared with what was read, once it has a version, or has had none
  /// for too long: a difference counts also then.
  fn unchecked(&self) -> Option<FileStat> {
    let due = |s: &FileStat| match s.version {
      Some(_) => s.version != self.version,
      None => self.restless >= CHECK_RESTLESS,
    };
    self.looked.filter(|s| self.offset > 0 && !self.suspect && due(s))
  }

  /// The 1-based line a broken segment stops being readable at.
  pub(crate) fn broken_line(&self) -> Option<u64> {
    let rest = self.broken.as_deref()?.strip_prefix("line ")?;
    rest.split(':').next()?.parse().ok()
  }
}

/// The envelope with the highest seq read from one device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Latest {
  pub(crate) seq: u64,
  pub(crate) clock: u64,
  pub(crate) time: i64,
}

/// The JSON part of `index.bin`.
#[derive(Deserialize)]
struct IndexHead {
  notebook: NotebookId,
  last: Option<OrderKey>,
  clock: u64,
  applied: BTreeMap<Uuid, SeqSet>,
  clashes: BTreeMap<Uuid, SeqSet>,
  segments: BTreeMap<String, SegmentRead>,
  #[serde(default)]
  latest: BTreeMap<Uuid, Latest>,
  meta: MetaState,
  /// See [`State::open_trash`].
  #[serde(default)]
  trash: Option<PageId>,
  #[serde(default)]
  conflicts: ConflictTracker,
}

#[derive(Serialize)]
struct IndexHeadRef<'a> {
  notebook: NotebookId,
  last: Option<OrderKey>,
  clock: u64,
  applied: &'a BTreeMap<Uuid, SeqSet>,
  clashes: &'a BTreeMap<Uuid, SeqSet>,
  segments: &'a BTreeMap<String, SegmentRead>,
  latest: &'a BTreeMap<Uuid, Latest>,
  meta: &'a MetaState,
  trash: Option<PageId>,
  conflicts: &'a ConflictTracker,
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
  parse_header(&bytes)
}

fn parse_header(bytes: &[u8]) -> Result<NotebookId, StoreError> {
  let header: Header = serde_json::from_slice(bytes).map_err(|e| StoreError::BadHeader(e.to_string()))?;
  if header.format != FOLDER_FORMAT {
    return Err(StoreError::UnsupportedFormat(header.format));
  }
  Ok(header.notebook)
}

/// What a store that is open found in `oxnote.json`: it reads and writes nothing more until that is as it was.
#[derive(Clone, Debug)]
pub(crate) enum Moved {
  Missing,
  Format(u32),
  Notebook,
  Bad(String),
}

impl Moved {
  pub(crate) fn error(&self) -> StoreError {
    match self {
      Moved::Missing => StoreError::MissingHeader,
      Moved::Format(format) => StoreError::UnsupportedFormat(*format),
      Moved::Notebook => StoreError::AnotherNotebook,
      Moved::Bad(why) => StoreError::BadHeader(why.clone()),
    }
  }
}

fn page_file(dir: &str, id: PageId, hash: &ContentHash) -> String {
  format!("{dir}/pages/{}.{}.bin", id.0, hash16(hash))
}

fn blocks_file(dir: &str, hash: &ContentHash) -> String {
  format!("{dir}/blocks.{}.bin", hash16(hash))
}

/// A snapshot written before format 4 (`<device>.json` in the cache root).
fn is_legacy_snapshot(name: &str) -> bool {
  name.strip_suffix(".json").is_some_and(canonical_id)
}

fn canonical_id(s: &str) -> bool {
  Uuid::parse_str(s).is_ok_and(|u| u.to_string() == s)
}

fn hash_suffix(s: &str) -> bool {
  s.strip_suffix(".bin")
    .is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn page_blob(name: &str) -> bool {
  name
    .split_once('.')
    .is_some_and(|(id, h)| canonical_id(id) && hash_suffix(h))
}

fn blocks_blob(name: &str) -> bool {
  name.strip_prefix("blocks.").is_some_and(hash_suffix)
}

fn index_blob(name: &str) -> bool {
  name == "index.bin"
}

/// Whether `path` is a temporary file of [`Storage::replace`] (`<owned name>.<pid>.tmp`) that an interrupted save left
/// behind. A save writes one file at a time, so a file that did not change for [`STALE_TEMP_SECS`] has no writer.
fn abandoned_temp(cache: &impl Storage, path: &str, owned: fn(&str) -> bool, now: u64) -> bool {
  let name = path.rsplit('/').next().unwrap_or(path);
  name
    .strip_suffix(".tmp")
    .and_then(|n| n.rsplit_once('.'))
    .is_some_and(|(n, pid)| owned(n) && !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
    && matches!(cache.modified_secs(path), Ok(Some(t)) if now.saturating_sub(t) > STALE_TEMP_SECS)
}

/// Only descend through names generated by the cache. Removing a nonempty directory fails harmlessly.
fn remove_obsolete(cache: &mut impl Storage) {
  for file in cache
    .cache_children("", false)
    .into_iter()
    .filter(|f| is_legacy_snapshot(f))
  {
    let _ = cache.remove(&file);
  }
  for version in cache.cache_children("", true) {
    if version == "v4"
      || !version
        .strip_prefix('v')
        .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
    {
      continue;
    }
    for device in cache
      .cache_children(&version, true)
      .into_iter()
      .filter(|d| canonical_id(d))
    {
      let dir = format!("{version}/{device}");
      remove_files(cache, &dir, |n| index_blob(n) || blocks_blob(n));
      for child in cache.cache_children(&dir, true) {
        let path = format!("{dir}/{child}");
        match child.as_str() {
          "pages" => remove_files(cache, &path, page_blob),
          "staged" => {
            remove_files(cache, &path, staged_page);
            for name in cache.cache_children(&path, true) {
              if name
                .split_once('-')
                .is_some_and(|(t, id)| t.parse::<u64>().is_ok() && id.len() == 32 && Uuid::parse_str(id).is_ok())
              {
                let stage = format!("{path}/{name}");
                remove_files(cache, &stage, staged_page);
                let _ = cache.remove(&stage);
              }
            }
          }
          _ => continue,
        }
        let _ = cache.remove(&path);
      }
      let _ = cache.remove(&dir);
    }
    let _ = cache.remove(&version);
  }
}

fn staged_page(name: &str) -> bool {
  name.strip_suffix(".bin").is_some_and(canonical_id)
}

fn remove_files(cache: &mut impl Storage, dir: &str, owned: fn(&str) -> bool) {
  let now = now_secs();
  for name in cache.cache_children(dir, false) {
    let path = format!("{dir}/{name}");
    if owned(&name) || abandoned_temp(cache, &path, owned, now) {
      let _ = cache.remove(&path);
    }
  }
}

/// A notebook folder opened by one device. See `docs/superpowers/specs/2026-12-04-m2-store-design.md`.
///
/// `C` is the optional snapshot cache: a local, unsynced place such as a cache directory (snapshots never go into
/// the notebook folder, where every device would sync every other device's copy). With a cache, only the pages in
/// use stay in memory (`docs/superpowers/specs/2026-12-17-m14-memory-and-loading-design.md`); without one, every
/// page does.
pub struct Store<S: Storage, C: Storage = MemoryStorage> {
  pub(crate) storage: S,
  cache: Option<CacheDir<C>>,
  pub(crate) device: Uuid,
  notebook: NotebookId,
  pub(crate) state: State,
  last: Option<OrderKey>,
  clock: u64,
  pub(crate) applied: BTreeMap<Uuid, SeqSet>,
  /// Sequence numbers with more than one operation: several installations write as that device.
  pub(crate) clashes: BTreeMap<Uuid, SeqSet>,
  pub(crate) segments: BTreeMap<String, SegmentRead>,
  pub(crate) latest: BTreeMap<Uuid, Latest>,
  pub(crate) conflicts: ConflictTracker,
  own_segment: u32,
  own_path: String,
  /// Of its complete lines.
  own_size: u64,
  own_tail: Option<Tail>,
  next_seq: u64,
  /// The bytes of an append that failed, which can have left complete lines or a torn tail. The log is read again
  /// before more sequence numbers are given out.
  failed: Option<Arc<FailedWrite>>,
  /// The texts it was to write as a whole.
  failed_texts: Vec<(BlockId, TextId)>,
  /// Operations read since the host last asked ([`Store::take_news`]), whatever made the store read them.
  news: usize,
  segment_limit: u64,
  events: Vec<Warning>,
  pub(crate) unreadable: BTreeMap<String, String>,
  pub(crate) placeholders: BTreeSet<String>,
  /// `oxnote.json` when it last was as this store needs it.
  header: Option<FileStat>,
  /// The header that is back because [`Store::follow_folder`] failed, while the one in the folder is what `moved` says.
  overtaken: Option<FileStat>,
  pub(crate) moved: Option<Moved>,
  /// Segments that were read and are not in the folder now; what they held stays.
  away: BTreeSet<String>,
  /// The entry an edit made there because it could not look at the end of the own log: the next edit looks again.
  end_unseen: Option<String>,
  pages: PageCache,
  /// Cache files that [`Store::notebook`] or [`Store::read_page`] could not read (they cannot rebuild).
  read_failures: Mutex<Vec<Warning>>,
  /// A page this process moved out did not read back: the next rebuild keeps every page in memory.
  staged_damaged: AtomicBool,
  /// Writes neither the log nor the cache ([`Store::open_read_only`]).
  read_only: bool,
  /// Remembers what was written here and decides the device id; without one, `device` stays as given.
  installation: Option<Box<dyn Installation>>,
  /// How far this store wrote its log; `None` before its first look at it and after [`Store::end_session`].
  written: Option<OwnLog>,
  /// The installation remembers this session.
  recorded: bool,
  /// Ids somebody else writes as too, also if the installation could not store that it gave them up.
  foreign: BTreeSet<Uuid>,
  /// Opened for writing: from now on a lock that is not free leads to another id, not to a read-only store.
  running: bool,
  /// See [`Store::could_write`].
  could_write: bool,
  /// The id that what is in memory was read for; nil if the installation had none.
  read_as: Option<Uuid>,
  /// What [`Store::follow_folder`] took out of the log and could not write yet.
  owed: Vec<Owed>,
  /// A segment that was read begins at an operation that was applied before.
  split: bool,
  /// The page to note in `before` once something changes.
  watched: Option<PageId>,
  before: Option<PageBefore>,
  /// See [`Store::set_checks_apart`].
  pub(crate) checks_apart: bool,
  pub(crate) asset_looks: AssetLooks,
  /// This read of the folder takes for granted what was read before: a [`CheckJob`] compares it, or just did.
  only_new: bool,
  /// Written to the own log since the folder was read: a copy that ends in the middle of a line can have it whole there.
  appended: bool,
}

/// An operation of this session that may be in no file.
struct Owed {
  line: Vec<u8>,
  /// Its line in the last try to write it again under each id, which failed and may have reached the log all the same.
  tried: BTreeMap<Uuid, Vec<u8>>,
  /// The id it was written as, and what that had seen then.
  device: Uuid,
  seen: Frontier,
  env: Envelope,
}

/// The snapshot cache plus this process's own folder for pages moved out of memory, `v4/<device>/staged/<time>-<id>`:
/// processes sharing a device's cache (desktop and CLI) never touch each other's. Removed when the store goes.
struct CacheDir<C: Storage> {
  storage: C,
  staged: String,
}

impl<C: Storage> CacheDir<C> {
  fn new(storage: C, device: Uuid) -> Self {
    let staged = format!("v4/{device}/staged/{}-{}", now_secs(), Uuid::new_v4().simple());
    CacheDir { storage, staged }
  }
}

impl<C: Storage> Deref for CacheDir<C> {
  type Target = C;
  fn deref(&self) -> &C {
    &self.storage
  }
}

impl<C: Storage> DerefMut for CacheDir<C> {
  fn deref_mut(&mut self) -> &mut C {
    &mut self.storage
  }
}

impl<C: Storage> Drop for CacheDir<C> {
  fn drop(&mut self) {
    for path in tree_files(&self.storage, &self.staged) {
      let _ = self.storage.remove(&path);
    }
  }
}

/// The files in `dir`, then `dir` itself (removed in this order).
fn tree_files<C: Storage>(cache: &C, dir: &str) -> Vec<String> {
  let mut out: Vec<String> = cache
    .list(dir)
    .unwrap_or_default()
    .into_iter()
    .map(|n| format!("{dir}/{n}"))
    .collect();
  out.push(dir.to_string());
  out
}

/// Whether `name` in `dir` (a `staged/` folder) is not a running process's folder: nothing in it was written or read
/// for [`STALE_STAGED_SECS`] (by file times; by the start time in the name where the cache has none), or it is not
/// named `<time>-<id>` (such as a page file from before per-process folders).
fn staged_is_stale<C: Storage>(cache: &C, dir: &str, name: &str, now: u64) -> bool {
  let Some((time, id)) = name.split_once('-') else {
    return true;
  };
  let (Ok(started), Ok(_)) = (time.parse::<u64>(), Uuid::try_parse(id)) else {
    return true;
  };
  let path = format!("{dir}/{name}");
  let files = cache.list(&path).unwrap_or_default();
  let times = files.iter().map(|f| format!("{path}/{f}"));
  // an empty folder's own time says when its last file went
  let newest = match files.is_empty() {
    true => cache.modified_secs(&path).ok().flatten(),
    false => times.filter_map(|f| cache.modified_secs(&f).ok().flatten()).max(),
  };
  // files gone while listing: the folder's own time says when
  let newest = newest.or_else(|| cache.modified_secs(&path).ok().flatten());
  now.saturating_sub(newest.unwrap_or(started)) > STALE_STAGED_SECS
}

#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn now_secs() -> u64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map_or(0, |d| d.as_secs())
}

/// No clock without the browser's; such folders are never stale (the web keeps its cache in memory).
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
fn now_secs() -> u64 {
  0
}

/// Where pages that are not in memory live, and which loaded pages differ from there.
#[derive(Default)]
struct PageCache {
  /// Committed page files of the snapshot in `dir`, by the hash of the whole file.
  hashes: HashMap<PageId, ContentHash>,
  /// Pages moved out of memory since the snapshot (`None`: no blocks), in this process's staged folder.
  staged: HashMap<PageId, Option<ContentHash>>,
  /// The committed blocks file and, once read, its contents (both until the next snapshot or rebuild).
  blocks_hash: Option<ContentHash>,
  blocks: Option<BlockIndex>,
  /// Blocks created, moved, deleted or restored since the snapshot, with their [`State::home`].
  pending_blocks: IdMap<BlockId, PageId>,
  /// `v4/<device>` of the snapshot the committed files belong to.
  dir: Option<String>,
  lru: HashMap<PageId, u64>,
  tick: u64,
  /// Loaded pages that differ from their stored copy.
  dirty: HashSet<PageId>,
  pinned: Option<PageId>,
  budget: usize,
  /// At most this many pages in memory besides the byte budget (`None`: no limit).
  limit: Option<usize>,
  /// Something changed since the snapshot was written (or there is none).
  stale: bool,
  revision: u64,
  /// Opened from a snapshot and not rebuilt since.
  warm: bool,
  /// Inside a replay from the logs: a broken cache file now is an error, not a reason to replay.
  rebuilding: bool,
  /// A cache file this process wrote could not be read back during a replay: every page stays in memory from then on.
  memory_only: bool,
  /// Ops applied since the last spill check.
  since_spill: usize,
}

/// A device and the paths of its segments in order, each segment with its copies.
type DeviceSegments = (Uuid, Vec<Vec<String>>);

/// A line of a log that was read or written: an op, or all of a step.
struct NewOp {
  key: OrderKey,
  time: i64,
  seen: Option<Frontier>,
  stamp: Stamp,
  op: NewOpBody,
  /// See [`Envelope::more`].
  more: Vec<More>,
}

enum NewOpBody {
  Op(Op),
  /// Not readable by this version; the hash of its line.
  Skipped(ContentHash),
}

impl NewOp {
  /// The blocks whose text it writes as a whole, with the id of that text.
  fn whole_texts(&self) -> impl Iterator<Item = (BlockId, TextId)> {
    let first = match &self.op {
      NewOpBody::Op(op) => Some((op, self.stamp.text)),
      NewOpBody::Skipped(_) => None,
    };
    let all = first.into_iter().chain(self.more.iter().map(|m| (&m.op, m.text)));
    all.filter_map(|(op, text)| match op {
      Op::CreateBlock { block, .. } => Some((block.id, text?)),
      Op::UpdateBlock { id, .. } => Some((*id, text?)),
      _ => None,
    })
  }

  /// Hash of the line as this version writes it, so equal operations have equal hashes however they were written.
  fn content_hash(&self) -> ContentHash {
    #[derive(Serialize)]
    struct Line<'a> {
      seq: u64,
      clock: u64,
      time: i64,
      #[serde(skip_serializing_if = "Option::is_none")]
      seen: Option<&'a BTreeMap<Uuid, u64>>,
      #[serde(skip_serializing_if = "Option::is_none")]
      missing: Option<&'a Missing>,
      #[serde(skip_serializing_if = "Option::is_none")]
      text: Option<TextId>,
      #[serde(skip_serializing_if = "Option::is_none")]
      turn: Option<u32>,
      op: &'a Op,
      #[serde(skip_serializing_if = "<[More]>::is_empty")]
      more: &'a [More],
    }
    match &self.op {
      NewOpBody::Skipped(hash) => *hash,
      NewOpBody::Op(op) => {
        let line = Line {
          seq: self.key.seq,
          clock: self.key.clock,
          time: self.time,
          seen: self.seen.as_ref().map(|s| &s.seen),
          missing: self.seen.as_ref().map(|s| &s.missing).filter(|m| !m.is_empty()),
          text: self.stamp.text,
          turn: self.stamp.turn,
          op,
          more: &self.more,
        };
        ContentHash::of(&serde_json::to_vec(&line).unwrap_or_default())
      }
    }
  }
}

fn strokes_in(content: &BlockContent) -> impl Iterator<Item = StrokeId> {
  let strokes = match content {
    BlockContent::Ink(ink) => &ink.strokes[..],
    _ => &[],
  };
  strokes.iter().map(|s| s.id)
}

/// Sorts ops into the total order and drops repeats: an op also found in a copy counts once. Only ops that share
/// their key with another one are hashed.
fn sort_ops(mut ops: Vec<NewOp>) -> Vec<NewOp> {
  ops.sort_by_key(|o| o.key);
  if ops.iter().zip(ops.iter().skip(1)).all(|(a, b)| a.key != b.key) {
    return ops;
  }
  let mut hashed: Vec<(Option<ContentHash>, NewOp)> = Vec::with_capacity(ops.len());
  let mut before = None;
  let mut ops = ops.into_iter().peekable();
  while let Some(op) = ops.next() {
    let shared = before == Some(op.key) || ops.peek().is_some_and(|next| next.key == op.key);
    before = Some(op.key);
    hashed.push((shared.then(|| op.content_hash()), op));
  }
  hashed.sort_by_key(|(hash, op)| (op.key, *hash));
  hashed.dedup_by(|(b, op_b), (a, op_a)| op_a.key == op_b.key && a == b);
  hashed.into_iter().map(|(_, op)| op).collect()
}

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
    Self::open_inner(storage, None, device, None, false)
  }

  /// [`Store::create`] for `installation`, which decides the device id as in [`Store::open_as`].
  pub fn create_as(
    storage: S,
    notebook: NotebookId,
    installation: impl Installation + 'static,
  ) -> Result<Self, StoreError> {
    let mut store = Self::create(storage, notebook, Uuid::nil())?;
    store.installation = Some(Box::new(installation));
    store.settle_id()?;
    store.opened();
    Ok(store)
  }
}

impl<S: Storage, C: Storage> Store<S, C> {
  /// [`Store::open`] with a snapshot cache: starts from a usable snapshot in `cache` (this device's first) and
  /// applies what came after it.
  pub fn open_with_cache(storage: S, cache: C, device: Uuid) -> Result<Self, StoreError> {
    Self::open_inner(storage, Some(cache), device, None, false)
  }

  /// [`Store::open_with_cache`], or without a cache (every page stays in memory) for `None`.
  pub fn open_with_optional_cache(storage: S, cache: Option<C>, device: Uuid) -> Result<Self, StoreError> {
    Self::open_inner(storage, cache, device, None, false)
  }

  /// [`Store::open_with_optional_cache`] for a process that must not write as `device` because another one does: it
  /// reads the cache but writes neither the cache nor the log (edits fail with [`StoreError::ReadOnly`]); changed
  /// pages stay in memory instead of moving to the cache.
  pub fn open_read_only(storage: S, cache: Option<C>, device: Uuid) -> Result<Self, StoreError> {
    Self::open_inner(storage, cache, device, None, true)
  }

  /// Opens a notebook for writing as `installation`, which remembers how far its own log goes. A log that somebody else
  /// continued (a cloned installation, a restored profile) or that lost operations (an older copy of the folder) is
  /// left alone: the store writes as a new device then, also when it finds out while running. While another process
  /// of the installation writes the notebook, it opens read-only ([`Store::is_read_only`]).
  pub fn open_as(storage: S, cache: Option<C>, installation: impl Installation + 'static) -> Result<Self, StoreError> {
    let device = installation.device().unwrap_or_default();
    Self::open_inner(storage, cache, device, Some(Box::new(installation)), false)
  }

  /// [`Store::open_read_only`] as the device `installation` writes this notebook as; changes nothing it remembers. A
  /// nil device if there is none yet.
  pub fn open_read_only_as(
    storage: S,
    cache: Option<C>,
    installation: impl Installation + 'static,
  ) -> Result<Self, StoreError> {
    let device = installation.device().unwrap_or_default();
    Self::open_inner(storage, cache, device, Some(Box::new(installation)), true)
  }

  /// This store wrote its last operation: the installation remembers where its log ends. A store dropped without this
  /// counts as crashed, and whatever its log holds then as its own. Writing again starts another session.
  pub fn end_session(&mut self) {
    if self.read_only || self.failed.is_some() || !self.writable() {
      return;
    }
    if self.own_tail.is_some() {
      // the next session does not know what cut this line off, and begins there
      self.set_own(self.device, self.own_segment + 1);
      self.own_size = 0;
      self.note_written();
    }
    let (Some(mut log), Some(installation)) = (self.written.take(), &mut self.installation) else {
      return;
    };
    // the record must not promise operations that a power cut can still take
    if self.storage.sync(&segment_path(self.device, log.segment)).is_ok() {
      log.open = false;
      let _ = installation.write_log(self.notebook, self.device, &log);
    }
  }

  pub fn is_read_only(&self) -> bool {
    self.read_only
  }

  /// Whether this store writes or did, and only pauses now: false for one that has been read-only since it was opened,
  /// for which no edit waits.
  pub fn could_write(&self) -> bool {
    self.could_write
  }

  fn open_inner(
    storage: S,
    cache: Option<C>,
    device: Uuid,
    installation: Option<Box<dyn Installation>>,
    read_only: bool,
  ) -> Result<Self, StoreError> {
    let notebook = notebook_id_in(&storage)?;
    let mut store = Self::empty(storage, cache, notebook, device);
    store.installation = installation;
    store.read_only = read_only;
    if !read_only {
      store.remove_stale_staged(None);
    }
    let warm = store.load_snapshot()?;
    if !read_only && let Some(cache) = store.cache_mut() {
      remove_obsolete(cache);
    }
    // the snapshot was compared with the files just now
    store.only_new = warm;
    let new = if warm { store.read_new() } else { Ok(None) };
    store.only_new = false;
    let new = new?;
    // a file the snapshot covers is gone, which a failing call hid when the snapshot was checked
    let lost = !store.away.is_empty() && !store.unreadable.contains_key("log");
    match new.filter(|_| !lost) {
      Some(new) => store.apply_new(new, true)?,
      None => store.replay_only()?,
    }
    store.settle_id()?;
    store.remove_left_snapshots();
    store.evict_to(store.pages.budget);
    store.opened();
    Ok(store)
  }

  fn opened(&mut self) {
    self.news = 0;
    self.running = !self.read_only;
    self.could_write = self.running;
  }

  /// Use `cache` for snapshots from now on (e.g. right after [`Store::create`]).
  pub fn with_cache<C2: Storage>(mut self, cache: C2) -> Store<S, C2> {
    // pages kept in the old cache are rebuilt in memory (in practice there is none: this follows `create`)
    if self.cache.is_some() && (!self.pages.hashes.is_empty() || !self.pages.staged.is_empty()) {
      self.cache = None;
      if let Err(e) = self.replay_all() {
        self.event("snapshot cache", &format!("pages could not be rebuilt: {e}"));
      }
    }
    let mut pages = PageCache {
      budget: self.pages.budget,
      limit: self.pages.limit,
      pinned: self.pages.pinned,
      stale: true,
      ..PageCache::default()
    };
    pages.dirty = self.state.pages.keys().copied().collect();
    pages.pending_blocks = self.state.loaded_blocks().collect();
    Store {
      storage: self.storage,
      cache: Some(CacheDir::new(cache, self.device)),
      device: self.device,
      notebook: self.notebook,
      state: self.state,
      last: self.last,
      clock: self.clock,
      applied: self.applied,
      clashes: self.clashes,
      segments: self.segments,
      latest: self.latest,
      conflicts: self.conflicts,
      own_segment: self.own_segment,
      own_path: self.own_path,
      own_size: self.own_size,
      own_tail: self.own_tail,
      next_seq: self.next_seq,
      failed: self.failed,
      failed_texts: self.failed_texts,
      news: self.news,
      segment_limit: self.segment_limit,
      events: self.events,
      unreadable: self.unreadable,
      placeholders: self.placeholders,
      header: self.header,
      overtaken: self.overtaken,
      moved: self.moved,
      away: self.away,
      end_unseen: self.end_unseen,
      pages,
      read_failures: self.read_failures,
      staged_damaged: AtomicBool::new(false),
      read_only: self.read_only,
      installation: self.installation,
      written: self.written,
      recorded: self.recorded,
      foreign: self.foreign,
      running: self.running,
      could_write: self.could_write,
      read_as: self.read_as,
      owed: self.owed,
      split: false,
      watched: None,
      before: None,
      checks_apart: self.checks_apart,
      asset_looks: self.asset_looks,
      only_new: self.only_new,
      appended: self.appended,
    }
  }

  pub fn cache(&self) -> Option<&C> {
    self.cache.as_deref()
  }

  pub fn cache_mut(&mut self) -> Option<&mut C> {
    self.cache.as_deref_mut()
  }

  fn empty(storage: S, cache: Option<C>, notebook: NotebookId, device: Uuid) -> Self {
    Self {
      storage,
      cache: cache.map(|c| CacheDir::new(c, device)),
      device,
      notebook,
      state: State::default(),
      last: None,
      clock: 0,
      applied: BTreeMap::new(),
      clashes: BTreeMap::new(),
      segments: BTreeMap::new(),
      latest: BTreeMap::new(),
      conflicts: ConflictTracker::new(notebook.0),
      own_segment: 0,
      own_path: segment_path(device, 0),
      own_size: 0,
      own_tail: None,
      next_seq: 1,
      failed: None,
      failed_texts: Vec::new(),
      news: 0,
      segment_limit: DEFAULT_SEGMENT_LIMIT,
      events: Vec::new(),
      unreadable: BTreeMap::new(),
      placeholders: BTreeSet::new(),
      header: None,
      overtaken: None,
      moved: None,
      away: BTreeSet::new(),
      end_unseen: None,
      pages: PageCache {
        budget: DEFAULT_PAGE_CACHE_BYTES,
        ..PageCache::default()
      },
      read_failures: Mutex::new(Vec::new()),
      staged_damaged: AtomicBool::new(false),
      read_only: false,
      installation: None,
      written: None,
      recorded: false,
      foreign: BTreeSet::new(),
      running: false,
      could_write: false,
      read_as: None,
      owed: Vec::new(),
      split: false,
      watched: None,
      before: None,
      checks_apart: false,
      asset_looks: AssetLooks::default(),
      only_new: false,
      appended: false,
    }
  }

  /// Segment size limit in bytes (tests use small ones).
  pub fn set_segment_limit(&mut self, bytes: u64) {
    self.segment_limit = bytes.max(1);
  }

  /// For a host that refreshes on a thread that must not wait: [`Store::refresh`] then reads only what is new in a
  /// file that changed. Whether the rest is still what was read before is for [`Store::prepare_check`], which the host
  /// has to call after each refresh, and so is which assets are missing.
  pub fn set_checks_apart(&mut self, apart: bool) {
    self.checks_apart = apart;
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

  /// Everything but the blocks: tree, page metadata (with block counts), assets, PDF documents.
  pub fn meta(&self) -> &MetaState {
    &self.state.meta
  }

  /// The visible tree with page summaries; loads no page.
  pub fn index(&self) -> NotebookIndex {
    self.state.meta.index(self.notebook)
  }

  /// Order key of a group, section, page or block (blocks of loaded pages only), for computing a neighbour's key
  /// with [`crate::key_between`].
  pub fn pos(&self, id: Uuid) -> Option<&str> {
    self.state.pos(id)
  }

  /// A block of a loaded page.
  pub fn loaded_block(&self, id: BlockId) -> Option<&BlockState> {
    self.state.block(id)
  }

  /// A stroke of a block on a loaded page and the id of the stroke before it.
  pub fn stroke_of(&self, block: BlockId, id: StrokeId) -> Option<(Option<StrokeId>, &oxnote_core::Stroke)> {
    self.state.stroke_of(block, id)
  }

  /// The last stroke of an ink block on a loaded page, also if it is erased: what is drawn next goes behind it.
  pub fn last_stroke(&self, block: BlockId) -> Option<StrokeId> {
    self.state.last_stroke(block)
  }

  /// Whether an ink block on a loaded page has or had this stroke, as far as its lookup table knows
  /// ([`Store::ensure_stroke_index`]).
  pub fn had_stroke(&self, block: BlockId, id: StrokeId) -> bool {
    self.state.had_stroke(block, id)
  }

  /// Builds the stroke lookup table for `block` if it is loaded and large enough to benefit.
  pub fn ensure_stroke_index(&mut self, block: BlockId) {
    self.state.ensure_stroke_index(block);
  }

  /// The notebook as of all operations applied so far; pages not in memory are read from the cache one at a time.
  /// A page whose cache file cannot be read shows without blocks, with a warning; use [`Store::materialize`] where
  /// the notebook has to be complete.
  pub fn notebook(&self) -> Notebook {
    self
      .state
      .meta
      .materialize(self.notebook, |p| match self.state.pages.get(&p) {
        Some(d) => Some(Cow::Borrowed(d)),
        None => self.fetch_noted(p).ok().flatten().map(Cow::Owned),
      })
  }

  /// The whole notebook, never missing a page: a cache file that cannot be read rebuilds the store from the logs
  /// first.
  pub fn materialize(&mut self) -> Result<Notebook, StoreError> {
    let (notebook, rebuilt) = self.rebuilding_on_cache_error(|s| s.try_materialize().map_err(StoreError::Cache))?;
    if rebuilt {
      self.evict_to(self.pages.budget);
    }
    Ok(notebook)
  }

  fn try_materialize(&self) -> Result<Notebook, String> {
    let failed: RefCell<Option<String>> = RefCell::new(None);
    let notebook = self
      .state
      .meta
      .materialize(self.notebook, |p| match self.state.pages.get(&p) {
        Some(d) => Some(Cow::Borrowed(d)),
        None => match self.fetch(p) {
          Ok(d) => d.map(Cow::Owned),
          Err(e) => {
            failed.borrow_mut().get_or_insert(e);
            None
          }
        },
      });
    match failed.into_inner() {
      Some(e) => Err(e),
      None => Ok(notebook),
    }
  }

  /// [`Store::fetch`], recording a failure as a warning (callers without `&mut` cannot rebuild).
  fn fetch_noted(&self, id: PageId) -> Result<Option<PageData>, String> {
    self
      .fetch(id)
      .inspect_err(|e| self.note_unreadable(e, "its page is left out"))
  }

  fn note_unreadable(&self, msg: &str, left_out: &str) {
    let w = Warning {
      path: "snapshot cache".into(),
      message: format!("{msg}, {left_out} until the store rebuilds from the logs"),
    };
    let mut list = self.read_failures.lock().unwrap_or_else(PoisonError::into_inner);
    if !list.contains(&w) {
      list.push(w);
    }
  }

  /// A page's data without loading it into the page cache: a loaded page is cloned, another one is read from the
  /// cache. `None` for a page without blocks.
  pub fn read_page(&self, id: PageId) -> Result<Option<PageData>, StoreError> {
    match self.state.pages.get(&id) {
      Some(d) => Ok(Some(d.clone())),
      None => self.fetch_noted(id).map_err(StoreError::Cache),
    }
  }

  /// A loaded page's data.
  pub fn page_data(&self, id: PageId) -> Option<&PageData> {
    self.state.pages.get(&id)
  }

  /// Notes what `page` is like before the next change, for [`Store::page_before`]. Costs nothing until then.
  pub fn watch_page(&mut self, page: Option<PageId>) {
    self.watched = page;
    self.before = None;
  }

  /// What the watched page was like before the first change since [`Store::watch_page`], which ends with this. `None`
  /// if it was not in memory or nothing changed yet.
  pub fn page_before(&mut self) -> Option<PageBefore> {
    self.watched = None;
    self.before.take()
  }

  fn note_before(&mut self) {
    if let Some(page) = self.watched.take() {
      self.before = PageBefore::of(&self.state, page);
    }
  }

  /// A page with its blocks (loads it).
  pub fn page(&mut self, id: PageId) -> Result<Option<Page>, StoreError> {
    if !self.state.meta.pages.contains_key(&id) {
      return Ok(None);
    }
    self.load_page(id)?;
    let Some(ps) = self.state.meta.pages.get(&id) else {
      return Ok(None);
    };
    let blocks = self
      .state
      .pages
      .get(&id)
      .map(PageData::ordered_blocks)
      .unwrap_or_default();
    Ok(Some(Page {
      id,
      title: ps.title.clone(),
      level: ps.level,
      created_ms: ps.created_ms,
      modified_ms: ps.modified_ms,
      author: ps.author.clone(),
      background: ps.background.clone(),
      blocks,
    }))
  }

  /// Every block that is not deleted, also of hidden pages (deleted, or not in the tree yet), reading pages that are not
  /// in memory.
  /// For tests and tools: on a large notebook this is everything.
  pub fn blocks(&self) -> Result<Vec<BlockState>, StoreError> {
    let mut ids: BTreeSet<PageId> = self.state.pages.keys().copied().collect();
    ids.extend(self.pages.hashes.keys());
    ids.extend(self.pages.staged.iter().filter(|(_, h)| h.is_some()).map(|(p, _)| *p));
    let mut out = Vec::new();
    for id in ids {
      if let Some(d) = self.read_page(id)?.filter(|d| !d.trash) {
        out.extend(d.blocks.into_values().map(std::sync::Arc::unwrap_or_clone));
      }
    }
    Ok(out)
  }

  /// The page of a block, also when its page is not in memory (or is deleted); `None` for a deleted or unknown block.
  pub fn block_page(&self, id: BlockId) -> Result<Option<PageId>, StoreError> {
    if let Some(p) = self.state.block_page(id) {
      return Ok(Some(p));
    }
    if self.cache.is_none() || self.state.meta.deleted.contains(&id.0) {
      return Ok(None);
    }
    if let Some(p) = self.pages.pending_blocks.get(&id) {
      return Ok(Some(*p));
    }
    match (&self.pages.blocks, self.pages.blocks_hash) {
      (Some(index), _) => Ok(index.get(id)),
      (None, Some(hash)) => {
        let index = self
          .read_blocks(&hash)
          .inspect_err(|e| self.note_unreadable(e, "blocks of pages not in memory are not found"));
        Ok(index.map_err(StoreError::Cache)?.get(id))
      }
      (None, None) => Ok(None),
    }
  }

  /// A block, also when its page is not in memory (or is deleted), without loading the page.
  pub fn block(&self, id: BlockId) -> Result<Option<BlockState>, StoreError> {
    if let Some(b) = self.state.block(id) {
      return Ok(Some(b.clone()));
    }
    let Some(page) = self.block_page(id)? else {
      return Ok(None);
    };
    Ok(
      self
        .read_page(page)?
        .and_then(|mut d| d.blocks.remove(&id))
        .map(std::sync::Arc::unwrap_or_clone),
    )
  }

  /// Loads what a deleted block was when it was deleted, with what others did to it since, see
  /// [`Store::deleted_block`]. False if there is nothing of it to restore.
  pub fn load_deleted(&mut self, block: BlockId) -> Result<bool, StoreError> {
    if !self.state.meta.deleted.contains(&block.0) {
      return Ok(false);
    }
    let mut home = Vec::new();
    self.rebuilding_on_cache_error(|s| s.load_home(block, &mut home))?;
    Ok(!home.is_empty())
  }

  /// A deleted block that [`Store::load_deleted`] found.
  pub fn deleted_block(&self, block: BlockId) -> Option<&BlockState> {
    let deleted = self.state.meta.deleted.contains(&block.0);
    let block = self.state.any_block(block).filter(|_| deleted);
    block.map(std::sync::Arc::as_ref)
  }

  /// [`PageData::stroke_order`] of a [`Store::deleted_block`].
  pub fn deleted_stroke_order(&self, block: BlockId) -> Option<Vec<StrokeId>> {
    self.deleted_block(block)?;
    self.state.pages.get(&self.state.home(block)?)?.stroke_order(block)
  }

  /// Loads the page of `block` and returns it.
  pub fn load_block(&mut self, block: BlockId) -> Result<Option<PageId>, StoreError> {
    if self.state.block_page(block).is_none() && self.state.meta.deleted.contains(&block.0) {
      return Ok(None);
    }
    let (page, _) = self.rebuilding_on_cache_error(|s| s.resolve_home(block))?;
    if let Some(page) = page {
      self.load_page(page)?;
    }
    Ok(page)
  }

  /// Loads a page into memory (it stays until the page cache needs the room; see [`Store::pin_page`]). Moves no other
  /// page out, so pages a caller loaded for one operation stay; a rebuild from the logs may leave more pages in memory
  /// until the next [`Store::pin_page`] or [`Store::refresh`].
  pub fn load_page(&mut self, id: PageId) -> Result<(), StoreError> {
    self.rebuilding_on_cache_error(|s| s.ensure_loaded(id)).map(|_| ())
  }

  /// Runs `f`; on a cache error rebuilds from the logs and runs it again, and should that fail on the cache too (a
  /// page the rebuild moved out does not read back), rebuilds once more keeping every page in memory. True if it
  /// rebuilt.
  fn rebuilding_on_cache_error<T>(
    &mut self,
    mut f: impl FnMut(&mut Self) -> Result<T, StoreError>,
  ) -> Result<(T, bool), StoreError> {
    let mut rebuilt = false;
    loop {
      match f(self) {
        Err(StoreError::Cache(msg)) if !self.pages.rebuilding && !(rebuilt && self.pages.memory_only) => {
          if rebuilt {
            self.staged_damaged.store(true, Ordering::Relaxed);
          }
          self.cache_failed(&msg)?;
          rebuilt = true;
        }
        r => return r.map(|v| (v, rebuilt)),
      }
    }
  }

  /// Loads and keeps `id` in memory (the page being shown or edited); the page pinned before may be moved out, as
  /// may every other page beyond the page cache budget.
  pub fn pin_page(&mut self, id: Option<PageId>) -> Result<(), StoreError> {
    self.pages.pinned = id;
    if let Some(id) = id {
      self.load_page(id)?;
    }
    self.evict_to(self.pages.budget);
    Ok(())
  }

  /// The `text_update` operation that changes text block `block` to `new`; `None` when the block cannot merge per
  /// character (then replace the content with `update_block`) or nothing changed.
  pub fn text_update(&mut self, block: BlockId, new: &TextContent) -> Result<Option<Op>, StoreError> {
    if !self.load_deleted(block)? {
      self.load_block(block)?;
    }
    Ok(self.state.text_update(block, new))
  }

  /// Somebody started to type into `block`: works out on another thread what the first [`Store::text_update`] of a long
  /// text needs, which takes longer than a frame. Without it, or before that is done, `text_update` does it itself.
  pub fn prepare_text_update(&mut self, block: BlockId) {
    #[cfg(not(target_arch = "wasm32"))]
    self.state.prepare_text(block);
    #[cfg(target_arch = "wasm32")]
    let _ = block;
  }

  /// [`Store::text_update`] for `new` typed into `base`, which was merged with what `block` holds now
  /// ([`Store::rebase_text`]). Text of `base` that is missing here goes along, and is there once if it arrives after
  /// all. Several operations then; none in the same cases as there.
  pub fn text_update_from(
    &mut self,
    block: BlockId,
    base: &TextBase,
    new: &TextContent,
  ) -> Result<Vec<Op>, StoreError> {
    self.load_block(block)?;
    Ok(self.state.text_update_from(block, base, new))
  }

  /// The text of `block` for [`Store::rebase_text`]; `None` if it is no text block.
  pub fn text_base(&mut self, block: BlockId) -> Result<Option<TextBase>, StoreError> {
    self.load_block(block)?;
    Ok(self.state.text_base(block))
  }

  /// Which characters text block `block` has now; `None` if it cannot merge per character.
  pub fn text_names(&mut self, block: BlockId) -> Result<Option<TextNames>, StoreError> {
    self.load_block(block)?;
    Ok(self.state.text_names(block))
  }

  /// Whether `names` still are what [`Store::text_names`] gives for `block`, which takes longer.
  pub fn same_text_names(&self, block: BlockId, names: &TextNames) -> bool {
    self.state.same_text_names(block, names)
  }

  /// The text of `block` as the last write that failed was to write it as a whole, with `content`: that may have reached
  /// the log all the same. What is typed into it is merged once, whether it did or not.
  pub fn failed_text_base(&self, block: BlockId, content: TextContent) -> TextBase {
    let id = self.failed_texts.iter().rfind(|t| t.0 == block).map(|t| t.1);
    TextBase::written(id, content)
  }

  /// Whether `base` is still what [`Store::text_base`] gives for `block`.
  pub fn same_text_base(&self, block: BlockId, base: &TextBase) -> bool {
    self.state.same_text_base(block, base)
  }

  /// `typed`, an edit of `base` that is not written yet, merged with what `block` holds now; `None` if they cannot
  /// merge. Changes nothing here.
  pub fn rebase_text(
    &mut self,
    block: BlockId,
    base: &TextBase,
    typed: &TextContent,
  ) -> Result<Option<TextBase>, StoreError> {
    self.load_block(block)?;
    Ok(self.state.rebase_text(block, base, typed))
  }

  /// Number of pages in memory.
  pub fn loaded_page_count(&self) -> usize {
    self.state.pages.values().filter(|d| !d.trash).count()
  }

  /// Approximate memory of the pages in memory.
  pub fn cached_page_bytes(&self) -> usize {
    self.state.pages.values().map(PageData::approx_bytes).sum()
  }

  /// Memory for the pages in memory, applied when a page is pinned and after a refresh; the pinned page stays even
  /// when it alone is larger.
  pub fn set_page_cache_budget(&mut self, bytes: usize) {
    self.pages.budget = bytes;
  }

  /// At most `pages` pages in memory (the pinned one always stays), applied like [`Store::set_page_cache_budget`];
  /// for hosts that keep the open page and its neighbours only, however small the pages are.
  pub fn set_page_cache_limit(&mut self, pages: usize) {
    self.pages.limit = Some(pages);
  }

  /// Whether the store was opened from a snapshot (and did not have to replay the logs since).
  pub fn cache_warm(&self) -> bool {
    self.pages.warm
  }

  /// Whether [`Store::write_snapshot`] would write anything: the snapshot is missing, older than what was applied,
  /// or pages changed since. Always false without a cache or when read-only.
  pub fn needs_snapshot(&self) -> bool {
    self.cache.is_some()
      && self.moved.is_none()
      && !self.read_only
      && (self.pages.stale || !self.pages.dirty.is_empty() || !self.pages.staged.is_empty())
  }

  /// The cache file of a page that is not in memory and its expected hash, to read and decode it elsewhere (another
  /// thread) with [`Store::decode_cached_page`]; `None` if the page is loaded or has no committed file.
  pub fn prefetch_spec(&self, id: PageId) -> Option<(String, ContentHash)> {
    if self.state.pages.contains_key(&id) || self.pages.staged.contains_key(&id) {
      return None;
    }
    let hash = self.pages.hashes.get(&id)?;
    Some((page_file(self.pages.dir.as_deref()?, id, hash), *hash))
  }

  /// A page file read for [`Store::prefetch_spec`]: `None` unless it has hash `expected` and decodes.
  pub fn decode_cached_page(bytes: &[u8], expected: ContentHash) -> Option<PageData> {
    if ContentHash::of(bytes) != expected {
      return None;
    }
    let (_, mut data) = cache_codec::decode_page(bytes).ok()?;
    data.source = Some(expected);
    Some(data)
  }

  /// Adds a page decoded with [`Store::decode_cached_page`], unless it is loaded already or no longer current.
  pub fn insert_prefetched_page(&mut self, id: PageId, data: PageData) {
    let current = data.source.is_some() && self.pages.hashes.get(&id) == data.source.as_ref();
    if current && !self.state.pages.contains_key(&id) && !self.pages.staged.contains_key(&id) {
      self.insert_loaded(id, data);
      self.evict_to(self.pages.budget);
    }
  }

  /// Number of operations applied (including skipped unknown ones); a step of several, and several that share a sequence
  /// number, count once.
  pub fn op_count(&self) -> u64 {
    self.applied.values().map(SeqSet::count).sum()
  }

  /// Everything currently skipped or incomplete: torn tails, broken segments, missing sequence ranges, plus
  /// one-off events such as an unusable snapshot.
  pub fn warnings(&self) -> Vec<Warning> {
    let mut out = self.events.clone();
    for w in self.read_failures.lock().unwrap_or_else(PoisonError::into_inner).iter() {
      if !out.contains(w) {
        out.push(w.clone());
      }
    }
    for (path, seg) in &self.segments {
      out.extend(seg.skipped.warnings().map(|message| Warning {
        path: path.clone(),
        message,
      }));
      if let Some(b) = &seg.broken {
        out.push(Warning {
          path: path.clone(),
          message: format!("unreadable, rest of the segment skipped: {b}"),
        });
      } else if seg.incomplete() {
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
          message: format!("{} (segment not synced yet?)", missing_operations(a, b)),
        });
      }
    }
    for (device, seqs) in &self.clashes {
      out.push(Warning {
        path: format!("log/{device}"),
        message: clash_text(seqs.count()),
      });
    }
    for (path, error) in &self.unreadable {
      out.push(Warning {
        path: path.clone(),
        message: format!("{error}, will retry"),
      });
    }
    for path in &self.away {
      out.push(Warning {
        path: path.clone(),
        message: "not there any more, what was read of it stays for now".into(),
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

  /// Recover complete local operations after an append error before comparing or retrying an edit: reads the logs
  /// again.
  /// Does nothing if no append failed.
  pub fn reconcile_append(&mut self) -> Result<(), StoreError> {
    if self.failed.is_none() {
      return Ok(());
    }
    // all of them: more than the last segment can have been away since
    self.read_logs()?;
    self.settle_id()?;
    match self.writable() {
      true => Ok(()),
      false => Err(StoreError::OwnLogUnreadable),
    }
  }

  /// The append that failed last, until the log was read again and [`Store::arrived`] tells what of it arrived.
  pub fn failed_append(&self) -> Option<FailedAppend> {
    self.failed.clone().map(FailedAppend)
  }

  /// How many of the `count` edits of `append` reached the log, each an operation or a step of several. To be asked
  /// before the next edit is written, which uses the sequence numbers of the others again. Fails if a file cannot be
  /// read again to tell: nothing is to be written until it can.
  pub fn arrived(&self, append: &FailedAppend, count: usize) -> Result<usize, StoreError> {
    let write = &append.0;
    let Some(seqs) = self.applied.get(&write.device) else {
      return Ok(0);
    };
    // somebody else can have used the same numbers: under an id that was given up, or an explicit one
    let count = count.min(self.lines_in_folder(write)?);
    Ok((write.seq..).take(count).take_while(|seq| seqs.contains(*seq)).count())
  }

  /// How many lines of `write` were read from where it put them, in its file or in a copy of that.
  fn lines_in_folder(&self, write: &FailedWrite) -> Result<usize, StoreError> {
    let lines = |data: &[u8]| {
      let (ours, theirs) = (
        write.lines.split_inclusive(|b| *b == b'\n'),
        data.split_inclusive(|b| *b == b'\n'),
      );
      let same = ours.zip(theirs).take_while(|(a, b)| a == b);
      same.filter(|(line, _)| !is_void(line)).count()
    };
    let mut most = 0;
    let written = |p: &String| *p == write.path || original_of(p).as_ref() == Some(&write.path);
    for (p, s) in self.segments.iter().filter(|(p, _)| written(p)) {
      if s.offset > write.offset
        && let Some(data) = self.storage.read_from(p, write.offset).map_err(io_err(p))?
      {
        let len = (s.offset - write.offset) as usize;
        most = most.max(lines(data.get(..len).unwrap_or(&data)));
      }
    }
    Ok(most)
  }

  fn read_logs(&mut self) -> Result<(), StoreError> {
    match self.read_new()? {
      Some(new) => self.apply_new(new, true),
      None => self.replay_all(),
    }
  }

  /// How many operations the store read since the last call or [`Store::refresh`]. An edit reads the logs too when it
  /// moves on to another device id or follows a failed one, and so does a rebuild after a cache error: whoever shows
  /// the notebook has to look again whenever this is not 0. A full replay counts as one.
  pub fn take_news(&mut self) -> usize {
    std::mem::take(&mut self.news)
  }

  /// Whether a log cannot be read right now, so that something may be missing only for the moment.
  pub fn has_unread_logs(&self) -> bool {
    self.moved.is_some() || !self.unreadable.is_empty() || !self.placeholders.is_empty()
  }

  /// Record local edits: assigns sequence numbers and clocks, appends them to this device's log, applies them. Each
  /// operation is an edit of its own: of a write that is cut off, a part of them can be there.
  /// Ink is canonicalized first ([`Op::canonicalize_ink`]): the store keeps points on a fixed grid.
  /// Paragraphs that repeat an id get another one (`text::with_unique_ids`).
  pub fn apply(&mut self, ops: Vec<Op>, now_ms: i64) -> Result<(), StoreError> {
    self.prepare_edit()?;
    self.apply_prepared(ops, now_ms)
  }

  /// Everything before an edit that may read the logs ([`Store::take_news`]): settles what a failed edit left, and
  /// makes sure that the next bytes go to the end of a log only this store writes. An edit worked out from what the
  /// store holds is worked out after this, and written with [`Store::apply_prepared`].
  pub fn prepare_edit(&mut self) -> Result<(), StoreError> {
    if self.read_only {
      return Err(StoreError::ReadOnly);
    }
    if self.moved.is_some() {
      // the header may be right again, and no refresh has run since: what was done meanwhile comes before what waited
      self.check_header()?;
      self.read_logs()?;
    }
    self.reconcile_append()?;
    self.check_own_end()?;
    self.may_append()?;
    self.write_owed()
  }

  /// [`Store::apply`] directly after [`Store::prepare_edit`]: reads nothing before the first operation is written.
  pub fn apply_prepared(&mut self, ops: Vec<Op>, now_ms: i64) -> Result<(), StoreError> {
    self.write_ops(ops, |_| true, now_ms).1
  }

  /// [`Store::apply_prepared`] for edits of several operations: one ends and the next begins at each index in `cuts`
  /// (ascending). Every reader has all operations of an edit or none of them, as each is one line of the log. Also
  /// returns how many of the edits were written before a failure.
  pub fn apply_prepared_edits(&mut self, ops: Vec<Op>, cuts: &[usize], now_ms: i64) -> (usize, Result<(), StoreError>) {
    self.write_ops(ops, |i| cuts.binary_search(&i).is_ok(), now_ms)
  }

  fn write_ops(
    &mut self,
    ops: Vec<Op>,
    begins: impl Fn(usize) -> bool,
    now_ms: i64,
  ) -> (usize, Result<(), StoreError>) {
    if self.failed.is_some()
      && let Err(e) = self.prepare_edit()
    {
      return (0, Err(e));
    }
    if let Err(e) = self.may_append() {
      return (0, Err(e));
    }
    let mut buf = Vec::with_capacity(LINE);
    let mut pending: Vec<NewOp> = Vec::with_capacity(ops.len());
    let mut applied_count = 0usize;
    let mut seen = self.new_frontier();
    let mut turns: IdMap<BlockId, u32> = IdMap::default();
    let mut ops = ops.into_iter().enumerate().peekable();
    while let Some((_, op)) = ops.next() {
      if !buf.is_empty() && self.own_size + buf.len() as u64 >= self.segment_limit {
        let flushed = pending.len();
        if let Err(e) = self.flush(&mut buf, &mut pending, now_ms) {
          return (applied_count, Err(e));
        }
        applied_count += flushed;
        if let Err(e) = self.check_own_end().and_then(|()| self.may_append()) {
          return (applied_count, Err(e));
        }
        seen = self.new_frontier();
      }
      let key = OrderKey {
        clock: self.clock + pending.len() as u64 + 1,
        device: self.device,
        seq: self.next_seq + pending.len() as u64,
      };
      let frontier = seen.take();
      let mut stamped = |mut op: Op| {
        op.canonicalize_ink();
        op.make_ids_unique();
        let turn = op.turns().map(|block| {
          let staged = turns.entry(block).or_default();
          *staged = next_turn(&op, self.state.meta.turn_of(block).max(*staged));
          *staged
        });
        let text = op.writes_text().then(random_client);
        More { text, turn, op }
      };
      let More { text, turn, op } = stamped(op);
      let mut env = Envelope {
        seq: key.seq,
        clock: key.clock,
        time: now_ms,
        missing: frontier.as_ref().map(|s| s.missing.clone()).unwrap_or_default(),
        seen: frontier.map(|s| s.seen),
        text,
        turn,
        op,
        more: Vec::new(),
      };
      if let Err(e) = self.write_checked(&mut buf, &env, &env.op) {
        return (applied_count, Err(e));
      }
      // what serializing the whole envelope gives, with each operation written while it is still in the CPU cache
      while let Some((_, op)) = ops.next_if(|(i, _)| !begins(*i)) {
        let more = stamped(op);
        buf.pop();
        match env.more.is_empty() {
          true => buf.extend_from_slice(b",\"more\":["),
          false => {
            buf.pop();
            buf.push(b',');
          }
        }
        if let Err(e) = self.write_checked(&mut buf, &more, &more.op) {
          return (applied_count, Err(e));
        }
        buf.extend_from_slice(b"]}");
        env.more.push(more);
      }
      debug_assert!(buf.ends_with(&serde_json::to_vec(&env).unwrap_or_default()));
      buf.push(b'\n');
      pending.push(NewOp {
        key,
        time: env.time,
        stamp: env.stamp(),
        seen: Frontier::new(env.seen, env.missing),
        op: NewOpBody::Op(env.op),
        more: env.more,
      });
    }
    let flushed = pending.len();
    match self.flush(&mut buf, &mut pending, now_ms) {
      Ok(()) => (applied_count + flushed, Ok(())),
      Err(e) => (applied_count, Err(e)),
    }
  }

  /// Writes `line`, which has `op`. What would not read back is refused up front: non-finite floats, which serde_json
  /// writes as `null`, and damaged text updates.
  fn write_checked(&self, buf: &mut Vec<u8>, line: &impl Serialize, op: &Op) -> Result<(), StoreError> {
    if op.has_non_finite() {
      return Err(StoreError::InvalidOp(
        "does not survive serialization (NaN or infinite number?)".into(),
      ));
    }
    if !self.state.text_reads_back(op) {
      return Err(StoreError::InvalidOp("damaged text update".into()));
    }
    Ok(serde_json::to_writer(buf, line)?)
  }

  /// The header failure reported by sync status, even when another window already holds the writer lock.
  pub fn header_error(&self) -> Option<StoreError> {
    self.moved.as_ref().map(Moved::error)
  }

  /// Why this store writes nothing now, `None` if it can: it is read-only, the folder got another format or notebook or
  /// lost its header, or this device's log cannot be read ([`Store::writable`]).
  pub fn pause_reason(&self) -> Option<StoreError> {
    match &self.moved {
      _ if self.read_only => Some(StoreError::ReadOnly),
      Some(moved) => Some(moved.error()),
      None => (!self.writable()).then_some(StoreError::OwnLogUnreadable),
    }
  }

  fn may_append(&self) -> Result<(), StoreError> {
    self.pause_reason().map_or(Ok(()), Err)
  }

  /// Looks whether the folder still holds this notebook in the format this oxnote knows: another device can have
  /// brought it to a newer one meanwhile, whose operations this store would skip. Reads the file only if its size or
  /// times say that it changed, or that it changed so lately that they do not tell.
  fn check_header(&mut self) -> Result<(), StoreError> {
    let stat = self.storage.stat(HEADER).ok().flatten();
    match stat.is_some_and(|s| s.version.is_some()) && stat == self.header {
      true => Ok(()),
      false => self.read_header(stat),
    }
  }

  /// [`Store::check_header`], whatever `stat` says: a sync client can put another header there with the size and times
  /// of the one before ([`Storage::versions_prove`]).
  fn read_header(&mut self, stat: Option<FileStat>) -> Result<(), StoreError> {
    if self.overtaken.is_none() || self.overtaken != stat {
      (self.header, self.overtaken) = (None, None);
      if let Ok(Some(bytes)) = self.storage.read(HEADER) {
        self.moved = match parse_header(&bytes) {
          Ok(id) if id == self.notebook => None,
          Ok(_) => Some(Moved::Notebook),
          Err(StoreError::UnsupportedFormat(format)) => Some(Moved::Format(format)),
          Err(StoreError::BadHeader(why)) => Some(Moved::Bad(why)),
          Err(e) => return Err(e),
        };
        self.header = stat.filter(|_| self.moved.is_none());
      } else {
        self.moved = Some(Moved::Missing);
      }
    }
    self.moved.as_ref().map_or(Ok(()), |m| Err(m.error()))
  }

  /// What the next operation names as seen, if that changed.
  fn new_frontier(&self) -> Option<Frontier> {
    let mut frontier = Frontier::default();
    for (device, seqs) in self.applied.iter().filter(|(d, _)| **d != self.device) {
      frontier.seen.extend(seqs.max().map(|s| (*device, s)));
      let missing = seqs.missing();
      if !missing.is_empty() {
        frontier.missing.insert(*device, missing);
      }
    }
    (self.conflicts.last_seen_of(self.device) != Some(&frontier)).then_some(frontier)
  }

  fn note_latest(&mut self, device: Uuid, seq: u64, clock: u64, time: i64) {
    let new = Latest { seq, clock, time };
    let latest = self.latest.entry(device).or_insert(new);
    *latest = new.max(*latest);
  }

  fn flush(&mut self, buf: &mut Vec<u8>, pending: &mut Vec<NewOp>, now_ms: i64) -> Result<(), StoreError> {
    if buf.is_empty() {
      return Ok(());
    }
    // last: whatever replaced the folder since the last refresh must not get these lines
    self.check_header()?;
    let tail = self.own_tail.as_ref();
    if tail.is_some() {
      buf.splice(..0, [VOID, b'\n']);
    }
    let known = self.segments.get(&self.own_path).map(|s| FileStat {
      len: s.offset,
      version: s.version,
    });
    let known = tail.map_or(known, |t| t.seen);
    let version = match self.storage.append_to(&self.own_path, buf, known) {
      Ok(version) => version,
      Err(e) => {
        if let Some(tail) = tail {
          buf.splice(..0, tail.bytes.iter().copied());
        }
        self.failed = Some(Arc::new(FailedWrite {
          device: self.device,
          seq: self.next_seq,
          path: self.own_path.clone(),
          offset: self.own_size,
          lines: std::mem::take(buf),
        }));
        self.failed_texts = pending.iter().flat_map(NewOp::whole_texts).collect();
        return Err(io_err(&self.own_path)(e));
      }
    };
    let seg = match self.segments.get_mut(&self.own_path) {
      Some(seg) => seg,
      None => self.segments.entry(self.own_path.clone()).or_default(),
    };
    if let Some(tail) = self.own_tail.take() {
      seg.offset += tail.bytes.len() as u64;
      seg.hash.update(&tail.bytes);
      seg.lines += 1;
      seg.torn = false;
    }
    seg.offset += buf.len() as u64;
    let end = seg.offset;
    // unknown: the one before says nothing about these bytes
    seg.version = version;
    seg.looked = version.map(|_| FileStat {
      len: seg.offset,
      version,
    });
    seg.lines += pending.len();
    seg.hash.update(buf);
    let hash = seg.hash.clone();
    if let (Some(first), 0) = (pending.first(), seg.seq) {
      self.conflicts.note_segment(first.key.device, first.key.seq);
    }
    if let Some(NewOp { key, .. }) = pending.last() {
      seg.seq = key.seq;
      self.next_seq = key.seq + 1;
      self.clock = key.clock;
      let key = *key;
      self.note_latest(key.device, key.seq, key.clock, now_ms);
    }
    self.appended = true;
    self.own_size = end;
    self.note_written_with(Some(&hash));
    buf.clear();
    self.apply_sorted(std::mem::take(pending), false)
  }

  /// Read what other devices wrote since the last read. Returns the number of operations read, 0 if nothing changed;
  /// those the store read by itself since the last call count too ([`Store::take_news`]). Incremental while they all
  /// sort after what is applied and the files still hold what was read of them, a full replay otherwise. Files that did
  /// not change are not read. If the folder got another format or notebook, it fails and edits pause
  /// ([`Store::pause_reason`]).
  pub fn refresh(&mut self) -> Result<usize, StoreError> {
    let was_writable = self.writable();
    let (installation, device) = (&self.installation, self.device);
    let forgotten = self.recorded && installation.as_ref().is_some_and(|i| !i.knows(self.notebook, device));
    let mut own = false;
    self.only_new = self.checks_apart && self.failed.is_none();
    let new = self.read_new();
    self.only_new = false;
    match new? {
      Some(new) => {
        own = new.iter().any(|o| o.key.device == self.device);
        self.apply_new(new, true)?;
      }
      None => self.replay_all()?,
    }
    // a line of another installation that has not fully arrived must not be continued
    let current = self.segments.get(&self.own_path);
    let other_end = current.is_some_and(|s| match &self.own_tail {
      // the next append compares its bytes
      Some(_) => s.offset != self.own_size,
      None => s.torn || s.broken.is_some() || s.offset != self.own_size,
    });
    let gone = self.away.iter().any(|p| device_of(p) == Some(self.device));
    if !was_writable || !self.writable() || self.failed.is_some() || own || other_end || gone || forgotten {
      self.settle_id()?;
    }
    if self.may_append().is_ok() {
      self.write_owed()?;
    }
    self.evict_to(self.pages.budget);
    Ok(self.take_news())
  }

  /// Tries again to write, after the store opened read-only because another process wrote. Reads the folder first.
  /// Returns whether it can write now.
  pub fn retry_writing(&mut self) -> Result<bool, StoreError> {
    if self.read_only {
      self.read_only = false;
      self.running = false;
      self.read_as = None;
      let read = match self.read_new() {
        Ok(Some(new)) => self.apply_new(new, true),
        Ok(None) => self.replay_only().map(|()| self.news += 1),
        Err(e) => Err(e),
      };
      if let Err(e) = read.and_then(|()| self.settle_id()) {
        self.read_only = true;
        return Err(e);
      }
      self.running = !self.read_only;
      self.could_write |= self.running;
    }
    Ok(!self.read_only)
  }

  /// [`Store::refresh`] for a storage that is a copy of the folder and is written back from time to time (the web),
  /// after somebody else changed this device's log in the folder. `swap` makes the copy equal to the folder; called
  /// again it puts back what was there. `saved` tells how many bytes of an own segment were written back, `before` how
  /// many it had when this session began.
  ///
  /// The store then finds its log as if it had written only what was saved. What this session wrote and no file of the
  /// log holds is written again, at the end of the log that is its own now.
  ///
  /// Fails with [`StoreError::OwnLogUnreadable`] and leaves everything as it was, `swap` included, if this device's log
  /// cannot be read in the folder. Only a header of another format or notebook, or a broken one, counts all the same:
  /// edits pause ([`Store::pause_reason`]) until `swap` brings the next one. After any other failure the store still has what it could not write, and does so
  /// with the next refresh or edit that can.
  pub fn follow_folder(
    &mut self,
    saved: impl Fn(&str) -> u64,
    before: impl Fn(&str) -> u64,
    mut swap: impl FnMut(&mut S),
  ) -> Result<usize, StoreError> {
    let old = self.device;
    let mut owed: Vec<Owed> = Vec::new();
    let mut end: Option<OwnLog> = None;
    let own: Vec<(u32, u64)> = self.plain_segments(old).map(|(n, s)| (n, s.offset)).collect();
    for (n, len) in own.into_iter().filter(|_| !self.read_only) {
      let path = segment_path(old, n);
      let (saved, before) = (saved(&path).min(len), before(&path).min(len));
      if before == len {
        continue;
      }
      let mut data = self.storage.read(&path).map_err(io_err(&path))?.unwrap_or_default();
      // what a failed append left behind it is no operation
      data.truncate(len as usize);
      if saved < len && end.is_none() {
        let (there, unsaved) = data.split_at_checked(saved as usize).unwrap_or_default();
        end = Some(OwnLog {
          seq: first_seq(unsaved).unwrap_or(self.next_seq).saturating_sub(1),
          segment: n,
          len: saved,
          hash: PrefixHash::of(there),
          before: self.hash_before(old, n),
          open: true,
        });
      }
      let session = data.get(before as usize..).unwrap_or_default();
      for line in session.split_inclusive(|b| *b == b'\n') {
        if !is_void(line) && !line.trim_ascii().is_empty() {
          let env: Envelope = serde_json::from_slice(line)?;
          owed.push(Owed {
            line: line.to_vec(),
            tried: BTreeMap::new(),
            device: old,
            seen: self.conflicts.seen_at(old, env.seq).cloned().unwrap_or_default(),
            env,
          });
        }
      }
    }
    swap(&mut self.storage);
    if !self.own_log_reads() {
      self.keep_header_of(&mut swap);
      return Err(StoreError::OwnLogUnreadable);
    }
    self.owed.append(&mut owed);
    if let (Some(end), Some(written)) = (end, &mut self.written) {
      // the numbers after it are in no file: they are free again
      self.next_seq = end.seq + 1;
      *written = end;
    }
    let news = self.refresh()?;
    if !self.owed.is_empty() {
      self.may_append()?;
    }
    Ok(news)
  }

  /// Swaps back, and stays paused if the header that was there does not fit.
  fn keep_header_of(&mut self, swap: &mut impl FnMut(&mut S)) {
    let before = self.moved.clone();
    let there = self.storage.stat(HEADER).ok().flatten();
    let _ = self.read_header(there);
    if matches!(self.moved, Some(Moved::Missing)) {
      self.moved = before;
    }
    swap(&mut self.storage);
    self.header = None;
    self.overtaken = match self.moved {
      Some(_) => self.storage.stat(HEADER).ok().flatten(),
      None => None,
    };
  }

  /// Whether operations of this device are in no file, because writing them again after [`Store::follow_folder`] failed.
  pub fn has_unwritten_ops(&self) -> bool {
    !self.owed.is_empty()
  }

  /// Whether the storage has every file of this device's log, as far as it lists them.
  fn own_log_reads(&self) -> bool {
    let there = |r: io::Result<Vec<String>>| match r {
      Err(e) if e.kind() == io::ErrorKind::NotFound => Some(Vec::new()),
      r => r.ok(),
    };
    let Some(dirs) = there(self.storage.list("log")) else {
      return false;
    };
    let mut own = dirs.iter().filter(|d| folder_device(d) == Some(self.device));
    !self.offline()
      && own.all(|dir| {
        let dir = format!("log/{dir}");
        there(self.storage.list(&dir)).is_some_and(|names| {
          names.iter().all(|name| match placeholder_target(&dir, name) {
            Some(real) => names.iter().any(|n| real.ends_with(&format!("/{n}"))),
            None => segment_number(name).is_none() || self.storage.len(&format!("{dir}/{name}")).is_ok(),
          })
        })
      })
  }

  /// Writes what [`Store::follow_folder`] took out of the log and no file of it holds at the end of the own log, each
  /// operation with what it had seen. Texts keep their ids: later updates name them.
  fn write_owed(&mut self) -> Result<(), StoreError> {
    if self.owed.is_empty() {
      return Ok(());
    }
    let found = self.owed_found();
    let mut found = found.into_iter();
    self.owed.retain(|_| !found.next().unwrap_or(false));
    let mut known: BTreeMap<Uuid, u64> = BTreeMap::new();
    let mut time = 0;
    let (mut buf, mut pending) = (Vec::new(), Vec::new());
    for (i, o) in self.owed.iter_mut().enumerate() {
      let mut env = o.env.clone();
      env.seq = self.next_seq + i as u64;
      env.clock = self.clock + 1 + i as u64;
      if o.device != self.device {
        let first = !known.contains_key(&o.device);
        let known = *known.entry(o.device).or_insert(o.env.seq.saturating_sub(1));
        if first || env.seen.is_some() {
          let mut seen = o.seen.clone();
          if known > 0 {
            seen.seen.insert(o.device, known);
          }
          (env.seen, env.missing) = (Some(seen.seen), seen.missing);
        }
      }
      time = env.time;
      let mut line = serde_json::to_vec(&env)?;
      line.push(b'\n');
      buf.extend_from_slice(&line);
      o.tried.insert(self.device, line);
      pending.push(NewOp {
        key: OrderKey {
          clock: env.clock,
          device: self.device,
          seq: env.seq,
        },
        time,
        stamp: env.stamp(),
        seen: Frontier::new(env.seen, env.missing),
        op: NewOpBody::Op(env.op),
        more: env.more,
      });
    }
    let count = pending.len();
    self.flush(&mut buf, &mut pending, time)?;
    self.owed.clear();
    self.news += count;
    Ok(())
  }

  /// Which of [`Store::owed`] some file of the logs they were written to, or tried to, holds.
  fn owed_found(&self) -> Vec<bool> {
    let (mut at, mut ids) = (HashMap::new(), BTreeSet::from([self.device]));
    for (i, o) in self.owed.iter().enumerate() {
      let tried = o.tried.iter().map(|(id, line)| (*id, line));
      for (id, line) in tried.chain([(o.device, &o.line)]) {
        at.insert(line.as_slice(), i);
        ids.insert(id);
      }
    }
    let mut found = vec![false; self.owed.len()];
    let own = |p: &&String| device_of(p).is_some_and(|d| ids.contains(&d));
    for path in self.segments.keys().filter(own) {
      let data = self.storage.read(path).ok().flatten().unwrap_or_default();
      for line in data.split_inclusive(|b| *b == b'\n') {
        if let Some(found) = at.get(line).and_then(|i| found.get_mut(*i)) {
          *found = true;
        }
      }
    }
    found
  }

  /// Store asset bytes under their hash (no-op if present) and return the hash. Register the metadata with an
  /// [`Op::AddAsset`].
  pub fn put_asset(&mut self, data: &[u8]) -> Result<ContentHash, StoreError> {
    if self.read_only {
      return Err(StoreError::ReadOnly);
    }
    self.check_header()?;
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

  // ---- snapshot cache

  fn own_dir(&self) -> String {
    format!("v4/{}", self.device)
  }

  fn staged_file(&self, id: PageId) -> String {
    let dir = self.cache.as_ref().map_or("staged", |c| c.staged.as_str());
    format!("{dir}/{}.bin", id.0)
  }

  /// Reads a cache file and checks it has `hash`.
  fn read_checked(&self, path: &str, hash: &ContentHash) -> Result<Vec<u8>, String> {
    let cache = self.cache.as_ref().ok_or("no cache")?;
    let bytes = cache
      .read(path)
      .map_err(|e| format!("{path}: {e}"))?
      .ok_or_else(|| format!("{path} is missing"))?;
    if ContentHash::of(&bytes) != *hash {
      return Err(format!("{path} is damaged (hash mismatch)"));
    }
    Ok(bytes)
  }

  fn read_blocks(&self, hash: &ContentHash) -> Result<BlockIndex, String> {
    let dir = self.pages.dir.as_deref().ok_or("no snapshot")?;
    let path = blocks_file(dir, hash);
    let bytes = self.read_checked(&path, hash)?;
    BlockIndex::decode(bytes).map_err(|e| format!("{path}: {e}"))
  }

  /// A stored page that is not in memory: staged, else committed. `None` if it has no blocks.
  fn fetch(&self, id: PageId) -> Result<Option<PageData>, String> {
    if self.cache.is_none() {
      return Ok(None);
    }
    let (path, hash) = match self.pages.staged.get(&id) {
      Some(None) => return Ok(None),
      Some(Some(hash)) => (self.staged_file(id), *hash),
      None => match (self.pages.hashes.get(&id), self.pages.dir.as_deref()) {
        (Some(hash), Some(dir)) => (page_file(dir, id, hash), *hash),
        (Some(_), None) => return Err("page file without a snapshot".into()),
        (None, _) => return Ok(None),
      },
    };
    let staged = self.pages.staged.contains_key(&id);
    let read = self.read_checked(&path, &hash).and_then(|bytes| {
      let (page, mut data) = cache_codec::decode_page(&bytes).map_err(|e| format!("{path}: {e}"))?;
      if page != id {
        return Err(format!("{path} holds another page"));
      }
      data.source = Some(hash);
      Ok(data)
    });
    if staged && let Some(cache) = &self.cache {
      match &read {
        // in use: another process's cleanup goes by the newest file time
        Ok(_) => {
          let _ = cache.touch(&path);
        }
        // removed by another process's cleanup after a long pause: a rebuild writes it again
        Err(_) if matches!(cache.len(&path), Ok(None)) => {}
        Err(_) => self.staged_damaged.store(true, Ordering::Relaxed),
      }
    }
    read.map(Some)
  }

  fn has_stored(&self, id: PageId) -> bool {
    match self.pages.staged.get(&id) {
      Some(entry) => entry.is_some(),
      None => self.pages.hashes.contains_key(&id),
    }
  }

  fn touch(&mut self, id: PageId) {
    self.pages.tick += 1;
    self.pages.lru.insert(id, self.pages.tick);
  }

  fn insert_loaded(&mut self, id: PageId, data: PageData) {
    self.state.insert_page(id, data);
    self.touch(id);
  }

  /// Loads `id` (a page without stored blocks loads empty). [`StoreError::Cache`] if its file is unusable.
  fn ensure_loaded(&mut self, id: PageId) -> Result<(), StoreError> {
    if self.state.pages.contains_key(&id) {
      self.touch(id);
      return Ok(());
    }
    let data = self.fetch(id).map_err(StoreError::Cache)?.unwrap_or_default();
    self.insert_loaded(id, data);
    Ok(())
  }

  /// The [`State::home`] of a block, keeping the blocks file in memory until the ops are applied.
  fn resolve_home(&mut self, id: BlockId) -> Result<Option<PageId>, StoreError> {
    if let Some(p) = self.state.home(id) {
      return Ok(Some(p));
    }
    if self.cache.is_none() {
      return Ok(None);
    }
    if let Some(p) = self.pages.pending_blocks.get(&id) {
      return Ok(Some(*p));
    }
    let Some(hash) = self.pages.blocks_hash else {
      return Ok(None);
    };
    if self.pages.blocks.is_none() {
      self.pages.blocks = Some(self.read_blocks(&hash).map_err(StoreError::Cache)?);
    }
    Ok(self.pages.blocks.as_ref().and_then(|b| b.get(id)))
  }

  /// Loads the [`State::home`] of a block and adds it to `out`.
  fn load_home(&mut self, id: BlockId, out: &mut Vec<PageId>) -> Result<(), StoreError> {
    if let Some(home) = self.resolve_home(id)?.filter(|p| !out.contains(p)) {
      self.ensure_loaded(home)?;
      out.push(home);
    }
    Ok(())
  }

  /// A cache file is unusable: say so and rebuild from the logs. Moves no page out after the replay: the caller still
  /// needs what it was loading.
  fn cache_failed(&mut self, msg: &str) -> Result<(), StoreError> {
    if self.staged_damaged.swap(false, Ordering::Relaxed) {
      self.pages.memory_only = true;
      self.event(
        "snapshot cache",
        &format!("{msg}, rebuilt from the logs keeping every page in memory"),
      );
    } else {
      self.event("snapshot cache", &format!("{msg}, rebuilt from the logs"));
    }
    self.replay_all()
  }

  /// Moves the least recently used pages other than the pinned one out of memory until the rest fits `limit`;
  /// changed ones go to `staged/` first. Without a cache every page stays.
  fn evict_to(&mut self, limit: usize) {
    if self.cache.is_none() || self.pages.memory_only {
      return;
    }
    let mut total = self.cached_page_bytes();
    let mut count = self.loaded_page_count();
    let max = self.pages.limit.unwrap_or(usize::MAX);
    if total <= limit && count <= max {
      return;
    }
    let mut order: Vec<(u64, PageId)> = self
      .state
      .pages
      .keys()
      .filter(|p| Some(**p) != self.pages.pinned)
      // a read-only store keeps changed pages: moving them out would write the cache
      .filter(|p| !(self.read_only && self.pages.dirty.contains(*p)))
      .map(|p| (self.pages.lru.get(p).copied().unwrap_or(0), *p))
      .collect();
    order.sort_unstable();
    for (_, id) in order {
      if total <= limit && count <= max {
        break;
      }
      let data = self.state.pages.get(&id);
      let (bytes, trash) = data.map_or((0, false), |d| (d.approx_bytes(), d.trash));
      if !self.evict(id) {
        break;
      }
      total = total.saturating_sub(bytes);
      count -= usize::from(!trash);
    }
  }

  /// False if a changed page could not be written to `staged/` (it then stays in memory).
  fn evict(&mut self, id: PageId) -> bool {
    if self.pages.dirty.contains(&id) {
      let path = self.staged_file(id);
      let staged = match self.state.pages.get(&id) {
        None => None,
        Some(data) if data.is_empty() => {
          if let Some(cache) = &mut self.cache {
            let _ = cache.remove(&path);
          }
          Some(None)
        }
        Some(data) => {
          let written = cache_codec::encode_page(id, data)
            .map_err(|e| e.to_string())
            .and_then(|(bytes, hash)| {
              let cache = self.cache.as_mut().ok_or("no cache")?;
              cache.replace(&path, &bytes).map_err(|e| e.to_string())?;
              Ok(hash)
            });
          match written {
            Ok(hash) => Some(Some(hash)),
            Err(e) => {
              self.event(&format!("snapshot cache: {path}"), &format!("{e}, page kept in memory"));
              return false;
            }
          }
        }
      };
      if let Some(entry) = staged {
        self.pages.staged.insert(id, entry);
      }
      self.pages.dirty.remove(&id);
    }
    self.conflicts.settle_page(id, &self.state);
    self.state.remove_page(id);
    self.pages.lru.remove(&id);
    true
  }

  /// During a replay, after `count` ops: moves pages out once they hold more than the spill limit.
  fn maybe_spill(&mut self, count: usize) {
    self.pages.since_spill += count;
    if self.pages.since_spill < SPILL_EVERY || self.cache.is_none() {
      return;
    }
    self.pages.since_spill = 0;
    let limit = COLD_SPILL_BYTES.min(self.pages.budget.saturating_mul(2));
    if self.cached_page_bytes() + self.state.unread_bytes() > limit {
      self.state.read_texts();
    }
    if self.cached_page_bytes() > limit {
      self.evict_to(self.pages.budget);
    }
  }

  /// Write this device's snapshot into the cache (for faster opening; never the source of truth). Returns false
  /// when the store has no cache or the folder got another format. Copy-on-write: new page and blocks files first, `index.bin` last, then the files
  /// the new index no longer names are removed, so a crash at any point leaves a usable snapshot.
  pub fn write_snapshot(&mut self) -> Result<bool, StoreError> {
    if self.cache.is_none() || self.read_only || self.moved.is_some() {
      return Ok(false);
    }
    if self.rebuilding_on_cache_error(|s| s.write_snapshot_inner(None))?.1 {
      self.evict_to(self.pages.budget);
    }
    Ok(true)
  }

  fn write_snapshot_inner(&mut self, live_stage: Option<&str>) -> Result<(), StoreError> {
    let own = self.own_dir();
    let foreign = self.pages.dir.as_deref().is_some_and(|d| d != own);
    let loaded_dirty: HashSet<PageId> = self
      .pages
      .dirty
      .iter()
      .filter(|p| self.state.pages.contains_key(p))
      .copied()
      .collect();
    let mut hashes: HashMap<PageId, ContentHash> = HashMap::new();
    // 1. committed pages that did not change (copied over when the snapshot was another device's)
    let committed: Vec<(PageId, ContentHash)> = self.pages.hashes.iter().map(|(p, h)| (*p, *h)).collect();
    for (id, hash) in committed {
      if loaded_dirty.contains(&id) || self.pages.staged.contains_key(&id) {
        continue;
      }
      if foreign && let Some(dir) = self.pages.dir.clone() {
        let bytes = self
          .read_checked(&page_file(&dir, id, &hash), &hash)
          .map_err(StoreError::Cache)?;
        self.cache_write(&page_file(&own, id, &hash), &bytes)?;
      }
      hashes.insert(id, hash);
    }
    // 2. changed pages in memory
    for id in &loaded_dirty {
      let Some(data) = self.state.pages.get(id) else { continue };
      if data.is_empty() {
        continue;
      }
      let (bytes, hash) = cache_codec::encode_page(*id, data).map_err(|e| StoreError::Cache(e.to_string()))?;
      if foreign || self.pages.hashes.get(id) != Some(&hash) {
        self.cache_write(&page_file(&own, *id, &hash), &bytes)?;
      }
      hashes.insert(*id, hash);
    }
    // 3. changed pages moved out of memory
    let staged: Vec<(PageId, Option<ContentHash>)> = self.pages.staged.iter().map(|(p, h)| (*p, *h)).collect();
    for (id, entry) in staged {
      if loaded_dirty.contains(&id) {
        continue;
      }
      let Some(hash) = entry else { continue };
      let (from, to) = (self.staged_file(id), page_file(&own, id, &hash));
      if let Some(dir) = live_stage {
        // The editor can still read or replace this spill. Never move it or publish a newer version under this hash.
        let bytes = self
          .read_checked(&format!("{dir}/{}.bin", id.0), &hash)
          .map_err(StoreError::Cache)?;
        self.cache_write(&to, &bytes)?;
      } else if let Some(cache) = &mut self.cache {
        cache.rename(&from, &to).map_err(|e| match e.kind() {
          // moved by an earlier attempt that failed later: rebuild
          io::ErrorKind::NotFound => StoreError::Cache(format!("{from} is missing")),
          _ => io_err(&to)(e),
        })?;
      }
      hashes.insert(id, hash);
    }
    // 4. blocks
    let blocks_hash = if foreign || !self.pages.pending_blocks.is_empty() {
      let mut entries: HashMap<BlockId, PageId> = match (&self.pages.blocks, self.pages.blocks_hash) {
        (Some(index), _) => index.iter().collect(),
        (None, Some(hash)) => self.read_blocks(&hash).map_err(StoreError::Cache)?.iter().collect(),
        (None, None) => HashMap::new(),
      };
      entries.extend(&self.pages.pending_blocks);
      if entries.is_empty() {
        None
      } else {
        let mut list: Vec<(BlockId, PageId)> = entries.into_iter().collect();
        let bytes = cache_codec::encode_blocks(&mut list);
        let hash = ContentHash::of(&bytes);
        self.cache_write(&blocks_file(&own, &hash), &bytes)?;
        Some(hash)
      }
    } else {
      self.pages.blocks_hash
    };
    // 5. the index, last
    let head = serde_json::to_vec(&IndexHeadRef {
      notebook: self.notebook,
      last: self.last,
      clock: self.clock,
      applied: &self.applied,
      clashes: &self.clashes,
      segments: &self.segments,
      latest: &self.latest,
      meta: &self.state.meta,
      trash: self.state.open_trash,
      conflicts: &self.conflicts,
    })?;
    let mut deleted: Vec<Uuid> = self.state.meta.deleted.iter().copied().collect();
    deleted.sort_unstable();
    let mut turns: Vec<(Uuid, u32)> = self.state.meta.turns.iter().map(|(b, t)| (*b, *t)).collect();
    turns.sort_unstable();
    let mut pages: Vec<(PageId, ContentHash)> = hashes.iter().map(|(p, h)| (*p, *h)).collect();
    pages.sort_unstable();
    let index = cache_codec::encode_index(&IndexParts {
      head,
      deleted,
      turns,
      pages,
      blocks: blocks_hash,
    });
    self.cache_write(&format!("{own}/index.bin"), &index)?;
    // 6. what the new index does not name
    let mut keep: HashSet<String> = hashes.iter().map(|(p, h)| page_file(&own, *p, h)).collect();
    let keep_blocks = blocks_hash.map(|h| blocks_file(&own, &h));
    // The live editor still uses the previous generation until it accepts the result.
    let live_blocks = if live_stage.is_some() && !foreign {
      keep.extend(self.pages.hashes.iter().map(|(p, h)| page_file(&own, *p, h)));
      self.pages.blocks_hash.map(|h| blocks_file(&own, &h))
    } else {
      None
    };
    if let Some(cache) = &mut self.cache {
      let now = now_secs();
      let mut remove: Vec<String> = Vec::new();
      for name in cache.list(&format!("{own}/pages")).unwrap_or_default() {
        let path = format!("{own}/pages/{name}");
        if (page_blob(&name) && !keep.contains(&path)) || abandoned_temp(&cache.storage, &path, page_blob, now) {
          remove.push(path);
        }
      }
      let mine = &cache.staged;
      remove.extend(
        cache
          .list(mine)
          .unwrap_or_default()
          .into_iter()
          .map(|n| format!("{mine}/{n}")),
      );
      for name in cache.list(&own).unwrap_or_default() {
        let path = format!("{own}/{name}");
        let named = Some(&path) == keep_blocks.as_ref() || Some(&path) == live_blocks.as_ref();
        if (blocks_blob(&name) && !named)
          || abandoned_temp(&cache.storage, &path, |n| index_blob(n) || blocks_blob(n), now)
        {
          remove.push(path);
        }
      }
      for path in remove {
        let _ = cache.remove(&path);
      }
    }
    self.remove_stale_staged(live_stage);
    self.install_snapshot(hashes, blocks_hash, own);
    Ok(())
  }

  fn install_snapshot(&mut self, hashes: HashMap<PageId, ContentHash>, blocks_hash: Option<ContentHash>, own: String) {
    let p = &mut self.pages;
    p.hashes = hashes;
    p.staged.clear();
    p.dirty.clear();
    p.pending_blocks.clear();
    p.blocks_hash = blocks_hash;
    p.blocks = None;
    p.dir = Some(own);
    p.stale = false;
    for (id, data) in &mut self.state.pages {
      data.source = p.hashes.get(id).copied();
    }
  }

  /// Removes the moved-out pages of processes that ended without cleaning up (a crash), of every device.
  fn remove_stale_staged(&mut self, live_stage: Option<&str>) {
    let Some(cache) = &mut self.cache else { return };
    let now = now_secs();
    let mut remove = Vec::new();
    for device in cache.list("v4").unwrap_or_default() {
      let dir = format!("v4/{device}/staged");
      for name in cache.list(&dir).unwrap_or_default() {
        let path = format!("{dir}/{name}");
        if path != cache.staged
          && Some(path.as_str()) != live_stage
          && staged_is_stale(&cache.storage, &dir, &name, now)
        {
          remove.extend(tree_files(&cache.storage, &path));
        }
      }
    }
    for path in remove {
      let _ = cache.remove(&path);
    }
  }

  fn cache_write(&mut self, path: &str, data: &[u8]) -> Result<(), StoreError> {
    match &mut self.cache {
      Some(cache) => cache.replace(path, data).map_err(io_err(path)),
      None => Ok(()),
    }
  }

  fn load_snapshot(&mut self) -> Result<bool, StoreError> {
    let Some(cache) = &self.cache else {
      return Ok(false);
    };
    let root = cache.list("").map_err(io_err("snapshot cache"))?;
    let mut dirs = cache.list("v4").map_err(io_err("snapshot cache"))?;
    let own = self.device.to_string();
    dirs.retain(|d| Uuid::parse_str(d).is_ok_and(|u| u.to_string() == *d));
    dirs.sort_by_key(|d| *d != own);
    for name in root.iter().filter(|n| is_legacy_snapshot(n)) {
      self.event(
        &format!("snapshot cache: {name}"),
        "snapshot of an older version, ignored (rebuilt from the logs)",
      );
    }
    for d in dirs {
      let dir = format!("v4/{d}");
      let path = format!("snapshot cache: {dir}/index.bin");
      let Some(cache) = &self.cache else { break };
      let Some(bytes) = cache.read(&format!("{dir}/index.bin")).map_err(io_err(&path))? else {
        continue;
      };
      match self.use_snapshot(&dir, &bytes)? {
        Ok(()) => return Ok(true),
        Err(message) => self.event(&path, &message),
      }
    }
    Ok(false)
  }

  /// Starts from the snapshot in `dir` if it is usable, else says why not.
  fn use_snapshot(&mut self, dir: &str, bytes: &[u8]) -> Result<Result<(), String>, StoreError> {
    let parts = match cache_codec::decode_index(bytes) {
      Ok(p) => p,
      Err(cache_codec::CodecError::Format(_)) => return Ok(Err("snapshot of another format, ignored".into())),
      Err(e) => return Ok(Err(format!("unreadable snapshot ignored: {e}"))),
    };
    let mut head: IndexHead = match serde_json::from_slice(&parts.head) {
      Ok(h) => h,
      Err(e) => return Ok(Err(format!("unreadable snapshot ignored: {e}"))),
    };
    if head.notebook != self.notebook {
      return Ok(Err("snapshot of another notebook or format, ignored".into()));
    }
    // a snapshot of a different copy of this notebook (or of a folder that lost data) does not fit
    let outdated = match self.check_segments(&mut head.segments)? {
      Ok(outdated) => outdated,
      Err(seg) => return Ok(Err(format!("does not match {seg} in this folder, ignored"))),
    };
    if let Some(cache) = &self.cache {
      let files = parts
        .pages
        .iter()
        .map(|(p, h)| page_file(dir, *p, h))
        .chain(parts.blocks.map(|h| blocks_file(dir, &h)));
      for file in files {
        if !matches!(cache.len(&file), Ok(Some(_))) {
          return Ok(Err(format!("{file} is missing, snapshot ignored")));
        }
      }
    }
    let mut meta = head.meta;
    meta.deleted = parts.deleted.into_iter().collect();
    meta.turns = parts.turns.into_iter().collect();
    self.state = State::default();
    self.state.open_trash = head.trash;
    self.state.meta = meta;
    self.last = head.last;
    self.clock = head.clock;
    self.applied = head.applied;
    self.clashes = head.clashes;
    self.segments = head.segments;
    self.latest = head.latest;
    self.conflicts = head.conflicts.with_notebook(self.notebook.0);
    self.conflicts.finish(&self.state);
    let own = self.own_dir();
    let p = &mut self.pages;
    p.hashes = parts.pages.into_iter().collect();
    p.blocks_hash = parts.blocks;
    p.dir = Some(dir.to_string());
    p.stale = dir != own || outdated;
    p.warm = true;
    Ok(Ok(()))
  }

  /// Whether every segment the snapshot has read still holds the bytes it read; else the first that does not. True if
  /// more than about one segment had to be read to tell: writing the snapshot again spares the next open that.
  fn check_segments(&self, segments: &mut BTreeMap<String, SegmentRead>) -> Result<Result<bool, String>, StoreError> {
    let mut read = 0;
    for (path, seg) in segments {
      // an unreadable segment cannot be checked; refresh does once it heals
      let stat = match self.storage.stat(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
          seg.suspect = true;
          continue;
        }
        r => r.map_err(io_err(path))?,
      };
      let Some(stat) = stat.filter(|s| s.len >= seg.offset) else {
        return Ok(Err(path.clone()));
      };
      if seg.offset == 0 || seg.is_version(&stat) {
        continue;
      }
      let data = match self.storage.read(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
          seg.suspect = true;
          continue;
        }
        r => r.map_err(io_err(path))?.unwrap_or_default(),
      };
      if data.get(..seg.offset as usize).map(PrefixHash::of).as_ref() != Some(&seg.hash) {
        return Ok(Err(path.clone()));
      }
      if stat.version.is_some() {
        seg.version = stat.version;
        read += seg.offset;
      }
    }
    Ok(Ok(read > DEFAULT_SEGMENT_LIMIT))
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

  /// Forget everything read and applied (the snapshot cache files stay until the next snapshot replaces them).
  fn reset(&mut self) {
    self.note_before();
    self.events.retain(|w| !w.path.starts_with("log/"));
    // and the clients of its texts: the files may have lost what was typed here, whose numbers must not come again
    self.state = State::default();
    self.last = None;
    self.applied.clear();
    self.clashes.clear();
    self.segments.clear();
    self.latest.clear();
    self.conflicts.reset();
    self.split = false;
    self
      .read_failures
      .get_mut()
      .unwrap_or_else(PoisonError::into_inner)
      .clear();
    let p = &mut self.pages;
    p.hashes.clear();
    p.staged.clear();
    p.blocks_hash = None;
    p.blocks = None;
    p.pending_blocks.clear();
    p.dir = None;
    p.lru.clear();
    p.dirty.clear();
    p.revision += 1;
    p.stale = true;
    p.warm = false;
    p.since_spill = 0;
  }

  /// Everything again from the logs alone. Should a page this replay moved out of memory not read back, the replay
  /// starts over keeping every page in memory.
  fn replay_all(&mut self) -> Result<(), StoreError> {
    self.news += 1;
    self.replay()
  }

  /// [`Store::replay_all`] for operations that count as news already.
  fn replay(&mut self) -> Result<(), StoreError> {
    self.replay_only()?;
    // the replay read this device's log again: it may have become readable since the store opened
    self.settle_id()
  }

  fn replay_only(&mut self) -> Result<(), StoreError> {
    let news = self.news;
    let was = std::mem::replace(&mut self.pages.rebuilding, true);
    let mut result = self.replay_logs();
    if let Err(StoreError::Cache(msg)) = &result {
      let msg = format!("{msg}, rebuilt from the logs keeping every page in memory");
      self.event("snapshot cache", &msg);
      self.pages.memory_only = true;
      result = self.replay_logs();
    }
    self.pages.rebuilding = was;
    self.news = news;
    result
  }

  fn replay_logs(&mut self) -> Result<(), StoreError> {
    self.check_header()?;
    self.reset();
    let result = match self.stream_replay() {
      Ok(Streamed::All) => Ok(()),
      Ok(Streamed::Unsorted) => {
        // a device's ops are not in file order, or two writers used its id: read them all, then sort
        self.reset();
        self
          .read_new_lines()
          .and_then(|new| self.apply_sorted(new.unwrap_or_default(), true))
      }
      Err(e) => Err(e),
    };
    self.asset_looks.retain(&self.state.meta.assets);
    self.conflicts.finish(&self.state);
    result.and_then(|()| match self.pages.pinned {
      Some(p) => self.ensure_loaded(p),
      None => Ok(()),
    })
  }

  /// Applies every log one segment (with its copies) per device at a time, merging the devices in order.
  fn stream_replay(&mut self) -> Result<Streamed, StoreError> {
    struct Stream {
      device: Uuid,
      segments: VecDeque<Vec<String>>,
      buf: VecDeque<NewOp>,
      last: Option<OrderKey>,
    }
    let mut streams: Vec<Stream> = self
      .list_segments()?
      .into_iter()
      .map(|(device, segments)| Stream {
        device,
        segments: segments.into(),
        buf: VecDeque::new(),
        last: None,
      })
      .collect();
    loop {
      for i in 0..streams.len() {
        while let Some(s) = streams.get_mut(i)
          && s.buf.is_empty()
        {
          let Some(paths) = s.segments.pop_front() else { break };
          let device = s.device;
          let mut ops = Vec::new();
          for path in paths {
            self.read_segment(device, &path, &mut ops);
          }
          let ops = sort_ops(ops);
          let Some(s) = streams.get_mut(i) else { break };
          let behind = matches!((ops.first(), s.last), (Some(first), Some(last)) if first.key <= last);
          if behind || self.split {
            return Ok(Streamed::Unsorted);
          }
          s.buf = ops.into();
        }
      }
      let next = streams
        .iter_mut()
        .filter(|s| !s.buf.is_empty())
        .min_by_key(|s| s.buf.front().map(|o| o.key));
      let Some(s) = next else { break };
      let Some(op) = s.buf.pop_front() else {
        break;
      };
      s.last = Some(op.key);
      let count = 1 + op.more.len();
      self.apply_one(op)?;
      self.maybe_spill(count);
    }
    self.state.read_texts();
    self.note_cut_copies();
    Ok(Streamed::All)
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

  /// Every device's segments, recording unreadable folders and placeholders.
  fn list_segments(&mut self) -> Result<Vec<DeviceSegments>, StoreError> {
    self.unreadable.clear();
    self.placeholders.clear();
    self.away.clear();
    self.end_unseen = None;
    let mut out: BTreeMap<Uuid, BTreeMap<u32, Vec<String>>> = BTreeMap::new();
    let dirs = self.storage.list("log");
    let Some(dirs) = self.readable("log", dirs) else {
      return Ok(Vec::new());
    };
    for dir in dirs {
      let Some(device) = folder_device(&dir) else { continue };
      let dir_path = format!("log/{dir}");
      let listed = self.storage.list(&dir_path);
      // a file whose name starts with a device id
      if matches!(&listed, Err(e) if e.kind() == io::ErrorKind::NotADirectory) {
        continue;
      }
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
      let segments = out.entry(device).or_default();
      for name in listed {
        if let Some(n) = segment_number(&name) {
          segments.entry(n).or_default().push(format!("{dir_path}/{name}"));
        }
      }
    }
    Ok(out.into_iter().map(|(d, s)| (d, s.into_values().collect())).collect())
  }

  /// Looks for segments that were read and are not `listed` any more. True if one is a copy while every plain segment
  /// is there: what only that copy held is then in no file, so the state has to be built from the logs again to equal
  /// every other device's. Otherwise what was read stays, and edits pause while the whole notebook folder is away.
  fn note_away(&mut self, listed: &[DeviceSegments]) -> bool {
    let paths = || listed.iter().flat_map(|(_, segments)| segments.iter().flatten());
    if paths().filter(|p| self.segments.contains_key(*p)).count() == self.segments.len() {
      return false;
    }
    let present: HashSet<&String> = paths().collect();
    let unknown = |p: &String| {
      let dir = p.rsplit_once('/').map_or("", |(dir, _)| dir);
      self.placeholders.contains(p) || self.unreadable.contains_key("log") || self.unreadable.contains_key(dir)
    };
    let gone = self.segments.keys().filter(|p| !present.contains(p) && !unknown(p));
    let gone: Vec<String> = gone.cloned().collect();
    let mut originals = self.segments.keys().filter(|p| original_of(p).is_none());
    if gone.iter().any(|p| original_of(p).is_some())
      && originals.all(|p| present.contains(p) && !self.unreadable.contains_key(p))
    {
      return true;
    }
    if !gone.is_empty() && self.offline() {
      self.unreadable.insert("log".into(), OFFLINE.into());
    }
    self.away.extend(gone);
    false
  }

  /// Every complete line not read yet, from all devices' segments, in total order. `None` if the files do not hold
  /// what was read of them before: then only a full replay equals what another device makes of them.
  fn read_new(&mut self) -> Result<Option<Vec<NewOp>>, StoreError> {
    match self.storage.versions_prove() {
      true => self.check_header()?,
      false => {
        let stat = self.storage.stat(HEADER).ok().flatten();
        self.read_header(stat)?;
      }
    }
    self.read_new_lines()
  }

  fn read_new_lines(&mut self) -> Result<Option<Vec<NewOp>>, StoreError> {
    let mut out = Vec::new();
    let mut news = false;
    let listed = self.list_segments()?;
    for (device, segments) in &listed {
      for path in segments.iter().flatten() {
        match self.read_segment(*device, path, &mut out) {
          SegmentNews::Nothing => {}
          SegmentNews::Read => news = true,
          SegmentNews::Replaced => return Ok(None),
        }
      }
    }
    if self.note_away(&listed) {
      return Ok(None);
    }
    if std::mem::take(&mut self.appended) || news {
      self.note_cut_copies();
    }
    self.news += out.len();
    Ok(Some(sort_ops(out)))
  }

  /// Finds the copies that end in the middle of a line another version of the segment holds whole. Looks only at the
  /// files as they are, so that every reader says the same.
  fn note_cut_copies(&mut self) {
    let torn = self.segments.iter().filter(|(_, s)| s.torn);
    let torn: Vec<(String, String, u64)> = torn
      .filter_map(|(p, s)| Some((p.clone(), original_of(p)?, s.offset)))
      .collect();
    let end = |path: &str, offset| self.storage.read_from(path, offset).ok().flatten().unwrap_or_default();
    let mut cut = Vec::new();
    for (path, original, offset) in torn {
      let line = end(&path, offset);
      let mut others = self
        .segments
        .keys()
        .filter(|p| **p != path && (**p == original || original_of(p).as_ref() == Some(&original)));
      let whole = |p: &String| {
        let there = end(p, offset);
        there.strip_prefix(&line[..]).is_some_and(|more| more.contains(&b'\n'))
      };
      cut.push((!line.ends_with(b"\n") && others.any(whole), path));
    }
    for (is_cut, path) in cut {
      if let Some(seg) = self.segments.get_mut(&path) {
        seg.cut = is_cut;
      }
    }
  }

  /// Reads what a segment holds after what was read of it before.
  fn read_segment(&mut self, device: Uuid, path: &str, out: &mut Vec<NewOp>) -> SegmentNews {
    // the state of the file before it is read: a change while reading then shows on the next refresh
    let stat = self.storage.stat(path);
    let Some(stat) = self.readable(path, stat) else {
      return SegmentNews::Nothing;
    };
    let seg = self.segments.get(path);
    let Some(stat) = stat else {
      if seg.is_some() {
        self.away.insert(path.to_string());
      }
      return SegmentNews::Nothing;
    };
    // first: an older copy can look as it did when it was last read, before this store wrote more
    if seg.is_some_and(|s| stat.len < s.offset) {
      return SegmentNews::Replaced;
    }
    if seg.is_some_and(|s| s.is_version(&stat) && (s.offset == stat.len || s.looked == Some(stat))) {
      return SegmentNews::Nothing;
    }
    let mut seg = seg.cloned().unwrap_or_default();
    let unchanged = seg.offset == 0 || seg.is_version(&stat);
    let only_new = self.only_new && !unchanged && !seg.suspect;
    if only_new && seg.looked == Some(stat) && stat.version.is_some() {
      return SegmentNews::Nothing;
    }
    seg.restless = if only_new { seg.restless + 1 } else { 0 };
    if only_new && seg.offset == stat.len {
      let news = match seg.torn || seg.broken.is_some() {
        true => SegmentNews::Read,
        false => SegmentNews::Nothing,
      };
      seg.looked = Some(stat);
      (seg.torn, seg.cut, seg.broken) = (false, false, None);
      self.segments.insert(path.to_string(), seg);
      return news;
    }
    let from = match (unchanged, only_new) {
      (true, _) => seg.offset,
      // with the end of the last line taken: most other versions have none there
      (_, true) => seg.offset - 1,
      _ => 0,
    };
    let data = self.storage.read_from(path, from);
    let Some(Some(data)) = self.readable(path, data) else {
      return SegmentNews::Nothing;
    };
    let Some((before, rest)) = data.split_at_checked((seg.offset - from) as usize) else {
      return SegmentNews::Replaced;
    };
    let as_before = match only_new {
      true => before == b"\n",
      false => unchanged || PrefixHash::of(before) == seg.hash,
    };
    if !as_before {
      return SegmentNews::Replaced;
    }
    let parsed = parse_segment(rest, seg.lines + 1);
    let taken = rest.get(..parsed.consumed).unwrap_or_default();
    seg.offset += taken.len() as u64;
    seg.lines += taken.iter().filter(|&&b| b == b'\n').count();
    seg.hash.update(taken);
    // an older version can come back with its times, and with more behind `offset` than was read since
    seg.version = stat.version.filter(|_| !only_new);
    seg.suspect &= only_new;
    seg.looked = Some(stat);
    seg.torn = parsed.torn;
    seg.cut = false;
    seg.broken = parsed.broken.map(|(line, e)| format!("line {line}: {e}"));
    for s in &parsed.skipped {
      seg.skipped.add(s.seq, s.line, s.error.clone());
    }
    let all = parsed.ops.into_iter().map(|e| {
      (
        e.seq,
        e.clock,
        e.time,
        e.stamp(),
        e.seen,
        e.missing,
        NewOpBody::Op(e.op),
        e.more,
      )
    });
    let all = all.chain(parsed.skipped.into_iter().map(|s| {
      (
        s.seq,
        s.clock,
        s.time,
        Stamp::default(),
        s.seen,
        s.missing,
        NewOpBody::Skipped(s.hash),
        Vec::new(),
      )
    }));
    for (seq, clock, time, stamp, seen, missing, op, more) in all {
      if seg.seq == 0 && self.conflicts.note_segment(device, seq) {
        // another writer with this id: writes that one entry stands for can be on both sides of it
        self.split |= self.applied.get(&device).and_then(SeqSet::max) >= Some(seq);
      }
      seg.seq = seg.seq.max(seq);
      self.clock = self.clock.max(clock);
      self.note_latest(device, seq, clock, time);
      let key = OrderKey { clock, device, seq };
      out.push(NewOp {
        key,
        time,
        seen: Frontier::new(seen, missing),
        stamp,
        op,
        more,
      });
    }
    self.segments.insert(path.to_string(), seg);
    SegmentNews::Read
  }

  /// Applies newly read ops (sorted): on top of the state if they all sort after it, else by a full replay. A repeat
  /// of an applied op never sorts after it, so it is replayed beside the first one, where it is dropped.
  fn apply_new(&mut self, ops: Vec<NewOp>, spill: bool) -> Result<(), StoreError> {
    if std::mem::take(&mut self.split) || ops.iter().any(|o| self.last.is_some_and(|last| o.key <= last)) {
      return self.replay();
    }
    self.apply_sorted(ops, spill)
  }

  /// Applies ops in order. `spill`: pages may move out of memory between ops (not for local edits, whose pages the
  /// caller still reads). A broken cache file replays everything from the logs, which includes these ops.
  fn apply_sorted(&mut self, ops: Vec<NewOp>, spill: bool) -> Result<(), StoreError> {
    let result = self.apply_each(ops, spill);
    if !self.pages.rebuilding {
      self.conflicts.finish(&self.state);
    }
    self.state.read_texts();
    result
  }

  fn apply_each(&mut self, ops: Vec<NewOp>, spill: bool) -> Result<(), StoreError> {
    if !ops.is_empty() {
      self.note_before();
    }
    for op in ops {
      let count = 1 + op.more.len();
      match self.apply_one(op) {
        Ok(()) => {}
        Err(StoreError::Cache(msg)) if !self.pages.rebuilding => return self.cache_failed(&msg),
        Err(e) => return Err(e),
      }
      if spill {
        self.maybe_spill(count);
      }
    }
    Ok(())
  }

  fn apply_one(
    &mut self,
    NewOp {
      key,
      seen,
      stamp,
      op,
      more,
      ..
    }: NewOp,
  ) -> Result<(), StoreError> {
    let applied = self.applied.get(&key.device).and_then(SeqSet::max);
    if seen.is_some() && applied >= Some(key.seq) {
      self.conflicts.seen_again();
    }
    match op {
      NewOpBody::Op(op) => self.apply_op(key, seen.as_ref(), stamp, op)?,
      NewOpBody::Skipped(_) => self.conflicts.note_seen(key, seen.as_ref()),
    }
    for m in more {
      self.apply_op(key, None, m.stamp(), m.op)?;
    }
    // equal ops were dropped when sorting: another op with this seq is a different one
    if !self.applied.entry(key.device).or_default().insert(key.seq) {
      self.clashes.entry(key.device).or_default().insert(key.seq);
    }
    self.clock = self.clock.max(key.clock);
    self.last = Some(self.last.map_or(key, |l| l.max(key)));
    self.pages.revision += 1;
    self.pages.stale = true;
    Ok(())
  }

  fn apply_op(&mut self, key: OrderKey, seen: Option<&Frontier>, stamp: Stamp, op: Op) -> Result<(), StoreError> {
    let touched = self.prepare(&op, stamp)?;
    self.conflicts.observe(key, seen, (&op, stamp), &mut self.state);
    let moved = self.state.apply(op, stamp);
    self.conflicts.applied(&self.state.meta);
    self.pages.dirty.extend(touched.iter().copied());
    if moved.is_some() {
      touched.into_iter().for_each(|p| self.drop_spent(p));
    }
    if self.cache.is_some() {
      self.pages.pending_blocks.extend(moved);
    }
    Ok(())
  }

  /// Loads the pages `op` reads or changes; returns those it may change.
  fn prepare(&mut self, op: &Op, stamp: Stamp) -> Result<Vec<PageId>, StoreError> {
    let mut out = Vec::new();
    match op {
      Op::CreatePage { id, .. } => {
        if !self.state.pages.contains_key(id) && self.has_stored(*id) {
          self.ensure_loaded(*id)?;
        }
      }
      Op::CreateBlock { page, block, .. } => {
        self.load_home(block.id, &mut out)?;
        if out.is_empty() && self.state.meta.deleted.contains(&block.id.0) {
          self.load_trash(&mut out)?;
        }
        self.load_strokes(*page, block.id, &mut strokes_in(&block.content), &mut out)?;
      }
      Op::MoveStrokes { from, to } => {
        for id in from.iter().chain(to.iter().map(|t| &t.block)) {
          self.load_home(*id, &mut out)?;
        }
        for t in to {
          if let Some(page) = self.state.page_of(t.block) {
            self.load_strokes(page, t.block, &mut t.strokes.iter().map(|s| s.id), &mut out)?;
          }
        }
      }
      Op::DeleteBlock { id } => {
        self.load_home(*id, &mut out)?;
        if self.state.block_page(*id).is_some() && self.state.meta.turned(op, stamp.turn).is_some() {
          self.load_trash(&mut out)?;
        }
      }
      Op::RestoreBlock { id } => {
        self.load_home(*id, &mut out)?;
        if let Some(page) = self.state.page_of(*id) {
          self.ensure_loaded(page)?;
          out.push(page);
        }
      }
      Op::UpdateBlock { id, .. }
      | Op::TextUpdate {
        text: TextRef { block: id, .. },
        ..
      }
      | Op::AddStrokes { block: id, .. }
      | Op::RemoveStrokes { block: id, .. } => {
        self.load_home(*id, &mut out)?;
        let strokes: &mut dyn Iterator<Item = StrokeId> = match op {
          Op::UpdateBlock { content: Some(c), .. } => &mut strokes_in(c),
          Op::AddStrokes { strokes, .. } => &mut strokes.iter().map(|s| s.id),
          Op::RemoveStrokes { ids, .. } => &mut ids.iter().copied(),
          _ => return Ok(out),
        };
        if let Some(page) = self.state.page_of(*id) {
          self.load_strokes(page, *id, strokes, &mut out)?;
        }
      }
      _ => {}
    }
    Ok(out)
  }

  /// Forgets a trash page whose blocks were all restored, unless the next deleted one goes there.
  fn drop_spent(&mut self, id: PageId) {
    if !self.state.is_spent(id) {
      return;
    }
    if self.has_stored(id) {
      self.evict(id);
      return;
    }
    self.state.remove_page(id);
    self.pages.lru.remove(&id);
    self.pages.dirty.remove(&id);
  }

  fn load_trash(&mut self, out: &mut Vec<PageId>) -> Result<(), StoreError> {
    let trash = self.state.trash();
    self.ensure_loaded(trash)?;
    if let Some(data) = self.state.pages.get_mut(&trash) {
      // a new one, or it was stored without a block
      data.trash = true;
    }
    out.push(trash);
    Ok(())
  }

  /// Loads `page`, on which `block` is, and what holds those of its strokes `ids` that were moved to other blocks.
  fn load_strokes(
    &mut self,
    page: PageId,
    block: BlockId,
    ids: &mut dyn Iterator<Item = StrokeId>,
    out: &mut Vec<PageId>,
  ) -> Result<(), StoreError> {
    if !out.contains(&page) {
      self.ensure_loaded(page)?;
      out.push(page);
    }
    for block in self.state.moved_from(page, block, ids) {
      self.load_home(block, out)?;
    }
    Ok(())
  }

  /// Whether this device can write: false while the `log` folder, this device's log folder, one of its segments or a
  /// copy of them is unreadable or a cloud placeholder (its sequence numbers are unknown until it reads), and while the
  /// folder has another format or notebook. [`Store::pause_reason`] says which.
  pub fn writable(&self) -> bool {
    let own = |p: &String| *p == "log" || device_of(p) == Some(self.device);
    self.moved.is_none() && !self.unreadable.keys().any(own) && !self.placeholders.iter().any(own)
  }

  /// The notebook folder itself is not there (a network share), as opposed to a file in it.
  fn offline(&self) -> bool {
    !matches!(self.storage.len(HEADER), Ok(Some(_)))
  }

  /// This device's own segments and what was read of them, without copies.
  fn plain_segments(&self, device: Uuid) -> impl Iterator<Item = (u32, &SegmentRead)> {
    let own = self.segments.range(format!("log/{device}/")..format!("log/{device}0"));
    own
      .filter(|(p, _)| original_of(p).is_none())
      .filter_map(|(p, s)| Some((segment_number(p.rsplit('/').next()?)?, s)))
  }

  /// A hash of what was read of the segments of `device` before `segment`.
  fn hash_before(&self, device: Uuid, segment: u32) -> PrefixHash {
    let mut hash = PrefixHash::default();
    for (n, seg) in self.plain_segments(device).filter(|(n, _)| *n < segment) {
      hash.update(&n.to_le_bytes());
      hash.update(&seg.offset.to_le_bytes());
      hash.update(&seg.hash.to_bytes());
    }
    hash
  }

  /// What of the own log after `log`, how far this store wrote it, is its own too.
  fn after_failed_append(&self, log: &OwnLog) -> Result<After, (String, String)> {
    if self.failed.is_none() && self.own_tail.is_none() {
      return Ok(After::Nothing);
    }
    let path = segment_path(self.device, log.segment);
    let rest = match self.storage.read_from(&path, log.len) {
      Err(e) if e.kind() != io::ErrorKind::NotFound => return Err((path, e.to_string())),
      rest => rest.ok().flatten().unwrap_or_default(),
    };
    let ours = match (&self.failed, &self.own_tail) {
      (Some(failed), _) => failed.lines.starts_with(&rest),
      (None, tail) => tail.as_ref().is_some_and(|t| t.bytes == rest),
    };
    match ours {
      true => Ok(After::FailedAppend),
      false => Ok(After::Nothing),
    }
  }

  /// Compares the log of `device` as it was read with `log`.
  fn own_state(&self, device: Uuid, log: &OwnLog, after: After) -> OwnState {
    let own = |p: &String| *p == "log" || device_of(p) == Some(device);
    if self.unreadable.keys().any(own) || self.placeholders.iter().any(own) {
      return OwnState::Unreadable(None);
    }
    if self.clashes.contains_key(&device) {
      return OwnState::Foreign;
    }
    let (last, count) = self
      .applied
      .get(&device)
      .map_or((0, 0), |s| (s.max().unwrap_or(0), s.count()));
    let head = self.plain_segments(device).find(|(n, _)| *n == log.segment);
    let read = head.map_or(0, |(_, s)| s.offset);
    let unread = |s: &SegmentRead| s.torn || s.broken.is_some();
    let further = self
      .plain_segments(device)
      .any(|(n, s)| n > log.segment && (s.offset > 0 || unread(s)));
    let more = further || last > log.seq || read > log.len || (read == log.len && head.is_some_and(|(_, s)| unread(s)));
    let only_copied = self.plain_segments(device).map(|(_, s)| s.seq).max().unwrap_or(0) < last;
    let allowed = match after {
      After::Nothing => false,
      After::FailedAppend => !further && !only_copied,
      After::Anything => !only_copied,
    };
    if more && !allowed {
      return OwnState::Foreign;
    }
    let gone = self.away.iter().any(own);
    if gone || only_copied || last < log.seq || count != last {
      return OwnState::Lacks;
    }
    let start = match head {
      _ if log.len == 0 => PrefixHash::default(),
      Some((_, s)) if read == log.len => s.hash.clone(),
      _ => {
        let path = segment_path(device, log.segment);
        let data = match self.storage.read(&path) {
          Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return OwnState::Unreadable(Some((path, e.to_string())));
          }
          data => data.ok().flatten().unwrap_or_default(),
        };
        match data.get(..log.len as usize) {
          Some(start) => PrefixHash::of(start),
          None => return OwnState::Lacks,
        }
      }
    };
    match start == log.hash && self.hash_before(device, log.segment) == log.before {
      true => OwnState::Ours,
      false => OwnState::Foreign,
    }
  }

  /// The id this installation writes this notebook as: one whose log here is what it wrote (a second copy of the
  /// notebook has its own), else its current one if it never wrote here.
  fn pick_id(&self, installation: &dyn Installation, refused: &BTreeSet<Uuid>) -> Pick {
    let current = installation.device();
    let logs = installation.logs(self.notebook);
    let others = logs.keys().copied().filter(|d| Some(*d) != current);
    let (mut unused, mut paused) = (None, None);
    for device in current.into_iter().chain(others).filter(|d| !refused.contains(d)) {
      let log = logs.get(&device).cloned().unwrap_or_default();
      let after = if log.open { After::Anything } else { After::Nothing };
      match self.own_state(device, &log, after) {
        OwnState::Ours if self.applied.contains_key(&device) => {
          let continued = self.applied.get(&device).and_then(SeqSet::max) != Some(log.seq);
          return Pick::Use { device, continued };
        }
        OwnState::Ours => unused = unused.or(Some(device)),
        OwnState::Unreadable(why) => paused = paused.or(Some((device, why))),
        OwnState::Foreign => return Pick::Foreign(device),
        OwnState::Lacks => {}
      }
    }
    match (unused, paused) {
      (Some(device), _) => Pick::Use {
        device,
        continued: false,
      },
      (None, Some((device, why))) => Pick::Paused(device, why),
      (None, None) => Pick::Nothing,
    }
  }

  /// Looks whether this device's log is still only its own, after something about it changed, and moves on to another
  /// id if not. Then finds the place to write on.
  fn settle_id(&mut self) -> Result<(), StoreError> {
    self.settle_id_after(None)
  }

  /// `seen`: what is known of the log already without having read it.
  fn settle_id_after(&mut self, seen: Option<OwnState>) -> Result<(), StoreError> {
    // a replay in here settles nothing by itself
    let result = match self.installation.take() {
      None => self.init_own_log(),
      Some(mut installation) => {
        let result = self.settle_with(&mut *installation, seen);
        self.installation = Some(installation);
        result
      }
    };
    if result.is_ok() && self.writable() {
      self.failed = None;
    }
    result
  }

  fn settle_with(&mut self, installation: &mut dyn Installation, seen: Option<OwnState>) -> Result<(), StoreError> {
    if self.read_only {
      self.set_own(self.reading_id(installation), self.own_segment);
      return Ok(());
    }
    let before = *self
      .read_as
      .get_or_insert_with(|| installation.device().unwrap_or_default());
    let mut refused = self.foreign.clone();
    if let Some(log) = self.written.clone() {
      let device = self.device;
      let state = match seen {
        Some(state) => state,
        // also for an id that was given up meanwhile: what this store shows of it could not be read again
        None if !self.writable() => OwnState::Unreadable(None),
        None if self.recorded && !installation.knows(self.notebook, device) => OwnState::Foreign,
        None => match self.after_failed_append(&log) {
          Ok(after) => self.own_state(device, &log, after),
          Err(why) => OwnState::Unreadable(Some(why)),
        },
      };
      match state {
        OwnState::Ours => {
          self.init_own_log()?;
          if self.writable() {
            self.note_written();
          }
          return Ok(());
        }
        OwnState::Unreadable(why) => {
          self.unreadable.extend(why);
          return Ok(());
        }
        OwnState::Foreign => {
          drop_id(installation, device);
          self.foreign.insert(device);
        }
        OwnState::Lacks => {
          // valid again where the log is whole
          let _ = installation.write_log(self.notebook, device, &OwnLog { open: false, ..log });
        }
      }
      refused.insert(device);
      self.written = None;
      self.recorded = false;
    }
    // a session that crashed goes on only from here: what fills up a log that lacks operations now can be anybody's
    for (device, mut log) in installation.logs(self.notebook) {
      if log.open
        && !refused.contains(&device)
        && self.own_state(device, &log, After::Anything) == OwnState::Lacks
        && !installation.in_use(self.notebook, device)
      {
        log.open = false;
        let _ = installation.write_log(self.notebook, device, &log);
      }
    }
    let mut fresh = None;
    let mut problem = None;
    let mut reread = !self.running;
    let mut rebuilt = false;
    // bounded: another process can change the ids meanwhile
    for _ in 0..32 {
      let pick = match self.pick_id(installation, &refused) {
        // operations that are in no file do not wait for the log of a former id
        Pick::Paused(..) if !self.owed.is_empty() => Pick::Nothing,
        pick => pick,
      };
      let switches = match &pick {
        Pick::Use { device, .. } => *device != before,
        Pick::Nothing => true,
        Pick::Paused(..) | Pick::Foreign(_) => false,
      };
      if !reread && !matches!(pick, Pick::Paused(..) | Pick::Foreign(_)) {
        // the folder may have changed since it was read: a pause can have been long
        reread = true;
        self.read_logs()?;
        continue;
      }
      if switches && !rebuilt {
        // what goes on under another id has to build on what is there, not on logs that are gone (a snapshot may still
        // hold them)
        rebuilt = true;
        if !self.away.is_empty() || self.has_unread_logs() {
          self.replay_all()?;
          continue;
        }
      }
      let (device, continued, paused) = match pick {
        Pick::Use { device, continued } => (device, continued, None),
        Pick::Paused(device, why) => (device, false, Some(why)),
        Pick::Foreign(device) => {
          drop_id(installation, device);
          self.foreign.insert(device);
          refused.insert(device);
          continue;
        }
        Pick::Nothing => {
          let mut new = *fresh.get_or_insert_with(|| installation.new_id());
          if installation.device().is_none()
            && let Ok(id) = installation.replace_device(None, new)
          {
            new = id;
          }
          (new, false, None)
        }
      };
      match installation.lock(self.notebook, device) {
        Ok(Lock::Held) => {}
        Ok(Lock::Taken) => {
          // whoever had it may have written since this store read the folder
          self.read_logs()?;
          continue;
        }
        Ok(Lock::Busy) if self.running => {
          refused.insert(device);
          continue;
        }
        Ok(Lock::Busy) => {
          self.set_own(device, self.own_segment);
          self.read_only = true;
          return Ok(());
        }
        Err(e) if self.running => {
          self.use_id(device);
          let path = format!("log/{device}");
          self.unreadable.insert(path.clone(), format!("cannot be locked: {e}"));
          self.end_unseen = Some(path);
          return Ok(());
        }
        Err(e) => {
          problem = Some(format!("cannot lock it for device {device} ({e})"));
          self.set_own(device, self.own_segment);
          break;
        }
      }
      self.use_id(device);
      if let Some(why) = paused {
        self.unreadable.extend(why);
        return Ok(());
      }
      self.init_own_log()?;
      if !self.writable() {
        return Ok(());
      }
      self.written = Some(OwnLog::default());
      self.read_as = Some(device);
      self.note_written();
      if let Some(log) = &self.written {
        if continued {
          let _ = self.storage.sync(&segment_path(device, log.segment));
        }
        self.recorded = installation.write_log(self.notebook, device, log).is_ok();
      }
      return Ok(());
    }
    self.read_only = true;
    let problem = problem.unwrap_or_else(|| "no device id is free".into());
    self.event("writer lock", &format!("{problem}, opened read-only"));
    Ok(())
  }

  fn set_own(&mut self, device: Uuid, segment: u32) {
    if self.device != device || self.own_segment != segment {
      self.own_tail = None;
      self.device = device;
      self.own_segment = segment;
      self.own_path = segment_path(device, segment);
    }
  }

  /// Writes as `device` from now on.
  fn use_id(&mut self, device: Uuid) {
    if self.device != device {
      self.set_own(device, 0);
      self.next_seq = 1;
      self.own_size = 0;
      // the snapshot goes to another folder, also one that is being written now
      self.pages.stale = true;
      self.pages.revision += 1;
    }
  }

  /// The id to show as this device's; nil without one.
  fn reading_id(&self, installation: &dyn Installation) -> Uuid {
    let mut refused = BTreeSet::new();
    loop {
      match self.pick_id(installation, &refused) {
        Pick::Use { device, .. } | Pick::Paused(device, _) => return device,
        Pick::Foreign(device) => refused.insert(device),
        Pick::Nothing => return installation.device().unwrap_or_default(),
      };
    }
  }

  /// Follows [`Store::written`] to the end of the own log.
  fn note_written(&mut self) {
    self.note_written_with(None);
  }

  fn note_written_with(&mut self, hash: Option<&PrefixHash>) {
    let Some(mut log) = self.written.take() else { return };
    if self.own_segment != log.segment || log.seq == 0 {
      log.before = self.hash_before(self.device, self.own_segment);
    }
    log.seq = self.next_seq - 1;
    log.segment = self.own_segment;
    log.len = self.own_size;
    log.open = true;
    if self.own_size == 0 {
      log.hash = PrefixHash::default();
    } else if let Some(hash) = hash {
      log.hash.clone_from(hash);
    } else if let Some(seg) = self.segments.get(&self.own_path) {
      log.hash.clone_from(&seg.hash);
    } else {
      log.hash = PrefixHash::default();
    }
    self.written = Some(log);
  }

  /// Before an edit: moves on to another id if the own log does not end where this store left it, which the last
  /// refresh could not know, and to the next segment if this one is full. Starts a session if there is none.
  fn check_own_end(&mut self) -> Result<(), StoreError> {
    if let Some(path) = self.end_unseen.take() {
      self.unreadable.remove(&path);
      self.placeholders.remove(&path);
    }
    if !self.writable() {
      return Ok(());
    }
    let end = match &self.written {
      _ if self.tail_changed() => {
        self.read_logs()?;
        return self.settle_id();
      }
      _ if self.installation.is_none() => Ok(None),
      None => return self.settle_id(),
      Some(log) => {
        let (segment, len) = (log.segment, log.len);
        let tail = self.own_tail.as_ref().map_or(0, |t| t.bytes.len() as u64);
        // nothing in this one yet: an older folder shows in the one before
        let before = segment.checked_sub(1).filter(|_| len == 0);
        let before = before.and_then(|n| {
          let seg = self.segments.get(&segment_path(self.device, n))?;
          // with a line that a crash cut off there
          Some((n, seg.looked.map_or(0, |s| s.len).max(seg.offset)))
        });
        match before.map_or(Ok(None), |(n, len)| self.own_end(n, len)) {
          Ok(None) => self.own_end(segment, len + tail),
          end => end,
        }
      }
    };
    let end = match end {
      Ok(None) if self.own_size >= self.segment_limit && self.own_tail.is_none() => self.next_segment(),
      end => end,
    };
    match end {
      Ok(None) => Ok(()),
      Ok(changed) => self.settle_id_after(changed),
      Err(path) => {
        self.end_unseen = Some(path);
        Ok(())
      }
    }
  }

  /// Whether something else is where [`Store::own_tail`] was.
  fn tail_changed(&self) -> bool {
    let there = || self.storage.read_from(&self.own_path, self.own_size).ok().flatten();
    let tail = self.own_tail.as_ref();
    tail.is_some_and(|t| there().is_none_or(|there| there != t.bytes))
  }

  /// The end of own segment `path`, if it is what a failed append of this session left there.
  fn find_tail(&self, path: &str) -> Option<Tail> {
    let seg = self.segments.get(path).filter(|s| s.torn && s.broken.is_none())?;
    let left = match (&self.failed, &self.own_tail) {
      (Some(f), _) if f.path == path => f
        .lines
        .get(usize::try_from(seg.offset.checked_sub(f.offset)?).ok()?..)?,
      (None, Some(tail)) if self.own_path == path && self.own_size == seg.offset => &tail.bytes,
      _ => return None,
    };
    let bytes = self.storage.read_from(path, seg.offset).ok().flatten()?;
    let seen = seg.looked.filter(|s| s.len == seg.offset + bytes.len() as u64);
    (seen.is_some() && left.starts_with(&bytes)).then_some(Tail { bytes, seen })
  }

  /// Goes on in the next segment, unless there is something already: then somebody else wrote it. Fails like
  /// [`Store::own_end`].
  fn next_segment(&mut self) -> Result<Option<OwnState>, String> {
    let dir = format!("log/{}", self.device);
    let listed = self.storage.list(&dir);
    let Some(names) = self.readable(&dir, listed) else {
      return Err(dir);
    };
    let next = self.own_segment + 1;
    let later = |name: &str| segment_number(name).is_some_and(|n| n >= next && n < NO_SEGMENT_AFTER);
    let stubs = names.iter().filter_map(|n| placeholder_target(&dir, n));
    if let Some(stub) = stubs.into_iter().find(|p| p.rsplit('/').next().is_some_and(later)) {
      self.placeholders.insert(stub.clone());
      return Err(stub);
    }
    let mut taken = false;
    for name in names.iter().filter(|n| later(n)) {
      let path = format!("{dir}/{name}");
      let len = self.storage.len(&path);
      let Some(len) = self.readable(&path, len) else {
        return Err(path);
      };
      taken |= len.unwrap_or(0) > 0;
    }
    if taken {
      return Ok(Some(OwnState::Foreign));
    }
    self.set_own(self.device, next);
    self.own_size = 0;
    self.note_written();
    Ok(None)
  }

  /// What became of the own log if this segment has not the length `own`; the entry made in `unreadable` or
  /// `placeholders` if that cannot be seen.
  fn own_end(&mut self, segment: u32, own: u64) -> Result<Option<OwnState>, String> {
    let other;
    let path = if segment == self.own_segment {
      self.own_path.as_str()
    } else {
      other = segment_path(self.device, segment);
      other.as_str()
    };
    let len = self.storage.len(path);
    let len = match len {
      Ok(v) => v,
      Err(e) if e.kind() == io::ErrorKind::NotFound => None,
      Err(e) => {
        let path = path.to_string();
        self.unreadable.insert(path.clone(), e.to_string());
        return Err(path);
      }
    };
    let len = len.unwrap_or(0);
    if len == own {
      return Ok(None);
    }
    let path = path.to_string();
    if self.offline() {
      self.unreadable.insert("log".into(), OFFLINE.into());
      return Err("log".into());
    }
    if len == 0 {
      let dir = format!("log/{}", self.device);
      let listed = self.storage.list(&dir);
      let Some(names) = self.readable(&dir, listed) else {
        return Err(dir);
      };
      if names
        .iter()
        .any(|n| placeholder_target(&dir, n).as_ref() == Some(&path))
      {
        self.placeholders.insert(path.clone());
        return Err(path);
      }
    }
    Ok(Some(if len > own { OwnState::Foreign } else { OwnState::Lacks }))
  }

  /// Snapshots of ids this installation does not write as any more.
  fn remove_left_snapshots(&mut self) {
    let Some(installation) = &self.installation else { return };
    if self.read_only || self.cache.is_none() {
      return;
    }
    let mut keep: Vec<Uuid> = installation.logs(self.notebook).into_keys().collect();
    keep.extend([self.device, Uuid::nil()]);
    let mut keep: Vec<String> = keep.into_iter().map(|d| format!("v4/{d}")).collect();
    keep.extend(self.pages.dir.clone());
    if let Some(cache) = &mut self.cache {
      for device in cache.cache_children("v4", true).into_iter().filter(|d| canonical_id(d)) {
        let dir = format!("v4/{device}");
        if !keep.contains(&dir) {
          remove_files(&mut cache.storage, &dir, |n| index_blob(n) || blocks_blob(n));
          remove_files(&mut cache.storage, &format!("{dir}/pages"), page_blob);
        }
      }
    }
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
    // numbers of copies count too, so that this device's segments stay in order
    let read = self.segments.keys().filter(|p| device_of(p) == Some(self.device));
    let read = read.filter_map(|p| p.rsplit('/').next());
    let last = names
      .iter()
      .map(String::as_str)
      .chain(read)
      .filter_map(segment_number)
      .filter(|n| *n < NO_SEGMENT_AFTER)
      .max();
    let seq = self.applied.get(&self.device).and_then(SeqSet::max).unwrap_or(0);
    // never one given out before, also when the operation is in no file any more: other devices may have it
    self.next_seq = self.next_seq.max(seq + 1);
    let Some(n) = last else { return Ok(()) };
    let path = segment_path(self.device, n);
    let len = self.storage.len(&path);
    let Some(len) = self.readable(&path, len) else {
      return Ok(());
    };
    let Some(size) = len else {
      self.set_own(self.device, n + 1);
      self.own_size = 0;
      return Ok(());
    };
    if let Some(tail) = self.find_tail(&path) {
      self.set_own(self.device, n);
      self.own_size = size - tail.bytes.len() as u64;
      self.own_tail = Some(tail);
      return Ok(());
    }
    self.own_tail = None;
    let seg = self.segments.get(&path);
    // after a crash mid-write the last line is torn; appending to it would corrupt the next line too
    let damaged = seg.is_none_or(|s| s.torn || s.broken.is_some() || s.offset != size);
    if (damaged && size > 0) || size >= self.segment_limit {
      self.set_own(self.device, n + 1);
      self.own_size = 0;
    } else {
      self.set_own(self.device, n);
      self.own_size = size;
    }
    Ok(())
  }
}

/// The sequence number of the first operation in `data`.
fn first_seq(data: &[u8]) -> Option<u64> {
  #[derive(Deserialize)]
  struct Line {
    seq: u64,
  }
  let mut lines = data.split_inclusive(|b| *b == b'\n');
  lines
    .find_map(|l| serde_json::from_slice::<Line>(l).ok())
    .map(|l| l.seq)
}

/// Somebody else writes as `device` too. What cannot be stored leads to another new id later.
fn drop_id(installation: &mut dyn Installation, device: Uuid) {
  let _ = match installation.device() == Some(device) {
    true => {
      let new = installation.new_id();
      installation.replace_device(Some(device), new).map(|_| ())
    }
    false => installation.forget(device),
  };
}

impl<S: Storage, C: Storage> AssetSource for Store<S, C> {
  fn asset_bytes(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>> {
    Store::asset_bytes(self, hash).ok().flatten().map(Cow::Owned)
  }

  fn has_asset(&self, hash: &ContentHash) -> bool {
    let Some(len) = self.storage.len(&asset_path(hash)).ok().flatten() else {
      return false;
    };
    let assets = &self.state.meta.assets;
    // ids are derived from the hash, but another writer may have chosen its own
    let registered = assets
      .get(&AssetId::for_hash(hash))
      .or_else(|| assets.values().find(|a| a.hash == *hash));
    match registered {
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

/// Compares files with what a store read of them before, for a [`Store::refresh`] that did not
/// ([`Store::set_checks_apart`]). It reads up to about one full segment, the own log first; the rest is for the next job.
/// Without such files it looks which assets are missing.
pub struct CheckJob<S> {
  storage: S,
  files: Vec<Unchecked>,
  assets: Vec<Asset>,
}

struct Unchecked {
  path: String,
  stat: FileStat,
  offset: u64,
  hash: PrefixHash,
}

/// What a [`CheckJob`] found, for [`Store::finish_check`].
pub struct Checked {
  files: Vec<(Unchecked, bool)>,
  assets: Vec<(AssetId, Option<MissingAsset>)>,
}

impl<S: Storage> CheckJob<S> {
  pub fn run(self) -> Checked {
    let mut read = 0;
    let mut out = Vec::new();
    for mut file in self.files {
      if read >= DEFAULT_SEGMENT_LIMIT {
        break;
      }
      let same = match self.storage.read(&file.path) {
        Ok(Some(data)) => {
          read += data.len() as u64;
          data.get(..file.offset as usize).map(PrefixHash::of).as_ref() == Some(&file.hash)
        }
        Ok(None) => continue,
        // the next refresh reads it too, and says why it cannot
        Err(_) => false,
      };
      if !matches!(self.storage.stat(&file.path), Ok(Some(s)) if s == file.stat) {
        // it had these bytes a moment ago, but which version that was is not known
        file.stat.version = None;
      }
      out.push((file, same));
    }
    let assets = self.assets.iter().map(|a| (a.id, missing_asset(&self.storage, a)));
    Checked {
      files: out,
      assets: assets.collect(),
    }
  }
}

impl<S: Storage + Clone, C: Storage> Store<S, C> {
  /// The work that refreshes left, once the files have not changed for a while or have been changing for too long;
  /// `None` if there is none.
  pub fn prepare_check(&self) -> Option<CheckJob<S>> {
    let files = self.segments.iter().filter_map(|(path, seg)| {
      Some(Unchecked {
        path: path.clone(),
        stat: seg.unchecked()?,
        offset: seg.offset,
        hash: seg.hash.clone(),
      })
    });
    let mut files: Vec<Unchecked> = files.collect();
    files.sort_by_key(|f| device_of(&f.path) != Some(self.device));
    let assets = match self.checks_apart && files.is_empty() {
      true => self.asset_looks.due(&self.state.meta.assets),
      false => Vec::new(),
    };
    (!files.is_empty() || !assets.is_empty()).then(|| CheckJob {
      storage: self.storage.clone(),
      files,
      assets,
    })
  }

  /// The next refresh reads a file again that did not hold what was read of it, and builds everything from the logs.
  /// Returns whether other assets are missing now ([`Store::sync_status`]).
  pub fn finish_check(&mut self, checked: Checked) -> bool {
    for (file, same) in checked.files {
      let Some(seg) = self.segments.get_mut(&file.path) else {
        continue;
      };
      if !same {
        seg.suspect = true;
        continue;
      }
      seg.restless = 0;
      if file.stat.version.is_some() && (seg.offset, &seg.hash) == (file.offset, &file.hash) {
        seg.version = file.stat.version;
      }
    }
    !checked.assets.is_empty() && self.asset_looks.note(checked.assets, &self.state.meta.assets)
  }
}

#[cfg(not(target_arch = "wasm32"))]
mod background {
  use super::*;
  use crate::FsStorage;

  type FileStore = Store<FsStorage, FsStorage>;

  /// One immutable log prefix. Run one job at a time under the notebook's writer lock.
  pub struct SnapshotJob {
    view: FileStore,
    stage: String,
  }

  /// What a [`SnapshotJob`] wrote, or why it could not; for [`Store::finish_snapshot`].
  pub struct SavedSnapshot {
    revision: u64,
    stage: String,
    files: Result<(HashMap<PageId, ContentHash>, Option<ContentHash>), StoreError>,
  }

  impl FileStore {
    /// Capture the log cursor and dirty pages together, without touching disk.
    pub fn prepare_snapshot(&self) -> Option<SnapshotJob> {
      if !self.needs_snapshot() {
        return None;
      }
      let cache = self.cache.as_ref()?;
      let mut view = Self::empty(
        self.storage.clone(),
        Some(cache.storage.clone()),
        self.notebook,
        self.device,
      );
      view.last = self.last;
      view.clock = self.clock;
      view.applied = self.applied.clone();
      view.clashes = self.clashes.clone();
      view.segments = self.segments.clone();
      view.latest = self.latest.clone();
      view.conflicts = self.conflicts.snapshot();
      view.state.meta = self.state.meta.clone();
      view.state.open_trash = self.state.open_trash;
      let p = &self.pages;
      view.pages = PageCache {
        revision: p.revision,
        hashes: p.hashes.clone(),
        staged: p.staged.clone(),
        blocks_hash: p.blocks_hash,
        pending_blocks: p.pending_blocks.clone(),
        dir: p.dir.clone(),
        dirty: p.dirty.clone(),
        ..Default::default()
      };
      for id in &p.dirty {
        if let Some(data) = self.state.pages.get(id) {
          view.state.pages.insert(*id, data.snapshot());
        }
      }
      Some(SnapshotJob {
        view,
        stage: cache.staged.clone(),
      })
    }

    /// A later edit or rebuild keeps all its dirty state for the next save. An unreadable cache file rebuilds the store
    /// from the logs, as [`Store::write_snapshot`] does, and is reported: the caller tries again after a pause.
    pub fn finish_snapshot(&mut self, saved: SavedSnapshot) -> Result<(), StoreError> {
      let current =
        self.pages.revision == saved.revision && self.cache.as_ref().is_some_and(|c| c.staged == saved.stage);
      match saved.files {
        Ok((hashes, blocks)) if current => self.install_snapshot(hashes, blocks, self.own_dir()),
        Err(StoreError::Cache(msg)) if current => {
          self.cache_failed(&msg)?;
          return Err(StoreError::Cache(msg));
        }
        // the page was edited and moved out of memory again: the job read a newer file than it captured
        Ok(_) | Err(StoreError::Cache(_)) => {}
        Err(e) => return Err(e),
      }
      Ok(())
    }
  }

  impl SnapshotJob {
    pub fn write(mut self) -> SavedSnapshot {
      let written = self.view.write_snapshot_inner(Some(&self.stage));
      let p = self.view.pages;
      SavedSnapshot {
        revision: p.revision,
        stage: self.stage,
        files: written.map(|()| (p.hashes, p.blocks_hash)),
      }
    }
  }
}

#[cfg(not(target_arch = "wasm32"))]
pub use background::{SavedSnapshot, SnapshotJob};
