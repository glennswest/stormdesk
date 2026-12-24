//! What we ship needs no library and no loader (ADR-0016): every program is static.

use anyhow::{Context, Result, bail, ensure};
use std::path::Path;

/// The target the packages are built for.
pub fn target() -> String {
    format!("{}-unknown-linux-musl", std::env::consts::ARCH)
}

/// Every program in `dir` with our name is static, and there is one.
pub fn check(dir: &Path) -> Result<()> {
    let mut programs = 0;
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        let ours = path.extension().is_none()
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("stormdesk-"));
        if !ours || !path.is_file() {
            continue;
        }
        let needs = needs(&std::fs::read(&path)?).with_context(|| path.display().to_string())?;
        ensure!(
            needs.is_empty(),
            "{} is not static: it needs {}",
            path.display(),
            needs.join(", ")
        );
        programs += 1;
    }
    ensure!(programs > 0, "no program in {}", dir.display());
    println!("check-static: {programs} programs in {}: ok", dir.display());
    Ok(())
}

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const DT_NEEDED: u64 = 1;
const DT_STRTAB: u64 = 5;

/// `N` bytes at `at`.
fn bytes<const N: usize>(data: &[u8], at: u64) -> Result<[u8; N]> {
    usize::try_from(at)
        .ok()
        .and_then(|at| data.get(at..)?.first_chunk().copied())
        .context("cut short")
}

fn u64_at(data: &[u8], at: u64) -> Result<u64> {
    bytes(data, at).map(u64::from_le_bytes)
}

/// The text at `at`, up to its NUL.
fn text(data: &[u8], at: u64) -> String {
    let rest = usize::try_from(at).ok().and_then(|at| data.get(at..));
    let text = rest.unwrap_or_default().split(|b| *b == 0).next();
    String::from_utf8_lossy(text.unwrap_or_default()).into_owned()
}

/// The loader and the libraries that a 64-bit little-endian ELF program asks for.
fn needs(data: &[u8]) -> Result<Vec<String>> {
    if !data.starts_with(b"\x7fELF\x02\x01") {
        bail!("not a 64-bit program");
    }
    let table = u64_at(data, 32)?;
    let size = u64::from(u16::from_le_bytes(bytes(data, 54)?));
    let count = u64::from(u16::from_le_bytes(bytes(data, 56)?));
    let mut found = Vec::new();
    let mut loads = Vec::new();
    let mut dynamic = None;
    for part in (0..count).map(|n| table + n * size) {
        let (offset, address) = (u64_at(data, part + 8)?, u64_at(data, part + 16)?);
        let length = u64_at(data, part + 32)?;
        match u32::from_le_bytes(bytes(data, part)?) {
            PT_LOAD => loads.push((address, offset, length)),
            PT_INTERP => found.push(text(data, offset)),
            PT_DYNAMIC => dynamic = Some((offset, length)),
            _ => {}
        }
    }
    let Some((start, length)) = dynamic else {
        return Ok(found);
    };
    let entries: Vec<(u64, u64)> = (0..length / 16)
        .map(|n| start + n * 16)
        .map(|at| Ok((u64_at(data, at)?, u64_at(data, at + 8)?)))
        .collect::<Result<_>>()?;
    let names = entries.iter().find(|(tag, _)| *tag == DT_STRTAB);
    let names = names.and_then(|(_, address)| {
        let (from, offset, _) = loads
            .iter()
            .find(|(from, _, length)| (*from..from + length).contains(address))?;
        Some(address - from + offset)
    });
    for (_, name) in entries.iter().filter(|(tag, _)| *tag == DT_NEEDED) {
        found.push(names.map_or_else(|| "a library".into(), |names| text(data, names + name)));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program whose parts are `parts`: type, content; its names are at address 0x1000.
    fn program(parts: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut data = b"\x7fELF\x02\x01".to_vec();
        data.resize(64, 0);
        data[32..40].copy_from_slice(&64u64.to_le_bytes());
        data[54..56].copy_from_slice(&56u16.to_le_bytes());
        data[56..58].copy_from_slice(&(parts.len() as u16).to_le_bytes());
        let mut at = 64 + 56 * parts.len() as u64;
        for (kind, content) in parts {
            data.extend(kind.to_le_bytes());
            data.extend([0; 4]);
            for word in [at, 0x1000, 0, content.len() as u64, 0, 0] {
                data.extend(word.to_le_bytes());
            }
            at += content.len() as u64;
        }
        data.extend(parts.iter().flat_map(|(_, content)| content));
        data
    }

    fn table(entries: &[(u64, u64)]) -> Vec<u8> {
        let words = entries.iter().flat_map(|(tag, value)| [*tag, *value]);
        words.flat_map(u64::to_le_bytes).collect()
    }

    #[test]
    fn a_static_program_needs_nothing() -> Result<()> {
        assert!(needs(&program(&[(PT_LOAD, vec![0; 8])]))?.is_empty());
        // One that can be loaded anywhere has a table too, without a library in it.
        let moved = program(&[(PT_DYNAMIC, table(&[(DT_STRTAB, 0x1000), (0, 0)]))]);
        assert!(needs(&moved)?.is_empty());
        Ok(())
    }

    #[test]
    fn a_loader_and_a_library_are_named() -> Result<()> {
        let p = program(&[
            (PT_LOAD, b"\0libm.so.6\0".to_vec()),
            (PT_INTERP, b"/lib/ld.so\0".to_vec()),
            (PT_DYNAMIC, table(&[(DT_NEEDED, 1), (DT_STRTAB, 0x1000)])),
        ]);
        assert_eq!(needs(&p)?, ["/lib/ld.so", "libm.so.6"]);
        Ok(())
    }

    #[test]
    fn what_is_no_program_is_an_error() {
        assert!(needs(b"#!/bin/sh\n").is_err());
        assert!(needs(b"\x7fELF\x02\x01").is_err());
    }
}
