// Copyright 2026 the stormdesk authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! System fonts on Linux and the BSDs, without a C library.
//!
//! This backend reads the system's font configuration files itself. They are in the `fonts.conf`
//! format documented at <https://www.freedesktop.org/software/fontconfig/fontconfig-user.html>.
//! It then scans the font directories they name with Fontique's own scanner.
//!
//! What it reads from the configuration:
//! - `<dir>` and `<include>` (files and `conf.d`-style directories, with the `xdg` prefix);
//! - `<alias>` (`prefer`, `accept`, `default`);
//! - `<match target="pattern">` rules whose tests are all family tests, with `<edit name="family">`
//!   in any of the documented modes;
//! - `<selectfont>` with `<glob>` rejects and accepts.
//!
//! Other `<match>` rules (tests on language, weight and the like) are skipped. A generic family is
//! the family list those rules give for its name, keeping the families that are installed.
//! Fallback for a script picks the first family, sans-serif members first, whose default font maps
//! every character of the script's sample text.

use alloc::{
    borrow::ToOwned,
    string::{String, ToString},
    sync::Arc,
    vec,
    vec::Vec,
};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use hashbrown::{HashMap, HashSet};
use roxmltree::{Document, Node};

use super::{
    FallbackKey, FamilyId, FamilyInfo, FamilyNameMap, FontInfo, GenericFamily, GenericFamilyMap,
    Script, ScriptExt, scan,
};

/// Where the configuration says nothing, these directories are scanned.
const DEFAULT_DIRS: &[&str] = &["/usr/share/fonts", "/usr/local/share/fonts"];

/// How deep font directories are scanned, and how deep includes are followed.
const MAX_DEPTH: u32 = 32;

/// Each generic family and the name the configuration knows it by.
const GENERIC_FAMILY_NAMES: &[(GenericFamily, &str)] = &[
    (GenericFamily::Serif, "serif"),
    (GenericFamily::SansSerif, "sans-serif"),
    (GenericFamily::Monospace, "monospace"),
    (GenericFamily::Cursive, "cursive"),
    (GenericFamily::Fantasy, "fantasy"),
    (GenericFamily::SystemUi, "system-ui"),
    (GenericFamily::Emoji, "emoji"),
    (GenericFamily::Math, "math"),
];

/// Raw access to the collection of local system fonts.
pub(crate) struct SystemFonts {
    pub(crate) name_map: Arc<FamilyNameMap>,
    pub(crate) generic_families: Arc<GenericFamilyMap>,
    family_map: HashMap<FamilyId, FamilyInfo>,
    /// Every family, sans-serif members first, then by name: the order fallback tries them in.
    fallback_order: Vec<FamilyId>,
    /// Fallback answers already worked out, by script.
    fallback_cache: HashMap<Script, Option<FamilyId>>,
}

impl Default for SystemFonts {
    fn default() -> Self {
        Self {
            name_map: Arc::new(FamilyNameMap::default()),
            generic_families: Arc::new(GenericFamilyMap::default()),
            family_map: HashMap::new(),
            fallback_order: Vec::new(),
            fallback_cache: HashMap::new(),
        }
    }
}

impl SystemFonts {
    pub(crate) fn new() -> Self {
        let env = Env::from_process();
        let config = Config::load(&env.config_file(), &env);
        Self::from_config(&config)
    }

    fn from_config(config: &Config) -> Self {
        let files = config.font_files();
        let scan::ScannedCollection {
            family_names: name_map,
            families: family_map,
            ..
        } = scan::ScannedCollection::from_paths(&files, 0);

        let mut generic_families = GenericFamilyMap::default();
        for (generic, name) in GENERIC_FAMILY_NAMES.iter().copied() {
            let mut seen = HashSet::new();
            let ids: Vec<FamilyId> = config
                .families_for(name)
                .iter()
                .filter_map(|family| name_map.get(family))
                .map(|family| family.id())
                .filter(|id| family_map.contains_key(id) && seen.insert(*id))
                .collect();
            generic_families.set(generic, ids.into_iter());
        }
        // Text must render even when the configuration names no installed family: system-ui
        // falls back to sans-serif, and the text families to every family there is.
        if generic_families.get(GenericFamily::SystemUi).is_empty() {
            let sans = generic_families.get(GenericFamily::SansSerif).to_vec();
            generic_families.set(GenericFamily::SystemUi, sans.into_iter());
        }
        let mut by_name: Vec<(&str, FamilyId)> = name_map
            .iter()
            .filter(|family| family_map.contains_key(&family.id()))
            .map(|family| (family.name(), family.id()))
            .collect();
        by_name.sort_unstable();
        by_name.dedup_by_key(|(_, id)| *id);
        for generic in [
            GenericFamily::SansSerif,
            GenericFamily::Serif,
            GenericFamily::Monospace,
            GenericFamily::SystemUi,
        ] {
            if generic_families.get(generic).is_empty() {
                generic_families.set(generic, by_name.iter().map(|(_, id)| *id));
            }
        }

        let mut fallback_order = generic_families.get(GenericFamily::SansSerif).to_vec();
        for (_, id) in &by_name {
            if !fallback_order.contains(id) {
                fallback_order.push(*id);
            }
        }

        Self {
            name_map: Arc::new(name_map),
            generic_families: Arc::new(generic_families),
            family_map,
            fallback_order,
            fallback_cache: HashMap::new(),
        }
    }

    pub(crate) fn family(&mut self, id: FamilyId) -> Option<FamilyInfo> {
        self.family_map.get(&id).cloned()
    }

    pub(crate) fn fallback(&mut self, key: impl Into<FallbackKey>) -> Option<FamilyId> {
        let key: FallbackKey = key.into();
        let script = key.script();
        if let Some(found) = self.fallback_cache.get(&script) {
            return *found;
        }
        let found = match script.sample() {
            Some(sample) => self
                .fallback_order
                .iter()
                .copied()
                .find(|id| {
                    self.family_map
                        .get(id)
                        .and_then(FamilyInfo::default_font)
                        .is_some_and(|font| covers(font, sample))
                }),
            None => self.fallback_order.first().copied(),
        };
        self.fallback_cache.insert(script, found);
        found
    }
}

/// Whether `font` maps every character of `sample` that is not white space to a glyph.
fn covers(font: &FontInfo, sample: &str) -> bool {
    let Some(blob) = font.load(None) else {
        return false;
    };
    let Some(charmap) = font.charmap_index().charmap(blob.data()) else {
        return false;
    };
    sample
        .chars()
        .filter(|c| !c.is_whitespace())
        .all(|c| charmap.map(c).is_some_and(|glyph| glyph != 0))
}

/// The environment the configuration is read in.
#[derive(Clone, Debug, Default)]
struct Env {
    home: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    xdg_data_home: Option<PathBuf>,
    cwd: Option<PathBuf>,
    config_file: Option<OsString>,
    config_path: Option<OsString>,
}

impl Env {
    fn from_process() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        Self {
            home: var("HOME").map(PathBuf::from),
            xdg_config_home: var("XDG_CONFIG_HOME").map(PathBuf::from),
            xdg_data_home: var("XDG_DATA_HOME").map(PathBuf::from),
            cwd: std::env::current_dir().ok(),
            config_file: var("FONTCONFIG_FILE"),
            config_path: var("FONTCONFIG_PATH"),
        }
    }

    /// The main configuration file: `FONTCONFIG_FILE` (relative to the configuration directory
    /// when it is not absolute), else `fonts.conf` in `FONTCONFIG_PATH` or `/etc/fonts`.
    fn config_file(&self) -> PathBuf {
        let dir = self
            .config_path
            .as_ref()
            .map_or_else(|| PathBuf::from("/etc/fonts"), PathBuf::from);
        match &self.config_file {
            Some(file) => dir.join(file),
            None => dir.join("fonts.conf"),
        }
    }

    fn xdg_config(&self) -> Option<PathBuf> {
        self.xdg_config_home
            .clone()
            .or_else(|| self.home.as_ref().map(|h| h.join(".config")))
    }

    fn xdg_data(&self) -> Option<PathBuf> {
        self.xdg_data_home
            .clone()
            .or_else(|| self.home.as_ref().map(|h| h.join(".local/share")))
    }

    /// A path from the configuration: `~` is the home directory, `prefix="xdg"` puts it under
    /// `xdg`, and a relative path is taken from `relative_to`.
    fn resolve(
        &self,
        text: &str,
        prefix: Option<&str>,
        xdg: Option<PathBuf>,
        relative_to: Option<&Path>,
    ) -> Option<PathBuf> {
        if prefix == Some("xdg") {
            return Some(xdg?.join(text));
        }
        if text == "~" {
            return self.home.clone();
        }
        if let Some(rest) = text.strip_prefix("~/") {
            return Some(self.home.as_ref()?.join(rest));
        }
        let path = Path::new(text);
        if path.is_absolute() {
            return Some(path.to_path_buf());
        }
        Some(relative_to?.join(path))
    }
}

/// How an edit changes a family list (the `mode` attribute of `<edit>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Assign,
    AssignReplace,
    Prepend,
    PrependFirst,
    Append,
    AppendLast,
    Delete,
    DeleteAll,
}

impl Mode {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "assign" => Self::Assign,
            "assign_replace" => Self::AssignReplace,
            "prepend" => Self::Prepend,
            "prepend_first" => Self::PrependFirst,
            "append" => Self::Append,
            "append_last" => Self::AppendLast,
            "delete" => Self::Delete,
            "delete_all" => Self::DeleteAll,
            _ => return None,
        })
    }
}

/// One family-list rule: when every family in `tests` is in the list (none means always), apply
/// each edit in turn. An `<alias>` is such a rule: `prefer` prepends, `accept` appends and
/// `default` appends last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Rule {
    tests: Vec<String>,
    edits: Vec<(Mode, Vec<String>)>,
}

impl Rule {
    fn apply(&self, list: &mut Vec<String>) {
        let mut matched = None;
        for test in &self.tests {
            match list.iter().position(|f| f.eq_ignore_ascii_case(test)) {
                Some(i) => matched = Some(i),
                None => return,
            }
        }
        for (mode, values) in &self.edits {
            let values = values.iter().cloned();
            match (mode, matched) {
                (Mode::Assign, Some(i)) => {
                    let n = values.len();
                    list.splice(i..=i, values);
                    matched = n.checked_sub(1).map(|last| i + last);
                }
                (Mode::Assign | Mode::AssignReplace, _) => {
                    *list = values.collect();
                    matched = None;
                }
                (Mode::Prepend, Some(i)) => {
                    let n = values.len();
                    list.splice(i..i, values);
                    matched = Some(i + n);
                }
                (Mode::Prepend | Mode::PrependFirst, _) => {
                    let n = values.len();
                    list.splice(0..0, values);
                    matched = matched.map(|i| i + n);
                }
                (Mode::Append, Some(i)) => {
                    list.splice(i + 1..i + 1, values);
                }
                (Mode::Append | Mode::AppendLast, _) => list.extend(values),
                (Mode::Delete, Some(i)) => {
                    list.remove(i);
                    matched = None;
                }
                (Mode::Delete | Mode::DeleteAll, _) => {
                    list.clear();
                    matched = None;
                }
            }
        }
    }
}

/// A shell-style pattern with `*` and `?`, as `<glob>` takes.
fn glob_matches(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// What the configuration files say about fonts.
#[derive(Clone, Debug, Default)]
struct Config {
    dirs: Vec<PathBuf>,
    rules: Vec<Rule>,
    reject: Vec<String>,
    accept: Vec<String>,
}

impl Config {
    /// Read `file` and everything it includes. Files that are missing or do not parse add
    /// nothing; with no directories at all, [`DEFAULT_DIRS`] and the user's font directories are
    /// used.
    fn load(file: &Path, env: &Env) -> Self {
        let mut config = Self::default();
        let mut seen = HashSet::new();
        config.read_path(file, env, &mut seen, 0);
        if config.dirs.is_empty() {
            config.dirs = DEFAULT_DIRS.iter().map(PathBuf::from).collect();
            if let Some(data) = env.xdg_data() {
                config.dirs.push(data.join("fonts"));
            }
            if let Some(home) = &env.home {
                config.dirs.push(home.join(".fonts"));
            }
        }
        config
    }

    fn read_path(&mut self, path: &Path, env: &Env, seen: &mut HashSet<PathBuf>, depth: u32) {
        if depth > MAX_DEPTH {
            return;
        }
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if !seen.insert(key) {
            return;
        }
        if path.is_dir() {
            let Ok(entries) = std::fs::read_dir(path) else {
                return;
            };
            // A directory contributes the files whose names start with a digit and end in
            // `.conf`, in name order.
            let mut files: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                        n.starts_with(|c: char| c.is_ascii_digit()) && n.ends_with(".conf")
                    })
                })
                .collect();
            files.sort();
            for file in files {
                self.read_path(&file, env, seen, depth + 1);
            }
            return;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        self.read_text(&text, path.parent(), env, seen, depth);
    }

    fn read_text(
        &mut self,
        text: &str,
        dir: Option<&Path>,
        env: &Env,
        seen: &mut HashSet<PathBuf>,
        depth: u32,
    ) {
        let Ok(doc) = Document::parse_with_options(
            text,
            roxmltree::ParsingOptions {
                allow_dtd: true,
                ..roxmltree::ParsingOptions::default()
            },
        ) else {
            return;
        };
        for node in doc.root_element().children().filter(Node::is_element) {
            match node.tag_name().name() {
                "dir" => {
                    let prefix = node.attribute("prefix");
                    let relative_to = match prefix {
                        Some("relative") => dir.map(Path::to_path_buf),
                        _ => env.cwd.clone(),
                    };
                    if let Some(path) = env.resolve(
                        text_of(node).trim(),
                        prefix,
                        env.xdg_data(),
                        relative_to.as_deref(),
                    ) && !self.dirs.contains(&path)
                    {
                        self.dirs.push(path);
                    }
                }
                "include" => {
                    if let Some(path) = env.resolve(
                        text_of(node).trim(),
                        node.attribute("prefix"),
                        env.xdg_config(),
                        dir,
                    ) {
                        self.read_path(&path, env, seen, depth + 1);
                    }
                }
                "alias" => {
                    if let Some(rule) = alias_rule(node) {
                        self.rules.push(rule);
                    }
                }
                "match" => {
                    if let Some(rule) = match_rule(node) {
                        self.rules.push(rule);
                    }
                }
                "selectfont" => {
                    for list in node.children().filter(Node::is_element) {
                        let globs = list
                            .children()
                            .filter(|g| g.has_tag_name("glob"))
                            .map(|g| text_of(g).trim().to_owned());
                        match list.tag_name().name() {
                            "rejectfont" => self.reject.extend(globs),
                            "acceptfont" => self.accept.extend(globs),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// The family list the rules give for `family`, in order.
    fn families_for(&self, family: &str) -> Vec<String> {
        let mut list = vec![family.to_string()];
        for rule in &self.rules {
            rule.apply(&mut list);
        }
        list
    }

    fn rejected(&self, path: &Path) -> bool {
        let text = path.to_string_lossy();
        self.reject.iter().any(|g| glob_matches(g, &text))
            && !self.accept.iter().any(|g| glob_matches(g, &text))
    }

    /// The font files in the configured directories, not rejected, in path order.
    fn font_files(&self) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        for dir in &self.dirs {
            self.collect(dir, 0, &mut seen, &mut files);
        }
        files.sort();
        files
    }

    fn collect(
        &self,
        path: &Path,
        depth: u32,
        seen: &mut HashSet<PathBuf>,
        files: &mut Vec<PathBuf>,
    ) {
        if depth > MAX_DEPTH || self.rejected(path) {
            return;
        }
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if !seen.insert(key) {
            return;
        }
        if path.is_dir() {
            let Ok(entries) = std::fs::read_dir(path) else {
                return;
            };
            for entry in entries.filter_map(Result::ok) {
                self.collect(&entry.path(), depth + 1, seen, files);
            }
        } else if path.is_file() {
            files.push(path.to_path_buf());
        }
    }
}

/// The text inside an element, such as `<family>` or `<dir>`.
fn text_of(node: Node<'_, '_>) -> String {
    node.children()
        .filter(Node::is_text)
        .filter_map(|t| t.text())
        .collect()
}

/// The `<family>` children of `node`.
fn families_in(node: Node<'_, '_>) -> Vec<String> {
    node.children()
        .filter(|c| c.has_tag_name("family"))
        .map(|c| text_of(c).trim().to_owned())
        .collect()
}

fn alias_rule(node: Node<'_, '_>) -> Option<Rule> {
    let family = node.children().find(|c| c.has_tag_name("family"))?;
    let mut edits = Vec::new();
    for (tag, mode) in [
        ("prefer", Mode::Prepend),
        ("accept", Mode::Append),
        ("default", Mode::AppendLast),
    ] {
        for child in node.children().filter(|c| c.has_tag_name(tag)) {
            edits.push((mode, families_in(child)));
        }
    }
    Some(Rule {
        tests: vec![text_of(family).trim().to_owned()],
        edits,
    })
}

/// A `<match target="pattern">` whose tests all compare the family for equality, and its family
/// edits. Any other test makes the rule one this backend does not apply.
fn match_rule(node: Node<'_, '_>) -> Option<Rule> {
    if node.attribute("target").is_some_and(|t| t != "pattern") {
        return None;
    }
    let mut rule = Rule::default();
    for child in node.children().filter(Node::is_element) {
        match child.tag_name().name() {
            "test" => {
                let family_eq = child.attribute("name") == Some("family")
                    && child.attribute("compare").is_none_or(|c| c == "eq")
                    && child.attribute("qual").is_none_or(|q| q == "any");
                let value = child.children().find(|c| c.has_tag_name("string"))?;
                if !family_eq {
                    return None;
                }
                rule.tests.push(text_of(value).trim().to_owned());
            }
            "edit" if child.attribute("name") == Some("family") => {
                let mode = Mode::parse(child.attribute("mode").unwrap_or("assign"))?;
                let values = child
                    .children()
                    .filter(|c| c.has_tag_name("string"))
                    .map(|c| text_of(c).trim().to_owned())
                    .collect();
                rule.edits.push((mode, values));
            }
            _ => {}
        }
    }
    (!rule.edits.is_empty()).then_some(rule)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(alloc::format!(
            "fontique-fontconf-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temporary directory");
        dir
    }

    fn env_for(dir: &Path) -> Env {
        Env {
            home: Some(dir.join("home")),
            cwd: Some(dir.to_path_buf()),
            ..Env::default()
        }
    }

    fn strings(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn aliases_order_the_generic_list() {
        let dir = temp_dir("alias");
        let conf = dir.join("fonts.conf");
        std::fs::write(
            &conf,
            r#"<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig>
  <alias><family>sans-serif</family>
    <prefer><family>Alpha Sans</family><family>Beta Sans</family></prefer>
    <accept><family>Gamma</family></accept>
    <default><family>Last Resort</family></default>
  </alias>
  <alias><family>system-ui</family><default><family>sans-serif</family></default></alias>
</fontconfig>"#,
        )
        .expect("write fonts.conf");
        let config = Config::load(&conf, &env_for(&dir));
        assert_eq!(
            config.families_for("sans-serif"),
            strings(&["Alpha Sans", "Beta Sans", "sans-serif", "Gamma", "Last Resort"]),
            "prefer goes before the family, accept after it, default last"
        );
        // Rules apply in file order: system-ui gains sans-serif after the sans-serif alias ran.
        assert_eq!(
            config.families_for("system-ui"),
            strings(&["system-ui", "sans-serif"]),
            "a later alias does not see rules that came before it"
        );
    }

    #[test]
    fn includes_dirs_and_selectfont() {
        let dir = temp_dir("include");
        let confd = dir.join("conf.d");
        std::fs::create_dir_all(&confd).expect("conf.d");
        std::fs::write(
            dir.join("fonts.conf"),
            r#"<fontconfig>
  <dir>/opt/fonts</dir>
  <dir prefix="xdg">fonts</dir>
  <dir>~/.fonts</dir>
  <dir prefix="relative">local</dir>
  <include ignore_missing="yes">conf.d</include>
  <include ignore_missing="yes">missing.conf</include>
  <selectfont><rejectfont><glob>*/bad/*</glob></rejectfont>
    <acceptfont><glob>*/bad/keep.ttf</glob></acceptfont></selectfont>
</fontconfig>"#,
        )
        .expect("write fonts.conf");
        // Only files starting with a digit and ending in .conf are read, in name order.
        std::fs::write(
            confd.join("20-b.conf"),
            "<fontconfig><dir>/second</dir></fontconfig>",
        )
        .expect("write 20-b.conf");
        std::fs::write(
            confd.join("10-a.conf"),
            "<fontconfig><dir>/first</dir></fontconfig>",
        )
        .expect("write 10-a.conf");
        std::fs::write(
            confd.join("README"),
            "<fontconfig><dir>/never</dir></fontconfig>",
        )
        .expect("write README");
        let env = env_for(&dir);
        let config = Config::load(&dir.join("fonts.conf"), &env);
        let home = dir.join("home");
        assert_eq!(
            config.dirs,
            vec![
                PathBuf::from("/opt/fonts"),
                home.join(".local/share/fonts"),
                home.join(".fonts"),
                dir.join("local"),
                PathBuf::from("/first"),
                PathBuf::from("/second"),
            ],
            "directories in file order, includes expanded in place"
        );
        assert!(
            config.rejected(Path::new("/usr/share/fonts/bad/x.ttf")),
            "a rejected glob drops the file"
        );
        assert!(
            !config.rejected(Path::new("/usr/share/fonts/bad/keep.ttf")),
            "an accepted glob keeps it"
        );
        assert!(
            !config.rejected(Path::new("/usr/share/fonts/good/x.ttf")),
            "other files are kept"
        );
    }

    #[test]
    fn match_rules_edit_the_family_list() {
        let dir = temp_dir("match");
        let conf = dir.join("fonts.conf");
        std::fs::write(
            &conf,
            r#"<fontconfig>
  <match target="pattern">
    <test qual="any" name="family"><string>monospace</string></test>
    <edit name="family" mode="prepend" binding="strong"><string>Mono One</string></edit>
    <edit name="family" mode="append"><string>Mono Two</string></edit>
  </match>
  <match target="pattern">
    <test name="lang" compare="contains"><string>ja</string></test>
    <edit name="family" mode="prepend"><string>Never</string></edit>
  </match>
  <match target="font">
    <edit name="family" mode="assign"><string>Never</string></edit>
  </match>
  <match>
    <edit name="family" mode="append_last"><string>Everywhere</string></edit>
  </match>
</fontconfig>"#,
        )
        .expect("write fonts.conf");
        let config = Config::load(&conf, &env_for(&dir));
        assert_eq!(
            config.families_for("monospace"),
            strings(&["Mono One", "monospace", "Mono Two", "Everywhere"]),
            "family tests apply; language tests and font-target rules are skipped"
        );
        assert_eq!(
            config.families_for("serif"),
            strings(&["serif", "Everywhere"]),
            "a rule without tests applies to every list"
        );
    }

    #[test]
    fn edit_modes() {
        let rule = |tests: &[&str], mode, values: &[&str]| Rule {
            tests: strings(tests),
            edits: vec![(mode, strings(values))],
        };
        let run = |r: &Rule| {
            let mut list = strings(&["a", "b", "c"]);
            r.apply(&mut list);
            list
        };
        assert_eq!(
            run(&rule(&["b"], Mode::Assign, &["x", "y"])),
            strings(&["a", "x", "y", "c"]),
            "assign replaces the matched family"
        );
        assert_eq!(
            run(&rule(&[], Mode::Assign, &["x"])),
            strings(&["x"]),
            "assign without a test replaces the list"
        );
        assert_eq!(
            run(&rule(&["b"], Mode::AssignReplace, &["x"])),
            strings(&["x"]),
            "assign_replace replaces the list"
        );
        assert_eq!(
            run(&rule(&["b"], Mode::Prepend, &["x"])),
            strings(&["a", "x", "b", "c"]),
            "prepend goes before the match"
        );
        assert_eq!(
            run(&rule(&["b"], Mode::PrependFirst, &["x"])),
            strings(&["x", "a", "b", "c"]),
            "prepend_first goes first"
        );
        assert_eq!(
            run(&rule(&["b"], Mode::Append, &["x"])),
            strings(&["a", "b", "x", "c"]),
            "append goes after the match"
        );
        assert_eq!(
            run(&rule(&["b"], Mode::AppendLast, &["x"])),
            strings(&["a", "b", "c", "x"]),
            "append_last goes last"
        );
        assert_eq!(
            run(&rule(&["b"], Mode::Delete, &[])),
            strings(&["a", "c"]),
            "delete removes the match"
        );
        assert_eq!(
            run(&rule(&["b"], Mode::DeleteAll, &[])),
            Vec::<String>::new(),
            "delete_all empties the list"
        );
        assert_eq!(
            run(&rule(&["z"], Mode::Prepend, &["x"])),
            strings(&["a", "b", "c"]),
            "a failed test changes nothing"
        );
        assert_eq!(
            run(&rule(&["B"], Mode::Append, &["x"])),
            strings(&["a", "b", "x", "c"]),
            "family names compare without case"
        );
    }

    #[test]
    fn globs() {
        assert!(glob_matches("*.pcf.gz", "/x/y.pcf.gz"), "star spans directories");
        assert!(glob_matches("/a/?.ttf", "/a/b.ttf"), "question mark is one character");
        assert!(!glob_matches("/a/?.ttf", "/a/bc.ttf"), "and only one");
        assert!(glob_matches("*", ""), "star matches nothing too");
        assert!(!glob_matches("*.otf", "/a/b.ttf"), "suffix must match");
    }

    #[test]
    fn config_file_location() {
        let env = Env::default();
        assert_eq!(
            env.config_file(),
            PathBuf::from("/etc/fonts/fonts.conf"),
            "the default configuration file"
        );
        let env = Env {
            config_path: Some("/cfg".into()),
            config_file: Some("other.conf".into()),
            ..Env::default()
        };
        assert_eq!(
            env.config_file(),
            PathBuf::from("/cfg/other.conf"),
            "FONTCONFIG_FILE relative to FONTCONFIG_PATH"
        );
        let env = Env {
            config_file: Some("/abs/fonts.conf".into()),
            ..Env::default()
        };
        assert_eq!(
            env.config_file(),
            PathBuf::from("/abs/fonts.conf"),
            "an absolute FONTCONFIG_FILE stands alone"
        );
    }

    #[test]
    fn missing_configuration_scans_default_dirs() {
        let dir = temp_dir("missing");
        let config = Config::load(&dir.join("nothing.conf"), &env_for(&dir));
        assert!(
            config.dirs.starts_with(&[PathBuf::from("/usr/share/fonts")]),
            "with no configuration the default directories are scanned"
        );
        // Whatever this machine has installed, building the font tables must not fail, and every
        // text generic family is filled when any font is found.
        let fonts = SystemFonts::from_config(&Config::load(
            &Env::from_process().config_file(),
            &Env::from_process(),
        ));
        if !fonts.family_map.is_empty() {
            assert!(
                !fonts
                    .generic_families
                    .get(GenericFamily::SansSerif)
                    .is_empty(),
                "sans-serif has members when fonts are installed"
            );
        }
    }
}
