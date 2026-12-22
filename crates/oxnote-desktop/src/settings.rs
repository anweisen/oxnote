//! `settings.json` beside the device id ([`Settings`]). Written on its own thread, so a slow disk never holds up input.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use oxnote_editor::Settings;
use oxnote_store::{FsStorage, Storage};

/// Without a path (no config directory) the settings last until the app closes.
pub struct SettingsFile {
  path: Option<PathBuf>,
  writer: Option<(Sender<String>, JoinHandle<()>)>,
}

impl SettingsFile {
  pub fn new(path: Option<PathBuf>) -> Self {
    Self { path, writer: None }
  }

  /// The stored settings; what cannot be read is logged and gets the defaults.
  pub fn load(&self) -> Settings {
    let Some(path) = &self.path else {
      return Settings::default();
    };
    match std::fs::read(path) {
      Ok(bytes) => Settings::parse(&String::from_utf8_lossy(&bytes)),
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
      let path = path.clone();
      (tx, std::thread::spawn(move || write_all(&path, &rx)))
    });
    let _ = tx.send(settings.to_json());
  }

  /// Waits until everything saved is written: before the app exits.
  pub fn finish(&mut self) {
    if let Some((tx, thread)) = self.writer.take() {
      drop(tx);
      let _ = thread.join();
    }
  }
}

fn write_all(path: &Path, rx: &Receiver<String>) {
  while let Ok(first) = rx.recv() {
    let json = rx.try_iter().last().unwrap_or(first);
    if let Err(e) = write(path, &json) {
      eprintln!("settings not saved: {}: {e}", path.display());
    }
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
    none.save(&none.load());
    none.finish();
    std::fs::remove_dir_all(&dir).unwrap();
  }
}
