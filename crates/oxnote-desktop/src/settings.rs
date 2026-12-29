//! `settings.json` beside the device id ([`Settings`]). Written on its own thread, so a slow disk never holds up input.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use oxnote_editor::{Settings, settings::LanguageTag};
use oxnote_store::{FsStorage, Storage};

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dock {
  Left,
  Right,
  #[default]
  #[serde(other)]
  Top,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Appearance {
  pub light: bool,
  pub dock: Dock,
}

/// Without a path (no config directory) the settings last until the app closes.
pub struct SettingsFile {
  pub appearance: Appearance,
  path: Option<PathBuf>,
  writer: Option<(Sender<String>, JoinHandle<()>)>,
  /// How often something was saved, and how much of it is through.
  saves: u64,
  written: Arc<AtomicU64>,
  /// The language the file had when it was last looked at.
  language: Option<LanguageTag>,
}

/// The language in the file at `path`, `None` if there is no such file to read.
pub fn stored_language(path: &Path) -> Option<Option<LanguageTag>> {
  let json = std::fs::read_to_string(path).ok()?;
  Some(Settings::parse(&json).language)
}

impl SettingsFile {
  pub fn new(path: Option<PathBuf>) -> Self {
    Self {
      path,
      writer: None,
      saves: 0,
      written: Arc::default(),
      language: None,
      appearance: Appearance::default(),
    }
  }

  pub fn path(&self) -> Option<&Path> {
    self.path.as_deref()
  }

  /// The stored settings; what cannot be read is logged and gets the defaults.
  pub fn load(&mut self) -> Settings {
    let Some(path) = &self.path else {
      return Settings::default();
    };
    match std::fs::read(path) {
      Ok(bytes) => {
        #[derive(Default, serde::Deserialize)]
        struct Preferences {
          #[serde(default)]
          appearance: Appearance,
        }
        self.appearance = serde_json::from_slice::<Preferences>(&bytes)
          .unwrap_or_default()
          .appearance;
        let settings = Settings::parse(&String::from_utf8_lossy(&bytes));
        self.language = settings.language;
        settings
      }
      Err(e) => {
        if e.kind() != ErrorKind::NotFound {
          eprintln!("settings not read, using the defaults: {}: {e}", path.display());
        }
        Settings::default()
      }
    }
  }

  /// Writes `settings` in the background; of several waiting ones only the last. A failure is logged.
  pub fn save(&mut self, settings: &Settings) {
    let Some(path) = &self.path else { return };
    let (tx, _) = self.writer.get_or_insert_with(|| {
      let (tx, rx) = channel();
      let (path, written) = (path.clone(), self.written.clone());
      (tx, std::thread::spawn(move || write_all(&path, &rx, &written)))
    });
    #[derive(serde::Serialize)]
    struct Preferences<'a> {
      #[serde(flatten)]
      settings: &'a Settings,
      appearance: Appearance,
    }
    let data = Preferences {
      settings,
      appearance: self.appearance,
    };
    let _ = tx.send(serde_json::to_string_pretty(&data).expect("plain settings"));
    self.saves += 1;
  }

  pub fn saves(&self) -> u64 {
    self.saves
  }

  /// Whether `stored`, read after `saves` saves, is a change by another process. What was read while a save of this one
  /// was on its way may be older than the choice made here, and a save that failed is no reason to take it back.
  pub fn changed_elsewhere(&mut self, saves: u64, stored: Option<LanguageTag>) -> bool {
    if saves != self.saves || self.written.load(Ordering::Acquire) != saves {
      return false;
    }
    std::mem::replace(&mut self.language, stored) != stored
  }

  /// Waits until everything saved is written: before the app exits.
  pub fn finish(&mut self) {
    if let Some((tx, thread)) = self.writer.take() {
      drop(tx);
      let _ = thread.join();
    }
  }
}

fn write_all(path: &Path, rx: &Receiver<String>, written: &AtomicU64) {
  while let Ok(first) = rx.recv() {
    let mut count = 1;
    let json = rx.try_iter().inspect(|_| count += 1).last().unwrap_or(first);
    if let Err(e) = write(path, &json) {
      eprintln!("settings not saved: {}: {e}", path.display());
    }
    written.fetch_add(count, Ordering::Release);
  }
}

fn write(path: &Path, json: &str) -> std::io::Result<()> {
  let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
    return Err(ErrorKind::InvalidInput.into());
  };
  FsStorage::new(dir).replace(name, json.as_bytes())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn temp() -> PathBuf {
    std::env::temp_dir().join(format!("oxnote-settings-{}", uuid::Uuid::new_v4().simple()))
  }

  #[test]
  fn appearance_is_local_and_tolerates_unknown_docks() {
    let dir = temp();
    let path = dir.join("settings.json");
    let mut file = SettingsFile::new(Some(path.clone()));
    assert_eq!(file.appearance, Appearance::default());
    for dock in [Dock::Left, Dock::Right, Dock::Top] {
      file.appearance = Appearance { light: true, dock };
      file.save(&Settings::default());
      file.finish();
      let mut reopened = SettingsFile::new(Some(path.clone()));
      assert_eq!(reopened.load(), Settings::default());
      assert_eq!(reopened.appearance, file.appearance);
    }
    std::fs::write(&path, r#"{"appearance":{"dock":"unknown","light":true}}"#).unwrap();
    file.load();
    assert_eq!(
      file.appearance,
      Appearance {
        light: true,
        dock: Dock::Top
      }
    );
    std::fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn settings_survive_a_restart() {
    let dir = temp();
    let path = dir.join("oxnote").join("settings.json");
    let mut file = SettingsFile::new(Some(path.clone()));
    let mut settings = file.load();
    assert_eq!(settings, Settings::default(), "no file yet");
    for width in [0.25, 0.7, 1.0] {
      settings.pen.width_mm = width;
      file.save(&settings);
    }
    file.finish();
    assert_eq!(SettingsFile::new(Some(path.clone())).load(), settings);
    settings.pen_seen = true;
    file.save(&settings);
    file.finish();
    assert_eq!(
      SettingsFile::new(Some(path)).load(),
      settings,
      "saves again after finish"
    );
    assert_eq!(
      std::fs::read_dir(dir.join("oxnote")).unwrap().count(),
      1,
      "no temporary file stays"
    );
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn only_another_process_changes_the_language() {
    let tag = LanguageTag::new;
    let dir = temp();
    let path = dir.join("settings.json");
    let mut file = SettingsFile::new(Some(path.clone()));
    let mut settings = file.load();
    assert_eq!(stored_language(&path), None, "no file yet");
    settings.language = tag("de");
    let before = file.saves();
    file.save(&settings);
    assert!(!file.changed_elsewhere(before, tag("en")), "read before the save");
    file.finish();
    assert_eq!(stored_language(&path), Some(tag("de")));
    assert!(
      !file.changed_elsewhere(before, tag("en")),
      "read before the save, looked at after it"
    );

    settings.language = None;
    let mut other = SettingsFile::new(Some(path.clone()));
    other.load();
    other.save(&settings);
    other.finish();
    file.changed_elsewhere(file.saves(), tag("de"));
    assert!(file.changed_elsewhere(file.saves(), stored_language(&path).unwrap()));
    assert!(!file.changed_elsewhere(file.saves(), None), "told once");
    std::fs::remove_dir_all(&dir).unwrap();

    std::fs::write(&dir, "").unwrap();
    settings.language = tag("de");
    file.save(&settings);
    file.finish();
    assert!(
      !file.changed_elsewhere(file.saves(), None),
      "a failed save keeps the choice"
    );
    std::fs::remove_file(&dir).unwrap();
  }

  #[test]
  fn unreadable_and_unwritable_files_stop_nothing() {
    let dir = temp();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    std::fs::write(&path, [0xff, 0xfe, b'{']).unwrap();
    assert_eq!(SettingsFile::new(Some(path)).load(), Settings::default());
    // a file where the folder should be: neither readable nor writable
    let blocked = dir.join("settings.json").join("settings.json");
    let mut file = SettingsFile::new(Some(blocked));
    assert_eq!(file.load(), Settings::default());
    file.save(&Settings::default());
    file.finish();
    let mut none = SettingsFile::new(None);
    let defaults = none.load();
    none.save(&defaults);
    none.finish();
    std::fs::remove_dir_all(&dir).unwrap();
  }
}
