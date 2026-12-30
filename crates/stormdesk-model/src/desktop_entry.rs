//! Minimal XDG Desktop Entry parser (Desktop Entry Specification 1.5), enough for MENU and WLIST.
//! Locale handling: picks `Key[lang_COUNTRY]`, then `Key[lang]`, then `Key`.

use std::collections::HashMap;

pub const DESKTOP_NAME: &str = "stormdesk";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DesktopEntry {
    pub id: String,
    pub name: String,
    pub generic_name: Option<String>,
    pub keywords: Vec<String>,
    pub categories: Vec<String>,
    pub exec: Option<String>,
    pub icon: Option<String>,
    pub try_exec: Option<String>,
    /// `Terminal`: the program needs one to run in.
    pub terminal: bool,
    pub startup_wm_class: Option<String>,
    pub no_display: bool,
    pub hidden: bool,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
    pub actions: Vec<String>,
    /// The types it opens (SESS-010).
    pub mime_types: Vec<String>,
}

/// Before the command of a program that needs a terminal.
const TERMINAL: [&str; 2] = ["stormdesk-terminal", "-e"];

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ParseError {
    #[error("missing [Desktop Entry] group")]
    NoMainGroup,
    #[error("missing Name")]
    NoName,
    #[error("Type is not Application")]
    NotApplication,
}

fn split_list(v: &str) -> Vec<String> {
    v.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

impl DesktopEntry {
    /// Parse `text` as the entry with desktop-file ID `id` (e.g. `org.example.Editor.desktop`).
    /// Localized keys are matched to `locale` in the order [`locale_suffixes`] gives.
    pub fn parse(id: &str, text: &str, locale: Option<&str>) -> Result<Self, ParseError> {
        let mut in_main = false;
        let mut seen_main = false;
        let mut kv: HashMap<&str, &str> = HashMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                in_main = line == "[Desktop Entry]";
                seen_main |= in_main;
                continue;
            }
            if !in_main {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                kv.insert(k.trim(), v.trim());
            }
        }
        if !seen_main {
            return Err(ParseError::NoMainGroup);
        }
        if kv.get("Type").is_some_and(|t| *t != "Application") {
            return Err(ParseError::NotApplication);
        }

        let suffixes = locale.map(locale_suffixes).unwrap_or_default();
        let localized = |key: &str| -> Option<String> {
            suffixes
                .iter()
                .find_map(|s| kv.get(format!("{key}[{s}]").as_str()))
                .or_else(|| kv.get(key))
                .map(|v| (*v).to_string())
        };
        let flag = |key: &str| kv.get(key).is_some_and(|v| *v == "true");
        let list = |key: &str| kv.get(key).map(|v| split_list(v)).unwrap_or_default();

        Ok(Self {
            id: id.to_string(),
            name: localized("Name").ok_or(ParseError::NoName)?,
            generic_name: localized("GenericName"),
            keywords: localized("Keywords")
                .map(|v| split_list(&v))
                .unwrap_or_default(),
            categories: list("Categories"),
            exec: kv.get("Exec").map(|v| (*v).to_string()),
            icon: kv.get("Icon").map(|v| (*v).to_string()),
            try_exec: kv.get("TryExec").map(|v| (*v).to_string()),
            terminal: flag("Terminal"),
            startup_wm_class: kv.get("StartupWMClass").map(|v| (*v).to_string()),
            no_display: flag("NoDisplay"),
            hidden: flag("Hidden"),
            only_show_in: list("OnlyShowIn"),
            not_show_in: list("NotShowIn"),
            actions: list("Actions"),
            mime_types: list("MimeType"),
        })
    }

    /// MENU-011: whether this entry is shown in the menu, given a `TryExec` resolver.
    pub fn visible(&self, try_exec_ok: impl Fn(&str) -> bool) -> bool {
        if self.no_display || self.hidden {
            return false;
        }
        if !self.only_show_in.is_empty() && !self.only_show_in.iter().any(|d| d == DESKTOP_NAME) {
            return false;
        }
        if self.not_show_in.iter().any(|d| d == DESKTOP_NAME) {
            return false;
        }
        self.try_exec.as_deref().is_none_or(try_exec_ok)
    }

    /// Basename of the program `Exec` runs.
    pub fn exec_basename(&self) -> Option<String> {
        let program = self.arguments()?.into_iter().next()?;
        Some(program.rsplit('/').next().unwrap_or(&program).to_string())
    }

    /// The command line `Exec` gives, to start the application with no files (WLIST-004): split
    /// into arguments as the specification's quoting rules say, with the field codes for files
    /// and URLs dropped, `%i` as `--icon <Icon>`, `%c` as the name and `%%` as `%`. `None` when
    /// there is no `Exec` or it does not parse (an unclosed quote). A program that needs a
    /// terminal gets ours (MENU-013).
    pub fn command(&self) -> Option<Vec<String>> {
        self.in_terminal(self.arguments()?)
    }

    /// The command line that opens a URL, or a file by its URL and its path (SESS-010). An `Exec` that has
    /// no place for either gets it at its end. `None` as for [`Self::command`], and for a URL that is not
    /// a file where files are all it takes.
    pub fn command_for(&self, target: Option<(&str, Option<&str>)>) -> Option<Vec<String>> {
        let Some((url, path)) = target else {
            return self.command();
        };
        let args = split_exec(&unescape(self.exec.as_deref()?))?;
        let mut out = Vec::with_capacity(args.len() + 1);
        let mut given = false;
        for arg in &args {
            // Alone or in a longer argument, as `--url=%u`.
            let (filled, has) = fill_target(arg, url, path)?;
            if has {
                out.push(filled);
            } else {
                out.extend(self.argument(arg));
            }
            given |= has;
        }
        if !given {
            out.push(path.unwrap_or(url).to_owned());
        }
        self.in_terminal(out)
    }

    fn in_terminal(&self, program: Vec<String>) -> Option<Vec<String>> {
        if !self.terminal {
            return Some(program);
        }
        let terminal = TERMINAL.map(str::to_owned);
        Some(terminal.into_iter().chain(program).collect())
    }

    /// What `Exec` says, without a terminal.
    fn arguments(&self) -> Option<Vec<String>> {
        let args = split_exec(&unescape(self.exec.as_deref()?))?;
        let mut out = Vec::with_capacity(args.len());
        for arg in &args {
            out.extend(self.argument(arg));
        }
        (!out.is_empty()).then_some(out)
    }

    /// What one argument of `Exec` stands for, without files.
    fn argument(&self, arg: &str) -> Vec<String> {
        match arg {
            "%i" => match self.icon.as_deref().filter(|i| !i.is_empty()) {
                Some(icon) => vec!["--icon".to_string(), icon.to_string()],
                None => Vec::new(),
            },
            "%c" => vec![self.name.clone()],
            "%f" | "%F" | "%u" | "%U" | "%k" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m" => {
                Vec::new()
            }
            _ => {
                let a = expand_codes(arg, &self.name);
                if a.is_empty() && !arg.is_empty() {
                    Vec::new()
                } else {
                    vec![a]
                }
            }
        }
    }
}

/// The escapes every string value may hold: `\s`, `\n`, `\t`, `\r` and `\\`.
fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Split an `Exec` value into arguments: spaces separate them outside double quotes; inside, a
/// backslash takes the next character as it is.
fn split_exec(v: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut cur: Option<String> = None;
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let arg = cur.get_or_insert_with(String::new);
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => arg.push(chars.next()?),
                        other => arg.push(other),
                    }
                }
            }
            c if c.is_whitespace() => {
                if let Some(a) = cur.take() {
                    args.push(a);
                }
            }
            c => cur.get_or_insert_with(String::new).push(c),
        }
    }
    args.extend(cur);
    Some(args)
}

/// `arg` with the file's path or the URL where its codes ask for them, and whether one did. `None` where a
/// path is asked for and there is none.
fn fill_target(arg: &str, url: &str, path: Option<&str>) -> Option<(String, bool)> {
    let (mut out, mut has) = (String::with_capacity(arg.len()), false);
    let mut chars = arg.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('f' | 'F') => {
                out.push_str(path?);
                has = true;
            }
            Some('u' | 'U') => {
                out.push_str(url);
                has = true;
            }
            Some('%') => out.push('%'),
            _ => {}
        }
    }
    Some((out, has))
}

/// Field codes inside an argument: `%%` is `%`, `%c` the name, any other is dropped.
fn expand_codes(arg: &str, name: &str) -> String {
    let mut out = String::with_capacity(arg.len());
    let mut chars = arg.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some('c') => out.push_str(name),
            _ => {}
        }
    }
    out
}

/// The `[locale]` suffixes to try for a POSIX locale `lang_COUNTRY.ENCODING@MODIFIER`, most specific
/// first, as the Desktop Entry Specification's localized-keys rules give them: the encoding is
/// dropped, then `lang_COUNTRY@MODIFIER`, `lang_COUNTRY`, `lang@MODIFIER`, `lang`. The unlocalized
/// key comes after all of them.
pub fn locale_suffixes(locale: &str) -> Vec<String> {
    let (rest, modifier) = match locale.split_once('@') {
        Some((r, m)) if !m.is_empty() => (r, Some(m)),
        Some((r, _)) => (r, None),
        None => (locale, None),
    };
    let rest = rest.split('.').next().unwrap_or(rest);
    let (lang, country) = match rest.split_once('_') {
        Some((l, c)) if !c.is_empty() => (l, Some(c)),
        Some((l, _)) => (l, None),
        None => (rest, None),
    };
    if lang.is_empty() || lang == "C" || lang == "POSIX" {
        return vec![];
    }
    let mut out = Vec::with_capacity(4);
    if let (Some(c), Some(m)) = (country, modifier) {
        out.push(format!("{lang}_{c}@{m}"));
    }
    if let Some(c) = country {
        out.push(format!("{lang}_{c}"));
    }
    if let Some(m) = modifier {
        out.push(format!("{lang}@{m}"));
    }
    out.push(lang.to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const EDITOR: &str = "\
[Desktop Entry]
Type=Application
Name=Text Editor
Name[de]=Texteditor
GenericName=Editor
Keywords=notepad;text;
Categories=Utility;TextEditor;
Exec=/usr/bin/editor %U
Icon=text-editor

[Desktop Action new-window]
Name=New Window
";

    /// SESS-010: where an entry's command wants what it opens.
    #[test]
    fn a_target_goes_where_exec_asks_for_it() {
        let command = |exec: &str, path| {
            let text = format!("[Desktop Entry]\nType=Application\nName=x\nExec={exec}\n");
            let entry = DesktopEntry::parse("x.desktop", &text, None).unwrap();
            entry.command_for(Some(("file:///a%20b", path)))
        };
        let is = |args: &[&str]| Some(args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
        let path = Some("/a b");
        assert_eq!(command("x %U -n", path), is(&["x", "file:///a%20b", "-n"]));
        assert_eq!(
            command("x --in=%f 5%%", path),
            is(&["x", "--in=/a b", "5%"])
        );
        assert_eq!(command("x %i", path), is(&["x", "/a b"]));
        assert_eq!(command("x %f", None), None);
        assert_eq!(command("x", None), is(&["x", "file:///a%20b"]));
    }

    #[test]
    fn parses_main_group_only() {
        let e = DesktopEntry::parse("editor.desktop", EDITOR, None).unwrap();
        assert_eq!(e.name, "Text Editor");
        assert_eq!(e.keywords, vec!["notepad", "text"]);
        assert_eq!(e.categories, vec!["Utility", "TextEditor"]);
        assert_eq!(e.exec_basename().as_deref(), Some("editor"));
    }

    /// MENU-013-a.
    #[test]
    fn menu_013_a_a_program_in_a_terminal() {
        let text =
            "[Desktop Entry]\nType=Application\nName=Monitor\nExec=/usr/bin/monitor --all %f\n";
        let command = |extra: &str| {
            let e = DesktopEntry::parse("m.desktop", &format!("{text}{extra}"), None).unwrap();
            assert_eq!(e.exec_basename().as_deref(), Some("monitor"));
            e.command().unwrap()
        };
        assert_eq!(command("Terminal=false\n"), ["/usr/bin/monitor", "--all"]);
        assert_eq!(
            command("Terminal=true\n"),
            ["stormdesk-terminal", "-e", "/usr/bin/monitor", "--all"]
        );
    }

    #[test]
    fn locale_suffix_order() {
        assert_eq!(locale_suffixes("de_DE.UTF-8"), ["de_DE", "de"]);
        assert_eq!(
            locale_suffixes("sr_RS.UTF-8@latin"),
            ["sr_RS@latin", "sr_RS", "sr@latin", "sr"]
        );
        assert_eq!(locale_suffixes("ca@valencia"), ["ca@valencia", "ca"]);
        assert_eq!(locale_suffixes("fr"), ["fr"]);
        assert!(locale_suffixes("C.UTF-8").is_empty());
        assert!(locale_suffixes("POSIX").is_empty());
    }

    /// Review finding 5de40de5ecbf: the country-specific key wins over the language-only key for an
    /// encoded locale.
    #[test]
    fn localized_name_prefers_country_for_encoded_locale() {
        let text = "[Desktop Entry]\nType=Application\nName=Files\nName[de]=Dateien\n\
                    Name[de_DE]=Dateien (DE)\nName[sr@latin]=Datoteke\n";
        let name = |loc: &str| {
            let entry = DesktopEntry::parse("f.desktop", text, Some(loc));
            entry.unwrap().name
        };
        assert_eq!(name("de_DE.UTF-8"), "Dateien (DE)");
        assert_eq!(name("de_AT.UTF-8"), "Dateien");
        assert_eq!(name("sr_RS.UTF-8@latin"), "Datoteke");
        assert_eq!(name("ja_JP.UTF-8"), "Files");
    }

    #[test]
    fn localized_name() {
        let e = DesktopEntry::parse("editor.desktop", EDITOR, Some("de_DE.UTF-8")).unwrap();
        assert_eq!(e.name, "Texteditor");
    }

    #[test]
    fn menu_011_visibility_rules() {
        let mut e = DesktopEntry::parse("editor.desktop", EDITOR, None).unwrap();
        assert!(e.visible(|_| true));
        e.no_display = true;
        assert!(!e.visible(|_| true));
        e.no_display = false;
        e.only_show_in = vec!["OtherDesktop".into()];
        assert!(!e.visible(|_| true));
        e.only_show_in = vec![DESKTOP_NAME.into()];
        assert!(e.visible(|_| true));
        e.try_exec = Some("missing-binary".into());
        assert!(!e.visible(|_| false));
    }

    #[test]
    fn exec_command_lines() {
        let cmd = |exec: &str| {
            let text =
                format!("[Desktop Entry]\nType=Application\nName=My App\nIcon=app\nExec={exec}\n");
            DesktopEntry::parse("a.desktop", &text, None)
                .unwrap()
                .command()
        };
        let v = |xs: &[&str]| Some(xs.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(cmd("editor %U"), v(&["editor"]));
        assert_eq!(
            cmd("viewer --new-window %f"),
            v(&["viewer", "--new-window"])
        );
        assert_eq!(
            cmd(r#""/opt/my app/run" "a \\"quoted\\" arg" %i %c"#),
            v(&[
                "/opt/my app/run",
                "a \"quoted\" arg",
                "--icon",
                "app",
                "My App"
            ])
        );
        assert_eq!(cmd("calc --rate=100%%"), v(&["calc", "--rate=100%"]));
        // General escapes come off first; a space that is not quoted still splits.
        assert_eq!(cmd(r"run\sthis"), v(&["run", "this"]));
        assert_eq!(cmd(r#""run\sthis""#), v(&["run this"]));
        assert_eq!(cmd(r#"broken "quote"#), None);
        assert_eq!(cmd("%U"), None);
        let e = DesktopEntry::parse(
            "a.desktop",
            "[Desktop Entry]\nType=Application\nName=x\nExec=\"/opt/view er/viewer\" -n\n",
            None,
        )
        .unwrap();
        assert_eq!(e.exec_basename().as_deref(), Some("viewer"));
    }

    #[test]
    fn rejects_non_application() {
        let t = "[Desktop Entry]\nType=Link\nName=x\n";
        assert_eq!(
            DesktopEntry::parse("x", t, None),
            Err(ParseError::NotApplication)
        );
    }
}
