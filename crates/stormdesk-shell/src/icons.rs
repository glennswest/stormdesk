//! The pictures of apps (WLIST-001, MENU-002): found by the model's
//! [`IconTheme`](stormdesk_model::icon_theme::IconTheme), read once, and kept.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use slint::Image;
use stormdesk_model::apps::GENERIC_ICON;
use stormdesk_model::icon_theme::{IconTheme, icon_dirs};
use stormdesk_platform::picture;
use tracing::debug;

/// How large an icon is drawn, in logical px: `icon-size` in `ui/shell.slint`.
const SIZE: f64 = 20.0;

/// The directories of icons the environment names.
pub fn dirs() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var(k).ok();
    icon_dirs(
        env("XDG_DATA_HOME").as_deref(),
        env("HOME").as_deref(),
        env("XDG_DATA_DIRS").as_deref(),
    )
}

/// The icons for one size on the screen.
#[derive(Debug)]
pub(crate) struct Icons {
    bases: Vec<PathBuf>,
    /// The size in physical pixels.
    size: u32,
    theme: IconTheme,
    known: RefCell<HashMap<String, Image>>,
}

impl Icons {
    /// Those below `bases`, for outputs of `scale`.
    pub(crate) fn new(bases: Vec<PathBuf>, scale: f64) -> Self {
        let size = physical(scale);
        let theme = IconTheme::load(
            &bases,
            size,
            |p| std::fs::read_to_string(p).ok(),
            Path::is_dir,
        );
        Self {
            bases,
            size,
            theme,
            known: RefCell::default(),
        }
    }

    /// Whether they are the right size for `scale`.
    pub(crate) fn fit(&self, scale: f64) -> bool {
        self.size == physical(scale)
    }

    /// The same looked for again: apps came or went, or the scale is another.
    pub(crate) fn again(&self, scale: Option<f64>) -> Self {
        let scale = scale.unwrap_or(f64::from(self.size) / SIZE);
        Self::new(self.bases.clone(), scale)
    }

    /// The picture of `icon`, or of any application where it has none that can be read.
    pub(crate) fn get(&self, icon: &str) -> Image {
        if let Some(image) = self.known.borrow().get(icon) {
            return image.clone();
        }
        let image = self.read(icon).unwrap_or_else(|| {
            debug!(icon, "no picture of this name");
            if icon == GENERIC_ICON {
                Image::default()
            } else {
                self.get(GENERIC_ICON)
            }
        });
        self.known
            .borrow_mut()
            .insert(icon.to_owned(), image.clone());
        image
    }

    fn read(&self, icon: &str) -> Option<Image> {
        picture::read(&self.theme.find(icon, Path::is_file)?, self.size)
    }
}

/// [`SIZE`] in physical pixels.
fn physical(scale: f64) -> u32 {
    // Scales are between 0.5 and some 10, so this fits.
    (SIZE * scale).round().clamp(1.0, 1024.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// THEME-005-b: our own icon by its name, and the generic one for a name nobody has.
    #[test]
    fn theme_005_b_every_app_has_a_picture() {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icons");
        let icons = Icons::new(vec![assets], 1.0);
        let terminal = icons.get("utilities-terminal");
        let generic = icons.get(GENERIC_ICON);
        assert!(terminal.size().width > 0 && generic.size().width > 0);
        assert!(terminal != generic);
        assert!(icons.get("nobody-has-this") == generic);
        assert_eq!(Icons::new(Vec::new(), 1.0).get("x").size().width, 0);
        assert!(icons.fit(1.0) && !icons.fit(2.0) && icons.again(Some(2.0)).fit(2.0));
    }
}
