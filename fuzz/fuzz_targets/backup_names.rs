//! Arbitrary UTF-8 strings as OneNote backup filenames and `--backup-date` values: never panics, parsed dates
//! round-trip canonically, and grouping arbitrary filenames in `MemoryFiles` never panics.

#![no_main]

use libfuzzer_sys::fuzz_target;
use oxnote_import_one::{
  BackupDate, ImportOptions, MemoryFiles, ParsedDate, import_files_with_options, parse_backup_stem,
};

fn check_date(d: BackupDate) {
  let formatted = d.to_string();
  assert_eq!(formatted.parse::<BackupDate>(), Ok(d));
}

fuzz_target!(|data: &[u8]| {
  let Ok(text) = std::str::from_utf8(data) else {
    return;
  };

  if let Ok(d) = text.parse::<BackupDate>() {
    assert_eq!(d.to_string(), text);
  }

  let mut files = MemoryFiles::new();
  let mut target_date = None;
  for (i, line) in text.split('\n').take(8).enumerate() {
    if let Some(parsed) = parse_backup_stem(line) {
      assert!(!parsed.base_name.trim().is_empty());
      assert!(parsed.base_name.len() < line.len());
      match parsed.date {
        ParsedDate::Exact(d) => {
          check_date(d);
          target_date.get_or_insert(d);
        }
        ParsedDate::Ambiguous { dmy, mdy, .. } => {
          check_date(dmy);
          check_date(mdy);
          target_date.get_or_insert(dmy);
        }
      }
    }
    let path = format!("Backup/{line}.one");
    let _ = files.insert(&path, vec![i as u8; 8]);
  }

  if !files.is_empty() {
    let _ = import_files_with_options(&files, &ImportOptions::default());
    if let Some(date) = target_date {
      let _ = import_files_with_options(
        &files,
        &ImportOptions {
          backup_date: Some(date),
        },
      );
    }
  }
});
