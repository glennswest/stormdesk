//! The desktop entries, read from the XDG data directories, the most important first
//! ([`stormdesk_model::apps`]).

use std::path::{Path, PathBuf};

use stormdesk_model::apps::{AppIndex, applications_dirs, desktop_file_id};

/// Subdirectories of an `applications` directory are read this deep.
pub const MAX_DEPTH: usize = 4;

/// The locale the entries' names are read in: `LC_ALL`, `LC_MESSAGES`, then `LANG`, the first set.
fn locale() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
}

/// The directories of desktop entries the environment names.
pub fn dirs() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var(k).ok();
    applications_dirs(
        env("XDG_DATA_HOME").as_deref(),
        env("HOME").as_deref(),
        env("XDG_DATA_DIRS").as_deref(),
    )
}

/// Read every desktop entry in `dirs`, the most important first.
pub fn load(dirs: &[PathBuf]) -> AppIndex {
    let locale = locale();
    let mut index = AppIndex::new();
    for dir in dirs {
        read_dir(&mut index, dir, dir, locale.as_deref(), 0);
    }
    index
}

/// Add the entries under `dir` (below `base`, an `applications` directory) to `index`.
pub fn read_dir(index: &mut AppIndex, base: &Path, dir: &Path, locale: Option<&str>, depth: usize) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = read.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            if depth < MAX_DEPTH {
                read_dir(index, base, &path, locale, depth + 1);
            }
            continue;
        }
        let Some(id) = path.strip_prefix(base).ok().and_then(desktop_file_id) else {
            continue;
        };
        if let Ok(text) = std::fs::read_to_string(&path) {
            index.insert(&id, &text, locale);
        }
    }
}
