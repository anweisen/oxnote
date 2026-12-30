//! What the sync panel shows: the header button's label and one colored row per status line.

use oxnote_i18n::{Lang, format, msg};
use oxnote_store::{Storage, Store, SyncStatus};

/// `None` is a OneNote import: it has no folder to sync.
pub fn label(lang: Lang, status: Option<&SyncStatus>) -> String {
  match status {
    Some(s) => msg::sync_label(lang, &format::sync_summary(lang, s)),
    None => msg::sync_read_only(lang).into(),
  }
}

/// Why the store cannot save an edit now. A OneNote import has no store and the editor refuses its edits itself.
pub fn edit_refusal<S: Storage, C: Storage>(lang: Lang, store: Option<&Store<S, C>>) -> Option<String> {
  Some(format::store_error(lang, &store?.pause_reason()?))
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
  use oxnote_store::{DeviceStatus, Level, MemoryStorage, Unreadable};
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
      skipped: Vec::new(),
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
      lost_ids: Default::default(),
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
    let rows = s.lines();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].level, Level::Ok);
    assert_eq!(rows[1].level, Level::Ok);
    assert_eq!(
      rows[2].text,
      "log/x/00000001.jsonl: last line incomplete, still syncing"
    );
    assert_eq!(rows[2].level, Level::Problem);
    assert_eq!(rows[3].text, "log/y: cannot be read: denied");
    assert_eq!(rows[3].level, Level::Problem);
  }

  #[test]
  fn paused_edits_are_a_problem_row() {
    let mut s = status(vec![device(true)]);
    s.writable = false;
    let rows = s.lines();
    assert_eq!(rows[1].text, "edits paused: this device's log cannot be read");
    assert_eq!(rows[1].level, Level::Problem);
    assert_eq!(label(Lang::En, Some(&s)), "Sync: 1 sync problem");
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
    assert_eq!(edit_refusal(Lang::En, Some(&s)), None);
    assert_eq!(edit_refusal::<MemoryStorage, MemoryStorage>(Lang::En, None), None);

    let mut folder = s.storage().clone();
    folder.put(&format!("log/{device}/.00000001.jsonl.icloud"), b"bplist00".to_vec());
    let paused = store(folder, device);
    assert_eq!(
      edit_refusal(Lang::En, Some(&paused)).as_deref(),
      Some("this device's log cannot be read right now, edits are paused until it can")
    );
  }

  #[test]
  fn edits_are_refused_with_what_is_wrong_with_the_folder() {
    let nb = oxnote_core::Notebook::new("N");
    let mut s = Store::create(MemoryStorage::new(), nb.id, Uuid::new_v4()).unwrap();
    let format = oxnote_store::FOLDER_FORMAT + 1;
    let header = |id: Uuid, format: u32| format!(r#"{{"format":{format},"notebook":"{id}"}}"#);
    for (bad, why) in [
      (header(nb.id.0, format), format!("this notebook has format {format}")),
      (
        header(Uuid::new_v4(), format - 1),
        "the folder holds another notebook".into(),
      ),
      ("{".into(), "oxnote.json".into()),
    ] {
      s.storage_mut().put("oxnote.json", bad.into_bytes());
      let _ = s.refresh();
      let refusal = edit_refusal(Lang::En, Some(&s)).unwrap();
      assert!(refusal.starts_with(&why), "{refusal}");
    }
  }

  #[test]
  fn label_of_a_clean_folder() {
    assert_eq!(
      label(Lang::En, Some(&status(vec![device(true)]))),
      "Sync: in sync (1 device)"
    );
  }

  #[test]
  fn label_of_a_onenote_import() {
    assert_eq!(label(Lang::En, None), "Sync: read-only");
  }
}
