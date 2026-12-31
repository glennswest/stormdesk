//! THEME-005: stormdesk's own icon theme, `assets/icons/stormdesk`, following the Icon Theme
//! Specification: `index.theme` names the theme, inherits `hicolor`, and lists its directories,
//! each with its size, type and context; the icons are SVGs drawn in the light palette's colours.
//! `cargo xtask check-icons` (part of `ci`) checks all of it, and `cargo xtask icon-sheet <png>`
//! draws every icon on one sheet to look at.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// The theme's directory.
fn dir(root: &Path) -> PathBuf {
    root.join("assets/icons/stormdesk")
}

/// Icons the desktop's own windows and notifications name, which the theme must have.
const REQUIRED: [&str; 24] = [
    "window-close",
    "window-maximize",
    "window-minimize",
    "window-restore",
    "dialog-information",
    "dialog-warning",
    "dialog-error",
    "preferences-desktop-display",
    // The page Date & Time in stormsettings (SET-017).
    "preferences-system-time",
    // The application menu's (MENU-002): what its categories and ways to leave show.
    "preferences-desktop",
    "applications-all",
    "applications-accessories",
    "applications-development",
    "applications-education",
    "applications-games",
    "applications-graphics",
    "applications-internet",
    "applications-multimedia",
    "applications-office",
    "applications-other",
    "applications-science",
    "applications-system",
    "system-log-out",
    "system-shutdown",
];

/// The sections of an `index.theme`, each a map of its keys.
fn sections(text: &str) -> Result<BTreeMap<String, BTreeMap<String, String>>> {
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            out.entry(name.to_owned()).or_default();
            current = Some(name.to_owned());
        } else if let (Some((k, v)), Some(section)) = (line.split_once('='), &current) {
            out.entry(section.clone())
                .or_default()
                .insert(k.trim().to_owned(), v.trim().to_owned());
        } else {
            bail!("index.theme line {}: {line:?}", n + 1);
        }
    }
    Ok(out)
}

/// The colours a theme icon may use: the light palette's.
fn palette_colours() -> HashSet<String> {
    let p = stormdesk_theme::LIGHT;
    let mut c: HashSet<String> = p.surface.iter().map(|c| c.to_hex()).collect();
    for x in [
        p.text_primary,
        p.text_secondary,
        p.text_disabled,
        p.accent,
        p.accent_text,
        p.success,
        p.warning,
        p.error,
    ] {
        c.insert(x.to_hex());
    }
    c
}

/// The `#rrggbb` colours in an SVG's text.
fn colours_in(svg: &str) -> Vec<String> {
    let b = svg.as_bytes();
    (0..b.len())
        .filter(|&i| {
            b[i] == b'#'
                && b.get(i + 1..i + 7)
                    .is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit))
        })
        .map(|i| svg[i..i + 7].to_ascii_lowercase())
        .collect()
}

/// Every icon: its name, file and parsed picture.
fn icons(root: &Path) -> Result<Vec<(String, PathBuf, resvg::usvg::Tree)>> {
    let dir = dir(root);
    let index = std::fs::read_to_string(dir.join("index.theme")).context("index.theme")?;
    let sections = sections(&index)?;
    let mut problems = Vec::new();
    let head = sections
        .get("Icon Theme")
        .context("index.theme has no [Icon Theme]")?;
    for key in ["Name", "Comment", "Directories"] {
        if !head.contains_key(key) {
            problems.push(format!("[Icon Theme] has no {key}"));
        }
    }
    if head.get("Inherits").map(String::as_str) != Some("hicolor") {
        problems.push("[Icon Theme] must inherit hicolor".to_owned());
    }
    let dirs: Vec<&str> = head
        .get("Directories")
        .map(|d| {
            d.split(',')
                .map(str::trim)
                .filter(|d| !d.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let allowed = palette_colours();
    let mut found = Vec::new();
    for d in &dirs {
        let Some(section) = sections.get(*d) else {
            problems.push(format!("{d}: listed with no section"));
            continue;
        };
        if !section
            .get("Size")
            .is_some_and(|s| s.parse::<u32>().is_ok())
        {
            problems.push(format!("{d}: no Size"));
        }
        if !matches!(
            section.get("Type").map(String::as_str),
            Some("Fixed" | "Scalable" | "Threshold")
        ) {
            problems.push(format!("{d}: Type must be Fixed, Scalable or Threshold"));
        }
        if !section.contains_key("Context") {
            problems.push(format!("{d}: no Context"));
        }
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir.join(d))
            .with_context(|| format!("{d}: listed but missing"))?
            .map(|e| e.map(|e| e.path()))
            .collect::<std::io::Result<_>>()?;
        entries.sort();
        for path in entries {
            let name = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if path.extension().is_none_or(|e| e != "svg") {
                problems.push(format!("{}: not an SVG", path.display()));
                continue;
            }
            let text = std::fs::read_to_string(&path)?;
            for c in colours_in(&text) {
                if !allowed.contains(&c) {
                    problems.push(format!("{d}/{name}: colour {c} is not the palette's"));
                }
            }
            match resvg::usvg::Tree::from_str(&text, &resvg::usvg::Options::default()) {
                Ok(tree) => found.push((name, path, tree)),
                Err(e) => problems.push(format!("{d}/{name}: {e}")),
            }
        }
    }
    // Nothing outside the listed directories, but the index and the cursors.
    for entry in walkdir::WalkDir::new(&dir) {
        let entry = entry?;
        let rel = entry.path().strip_prefix(&dir)?;
        let top = rel
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned());
        let listed = dirs
            .iter()
            .any(|d| rel.starts_with(d) || Path::new(d).starts_with(rel));
        if entry.file_type().is_file()
            && rel != Path::new("index.theme")
            && top.as_deref() != Some("cursors")
            && !listed
        {
            problems.push(format!("{}: outside the listed directories", rel.display()));
        }
    }
    for name in REQUIRED {
        if !found.iter().any(|(n, _, _)| n == name) {
            problems.push(format!("{name}: missing"));
        }
    }
    if !problems.is_empty() {
        bail!("icon theme:\n  {}", problems.join("\n  "));
    }
    Ok(found)
}

/// `cargo xtask check-icons`.
pub fn check(root: &Path) -> Result<()> {
    let found = icons(root)?;
    println!("icons: {} checked", found.len());
    Ok(())
}

/// Every icon at 48 px on a light sheet, in rows of 10, as PNG bytes.
pub fn sheet(root: &Path) -> Result<Vec<u8>> {
    const CELL: u32 = 64;
    const ICON: f32 = 48.0;
    let found = icons(root)?;
    let rows = found.len().div_ceil(10) as u32;
    let mut pixmap =
        resvg::tiny_skia::Pixmap::new(10 * CELL, rows.max(1) * CELL).context("sheet size")?;
    let bg = stormdesk_theme::LIGHT.surface[0];
    pixmap.fill(resvg::tiny_skia::Color::from_rgba8(bg.0, bg.1, bg.2, 255));
    for (i, (_, _, tree)) in found.iter().enumerate() {
        let (x, y) = ((i % 10) as u32 * CELL + 8, (i / 10) as u32 * CELL + 8);
        let s = ICON / tree.size().width();
        let t = resvg::tiny_skia::Transform::from_row(s, 0.0, 0.0, s, x as f32, y as f32);
        resvg::render(tree, t, &mut pixmap.as_mut());
    }
    pixmap.encode_png().context("encoding the sheet")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_checks_and_draws() {
        let root = crate::root();
        check(&root).unwrap();
        let png = sheet(&root).unwrap();
        assert_eq!(&png[1..4], b"PNG");
    }

    #[test]
    fn colours_are_found() {
        assert_eq!(
            colours_in(r##"<path fill="#2A6F62" stroke="#1c1c1a"/><x y="#12"/>"##),
            ["#2a6f62", "#1c1c1a"]
        );
    }

    #[test]
    fn index_sections() {
        let s = sections("[Icon Theme]\nName=x\n\n[a/b]\nSize=16\n").unwrap();
        assert_eq!(s["Icon Theme"]["Name"], "x");
        assert_eq!(s["a/b"]["Size"], "16");
        assert!(sections("Name=x\n").is_err());
    }
}
