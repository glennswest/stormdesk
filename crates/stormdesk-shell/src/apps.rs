//! The desktop entries the window list resolves app-ids with (WLIST-010): read from the XDG data
//! directories, the most important first ([`stormdesk_model::apps`]).

use std::path::Path;

use stormdesk_model::apps::{AppIndex, applications_dirs, desktop_file_id};
use tracing::debug;

/// Subdirectories of an `applications` directory are read this deep.
const MAX_DEPTH: usize = 4;

/// The locale the entries' names are read in: `LC_ALL`, `LC_MESSAGES`, then `LANG`, the first set.
fn locale() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
}

/// Read every desktop entry in the XDG data directories the environment names.
pub fn load() -> AppIndex {
    let env = |k: &str| std::env::var(k).ok();
    let dirs = applications_dirs(
        env("XDG_DATA_HOME").as_deref(),
        env("HOME").as_deref(),
        env("XDG_DATA_DIRS").as_deref(),
    );
    let locale = locale();
    let mut index = AppIndex::new();
    for dir in &dirs {
        read_dir(&mut index, dir, dir, locale.as_deref(), 0);
    }
    debug!(entries = index.len(), "desktop entries read");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_entries_and_subdirectories_in_order() {
        let root = std::env::temp_dir().join(format!("sd-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (user, system) = (root.join("user"), root.join("system"));
        std::fs::create_dir_all(user.join("vendor")).unwrap();
        std::fs::create_dir_all(&system).unwrap();
        let entry =
            |name: &str| format!("[Desktop Entry]\nType=Application\nName={name}\nExec=x\n");
        std::fs::write(user.join("editor.desktop"), entry("Mine")).unwrap();
        std::fs::write(user.join("vendor/tool.desktop"), entry("Tool")).unwrap();
        std::fs::write(user.join("notes.txt"), "not an entry").unwrap();
        std::fs::write(system.join("editor.desktop"), entry("System")).unwrap();
        let mut index = AppIndex::new();
        read_dir(&mut index, &user, &user, None, 0);
        read_dir(&mut index, &system, &system, None, 0);
        assert_eq!(index.resolve("editor", "").name, "Mine");
        assert_eq!(index.resolve("vendor-tool", "").name, "Tool");
        assert_eq!(index.len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
