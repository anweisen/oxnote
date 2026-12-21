#[path = "../../../testdata/legacy-ink/mod.rs"]
mod fixture;

#[test]
fn legacy_render() {
  assert_eq!(
    oxnote_export::ink_svg(&fixture::ink(&fixture::legacy())),
    include_str!("../../../testdata/legacy-ink/legacy.svg")
  );
}
