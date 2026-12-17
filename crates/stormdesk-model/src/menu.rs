//! Application menu index: categories (MENU-003) and search ranking (MENU-005, MENU-006).

use crate::desktop_entry::DesktopEntry;
use std::collections::HashMap;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Accessories,
    Development,
    Education,
    Games,
    Graphics,
    Internet,
    Office,
    Multimedia,
    Science,
    Settings,
    System,
    Other,
}

impl Category {
    pub const ALL: [Category; 12] = [
        Category::Accessories,
        Category::Development,
        Category::Education,
        Category::Games,
        Category::Graphics,
        Category::Internet,
        Category::Office,
        Category::Multimedia,
        Category::Science,
        Category::Settings,
        Category::System,
        Category::Other,
    ];

    /// MENU-003: map XDG Menu Specification main/additional categories to menu sections.
    pub fn from_xdg(categories: &[String]) -> Category {
        for c in categories {
            let cat = match c.as_str() {
                "Development" => Some(Category::Development),
                "Education" => Some(Category::Education),
                "Game" => Some(Category::Games),
                "Graphics" => Some(Category::Graphics),
                "Network" => Some(Category::Internet),
                "Office" => Some(Category::Office),
                "AudioVideo" | "Audio" | "Video" => Some(Category::Multimedia),
                "Science" => Some(Category::Science),
                "Settings" => Some(Category::Settings),
                "System" => Some(Category::System),
                "Utility" | "Accessories" => Some(Category::Accessories),
                _ => None,
            };
            if let Some(cat) = cat {
                return cat;
            }
        }
        Category::Other
    }
}

/// Lowercase, strip accents (MENU-005: case- and accent-insensitive).
pub fn fold(s: &str) -> String {
    s.nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Match quality, best first. Ordering of variants is the ranking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchRank {
    Prefix,
    WordPrefix,
    Substring,
    Fuzzy,
}

fn rank_text(hay: &str, needle: &str) -> Option<MatchRank> {
    if needle.is_empty() {
        return None;
    }
    if hay.starts_with(needle) {
        return Some(MatchRank::Prefix);
    }
    if hay
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.starts_with(needle))
    {
        return Some(MatchRank::WordPrefix);
    }
    if hay.contains(needle) {
        return Some(MatchRank::Substring);
    }
    // Fuzzy: all needle chars appear in order.
    let mut it = hay.chars();
    needle
        .chars()
        .all(|n| it.any(|h| h == n))
        .then_some(MatchRank::Fuzzy)
}

#[derive(Debug, Clone)]
struct Indexed {
    entry: DesktopEntry,
    category: Category,
    fields: Vec<String>,
}

#[derive(Debug, Default)]
pub struct MenuIndex {
    items: Vec<Indexed>,
    launches: HashMap<String, u32>,
}

impl MenuIndex {
    pub fn new(entries: impl IntoIterator<Item = DesktopEntry>) -> Self {
        let items = entries
            .into_iter()
            .map(|entry| {
                let mut fields = vec![fold(&entry.name)];
                fields.extend(entry.generic_name.as_deref().map(fold));
                fields.extend(entry.keywords.iter().map(|k| fold(k)));
                fields.extend(entry.exec_basename().as_deref().map(fold));
                Indexed {
                    category: Category::from_xdg(&entry.categories),
                    entry,
                    fields,
                }
            })
            .collect();
        Self {
            items,
            launches: HashMap::new(),
        }
    }

    pub fn record_launch(&mut self, id: &str) {
        *self.launches.entry(id.to_string()).or_default() += 1;
    }

    /// Entries in a category, sorted by name.
    pub fn in_category(&self, cat: Category) -> Vec<&DesktopEntry> {
        let mut v: Vec<_> = self
            .items
            .iter()
            .filter(|i| i.category == cat)
            .map(|i| &i.entry)
            .collect();
        v.sort_by_key(|e| fold(&e.name));
        v
    }

    /// MENU-005: ranked search. Ties by launch count (desc), then name.
    pub fn search(&self, query: &str) -> Vec<&DesktopEntry> {
        let q = fold(query.trim());
        let mut hits: Vec<(MatchRank, u32, String, &DesktopEntry)> = self
            .items
            .iter()
            .filter_map(|i| {
                let best = i.fields.iter().filter_map(|f| rank_text(f, &q)).min()?;
                let launches = self.launches.get(&i.entry.id).copied().unwrap_or(0);
                Some((best, launches, i.fields[0].clone(), &i.entry))
            })
            .collect();
        hits.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        hits.into_iter().map(|h| h.3).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, name: &str, keywords: &[&str], cats: &[&str]) -> DesktopEntry {
        DesktopEntry {
            id: id.into(),
            name: name.into(),
            keywords: keywords.iter().map(|s| s.to_string()).collect(),
            categories: cats.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    fn index() -> MenuIndex {
        MenuIndex::new([
            entry("editor", "Text Editor", &["notepad"], &["Utility"]),
            entry("term", "Terminal", &["shell", "console"], &["System"]),
            entry("cafe", "Café Planner", &[], &["Office"]),
        ])
    }

    #[test]
    fn menu_005_a_prefix_and_keyword() {
        let idx = index();
        let names: Vec<_> = idx.search("te").iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names[..2], ["Terminal", "Text Editor"]);
        let names: Vec<_> = idx.search("note").iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Text Editor"]);
    }

    #[test]
    fn accent_insensitive() {
        assert_eq!(index().search("cafe")[0].id, "cafe");
    }

    #[test]
    fn word_prefix_beats_fuzzy() {
        let idx = index();
        assert_eq!(idx.search("edi")[0].id, "editor");
    }

    #[test]
    fn launch_count_breaks_ties() {
        let mut idx = MenuIndex::new([
            entry("a", "Alpha", &[], &[]),
            entry("b", "Alphabet", &[], &[]),
        ]);
        idx.record_launch("b");
        assert_eq!(idx.search("alph")[0].id, "b");
    }

    #[test]
    fn menu_003_categories() {
        let idx = index();
        assert_eq!(idx.in_category(Category::System)[0].id, "term");
        assert_eq!(Category::from_xdg(&["Unknown".into()]), Category::Other);
    }

    #[test]
    fn menu_006_2000_entries_fast() {
        let idx = MenuIndex::new((0..2000).map(|i| {
            entry(
                &format!("app{i}"),
                &format!("Application {i}"),
                &["tool", "utility"],
                &[],
            )
        }));
        let t = std::time::Instant::now();
        let _ = idx.search("ap1");
        // Debug builds are slow; the release benchmark target is 16 ms.
        assert!(
            t.elapsed().as_millis() < 200,
            "search took {:?}",
            t.elapsed()
        );
    }
}
