fn main() {
  println!("cargo::rustc-check-cfg=cfg(gui)");
  println!("cargo::rustc-check-cfg=cfg(gui_test)");
  println!("cargo::rerun-if-env-changed=OXNOTE_GUI_TEST");
  let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
  if os == "windows" {
    println!("cargo::rerun-if-changed=icon.rc");
    println!("cargo::rerun-if-changed=../../tools/icons/generated/oxnote.ico");
    embed_resource::compile("icon.rc", embed_resource::NONE)
      .manifest_required()
      .expect("compile the Oxnote icon resource");
  }
  let linux_gui = std::env::var_os("CARGO_FEATURE_LINUX_GUI").is_some();
  if os == "windows" || os == "macos" || (os == "linux" && linux_gui) {
    println!("cargo::rustc-cfg=gui");
    // the tests that start the real app (`tests/automation.rs`) need a display
    if std::env::var_os("OXNOTE_GUI_TEST").is_some_and(|v| v == "1") {
      println!("cargo::rustc-cfg=gui_test");
    }
  }
}
