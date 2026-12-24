//! THEME-005: where the picture of an icon name is, by the Icon Theme Specification: our own theme
//! first, then `hicolor`, which applications install theirs in, then the loose files beside the
//! themes and in `/usr/share/pixmaps`.
//!
//! Within a theme a directory made for the size wins. Where there is none, a larger picture comes
//! before a smaller one: it is shrunk well, while a smaller one can only be blown up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::apps::applications_dirs;

/// The themes, in the order they are searched.
const THEMES: [&str; 2] = ["stormdesk", "hicolor"];

/// The kinds of picture that can be shown.
const KINDS: [&str; 2] = ["svg", "png"];

/// The directories icon themes are in, most important first.
pub fn icon_dirs(
    data_home: Option<&str>,
    home: Option<&str>,
    data_dirs: Option<&str>,
) -> Vec<PathBuf> {
    let own = home.map(|h| Path::new(h).join(".icons"));
    own.into_iter()
        .filter(|p| p.is_absolute())
        .chain(
            applications_dirs(data_home, home, data_dirs)
                .iter()
                .map(|d| d.with_file_name("icons")),
        )
        .chain([PathBuf::from("/usr/share/pixmaps")])
        .collect()
}

/// A directory of a theme and the sizes its icons are for, in pixels.
#[derive(Debug, PartialEq, Eq)]
struct SizedDir {
    path: String,
    size: u32,
    min: u32,
    max: u32,
}

impl SizedDir {
    /// Less is better, for icons `wanted` pixels large.
    fn rank(&self, wanted: u32) -> (u8, u32) {
        if (self.min..=self.max).contains(&wanted) {
            (0, self.size.abs_diff(wanted))
        } else if self.min > wanted {
            (1, self.min - wanted)
        } else {
            (2, wanted.saturating_sub(self.max))
        }
    }
}

/// The directories an `index.theme` lists.
fn directories(index: &str) -> Vec<SizedDir> {
    let mut sections: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
    let mut section = "";
    for line in index.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name;
        } else if let Some((k, v)) = line.split_once('=')
            && !line.starts_with('#')
        {
            sections
                .entry(section)
                .or_default()
                .insert(k.trim(), v.trim());
        }
    }
    let Some(theme) = sections.get("Icon Theme") else {
        return Vec::new();
    };
    ["Directories", "ScaledDirectories"]
        .iter()
        .filter_map(|k| theme.get(k))
        .flat_map(|list| list.split(','))
        .map(str::trim)
        .filter_map(|path| {
            let keys = sections.get(path)?;
            let number = |k: &str| keys.get(k).and_then(|v| v.parse::<u32>().ok());
            let size = number("Size")?;
            let (min, max) = match keys.get("Type").copied() {
                Some("Fixed") => (size, size),
                Some("Scalable") => (
                    number("MinSize").unwrap_or(size),
                    number("MaxSize").unwrap_or(size),
                ),
                _ => {
                    let around = number("Threshold").unwrap_or(2);
                    (size.saturating_sub(around), size.saturating_add(around))
                }
            };
            let scale = number("Scale").unwrap_or(1).max(1);
            Some(SizedDir {
                path: path.to_owned(),
                size: size.saturating_mul(scale),
                min: min.saturating_mul(scale),
                max: max.saturating_mul(scale),
            })
        })
        .collect()
}

/// The directories to look for icons of one size in, the best first.
#[derive(Debug, Default, Clone)]
pub struct IconTheme {
    dirs: Vec<PathBuf>,
}

impl IconTheme {
    /// The themes below `bases` ([`icon_dirs`]) for icons `size` pixels large. `read` gives a file's
    /// text, `is_dir` whether a directory is there.
    pub fn load(
        bases: &[PathBuf],
        size: u32,
        read: impl Fn(&Path) -> Option<String>,
        is_dir: impl Fn(&Path) -> bool,
    ) -> Self {
        let mut dirs = Vec::new();
        for theme in THEMES {
            let index = bases
                .iter()
                .find_map(|b| read(&b.join(theme).join("index.theme")));
            let mut listed = directories(index.as_deref().unwrap_or_default());
            listed.sort_by_key(|d| d.rank(size));
            for dir in listed {
                dirs.extend(bases.iter().map(|b| b.join(theme).join(&dir.path)));
            }
        }
        dirs.extend(bases.iter().cloned());
        dirs.retain(|d| is_dir(d));
        Self { dirs }
    }

    /// The picture of `icon`: a name, or a path as a desktop entry's `Icon` may be.
    pub fn find(&self, icon: &str, is_file: impl Fn(&Path) -> bool) -> Option<PathBuf> {
        let path = Path::new(icon);
        if path.is_absolute() {
            let kind = path.extension().and_then(|e| e.to_str());
            let shown = kind.is_some_and(|k| KINDS.contains(&k));
            return (shown && is_file(path)).then(|| path.to_owned());
        }
        // Some entries name the file.
        let name = [".svg", ".png", ".xpm"]
            .iter()
            .find_map(|e| icon.strip_suffix(e))
            .unwrap_or(icon);
        if name.is_empty() || name.contains('/') {
            return None;
        }
        self.dirs
            .iter()
            .flat_map(|d| KINDS.iter().map(move |k| d.join(format!("{name}.{k}"))))
            .find(|p| is_file(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HICOLOR: &str = "[Icon Theme]\nName=base\nDirectories=16/apps,48/apps,256/apps,any/apps\n\
        [16/apps]\nSize=16\nType=Fixed\n[48/apps]\nSize=48\n[256/apps]\nSize=256\nType=Fixed\n\
        [any/apps]\nSize=64\nType=Scalable\nMinSize=8\nMaxSize=512\n";
    const OURS: &str = "[Icon Theme]\nDirectories=scalable/apps\n\
        [scalable/apps]\nSize=16\nMinSize=8\nMaxSize=512\nType=Scalable\n";

    fn find(files: &[&str], icon: &str) -> Option<String> {
        let bases = [PathBuf::from("/u/icons"), PathBuf::from("/s/icons")];
        let read = |p: &Path| match p.to_str() {
            Some("/s/icons/hicolor/index.theme") => Some(HICOLOR.to_owned()),
            Some("/s/icons/stormdesk/index.theme") => Some(OURS.to_owned()),
            _ => None,
        };
        let theme = IconTheme::load(&bases, 20, read, |_| true);
        let is_file = |p: &Path| files.iter().any(|f| Path::new(f) == p);
        theme
            .find(icon, is_file)
            .map(|p| p.to_string_lossy().into_owned())
    }

    /// THEME-005-a.
    #[test]
    fn theme_005_a_the_best_picture_of_a_name() {
        let ours = "/s/icons/stormdesk/scalable/apps/a.svg";
        let any = "/s/icons/hicolor/any/apps/a.svg";
        let small = "/s/icons/hicolor/16/apps/a.png";
        let middle = "/s/icons/hicolor/48/apps/a.png";
        let large = "/s/icons/hicolor/256/apps/a.png";
        let own = "/u/icons/hicolor/48/apps/a.png";
        let loose = "/s/icons/a.png";
        // Each is found once those before it are gone.
        let order = [ours, any, own, middle, large, small, loose];
        for (i, best) in order.iter().enumerate() {
            assert_eq!(find(&order[i..], "a").as_deref(), Some(*best));
        }
        assert_eq!(find(&[], "a"), None);
    }

    #[test]
    fn paths_and_file_names() {
        assert_eq!(find(&["/o/x.png"], "/o/x.png").as_deref(), Some("/o/x.png"));
        assert_eq!(find(&["/o/x.txt"], "/o/x.txt"), None);
        assert_eq!(find(&[], "/o/x.png"), None);
        let file = "/s/icons/hicolor/48/apps/a.png";
        assert_eq!(find(&[file], "a.png").as_deref(), Some(file));
        assert_eq!(find(&["/s/icons/../a.png"], "../a"), None);
    }

    #[test]
    fn directories_from_the_environment() {
        let dirs = icon_dirs(None, Some("/home/u"), Some("/a:/b"));
        let want = [
            "/home/u/.icons",
            "/home/u/.local/share/icons",
            "/a/icons",
            "/b/icons",
            "/usr/share/pixmaps",
        ];
        assert_eq!(dirs, want.map(PathBuf::from));
    }
}
