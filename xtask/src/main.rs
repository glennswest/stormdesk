//! Dev tasks: `cargo xtask <ci|check-names|check-colours|run-nested>`.

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().map(Path::to_path_buf).unwrap_or_default()
}

fn cargo(args: &[&str]) -> Result<()> {
    let st = Command::new(env!("CARGO")).args(args).current_dir(root()).status()?;
    if !st.success() {
        bail!("cargo {} failed", args.join(" "));
    }
    Ok(())
}

fn text_files() -> impl Iterator<Item = PathBuf> {
    walkdir::WalkDir::new(root())
        .into_iter()
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !(n == "target" || n == ".git")
        })
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| {
            p.file_name().is_none_or(|n| n != "name-denylist.sha256" && n != "Cargo.lock")
        })
}

/// ADR-0005: fail if any word in the tree hashes to a denylisted name.
fn check_names() -> Result<()> {
    let list = std::fs::read_to_string(root().join("scripts/name-denylist.sha256"))
        .context("read denylist")?;
    let deny: HashSet<&str> =
        list.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    let mut hits = 0;
    for path in text_files() {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for (n, line) in text.lines().enumerate() {
            for word in line.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
                let h = Sha256::digest(word.to_lowercase().as_bytes());
                let hex: String = h.iter().map(|b| format!("{b:02x}")).collect();
                if deny.contains(hex.as_str()) {
                    println!("{}:{}: denylisted name", path.display(), n + 1);
                    hits += 1;
                }
            }
        }
    }
    if hits > 0 {
        bail!("{hits} denylisted name(s) found (ADR-0005)");
    }
    println!("check-names: ok");
    Ok(())
}

/// THEME-003: no literal colours in .slint files (tokens only).
fn check_colours() -> Result<()> {
    let mut hits = 0;
    for path in text_files().filter(|p| p.extension().is_some_and(|e| e == "slint")) {
        let text = std::fs::read_to_string(&path)?;
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            if code.contains('#') || code.contains("rgb(") || code.contains("rgba(") {
                println!("{}:{}: literal colour", path.display(), n + 1);
                hits += 1;
            }
        }
    }
    if hits > 0 {
        bail!("{hits} literal colour(s) in .slint files (THEME-003)");
    }
    println!("check-colours: ok");
    Ok(())
}

fn main() -> Result<()> {
    let task = std::env::args().nth(1).unwrap_or_default();
    match task.as_str() {
        "ci" => {
            cargo(&["fmt", "--all", "--check"])?;
            cargo(&["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"])?;
            cargo(&["test", "--workspace"])?;
            check_names()?;
            check_colours()?;
            if Command::new("cargo-deny").arg("--version").output().is_ok() {
                cargo(&["deny", "check"])?;
            } else {
                println!("cargo-deny not installed; skipping (CI installs it)");
            }
            Ok(())
        }
        "check-names" => check_names(),
        "check-colours" => check_colours(),
        "run-nested" => {
            // E1: the compositor starts the shell itself; until then run the shell demo directly.
            cargo(&["run", "-p", "stormdesk-shell", "--", "--demo"])
        }
        _ => {
            eprintln!("usage: cargo xtask <ci|check-names|check-colours|run-nested>");
            std::process::exit(2);
        }
    }
}
