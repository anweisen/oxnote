//! Git-pinned crates, which Dependabot and `cargo deny` skip: newer crates.io releases and known advisories.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

type Version = (u64, u64, u64);
const ZBUS_BACKPORT: &str = "87275be0c91cdc1ed0e2082fb90287d5cd13a4da";

/// `[workspace.metadata.git-pins]` in the root `Cargo.toml`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Config {
  /// Newest crates.io release somebody has looked at, per directly pinned crate.
  pub reviewed: BTreeMap<String, String>,
  pub ignored_advisories: BTreeSet<String>,
}

pub fn config(metadata: &Value) -> Config {
  let pins = &metadata["metadata"]["git-pins"];
  Config {
    reviewed: pins["reviewed"]
      .as_object()
      .into_iter()
      .flatten()
      .filter_map(|(name, v)| Some((name.clone(), v.as_str()?.to_string())))
      .collect(),
    ignored_advisories: pins["ignored-advisories"]
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(|id| Some(id.as_str()?.to_string()))
      .collect(),
  }
}

fn is_git(source: &Value) -> bool {
  source.as_str().is_some_and(|s| s.starts_with("git+"))
}

fn packages(metadata: &Value) -> impl Iterator<Item = &Value> {
  metadata["packages"].as_array().into_iter().flatten()
}

/// Crates that our own manifests take from git.
pub fn direct(metadata: &Value) -> BTreeSet<String> {
  packages(metadata)
    .filter(|p| p["source"].is_null())
    .flat_map(|p| p["dependencies"].as_array().into_iter().flatten())
    .filter(|d| is_git(&d["source"]))
    .filter_map(|d| Some(d["name"].as_str()?.to_string()))
    .collect()
}

/// Name and version of every crate from git, transitive ones included.
pub fn from_git(metadata: &Value) -> BTreeSet<(String, String)> {
  packages(metadata)
    .filter(|p| is_git(&p["source"]))
    .filter_map(|p| Some((p["name"].as_str()?.to_string(), p["version"].as_str()?.to_string())))
    .collect()
}

fn has_zbus_backport(metadata: &[Value]) -> bool {
  let patched = format!("git+https://github.com/anweisen/zbus?rev={ZBUS_BACKPORT}#{ZBUS_BACKPORT}");
  let mut sources = metadata
    .iter()
    .flat_map(packages)
    .filter(|p| p["name"] == "zbus" && p["version"] == "5.19.0")
    .map(|p| &p["source"]);
  sources.next().is_some_and(|source| *source == patched) && sources.all(|source| *source == patched)
}

/// Direct pins without a valid `reviewed` entry and entries without a pin.
pub fn config_problems(config: &Config, direct: &BTreeSet<String>) -> Vec<String> {
  let mut problems = Vec::new();
  for name in direct {
    match config.reviewed.get(name) {
      None => problems.push(format!(
        "{name}: pinned to git without an entry in [workspace.metadata.git-pins.reviewed]"
      )),
      Some(v) if stable(v).is_none() => problems.push(format!("{name}: reviewed version `{v}` is not x.y.z")),
      Some(_) => {}
    }
  }
  for name in config.reviewed.keys().filter(|n| !direct.contains(*n)) {
    problems.push(format!(
      "{name}: no longer pinned to git, drop it from [workspace.metadata.git-pins.reviewed]"
    ));
  }
  problems
}

/// `x.y.z` without its build metadata; `None` for a pre-release.
fn stable(version: &str) -> Option<Version> {
  let version = version.split('+').next()?;
  let mut parts = version.split('.').map(|p| p.parse::<u64>().ok());
  let parsed = (parts.next()??, parts.next()??, parts.next()??);
  parts.next().is_none().then_some(parsed)
}

/// The newest stable, unyanked version in a crates.io sparse index file (one JSON object per line).
fn latest(index: &str) -> Result<String, String> {
  let mut newest: Option<(Version, String)> = None;
  for line in index.lines().filter(|l| !l.trim().is_empty()) {
    let release: Value = serde_json::from_str(line).map_err(|e| format!("invalid index line: {e}"))?;
    if release["yanked"].as_bool() == Some(true) {
      continue;
    }
    let Some(version) = release["vers"].as_str() else {
      continue;
    };
    if let Some(parsed) = stable(version)
      && newest.as_ref().is_none_or(|(v, _)| parsed > *v)
    {
      newest = Some((parsed, version.to_string()));
    }
  }
  newest
    .map(|(_, v)| v)
    .ok_or_else(|| "no stable release in the index".to_string())
}

/// The finding when the index has a release newer than `reviewed`.
pub fn release_problem(name: &str, reviewed: &str, index: &str) -> Result<Option<String>, String> {
  let newest = latest(index).map_err(|e| format!("{name}: {e}"))?;
  Ok((stable(&newest) > stable(reviewed)).then(|| {
    format!(
      "{name}: crates.io has {newest} (last reviewed {reviewed}); move the pin back to crates.io if it has our \
       changes, else set the reviewed version to {newest}"
    )
  }))
}

pub fn osv_query(packages: &BTreeSet<(String, String)>) -> Value {
  let queries: Vec<Value> = packages
    .iter()
    .map(|(name, version)| json!({"package": {"ecosystem": "crates.io", "name": name}, "version": version}))
    .collect();
  json!({ "queries": queries })
}

/// Findings in an OSV batch answer, which lists its results in the order of the queries.
pub fn advisory_problems(
  packages: &BTreeSet<(String, String)>,
  answer: &Value,
  ignored: &BTreeSet<String>,
  zbus_backport: bool,
) -> Result<Vec<String>, String> {
  let results = answer["results"].as_array().ok_or("OSV answered without results")?;
  if results.len() != packages.len() {
    return Err(format!("OSV answered {} of {} queries", results.len(), packages.len()));
  }
  let mut problems = Vec::new();
  for ((name, version), result) in packages.iter().zip(results) {
    for vuln in result["vulns"].as_array().into_iter().flatten() {
      let id = vuln["id"].as_str().ok_or("OSV listed an advisory without an id")?;
      let backported = zbus_backport && name == "zbus" && version == "5.19.0" && id == "RUSTSEC-2026-0724";
      if !backported && !ignored.contains(id) {
        problems.push(format!("{name} {version}: {id} (https://osv.dev/vulnerability/{id})"));
      }
    }
  }
  Ok(problems)
}

/// Path of a crate in the crates.io sparse index.
fn index_path(name: &str) -> String {
  let name = name.to_lowercase();
  match (name.len(), name.get(..1), name.get(..2), name.get(2..4)) {
    (1 | 2, ..) => format!("{}/{name}", name.len()),
    (3, Some(first), ..) => format!("3/{first}/{name}"),
    (_, _, Some(a), Some(b)) => format!("{a}/{b}/{name}"),
    _ => name,
  }
}

fn curl(url: &str, body: Option<&str>) -> Result<String, String> {
  let mut command = Command::new("curl");
  command.args(["-sSf", "--retry", "3", "--retry-all-errors", "--max-time", "60"]);
  if body.is_some() {
    command.args(["-H", "Content-Type: application/json", "--data-binary", "@-"]);
  }
  let mut child = command
    .arg(url)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .map_err(|e| format!("cannot run curl: {e}"))?;
  if let (Some(mut stdin), Some(body)) = (child.stdin.take(), body) {
    stdin
      .write_all(body.as_bytes())
      .map_err(|e| format!("cannot write to curl: {e}"))?;
  }
  let out = child.wait_with_output().map_err(|e| format!("curl: {e}"))?;
  if !out.status.success() {
    return Err(format!("{url}: {}", String::from_utf8_lossy(&out.stderr).trim()));
  }
  String::from_utf8(out.stdout).map_err(|e| format!("{url}: {e}"))
}

/// Every check, over the network. `metadata` holds one `cargo metadata` per lockfile, the root workspace first.
pub fn run(metadata: &[Value]) -> Result<Vec<String>, String> {
  let config = metadata.first().map(config).unwrap_or_default();
  let direct: BTreeSet<_> = metadata.iter().flat_map(direct).collect();
  let mut problems = config_problems(&config, &direct);
  for (name, reviewed) in config.reviewed.iter().filter(|(n, _)| direct.contains(*n)) {
    let index = curl(&format!("https://index.crates.io/{}", index_path(name)), None)?;
    problems.extend(release_problem(name, reviewed, &index)?);
  }
  let packages: BTreeSet<_> = metadata.iter().flat_map(from_git).collect();
  if !packages.is_empty() {
    let answer = curl(
      "https://api.osv.dev/v1/querybatch",
      Some(&osv_query(&packages).to_string()),
    )?;
    let answer = serde_json::from_str(&answer).map_err(|e| format!("OSV answered invalid JSON: {e}"))?;
    problems.extend(advisory_problems(
      &packages,
      &answer,
      &config.ignored_advisories,
      has_zbus_backport(metadata),
    )?);
  }
  Ok(problems)
}

#[cfg(test)]
mod tests {
  use super::*;

  const INDEX: &str = concat!(
    r#"{"name":"glyphon","vers":"0.9.0","yanked":false}"#,
    "\n",
    r#"{"name":"glyphon","vers":"0.12.0","yanked":false}"#,
    "\n",
    r#"{"name":"glyphon","vers":"0.11.1","yanked":false}"#,
    "\n",
    r#"{"name":"glyphon","vers":"0.13.0","yanked":true}"#,
    "\n",
    r#"{"name":"glyphon","vers":"0.14.0-rc.1","yanked":false}"#,
    "\n",
  );

  fn sample() -> Value {
    json!({
      "metadata": {"git-pins": {"reviewed": {"glyphon": "0.12.0"}, "ignored-advisories": ["GHSA-x"]}},
      "packages": [
        {"name": "app", "version": "0.1.0", "source": null, "dependencies": [
          {"name": "glyphon", "source": "git+https://example.com/glyphon?rev=1"},
          {"name": "serde", "source": "registry+https://github.com/rust-lang/crates.io-index"},
          {"name": "core", "source": null},
        ]},
        {"name": "glyphon", "version": "0.12.0", "source": "git+https://example.com/glyphon?rev=1#1",
          "dependencies": [{"name": "helper", "source": "git+https://example.com/helper"}]},
        {"name": "helper", "version": "1.0.0", "source": "git+https://example.com/helper#2", "dependencies": []},
        {"name": "serde", "version": "1.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index",
          "dependencies": []},
      ]
    })
  }

  #[test]
  fn direct_pins_and_all_git_crates() {
    let sample = sample();
    assert_eq!(direct(&sample), BTreeSet::from(["glyphon".to_string()]));
    let git: Vec<_> = from_git(&sample).into_iter().map(|(n, _)| n).collect();
    assert_eq!(git, ["glyphon", "helper"]);
    assert!(config_problems(&config(&sample), &direct(&sample)).is_empty());
  }

  #[test]
  fn config_must_match_the_pins() {
    let config = Config {
      reviewed: BTreeMap::from([("gone".into(), "1.0.0".into()), ("odd".into(), "latest".into())]),
      ..Config::default()
    };
    let problems = config_problems(&config, &BTreeSet::from(["new".to_string(), "odd".to_string()]));
    assert_eq!(problems.len(), 3, "{problems:?}");
    assert!(problems[0].starts_with("new: pinned to git without"));
    assert!(problems[1].starts_with("odd: reviewed version"));
    assert!(problems[2].starts_with("gone: no longer pinned"));
  }

  #[test]
  fn newer_release_is_found_once_until_reviewed() {
    let problem = release_problem("glyphon", "0.9.0", INDEX).unwrap().unwrap();
    assert!(problem.starts_with("glyphon: crates.io has 0.12.0"), "{problem}");
    assert_eq!(release_problem("glyphon", "0.12.0", INDEX).unwrap(), None);
    assert!(release_problem("glyphon", "0.12.0", "").is_err());
    assert!(release_problem("glyphon", "0.12.0", "<html>").is_err());
  }

  #[test]
  fn advisories_are_matched_to_their_crate() {
    let packages = from_git(&sample());
    let answer = json!({"results": [{}, {"vulns": [{"id": "GHSA-x"}, {"id": "RUSTSEC-1"}]}]});
    let ignored = config(&sample()).ignored_advisories;
    assert_eq!(
      advisory_problems(&packages, &answer, &ignored, false).unwrap(),
      ["helper 1.0.0: RUSTSEC-1 (https://osv.dev/vulnerability/RUSTSEC-1)"]
    );
    assert!(advisory_problems(&packages, &json!({"results": [{}]}), &ignored, false).is_err());
    assert!(advisory_problems(&packages, &json!({}), &ignored, false).is_err());
  }

  #[test]
  fn zbus_advisory_requires_the_exact_backport_source() {
    let source = format!("git+https://github.com/anweisen/zbus?rev={ZBUS_BACKPORT}#{ZBUS_BACKPORT}");
    let patched = json!({"packages": [{"name": "zbus", "version": "5.19.0", "source": source}]});
    let unpatched = json!({"packages": [{
      "name": "zbus", "version": "5.19.0", "source": "registry+https://github.com/rust-lang/crates.io-index"
    }]});
    let packages = from_git(&patched);
    let answer = json!({"results": [{"vulns": [{"id": "RUSTSEC-2026-0724"}, {"id": "RUSTSEC-new"}]}]});
    let run = |metadata: &[Value]| {
      advisory_problems(&packages, &answer, &BTreeSet::new(), has_zbus_backport(metadata)).unwrap()
    };
    assert_eq!(
      run(std::slice::from_ref(&patched)),
      ["zbus 5.19.0: RUSTSEC-new (https://osv.dev/vulnerability/RUSTSEC-new)"]
    );
    assert!(run(&[patched, unpatched])[0].contains("RUSTSEC-2026-0724"));
  }

  #[test]
  fn index_paths() {
    for (name, path) in [
      ("a", "1/a"),
      ("ab", "2/ab"),
      ("abc", "3/a/abc"),
      ("gpui", "gp/ui/gpui"),
      ("Glyphon", "gl/yp/glyphon"),
    ] {
      assert_eq!(index_path(name), path);
    }
  }
}
