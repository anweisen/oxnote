//! Stream OneNote assets and page operations into a new notebook folder.

use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use oxnote_core::ContentHash;
use oxnote_import_one::{AssetSink, ImportError, ImportOptions, import_path_with_sink_and_options};
use oxnote_store::{FsStorage, Storage, Store, asset_path, into_page_op_batches};
use uuid::Uuid;

use crate::source;

struct StoreAssetSink(FsStorage);

impl AssetSink for StoreAssetSink {
  fn put(&mut self, data: Vec<u8>) -> Result<ContentHash, ImportError> {
    let hash = ContentHash::of(&data);
    let path = asset_path(&hash);
    let dest = self.0.root().join(&path);
    let io = |e| ImportError::Io(dest.clone(), e);
    if self.0.len(&path).map_err(io)?.is_none() {
      self.0.replace(&path, &data).map_err(io)?;
    }
    Ok(hash)
  }

  fn get(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>> {
    self.read_back(hash).ok()
  }

  fn read_back(&self, hash: &ContentHash) -> Result<Cow<'_, [u8]>, ImportError> {
    let path = asset_path(hash);
    self
      .0
      .read(&path)
      .map_err(|e| ImportError::Io(self.0.root().join(path), e))?
      .map(Cow::Owned)
      .ok_or(ImportError::MissingAsset(*hash))
  }
}

/// Stage the complete notebook before making its header visible.
struct PendingImport(PathBuf);

impl PendingImport {
  fn publish(&self, out: &Path) -> Result<()> {
    if self.0.parent() != Some(out) {
      if out.try_exists()? {
        bail!("{} appeared during import", out.display());
      }
      return Ok(fs::rename(&self.0, out)?);
    }

    // Keep an existing directory (including "."), its permissions and any concurrent additions.
    for entry in fs::read_dir(out)? {
      if entry?.path() != self.0 {
        bail!("{} changed during import", out.display());
      }
    }
    let mut publication = Publication::default();
    for name in ["assets", "log", "oxnote.json"] {
      let staged = self.0.join(name);
      if name != "assets" || staged.try_exists()? {
        publication.install(&staged, &out.join(name))?;
      }
    }
    publication.created.clear();
    Ok(())
  }
}

/// Journal only paths exclusively created by this import. Never recursively delete a shared directory.
#[derive(Default)]
struct Publication {
  created: Vec<PathBuf>,
}

impl Publication {
  fn install(&mut self, from: &Path, to: &Path) -> std::io::Result<()> {
    let kind = from.symlink_metadata()?.file_type();
    if kind.is_dir() {
      fs::create_dir(to)?;
      self.created.push(to.to_owned());
      for entry in fs::read_dir(from)? {
        let entry = entry?;
        self.install(&entry.path(), &to.join(entry.file_name()))?;
      }
    } else if !kind.is_file() {
      return Err(std::io::Error::other("unexpected file type in pending import"));
    } else if fs::hard_link(from, to).is_ok() {
      self.created.push(to.to_owned());
    } else {
      // Some synced folders do not support hard links.
      let mut input = fs::File::open(from)?;
      let mut output = fs::File::create_new(to)?;
      self.created.push(to.to_owned());
      std::io::copy(&mut input, &mut output)?;
      output.sync_all()?;
    }
    Ok(())
  }
}

impl Drop for Publication {
  fn drop(&mut self) {
    for path in self.created.iter().rev() {
      if path.is_dir() {
        let _ = fs::remove_dir(path);
      } else {
        let _ = fs::remove_file(path);
      }
    }
  }
}

impl Drop for PendingImport {
  fn drop(&mut self) {
    if let Err(e) = fs::remove_dir_all(&self.0)
      && e.kind() != std::io::ErrorKind::NotFound
    {
      eprintln!("warning: cannot clean up {}: {e}", self.0.display());
    }
  }
}

#[test]
fn failed_publication_removes_only_our_files() {
  let out = std::env::temp_dir().join(format!("oxnote-publish-{}", Uuid::new_v4()));
  let pending = PendingImport(out.join("staging"));
  fs::create_dir_all(pending.0.join("log/device")).unwrap();
  fs::write(pending.0.join("log/device/file"), b"log").unwrap();
  fs::write(out.join("other"), b"keep").unwrap();
  assert!(pending.publish(&out).is_err());
  assert_eq!(fs::read(out.join("other")).unwrap(), b"keep");
  fs::remove_file(out.join("other")).unwrap();
  // The missing header forces failure after the log is in place.
  assert!(pending.publish(&out).is_err());
  assert!(!out.join("log").exists());
  drop(pending);
  fs::remove_dir(out).unwrap();
}

fn apply_import<C: Storage>(mut store: Store<FsStorage, C>, nb: oxnote_core::Notebook) -> Result<usize> {
  let (header, pages) = into_page_op_batches(nb);
  let now = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map_or(0, |d| d.as_millis() as i64);
  let mut count = header.len();
  store.apply(header, now)?;
  store.set_page_cache_limit(0);
  for page in pages {
    count += page.len();
    store.apply(page, now)?;
    // Applying local edits leaves them resident until the next pin or refresh.
    store.pin_page(None)?;
  }
  store.write_snapshot().context("writing the snapshot")?;
  store.end_session();
  Ok(count)
}

pub fn import(source: &Path, out: &Path, device: Option<Uuid>, cache: bool, options: &ImportOptions) -> Result<()> {
  if out.is_symlink() || (out.exists() && (!out.is_dir() || fs::read_dir(out)?.next().is_some())) {
    bail!("{} exists and is not an empty folder", out.display());
  }
  let writer = source::Writer::new(device)?;
  let started = Instant::now();
  let parent = if out.is_dir() {
    out
  } else {
    out.parent().context("expected a destination folder name")?
  };
  fs::create_dir_all(parent)?;
  let tmp = parent.join(format!(".oxnote-import-{}", Uuid::new_v4()));
  #[cfg(unix)]
  {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(&tmp)?;
  }
  #[cfg(not(unix))]
  fs::create_dir(&tmp)?;
  // A restrictive umask can allow creating files but prevent walking the tree for rollback.
  if let Err(e) = fs::read_dir(&tmp) {
    let _ = fs::remove_dir(&tmp);
    return Err(e).context("checking access to the temporary import folder");
  }
  let pending = PendingImport(tmp);
  let mut sink = StoreAssetSink(FsStorage::new(&pending.0));
  let import = import_path_with_sink_and_options(source, &mut sink, options)
    .with_context(|| format!("importing {}", source.display()))?;
  for w in &import.warnings {
    eprintln!("warning: {w}");
  }
  let parsed = started.elapsed();
  let nb = import.notebook;
  let (pages, asset_count) = (nb.pages().count(), nb.assets.len());
  let snapshots = source::snapshots(nb.id, cache);
  let (store, _lock) = source::create(sink.0, nb.id, writer).with_context(|| format!("creating {}", out.display()))?;
  let op_count = match snapshots {
    Some(cache) => apply_import(store.with_cache(cache), nb)?,
    None => apply_import(store, nb)?,
  };
  pending
    .publish(out)
    .with_context(|| format!("publishing {}", out.display()))?;
  println!(
    "imported {pages} pages and {asset_count} assets (0 missing) as {op_count} operations into {} (read {:.1?}, \
     write {:.1?})",
    out.display(),
    parsed,
    started.elapsed() - parsed
  );
  Ok(())
}
