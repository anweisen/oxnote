fn main() {
  println!("cargo::rustc-check-cfg=cfg(gui)");
  let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
  let linux_gui = std::env::var_os("CARGO_FEATURE_LINUX_GUI").is_some();
  if os == "windows" || os == "macos" || (os == "linux" && linux_gui) {
    println!("cargo::rustc-cfg=gui");
  }
}
