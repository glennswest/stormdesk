//! The font. The initramfs has one file, and it is read whole: files are gone once the root
//! directory changes.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use fontique::{Blob, Collection, CollectionOptions, GenericFamily};

const FONTS: &str = "/usr/share/fonts";

/// The theme's font, else any other there is.
pub fn load() -> Result<Collection> {
    let mut files = Vec::new();
    find(Path::new(FONTS), 4, &mut files);
    let path = files
        .iter()
        .min_by_key(|p| rank(p))
        .with_context(|| format!("no font in {FONTS}"))?;
    let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let mut fonts = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    let families: Vec<_> = fonts
        .register_fonts(Blob::from(data), None)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    ensure!(!families.is_empty(), "{} is not a font", path.display());
    for generic in [GenericFamily::SansSerif, GenericFamily::SystemUi] {
        fonts.set_generic_families(generic, families.iter().copied());
    }
    Ok(fonts)
}

/// Font files in `dir`, down to `depth` directories.
fn find(dir: &Path, depth: u8, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth > 0 {
                find(&path, depth - 1, files);
            }
        } else if path.extension().is_some_and(|e| e == "ttf" || e == "otf") {
            files.push(path);
        }
    }
}

/// Lower is better.
fn rank(path: &Path) -> (usize, PathBuf) {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let known = ["Inter[", "Inter-Regular", "NotoSans[", "NotoSans-Regular"];
    let rank = known.iter().position(|k| name.starts_with(k));
    (rank.unwrap_or(known.len()), path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_themes_font_first() {
        let mut files = [
            "a/Aaa.ttf",
            "n/NotoSans-Italic[wght].ttf",
            "n/NotoSans[wght].ttf",
        ]
        .map(PathBuf::from);
        files.sort_by_key(|p| rank(p));
        assert_eq!(files[0], Path::new("n/NotoSans[wght].ttf"));
        assert_eq!(files[1], Path::new("a/Aaa.ttf"));
    }
}
