//! SESS-010: what type a file is, and which application opens a type.
//!
//! Types come from the shared MIME database's `globs2`, `subclasses` and `aliases` files; the choice from
//! the `mimeapps.list` files and the entries' `MimeType` (freedesktop.org's Shared MIME-info Database and
//! MIME Applications Associations specifications). The caller reads the files, the most important first.

use std::collections::{HashMap, HashSet};

use crate::apps::AppIndex;
use crate::desktop_entry::DesktopEntry;

/// What nothing is known of.
pub const UNKNOWN: &str = "application/octet-stream";
pub const PLAIN: &str = "text/plain";
pub const DIRECTORY: &str = "inode/directory";

#[derive(Debug, Clone)]
struct Glob {
    weight: u32,
    mime: String,
    pattern: String,
    case_sensitive: bool,
}

/// The types files have by their names, and how types are related.
#[derive(Debug, Clone, Default)]
pub struct MimeTypes {
    globs: Vec<Glob>,
    /// Types whose patterns a more important file has replaced.
    closed: HashSet<String>,
    parents: HashMap<String, Vec<String>>,
    aliases: HashMap<String, String>,
}

/// Whether `name` is as `pattern` says: `*`, `?` and `[a-z]`, as the shell has them.
fn matches(pattern: &[char], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('*', rest)) => (0..=name.len()).any(|i| matches(rest, &name[i..])),
        Some(('?', rest)) => !name.is_empty() && matches(rest, &name[1..]),
        Some(('[', rest)) if rest.contains(&']') => {
            let end = rest.iter().position(|c| *c == ']').unwrap_or(0);
            let Some((c, after)) = name.split_first() else {
                return false;
            };
            let set = &rest[..end];
            let mut i = 0;
            let mut is_in = false;
            while i < set.len() {
                if set.get(i + 1) == Some(&'-') && i + 2 < set.len() {
                    is_in |= (set[i]..=set[i + 2]).contains(c);
                    i += 3;
                } else {
                    is_in |= set[i] == *c;
                    i += 1;
                }
            }
            is_in && matches(&rest[end + 1..], after)
        }
        Some((c, rest)) => name.first() == Some(c) && matches(rest, &name[1..]),
    }
}

impl MimeTypes {
    /// Add a `globs2` file: `weight:type:pattern[:flags]` lines.
    pub fn insert_globs(&mut self, text: &str) {
        let mut closing = Vec::new();
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            let mut parts = line.splitn(4, ':');
            let (Some(weight), Some(mime), Some(pattern)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Ok(weight) = weight.parse() else {
                continue;
            };
            if self.closed.contains(mime) {
                continue;
            }
            if pattern == "__NOGLOBS__" {
                closing.push(mime.to_owned());
                continue;
            }
            self.globs.push(Glob {
                weight,
                mime: mime.to_owned(),
                pattern: pattern.to_owned(),
                case_sensitive: parts
                    .next()
                    .is_some_and(|f| f.split([',', ':']).any(|f| f == "cs")),
            });
        }
        self.closed.extend(closing);
    }

    /// Add a `subclasses` file: a type and what it is a kind of, on each line.
    pub fn insert_subclasses(&mut self, text: &str) {
        for (mime, parent) in text.lines().filter_map(|l| l.split_once(' ')) {
            let parents = self.parents.entry(mime.to_owned()).or_default();
            parents.push(parent.trim().to_owned());
        }
    }

    /// Add an `aliases` file: another name and the type's own, on each line.
    pub fn insert_aliases(&mut self, text: &str) {
        for (alias, mime) in text.lines().filter_map(|l| l.split_once(' ')) {
            let own = mime.trim().to_owned();
            self.aliases.entry(alias.to_owned()).or_insert(own);
        }
    }

    /// The type of a file called `name`, if its name says it. The greatest weight wins, then the longest
    /// pattern; a name that fits as it is written comes before one that fits in small letters.
    pub fn of_name(&self, name: &str) -> Option<&str> {
        let lower = name.to_lowercase();
        let best = |name: &str, small: bool| {
            let name: Vec<char> = name.chars().collect();
            self.globs
                .iter()
                .filter(|g| !(small && g.case_sensitive))
                .filter(|g| {
                    let pattern: Vec<char> = if small {
                        g.pattern.to_lowercase().chars().collect()
                    } else {
                        g.pattern.chars().collect()
                    };
                    matches(&pattern, &name)
                })
                .max_by_key(|g| (g.weight, g.pattern.len()))
                .map(|g| g.mime.as_str())
        };
        best(name, false).or_else(|| best(&lower, true))
    }

    /// `mime` and all it is a kind of, the nearest first. All text is plain text too.
    pub fn lineage(&self, mime: &str) -> Vec<String> {
        let own = self.aliases.get(mime).map_or(mime, String::as_str);
        let mut all = vec![own.to_owned()];
        let mut at = 0;
        while let Some(this) = all.get(at) {
            let mut more = self.parents.get(this).cloned().unwrap_or_default();
            if this.starts_with("text/") {
                more.push(PLAIN.to_owned());
            }
            for parent in more {
                if !all.contains(&parent) {
                    all.push(parent);
                }
            }
            at += 1;
        }
        // Everything is data; that says nothing of who opens it.
        all.retain(|m| m != UNKNOWN || m == own);
        all
    }
}

/// The type of a file from its first bytes, where its name does not say it.
pub fn of_content(start: &[u8]) -> &'static str {
    const MAGIC: [(&[u8], &str); 4] = [
        (b"%PDF-", "application/pdf"),
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"GIF8", "image/gif"),
    ];
    if let Some((_, mime)) = MAGIC.iter().find(|(m, _)| start.starts_with(m)) {
        return mime;
    }
    // A character may be cut in two where the reading stopped.
    let text = match std::str::from_utf8(start) {
        Ok(text) => text,
        Err(e) if e.error_len().is_none() => {
            std::str::from_utf8(&start[..e.valid_up_to()]).unwrap_or_default()
        }
        Err(_) => return UNKNOWN,
    };
    if text.contains('\0') {
        return UNKNOWN;
    }
    let head: String = text.trim_start().chars().take(14).collect();
    let head = head.to_lowercase();
    if head.starts_with("<!doctype html") || head.starts_with("<html") {
        "text/html"
    } else {
        PLAIN
    }
}

/// One `mimeapps.list`.
#[derive(Debug, Clone, Default)]
struct List {
    defaults: HashMap<String, Vec<String>>,
    added: HashMap<String, Vec<String>>,
    removed: HashMap<String, Vec<String>>,
}

/// What the `mimeapps.list` files say.
#[derive(Debug, Clone, Default)]
pub struct Associations {
    lists: Vec<List>,
}

impl Associations {
    /// Add a file, less important than those before it.
    pub fn insert(&mut self, text: &str) {
        let mut list = List::default();
        let mut group = "";
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                group = line;
                continue;
            }
            let Some((mime, ids)) = line.split_once('=') else {
                continue;
            };
            let to = match group {
                "[Default Applications]" => &mut list.defaults,
                "[Added Associations]" => &mut list.added,
                "[Removed Associations]" => &mut list.removed,
                _ => continue,
            };
            let ids = ids.split(';').map(str::trim).filter(|i| !i.is_empty());
            to.entry(mime.trim().to_owned())
                .or_default()
                .extend(ids.map(str::to_owned));
        }
        self.lists.push(list);
    }

    /// The application that opens a type: the first of `lineage` that one is set or known for. `works` says
    /// whether an entry's program is there.
    pub fn choose<'a>(
        &self,
        lineage: &[String],
        apps: &'a AppIndex,
        works: impl Fn(&DesktopEntry) -> bool,
    ) -> Option<&'a DesktopEntry> {
        let usable = |id: &String| apps.by_id(id).filter(|e| works(e));
        lineage.iter().find_map(|mime| {
            let named = |of: fn(&List) -> &HashMap<String, Vec<String>>| {
                let lists = self.lists.iter();
                lists.filter_map(move |l| of(l).get(mime)).flatten()
            };
            if let Some(entry) = named(|l| &l.defaults).find_map(usable) {
                return Some(entry);
            }
            // One that a file adds stays, unless that file or a more important one removes it.
            let mut removed: HashSet<&String> = HashSet::new();
            for list in &self.lists {
                removed.extend(list.removed.get(mime).into_iter().flatten());
                let mut added = list.added.get(mime).into_iter().flatten();
                if let Some(entry) =
                    added.find_map(|id| usable(id).filter(|_| !removed.contains(id)))
                {
                    return Some(entry);
                }
            }
            apps.visible()
                .find(|e| e.mime_types.contains(mime) && !removed.contains(&e.id) && works(e))
        })
    }
}

/// The scheme of a URL, in small letters; `None` for what is none.
pub fn scheme(target: &str) -> Option<String> {
    let (scheme, _) = target.split_once(':')?;
    let mut chars = scheme.chars();
    let is = chars.next()?.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    is.then(|| scheme.to_ascii_lowercase())
}

/// The path of a `file` URL on this machine, as bytes.
pub fn path_of(url: &str) -> Option<Vec<u8>> {
    let (scheme, rest) = url.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("file") {
        return None;
    }
    let path = match rest.strip_prefix("//") {
        Some(rest) => {
            let (host, _) = rest.split_once('/')?;
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                return None;
            }
            &rest[host.len()..]
        }
        None => rest,
    };
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let mut out = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(b) = bytes.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let mut digit = || char::from(bytes.next()?).to_digit(16);
        let byte = digit()? * 16 + digit()?;
        out.push(u8::try_from(byte).ok()?);
    }
    (out.starts_with(b"/") && !out.contains(&0)).then_some(out)
}

/// The `file` URL of an absolute path.
pub fn url_of(path: &[u8]) -> String {
    let mut out = String::from("file://");
    for b in path {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(b) {
            out.push(char::from(*b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types() -> MimeTypes {
        let mut t = MimeTypes::default();
        t.insert_globs(
            "# a comment\n50:text/html:*.html\n50:application/x-tar:*.tar\n\
             50:application/gzip:*.gz\n50:application/x-compressed-tar:*.tar.gz\n\
             50:text/x-c++src:*.C:cs\n50:text/x-csrc:*.c:cs\n10:text/x-readme:readme*\n\
             50:text/x-log:*.log\n50:application/x-part:*.r[0-9][0-9]\n",
        );
        t.insert_subclasses("application/xhtml+xml application/xml\napplication/xml text/plain\n");
        t.insert_aliases("text/xml application/xml\n");
        t
    }

    #[test]
    fn a_type_by_its_name() {
        let t = types();
        assert_eq!(t.of_name("index.html"), Some("text/html"));
        assert_eq!(t.of_name("INDEX.HTML"), Some("text/html"));
        assert_eq!(t.of_name("a.tar.gz"), Some("application/x-compressed-tar"));
        assert_eq!(t.of_name("x.C"), Some("text/x-c++src"));
        assert_eq!(t.of_name("x.c"), Some("text/x-csrc"));
        assert_eq!(t.of_name("README.log"), Some("text/x-log"));
        assert_eq!(t.of_name("b.r07"), Some("application/x-part"));
        assert_eq!(t.of_name("b.rx7"), None);
        assert_eq!(t.of_name("nothing"), None);
        // A more important file's __NOGLOBS__ puts the patterns after it away.
        let mut mine = MimeTypes::default();
        mine.insert_globs("0:text/html:__NOGLOBS__\n50:text/html:*.page\n");
        mine.insert_globs("50:text/html:*.html\n");
        assert_eq!(mine.of_name("a.page"), Some("text/html"));
        assert_eq!(mine.of_name("a.html"), None);
    }

    #[test]
    fn a_type_by_its_content() {
        assert_eq!(of_content(b"\n<!DOCTYPE HTML>\n<p>"), "text/html");
        assert_eq!(of_content(b"%PDF-1.7\n"), "application/pdf");
        assert_eq!(of_content("caf\u{e9}".as_bytes()), PLAIN);
        assert_eq!(of_content(&"caf\u{e9}".as_bytes()[..4]), PLAIN, "cut");
        assert_eq!(of_content(b"\x7fELF\x02\x00"), UNKNOWN);
        assert_eq!(of_content(b"\xff\xfe\x00"), UNKNOWN);
    }

    #[test]
    fn what_a_type_is_a_kind_of() {
        let t = types();
        assert_eq!(
            t.lineage("application/xhtml+xml"),
            ["application/xhtml+xml", "application/xml", "text/plain"]
        );
        assert_eq!(t.lineage("text/xml"), ["application/xml", "text/plain"]);
        assert_eq!(t.lineage("text/x-log"), ["text/x-log", "text/plain"]);
        assert_eq!(t.lineage(UNKNOWN), [UNKNOWN]);
    }

    fn apps() -> AppIndex {
        let mut apps = AppIndex::new();
        for (id, types) in [
            ("edit.desktop", "text/plain;"),
            ("web.desktop", "text/html;x-scheme-handler/http;"),
            ("other.desktop", "text/html;"),
            ("gone.desktop", "text/html;"),
        ] {
            let text =
                format!("[Desktop Entry]\nType=Application\nName=x\nExec=x %u\nMimeType={types}\n");
            apps.insert(id, &text, None);
        }
        apps
    }

    /// SESS-010-b.
    #[test]
    fn sess_010_b_the_choice_is_in_the_specifications_order() {
        let (t, apps) = (types(), apps());
        let works = |e: &DesktopEntry| e.id != "gone.desktop";
        let choose = |lists: &[&str], mime: &str| {
            let mut a = Associations::default();
            lists.iter().for_each(|l| a.insert(l));
            a.choose(&t.lineage(mime), &apps, works)
                .map(|e| e.id.clone())
        };
        let is = |id: &str| Some(format!("{id}.desktop"));
        // Without a list, the first entry that has the type; then what the type is a kind of.
        assert_eq!(choose(&[], "text/html"), is("web"));
        assert_eq!(choose(&[], "text/x-log"), is("edit"));
        assert_eq!(choose(&[], "image/png"), None);
        assert_eq!(choose(&[], "x-scheme-handler/http"), is("web"));
        // The first list wins, and one whose program is not there is passed over.
        let other = "[Default Applications]\ntext/html=gone.desktop;other.desktop;\n";
        let web = "[Default Applications]\ntext/html=web.desktop\n";
        assert_eq!(choose(&[other, web], "text/html"), is("other"));
        assert_eq!(choose(&[web, other], "text/html"), is("web"));
        // Added comes before the entries' own types; removed is out.
        let added = "[Added Associations]\ntext/html=edit.desktop;\n";
        assert_eq!(choose(&[added], "text/html"), is("edit"));
        let removed = "[Removed Associations]\ntext/html=web.desktop;edit.desktop;\n";
        assert_eq!(choose(&[removed, added], "text/html"), is("other"));
        assert_eq!(choose(&[added, removed], "text/html"), is("edit"));
    }

    #[test]
    fn urls_and_paths() {
        assert_eq!(scheme("HTTPS://example.org").as_deref(), Some("https"));
        assert_eq!(scheme("mailto:a@example.org").as_deref(), Some("mailto"));
        assert_eq!(scheme("/a:b"), None);
        assert_eq!(scheme("example.org"), None);
        assert_eq!(
            path_of("file:///a%20b/c%C3%A9").unwrap(),
            "/a b/c\u{e9}".as_bytes()
        );
        assert_eq!(path_of("file://localhost/a#b").unwrap(), b"/a");
        for bad in [
            "file://elsewhere/a",
            "file:///a%2",
            "file:///a%00",
            "http://x/a",
            "file:a",
        ] {
            assert_eq!(path_of(bad), None, "{bad}");
        }
        assert_eq!(url_of("/a b/\u{e9}#".as_bytes()), "file:///a%20b/%C3%A9%23");
    }
}
