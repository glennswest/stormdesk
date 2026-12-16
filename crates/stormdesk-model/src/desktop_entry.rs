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
    pub startup_wm_class: Option<String>,
    pub no_display: bool,
    pub hidden: bool,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
    pub actions: Vec<String>,
}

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

        let localized = |key: &str| -> Option<String> {
            if let Some(loc) = locale {
                if let Some(v) = kv.get(format!("{key}[{loc}]").as_str()) {
                    return Some((*v).to_string());
                }
                if let Some(lang) = loc.split(['_', '.', '@']).next()
                    && let Some(v) = kv.get(format!("{key}[{lang}]").as_str())
                {
                    return Some((*v).to_string());
                }
            }
            kv.get(key).map(|v| (*v).to_string())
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
            startup_wm_class: kv.get("StartupWMClass").map(|v| (*v).to_string()),
            no_display: flag("NoDisplay"),
            hidden: flag("Hidden"),
            only_show_in: list("OnlyShowIn"),
            not_show_in: list("NotShowIn"),
            actions: list("Actions"),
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

    /// Basename of the executable in `Exec`, without field codes.
    pub fn exec_basename(&self) -> Option<&str> {
        let first = self.exec.as_deref()?.split_whitespace().next()?;
        Some(first.rsplit('/').next().unwrap_or(first))
    }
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

    #[test]
    fn parses_main_group_only() {
        let e = DesktopEntry::parse("editor.desktop", EDITOR, None).unwrap();
        assert_eq!(e.name, "Text Editor");
        assert_eq!(e.keywords, vec!["notepad", "text"]);
        assert_eq!(e.categories, vec!["Utility", "TextEditor"]);
        assert_eq!(e.exec_basename(), Some("editor"));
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
    fn rejects_non_application() {
        let t = "[Desktop Entry]\nType=Link\nName=x\n";
        assert_eq!(
            DesktopEntry::parse("x", t, None),
            Err(ParseError::NotApplication)
        );
    }
}
