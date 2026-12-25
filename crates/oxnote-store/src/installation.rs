//! What an installation remembers outside the notebooks: its device id, and per notebook how far the logs it wrote go.
//! A clone copies all of that, but not what the other one writes afterwards, so a log that does not end where this
//! installation stopped has another writer (`docs/superpowers/specs/2026-12-22-m12-sync-follow-ups-design.md`).
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use oxnote_core::NotebookId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::prefix::PrefixHash;

/// How far the log goes that an installation wrote into a notebook as one device.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnLog {
  /// The highest seq written.
  pub(crate) seq: u64,
  /// The segment the next operation goes to, its length and a hash of its bytes.
  pub(crate) segment: u32,
  pub(crate) len: u64,
  pub(crate) hash: PrefixHash,
  /// A hash of the segments before it.
  pub(crate) before: PrefixHash,
  /// A session writes on from here. Found when opening: it ended without saying so, and what follows is its own.
  pub(crate) open: bool,
}

impl OwnLog {
  pub fn is_open(&self) -> bool {
    self.open
  }
}

/// Where an installation keeps its device id and its [`OwnLog`]s, and what keeps two of its processes apart. Nothing
/// here may stop a notebook from being written: what cannot be stored leads to another new id later.
pub trait Installation: Send {
  /// The id new logs are written as; `None` before there is one, or if it cannot be read.
  fn device(&self) -> Option<Uuid>;
  /// Puts `new` in the place of `old` and forgets what was written as `old`, in every notebook. Returns the id that is
  /// in place then: another one if another process was faster.
  fn replace_device(&mut self, old: Option<Uuid>, new: Uuid) -> io::Result<Uuid>;
  /// Forgets what was written as `device`, in every notebook: somebody else writes as it too.
  fn forget(&mut self, device: Uuid) -> io::Result<()>;
  /// The logs this installation wrote into `notebook`, by the id it wrote as.
  fn logs(&self, notebook: NotebookId) -> BTreeMap<Uuid, OwnLog>;
  /// Remembers `log`. One whose session ended is dropped if `device` was forgotten meanwhile.
  fn write_log(&mut self, notebook: NotebookId, device: Uuid, log: &OwnLog) -> io::Result<()>;
  /// Whether a log written as `device` is remembered (not forgotten by another process).
  fn knows(&self, notebook: NotebookId, device: Uuid) -> bool;
  /// Makes this the only process of the installation that writes `notebook` as `device`, instead of the device locked
  /// before.
  fn lock(&mut self, _notebook: NotebookId, _device: Uuid) -> io::Result<Lock> {
    Ok(Lock::Held)
  }
  /// Whether another process of the installation writes `notebook` as `device` right now.
  fn in_use(&self, _notebook: NotebookId, _device: Uuid) -> bool {
    false
  }
  /// An id nobody has written as.
  fn new_id(&mut self) -> Uuid {
    Uuid::new_v4()
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lock {
  /// Held since before the call.
  Held,
  /// Taken now: another process may have written in the meantime.
  Taken,
  /// Another process has it.
  Busy,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Stored {
  #[serde(default)]
  device: Option<Uuid>,
  #[serde(default)]
  logs: BTreeMap<Uuid, BTreeMap<NotebookId, OwnLog>>,
}

impl Stored {
  fn has(&self, device: Uuid) -> bool {
    self.device == Some(device) || self.logs.contains_key(&device)
  }

  /// Whether `device` is not in here, but was in `last`.
  fn gave_up(&self, last: &str, device: Uuid) -> bool {
    !self.has(device) && serde_json::from_str::<Stored>(last).is_ok_and(|l| l.has(device))
  }
}

/// The locks a host holds that can only take them ahead (Web Locks answer later): the store writes `notebook` only as
/// one of these.
#[derive(Clone, Debug)]
struct HostLocks {
  notebook: NotebookId,
  held: BTreeSet<Uuid>,
  /// An id nobody has written as, locked for the next [`Installation::new_id`].
  spare: Option<Uuid>,
}

/// An installation in memory, for tests and for the web, where the page keeps it as one JSON document in browser
/// storage. Clones share it. Its lock keeps nobody out unless the host names the locks it holds
/// ([`MemoryInstallation::set_locks`]), but is taken like a real one, so that stores do the same with both.
#[derive(Debug, Default)]
pub struct MemoryInstallation {
  stored: Arc<Mutex<Stored>>,
  locks: Arc<Mutex<Option<HostLocks>>>,
  held: Option<(NotebookId, Uuid)>,
}

impl Clone for MemoryInstallation {
  fn clone(&self) -> Self {
    Self {
      stored: self.stored.clone(),
      locks: self.locks.clone(),
      held: None,
    }
  }
}

impl MemoryInstallation {
  /// An installation that writes as `device`.
  pub fn new(device: Uuid) -> Self {
    let stored = Stored {
      device: Some(device),
      ..Stored::default()
    };
    Self {
      stored: Arc::new(Mutex::new(stored)),
      ..Self::default()
    }
  }

  fn stored(&self) -> MutexGuard<'_, Stored> {
    self.stored.lock().unwrap_or_else(PoisonError::into_inner)
  }

  fn locks(&self) -> MutexGuard<'_, Option<HostLocks>> {
    self.locks.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// From now on `notebook` is written only as one of `held`, or as `spare` once a new id is needed: the host holds
  /// the locks of all of them.
  pub fn set_locks(&self, notebook: NotebookId, held: impl IntoIterator<Item = Uuid>, spare: Option<Uuid>) {
    *self.locks() = Some(HostLocks {
      notebook,
      held: held.into_iter().collect(),
      spare,
    });
  }

  /// The id locked for later, if it was not needed yet.
  pub fn spare(&self) -> Option<Uuid> {
    self.locks().as_ref()?.spare
  }

  /// Everything as JSON. Opaque: it holds numbers that JavaScript would round.
  pub fn to_json(&self) -> String {
    serde_json::to_string(&*self.stored()).unwrap_or_default()
  }

  /// Takes over what [`MemoryInstallation::to_json`] gave; anything else is an installation without an id.
  pub fn load_json(&self, json: &str) {
    *self.stored() = serde_json::from_str(json).unwrap_or_default();
  }

  /// `json`, which another tab may have changed, with what this one wrote into `notebook` as `device` put in; not if
  /// `device` was forgotten there: it was in `last`, what this tab read or stored last.
  pub fn merged_json(&self, json: &str, last: &str, notebook: NotebookId, device: Uuid) -> String {
    let mine = self.stored().clone();
    let mut stored: Stored = serde_json::from_str(json).unwrap_or_default();
    if stored.device.is_none() {
      stored = mine;
    } else if let Some(log) = mine.logs.get(&device).and_then(|l| l.get(&notebook))
      && !stored.gave_up(last, device)
    {
      stored.logs.entry(device).or_default().insert(notebook, log.clone());
    }
    serde_json::to_string(&stored).unwrap_or_default()
  }

  /// Whether `device` was forgotten in `json`: see [`MemoryInstallation::merged_json`].
  pub fn gave_up(json: &str, last: &str, device: Uuid) -> bool {
    let stored: Stored = serde_json::from_str(json).unwrap_or_default();
    stored.device.is_some() && stored.gave_up(last, device)
  }
}

impl Installation for MemoryInstallation {
  fn device(&self) -> Option<Uuid> {
    self.stored().device
  }

  fn replace_device(&mut self, old: Option<Uuid>, new: Uuid) -> io::Result<Uuid> {
    let mut stored = self.stored();
    if stored.device == old {
      if let Some(old) = old {
        stored.logs.remove(&old);
      }
      stored.device = Some(new);
    }
    Ok(stored.device.unwrap_or(new))
  }

  fn forget(&mut self, device: Uuid) -> io::Result<()> {
    self.stored().logs.remove(&device);
    Ok(())
  }

  fn logs(&self, notebook: NotebookId) -> BTreeMap<Uuid, OwnLog> {
    let stored = self.stored();
    let logs = stored.logs.iter();
    logs
      .filter_map(|(device, logs)| Some((*device, logs.get(&notebook)?.clone())))
      .collect()
  }

  fn write_log(&mut self, notebook: NotebookId, device: Uuid, log: &OwnLog) -> io::Result<()> {
    if log.is_open() || self.knows(notebook, device) {
      let mut stored = self.stored();
      stored.logs.entry(device).or_default().insert(notebook, log.clone());
    }
    Ok(())
  }

  fn knows(&self, notebook: NotebookId, device: Uuid) -> bool {
    self
      .stored()
      .logs
      .get(&device)
      .is_some_and(|l| l.contains_key(&notebook))
  }

  fn lock(&mut self, notebook: NotebookId, device: Uuid) -> io::Result<Lock> {
    if self.in_use(notebook, device) {
      return Ok(Lock::Busy);
    }
    match self.held.replace((notebook, device)) == Some((notebook, device)) {
      true => Ok(Lock::Held),
      false => Ok(Lock::Taken),
    }
  }

  fn in_use(&self, notebook: NotebookId, device: Uuid) -> bool {
    let locks = self.locks();
    let locks = locks.as_ref();
    locks.is_some_and(|l| l.notebook != notebook || !l.held.contains(&device))
  }

  fn new_id(&mut self) -> Uuid {
    let mut locks = self.locks();
    let Some(locks) = locks.as_mut() else {
      return Uuid::new_v4();
    };
    // without a spare the host locks it afterwards: nobody else knows it
    let id = locks.spare.take().unwrap_or_else(Uuid::new_v4);
    locks.held.insert(id);
    id
  }
}
