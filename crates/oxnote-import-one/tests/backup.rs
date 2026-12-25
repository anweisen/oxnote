//! Integration tests for importing OneNote local backup folders (native FS and in-memory `MemoryFiles`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use oxnote_core::{AssetStore, ContentHash, Notebook, Section, SectionEntry};
use oxnote_import_one::{
  AssetSink, BackupDate, ImportError, ImportOptions, MemoryFiles, import_files, import_files_with_options, import_path,
  import_path_with_options, import_path_with_sink,
};

fn testdata(rel: &str) -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(rel)
}

fn temp_dir(name: &str) -> PathBuf {
  let dir = std::env::temp_dir().join(format!("oxnote-backup-test-{}-{name}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  dir
}

fn load_memory_files(root: &Path) -> MemoryFiles {
  fn add(files: &mut MemoryFiles, dir: &Path, prefix: &str) {
    for entry in std::fs::read_dir(dir).unwrap() {
      let path = entry.unwrap().path();
      let name = format!("{prefix}/{}", path.file_name().unwrap().to_str().unwrap());
      if path.is_dir() {
        add(files, &path, &name);
      } else {
        files.insert(&name, std::fs::read(&path).unwrap()).unwrap();
      }
    }
  }
  let mut files = MemoryFiles::new();
  add(&mut files, root, root.file_name().unwrap().to_str().unwrap());
  files
}

fn max_modified_ms(nb: &Notebook) -> i64 {
  nb.pages().filter_map(|p| p.modified_ms).max().unwrap_or(i64::MIN)
}

fn find_section<'a>(entries: &'a [SectionEntry], path: &[&str]) -> Option<&'a Section> {
  let (first, rest) = path.split_first()?;
  for entry in entries {
    match entry {
      SectionEntry::Section(s) if rest.is_empty() && s.name == *first => return Some(s),
      SectionEntry::Group(g) if !rest.is_empty() && g.name == *first => {
        return find_section(&g.entries, rest);
      }
      _ => {}
    }
  }
  None
}

fn all_section_paths(nb: &Notebook) -> Vec<Vec<String>> {
  nb.sections()
    .into_iter()
    .map(|(path, s)| {
      let mut out: Vec<String> = path.into_iter().map(str::to_owned).collect();
      out.push(s.name.clone());
      out
    })
    .collect()
}

#[test]
fn backup_folder_groups_copies_and_picks_newest_by_content_not_filename() {
  let older_path = testdata("onenote-rs/New Section 1.one");
  let newer_path = testdata("onenote-oracle/page-backgrounds.one");
  let third_path = testdata("joplin-converter/ink.one");

  let older_nb = import_path(&older_path).unwrap().notebook;
  let newer_nb = import_path(&newer_path).unwrap().notebook;
  let third_nb = import_path(&third_path).unwrap().notebook;
  assert!(
    max_modified_ms(&newer_nb) > max_modified_ms(&older_nb),
    "precondition: page-backgrounds.one must have newer timestamps than New Section 1.one"
  );

  let root = temp_dir("content-wins");
  let nb_dir = root.join("CloudNotebook");
  std::fs::create_dir_all(nb_dir.join("Lectures/Labs")).unwrap();
  std::fs::create_dir_all(nb_dir.join("OneNote_RecycleBin")).unwrap();
  std::fs::create_dir_all(nb_dir.join("Physics_onefiles")).unwrap();

  // Newer content has an OLDER filename date; older content has a NEWER filename date.
  std::fs::copy(&newer_path, nb_dir.join("Physics (On 2025-11-01).one")).unwrap();
  std::fs::copy(&older_path, nb_dir.join("Physics (On 2025-11-15).one")).unwrap();

  // German dot-separated dates: newer content in the earlier dated filename.
  std::fs::copy(&newer_path, nb_dir.join("Notizen (Am 01.11.2025).one")).unwrap();
  std::fs::copy(&older_path, nb_dir.join("Notizen (Am 15.11.2025).one")).unwrap();

  // French dash-separated dates.
  std::fs::copy(&older_path, nb_dir.join("Notes (Le 01-11-2025).one")).unwrap();
  std::fs::copy(&newer_path, nb_dir.join("Notes (Le 15-11-2025).one")).unwrap();

  // Section whose own name already contains parentheses.
  std::fs::copy(&older_path, nb_dir.join("Math (Algebra) (On 11-1-2025).one")).unwrap();
  std::fs::copy(&newer_path, nb_dir.join("Math (Algebra) (On 11-15-2025).one")).unwrap();

  // Plain sections with parentheses that must NOT be stripped or merged.
  std::fs::copy(&third_path, nb_dir.join("Notes (2025).one")).unwrap();
  std::fs::copy(&third_path, nb_dir.join("Lecture (1).one")).unwrap();
  std::fs::copy(&third_path, nb_dir.join("Meeting (Draft 2025-11-01).one")).unwrap();

  // Nested section groups.
  std::fs::copy(&older_path, nb_dir.join("Lectures/Week 1 (El 01-11-2025).one")).unwrap();
  std::fs::copy(&newer_path, nb_dir.join("Lectures/Week 1 (El 15-11-2025).one")).unwrap();
  std::fs::copy(&third_path, nb_dir.join("Lectures/Labs/Lab 1 (On 2025-10-10).one")).unwrap();

  // Ignored OneNote housekeeping and unrelated files.
  std::fs::copy(
    &older_path,
    nb_dir.join("OneNote_RecycleBin/Deleted (On 2025-11-01).one"),
  )
  .unwrap();
  std::fs::write(nb_dir.join("Physics_onefiles/blob.onebin"), b"attachment").unwrap();
  std::fs::write(nb_dir.join("readme.txt"), b"ignore me").unwrap();

  let from_disk = import_path(&nb_dir).unwrap();
  let from_mem = import_files(&load_memory_files(&nb_dir)).unwrap();

  assert_eq!(from_disk.notebook, from_mem.notebook);
  assert_eq!(from_disk.warnings, from_mem.warnings);
  for asset in from_disk.notebook.assets.values() {
    assert_eq!(
      AssetStore::get(&from_disk.assets, &asset.hash),
      AssetStore::get(&from_mem.assets, &asset.hash),
      "asset bytes must match between disk and memory"
    );
  }

  let paths = all_section_paths(&from_disk.notebook);
  let mut expected = vec![
    vec!["Lecture (1)".to_string()],
    vec!["Lectures".into(), "Labs".into(), "Lab 1".into()],
    vec!["Lectures".into(), "Week 1".into()],
    vec!["Math (Algebra)".into()],
    vec!["Meeting (Draft 2025-11-01)".into()],
    vec!["Notes".into()],
    vec!["Notes (2025)".into()],
    vec!["Notizen".into()],
    vec!["Physics".into()],
  ];
  let mut actual = paths.clone();
  actual.sort();
  expected.sort();
  assert_eq!(actual, expected);

  // Content revision won over filename date for Physics and Notizen.
  let physics = find_section(&from_disk.notebook.entries, &["Physics"]).unwrap();
  assert_eq!(physics.pages.len(), newer_nb.pages().count());
  let notizen = find_section(&from_disk.notebook.entries, &["Notizen"]).unwrap();
  assert_eq!(notizen.pages.len(), newer_nb.pages().count());
  let week1 = find_section(&from_disk.notebook.entries, &["Lectures", "Week 1"]).unwrap();
  assert_eq!(week1.pages.len(), newer_nb.pages().count());
  let lab1 = find_section(&from_disk.notebook.entries, &["Lectures", "Labs", "Lab 1"]).unwrap();
  assert_eq!(lab1.pages.len(), third_nb.pages().count());

  // Collapsed multi-copy sections emit informative warnings.
  for name in ["Physics", "Notizen", "Notes", "Math (Algebra)", "Week 1"] {
    assert!(
      from_disk
        .warnings
        .iter()
        .any(|w| w.location == name && w.message.contains("backup copies")),
      "expected collapse warning for {name}, got {:?}",
      from_disk.warnings
    );
  }

  std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn corrupted_newest_backup_falls_back_to_readable_older_copy() {
  let valid_path = testdata("onenote-rs/New Section 1.one");
  let expected_nb = import_path(&valid_path).unwrap().notebook;

  let root = temp_dir("corrupt-fallback");
  let nb_dir = root.join("BackupNb");
  std::fs::create_dir_all(&nb_dir).unwrap();

  std::fs::copy(&valid_path, nb_dir.join("History (On 2025-11-01).one")).unwrap();
  std::fs::write(nb_dir.join("History (On 2025-11-15).one"), b"corrupt backup bytes").unwrap();

  let from_disk = import_path(&nb_dir).unwrap();
  let from_mem = import_files(&load_memory_files(&nb_dir)).unwrap();
  assert_eq!(from_disk.notebook, from_mem.notebook);
  assert_eq!(from_disk.warnings, from_mem.warnings);

  let history = find_section(&from_disk.notebook.entries, &["History"]).unwrap();
  assert_eq!(history.pages.len(), expected_nb.pages().count());
  assert!(
    from_disk
      .warnings
      .iter()
      .any(|w| w.location == "History" && w.message.contains("History (On 2025-11-15).one")),
    "expected warning naming corrupt copy, got {:?}",
    from_disk.warnings
  );
  assert!(
    from_disk
      .warnings
      .iter()
      .any(|w| w.location == "History" && w.message.contains("fallback")),
    "expected fallback warning, got {:?}",
    from_disk.warnings
  );

  std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn backup_folder_is_strictly_read_only() {
  let sample = testdata("onenote-rs/New Section 1.one");
  let root = temp_dir("readonly");
  let nb_dir = root.join("ReadOnlyBackup");
  std::fs::create_dir_all(&nb_dir).unwrap();

  let f1 = nb_dir.join("Notes (On 2025-11-01).one");
  let f2 = nb_dir.join("Notes (On 2025-11-08).one");
  std::fs::copy(&sample, &f1).unwrap();
  std::fs::copy(&sample, &f2).unwrap();

  let snapshot = |dir: &Path| -> BTreeMap<String, (Vec<u8>, std::time::SystemTime)> {
    std::fs::read_dir(dir)
      .unwrap()
      .map(|e| {
        let e = e.unwrap();
        let meta = e.metadata().unwrap();
        (
          e.file_name().to_string_lossy().into_owned(),
          (std::fs::read(e.path()).unwrap(), meta.modified().unwrap()),
        )
      })
      .collect()
  };
  let before = snapshot(&nb_dir);

  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&f1, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(&f2, std::fs::Permissions::from_mode(0o444)).unwrap();
    std::fs::set_permissions(&nb_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
  }

  let imp = import_path(&nb_dir).unwrap();
  assert_eq!(all_section_paths(&imp.notebook), vec![vec!["Notes".to_string()]]);

  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&nb_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&f1, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::set_permissions(&f2, std::fs::Permissions::from_mode(0o644)).unwrap();
  }

  assert_eq!(snapshot(&nb_dir), before);
  std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn backup_date_selects_exact_or_newest_on_or_before_date() {
  let older_path = testdata("onenote-rs/New Section 1.one");
  let middle_path = testdata("joplin-converter/ink.one");
  let newer_path = testdata("onenote-oracle/page-backgrounds.one");

  let older_pages = import_path(&older_path).unwrap().notebook.pages().count();
  let middle_pages = import_path(&middle_path).unwrap().notebook.pages().count();
  let newer_pages = import_path(&newer_path).unwrap().notebook.pages().count();
  assert!(older_pages != newer_pages);

  let root = temp_dir("backup-date");
  let nb_dir = root.join("DateSelect");
  std::fs::create_dir_all(&nb_dir).unwrap();

  // Three copies for Physics: 2025-11-01 (older), 2025-11-08 (middle), 2025-11-15 (newer).
  std::fs::copy(&older_path, nb_dir.join("Physics (On 2025-11-01).one")).unwrap();
  std::fs::copy(&middle_path, nb_dir.join("Physics (On 2025-11-08).one")).unwrap();
  std::fs::copy(&newer_path, nb_dir.join("Physics (On 2025-11-15).one")).unwrap();

  // Chemistry exists only from 2025-11-10 onwards.
  std::fs::copy(&newer_path, nb_dir.join("Chemistry (Am 10.11.2025).one")).unwrap();

  // History has a corrupt copy on 2025-11-08 and a readable copy on 2025-11-01.
  std::fs::copy(&older_path, nb_dir.join("History (On 2025-11-01).one")).unwrap();
  std::fs::write(nb_dir.join("History (On 2025-11-08).one"), b"broken").unwrap();

  // Exact date 2025-11-08: Physics takes 2025-11-08, Chemistry is skipped (earliest is 2025-11-10),
  // History falls back from corrupt 2025-11-08 to readable 2025-11-01.
  let opts = ImportOptions {
    backup_date: Some("2025-11-08".parse::<BackupDate>().unwrap()),
  };
  let from_disk = import_path_with_options(&nb_dir, &opts).unwrap();
  let from_mem = import_files_with_options(&load_memory_files(&nb_dir), &opts).unwrap();
  assert_eq!(from_disk.notebook, from_mem.notebook);
  assert_eq!(from_disk.warnings, from_mem.warnings);

  assert_eq!(
    all_section_paths(&from_disk.notebook),
    vec![vec!["History".to_string()], vec!["Physics".to_string()]]
  );
  assert_eq!(
    find_section(&from_disk.notebook.entries, &["Physics"])
      .unwrap()
      .pages
      .len(),
    middle_pages
  );
  assert_eq!(
    find_section(&from_disk.notebook.entries, &["History"])
      .unwrap()
      .pages
      .len(),
    older_pages
  );
  assert!(
    from_disk
      .warnings
      .iter()
      .any(|w| w.location == "Chemistry" && w.message.contains("no backup copy on or before 2025-11-08")),
    "{:?}",
    from_disk.warnings
  );
  assert!(
    from_disk
      .warnings
      .iter()
      .any(|w| w.location == "History" && w.message.contains("fallback")),
    "{:?}",
    from_disk.warnings
  );

  // Date between copies (2025-11-12): Physics picks 2025-11-08 (<= 2025-11-12), Chemistry picks 2025-11-10.
  let opts_between = ImportOptions {
    backup_date: Some("2025-11-12".parse().unwrap()),
  };
  let imp_between = import_path_with_options(&nb_dir, &opts_between).unwrap();
  assert_eq!(
    find_section(&imp_between.notebook.entries, &["Physics"])
      .unwrap()
      .pages
      .len(),
    middle_pages
  );
  assert_eq!(
    find_section(&imp_between.notebook.entries, &["Chemistry"])
      .unwrap()
      .pages
      .len(),
    newer_pages
  );
  assert!(
    imp_between
      .warnings
      .iter()
      .any(|w| w.location == "Physics" && w.message.contains("no backup copy on 2025-11-12")),
    "{:?}",
    imp_between.warnings
  );

  // Date earlier than every copy in the folder returns NoBackupForDate.
  let opts_early = ImportOptions {
    backup_date: Some("2025-10-01".parse().unwrap()),
  };
  let err = import_path_with_options(&nb_dir, &opts_early).err().unwrap();
  assert!(
    matches!(err, ImportError::NoBackupForDate { date, .. } if date == "2025-10-01".parse().unwrap()),
    "{err}"
  );

  std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn backup_date_disambiguates_uk_and_us_short_dates() {
  let older_path = testdata("onenote-rs/New Section 1.one");
  let newer_path = testdata("onenote-oracle/page-backgrounds.one");
  let older_pages = import_path(&older_path).unwrap().notebook.pages().count();
  let newer_pages = import_path(&newer_path).unwrap().notebook.pages().count();

  // UK folder: 15-11-2025 proves DMY, so 01-11-2025 is Nov 1 (<= Nov 5) and 15-11-2025 is Nov 15 (> Nov 5).
  let mut uk = MemoryFiles::new();
  uk.insert(
    "UkBackup/Notes (On 01-11-2025).one",
    std::fs::read(&older_path).unwrap(),
  )
  .unwrap();
  uk.insert(
    "UkBackup/Notes (On 15-11-2025).one",
    std::fs::read(&newer_path).unwrap(),
  )
  .unwrap();
  let opts = ImportOptions {
    backup_date: Some("2025-11-05".parse().unwrap()),
  };
  let imp = import_files_with_options(&uk, &opts).unwrap();
  assert_eq!(
    find_section(&imp.notebook.entries, &["Notes"]).unwrap().pages.len(),
    older_pages
  );

  // US folder: 11-15-2025 proves MDY, so 11-01-2025 is Nov 1 (<= Nov 5) and 11-15-2025 is Nov 15 (> Nov 5).
  let mut us = MemoryFiles::new();
  us.insert(
    "UsBackup/Notes (On 11-01-2025).one",
    std::fs::read(&older_path).unwrap(),
  )
  .unwrap();
  us.insert(
    "UsBackup/Notes (On 11-15-2025).one",
    std::fs::read(&newer_path).unwrap(),
  )
  .unwrap();
  let imp_us = import_files_with_options(&us, &opts).unwrap();
  assert_eq!(
    find_section(&imp_us.notebook.entries, &["Notes"]).unwrap().pages.len(),
    older_pages
  );

  let mut mixed = MemoryFiles::new();
  mixed
    .insert("Mixed/Notes (On 11-1-2025).one", std::fs::read(&older_path).unwrap())
    .unwrap();
  let january = ImportOptions {
    backup_date: Some("2025-01-11".parse().unwrap()),
  };
  assert!(matches!(
    import_files_with_options(&mixed, &january),
    Err(ImportError::NoBackupForDate { .. })
  ));
  mixed
    .insert("Mixed/Autre (Le 15-11-2025).one", std::fs::read(&older_path).unwrap())
    .unwrap();
  assert!(matches!(
    import_files_with_options(&mixed, &january),
    Err(ImportError::NoBackupForDate { .. })
  ));

  // An ambiguous English date defaults to month first regardless of the requested cutoff.
  let mut single_uk = MemoryFiles::new();
  single_uk
    .insert("Single/Notes (On 01-11-2025).one", std::fs::read(&newer_path).unwrap())
    .unwrap();
  let exact = ImportOptions {
    backup_date: Some("2025-11-01".parse().unwrap()),
  };
  let imp_single = import_files_with_options(&single_uk, &exact).unwrap();
  assert_eq!(
    find_section(&imp_single.notebook.entries, &["Notes"])
      .unwrap()
      .pages
      .len(),
    newer_pages
  );
  assert!(
    imp_single
      .warnings
      .iter()
      .any(|w| w.message.contains("no backup copy on 2025-11-01")),
    "{:?}",
    imp_single.warnings
  );
}

#[test]
fn nested_toc_does_not_collapse_ordinary_sections() {
  let mut files = MemoryFiles::new();
  files
    .insert(
      "Root/Plain.one",
      std::fs::read(testdata("onenote-rs/New Section 1.one")).unwrap(),
    )
    .unwrap();
  files.insert("Root/Group/Group.onetoc2", vec![]).unwrap();
  for date in ["2025-01-01", "2025-01-02"] {
    files
      .insert(
        &format!("Root/Group/Notes (On {date}).one"),
        std::fs::read(testdata("onenote-rs/New Section 1.one")).unwrap(),
      )
      .unwrap();
  }
  assert_eq!(all_section_paths(&import_files(&files).unwrap().notebook).len(), 3);
}

#[test]
fn identical_copies_break_tie_by_parsed_date() {
  let sample = std::fs::read(testdata("onenote-rs/New Section 1.one")).unwrap();
  let mut files = MemoryFiles::new();
  files.insert("Nb/Same (On 2025-11-01).one", sample.clone()).unwrap();
  files.insert("Nb/Same (On 2025-11-08).one", sample).unwrap();

  let imp = import_files(&files).unwrap();
  assert_eq!(all_section_paths(&imp.notebook), vec![vec!["Same".to_string()]]);
  assert!(
    imp
      .warnings
      .iter()
      .any(|w| w.location == "Same" && w.message.contains("Same (On 2025-11-08).one")),
    "{:?}",
    imp.warnings
  );
}

#[test]
fn discarded_backup_copies_write_zero_assets_to_sink() {
  #[derive(Default)]
  struct CountingSink {
    puts: usize,
    blobs: std::collections::HashMap<ContentHash, Vec<u8>>,
  }
  impl AssetSink for CountingSink {
    fn put(&mut self, data: Vec<u8>) -> Result<ContentHash, ImportError> {
      self.puts += 1;
      let hash = ContentHash::of(&data);
      self.blobs.insert(hash, data);
      Ok(hash)
    }

    fn get(&self, hash: &ContentHash) -> Option<std::borrow::Cow<'_, [u8]>> {
      self.blobs.get(hash).map(|v| std::borrow::Cow::Borrowed(v.as_slice()))
    }
  }

  // Older copy has PDF + PNG assets; newer copy (page-backgrounds.one) has 0 assets.
  let older_with_assets = testdata("joplin-converter/Printout.one");
  let newer_no_assets = testdata("onenote-oracle/page-backgrounds.one");
  let older_nb = import_path(&older_with_assets).unwrap().notebook;
  let newer_nb = import_path(&newer_no_assets).unwrap().notebook;
  assert!(older_nb.assets.len() >= 2);
  assert_eq!(newer_nb.assets.len(), 0);
  assert!(max_modified_ms(&newer_nb) > max_modified_ms(&older_nb));

  let root = temp_dir("zero-discarded-assets");
  let nb_dir = root.join("SinkCheck");
  std::fs::create_dir_all(&nb_dir).unwrap();
  std::fs::copy(&older_with_assets, nb_dir.join("Slides (On 2025-11-15).one")).unwrap();
  std::fs::copy(&newer_no_assets, nb_dir.join("Slides (On 2025-11-01).one")).unwrap();

  let mut sink = CountingSink::default();
  let imp = import_path_with_sink(&nb_dir, &mut sink).unwrap();
  assert_eq!(imp.notebook.assets.len(), 0);
  assert_eq!(sink.puts, 0, "discarded backup copy wrote assets into the sink");
  std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn nested_backup_root_and_flat_web_drop_both_group_copies() {
  let older = std::fs::read(testdata("onenote-rs/New Section 1.one")).unwrap();
  let newer = std::fs::read(testdata("onenote-oracle/page-backgrounds.one")).unwrap();

  // Nested backup root (Backup/NotebookA/... and Backup/NotebookB/...).
  let mut nested = MemoryFiles::new();
  nested
    .insert("Backup/NotebookA/Math (On 2025-11-01).one", newer.clone())
    .unwrap();
  nested
    .insert("Backup/NotebookA/Math (On 2025-11-15).one", older.clone())
    .unwrap();
  nested
    .insert("Backup/NotebookB/Art (Am 01.11.2025).one", older.clone())
    .unwrap();
  let imp_nested = import_files(&nested).unwrap();
  assert_eq!(imp_nested.notebook.name, "Backup");
  assert_eq!(
    all_section_paths(&imp_nested.notebook),
    vec![
      vec!["NotebookA".to_string(), "Math".to_string()],
      vec!["NotebookB".to_string(), "Art".to_string()],
    ]
  );

  // Flat dropped files in web (no enclosing folder).
  let mut flat = MemoryFiles::new();
  flat.insert("Quick (On 2025-11-01).one", newer).unwrap();
  flat.insert("Quick (On 2025-11-15).one", older).unwrap();
  let imp_flat = import_files(&flat).unwrap();
  assert_eq!(all_section_paths(&imp_flat.notebook), vec![vec!["Quick".to_string()]]);
}
