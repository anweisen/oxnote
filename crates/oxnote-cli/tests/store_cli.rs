//! `oxnote import` and reading the resulting notebook folder with `info`, `probe` and `convert`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn testdata(rel: &str) -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(rel)
}

fn temp_dir(name: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!("oxnote-cli-{}-{name}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  dir
}

/// Runs the CLI with its config directory redirected into `home` on every platform.
fn oxnote(home: &Path, args: &[&dyn AsRef<std::ffi::OsStr>]) -> Output {
  let mut cmd = Command::new(env!("CARGO_BIN_EXE_oxnote"));
  cmd
    .env("HOME", home)
    .env("XDG_CONFIG_HOME", home.join("xdg"))
    .env("APPDATA", home.join("appdata"))
    .env("XDG_CACHE_HOME", home.join("xdg-cache"))
    .env("LOCALAPPDATA", home.join("localappdata"));
  for a in args {
    cmd.arg(a);
  }
  cmd.output().unwrap()
}

fn ok(out: Output) -> String {
  assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
  String::from_utf8(out.stdout).unwrap()
}

fn device_file(home: &Path) -> PathBuf {
  if cfg!(windows) {
    home.join("appdata/oxnote/device-id")
  } else if cfg!(target_os = "macos") {
    home.join("Library/Application Support/oxnote/device-id")
  } else {
    home.join("xdg/oxnote/device-id")
  }
}

/// The snapshot cache folder of the notebook in `store`.
fn snapshot_dir(home: &Path, store: &Path) -> PathBuf {
  let header: serde_json::Value = serde_json::from_slice(&std::fs::read(store.join("oxnote.json")).unwrap()).unwrap();
  let base = if cfg!(windows) {
    home.join("localappdata")
  } else if cfg!(target_os = "macos") {
    home.join("Library/Caches")
  } else {
    home.join("xdg-cache")
  };
  base.join("oxnote/snapshots").join(header["notebook"].as_str().unwrap())
}

#[test]
fn streaming_import_writes_v4_cache_and_identical_notebook() {
  let home = temp_dir("import");
  let source = testdata("onenote-rs/New Section Group");
  let store = home.join("Notes.oxnote");
  let summary = ok(oxnote(&home, &[&"import", &source, &store]));
  assert!(summary.starts_with("imported "), "{summary}");

  // the device id was created on first use and names the log folder
  let device = std::fs::read_to_string(device_file(&home)).unwrap();
  let device = device.trim();
  assert!(store.join("log").join(device).join("00000000.jsonl").is_file());
  assert!(store.join("oxnote.json").is_file());
  // the snapshot goes to the local cache, not into the synced folder
  let snapshots = snapshot_dir(&home, &store);
  assert!(snapshots.join(format!("v4/{device}/index.bin")).is_file());
  let pages = snapshots.join(format!("v4/{device}/pages"));
  let nb = oxnote_import_one::import_path(&source).unwrap().notebook;
  let files: Vec<_> = std::fs::read_dir(pages)
    .unwrap()
    .map(|f| f.unwrap().file_name().into_string().unwrap())
    .collect();
  for page in nb.pages().filter(|p| !p.blocks.is_empty()) {
    assert!(
      files
        .iter()
        .any(|name| name.starts_with(&format!("{}.", page.id.0)) && name.ends_with(".bin"))
    );
  }
  assert!(!store.join("snapshots").exists());

  // the folder reads back exactly like the OneNote original
  assert_eq!(
    ok(oxnote(&home, &[&"info", &store])),
    ok(oxnote(&home, &[&"info", &source]))
  );
  let probe = |p: &Path| {
    let mut v: serde_json::Value = serde_json::from_str(&ok(oxnote(&home, &[&"probe", &p]))).unwrap();
    v.as_object_mut().unwrap().remove("source");
    v
  };
  assert_eq!(probe(&store), probe(&source));
  let convert = |p: &Path, out: &Path| {
    ok(oxnote(&home, &[&"convert", &p, &"--to", &"json", &"--out", &out]));
    std::fs::read(out.join("notebook.json")).unwrap()
  };
  assert_eq!(
    convert(&store, &home.join("store")),
    convert(&source, &home.join("source"))
  );

  // without the snapshot (another device's view), still the same
  assert_eq!(
    ok(oxnote(&home, &[&"info", &store, &"--no-cache"])),
    ok(oxnote(&home, &[&"info", &source]))
  );
  std::fs::remove_dir_all(&snapshots).unwrap();
  assert_eq!(
    ok(oxnote(&home, &[&"info", &store])),
    ok(oxnote(&home, &[&"info", &source]))
  );

  // export reads assets from the folder
  let html = home.join("html");
  ok(oxnote(&home, &[&"convert", &store, &"--to", &"html", &"--out", &html]));
  assert!(html.join("index.html").is_file());

  // never imports over an existing notebook
  let again = oxnote(&home, &[&"import", &source, &store]);
  assert!(!again.status.success());
  assert!(String::from_utf8_lossy(&again.stderr).contains("not an empty folder"));
  std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn import_into_current_directory() {
  let home = temp_dir("cwd");
  let out = home.join("empty");
  std::fs::create_dir(&out).unwrap();
  ok(
    Command::new(env!("CARGO_BIN_EXE_oxnote"))
      .current_dir(&out)
      .args([
        "--no-cache",
        "import",
        "--device",
        "6f786e6f-7465-4000-8000-000000000005",
      ])
      .arg(testdata("joplin-converter/Printout.one"))
      .arg(".")
      .output()
      .unwrap(),
  );
  assert!(out.join("oxnote.json").is_file());
  std::fs::remove_dir_all(home).unwrap();
}

#[cfg(unix)]
#[test]
fn import_preserves_destination_identity_and_permissions() {
  use std::os::unix::fs::{MetadataExt, PermissionsExt};
  let home = temp_dir("permissions");
  let out = home.join("empty");
  std::fs::create_dir(&out).unwrap();
  std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o750)).unwrap();
  let before = out.metadata().unwrap();
  ok(oxnote(
    &home,
    &[&"import", &testdata("joplin-converter/Printout.one"), &out],
  ));
  let after = out.metadata().unwrap();
  assert_eq!(after.mode(), before.mode());
  assert_eq!(after.ino(), before.ino());
  std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn failed_import_leaves_empty_destination_intact() {
  let home = temp_dir("locked-import");
  let source = testdata("joplin-converter/Printout.one");
  let store = home.join("first");
  let dest = home.join("second");
  std::fs::create_dir(&dest).unwrap();
  let device = "6f786e6f-7465-4000-8000-000000000005";
  let import = |out: &Path| oxnote(&home, &[&"import", &source, &out, &"--device", &device]);
  ok(import(&store));
  let lock = hold_writer_lock(&home, &store, device);
  let failed = oxnote(&home, &[&"--no-cache", &"import", &source, &dest, &"--device", &device]);
  assert!(!failed.status.success());
  assert!(String::from_utf8_lossy(&failed.stderr).contains("is writing this notebook"));
  assert!(std::fs::read_dir(&dest).unwrap().next().is_none());
  let failed = import(&dest);
  assert!(!failed.status.success());
  assert!(String::from_utf8_lossy(&failed.stderr).contains("is writing this notebook"));
  assert!(std::fs::read_dir(&dest).unwrap().next().is_none());
  lock.unlock().unwrap();
  ok(import(&dest));
  std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn import_with_explicit_device_and_assets() {
  let home = temp_dir("device");
  let device = "6f786e6f-7465-4000-8000-000000000001";
  let source = testdata("interop/OneWithFileData.one");
  let store = home.join("empty-dir");
  std::fs::create_dir_all(&store).unwrap();
  ok(oxnote(&home, &[&"import", &source, &store, &"--device", &device]));
  assert!(store.join("log").join(device).is_dir());
  assert!(!device_file(&home).exists());
  let assets: Vec<_> = std::fs::read_dir(store.join("assets")).unwrap().collect();
  assert!(!assets.is_empty());
  let json = home.join("json");
  ok(oxnote(&home, &[&"convert", &store, &"--to", &"json", &"--out", &json]));
  let from_source = home.join("json-source");
  ok(oxnote(
    &home,
    &[&"convert", &source, &"--to", &"json", &"--out", &from_source],
  ));
  assert_eq!(
    std::fs::read(json.join("notebook.json")).unwrap(),
    std::fs::read(from_source.join("notebook.json")).unwrap()
  );
  let count = |d: &Path| std::fs::read_dir(d.join("assets")).unwrap().count();
  assert_eq!(count(&json), count(&from_source));
  std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn no_cache_writes_no_snapshot() {
  let home = temp_dir("no-cache");
  let source = testdata("joplin-converter/ink.one");
  let store = home.join("Ink.oxnote");
  ok(oxnote(&home, &[&"--no-cache", &"import", &source, &store]));
  let dir = snapshot_dir(&home, &store);
  let device = std::fs::read_to_string(device_file(&home)).unwrap();
  assert!(dir.join(format!("{}.lock", device.trim())).is_file());
  assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
  assert!(!store.join("snapshots").exists());
  // ink survives the compact encoding exactly
  let a = home.join("a");
  let b = home.join("b");
  ok(oxnote(&home, &[&"convert", &store, &"--to", &"json", &"--out", &a]));
  ok(oxnote(&home, &[&"convert", &source, &"--to", &"json", &"--out", &b]));
  assert_eq!(
    std::fs::read(a.join("notebook.json")).unwrap(),
    std::fs::read(b.join("notebook.json")).unwrap()
  );
  std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn status_reports_a_removed_asset_and_a_torn_segment() {
  let home = temp_dir("status");
  let device = "6f786e6f-7465-4000-8000-000000000002";
  let source = testdata("interop/OneWithFileData.one");
  let store = home.join("Files.oxnote");
  ok(oxnote(&home, &[&"import", &source, &store, &"--device", &device]));
  let clean = ok(oxnote(&home, &[&"status", &store]));
  assert!(clean.starts_with("in sync (1 device)\ndevice 6f786e6f: "), "{clean}");

  let dir = std::fs::read_dir(store.join("assets"))
    .unwrap()
    .next()
    .unwrap()
    .unwrap();
  let asset = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap();
  std::fs::remove_file(asset.path()).unwrap();
  let segment = store.join("log").join(device).join("00000000.jsonl");
  let mut data = std::fs::read(&segment).unwrap();
  data.extend_from_slice(br#"{"seq":999999,"cl"#);
  std::fs::write(&segment, data).unwrap();

  let out = oxnote(&home, &[&"status", &store]);
  assert_eq!(out.status.code(), Some(0));
  let text = String::from_utf8(out.stdout).unwrap();
  assert!(text.starts_with("2 sync problems\n"), "{text}");
  let asset_rel = format!(
    "assets/{}/{}",
    dir.file_name().to_string_lossy(),
    asset.file_name().to_string_lossy()
  );
  assert!(text.contains(&format!("asset {asset_rel}: missing")), "{text}");
  assert!(
    text.contains(&format!(
      "log/{device}/00000000.jsonl: last line incomplete, still syncing"
    )),
    "{text}"
  );
  std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn insert_pdf_honors_no_cache_and_updates_v4_cache() {
  let home = temp_dir("insert-pdf-cache");
  let device = "6f786e6f-7465-4000-8000-000000000003";
  let source = testdata("onenote-rs/New Section 1.one");
  let pdf = testdata("pdf/shapes.pdf");
  let store = home.join("Pdf.oxnote");
  ok(oxnote(&home, &[&"import", &source, &store, &"--device", &device]));
  let index = snapshot_dir(&home, &store).join(format!("v4/{device}/index.bin"));
  let imported = std::fs::read(&index).unwrap();
  let insert = |extra: &[&dyn AsRef<std::ffi::OsStr>]| {
    let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> = extra.to_vec();
    args.extend([
      &"insert-pdf" as &dyn AsRef<std::ffi::OsStr>,
      &store,
      &pdf,
      &"--page",
      &"1",
      &"--device",
      &device,
    ]);
    ok(oxnote(&home, &args))
  };

  insert(&[&"--no-cache"]);
  assert_eq!(
    std::fs::read(&index).unwrap(),
    imported,
    "--no-cache leaves the snapshot alone"
  );

  insert(&[]);
  let updated = std::fs::read(&index).unwrap();
  assert_ne!(updated, imported, "the edit is in the snapshot");
  let warm = ok(oxnote(&home, &[&"info", &store, &"--warnings"]));
  assert!(warm.contains("2 PDF documents"), "{warm}");
  assert_eq!(
    warm,
    ok(oxnote(&home, &[&"info", &store, &"--warnings", &"--no-cache"]))
  );
  // opening again finds nothing to write
  ok(oxnote(&home, &[&"info", &store]));
  assert_eq!(std::fs::read(&index).unwrap(), updated);
  std::fs::remove_dir_all(&home).unwrap();
}

/// What the desktop app holds while it has the notebook open for `device` (`oxnote_store::local::WriterLock`). To
/// let go, `unlock` it: a process that another test starts at that moment shares the open file until it runs its own
/// program, so closing it here is not enough.
fn hold_writer_lock(home: &Path, store: &Path, device: &str) -> std::fs::File {
  let dir = snapshot_dir(home, store);
  std::fs::create_dir_all(&dir).unwrap();
  let file = std::fs::OpenOptions::new()
    .create(true)
    .truncate(false)
    .write(true)
    .open(dir.join(format!("{device}.lock")))
    .unwrap();
  file.try_lock().unwrap();
  file
}

#[test]
fn insert_pdf_is_refused_while_another_process_writes_as_this_device() {
  let home = temp_dir("insert-pdf-locked");
  let device = "6f786e6f-7465-4000-8000-000000000004";
  let source = testdata("onenote-rs/New Section 1.one");
  let pdf = testdata("pdf/shapes.pdf");
  let store = home.join("Locked.oxnote");
  ok(oxnote(&home, &[&"import", &source, &store, &"--device", &device]));
  let log = |s: &Path| std::fs::read(s.join(format!("log/{device}/00000000.jsonl"))).unwrap();
  let before = log(&store);
  let insert = || {
    oxnote(
      &home,
      &[&"insert-pdf", &store, &pdf, &"--page", &"1", &"--device", &device],
    )
  };
  let lock = hold_writer_lock(&home, &store, device);
  let refused = insert();
  assert!(
    !refused.status.success(),
    "{}",
    String::from_utf8_lossy(&refused.stdout)
  );
  let stderr = String::from_utf8_lossy(&refused.stderr);
  assert!(stderr.contains("is writing this notebook as this device"), "{stderr}");
  assert_eq!(log(&store), before, "nothing written");
  // --no-cache does not get around it
  assert!(
    !oxnote(
      &home,
      &[
        &"--no-cache",
        &"insert-pdf",
        &store,
        &pdf,
        &"--page",
        &"1",
        &"--device",
        &device
      ]
    )
    .status
    .success()
  );
  lock.unlock().unwrap();
  ok(insert());
  assert_ne!(log(&store), before);
  std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn readers_leave_the_cache_alone_while_another_process_writes() {
  let home = temp_dir("reader-locked");
  let device = "6f786e6f-7465-4000-8000-000000000005";
  let source = testdata("onenote-rs/New Section 1.one");
  let store = home.join("Read.oxnote");
  ok(oxnote(&home, &[&"import", &source, &store, &"--device", &device]));
  let cache = snapshot_dir(&home, &store);
  // a staged folder of a crashed process, old enough to be swept by a process that writes the cache
  let stale = cache.join(format!("v4/{device}/staged/1-0123456789abcdef0123456789abcdef"));
  std::fs::create_dir_all(&stale).unwrap();
  let file = stale.join("page.bin");
  std::fs::write(&file, b"x").unwrap();
  let old = std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 24 * 3600);
  std::fs::File::options()
    .write(true)
    .open(&file)
    .unwrap()
    .set_modified(old)
    .unwrap();
  let lock = hold_writer_lock(&home, &store, device);
  let expected = ok(oxnote(&home, &[&"info", &store, &"--no-cache"]));
  assert_eq!(ok(oxnote(&home, &[&"info", &store])), expected);
  ok(oxnote(&home, &[&"status", &store]));
  ok(oxnote(&home, &[&"probe", &store]));
  assert!(file.is_file(), "a reader swept the writer's cache folder");
  lock.unlock().unwrap();
  ok(oxnote(&home, &[&"info", &store]));
  assert!(!stale.exists(), "without a writer, readers still tidy up");
  std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn writer_lock_error_prevents_edits_and_imports() {
  let home = temp_dir("writer-lock-error");
  let source = testdata("joplin-converter/Printout.one");
  let store = home.join("first");
  let dest = home.join("second");
  ok(oxnote(&home, &[&"import", &source, &store]));
  let device = std::fs::read_to_string(device_file(&home)).unwrap();
  let device = device.trim();
  let log = store.join(format!("log/{device}/00000000.jsonl"));
  let before = std::fs::read(&log).unwrap();
  let path = snapshot_dir(&home, &store).join(format!("{device}.lock"));
  std::fs::remove_file(&path).unwrap();
  std::fs::create_dir(&path).unwrap();
  let refused = |args: &[&dyn AsRef<std::ffi::OsStr>]| {
    let out = oxnote(&home, args);
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(error.contains("writer lock"), "{error}");
    error
  };
  let pdf = testdata("pdf/shapes.pdf");
  let error = refused(&[&"--no-cache", &"insert-pdf", &store, &pdf, &"--page", &"1"]);
  assert!(error.contains(device), "{error}");
  // a second import of the notebook writes as another device: no lock at all then
  std::fs::remove_dir_all(snapshot_dir(&home, &store)).unwrap();
  std::fs::write(snapshot_dir(&home, &store), b"a file, not a folder").unwrap();
  refused(&[&"--no-cache", &"import", &source, &dest]);
  assert_eq!(before, std::fs::read(log).unwrap());
  assert!(!dest.exists());
  std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn writer_lock_without_cache_location_matches_desktop() {
  let home = temp_dir("writer-lock-temp");
  let source = testdata("onenote-rs/New Section 1.one");
  let store = home.join("notes");
  ok(oxnote(&home, &[&"import", &source, &store]));
  let device = uuid::Uuid::new_v4();
  let dir = std::env::temp_dir()
    .join("oxnote-locks")
    .join(snapshot_dir(&home, &store).file_name().unwrap());
  let lock = oxnote_store::local::WriterLock::acquire(&dir, device).unwrap().unwrap();
  let mut cmd = Command::new(env!("CARGO_BIN_EXE_oxnote"));
  cmd
    .env_remove("HOME")
    .env_remove("XDG_CACHE_HOME")
    .env_remove("LOCALAPPDATA")
    .arg("insert-pdf")
    .arg(&store)
    .arg(testdata("pdf/shapes.pdf"))
    .args(["--page", "1", "--device", &device.to_string()]);
  let out = cmd.output().unwrap();
  assert!(!out.status.success());
  assert!(String::from_utf8_lossy(&out.stderr).contains("is writing this notebook"));
  drop(lock);
  ok(cmd.output().unwrap());
  std::fs::remove_dir_all(&dir).unwrap();
  // the parent is shared by all notebooks: it goes only when this was the last one
  let _ = std::fs::remove_dir(dir.parent().unwrap());
  std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn info_warms_a_cold_cache_only_with_the_lock() {
  let home = temp_dir("reader-warm");
  let source = testdata("onenote-rs/New Section 1.one");
  let store = home.join("Read.oxnote");
  ok(oxnote(&home, &[&"--no-cache", &"import", &source, &store]));
  let cache = snapshot_dir(&home, &store);
  let device = uuid::Uuid::nil();
  let lock = hold_writer_lock(&home, &store, &device.to_string());
  let expected = ok(oxnote(&home, &[&"info", &store]));
  assert!(!cache.join("v4").exists());
  lock.unlock().unwrap();
  assert_eq!(ok(oxnote(&home, &[&"info", &store])), expected);
  let opened = oxnote_store::Store::open_read_only(
    oxnote_store::FsStorage::new(&store),
    Some(oxnote_store::FsStorage::new(cache)),
    device,
  )
  .unwrap();
  assert!(opened.cache_warm());
  std::fs::remove_dir_all(&home).unwrap();
}

/// `status` reads as the installation's own device, whose writer lock belongs to the app.
#[test]
fn status_never_takes_the_devices_writer_lock() {
  let home = temp_dir("status-lock");
  let source = testdata("onenote-rs/New Section 1.one");
  let store = home.join("Status.oxnote");
  ok(oxnote(&home, &[&"--no-cache", &"import", &source, &store]));
  let cache = snapshot_dir(&home, &store);
  let device = std::fs::read_to_string(device_file(&home)).unwrap();
  // taking the lock creates its file
  let lock = cache.join(format!("{}.lock", device.trim()));
  std::fs::remove_file(&lock).unwrap();
  let cold = ok(oxnote(&home, &[&"status", &store]));
  assert!(!lock.exists(), "status took the writer lock");
  assert!(!cache.join("v4").exists(), "status wrote the cache");
  // the same answer beside a running app, and from a warm cache
  let held = hold_writer_lock(&home, &store, device.trim());
  assert_eq!(ok(oxnote(&home, &[&"status", &store])), cold);
  held.unlock().unwrap();
  ok(oxnote(&home, &[&"info", &store]));
  assert_eq!(ok(oxnote(&home, &[&"status", &store])), cold);
  std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn status_names_a_device_id_used_twice() {
  let home = temp_dir("status-clash");
  let store = home.join("Status.oxnote");
  let source = testdata("onenote-rs/New Section 1.one");
  ok(oxnote(&home, &[&"--no-cache", &"import", &source, &store]));
  let device = std::fs::read_to_string(device_file(&home)).unwrap();
  let dir = store.join("log").join(device.trim());
  let line = |name: &str| {
    format!("{{\"seq\":1,\"clock\":1,\"time\":0,\"op\":{{\"type\":\"set_notebook\",\"name\":\"{name}\"}}}}\n")
  };
  std::fs::write(dir.join("00000000 (1).jsonl"), line("another")).unwrap();
  let out = ok(oxnote(&home, &[&"status", &store]));
  assert!(out.starts_with("1 sync problem"), "{out}");
  let short = &device[..8];
  let clash = format!(
    "device {short}: 1 operation written twice with different content (device id used by two installations), text typed in both may be incomplete"
  );
  assert!(out.contains(&clash), "{out}");
  std::fs::remove_dir_all(&home).unwrap();
}

fn copy_dir(from: &Path, to: &Path) {
  std::fs::create_dir_all(to).unwrap();
  for entry in std::fs::read_dir(from).unwrap() {
    let entry = entry.unwrap();
    let to = to.join(entry.file_name());
    match entry.path().is_dir() {
      true => copy_dir(&entry.path(), &to),
      false => drop(std::fs::copy(entry.path(), to).unwrap()),
    }
  }
}

fn log_devices(store: &Path) -> Vec<String> {
  let dirs = std::fs::read_dir(store.join("log")).unwrap();
  let mut dirs: Vec<String> = dirs.map(|d| d.unwrap().file_name().into_string().unwrap()).collect();
  dirs.sort();
  dirs
}

/// The store as the desktop app opens it.
fn app(home: &Path, store: &Path) -> oxnote_store::Store<oxnote_store::FsStorage> {
  let locks = snapshot_dir(home, store);
  let installation =
    oxnote_store::local::LocalInstallation::in_dirs(device_file(home).parent().unwrap(), locks.parent().unwrap());
  oxnote_store::Store::open_as(oxnote_store::FsStorage::new(store), None, installation).unwrap()
}

fn app_edit(store: &mut oxnote_store::Store<oxnote_store::FsStorage>) {
  let op = oxnote_store::Op::CreateSection {
    id: oxnote_core::SectionId::new(),
    parent: None,
    pos: "z".into(),
    name: "from the app".into(),
    color: None,
  };
  store.apply(vec![op], 0).unwrap();
}

#[test]
fn the_app_and_commands_write_as_one_device() {
  let home = temp_dir("one-device");
  let store = home.join("Notes.oxnote");
  ok(oxnote(
    &home,
    &[&"import", &testdata("onenote-rs/New Section 1.one"), &store],
  ));
  let insert = || {
    oxnote(
      &home,
      &[&"insert-pdf", &store, &testdata("pdf/shapes.pdf"), &"--page", &"1"],
    )
  };
  for crash in [false, true] {
    ok(insert());
    let mut opened = app(&home, &store);
    app_edit(&mut opened);
    let refused = insert();
    assert!(String::from_utf8_lossy(&refused.stderr).contains("is writing this notebook as this device"));
    if !crash {
      opened.end_session();
    }
    drop(opened);
    ok(insert());
  }
  let device = std::fs::read_to_string(device_file(&home)).unwrap();
  assert_eq!(log_devices(&store), [device.trim()]);
  std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_cloned_installation_writes_as_a_new_device() {
  let (home, clone) = (temp_dir("clone-a"), temp_dir("clone-b"));
  let store = home.join("Notes.oxnote");
  ok(oxnote(
    &home,
    &[&"import", &testdata("onenote-rs/New Section 1.one"), &store],
  ));
  copy_dir(&home, &clone);
  let old = std::fs::read_to_string(device_file(&home)).unwrap();
  let theirs = clone.join("Notes.oxnote");
  let pdf = testdata("pdf/shapes.pdf");
  ok(oxnote(&clone, &[&"insert-pdf", &theirs, &pdf, &"--page", &"1"]));
  assert_eq!(std::fs::read_to_string(device_file(&clone)).unwrap(), old);
  copy_dir(&theirs, &store);
  let files = || (std::fs::read(device_file(&home)).unwrap(), log_devices(&store));
  let before = files();
  // reading and `status` leave the id alone
  ok(oxnote(&home, &[&"status", &store]));
  ok(oxnote(&home, &[&"info", &store]));
  assert_eq!(files(), before);
  ok(oxnote(&home, &[&"insert-pdf", &store, &pdf, &"--page", &"1"]));
  let new = std::fs::read_to_string(device_file(&home)).unwrap();
  assert_ne!(new, old);
  let status = ok(oxnote(&home, &[&"status", &store]));
  assert!(status.starts_with("in sync (2 devices)\nthis device: "), "{status}");
  assert!(status.contains(&format!("\ndevice {}: ", &old[..8])), "{status}");
  let info = ok(oxnote(&home, &[&"info", &store]));
  assert!(info.contains("2 PDF documents"), "{info}");
  std::fs::remove_dir_all(&home).unwrap();
  std::fs::remove_dir_all(&clone).unwrap();
}

#[test]
fn import_and_info_on_onenote_backup_folder() {
  let home = temp_dir("backup-cli");
  let backup = home.join("CloudBackup");
  std::fs::create_dir_all(backup.join("Group")).unwrap();
  let older = testdata("onenote-rs/New Section 1.one");
  let newer = testdata("onenote-oracle/page-backgrounds.one");
  let lab_older = testdata("onenote-rs/New Section Group/New Section 2.one");
  let lab_newer = testdata("joplin-converter/Printout.one");
  // Newer content has an older filename date; default import picks by content, --backup-date picks by date.
  std::fs::copy(&newer, backup.join("Physics (On 2025-11-01).one")).unwrap();
  std::fs::copy(&older, backup.join("Physics (On 2025-11-15).one")).unwrap();
  std::fs::copy(&lab_older, backup.join("Group/Lab (Am 01.11.2025).one")).unwrap();
  std::fs::copy(&lab_newer, backup.join("Group/Lab (Am 15.11.2025).one")).unwrap();

  std::fs::copy(&newer, backup.join("Group/Other (On 2025-11-01).one")).unwrap();
  let store_default = home.join("Default.oxnote");
  ok(oxnote(&home, &[&"import", &backup, &store_default]));
  let info_default = ok(oxnote(&home, &[&"info", &store_default]));
  assert!(info_default.contains("section \"Physics\" (16 pages"), "{info_default}");
  assert!(info_default.contains("section \"Other\" (16 pages"), "{info_default}");
  assert!(info_default.contains("group \"Group\""), "{info_default}");
  assert!(info_default.contains("section \"Lab\" (1 pages"), "{info_default}");
  assert!(info_default.contains("1 pdf pages"), "{info_default}");
  assert!(!info_default.contains("(On "), "{info_default}");
  assert!(!info_default.contains("(Am "), "{info_default}");

  // With --backup-date 2025-11-05, Lab selects the 2025-11-01 copy (2 pages) instead of 2025-11-15 (1 pdf page).
  let store_dated = home.join("Dated.oxnote");
  ok(oxnote(
    &home,
    &[&"import", &backup, &store_dated, &"--backup-date", &"2025-11-05"],
  ));
  let info_dated = ok(oxnote(&home, &[&"info", &store_dated]));
  assert!(info_dated.contains("section \"Lab\" (2 pages"), "{info_dated}");

  // `info --backup-date` matches the imported notebook and rejects --backup-date on an oxnote store folder.
  let info_direct = ok(oxnote(
    &home,
    &[&"info", &backup, &"--backup-date", &"2025-11-05", &"--warnings"],
  ));
  assert!(info_direct.contains("section \"Lab\" (2 pages"), "{info_direct}");
  assert!(info_direct.contains("no backup copy on 2025-11-05"), "{info_direct}");

  let bad = oxnote(&home, &[&"info", &store_dated, &"--backup-date", &"2025-11-05"]);
  assert!(!bad.status.success());
  assert!(
    String::from_utf8_lossy(&bad.stderr).contains("--backup-date only applies to OneNote backup folders"),
    "{}",
    String::from_utf8_lossy(&bad.stderr)
  );

  std::fs::remove_dir_all(&home).unwrap();
}
