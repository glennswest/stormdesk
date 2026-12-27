//! Application menu index: categories (MENU-003), search ranking (MENU-005, MENU-006), which entries
//! show (MENU-011), and when hovering a category shows its apps (MENU-004).

use crate::apps::AppIndex;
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

    /// What the menu calls it.
    pub fn label(self) -> &'static str {
        match self {
            Category::Accessories => "Accessories",
            Category::Development => "Development",
            Category::Education => "Education",
            Category::Games => "Games",
            Category::Graphics => "Graphics",
            Category::Internet => "Internet",
            Category::Office => "Office",
            Category::Multimedia => "Multimedia",
            Category::Science => "Science",
            Category::Settings => "Settings",
            Category::System => "System",
            Category::Other => "Other",
        }
    }

    /// The name of its icon (THEME-005), as the Icon Naming Specification has it where it has one.
    pub fn icon(self) -> &'static str {
        match self {
            Category::Accessories => "applications-accessories",
            Category::Development => "applications-development",
            Category::Education => "applications-education",
            Category::Games => "applications-games",
            Category::Graphics => "applications-graphics",
            Category::Internet => "applications-internet",
            Category::Office => "applications-office",
            Category::Multimedia => "applications-multimedia",
            Category::Science => "applications-science",
            Category::Settings => "preferences-desktop",
            Category::System => "applications-system",
            Category::Other => "applications-other",
        }
    }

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

    /// The entries of `apps` the menu shows (MENU-011), with the launches this index has counted.
    /// `try_exec` says whether a program can be run.
    pub fn refreshed(&self, apps: &AppIndex, try_exec: impl Fn(&str) -> bool) -> Self {
        let shown = apps.visible().filter(|e| e.visible(&try_exec)).cloned();
        Self {
            launches: self.launches.clone(),
            ..Self::new(shown)
        }
    }

    /// With `launches` counted before.
    pub fn with_launches(mut self, launches: impl IntoIterator<Item = (String, u32)>) -> Self {
        self.launches = launches.into_iter().collect();
        self
    }

    /// How often each entry was started.
    pub fn launches(&self) -> impl Iterator<Item = (&str, u32)> {
        self.launches.iter().map(|(id, n)| (id.as_str(), *n))
    }

    /// The categories that have entries, in the menu's order.
    pub fn categories(&self) -> Vec<Category> {
        let filled = |c: &Category| self.items.iter().any(|i| i.category == *c);
        Category::ALL.into_iter().filter(filled).collect()
    }

    /// The entry with the desktop-file ID `id`.
    pub fn get(&self, id: &str) -> Option<&DesktopEntry> {
        self.items.iter().map(|i| &i.entry).find(|e| e.id == id)
    }

    /// Every entry, sorted by name.
    pub fn all(&self) -> Vec<&DesktopEntry> {
        let mut v: Vec<&Indexed> = self.items.iter().collect();
        v.sort_by(|a, b| a.fields[0].cmp(&b.fields[0]));
        v.into_iter().map(|i| &i.entry).collect()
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

/// MENU-004: how long the pointer rests on a category before its apps show, in milliseconds.
pub const DWELL_MS: u64 = 150;

/// MENU-004: which category the pointer has settled on. Times are in milliseconds from any start.
///
/// The pointer on its way from the shown category to the app list crosses other categories. While
/// each move goes into the triangle from where it was to the list's near edge, the wait starts over.
#[derive(Debug, Clone, Default)]
pub struct Hover {
    /// The category under the pointer that does not show yet, and since when it waits.
    waiting: Option<(usize, u64)>,
    at: Option<(f32, f32)>,
}

impl Hover {
    /// The pointer is at `p` over category `index`, `shown` being the one whose apps show. The app
    /// list's near edge goes from `edge.0` to `edge.1`.
    pub fn moved(
        &mut self,
        index: usize,
        shown: usize,
        p: (f32, f32),
        edge: ((f32, f32), (f32, f32)),
        now: u64,
    ) {
        let towards = self
            .at
            .replace(p)
            .is_some_and(|from| from != p && in_triangle(p, from, edge.0, edge.1));
        if index == shown {
            self.waiting = None;
        } else if towards || self.waiting.is_none_or(|(i, _)| i != index) {
            self.waiting = Some((index, now));
        }
    }

    /// The pointer left the categories.
    pub fn left(&mut self) {
        *self = Self::default();
    }

    /// The category to show now, once.
    pub fn settled(&mut self, now: u64) -> Option<usize> {
        let (index, since) = self.waiting?;
        (now.saturating_sub(since) >= DWELL_MS).then(|| {
            self.waiting = None;
            index
        })
    }

    /// Whether a category waits, so that [`Hover::settled`] is to be asked again.
    pub fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }
}

/// Whether `p` is in the triangle `a`, `b`, `c`, its sides not included.
fn in_triangle(p: (f32, f32), a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let side = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
    let sides = [side(a, b), side(b, c), side(c, a)];
    sides.iter().all(|s| *s > 0.0) || sides.iter().all(|s| *s < 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MENU-011-a, and MENU-003's list of the categories that have something in them.
    #[test]
    fn menu_011_a_only_what_is_to_show_does() {
        let mut apps = AppIndex::new();
        let mut add = |id: &str, extra: &str| {
            let text = format!("[Desktop Entry]\nType=Application\nName={id}\n{extra}");
            apps.insert(&format!("{id}.desktop"), &text, None);
        };
        add("shown", "Categories=Game;\n");
        add("unlisted", "Categories=Office;\nNoDisplay=true\n");
        add("hidden", "Categories=Office;\nHidden=true\n");
        add("elsewhere", "Categories=Office;\nOnlyShowIn=Other;\n");
        add("missing", "Categories=Office;\nTryExec=no-such\n");
        add("present", "Categories=System;\nTryExec=there\n");
        let mut old = MenuIndex::default();
        old.record_launch("present.desktop");
        let idx = old.refreshed(&apps, |p| p == "there");
        let ids: Vec<&str> = idx.all().iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["present.desktop", "shown.desktop"]);
        assert_eq!(idx.categories(), [Category::Games, Category::System]);
        assert!(idx.search("unlisted").is_empty() && idx.search("missing").is_empty());
        assert!(idx.get("unlisted.desktop").is_none());
        assert_eq!(idx.launches.get("present.desktop"), Some(&1));
    }

    /// MENU-004.
    #[test]
    fn menu_004_a_category_shows_after_a_rest_and_not_on_the_way_to_the_apps() {
        // Categories 30 high at the left; the app list from x = 200, 0 to 300 down.
        let edge = ((200.0, 0.0), (200.0, 300.0));
        let over = |p: (f32, f32)| (p.1 / 30.0) as usize;
        let mut h = Hover::default();
        // Straight down onto the next category, and it rests there.
        h.moved(0, 0, (50.0, 15.0), edge, 0);
        assert!(!h.is_waiting());
        h.moved(1, 0, (50.0, 45.0), edge, 10);
        assert_eq!(h.settled(159), None);
        assert_eq!(h.settled(160), Some(1));
        assert_eq!(h.settled(400), None, "once");

        // Diagonally from category 1 to the list, slowly, over 2 to 6: 1 stays.
        let mut h = Hover::default();
        let mut now = 0;
        for i in 0..14 {
            let p = (55.0 + 10.0 * i as f32, 45.0 + 10.0 * i as f32);
            now += 100;
            assert_eq!(h.settled(now), None, "at {p:?}");
            h.moved(over(p), 1, p, edge, now);
        }
        h.left();
        assert_eq!(h.settled(now + 1000), None);

        // On the way but then resting: it shows.
        h.moved(1, 1, (50.0, 45.0), edge, 2000);
        h.moved(2, 1, (70.0, 65.0), edge, 2050);
        assert_eq!(h.settled(2200), Some(2));

        // Back to the category that shows: nothing waits.
        h.moved(3, 2, (70.0, 95.0), edge, 2300);
        h.moved(2, 2, (70.0, 80.0), edge, 2350);
        assert_eq!(h.settled(3000), None);
    }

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
        let found = idx.search("ap1").len();
        let took = t.elapsed();
        println!("MENU-006: {found} of 2,000 entries found in {took:?}");
        // `cargo xtask ci` runs this optimized too, where the requirement holds.
        let limit = if cfg!(debug_assertions) { 200 } else { 16 };
        assert!(took.as_millis() < limit, "search took {took:?}");
    }
}
