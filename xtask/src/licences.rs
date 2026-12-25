//! The licences of what stormdesk links (ADR-0002, ADR-0008), for its About views:
//! `cargo xtask licences` writes `crates/stormdesk-theme/third-party.txt`, and
//! `cargo xtask check-licences` (part of `ci`) fails when the dependencies changed since.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

const FILE: &str = "crates/stormdesk-theme/third-party.txt";
const HEADER: &str = "# Written by `cargo xtask licences`: name, version and licence of every crate \
                      stormdesk links.\n";

fn metadata(root: &Path, manifest: &Path) -> Result<Value> {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--format-version", "1"])
        .arg("--manifest-path")
        .arg(manifest)
        .args(["--filter-platform", "x86_64-unknown-linux-gnu"])
        .current_dir(root)
        .output()
        .context("cargo metadata")?;
    ensure!(
        out.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// One line per crate from outside the workspace that a program of ours links: reached through
/// normal dependencies, not through build scripts or tests.
fn list(metadata: &Value) -> Result<BTreeSet<String>> {
    let array = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let packages: HashMap<String, Value> = array(&metadata["packages"])
        .into_iter()
        .map(|p| (text(&p["id"]), p))
        .collect();
    let nodes: HashMap<String, Value> = array(&metadata["resolve"]["nodes"])
        .into_iter()
        .map(|n| (text(&n["id"]), n))
        .collect();
    let members: HashSet<String> = array(&metadata["workspace_members"])
        .iter()
        .map(text)
        .collect();
    let mut todo: Vec<String> = members
        .iter()
        .filter(|m| packages.get(*m).is_some_and(|p| p["name"] != "xtask"))
        .cloned()
        .collect();
    let mut seen: HashSet<String> = todo.iter().cloned().collect();
    let mut lines = BTreeSet::new();
    while let Some(id) = todo.pop() {
        if !members.contains(&id) {
            let p = packages
                .get(&id)
                .with_context(|| format!("no package {id}"))?;
            let (name, version) = (text(&p["name"]), text(&p["version"]));
            let licence = match p["license"].as_str() {
                // Ours, whose licence is in its repository.
                None if name == "stormrt" => "MIT",
                stated => stated.with_context(|| format!("{name} {version} states no licence"))?,
            };
            // Slint offers a choice; this is ours (ADR-0002).
            let licence = if licence.contains(crate::SLINT_LICENCE) {
                crate::SLINT_LICENCE
            } else {
                licence
            };
            lines.insert(format!("{name}\t{version}\t{licence}"));
        }
        for d in nodes
            .get(&id)
            .map(|n| array(&n["deps"]))
            .unwrap_or_default()
        {
            let normal = array(&d["dep_kinds"]).iter().any(|k| k["kind"].is_null());
            let dep = text(&d["pkg"]);
            if normal && seen.insert(dep.clone()) {
                todo.push(dep);
            }
        }
    }
    Ok(lines)
}

/// The file: what our programs link, and what stormrt does, which is in each of them (ADR-0017).
fn text(root: &Path) -> Result<String> {
    let mut lines = list(&metadata(root, &root.join("Cargo.toml"))?)?;
    let mut stormrt = crate::statics::stormrt(root)?.into_os_string();
    stormrt.push(".src/rt/Cargo.toml");
    lines.append(&mut list(&metadata(root, Path::new(&stormrt))?)?);
    let lines: String = lines.iter().map(|l| format!("{l}\n")).collect();
    Ok(format!("{HEADER}{lines}"))
}

pub fn write(root: &Path) -> Result<()> {
    std::fs::write(root.join(FILE), text(root)?).context(FILE)
}

pub fn check(root: &Path) -> Result<()> {
    if std::fs::read_to_string(root.join(FILE)).context(FILE)? != text(root)? {
        bail!("{FILE} does not match the dependencies: run `cargo xtask licences`");
    }
    println!("check-licences: ok");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_linked_is_listed() -> Result<()> {
        let package = |id: &str, licence: &str| serde_json::json!({"id": id, "name": id, "version": "1.0.0", "license": licence});
        let dep =
            |id: &str, kind: Value| serde_json::json!({"pkg": id, "dep_kinds": [{"kind": kind}]});
        let m = serde_json::json!({
            "packages": [
                package("app", "MIT"), package("xtask", "MIT"), package("used", "MIT"),
                package("slint", "GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0"),
                package("builder", "MIT"), package("tool", "MIT"),
            ],
            "workspace_members": ["app", "xtask"],
            "resolve": {"nodes": [
                {"id": "app", "deps": [dep("used", Value::Null), dep("builder", "build".into())]},
                {"id": "used", "deps": [dep("slint", Value::Null)]},
                {"id": "xtask", "deps": [dep("tool", Value::Null)]},
            ]},
        });
        let lines: Vec<String> = list(&m)?.into_iter().collect();
        assert_eq!(
            lines,
            [
                "slint\t1.0.0\tLicenseRef-Slint-Royalty-free-2.0",
                "used\t1.0.0\tMIT"
            ]
        );
        Ok(())
    }
}
