//! What the sync panel shows: the header button's label and one colored row per status line.

use oxnote_store::{Level, SyncStatus};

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

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_store::{DeviceStatus, Unreadable};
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
    }
  }

  fn status(devices: Vec<DeviceStatus>) -> SyncStatus {
    SyncStatus {
      devices,
      missing_assets: Vec::new(),
      unreadable: Vec::new(),
      conflicts: Vec::new(),
      conflict_count: 0,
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
  fn label_of_a_clean_folder() {
    assert_eq!(label(Some(&status(vec![device(true)]))), "Sync: in sync (1 device)");
  }

  #[test]
  fn label_of_a_onenote_import() {
    assert_eq!(label(None), "Sync: read-only");
  }
}
