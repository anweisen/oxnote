use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use crate::hash::sha256;
use crate::id::AssetId;

const ASSET_NAMESPACE: Uuid = Uuid::from_u128(0x6f78_6e6f_7465_4000_8000_6173_7365_7473);

/// SHA-256 of an asset's bytes, serialized as `sha256:<hex>`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentHash(pub [u8; 32]);

impl ContentHash {
  pub fn of(data: &[u8]) -> Self {
    Self(sha256(data))
  }

  pub fn hex(&self) -> String {
    self.0.iter().map(|b| format!("{b:02x}")).collect()
  }
}

impl fmt::Display for ContentHash {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "sha256:{}", self.hex())
  }
}

impl fmt::Debug for ContentHash {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    fmt::Display::fmt(self, f)
  }
}

#[derive(Debug, thiserror::Error)]
#[error("invalid content hash: {0}")]
pub struct ParseHashError(String);

impl FromStr for ContentHash {
  type Err = ParseHashError;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    let hex = s.strip_prefix("sha256:").ok_or_else(|| ParseHashError(s.into()))?;
    if hex.len() != 64 || !hex.is_ascii() {
      return Err(ParseHashError(s.into()));
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
      *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| ParseHashError(s.into()))?;
    }
    Ok(Self(out))
  }
}

impl Serialize for ContentHash {
  fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(self)
  }
}

impl<'de> Deserialize<'de> for ContentHash {
  fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
    let s = String::deserialize(d)?;
    s.parse().map_err(serde::de::Error::custom)
  }
}

impl AssetId {
  /// Asset ids are derived from the content hash, so the same bytes map to the same id in every notebook and on
  /// every device without coordination.
  pub fn for_hash(hash: &ContentHash) -> Self {
    AssetId::derived(ASSET_NAMESPACE, &hash.0)
  }
}

/// Metadata of a binary blob (image, attachment, PDF). The bytes live in an [`AssetStore`], keyed by hash.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asset {
  pub id: AssetId,
  pub hash: ContentHash,
  pub size: u64,
  /// MIME type, best effort (`application/octet-stream` when unknown).
  pub media_type: String,
  /// Original file name as found in the source; untrusted, sanitize before using it as a path.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub file_name: Option<String>,
}

impl Asset {
  /// Conventional file extension for this asset, derived from the media type, then the file name.
  pub fn extension(&self) -> &str {
    extension_for_media_type(&self.media_type)
      .or_else(|| {
        let name = self.file_name.as_deref()?;
        let (_, ext) = name.rsplit_once('.')?;
        (!ext.is_empty() && ext.len() <= 8 && ext.chars().all(|c| c.is_ascii_alphanumeric())).then_some(ext)
      })
      .unwrap_or("bin")
  }

  /// `<hex hash>.<ext>`: the name used when assets are written to disk.
  pub fn stored_file_name(&self) -> String {
    format!("{}.{}", self.hash.hex(), self.extension().to_ascii_lowercase())
  }
}

const MEDIA_TYPES: &[(&str, &str)] = &[
  ("png", "image/png"),
  ("jpg", "image/jpeg"),
  ("jpeg", "image/jpeg"),
  ("gif", "image/gif"),
  ("bmp", "image/bmp"),
  ("tif", "image/tiff"),
  ("tiff", "image/tiff"),
  ("webp", "image/webp"),
  ("svg", "image/svg+xml"),
  ("emf", "image/emf"),
  ("wmf", "image/wmf"),
  ("pdf", "application/pdf"),
  ("txt", "text/plain"),
  ("mp3", "audio/mpeg"),
  ("m4a", "audio/mp4"),
  ("wav", "audio/wav"),
  ("wma", "audio/x-ms-wma"),
  ("mp4", "video/mp4"),
  ("wmv", "video/x-ms-wmv"),
  ("zip", "application/zip"),
  (
    "docx",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  ),
  (
    "xlsx",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
  ),
  (
    "pptx",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
  ),
];

pub fn media_type_for_extension(ext: &str) -> Option<&'static str> {
  let ext = ext.trim_start_matches('.').to_ascii_lowercase();
  MEDIA_TYPES.iter().find(|(e, _)| *e == ext).map(|(_, m)| *m)
}

pub fn extension_for_media_type(media_type: &str) -> Option<&'static str> {
  MEDIA_TYPES.iter().find(|(_, m)| *m == media_type).map(|(e, _)| *e)
}

/// Guess a media type from magic bytes, falling back to the file name's extension.
pub fn sniff_media_type(data: &[u8], file_name: Option<&str>) -> String {
  let magic: &[(&[u8], &str)] = &[
    (b"\x89PNG\r\n\x1a\n", "image/png"),
    (b"\xff\xd8\xff", "image/jpeg"),
    (b"GIF8", "image/gif"),
    (b"BM", "image/bmp"),
    (b"%PDF-", "application/pdf"),
    (b"II*\0", "image/tiff"),
    (b"MM\0*", "image/tiff"),
    (b"\x01\0\0\0", "image/emf"),
    (b"\xd7\xcd\xc6\x9a", "image/wmf"),
  ];
  if let Some((_, m)) = magic.iter().find(|(sig, _)| data.starts_with(sig)) {
    return (*m).to_string();
  }
  if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
    return "image/webp".into();
  }
  file_name
    .and_then(|n| n.rsplit_once('.'))
    .and_then(|(_, ext)| media_type_for_extension(ext))
    .unwrap_or("application/octet-stream")
    .to_string()
}

/// Read access to asset bytes by hash. Implemented by in-memory stores and by stores that read on demand (the
/// notebook folder in `oxnote-store`), hence the owned-or-borrowed result.
pub trait AssetSource {
  fn asset_bytes(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>>;

  /// Whether the asset bytes appear available (present with the expected size), without necessarily reading them
  /// into memory. Returning `true` does not guarantee decodable bytes (for example, a registered asset with the right
  /// size may still be corrupt on disk); callers must still handle read or decode failures.
  fn has_asset(&self, hash: &ContentHash) -> bool {
    self.asset_bytes(hash).is_some()
  }
}

/// Where asset bytes live. Content-addressed: putting the same bytes twice stores them once.
pub trait AssetStore {
  fn put(&mut self, data: Vec<u8>) -> ContentHash;
  fn get(&self, hash: &ContentHash) -> Option<&[u8]>;
}

#[derive(Default, Debug)]
pub struct MemoryAssetStore {
  blobs: HashMap<ContentHash, Vec<u8>>,
}

impl MemoryAssetStore {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn len(&self) -> usize {
    self.blobs.len()
  }

  pub fn is_empty(&self) -> bool {
    self.blobs.is_empty()
  }
}

impl AssetStore for MemoryAssetStore {
  fn put(&mut self, data: Vec<u8>) -> ContentHash {
    let hash = ContentHash::of(&data);
    self.blobs.entry(hash).or_insert(data);
    hash
  }

  fn get(&self, hash: &ContentHash) -> Option<&[u8]> {
    self.blobs.get(hash).map(Vec::as_slice)
  }
}

impl AssetSource for MemoryAssetStore {
  fn asset_bytes(&self, hash: &ContentHash) -> Option<Cow<'_, [u8]>> {
    self.get(hash).map(Cow::Borrowed)
  }

  fn has_asset(&self, hash: &ContentHash) -> bool {
    self.blobs.contains_key(hash)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn hash_roundtrip() {
    let h = ContentHash::of(b"hello");
    let s = h.to_string();
    assert!(s.starts_with("sha256:2cf24dba"));
    assert_eq!(s.parse::<ContentHash>().unwrap(), h);
    assert!("md5:abc".parse::<ContentHash>().is_err());
    let json = serde_json::to_string(&h).unwrap();
    assert_eq!(serde_json::from_str::<ContentHash>(&json).unwrap(), h);
  }

  #[test]
  fn asset_id_is_content_derived() {
    let a = AssetId::for_hash(&ContentHash::of(b"x"));
    assert_eq!(a, AssetId::for_hash(&ContentHash::of(b"x")));
    assert_ne!(a, AssetId::for_hash(&ContentHash::of(b"y")));
  }

  #[test]
  fn store_dedupes() {
    let mut store = MemoryAssetStore::new();
    let a = store.put(b"same".to_vec());
    let b = store.put(b"same".to_vec());
    assert_eq!(a, b);
    assert_eq!(store.len(), 1);
    assert_eq!(store.get(&a), Some(&b"same"[..]));
    assert_eq!(store.asset_bytes(&a).as_deref(), Some(&b"same"[..]));
    assert!(store.has_asset(&a));
    assert!(store.asset_bytes(&ContentHash::of(b"other")).is_none());
    assert!(!store.has_asset(&ContentHash::of(b"other")));
  }

  #[test]
  fn sniffing() {
    assert_eq!(sniff_media_type(b"\x89PNG\r\n\x1a\nrest", None), "image/png");
    assert_eq!(sniff_media_type(b"%PDF-1.7", Some("x.bin")), "application/pdf");
    assert_eq!(sniff_media_type(b"????", Some("notes.TXT")), "text/plain");
    assert_eq!(sniff_media_type(b"????", None), "application/octet-stream");
  }

  #[test]
  fn extensions() {
    let mut asset = Asset {
      id: AssetId::new(),
      hash: ContentHash::of(b""),
      size: 0,
      media_type: "application/octet-stream".into(),
      file_name: Some("Report.Final.DOCX".into()),
    };
    assert_eq!(asset.extension(), "DOCX");
    assert!(asset.stored_file_name().ends_with(".docx"));
    asset.media_type = "image/jpeg".into();
    assert_eq!(asset.extension(), "jpg");
    asset.file_name = Some("../../etc/passwd".into());
    asset.media_type = "application/octet-stream".into();
    assert_eq!(asset.extension(), "bin");
  }
}
