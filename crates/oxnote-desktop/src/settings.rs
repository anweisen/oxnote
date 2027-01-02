//! `settings.json` beside the device id ([`Settings`]). Written on its own thread, so a slow disk never holds up input.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use oxnote_editor::{Settings, settings::SettingsChanges};
use oxnote_store::{FsStorage, Storage};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dock {
  Left,
  Right,
  #[default]
  #[serde(other)]
  Top,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextSize {
  #[default]
  Normal,
  Large,
  Larger,
  Double,
}

impl TextSize {
  pub const ALL: [Self; 4] = [Self::Normal, Self::Large, Self::Larger, Self::Double];

  pub const fn percent(self) -> u16 {
    match self {
      Self::Normal => oxnote_ui::values::size::TEXT_SIZES[0],
      Self::Large => oxnote_ui::values::size::TEXT_SIZES[1],
      Self::Larger => oxnote_ui::values::size::TEXT_SIZES[2],
      Self::Double => oxnote_ui::values::size::TEXT_SIZES[3],
    }
  }

  pub const fn scale(self) -> f32 {
    self.percent() as f32 / 100.
  }

  pub const fn from_percent(percent: u16) -> Option<Self> {
    match percent {
      100 => Some(Self::Normal),
      125 => Some(Self::Large),
      150 => Some(Self::Larger),
      200 => Some(Self::Double),
      _ => None,
    }
  }
}

impl serde::Serialize for TextSize {
  fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_u16(self.percent())
  }
}

impl<'de> serde::Deserialize<'de> for TextSize {
  fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
    let value = Value::deserialize(deserializer)?;
    let percent = value.as_u64().and_then(|v| u16::try_from(v).ok());
    Ok(percent.and_then(Self::from_percent).unwrap_or_default())
  }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Appearance {
  pub light: bool,
  pub dock: Dock,
  /// The width of the page list, if the user changed it.
  pub list: Option<f32>,
  /// Interface text size in percent (100, 125, 150 or 200).
  pub text_size: TextSize,
}

#[derive(Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct Preferences {
  #[serde(flatten)]
  pub settings: Settings,
  pub appearance: Appearance,
}

impl Preferences {
  fn parse(json: &Value) -> Self {
    Self {
      settings: Settings::from_value(json),
      appearance: serde_json::from_value(json["appearance"].clone()).unwrap_or_default(),
    }
  }

  fn json(self) -> Value {
    serde_json::to_value(self).expect("plain settings")
  }
}

enum Request {
  Save(Box<(Preferences, Preferences)>),
  Read(Sender<Option<Preferences>>),
}

/// Without a path (no config directory) the settings last until the app closes.
pub struct SettingsFile {
  pub appearance: Appearance,
  path: Option<PathBuf>,
  writer: Option<(Sender<Request>, JoinHandle<()>)>,
  previous: Preferences,
  pub revision: u64,
}

impl SettingsFile {
  pub fn new(path: Option<PathBuf>) -> Self {
    Self {
      path,
      writer: None,
      previous: Preferences::default(),
      revision: 0,
      appearance: Appearance::default(),
    }
  }

  pub fn load(&mut self) -> Settings {
    let prefs = self
      .path
      .as_deref()
      .and_then(|path| read(path, &SettingsChanges::default()))
      .unwrap_or_default();
    self.accept(prefs);
    prefs.settings
  }

  pub fn accept(&mut self, prefs: Preferences) {
    self.previous = prefs;
    self.appearance = prefs.appearance;
  }

  /// Queue a read behind any writes already made here. Run the returned function off the UI thread.
  pub fn reader(&self) -> impl FnOnce() -> Option<Preferences> + use<> {
    let path = self.path.clone();
    let reply = self.writer.as_ref().map(|(writer, _)| {
      let (tx, rx) = channel();
      let _ = writer.send(Request::Read(tx));
      rx
    });
    move || match reply {
      Some(rx) => rx.recv().ok().flatten(),
      None => activated(&path?, &SettingsChanges::default()),
    }
  }

  pub fn save(&mut self, settings: &Settings) {
    let Some(path) = &self.path else { return };
    let (tx, _) = self.writer.get_or_insert_with(|| {
      let (tx, rx) = channel();
      let path = path.clone();
      (tx, std::thread::spawn(move || write_all(&path, &rx)))
    });
    let next = Preferences {
      settings: *settings,
      appearance: self.appearance,
    };
    let _ = tx.send(Request::Save(Box::new((self.previous, next))));
    self.previous = next;
    self.revision += 1;
  }

  pub fn finish(&mut self) {
    if let Some((tx, thread)) = self.writer.take() {
      drop(tx);
      let _ = thread.join();
    }
  }
}

fn object(bytes: &[u8]) -> Option<Value> {
  serde_json::from_slice::<Value>(bytes).ok().filter(Value::is_object)
}

fn activated(path: &Path, changes: &SettingsChanges) -> Option<Preferences> {
  // A single activation read must see the result of a replacement already in progress.
  let lock = std::fs::File::open(path.with_added_extension("lock")).ok();
  if let Some(lock) = &lock {
    unlocked_too(lock.lock_shared());
  }
  read(path, changes)
}

/// Some network folders have no file locks. Going on without one risks a change of another window made at the same
/// moment, giving up would save nothing at all.
fn unlocked_too(locked: std::io::Result<()>) {
  if let Err(e) = locked {
    eprintln!("settings used without a lock: {e}");
  }
}

fn read(path: &Path, changes: &SettingsChanges) -> Option<Preferences> {
  let bytes = match std::fs::read(path) {
    Ok(bytes) => bytes,
    Err(e) => {
      if e.kind() != ErrorKind::NotFound {
        eprintln!("settings not read: {}: {e}", path.display());
      }
      return None;
    }
  };
  let mut json = object(&bytes)?;
  changes.apply(&mut json);
  Some(Preferences::parse(&json))
}

fn write_all(path: &Path, rx: &Receiver<Request>) {
  let mut changes = SettingsChanges::default();
  let mut failed = None;
  let mut next = rx.recv().ok();
  while let Some(request) = next.take() {
    match request {
      Request::Read(reply) => {
        let _ = reply.send(activated(path, &changes));
      }
      Request::Save(pair) => {
        let (before, mut current) = *pair;
        changes.record(&before.json(), &current.json());
        while let Ok(request) = rx.try_recv() {
          let Request::Save(pair) = request else {
            next = Some(request);
            break;
          };
          let (before, after) = *pair;
          changes.record(&before.json(), &after.json());
          current = after;
        }
        match write(path, &changes, current) {
          Ok(()) => {
            changes = SettingsChanges::default();
            failed = None;
          }
          Err(e) => {
            eprintln!("settings not saved: {}: {e}", path.display());
            failed = Some(current);
          }
        }
      }
    }
    next = next.or_else(|| rx.recv().ok());
  }
  if let Some(current) = failed
    && let Err(e) = write(path, &changes, current)
  {
    eprintln!("settings not saved at exit: {}: {e}", path.display());
  }
}

fn write(path: &Path, changes: &SettingsChanges, current: Preferences) -> std::io::Result<()> {
  let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
    return Err(ErrorKind::InvalidInput.into());
  };
  std::fs::create_dir_all(dir)?;
  // Replacing the document changes its inode, so all processes lock a permanent sibling.
  let lock = std::fs::OpenOptions::new()
    .create(true)
    .truncate(false)
    .write(true)
    .open(path.with_added_extension("lock"))?;
  unlocked_too(lock.lock());
  let mut storage = FsStorage::new(dir);
  let json = match std::fs::read(path) {
    Ok(bytes) => match object(&bytes) {
      Some(mut json) => {
        changes.apply(&mut json);
        json
      }
      None => {
        let backup = format!("{name}.broken");
        if !dir.join(&backup).try_exists()? {
          storage.replace(&backup, &bytes)?;
        }
        current.json()
      }
    },
    Err(e) if e.kind() == ErrorKind::NotFound => current.json(),
    Err(e) => return Err(e),
  };
  storage.replace(name, &serde_json::to_vec_pretty(&json)?)
}

#[cfg(test)]
mod tests {
  use super::*;
  use oxnote_editor::settings::LanguageTag;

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
      file.appearance = Appearance {
        light: true,
        dock,
        list: Some(300.),
        text_size: TextSize::Larger,
      };
      file.save(&Settings::default());
      file.finish();
      let mut reopened = SettingsFile::new(Some(path.clone()));
      assert_eq!(reopened.load(), Settings::default());
      assert_eq!(reopened.appearance, file.appearance);
    }
    for size in TextSize::ALL {
      file.appearance.text_size = size;
      file.save(&Settings::default());
      file.finish();
      let mut reopened = SettingsFile::new(Some(path.clone()));
      reopened.load();
      assert_eq!(reopened.appearance.text_size, size);
    }
    for bad in [
      r#"{"appearance":{"dock":"unknown","light":true,"text_size":175}}"#,
      r#"{"appearance":{"dock":"unknown","light":true,"text_size":"huge"}}"#,
      r#"{"appearance":{"dock":"unknown","light":true}}"#,
    ] {
      std::fs::write(&path, bad).unwrap();
      file.load();
      assert_eq!(
        file.appearance,
        Appearance {
          light: true,
          dock: Dock::Top,
          list: None,
          text_size: TextSize::Normal,
        }
      );
    }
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
      2,
      "only the settings and their lock stay"
    );
    std::fs::remove_dir_all(&dir).unwrap();
  }

  fn pair(path: &Path) -> (SettingsFile, Settings) {
    let mut file = SettingsFile::new(Some(path.to_owned()));
    let settings = file.load();
    (file, settings)
  }

  #[test]
  fn independent_writers_merge_in_either_order() {
    for reverse in [true, false] {
      let dir = temp();
      let path = dir.join("settings.json");
      let (mut a, mut x) = pair(&path);
      let (mut b, mut y) = pair(&path);
      a.appearance.light = true;
      x.pen.width_mm = 1.0;
      b.appearance.dock = Dock::Right;
      y.pen.color = oxnote_editor::Presets::of(oxnote_core::InkTool::Pen)
        .color("red")
        .unwrap();
      y.language = LanguageTag::new("de");
      let mut saves = [(&mut a, x), (&mut b, y)];
      if reverse {
        saves.reverse();
      }
      for (file, value) in saves {
        file.save(&value);
        file.finish();
      }
      let (file, result) = pair(&path);
      assert_eq!(result.pen.width_mm, x.pen.width_mm);
      assert_eq!(result.pen.color, y.pen.color);
      assert_eq!(result.language, y.language);
      assert!(file.appearance.light);
      assert_eq!(file.appearance.dock, Dock::Right);
      std::fs::remove_dir_all(dir).unwrap();
    }
  }

  #[test]
  fn unknown_fields_survive_including_inside_a_pen() {
    let dir = temp();
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("settings.json");
    std::fs::write(&path, r#"{"extra":42,"pen":{"future":true},"appearance":{"alpha":1}}"#).unwrap();
    let (mut file, mut settings) = pair(&path);
    settings.pen.width_mm = 1.0;
    file.appearance.light = true;
    file.save(&settings);
    file.finish();
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(json["extra"], 42);
    assert_eq!(json["pen"]["future"], true);
    assert_eq!(json["appearance"]["alpha"], 1);
    std::fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn delayed_writer_reads_after_locking() {
    let dir = temp();
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("settings.json");
    let (mut file, mut settings) = pair(&path);
    let lock = std::fs::File::create(dir.join("settings.json.lock")).unwrap();
    lock.lock().unwrap();
    settings.language = LanguageTag::new("de");
    file.save(&settings);
    let (tx, rx) = channel();
    let join = std::thread::spawn(move || {
      file.finish();
      tx.send(()).unwrap();
    });
    let early = rx.recv_timeout(std::time::Duration::from_millis(100));
    std::fs::write(&path, r#"{"pen_seen":true}"#).unwrap();
    drop(lock);
    join.join().unwrap();
    assert!(early.is_err());
    let (_, saved) = pair(&path);
    assert!(saved.pen_seen);
    assert_eq!(saved.language, settings.language);
    std::fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn activation_waits_for_a_replacement_in_progress() {
    let dir = temp();
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("settings.json");
    std::fs::write(&path, "{}").unwrap();
    let (file, _) = pair(&path);
    let lock = std::fs::File::create(dir.join("settings.json.lock")).unwrap();
    lock.lock().unwrap();
    let read = file.reader();
    let (tx, rx) = channel();
    let join = std::thread::spawn(move || tx.send(read().unwrap().settings.language).unwrap());
    let early = rx.recv_timeout(std::time::Duration::from_millis(100));
    std::fs::write(&path, r#"{"language":"de"}"#).unwrap();
    drop(lock);
    join.join().unwrap();
    assert!(early.is_err(), "activation read the previous file");
    assert_eq!(rx.recv().unwrap(), LanguageTag::new("de"));
    std::fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn broken_file_is_kept_once_and_repaired_from_the_window() {
    let dir = temp();
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("settings.json");
    std::fs::write(&path, r#"{"pen_seen":true}"#).unwrap();
    let (mut file, mut settings) = pair(&path);
    for broken in ["{", "", "[]"] {
      std::fs::write(&path, broken).unwrap();
      assert!(file.reader()().is_none());
      settings.language = LanguageTag::new("de");
      file.save(&settings);
      file.finish();
      assert_eq!(std::fs::read(dir.join("settings.json.broken")).unwrap(), b"{");
      assert_eq!(pair(&path).1, settings);
    }
    std::fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn failed_save_retries_at_exit() {
    let dir = temp();
    std::fs::write(&dir, "").unwrap();
    let path = dir.join("settings.json");
    let (mut file, mut settings) = pair(&path);
    settings.language = LanguageTag::new("de");
    file.save(&settings);
    assert!(file.reader()().is_none());
    std::fs::remove_file(&dir).unwrap();
    file.finish();
    assert_eq!(pair(&path).1.language, settings.language);
    std::fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn failed_fields_win_on_activation_and_retry_on_the_next_edit() {
    let dir = temp();
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("settings.json");
    let (mut file, mut settings) = pair(&path);
    let blocked = dir.join("settings.json.lock");
    std::fs::create_dir(&blocked).unwrap();
    settings.language = LanguageTag::new("de");
    file.save(&settings);
    assert!(file.reader()().is_none());
    std::fs::remove_dir(&blocked).unwrap();
    std::fs::write(&path, r#"{"pen_seen":true,"language":"en"}"#).unwrap();
    let observed = file.reader()().unwrap();
    assert_eq!(observed.settings.language, settings.language);
    assert!(observed.settings.pen_seen);
    file.accept(observed);
    file.appearance.light = true;
    file.save(&observed.settings);
    file.finish();
    let (reopened, saved) = pair(&path);
    assert!(reopened.appearance.light);
    assert_eq!(saved, observed.settings);
    std::fs::remove_dir_all(dir).unwrap();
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
