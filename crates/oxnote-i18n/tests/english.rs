use oxnote_core::{AssetId, BlockId, DocumentId, InkTool, PageId};
use oxnote_editor::{Dropped, EditorError, PRESSURE_OPTIONS, Presets};
use oxnote_i18n::{
  Lang::{De, En},
  format::*,
};
use oxnote_pdf::PdfError;
use oxnote_store::{
  AssetProblem, Conflict, ConflictKind, DeviceStatus, KeyError, MissingAsset, OrderKey, StoreError, SyncStatus,
  Unreadable,
};
use uuid::Uuid;

#[test]
fn errors() {
  use StoreError as S;
  for e in [
    S::Io {
      path: "file".into(),
      source: std::io::Error::other("busy"),
    },
    S::NotANotebook,
    S::BadHeader("bad".into()),
    S::UnsupportedFormat(77),
    S::AnotherNotebook,
    S::MissingHeader,
    S::AlreadyExists,
    S::InvalidOp("bad".into()),
    S::OwnLogUnreadable,
    S::ReadOnly,
    S::Cache("x".into()),
    S::Json(serde_json::from_str::<bool>("?").unwrap_err()),
  ] {
    match &e {
      S::Io { .. }
      | S::NotANotebook
      | S::BadHeader(_)
      | S::UnsupportedFormat(_)
      | S::AnotherNotebook
      | S::MissingHeader
      | S::AlreadyExists
      | S::InvalidOp(_)
      | S::OwnLogUnreadable
      | S::ReadOnly
      | S::Cache(_)
      | S::Json(_) => {}
    }
    assert_eq!(store_error(En, &e), e.to_string());
  }
  use PdfError as P;
  for e in [
    P::Invalid,
    P::Encrypted,
    P::NoSuchPage { index: 4, count: 1 },
    P::NoSuchPage { index: 7, count: 3 },
    P::BadPageSize { index: 3 },
    P::TooLarge {
      width: u64::MAX,
      height: 2,
    },
    P::BadRequest("x"),
    P::Panicked("y".into()),
  ] {
    match &e {
      P::Invalid
      | P::Encrypted
      | P::NoSuchPage { .. }
      | P::BadPageSize { .. }
      | P::TooLarge { .. }
      | P::BadRequest(_)
      | P::Panicked(_) => {}
    }
    assert_eq!(pdf_error(En, &e), e.to_string());
  }
  use EditorError as E;
  for e in [
    E::ReadOnly,
    E::NoPage,
    E::NoSuchPage(PageId::new()),
    E::NoText,
    E::NoSuchBlock(BlockId::new()),
    E::Store(S::ReadOnly),
    E::Key(KeyError::Invalid("a".into())),
    E::Key(KeyError::NotOrdered("z".into(), "b".into())),
    E::Key(KeyError::Exhausted),
    E::Pdf(P::Encrypted),
    E::NoSuchDocument(DocumentId::new()),
    E::MissingAsset(AssetId::new()),
    E::StalePlan,
    E::NoSuchEntry(Uuid::nil()),
    E::EmptyName,
    E::CannotIndent,
    E::CannotOutdent,
    E::TooDeep,
    E::Changed,
    E::NotStored,
  ] {
    match &e {
      E::ReadOnly
      | E::NoPage
      | E::NoSuchPage(_)
      | E::NoText
      | E::NoSuchBlock(_)
      | E::Store(_)
      | E::Key(KeyError::Invalid(_) | KeyError::NotOrdered(..) | KeyError::Exhausted)
      | E::Pdf(_)
      | E::NoSuchDocument(_)
      | E::MissingAsset(_)
      | E::StalePlan
      | E::NoSuchEntry(_)
      | E::EmptyName
      | E::CannotIndent
      | E::CannotOutdent
      | E::TooDeep
      | E::Changed
      | E::NotStored => {}
    }
    assert_eq!(editor_error(En, &e), e.to_string());
    assert_ne!(editor_error(De, &e), e.to_string());
  }
}

#[test]
fn presets_and_lost_edits() {
  for tool in [InkTool::Pen, InkTool::Pencil, InkTool::Highlighter] {
    for &c in Presets::of(tool).colors {
      assert_eq!(color(En, c), c.name.replace('_', " "));
      assert_ne!(color(De, c), c.name);
    }
  }
  for p in PRESSURE_OPTIONS {
    use oxnote_editor::Response;
    match p.response {
      Response::Normal | Response::Strong | Response::Off => {}
    }
    assert_eq!(pressure(En, p.response), p.label);
    assert_eq!(pressure_description(En, p.response), p.description);
  }
  assert_eq!(dropped(En, Dropped::default()), None);
  for (texts, strokes, expected) in [
    (
      2,
      0,
      "Your last text was not saved: its text box or page was deleted on another device.",
    ),
    (
      0,
      1,
      "Your last stroke was not saved: its page was deleted on another device.",
    ),
    (
      0,
      2,
      "Your last strokes were not saved: their page was deleted on another device.",
    ),
    (
      1,
      1,
      "Your last text and stroke were not saved: what they were on was deleted on another device.",
    ),
    (
      1,
      2,
      "Your last text and strokes were not saved: what they were on was deleted on another device.",
    ),
  ] {
    assert_eq!(dropped(En, Dropped { texts, strokes }).as_deref(), Some(expected));
  }
  assert_eq!(
    dropped_changes(En, 1),
    "another device deleted the text box or page, and your last change is lost with it"
  );
  assert_eq!(
    dropped_changes(En, 2),
    "another device deleted the text box or page, and 2 of your changes are lost with it"
  );
}

#[test]
fn sync() {
  let mut s = SyncStatus {
    devices: vec![],
    missing_assets: vec![],
    unreadable: vec![],
    conflicts: vec![],
    conflict_count: 0,
    merged_count: 0,
    lost_ids: Default::default(),
    warnings: vec![],
    writable: true,
  };
  let check = |s: &SyncStatus, header: Option<&StoreError>| {
    assert_eq!(sync_summary(En, s), s.summary());
    assert_eq!(sync_lines(En, s, header), s.lines());
  };
  check(&s, None);
  let mut d = DeviceStatus {
    device: Uuid::new_v4(),
    this_device: true,
    ops: 0,
    last_seq: None,
    last_clock: None,
    last_time_ms: None,
    missing: vec![],
    placeholders: vec![],
    torn: vec![],
    broken: vec![],
    skipped: vec![],
    clashes: vec![],
  };
  s.devices.push(d.clone());
  check(&s, None);
  s.writable = false;
  check(&s, None);
  d.this_device = false;
  d.ops = 1;
  d.last_seq = Some(5);
  d.missing.push((2, 4));
  d.missing.push((7, 7));
  d.placeholders.push("p".into());
  d.torn.push("t".into());
  d.broken.push(("b".into(), 5));
  for n in 1..=2 {
    d.device = Uuid::new_v4();
    d.clashes = vec![(1, n)];
    d.skipped = vec![(2, n + 1)];
    s.devices.push(d.clone());
  }
  assert!(
    sync_lines(De, &s, None)
      .iter()
      .any(|l| l.text.ends_with("Vorgang 7 fehlt"))
  );
  s.unreadable.push(Unreadable {
    path: "x".into(),
    error: "busy".into(),
  });
  for problem in [
    AssetProblem::Absent,
    AssetProblem::Placeholder,
    AssetProblem::Incomplete { have: 3, want: 42 },
    AssetProblem::Unreadable("busy".into()),
  ] {
    match problem {
      AssetProblem::Absent
      | AssetProblem::Placeholder
      | AssetProblem::Incomplete { .. }
      | AssetProblem::Unreadable(_) => {}
    }
    s.missing_assets.push(MissingAsset {
      asset: AssetId::new(),
      path: "file".into(),
      problem,
    });
  }
  let key = || OrderKey {
    clock: 1,
    device: Uuid::new_v4(),
    seq: 2,
  };
  for kind in [
    ConflictKind::Overwritten,
    ConflictKind::DeleteWon,
    ConflictKind::TextMerged,
    ConflictKind::TextReplaced,
  ] {
    match kind {
      ConflictKind::Overwritten | ConflictKind::DeleteWon | ConflictKind::TextMerged | ConflictKind::TextReplaced => {}
    }
    s.conflicts.push(Conflict {
      kind,
      item: Uuid::new_v4(),
      field: (kind == ConflictKind::Overwritten).then(|| "title".into()),
      winner: key(),
      loser: key(),
    });
  }
  s.conflict_count = 7;
  for count in [0, 5, 6, 7] {
    s.merged_count = count;
    check(&s, None);
  }
  for e in [
    StoreError::MissingHeader,
    StoreError::BadHeader("bad".into()),
    StoreError::UnsupportedFormat(11),
    StoreError::AnotherNotebook,
  ] {
    let error = if matches!(e, StoreError::MissingHeader) {
      "oxnote.json is missing or unreadable".into()
    } else {
      e.to_string()
    };
    s.unreadable.push(Unreadable {
      path: "oxnote.json".into(),
      error,
    });
    check(&s, Some(&e));
    assert_ne!(sync_lines(De, &s, Some(&e))[3].text, s.lines()[3].text);
    s.unreadable.pop();
  }
}

#[test]
fn read_only_header_error_is_translated() {
  use oxnote_store::{FOLDER_FORMAT, MemoryStorage, Store};
  let notebook = Uuid::new_v4();
  let header = |format| serde_json::to_vec(&serde_json::json!({"notebook":notebook,"format":format})).unwrap();
  let mut storage = MemoryStorage::new();
  storage.put("oxnote.json", header(FOLDER_FORMAT));
  let mut store = Store::<_, MemoryStorage>::open_read_only(storage, None, Uuid::new_v4()).unwrap();
  store.storage_mut().put("oxnote.json", header(99));
  assert!(matches!(store.refresh(), Err(StoreError::UnsupportedFormat(99))));
  assert!(matches!(store.pause_reason(), Some(StoreError::ReadOnly)));
  let status = store.sync_status();
  let cause = store.header_error();
  assert_eq!(sync_lines(En, &status, cause.as_ref()), status.lines());
  let expected = store_error(De, &StoreError::UnsupportedFormat(99));
  assert!(
    sync_lines(De, &status, cause.as_ref())
      .iter()
      .any(|l| l.text.ends_with(&expected))
  );
}

#[test]
fn singular_page() {
  let e = PdfError::NoSuchPage { index: 3, count: 1 };
  assert_eq!(e.to_string(), "page 3 does not exist (the PDF has 1 page)");
}
