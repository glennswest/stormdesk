//! The application menu's file (MENU-002): the favourites, and how often each app was started, which
//! ranks a search (MENU-005). The shell reads it at start and writes it when either changes.
//!
//! It is `$XDG_CONFIG_HOME/stormdesk/menu.toml`:
//!
//! ```toml
//! favourites = ["org.example.Editor.desktop"]
//!
//! [launches]
//! "org.example.Editor.desktop" = 3
//! ```
//!
//! Apps are named by their desktop-file ID.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The menu's file under a configuration directory (`$XDG_CONFIG_HOME`).
pub fn user_file(config_home: &Path) -> PathBuf {
    config_home.join("stormdesk").join("menu.toml")
}

/// Favourites and launch counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MenuFile {
    #[serde(default)]
    pub favourites: Vec<String>,
    #[serde(default)]
    pub launches: BTreeMap<String, u32>,
}

/// What the menu starts with where there is no file.
impl Default for MenuFile {
    fn default() -> Self {
        Self {
            favourites: vec![
                "stormdesk-terminal.desktop".into(),
                "stormdesk-settings.desktop".into(),
            ],
            launches: BTreeMap::new(),
        }
    }
}

/// A menu file that does not parse.
#[derive(Debug, thiserror::Error)]
#[error("menu file: {0}")]
pub struct MenuFileError(String);

impl MenuFile {
    pub fn parse(text: &str) -> Result<Self, MenuFileError> {
        toml::from_str(text).map_err(|e| MenuFileError(e.to_string()))
    }

    pub fn to_text(&self) -> Result<String, MenuFileError> {
        toml::to_string(self).map_err(|e| MenuFileError(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let f = MenuFile {
            favourites: vec!["a.b.desktop".into()],
            launches: [("a.b.desktop".to_owned(), 2)].into(),
        };
        assert_eq!(MenuFile::parse(&f.to_text().unwrap()).unwrap(), f);
        assert!(MenuFile::parse("").unwrap().favourites.is_empty());
        assert!(MenuFile::parse("favourites = 3").is_err());
    }
}
