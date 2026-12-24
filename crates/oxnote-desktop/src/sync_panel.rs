//! What the sync panel shows: the header button's label and one colored row per status line.

use oxnote_store::{Level, Storage, Store, StoreError, SyncStatus};

pub struct PanelRow {
  pub text: String,
  pub color: u32,
}

pub fn color(level: Level) -> u32 {
  match level {
    Level::Ok => 0x9aa0aa,
    Level::Info => 0xe6e6e6,
    Level::Problem => 0xe5a50a,
  }
}

pub fn rows(status: &SyncStatus) -> Vec<PanelRow> {
  status
    .lines()
    .into_iter()
    .map(|l| PanelRow {
      color: color(l.level),
      text: l.text,
    })
    .collect()
}

/// `None` is a OneNote import: it has no folder to sync.
pub fn label(status: Option<&SyncStatus>) -> String {
  match status {
    Some(s) => format!("Sync: {}", s.summary()),
    None => "Sync: read-only".into(),
  }
}

/// Why an edit may not start: another process writes the notebook as this device, or this device's own log cannot be
/// read, so a stroke drawn now could not be saved. `None` when edits may start (a OneNote import has no store; the
/// editor refuses those edits itself).
pub fn edit_refusal<S: Storage, C: Storage>(store: Option<&Store<S, C>>) -> Option<String> {
  let store = store?;
  if store.is_read_only() {
    return Some(StoreError::ReadOnly.to_string());
  }
  (!store.writable()).then(|| StoreError::OwnLogUnreadable.to_string())
}

/// Whether a folder poll recomputes the cached status. `writable`: the store's `writable()` now (`None` without a
/// store).
pub fn needs_update(
  cached: Option<&SyncStatus>,
  writable: Option<bool>,
  changed: bool,
  refresh_failed: bool,
  panel_open: bool,
) -> bool {
  // a shown problem can resolve, or the own log turn unreadable, without new ops; paused edits are a problem too
  let stale = match cached {
    Some(s) => s.problems() > 0 || writable != Some(s.writable),
    None => writable.is_some(),
  };
  changed || refresh_failed || panel_open || stale
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_store::{DeviceStatus, MemoryStorage, Unreadable};
  use uuid::Uuid;

  fn device(this_device: bool) -> DeviceStatus {
    DeviceStatus {
      device: Uuid::new_v4(),
      this_device,
      ops: 3,
      last_seq: Some(3),
      last_clock: Some(3),
      last_time_ms: Some(0),
      missing: Vec::new(),
      placeholders: Vec::new(),
      torn: Vec::new(),
      broken: Vec::new(),
      clashes: Vec::new(),
    }
  }

  fn status(devices: Vec<DeviceStatus>) -> SyncStatus {
    SyncStatus {
      devices,
      missing_assets: Vec::new(),
      unreadable: Vec::new(),
      conflicts: Vec::new(),
      conflict_count: 0,
      merged_count: 0,
      warnings: Vec::new(),
      writable: true,
    }
  }

  #[test]
  fn problem_rows_are_highlighted() {
    let mut other = device(false);
    other.torn.push("log/x/00000001.jsonl".into());
    let mut s = status(vec![device(true), other]);
    s.unreadable.push(Unreadable {
      path: "log/y".into(),
      error: "denied".into(),
    });
    let rows = rows(&s);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].color, 0x9aa0aa);
    assert_eq!(rows[1].color, 0x9aa0aa);
    assert_eq!(
      rows[2].text,
      "log/x/00000001.jsonl: last line incomplete, still syncing"
    );
    assert_eq!(rows[2].color, 0xe5a50a);
    assert_eq!(rows[3].text, "log/y: cannot be read: denied");
    assert_eq!(rows[3].color, 0xe5a50a);
    assert_eq!(color(Level::Info), 0xe6e6e6);
  }

  #[test]
  fn paused_edits_are_a_problem_row() {
    let mut s = status(vec![device(true)]);
    s.writable = false;
    let rows = rows(&s);
    assert_eq!(rows[1].text, "edits paused: this device's log cannot be read");
    assert_eq!(rows[1].color, 0xe5a50a);
    assert_eq!(label(Some(&s)), "Sync: 1 sync problem");
  }

  #[test]
  fn poll_recomputes_while_a_problem_shows() {
    let clean = status(vec![device(true)]);
    let mut problem = clean.clone();
    problem.unreadable.push(Unreadable {
      path: "assets/ab/x".into(),
      error: "denied".into(),
    });
    // nothing changed and the panel is closed: a clean status stays cached
    assert!(!needs_update(Some(&clean), Some(true), false, false, false));
    // a shown problem may resolve without new ops (an asset arrives later)
    assert!(needs_update(Some(&problem), Some(true), false, false, false));
    // the own log turned unreadable while the panel was closed
    assert!(needs_update(Some(&clean), Some(false), false, false, false));
    // a failed refresh
    assert!(needs_update(Some(&clean), Some(true), false, true, false));
    assert!(needs_update(Some(&clean), Some(true), true, false, false));
    assert!(needs_update(Some(&clean), Some(true), false, false, true));
  }

  fn store(storage: MemoryStorage, device: Uuid) -> Store<MemoryStorage> {
    Store::open_with_cache(storage, MemoryStorage::new(), device).unwrap()
  }

  #[test]
  fn edits_are_refused_while_the_own_log_is_a_placeholder() {
    let device = Uuid::new_v4();
    let mut folder = MemoryStorage::new();
    folder.put(
      "oxnote.json",
      format!(
        r#"{{"format":{},"notebook":"{}"}}"#,
        oxnote_store::FOLDER_FORMAT,
        Uuid::new_v4()
      )
      .into_bytes(),
    );
    let mut s = store(folder, device);
    let op = oxnote_store::Op::CreateSection {
      id: oxnote_core::SectionId::new(),
      parent: None,
      pos: "a0".into(),
      name: "a".into(),
      color: None,
    };
    s.apply(vec![op], 1).unwrap();
    assert_eq!(edit_refusal(Some(&s)), None);
    assert_eq!(edit_refusal::<MemoryStorage, MemoryStorage>(None), None);

    let mut folder = s.storage().clone();
    folder.put(&format!("log/{device}/.00000001.jsonl.icloud"), b"bplist00".to_vec());
    let paused = store(folder, device);
    assert_eq!(
      edit_refusal(Some(&paused)).as_deref(),
      Some("this device's log cannot be read right now, edits are paused until it can")
    );
  }

  #[test]
  fn label_of_a_clean_folder() {
    assert_eq!(label(Some(&status(vec![device(true)]))), "Sync: in sync (1 device)");
  }

  #[test]
  fn label_of_a_onenote_import() {
    assert_eq!(label(None), "Sync: read-only");
  }
}
