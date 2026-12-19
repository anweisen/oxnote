use oxnote_core::{BlockContent, Notebook, SectionEntry};

use crate::key::keys_between;
use crate::op::Op;

/// Strokes per log line for large ink blocks, so a single line stays small enough for sync clients.
const STROKES_PER_OP: usize = 200;

/// Create operations that rebuild `nb` in an empty store, keeping its ids and order. Asset bytes are not included:
/// store them with [`crate::Store::put_asset`].
pub fn ops_for_notebook(nb: &Notebook) -> Vec<Op> {
  into_ops(nb.clone())
}

/// [`ops_for_notebook`] without a copy: the notebook's content moves into the operations (and from there into the
/// store's state on [`crate::Store::apply`]), which keeps the peak memory of a large import at about one notebook.
pub fn into_ops(nb: Notebook) -> Vec<Op> {
  let (mut ops, pages) = into_page_op_batches(nb);
  ops.extend(pages.into_iter().flatten());
  ops
}

/// Notebook metadata and the complete section tree, then one batch per page in notebook order.
pub fn into_page_op_batches(nb: Notebook) -> (Vec<Op>, Vec<Vec<Op>>) {
  let mut ops = vec![Op::SetNotebook {
    name: Some(nb.name),
    color: nb.color.map(Some),
  }];
  ops.extend(nb.assets.into_values().map(|asset| Op::AddAsset { asset }));
  ops.extend(nb.documents.into_iter().map(|document| Op::PutDocument { document }));
  let mut pages = Vec::new();
  entries(nb.entries, None, &mut ops, &mut pages);
  (ops, pages)
}

fn fresh_keys(n: usize) -> Vec<String> {
  keys_between(None, None, n).expect("keys from scratch are always valid")
}

fn entries(
  list: Vec<SectionEntry>,
  parent: Option<oxnote_core::SectionGroupId>,
  ops: &mut Vec<Op>,
  pages: &mut Vec<Vec<Op>>,
) {
  let keys = fresh_keys(list.len());
  for (entry, pos) in list.into_iter().zip(keys) {
    match entry {
      SectionEntry::Group(g) => {
        ops.push(Op::CreateGroup {
          id: g.id,
          parent,
          pos,
          name: g.name,
        });
        entries(g.entries, Some(g.id), ops, pages);
      }
      SectionEntry::Section(s) => {
        ops.push(Op::CreateSection {
          id: s.id,
          parent,
          pos,
          name: s.name,
          color: s.color,
        });
        let keys = fresh_keys(s.pages.len());
        for (page, pos) in s.pages.into_iter().zip(keys) {
          let mut ops = vec![Op::CreatePage {
            id: page.id,
            section: s.id,
            pos,
            title: page.title,
            level: page.level,
            created_ms: page.created_ms,
            modified_ms: page.modified_ms,
            author: page.author,
            background: page.background,
          }];
          let keys = fresh_keys(page.blocks.len());
          for (mut block, pos) in page.blocks.into_iter().zip(keys) {
            let mut rest = Vec::new();
            if let BlockContent::Ink(ink) = &mut block.content
              && ink.strokes.len() > STROKES_PER_OP
            {
              rest = ink.strokes.split_off(STROKES_PER_OP);
            }
            let id = block.id;
            ops.push(Op::CreateBlock {
              page: page.id,
              pos,
              block,
            });
            while !rest.is_empty() {
              let tail = rest.split_off(rest.len().min(STROKES_PER_OP));
              ops.push(Op::AddStrokes {
                block: id,
                strokes: std::mem::replace(&mut rest, tail),
                after: None,
                revive: false,
              });
            }
          }
          pages.push(ops);
        }
      }
    }
  }
}
