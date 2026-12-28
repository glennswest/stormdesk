//! THEME-010: the operating system's name and logo, for the screens that say what machine this is.

use std::path::{Path, PathBuf};

use slint::Image;
use stormdesk_model::icon_theme::{IconTheme, icon_dirs};
use stormdesk_model::os::{FILES, OsRelease};
use tracing::warn;

use crate::picture;

/// How large the logo is on the boot screen, in logical px: `logo-size` in `ui/boot.slint`.
const LOGO: u32 = 64;

/// The operating system this runs on.
#[derive(Debug, Default, Clone)]
pub struct Os {
    release: OsRelease,
    logo: Image,
}

thread_local! {
    static THIS: Os = Os::read(Path::new("/"));
}

impl Os {
    /// This machine's, read once: `stormdesk-early` has no files left later (BOOT-009).
    pub fn this() -> Self {
        THIS.with(Clone::clone)
    }

    /// The one whose files are below `root`.
    fn read(root: &Path) -> Self {
        let below = |p: &Path| root.join(p.strip_prefix("/").unwrap_or(p));
        let text = FILES
            .iter()
            .find_map(|f| std::fs::read_to_string(below(Path::new(f))).ok());
        let release = OsRelease::parse(&text.unwrap_or_default());
        let find = |icon: &str| -> Option<Image> {
            // The system's own places, not the user's: the logo is not theirs to choose.
            let bases: Vec<PathBuf> = icon_dirs(None, None, None)
                .iter()
                .map(|d| below(d))
                .collect();
            let text = |p: &Path| std::fs::read_to_string(p).ok();
            let theme = IconTheme::load(&bases, LOGO, text, Path::is_dir);
            let path = if icon.starts_with('/') {
                Some(below(Path::new(icon)))
            } else {
                theme.find(icon, Path::is_file)
            };
            picture::read(&path?, LOGO)
        };
        let logo = release.logo().and_then(|icon| {
            let logo = find(icon);
            if logo.is_none() {
                warn!(icon, "the operating system's logo cannot be shown");
            }
            logo
        });
        let logo = logo.unwrap_or_default();
        Self { release, logo }
    }

    /// Whether it has a name of its own; else it is called what the desktop is.
    pub fn is_named(&self) -> bool {
        self.release.is_named()
    }

    pub fn name(&self) -> &str {
        self.release.name()
    }

    /// The name with the version, where it says one.
    pub fn full_name(&self) -> &str {
        self.release.full_name()
    }

    /// Its logo, empty where there is none that can be shown.
    pub fn logo(&self) -> Image {
        self.logo.clone()
    }
}

/// Tell a window which operating system it is on: its `Product` global (`product.slint`), which each
/// crate's Slint code has as a type of its own.
#[macro_export]
macro_rules! show_os {
    ($window:expr, $product:ty) => {{
        let os = $crate::os::Os::this();
        let product = ::slint::ComponentHandle::global::<$product>($window);
        product.set_named(os.is_named());
        product.set_name(os.name().into());
        product.set_full_name(os.full_name().into());
        product.set_logo(os.logo());
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGO_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#7a3fd0"/></svg>"##;

    /// THEME-010-b.
    #[test]
    fn theme_010_b_the_logo_by_name_and_by_path() {
        let root = std::env::temp_dir().join(format!("stormdesk-os-{}", std::process::id()));
        for dir in ["etc", "usr/lib", "usr/share/pixmaps", "opt"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let write = |file: &str, text: &str| std::fs::write(root.join(file), text).unwrap();
        assert!(!Os::read(&root).is_named());

        write("usr/lib/os-release", "NAME=\"Some OS\"\nLOGO=some-os\n");
        // Without the picture there is still the name.
        let os = Os::read(&root);
        assert_eq!((os.name(), os.logo().size().width), ("Some OS", 0));
        write("usr/lib/os-release", "NAME=\"Some OS\"\nLOGO=broken\n");
        write("usr/share/pixmaps/broken.svg", "not a picture");
        assert_eq!(Os::read(&root).logo().size().width, 0);
        write("usr/lib/os-release", "NAME=\"Some OS\"\nLOGO=some-os\n");
        write("usr/share/pixmaps/some-os.svg", LOGO_SVG);
        assert_eq!(Os::read(&root).logo().size().width, 64);

        // The administrator's file comes first.
        write("etc/os-release", "NAME=Other\nLOGO=/opt/other.svg\n");
        write("opt/other.svg", LOGO_SVG);
        let os = Os::read(&root);
        assert_eq!((os.name(), os.logo().size().width), ("Other", 64));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
