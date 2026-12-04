use oxnote_core::{BlockContent, Notebook, SectionEntry};

use crate::key::keys_between;
use crate::op::Op;

/// Strokes per log line for large ink blocks, so a single line stays small enough for sync clients.
const STROKES_PER_OP: usize = 200;

/// Create operations that rebuild `nb` in an empty store, keeping its ids and order. Asset bytes are not included:
/// store them with [`crate::Store::put_asset`].
pub fn ops_for_notebook(nb: &Notebook) -> Vec<Op> {
  let mut ops = vec![Op::SetNotebook {
    name: Some(nb.name.clone()),
    color: nb.color.map(Some),
  }];
  ops.extend(nb.assets.values().map(|a| Op::AddAsset { asset: a.clone() }));
  ops.extend(nb.documents.iter().map(|d| Op::PutDocument { document: d.clone() }));
  entries(&nb.entries, None, &mut ops);
  ops
}

fn keys(n: usize) -> Vec<String> {
  keys_between(None, None, n).expect("keys from scratch are always valid")
}

fn entries(list: &[SectionEntry], parent: Option<oxnote_core::SectionGroupId>, ops: &mut Vec<Op>) {
  for (entry, pos) in list.iter().zip(keys(list.len())) {
    match entry {
      SectionEntry::Group(g) => {
        ops.push(Op::CreateGroup {
          id: g.id,
          parent,
          pos,
          name: g.name.clone(),
        });
        entries(&g.entries, Some(g.id), ops);
      }
      SectionEntry::Section(s) => {
        ops.push(Op::CreateSection {
          id: s.id,
          parent,
          pos,
          name: s.name.clone(),
          color: s.color,
        });
        for (page, pos) in s.pages.iter().zip(keys(s.pages.len())) {
          ops.push(Op::CreatePage {
            id: page.id,
            section: s.id,
            pos,
            title: page.title.clone(),
            level: page.level,
            created_ms: page.created_ms,
            modified_ms: page.modified_ms,
            author: page.author.clone(),
          });
          for (block, pos) in page.blocks.iter().zip(keys(page.blocks.len())) {
            let mut block = block.clone();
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
              });
            }
          }
        }
      }
    }
  }
}
