//! Import OneNote files into the oxnote model, using `onenote_parser`.
//!
//! Supported inputs: a notebook table of contents (`.onetoc2`, sections and section groups next to it), a single
//! section (`.one`), or a directory (its `.onetoc2`, else every `.one` in it). Anything the converter cannot map is
//! reported as a [`Warning`]; the import never panics on odd input.
//!
//! Without a file system (the web target) the same inputs come from memory: [`import_files`] reads a notebook from
//! a [`MemoryFiles`] set, [`import_section_bytes`] a single section. The path-based functions exist on Unix and
//! Windows only.
//!
//! Ids are derived (uuid v5) from OneNote's own file and page GUIDs, so importing the same file twice yields the
//! same ids.
#![cfg_attr(
  not(test),
  deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)
)]

mod backup;
mod content;
mod files;
mod ink;
mod printout;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use onenote_parser::Parser;
use onenote_parser::notebook::Notebook as OneNotebook;
use onenote_parser::section::{Section as OneSection, SectionEntry as OneEntry};
use oxnote_core::asset::sniff_media_type;
use oxnote_core::{
  AssetId, AssetStore, Color, ContentHash, MemoryAssetStore, Notebook, NotebookId, Page, PageId, Section, SectionEntry,
  SectionGroup, SectionGroupId, SectionId, Size,
};
use uuid::Uuid;

pub use backup::{BackupDate, ParseBackupDateError, ParsedBackupName, ParsedDate, parse_backup_stem};
pub use files::MemoryFiles;

/// Options controlling OneNote import.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportOptions {
  /// When importing a OneNote backup folder, pick the dated copy on or before this date for each section.
  pub backup_date: Option<BackupDate>,
}

/// One-time namespace for all ids derived by this importer.
const NAMESPACE: Uuid = Uuid::from_u128(0x6f78_6e6f_7465_4000_8000_6f6e_656e_6f74);

/// OneNote layout values are in half-inch units.
pub(crate) const PT_PER_HALF_INCH: f32 = 36.0;
/// OneNote ink values are in 0.01 mm.
pub(crate) const PT_PER_INK_UNIT: f32 = 72.0 / 2540.0;

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
  #[error("{path}: {source}")]
  Parse {
    path: PathBuf,
    #[source]
    source: onenote_parser::errors::Error,
  },
  /// `onenote_parser` panicked on malformed input; the importer turns that into an error.
  #[error("{path}: parser crashed: {message}")]
  ParserPanic { path: PathBuf, message: String },
  /// A directory or notebook had section files, but none of them could be read.
  #[error("{path}: no section could be read: {}", join(.failures))]
  NoReadableSections { path: PathBuf, failures: Vec<ImportError> },
  /// Every dated backup copy in the folder was newer than the requested `--backup-date`.
  #[error("{path}: no backup copy found on or before {date}")]
  NoBackupForDate { path: PathBuf, date: BackupDate },
  #[error("{0}: unsupported input (expected a .one, .onetoc2 or a directory containing them)")]
  Unsupported(PathBuf),
  #[error("{0}: path is not valid UTF-8")]
  NonUtf8Path(PathBuf),
  /// A path given to [`MemoryFiles::insert`] that could name something outside the set.
  #[error("{path}: invalid path in the file set: {reason}")]
  InvalidPath { path: String, reason: &'static str },
  #[error("cannot read back imported asset {0}")]
  MissingAsset(ContentHash),
  #[error("{0}: {1}")]
  Io(PathBuf, #[source] std::io::Error),
}

fn join(errors: &[ImportError]) -> String {
  errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
}

/// Runs `f`, turning a panic inside `onenote_parser` into [`ImportError::ParserPanic`]. The parser panics on some
/// corrupt files (found by fuzzing); an importer of untrusted files must not.
fn guarded<T>(path: &Path, f: impl FnOnce() -> Result<T, ImportError>) -> Result<T, ImportError> {
  std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|payload| {
    let message = payload
      .downcast_ref::<&str>()
      .map(|s| (*s).to_owned())
      .or_else(|| payload.downcast_ref::<String>().cloned())
      .unwrap_or_else(|| "unknown panic".into());
    Err(ImportError::ParserPanic {
      path: path.to_path_buf(),
      message,
    })
  })
}

/// Something the importer skipped or approximated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
  /// `section/page` path, or the file when no page applies.
  pub location: String,
  pub message: String,
}

impl fmt::Display for Warning {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{}: {}", self.location, self.message)
  }
}

/// Destination for imported assets. Printouts read back the PDF to resolve page sizes.
pub trait AssetSink {
  fn put(&mut self, data: Vec<u8>) -> Result<ContentHash, ImportError>;
  fn get(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>>;

  /// Read an asset already accepted by this sink. File sinks can report the underlying I/O error.
  fn read_back(&self, hash: &ContentHash) -> Result<Cow<'_, [u8]>, ImportError> {
    self.get(hash).ok_or(ImportError::MissingAsset(*hash))
  }
}

impl AssetSink for MemoryAssetStore {
  fn put(&mut self, data: Vec<u8>) -> Result<ContentHash, ImportError> {
    Ok(AssetStore::put(self, data))
  }

  fn get(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>> {
    AssetStore::get(self, hash).map(Cow::Borrowed)
  }
}

pub struct StreamedImport {
  pub notebook: Notebook,
  pub warnings: Vec<Warning>,
}

fn in_memory(
  f: impl FnOnce(&mut MemoryAssetStore) -> Result<StreamedImport, ImportError>,
) -> Result<Import, ImportError> {
  let mut assets = MemoryAssetStore::new();
  let StreamedImport { notebook, warnings } = f(&mut assets)?;
  Ok(Import {
    notebook,
    warnings,
    assets,
  })
}

pub struct Import {
  pub notebook: Notebook,
  pub assets: MemoryAssetStore,
  pub warnings: Vec<Warning>,
}

/// Where the importer reads files from: the native file system or a [`MemoryFiles`] set. The input rules (which
/// TOC wins, the fallback to section files, section groups from subdirectories) live once, generic over this.
trait Tree {
  fn is_dir(&self, path: &Path) -> bool;
  fn is_file(&self, path: &Path) -> bool;
  /// Entries directly in `dir`, in any order.
  fn read_dir(&self, dir: &Path) -> Result<Vec<PathBuf>, ImportError>;
  fn parse_notebook(&self, toc: &Path) -> Result<OneNotebook, ImportError>;
  fn parse_section(&self, path: &Path) -> Result<OneSection, ImportError>;
}

#[cfg(any(unix, windows))]
struct NativeFs;

#[cfg(any(unix, windows))]
impl Tree for NativeFs {
  fn is_dir(&self, path: &Path) -> bool {
    path.is_dir()
  }

  fn is_file(&self, path: &Path) -> bool {
    path.is_file()
  }

  fn read_dir(&self, dir: &Path) -> Result<Vec<PathBuf>, ImportError> {
    Ok(
      std::fs::read_dir(dir)
        .map_err(|e| ImportError::Io(dir.to_path_buf(), e))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect(),
    )
  }

  fn parse_notebook(&self, toc: &Path) -> Result<OneNotebook, ImportError> {
    Parser::new()
      .parse_notebook(path_bytes(toc)?.into())
      .map_err(parse_error(toc))
  }

  fn parse_section(&self, path: &Path) -> Result<OneSection, ImportError> {
    Parser::new()
      .parse_section(path_bytes(path)?.into())
      .map_err(parse_error(path))
  }
}

impl Tree for MemoryFiles {
  fn is_dir(&self, path: &Path) -> bool {
    MemoryFiles::is_dir(self, path)
  }

  fn is_file(&self, path: &Path) -> bool {
    MemoryFiles::is_file(self, path)
  }

  fn read_dir(&self, dir: &Path) -> Result<Vec<PathBuf>, ImportError> {
    Ok(MemoryFiles::read_dir(self, dir))
  }

  fn parse_notebook(&self, toc: &Path) -> Result<OneNotebook, ImportError> {
    let key = files::typed(&files::path_key(toc).unwrap_or_default());
    Parser::new_with_fs(self)
      .parse_notebook(key.to_path())
      .map_err(parse_error(toc))
  }

  fn parse_section(&self, path: &Path) -> Result<OneSection, ImportError> {
    let key = files::typed(&files::path_key(path).unwrap_or_default());
    Parser::new_with_fs(self)
      .parse_section(key.to_path())
      .map_err(parse_error(path))
  }
}

/// Import whatever `path` points at, see the crate docs.
#[cfg(any(unix, windows))]
pub fn import_path(path: &Path) -> Result<Import, ImportError> {
  import_path_with_options(path, &ImportOptions::default())
}

/// Import whatever `path` points at with caller-provided options (such as [`ImportOptions::backup_date`]).
#[cfg(any(unix, windows))]
pub fn import_path_with_options(path: &Path, options: &ImportOptions) -> Result<Import, ImportError> {
  in_memory(|sink| import_path_with_sink_and_options(path, sink, options))
}

/// Import to a caller-provided sink. Assets already written remain there on error.
#[cfg(any(unix, windows))]
pub fn import_path_with_sink(path: &Path, sink: &mut impl AssetSink) -> Result<StreamedImport, ImportError> {
  import_path_with_sink_and_options(path, sink, &ImportOptions::default())
}

/// Import to a caller-provided sink with options. Assets already written remain there on error.
#[cfg(any(unix, windows))]
pub fn import_path_with_sink_and_options(
  path: &Path,
  sink: &mut impl AssetSink,
  options: &ImportOptions,
) -> Result<StreamedImport, ImportError> {
  if path.is_dir() {
    return import_dir(&NativeFs, path, sink, options);
  }
  match extension(path).as_deref() {
    Some("onetoc2") => import_notebook_in(&NativeFs, path, sink, options),
    Some("one") => import_section_in(path, sink, options),
    _ => Err(ImportError::Unsupported(path.to_path_buf())),
  }
}

/// Import a notebook from its `.onetoc2` file.
#[cfg(any(unix, windows))]
pub fn import_notebook(toc: &Path) -> Result<Import, ImportError> {
  in_memory(|sink| import_notebook_in(&NativeFs, toc, sink, &ImportOptions::default()))
}

/// Import a set of files held in memory, by the same rules as [`import_path`] on a directory: its `.onetoc2` with
/// the sections and section groups it lists, else every `.one` file (subdirectories become section groups). A set
/// whose only entry is one directory (a picked notebook folder) is imported as that directory.
pub fn import_files(files: &MemoryFiles) -> Result<Import, ImportError> {
  import_files_with_options(files, &ImportOptions::default())
}

/// Like [`import_files`], with caller-provided options (such as [`ImportOptions::backup_date`]).
pub fn import_files_with_options(files: &MemoryFiles, options: &ImportOptions) -> Result<Import, ImportError> {
  let mut root = PathBuf::new();
  if let [only] = list_dir(files, &root)?.as_slice()
    && files.is_dir(only)
  {
    root = only.clone();
  }
  in_memory(|sink| guarded(&root, || import_dir(files, &root, sink, options)))
}

fn import_notebook_in(
  tree: &impl Tree,
  toc: &Path,
  sink: &mut impl AssetSink,
  options: &ImportOptions,
) -> Result<StreamedImport, ImportError> {
  guarded(toc, || import_notebook_unguarded(tree, toc, sink, options))
}

fn import_notebook_unguarded(
  tree: &impl Tree,
  toc: &Path,
  sink: &mut impl AssetSink,
  options: &ImportOptions,
) -> Result<StreamedImport, ImportError> {
  let parsed = tree.parse_notebook(toc)?;
  let name = toc
    .parent()
    .and_then(Path::file_name)
    .map(|n| n.to_string_lossy().into_owned())
    .unwrap_or_else(|| file_stem(toc));

  let mut imp = Importer::new(
    sink,
    &name,
    uuid_of(&parsed.file_identity().to_string(), &name),
    options.backup_date,
  );
  imp.notebook.color = parsed
    .color()
    .map(|c| Color::rgba(c.r(), c.g(), c.b(), opaque_alpha(c.alpha())));
  for w in parsed.report().warnings() {
    imp.warn(&name, format!("parser: {}", w.message()));
  }
  let ns = imp.notebook.id.0;
  let mut entries = imp.entries(parsed.entries(), ns)?;
  let used_toc = !entries.is_empty();
  if entries.is_empty()
    && let Some(dir) = toc.parent()
  {
    // Some OneDrive downloads carry a TOC that lists nothing (or names that do not exist); fall back to the files.
    entries = imp.scan_dir(tree, dir, ns)?;
    if !entries.is_empty() {
      imp.warn(
        &name,
        "table of contents lists no readable sections; imported the section files found next to it",
      );
    }
  }
  if entries.is_empty() && !imp.failures.is_empty() {
    return Err(ImportError::NoReadableSections {
      path: toc.to_path_buf(),
      failures: imp.failures,
    });
  }
  if entries.is_empty()
    && let Some(date) = options.backup_date
    && imp.filtered_by_date
  {
    return Err(ImportError::NoBackupForDate {
      path: toc.to_path_buf(),
      date,
    });
  }
  if used_toc && let Some(date) = options.backup_date {
    imp.warn(
      &name,
      format!("--backup-date {date} ignored: notebook uses table of contents (.onetoc2)"),
    );
  }
  imp.notebook.entries = entries;
  Ok(imp.finish())
}

/// Import a single `.one` section as a notebook containing just that section.
#[cfg(any(unix, windows))]
pub fn import_section(path: &Path) -> Result<Import, ImportError> {
  in_memory(|sink| import_section_in(path, sink, &ImportOptions::default()))
}

#[cfg(any(unix, windows))]
fn import_section_in(
  path: &Path,
  sink: &mut impl AssetSink,
  options: &ImportOptions,
) -> Result<StreamedImport, ImportError> {
  guarded(path, || {
    let section = NativeFs.parse_section(path)?;
    let name = file_stem(path);
    let mut imp = Importer::new(
      sink,
      &name,
      uuid_of(&section.file_identity().to_string(), &name),
      options.backup_date,
    );
    if let Some(date) = options.backup_date {
      imp.warn(
        &name,
        format!("--backup-date {date} ignored: importing a single section file"),
      );
    }
    let s = imp.section(&section)?;
    imp.notebook.entries.push(SectionEntry::Section(s));
    Ok(imp.finish())
  })
}

fn import_dir(
  tree: &impl Tree,
  dir: &Path,
  sink: &mut impl AssetSink,
  options: &ImportOptions,
) -> Result<StreamedImport, ImportError> {
  let files = list_dir(tree, dir)?;
  // prefer a named TOC over the bare `.onetoc2` some OneDrive downloads carry next to it
  let mut tocs: Vec<&PathBuf> = files.iter().filter(|p| is_kind(tree, p, "onetoc2")).collect();
  tocs.sort_by_key(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')));
  if let Some(toc) = tocs.first() {
    return import_notebook_in(tree, toc, sink, options);
  }
  let name = dir
    .file_name()
    .map(|n| n.to_string_lossy().into_owned())
    .unwrap_or_else(|| "Notebook".into());
  let mut imp = Importer::new(
    sink,
    &name,
    Uuid::new_v5(&NAMESPACE, name.as_bytes()),
    options.backup_date,
  );
  let ns = imp.notebook.id.0;
  imp.notebook.entries = imp.scan_dir(tree, dir, ns)?;
  if imp.notebook.entries.is_empty() {
    if !imp.failures.is_empty() {
      return Err(ImportError::NoReadableSections {
        path: dir.to_path_buf(),
        failures: imp.failures,
      });
    }
    if let Some(date) = options.backup_date
      && imp.filtered_by_date
    {
      return Err(ImportError::NoBackupForDate {
        path: dir.to_path_buf(),
        date,
      });
    }
    return Err(ImportError::Unsupported(dir.to_path_buf()));
  }
  if let Some(date) = options.backup_date
    && !imp.saw_backup_files
  {
    imp.warn(
      &name,
      format!("--backup-date {date} ignored: no dated backup copies found"),
    );
  }
  Ok(imp.finish())
}

fn list_dir(tree: &impl Tree, dir: &Path) -> Result<Vec<PathBuf>, ImportError> {
  let mut entries: Vec<PathBuf> = tree
    .read_dir(dir)?
    .into_iter()
    .filter(|p| {
      !p.file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with("OneNote_"))
    })
    .collect();
  entries.sort();
  Ok(entries)
}

fn is_kind(tree: &impl Tree, path: &Path, ext: &str) -> bool {
  tree.is_file(path) && extension(path).as_deref() == Some(ext)
}

/// Import a `.one` section from memory (no file system: fuzzing, the web target). `file_name` names the section
/// (its stem) and appears in errors. Sections in the OneDrive packaging and the desktop revision store both work;
/// external attachments (`<section>_onefiles/`) cannot be resolved this way.
pub fn import_section_bytes(data: &[u8], file_name: &str) -> Result<Import, ImportError> {
  in_memory(|sink| {
    guarded(Path::new(file_name), || {
      let section = Parser::new_with_fs(&MemoryFiles::new())
        .parse_section_buffer(data, file_name.as_bytes().into())
        .map_err(|source| ImportError::Parse {
          path: PathBuf::from(file_name),
          source,
        })?;
      let name = file_stem(Path::new(file_name));
      let mut imp = Importer::new(sink, &name, uuid_of(&section.file_identity().to_string(), &name), None);
      let s = imp.section(&section)?;
      imp.notebook.entries.push(SectionEntry::Section(s));
      Ok(imp.finish())
    })
  })
}

fn parse_error(path: &Path) -> impl FnOnce(onenote_parser::errors::Error) -> ImportError {
  let path = path.to_path_buf();
  |source| ImportError::Parse { path, source }
}

// onenote_parser takes `typed_path::TypedPath`; `.into()` from bytes derives the host's encoding.
#[cfg(unix)]
fn path_bytes(path: &Path) -> Result<&[u8], ImportError> {
  use std::os::unix::ffi::OsStrExt;
  Ok(path.as_os_str().as_bytes())
}

#[cfg(windows)]
fn path_bytes(path: &Path) -> Result<&[u8], ImportError> {
  Ok(
    path
      .to_str()
      .ok_or_else(|| ImportError::NonUtf8Path(path.to_path_buf()))?
      .as_bytes(),
  )
}

/// Lower-case extension; unlike `Path::extension` this also treats `.onetoc2` (a bare dotfile, which OneDrive
/// downloads contain) as having one.
fn extension(path: &Path) -> Option<String> {
  let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
  name
    .rsplit_once('.')
    .map(|(_, ext)| ext.to_string())
    .filter(|e| !e.is_empty())
}

fn file_stem(path: &Path) -> String {
  path
    .file_stem()
    .map(|s| s.to_string_lossy().into_owned())
    .unwrap_or_default()
}

fn uuid_of(guid: &str, fallback: &str) -> Uuid {
  Uuid::parse_str(guid).unwrap_or_else(|_| Uuid::new_v5(&NAMESPACE, fallback.as_bytes()))
}

/// OneNote section colours often carry alpha 0 although they render opaque.
fn opaque_alpha(a: u8) -> u8 {
  if a == 0 { 255 } else { a }
}

fn is_onefiles_dir(path: &Path) -> bool {
  path
    .file_name()
    .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().ends_with("_onefiles"))
}

fn display_file_name(path: &Path) -> String {
  path
    .file_name()
    .map(|n| n.to_string_lossy().into_owned())
    .unwrap_or_else(|| path.display().to_string())
}

fn error_detail(err: &ImportError) -> String {
  match err {
    ImportError::Parse { source, .. } => source.to_string(),
    ImportError::ParserPanic { message, .. } => format!("parser crashed: {message}"),
    ImportError::Io(_, io) => io.to_string(),
    other => other.to_string(),
  }
}

struct BackupCandidate {
  path: PathBuf,
  file_name: String,
  parsed: ParsedBackupName,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ContentCandidateKey {
  revision: backup::SectionRevision,
  date: BackupDate,
  file_name: String,
}

pub(crate) struct Importer<'s, S: AssetSink> {
  pub notebook: Notebook,
  store: &'s mut S,
  pub warnings: Vec<Warning>,
  /// Section files that could not be read, kept to report them when nothing else was readable.
  failures: Vec<ImportError>,
  /// Page sizes of attached PDFs (empty for an unreadable one), read once per PDF.
  pdf_sizes: HashMap<AssetId, Vec<Option<Size>>>,
  backup_date: Option<BackupDate>,
  saw_backup_files: bool,
  filtered_by_date: bool,
  section_ids: HashSet<Uuid>,
}

impl<'s, S: AssetSink> Importer<'s, S> {
  fn new(store: &'s mut S, name: &str, id: Uuid, backup_date: Option<BackupDate>) -> Self {
    let mut notebook = Notebook::new(name);
    notebook.id = NotebookId(id);
    Self {
      notebook,
      store,
      warnings: Vec::new(),
      failures: Vec::new(),
      pdf_sizes: HashMap::new(),
      backup_date,
      saw_backup_files: false,
      filtered_by_date: false,
      section_ids: HashSet::new(),
    }
  }

  /// The page sizes of the PDF `asset`, in points.
  pub(crate) fn pdf_page_sizes(&mut self, asset: AssetId) -> Result<&[Option<Size>], ImportError> {
    use std::collections::hash_map::Entry;
    let Some(meta) = self.notebook.asset(asset) else {
      return Ok(&[]);
    };
    Ok(match self.pdf_sizes.entry(asset) {
      Entry::Occupied(entry) => entry.into_mut(),
      Entry::Vacant(entry) => {
        let bytes = self.store.read_back(&meta.hash)?;
        let sizes = match oxnote_pdf::open(bytes.into_owned()) {
          Ok(file) => (0..file.page_count()).map(|i| file.page_size(i).ok()).collect(),
          Err(_) => Vec::new(),
        };
        entry.insert(sizes)
      }
    })
  }

  fn finish(self) -> StreamedImport {
    StreamedImport {
      notebook: self.notebook,
      warnings: self.warnings,
    }
  }

  pub(crate) fn warn(&mut self, location: &str, message: impl Into<String>) {
    self.warnings.push(Warning {
      location: location.to_string(),
      message: message.into(),
    });
  }

  pub(crate) fn store_asset(&mut self, data: Vec<u8>, file_name: Option<String>) -> Result<AssetId, ImportError> {
    let media_type = sniff_media_type(&data, file_name.as_deref());
    let size = data.len() as u64;
    let hash = self.store.put(data)?;
    Ok(self.notebook.add_asset(hash, size, media_type, file_name))
  }

  fn entries(&mut self, entries: &[OneEntry], parent_ns: Uuid) -> Result<Vec<SectionEntry>, ImportError> {
    entries
      .iter()
      .map(|entry| {
        Ok(match entry {
          OneEntry::Section(s) => SectionEntry::Section(self.section(s)?),
          OneEntry::SectionGroup(g) => {
            let id = uuid_of(&g.file_identity().to_string(), g.display_name());
            let id = Uuid::new_v5(&parent_ns, id.as_bytes());
            SectionEntry::Group(SectionGroup {
              id: SectionGroupId(id),
              name: g.display_name().to_string(),
              entries: self.entries(g.entries(), id)?,
            })
          }
        })
      })
      .collect()
  }

  fn section(&mut self, section: &OneSection) -> Result<Section, ImportError> {
    self.section_with_name(section, None)
  }

  fn section_with_name(&mut self, section: &OneSection, name_override: Option<&str>) -> Result<Section, ImportError> {
    let name = name_override
      .map(str::to_owned)
      .unwrap_or_else(|| section.display_name().to_string());
    let mut ns = Uuid::new_v5(
      &NAMESPACE,
      uuid_of(&section.file_identity().to_string(), &name).as_bytes(),
    );
    // Separate copies can share a file identity. Reusing the namespace would merge their pages on replay.
    while !self.section_ids.insert(ns) {
      ns = Uuid::new_v5(&ns, name.as_bytes());
    }
    for w in section.report().warnings() {
      let page = w
        .page()
        .map(|(_, title)| format!("{name}/{title}"))
        .unwrap_or_else(|| name.clone());
      self.warn(&page, format!("parser: {}", w.message()));
    }

    let pages: Vec<_> = section.page_series().iter().flat_map(|s| s.pages()).collect();
    let min_level = pages.iter().map(|p| p.level()).min().unwrap_or(0);
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(pages.len());
    for (index, page) in pages.into_iter().enumerate() {
      let title = page.title_text().map_or(String::new(), |t| t.trim().to_string());
      let mut key = page.link_target_id().to_string();
      if !seen.insert(key.clone()) {
        key = format!("{key}#{index}");
      }
      let page_id = Uuid::new_v5(&ns, key.as_bytes());
      let mut p = Page::new(title);
      p.id = PageId(page_id);
      p.level = (page.level() - min_level).clamp(0, u8::MAX as i32) as u8;
      p.created_ms = Some(page.created_time().unix_timestamp() * 1000);
      p.modified_ms = Some(page.updated_time().unix_timestamp() * 1000);
      p.author = page.author().map(str::to_string);

      let at = format!("{name}/{}", p.display_title());
      let mut ctx = content::PageCtx::new(self, page_id, at);
      ctx.page(page, &mut p)?;
      out.push(p);
    }

    Ok(Section {
      id: SectionId(ns),
      name,
      color: section
        .color()
        .map(|c| Color::rgba(c.r(), c.g(), c.b(), opaque_alpha(c.alpha()))),
      pages: out,
    })
  }

  /// Sections from `.one` files in `dir`, grouping dated OneNote backup copies by base section name, and section
  /// groups from subdirectories.
  fn scan_dir(&mut self, tree: &impl Tree, dir: &Path, ns: Uuid) -> Result<Vec<SectionEntry>, ImportError> {
    let listed = list_dir(tree, dir)?;
    let has_toc = listed
      .iter()
      .any(|p| extension(p).as_deref() == Some("onetoc2") && tree.is_file(p));
    let mut backup_groups: BTreeMap<String, Vec<BackupCandidate>> = BTreeMap::new();
    let mut path_group: HashMap<PathBuf, String> = HashMap::new();

    let classified = listed
      .into_iter()
      .map(|path| {
        let is_section = is_kind(tree, &path, "one");
        (path, is_section)
      })
      .collect::<Vec<_>>();
    for (path, is_section) in &classified {
      if !has_toc
        && *is_section
        && let Some(parsed) = parse_backup_stem(&file_stem(path))
      {
        let base_name = parsed.base_name.clone();
        path_group.insert(path.clone(), base_name.clone());
        backup_groups.entry(base_name).or_default().push(BackupCandidate {
          path: path.clone(),
          file_name: display_file_name(path),
          parsed,
        });
      }
    }

    self.saw_backup_files |= !backup_groups.is_empty();
    let mut locales: HashMap<&str, Vec<&ParsedBackupName>> = HashMap::new();
    for candidate in backup_groups.values().flatten() {
      locales
        .entry(&candidate.parsed.prefix)
        .or_default()
        .push(&candidate.parsed);
    }
    let orders: HashMap<_, _> = locales
      .into_iter()
      .map(|(prefix, names)| (prefix.to_owned(), backup::infer_date_order(names)))
      .collect();
    for candidate in backup_groups.values_mut().flatten() {
      if let ParsedDate::Ambiguous { .. } = candidate.parsed.date {
        let order = orders.get(&candidate.parsed.prefix).copied().flatten();
        let resolved = candidate.parsed.date.resolve(order);
        if order.is_none() {
          self.warn(
            &candidate.parsed.base_name,
            format!(
              "ambiguous backup date in {} interpreted as {resolved}",
              candidate.file_name
            ),
          );
        }
        candidate.parsed.date = ParsedDate::Exact(resolved);
      }
    }
    let mut out = Vec::new();
    for (path, is_section) in classified {
      if is_section {
        if let Some(base_name) = path_group.get(&path) {
          if let Some(candidates) = backup_groups.remove(base_name)
            && let Some(section) = guarded(&path, || self.import_backup_group(tree, base_name, &candidates))?
          {
            out.push(SectionEntry::Section(section));
          }
          continue;
        }
        match guarded(&path, || tree.parse_section(&path).map(|s| self.section(&s))) {
          Ok(section) => out.push(SectionEntry::Section(section?)),
          Err(e) => {
            self.warn(&path.display().to_string(), format!("skipped section: {e}"));
            self.failures.push(e);
          }
        }
      } else if tree.is_dir(&path) && !is_onefiles_dir(&path) {
        let name = path
          .file_name()
          .map(|n| n.to_string_lossy().into_owned())
          .unwrap_or_default();
        let id = Uuid::new_v5(&ns, name.as_bytes());
        let entries = self.scan_dir(tree, &path, id)?;
        if !entries.is_empty() {
          out.push(SectionEntry::Group(SectionGroup {
            id: SectionGroupId(id),
            name,
            entries,
          }));
        }
      }
    }
    Ok(out)
  }

  fn import_backup_group(
    &mut self,
    tree: &impl Tree,
    base_name: &str,
    candidates: &[BackupCandidate],
  ) -> Result<Option<Section>, ImportError> {
    if let Some(target) = self.backup_date {
      return self.import_backup_group_for_date(tree, base_name, candidates, target);
    }

    // Single dated copy: parse once, strip date from title, no collapse warning.
    if let [only] = candidates {
      return match guarded(&only.path, || tree.parse_section(&only.path)) {
        Ok(parsed) => Ok(Some(self.section_with_name(&parsed, Some(base_name))?)),
        Err(e) => {
          self.warn(
            base_name,
            format!(
              "skipped unreadable backup copy {}: {}",
              only.file_name,
              error_detail(&e)
            ),
          );
          self.failures.push(e);
          Ok(None)
        }
      };
    }

    // Multiple dated copies: keep only the newest readable OneSection in memory at a time so discarded copies
    // neither write assets to the sink nor accumulate in RAM.
    let mut best: Option<(ContentCandidateKey, &BackupCandidate, OneSection)> = None;
    let mut failed: Vec<(&BackupCandidate, ImportError)> = Vec::new();
    for cand in candidates {
      match guarded(&cand.path, || tree.parse_section(&cand.path)) {
        Ok(parsed) => {
          let key = ContentCandidateKey {
            revision: backup::SectionRevision::of(&parsed),
            date: cand.parsed.date.resolve(None),
            file_name: cand.file_name.clone(),
          };
          if best.as_ref().is_none_or(|(best_key, _, _)| key > *best_key) {
            best = Some((key, cand, parsed));
          }
        }
        Err(err) => failed.push((cand, err)),
      }
    }

    let Some((_, winner, parsed)) = best else {
      for (bad, err) in failed {
        self.warn(
          base_name,
          format!(
            "skipped unreadable backup copy {}: {}",
            bad.file_name,
            error_detail(&err)
          ),
        );
        self.failures.push(err);
      }
      return Ok(None);
    };

    for (bad, err) in &failed {
      self.warn(
        base_name,
        format!(
          "skipped unreadable backup copy {}: {}",
          bad.file_name,
          error_detail(err)
        ),
      );
    }
    if !failed.is_empty() {
      self.warn(
        base_name,
        format!(
          "found {} backup copies ({} unreadable); imported {} as fallback",
          candidates.len(),
          failed.len(),
          winner.file_name,
        ),
      );
    } else {
      self.warn(
        base_name,
        format!(
          "found {} backup copies; imported {} (newest by content)",
          candidates.len(),
          winner.file_name,
        ),
      );
    }

    Ok(Some(self.section_with_name(&parsed, Some(base_name))?))
  }

  fn import_backup_group_for_date(
    &mut self,
    tree: &impl Tree,
    base_name: &str,
    candidates: &[BackupCandidate],
    target: BackupDate,
  ) -> Result<Option<Section>, ImportError> {
    let mut eligible: Vec<(BackupDate, &BackupCandidate)> = Vec::new();
    let mut earliest: Option<BackupDate> = None;
    for cand in candidates {
      let date = cand.parsed.date.resolve(None);
      earliest = Some(earliest.map_or(date, |e| e.min(date)));
      if date <= target {
        eligible.push((date, cand));
      }
    }

    if eligible.is_empty() {
      self.filtered_by_date = true;
      if let Some(earliest) = earliest {
        self.warn(
          base_name,
          format!("no backup copy on or before {target} (earliest is {earliest}); skipped section"),
        );
      }
      return Ok(None);
    }

    eligible.sort_by(|(da, ca), (db, cb)| db.cmp(da).then_with(|| cb.file_name.cmp(&ca.file_name)));

    let mut best: Option<(BackupDate, &BackupCandidate, OneSection)> = None;
    let mut failed: Vec<(&BackupCandidate, ImportError)> = Vec::new();
    let mut rest = eligible.as_slice();
    while let Some((bucket_date, _)) = rest.first() {
      let bucket_date = *bucket_date;
      let count = rest.iter().take_while(|(d, _)| *d == bucket_date).count();
      let (bucket, next) = rest.split_at(count);
      rest = next;

      let mut bucket_best: Option<(ContentCandidateKey, &BackupCandidate, OneSection)> = None;
      for (_, cand) in bucket {
        match guarded(&cand.path, || tree.parse_section(&cand.path)) {
          Ok(parsed) => {
            let key = ContentCandidateKey {
              revision: backup::SectionRevision::of(&parsed),
              date: bucket_date,
              file_name: cand.file_name.clone(),
            };
            if bucket_best.as_ref().is_none_or(|(best_key, _, _)| key > *best_key) {
              bucket_best = Some((key, cand, parsed));
            }
          }
          Err(err) => failed.push((cand, err)),
        }
      }
      if let Some((_, cand, parsed)) = bucket_best {
        best = Some((bucket_date, cand, parsed));
        break;
      }
    }

    let Some((winner_date, winner, parsed)) = best else {
      for (bad, err) in failed {
        self.warn(
          base_name,
          format!(
            "skipped unreadable backup copy {}: {}",
            bad.file_name,
            error_detail(&err)
          ),
        );
        self.failures.push(err);
      }
      return Ok(None);
    };

    for (bad, err) in &failed {
      self.warn(
        base_name,
        format!(
          "skipped unreadable backup copy {}: {}",
          bad.file_name,
          error_detail(err)
        ),
      );
    }
    if !failed.is_empty() {
      self.warn(
        base_name,
        format!(
          "skipped unreadable backup copy for {target}; imported {} (from {winner_date}) as fallback",
          winner.file_name,
        ),
      );
    } else if winner_date < target {
      self.warn(
        base_name,
        format!(
          "no backup copy on {target}; imported {} (from {winner_date})",
          winner.file_name,
        ),
      );
    } else if candidates.len() > 1 {
      self.warn(
        base_name,
        format!(
          "found {} backup copies; imported {} for backup date {target}",
          candidates.len(),
          winner.file_name,
        ),
      );
    }

    Ok(Some(self.section_with_name(&parsed, Some(base_name))?))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn guarded_turns_a_panic_into_an_error() {
    let err = guarded::<()>(Path::new("x.one"), || panic!("boom {}", 1)).unwrap_err();
    assert_eq!(err.to_string(), "x.one: parser crashed: boom 1");
    assert!(guarded(Path::new("x.one"), || Ok(1)).is_ok());
  }
}
