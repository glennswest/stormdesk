//! THEME-004: the theme's colours for other toolkits, written under the user's configuration
//! directory whenever the colour scheme or the contrast changes: `gtk-3.0/gtk.css` and `gtk-4.0/gtk.css`, and
//! `stormdesk/qt-colors.conf`. A file is replaced only when it is absent or one we wrote (its
//! first line carries [`EXPORT_MARKER`]); a file the user wrote is left alone.

use std::path::{Path, PathBuf};

use stormdesk_proto::settings::{HIGH_CONTRAST, Value};
use stormdesk_theme::{Accent, EXPORT_MARKER, Palette, Variant, gtk_colors, palette, qt_colors};

use crate::portal::SCHEME_KEY;
use crate::store::Store;

/// The settings that the colours follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colours {
    pub variant: Variant,
    /// THEME-007.
    pub high_contrast: bool,
}

impl Colours {
    /// As `store` has them.
    pub fn of(store: &Store) -> Self {
        let is = |id, v: &Value| store.get(id).is_ok_and(|now| now == *v);
        Self {
            variant: if is(SCHEME_KEY, &Value::Str("dark".into())) {
                Variant::Dark
            } else {
                Variant::Light
            },
            high_contrast: is(HIGH_CONTRAST, &Value::Bool(true)),
        }
    }

    pub fn palette(self) -> Palette {
        if self.high_contrast {
            self.variant.high_contrast()
        } else {
            palette(self.variant, Accent::default())
        }
    }
}

/// The files for `colours`, by path under `config_home`.
pub fn files(config_home: &Path, colours: Colours) -> Vec<(PathBuf, String)> {
    let p = colours.palette();
    let gtk = gtk_colors(&p);
    vec![
        (config_home.join("gtk-3.0/gtk.css"), gtk.clone()),
        (config_home.join("gtk-4.0/gtk.css"), gtk),
        (config_home.join("stormdesk/qt-colors.conf"), qt_colors(&p)),
    ]
}

/// Whether `path` may be written: absent, or ours.
fn ours(path: &Path) -> std::io::Result<bool> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text
            .lines()
            .next()
            .is_some_and(|l| l.contains(EXPORT_MARKER))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        // Not text: not ours.
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => Ok(false),
        Err(e) => Err(e),
    }
}

/// Write the files for `colours`, skipping any the user wrote. Returns the files written.
pub fn write(config_home: &Path, colours: Colours) -> Vec<PathBuf> {
    let mut written = Vec::new();
    for (path, text) in files(config_home, colours) {
        match ours(&path) {
            Ok(true) => match crate::write_atomic(&path, &text) {
                Ok(()) => written.push(path),
                Err(e) => tracing::warn!(%e, file = %path.display(), "colour export not written"),
            },
            Ok(false) => {
                tracing::info!(file = %path.display(), "colour export left alone: the user's file");
            }
            Err(e) => tracing::warn!(%e, file = %path.display(), "colour export not read"),
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use stormdesk_theme::{DARK, HIGH_DARK, LIGHT};

    #[test]
    fn writes_ours_and_keeps_the_users() {
        let dir = std::env::temp_dir().join(format!("settingsd-exports-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // The user's own GTK 4 file.
        std::fs::create_dir_all(dir.join("gtk-4.0")).unwrap();
        std::fs::write(dir.join("gtk-4.0/gtk.css"), "window { margin: 1px; }\n").unwrap();

        let colours = |variant, high_contrast| Colours {
            variant,
            high_contrast,
        };
        let written = write(&dir, colours(Variant::Light, false));
        assert_eq!(
            written,
            [
                dir.join("gtk-3.0/gtk.css"),
                dir.join("stormdesk/qt-colors.conf")
            ]
        );
        let gtk3 = std::fs::read_to_string(dir.join("gtk-3.0/gtk.css")).unwrap();
        assert!(gtk3.contains(&format!("window_bg_color {};", LIGHT.surface[0].to_hex())));
        assert_eq!(
            std::fs::read_to_string(dir.join("gtk-4.0/gtk.css")).unwrap(),
            "window { margin: 1px; }\n"
        );

        // Dark replaces our files.
        write(&dir, colours(Variant::Dark, false));
        let gtk3 = std::fs::read_to_string(dir.join("gtk-3.0/gtk.css")).unwrap();
        assert!(gtk3.contains(&format!("window_bg_color {};", DARK.surface[0].to_hex())));
        let qt = std::fs::read_to_string(dir.join("stormdesk/qt-colors.conf")).unwrap();
        assert!(qt.contains(&format!("#ff{}", &DARK.surface[0].to_hex()[1..])));
        // THEME-007: so does high contrast.
        write(&dir, colours(Variant::Dark, true));
        let gtk3 = std::fs::read_to_string(dir.join("gtk-3.0/gtk.css")).unwrap();
        assert!(gtk3.contains(&format!(
            "window_bg_color {};",
            HIGH_DARK.surface[0].to_hex()
        )));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
