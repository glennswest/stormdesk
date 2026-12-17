//! The window list's file (WLIST-002, WLIST-008): the pinned apps and the order of the panel's
//! buttons, so both persist. The shell reads it at start and writes it when the user pins,
//! unpins or drags a button.
//!
//! It is `$XDG_CONFIG_HOME/stormdesk/window-list.toml`:
//!
//! ```toml
//! pinned = ["org.example.Files", "org.example.Terminal"]
//! order = ["org.example.Terminal", "org.example.Editor", "org.example.Files"]
//! ```
//!
//! App-ids are as the windows give them (xdg-shell `app_id`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The window-list file under a configuration directory (`$XDG_CONFIG_HOME`).
pub fn user_file(config_home: &Path) -> PathBuf {
    config_home.join("stormdesk").join("window-list.toml")
}

/// Pinned apps and the buttons' order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowListFile {
    #[serde(default)]
    pub pinned: Vec<String>,
    #[serde(default)]
    pub order: Vec<String>,
}

/// A window-list file that does not parse.
#[derive(Debug, thiserror::Error)]
#[error("window-list file: {0}")]
pub struct WindowListError(String);

impl WindowListFile {
    pub fn parse(text: &str) -> Result<Self, WindowListError> {
        toml::from_str(text).map_err(|e| WindowListError(e.to_string()))
    }

    pub fn to_text(&self) -> Result<String, WindowListError> {
        toml::to_string(self).map_err(|e| WindowListError(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let f = WindowListFile {
            pinned: vec!["files".into()],
            order: vec!["term".into(), "files".into()],
        };
        assert_eq!(WindowListFile::parse(&f.to_text().unwrap()).unwrap(), f);
        assert_eq!(
            WindowListFile::parse("").unwrap(),
            WindowListFile::default()
        );
        assert!(WindowListFile::parse("pinned = 3").is_err());
        assert!(WindowListFile::parse("other = []").is_err());
        assert_eq!(
            user_file(Path::new("/c")),
            PathBuf::from("/c/stormdesk/window-list.toml")
        );
    }
}
