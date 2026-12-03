use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! id_type {
  ($($(#[$meta:meta])* $name:ident),* $(,)?) => {
    $(
      $(#[$meta])*
      #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
      #[serde(transparent)]
      pub struct $name(pub Uuid);

      impl $name {
        /// A fresh random (v4) id.
        pub fn new() -> Self {
          Self(Uuid::new_v4())
        }

        /// A deterministic (v5) id derived from `namespace` and `name`, so re-importing the same source
        /// yields the same ids.
        pub fn derived(namespace: Uuid, name: &[u8]) -> Self {
          Self(Uuid::new_v5(&namespace, name))
        }
      }

      impl Default for $name {
        fn default() -> Self {
          Self::new()
        }
      }

      impl fmt::Display for $name {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
          fmt::Display::fmt(&self.0, f)
        }
      }
    )*
  };
}

id_type!(
  NotebookId,
  SectionGroupId,
  SectionId,
  PageId,
  BlockId,
  /// Id of a node inside a text block: paragraph, table, row or cell.
  NodeId,
  StrokeId,
  /// Content-derived: equal bytes always get the same asset id, see [`crate::AssetId::for_hash`].
  AssetId,
  DocumentId,
  /// Stable identity of one page of a PDF document, independent of its current index in the file.
  PdfPageId,
);
