//! The replace plan between two versions of a PDF, with timings.
//! `cargo run --release -p oxnote-pdf --example pdf_replace -- <old.pdf> <new.pdf>`

use std::time::Instant;

use oxnote_pdf::{PlanEntry, align, open, signatures};

fn main() {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let [old, new] = &args[..] else {
    panic!("usage: pdf_replace <old.pdf> <new.pdf>")
  };
  let t = Instant::now();
  let old = open(std::fs::read(old).expect("read old")).expect("open old");
  let new = open(std::fs::read(new).expect("read new")).expect("open new");
  let (a, b) = (signatures(&*old), signatures(&*new));
  let sig_ms = t.elapsed().as_secs_f64() * 1e3;
  let t = Instant::now();
  let plan = align(&a, &b);
  println!(
    "{} -> {} pages; signatures {sig_ms:.0} ms, align {:.1} ms; unchanged/changed/inserted/removed {:?}",
    plan.old_pages,
    plan.new_pages,
    t.elapsed().as_secs_f64() * 1e3,
    plan.counts()
  );
  let line: Vec<String> = plan
    .entries
    .iter()
    .map(|e| match e {
      PlanEntry::Unchanged { old, new } => format!("{old}={new}"),
      PlanEntry::Changed { old, new, similarity } => format!("{old}~{new}({similarity:.2})"),
      PlanEntry::Inserted { new } => format!("+{new}"),
      PlanEntry::Removed { old } => format!("-{old}"),
    })
    .collect();
  println!("{}", line.join(" "));
}
