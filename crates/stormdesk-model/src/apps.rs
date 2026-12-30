//! WLIST-010: an application's name, icon and command, resolved from its app-id.
//!
//! The desktop entries come from the XDG data directories (Desktop Entry Specification, "Desktop
//! File ID"): `$XDG_DATA_HOME/applications` first, then each of `$XDG_DATA_DIRS`. The caller reads
//! the files ([`applications_dirs`] says where, [`desktop_file_id`] names each one) and hands
//! their text to [`AppIndex::insert`] in that order, so the first directory that has an ID wins,
//! as the specification orders them.
//!
//! An app-id is matched to an entry by, in order: its desktop-file ID (`<app-id>.desktop`), the
//! same ignoring case, the entry's `StartupWMClass`, the last dot-separated part of the ID (a
//! reverse-DNS ID whose app-id is the short name), and the program `Exec` runs. An app-id that
//! matches none gets the generic icon and the window's title.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use crate::desktop_entry::DesktopEntry;

/// The icon an app-id with no desktop entry gets: the Icon Naming Specification's generic
/// application icon, which the stormdesk icon theme has (THEME-005).
pub const GENERIC_ICON: &str = "application-x-executable";

/// What the window list shows for an app-id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    /// The entry's (localized) name, or the window title for an unknown app-id.
    pub name: String,
    /// An icon name (or an absolute path, as `Icon` allows).
    pub icon: String,
    /// The command line that starts a new instance, from `Exec` (WLIST-004).
    pub command: Option<Vec<String>>,
    /// The desktop-file ID of the entry, if one matched.
    pub entry: Option<String>,
}

/// The XDG directories that hold desktop entries, most important first: `$XDG_DATA_HOME` (or
/// `$HOME/.local/share`) then each of `$XDG_DATA_DIRS` (or `/usr/local/share:/usr/share`), each
/// with `applications` appended. Relative paths are ignored, as the Base Directory Specification
/// says.
pub fn applications_dirs(
    data_home: Option<&str>,
    home: Option<&str>,
    data_dirs: Option<&str>,
) -> Vec<PathBuf> {
    let absolute = |s: &str| Some(PathBuf::from(s)).filter(|p| p.is_absolute());
    let home_dir = data_home
        .filter(|s| !s.is_empty())
        .and_then(absolute)
        .or_else(|| home.and_then(absolute).map(|h| h.join(".local/share")));
    let dirs = data_dirs
        .filter(|s| !s.is_empty())
        .unwrap_or("/usr/local/share:/usr/share");
    home_dir
        .into_iter()
        .chain(dirs.split(':').filter_map(absolute))
        .map(|d| d.join("applications"))
        .collect()
}

/// The desktop-file ID of the entry at `relative` (its path under an `applications` directory):
/// the path with `/` turned into `-`, e.g. `vendor/editor.desktop` is `vendor-editor.desktop`.
/// `None` for anything that is not a `.desktop` file below the directory.
pub fn desktop_file_id(relative: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for c in relative.components() {
        match c {
            Component::Normal(p) => parts.push(p.to_str()?),
            _ => return None,
        }
    }
    let id = parts.join("-");
    id.ends_with(".desktop").then_some(id)
}

/// The desktop entries by desktop-file ID, as read from the data directories in order.
#[derive(Debug, Default, Clone)]
pub struct AppIndex {
    /// `None` marks an ID a more important directory hid (`Hidden=true`).
    entries: HashMap<String, Option<DesktopEntry>>,
    /// IDs in the order they were found, so matches that are not by ID are stable.
    order: Vec<String>,
}

impl AppIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add the entry `id` with the text `text`, read for `locale`. An ID already present (from a
    /// more important directory) is kept; an entry with `Hidden=true` hides the ID from every
    /// directory after it. Text that is not an application entry is skipped.
    pub fn insert(&mut self, id: &str, text: &str, locale: Option<&str>) {
        if self.entries.contains_key(id) {
            return;
        }
        let Ok(entry) = DesktopEntry::parse(id, text, locale) else {
            return;
        };
        let entry = (!entry.hidden).then_some(entry);
        self.entries.insert(id.to_string(), entry);
        self.order.push(id.to_string());
    }

    /// How many entries are known (hidden ones not counted).
    pub fn len(&self) -> usize {
        self.entries.values().filter(|e| e.is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every entry that is not hidden, in the order they were found.
    pub fn visible(&self) -> impl Iterator<Item = &DesktopEntry> {
        self.order
            .iter()
            .filter_map(|id| self.entries.get(id).and_then(Option::as_ref))
    }

    /// The entry with this desktop-file ID.
    pub fn by_id(&self, id: &str) -> Option<&DesktopEntry> {
        self.entries.get(id).and_then(Option::as_ref)
    }

    /// The entry for `app_id`, matched as the module docs say.
    pub fn entry_for(&self, app_id: &str) -> Option<&DesktopEntry> {
        if app_id.is_empty() {
            return None;
        }
        let want = format!("{app_id}.desktop");
        if let Some(e) = self.entries.get(&want) {
            // An exact ID that is hidden is not looked for under another name.
            return e.as_ref();
        }
        let lower = app_id.to_lowercase();
        let stem = |e: &DesktopEntry| -> String {
            e.id.strip_suffix(".desktop")
                .unwrap_or(&e.id)
                .to_lowercase()
        };
        let rules: [&dyn Fn(&DesktopEntry) -> bool; 4] = [
            &|e| stem(e) == lower,
            &|e| {
                e.startup_wm_class
                    .as_deref()
                    .is_some_and(|c| c.to_lowercase() == lower)
            },
            &|e| stem(e).rsplit('.').next() == Some(lower.as_str()),
            &|e| e.exec_basename().is_some_and(|b| b.to_lowercase() == lower),
        ];
        rules
            .iter()
            .find_map(|rule| self.visible().find(|e| rule(e)))
    }

    /// WLIST-010: the name, icon and command for a window of `app_id` titled `title`.
    pub fn resolve(&self, app_id: &str, title: &str) -> AppInfo {
        match self.entry_for(app_id) {
            Some(e) => AppInfo {
                name: e.name.clone(),
                icon: e
                    .icon
                    .clone()
                    .filter(|i| !i.is_empty())
                    .unwrap_or_else(|| GENERIC_ICON.to_string()),
                command: e.command(),
                entry: Some(e.id.clone()),
            },
            None => AppInfo {
                name: if title.is_empty() {
                    app_id.to_string()
                } else {
                    title.to_string()
                },
                icon: GENERIC_ICON.to_string(),
                command: None,
                entry: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, extra: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName={name}\n{extra}")
    }

    fn index() -> AppIndex {
        let mut ix = AppIndex::new();
        ix.insert(
            "org.example.Editor.desktop",
            &entry(
                "Text Editor",
                "Name[de]=Texteditor\nIcon=text-editor\nExec=editor %F\n",
            ),
            Some("de_DE.UTF-8"),
        );
        ix.insert(
            "terminal.desktop",
            &entry(
                "Terminal",
                "Icon=utilities-terminal\nExec=/usr/bin/term\nStartupWMClass=TermWin\n",
            ),
            None,
        );
        ix.insert(
            "vendor-viewer.desktop",
            &entry("Viewer", "Exec=\"/opt/view er/bin/viewer\" --new\n"),
            None,
        );
        ix
    }

    #[test]
    fn wlist_010_known_app_ids_get_name_icon_and_command() {
        let ix = index();
        let info = ix.resolve("org.example.Editor", "notes.md");
        assert_eq!(info.name, "Texteditor");
        assert_eq!(info.icon, "text-editor");
        assert_eq!(info.command, Some(vec!["editor".to_string()]));
        assert_eq!(info.entry.as_deref(), Some("org.example.Editor.desktop"));
    }

    #[test]
    fn wlist_010_matching_rules() {
        let ix = index();
        let id = |app: &str| ix.entry_for(app).map(|e| e.id.as_str());
        assert_eq!(id("ORG.EXAMPLE.EDITOR"), Some("org.example.Editor.desktop"));
        assert_eq!(id("termwin"), Some("terminal.desktop"), "StartupWMClass");
        assert_eq!(
            id("editor"),
            Some("org.example.Editor.desktop"),
            "last part"
        );
        assert_eq!(id("term"), Some("terminal.desktop"), "Exec program");
        assert_eq!(id("viewer"), Some("vendor-viewer.desktop"));
        assert_eq!(id("nothing"), None);
        assert_eq!(id(""), None);
    }

    #[test]
    fn wlist_010_unknown_app_ids_get_generic_icon_and_title() {
        let ix = index();
        let info = ix.resolve("com.unknown.App", "Unsaved document");
        assert_eq!(info.name, "Unsaved document");
        assert_eq!(info.icon, GENERIC_ICON);
        assert_eq!(info.command, None);
        assert_eq!(info.entry, None);
        // No title: the app-id is all there is.
        assert_eq!(ix.resolve("com.unknown.App", "").name, "com.unknown.App");
    }

    #[test]
    fn earlier_directories_win_and_hidden_hides() {
        let mut ix = AppIndex::new();
        ix.insert("a.desktop", &entry("User A", ""), None);
        ix.insert("a.desktop", &entry("System A", ""), None);
        ix.insert("b.desktop", &entry("B", "Hidden=true\n"), None);
        ix.insert("b.desktop", &entry("System B", "Exec=b\n"), None);
        assert_eq!(ix.resolve("a", "").name, "User A");
        // The user hid b: it is unknown, not the system's entry.
        assert_eq!(ix.resolve("b", "B window").name, "B window");
        assert_eq!(ix.len(), 1);
        // Not an application entry: skipped.
        ix.insert("c.desktop", "[Desktop Entry]\nType=Link\nName=c\n", None);
        assert_eq!(ix.len(), 1);
    }

    #[test]
    fn no_icon_means_the_generic_one() {
        let ix = index();
        assert_eq!(ix.resolve("viewer", "").icon, GENERIC_ICON);
    }

    #[test]
    fn desktop_file_ids() {
        assert_eq!(
            desktop_file_id(Path::new("vendor/editor.desktop")).as_deref(),
            Some("vendor-editor.desktop")
        );
        assert_eq!(
            desktop_file_id(Path::new("editor.desktop")).as_deref(),
            Some("editor.desktop")
        );
        assert_eq!(desktop_file_id(Path::new("editor.txt")), None);
        assert_eq!(desktop_file_id(Path::new("../editor.desktop")), None);
        assert_eq!(desktop_file_id(Path::new("/abs/editor.desktop")), None);
    }

    #[test]
    fn data_dirs_in_order() {
        let dirs = applications_dirs(Some("/home/u/data"), Some("/home/u"), Some("/a:rel:/b"));
        assert_eq!(
            dirs,
            [
                PathBuf::from("/home/u/data/applications"),
                PathBuf::from("/a/applications"),
                PathBuf::from("/b/applications"),
            ]
        );
        let dirs = applications_dirs(None, Some("/home/u"), None);
        assert_eq!(
            dirs,
            [
                PathBuf::from("/home/u/.local/share/applications"),
                PathBuf::from("/usr/local/share/applications"),
                PathBuf::from("/usr/share/applications"),
            ]
        );
    }
}
