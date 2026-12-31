use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// Platform-independent crates: their normal dependencies must not pull in a UI toolkit or OS bindings.
pub const CORE: &[&str] = &[
  "oxnote-core",
  "oxnote-i18n",
  "oxnote-store",
  "oxnote-ink",
  "oxnote-editor",
  "oxnote-canvas",
  "oxnote-import-one",
  "oxnote-pdf",
  UI,
];
pub const BANNED: &[&str] = &["gpui", "gpui_platform", "windows", "web-sys", "winit"];
/// Allowed only for this core crate; never descended into (its platform crates are its own business).
pub const WGPU: &str = "wgpu";
pub const WGPU_USER: &str = "oxnote-canvas";
/// What the interface is on every platform: for the shells alone, no other core crate may need it.
pub const UI: &str = "oxnote-ui";
/// The crates of this workspace that [`UI`] may use itself.
pub const UI_USES: &[&str] = &["oxnote-editor", "oxnote-store", "oxnote-i18n"];

/// `cargo metadata` for the workspace at `root`, all targets.
pub fn metadata(root: &Path) -> Result<Value, String> {
  let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
  let out = Command::new(&cargo)
    .args(["metadata", "--format-version", "1", "--locked"])
    .current_dir(root)
    .output()
    .map_err(|e| format!("cannot run {cargo} metadata: {e}"))?;
  if !out.status.success() {
    return Err(format!(
      "cargo metadata failed: {}",
      String::from_utf8_lossy(&out.stderr).trim()
    ));
  }
  serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata printed invalid JSON: {e}"))
}

/// Layering violations as `crate -> path -> banned`; empty when the graph is clean.
pub fn check<'a>(metadata: &'a Value) -> Vec<String> {
  let Some(nodes) = metadata["resolve"]["nodes"].as_array() else {
    return vec!["cargo metadata has no resolved dependency graph".to_string()];
  };
  let names: HashMap<&'a str, &'a str> = metadata["packages"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(|p| Some((p["id"].as_str()?, p["name"].as_str()?)))
    .collect();
  let name = |id: &'a str| -> &'a str { names.get(id).copied().unwrap_or(id) };
  let mut normal_deps: HashMap<&str, Vec<&str>> = HashMap::new();
  for node in nodes {
    let Some(id) = node["id"].as_str() else { continue };
    let deps = node["deps"]
      .as_array()
      .into_iter()
      .flatten()
      .filter(|d| {
        d["dep_kinds"]
          .as_array()
          .is_some_and(|kinds| kinds.iter().any(|k| k["kind"].is_null()))
      })
      .filter_map(|d| d["pkg"].as_str());
    normal_deps.insert(id, deps.collect());
  }
  let members: Vec<&str> = metadata["workspace_members"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .collect();

  let mut violations = Vec::new();
  for core in CORE {
    let Some(&start) = members.iter().find(|id| name(id) == *core) else {
      violations.push(format!("{core}: not a workspace member, layering not checked"));
      continue;
    };
    let wgpu_ok = *core == WGPU_USER;
    // breadth first, so each banned crate is reported once with a shortest path
    let mut parent: HashMap<&str, &str> = HashMap::new();
    let mut seen: HashSet<&str> = HashSet::from([start]);
    let mut queue = VecDeque::from([start]);
    let mut found: Vec<&str> = Vec::new();
    while let Some(id) = queue.pop_front() {
      for &dep in normal_deps.get(id).into_iter().flatten() {
        if !seen.insert(dep) {
          continue;
        }
        parent.insert(dep, id);
        let dep_name = name(dep);
        let banned = BANNED.contains(&dep_name) || (dep_name == WGPU && !wgpu_ok) || dep_name == UI;
        if banned {
          if !found.iter().any(|f| name(f) == dep_name) {
            found.push(dep);
          }
        } else if dep_name != WGPU {
          queue.push_back(dep);
        }
      }
    }
    for end in found {
      let mut path = vec![name(end)];
      let mut at = end;
      while let Some(&p) = parent.get(at) {
        path.push(name(p));
        at = p;
      }
      path.reverse();
      violations.push(path.join(" -> "));
    }
  }
  let uses = members
    .iter()
    .filter(|id| name(id) == UI)
    .filter_map(|id| normal_deps.get(id));
  for dep in uses.flatten().filter(|dep| members.contains(dep)) {
    if !UI_USES.contains(&name(dep)) {
      violations.push(format!("{UI} -> {}", name(dep)));
    }
  }
  violations
}

#[cfg(test)]
mod tests {
  use super::*;
  use serde_json::json;

  /// A metadata document with every core crate as a workspace member plus `edges` as `(from, to, kind)`;
  /// package ids are the names.
  fn graph(edges: &[(&str, &str, Option<&str>)]) -> Value {
    let mut names: Vec<&str> = CORE.to_vec();
    for (from, to, _) in edges {
      for n in [from, to] {
        if !names.contains(n) {
          names.push(n);
        }
      }
    }
    let packages: Vec<Value> = names.iter().map(|n| json!({ "id": n, "name": n })).collect();
    let nodes: Vec<Value> = names
      .iter()
      .map(|n| {
        let deps: Vec<Value> = edges
          .iter()
          .filter(|(from, _, _)| from == n)
          .map(|(_, to, kind)| {
            json!({ "name": to.replace('-', "_"), "pkg": to, "dep_kinds": [{ "kind": kind, "target": null }] })
          })
          .collect();
        json!({ "id": n, "deps": deps })
      })
      .collect();
    json!({ "packages": packages, "workspace_members": CORE, "resolve": { "nodes": nodes } })
  }

  #[test]
  fn layers_pass_on_clean_graph() {
    let g = graph(&[
      ("oxnote-editor", "oxnote-core", None),
      ("oxnote-canvas", "oxnote-core", None),
      ("oxnote-canvas", "wgpu", None),
      ("oxnote-store", "serde_json", None),
      ("oxnote-desktop", "gpui", None),
    ]);
    assert_eq!(check(&g), Vec::<String>::new());
  }

  #[test]
  fn layers_flag_direct_gpui() {
    let g = graph(&[("oxnote-editor", "gpui", None)]);
    assert_eq!(check(&g), vec!["oxnote-editor -> gpui".to_string()]);
  }

  #[test]
  fn layers_flag_transitive_windows() {
    let g = graph(&[("oxnote-store", "foo", None), ("foo", "windows", None)]);
    assert_eq!(check(&g), vec!["oxnote-store -> foo -> windows".to_string()]);
  }

  #[test]
  fn layers_keep_the_interface_above_the_core() {
    let g = graph(&[
      ("oxnote-ui", "oxnote-editor", None),
      ("oxnote-ui", "oxnote-store", None),
      ("oxnote-ui", "oxnote-i18n", None),
      ("oxnote-ui", "serde", None),
      ("oxnote-desktop", "oxnote-ui", None),
    ]);
    assert_eq!(check(&g), Vec::<String>::new());
    let g = graph(&[
      ("oxnote-editor", "oxnote-ui", None),
      ("oxnote-i18n", "helper", None),
      ("helper", "oxnote-ui", None),
    ]);
    assert_eq!(
      check(&g),
      ["oxnote-i18n -> helper -> oxnote-ui", "oxnote-editor -> oxnote-ui"]
    );
    let g = graph(&[("oxnote-ui", "oxnote-canvas", None)]);
    assert_eq!(check(&g), ["oxnote-ui -> oxnote-canvas"]);
  }

  #[test]
  fn layers_ignore_dev_and_build_deps() {
    let g = graph(&[
      ("oxnote-ink", "gpui", Some("dev")),
      ("oxnote-pdf", "winit", Some("build")),
      ("oxnote-core", "helper", Some("dev")),
      ("helper", "web-sys", None),
    ]);
    assert_eq!(check(&g), Vec::<String>::new());
  }

  #[test]
  fn layers_follow_a_dep_that_is_also_normal() {
    let mut g = graph(&[("oxnote-ink", "gpui", None)]);
    let ink = CORE.iter().position(|name| *name == "oxnote-ink").unwrap();
    g["resolve"]["nodes"][ink]["deps"][0]["dep_kinds"] =
      json!([{ "kind": "dev", "target": null }, { "kind": null, "target": "cfg(windows)" }]);
    assert_eq!(check(&g), vec!["oxnote-ink -> gpui".to_string()]);
  }

  #[test]
  fn layers_do_not_descend_into_wgpu() {
    let g = graph(&[
      ("oxnote-canvas", "wgpu", None),
      ("wgpu", "windows", None),
      ("wgpu", "web-sys", None),
    ]);
    assert_eq!(check(&g), Vec::<String>::new());
  }

  #[test]
  fn layers_flag_banned_path_around_wgpu() {
    let g = graph(&[
      ("oxnote-canvas", "wgpu", None),
      ("oxnote-canvas", "glyph", None),
      ("glyph", "windows", None),
    ]);
    assert_eq!(check(&g), vec!["oxnote-canvas -> glyph -> windows".to_string()]);
  }

  #[test]
  fn layers_flag_wgpu_outside_canvas() {
    let g = graph(&[("oxnote-editor", "wgpu", None), ("wgpu", "windows", None)]);
    assert_eq!(check(&g), vec!["oxnote-editor -> wgpu".to_string()]);
  }

  #[test]
  fn layers_flag_missing_core_crate() {
    let mut g = graph(&[]);
    g["workspace_members"] = json!(["oxnote-core"]);
    let v = check(&g);
    assert_eq!(v.len(), CORE.len() - 1, "{v:?}");
    assert!(v[0].contains("not a workspace member"), "{v:?}");
  }

  #[test]
  fn layers_flag_metadata_without_resolve() {
    let mut g = graph(&[]);
    g["resolve"] = Value::Null;
    assert_eq!(check(&g).len(), 1);
  }
}
