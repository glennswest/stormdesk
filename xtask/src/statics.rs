//! What we ship is linked with stormrt, the C library in Rust (ADR-0017): static programs without C.

use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The target the packages are built for. stormrt takes the C library's place on it.
pub fn target() -> String {
    format!("{}-unknown-linux-gnu", std::env::consts::ARCH)
}

/// stormrt's directory, built if it is not there yet.
pub fn stormrt(root: &Path) -> Result<PathBuf> {
    let out = Command::new(root.join("scripts/stormrt.sh"))
        .stderr(Stdio::inherit())
        .output()
        .context("scripts/stormrt.sh")?;
    ensure!(out.status.success(), "scripts/stormrt.sh failed");
    Ok(String::from_utf8(out.stdout)?.trim().into())
}

/// The arguments for cargo that build with it.
pub fn arguments(stormrt: &Path) -> [String; 4] {
    let config = stormrt.join("config.toml").display().to_string();
    ["--config".into(), config, "--target".into(), target()]
}

/// Every program in `dir` with our name was linked so, and there is one. stormrt's linker has
/// refused any object that is not Rust's; this is about the finished files.
pub fn check(root: &Path, dir: &Path) -> Result<()> {
    let mut programs = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        let ours = path.extension().is_none()
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("stormdesk-"));
        if ours && path.is_file() {
            programs.push(path);
        }
    }
    ensure!(!programs.is_empty(), "no program in {}", dir.display());
    let status = Command::new(stormrt(root)?.join("bin/stormrt-ld"))
        .arg("check")
        .args(&programs)
        .status()
        .context("stormrt-ld")?;
    ensure!(status.success(), "a program is not one of stormrt");
    println!(
        "check-static: {} programs in {}: ok",
        programs.len(),
        dir.display()
    );
    Ok(())
}
