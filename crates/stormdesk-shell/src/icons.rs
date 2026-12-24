//! The pictures of apps (WLIST-001, MENU-002): found by the model's
//! [`IconTheme`](stormdesk_model::icon_theme::IconTheme), read once, and kept.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use stormdesk_model::apps::GENERIC_ICON;
use stormdesk_model::icon_theme::{IconTheme, icon_dirs};
use tracing::debug;

/// How large an icon is drawn, in logical px: `icon-size` in `ui/shell.slint`.
const SIZE: f64 = 20.0;

/// A larger file is no icon.
const MAX_BYTES: u64 = 4 << 20;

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
        let path = self.theme.find(icon, Path::is_file)?;
        if std::fs::metadata(&path).ok()?.len() > MAX_BYTES {
            return None;
        }
        let image = Image::load_from_path(&path).ok()?;
        if path.extension().is_some_and(|e| e == "svg") {
            // Drawn at the size it is shown at.
            return Some(image);
        }
        // The renderer takes the nearest pixel, which leaves a larger picture ragged.
        Some(shrunk(&image.to_rgba8()?, self.size).map_or(image, Image::from_rgba8_premultiplied))
    }
}

/// [`SIZE`] in physical pixels.
fn physical(scale: f64) -> u32 {
    // Scales are between 0.5 and some 10, so this fits.
    (SIZE * scale).round().clamp(1.0, 1024.0) as u32
}

/// `from` made to fit `size` × `size`, each pixel the mean of those it covers, premultiplied. `None`
/// for one that fits already.
fn shrunk(
    from: &SharedPixelBuffer<Rgba8Pixel>,
    size: u32,
) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let (w, h) = (from.width(), from.height());
    let longest = w.max(h);
    if longest <= size || w == 0 || h == 0 {
        return None;
    }
    let scaled = |v: u32| {
        let v = (u64::from(v) * u64::from(size)).div_ceil(u64::from(longest));
        u32::try_from(v).unwrap_or(size).max(1)
    };
    let (to_w, to_h) = (scaled(w), scaled(h));
    // The pixels of a side of `of` that pixel `i` of `to` covers.
    let covers = |i: u32, of: u32, to: u32| {
        let at = |i: u32| u64::from(i) * u64::from(of);
        let (start, end) = (at(i) / u64::from(to), at(i + 1).div_ceil(u64::from(to)));
        start as usize..end as usize
    };
    let pixels = from.as_slice();
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(to_w, to_h);
    for (i, to) in (0u32..).zip(out.make_mut_slice()) {
        let (x, y) = (i % to_w, i / to_w);
        let mut sum = [0u64; 4];
        let mut count = 0;
        for row in covers(y, h, to_h) {
            let line = row * w as usize;
            for column in covers(x, w, to_w) {
                let p = pixels[line + column];
                let a = u64::from(p.a);
                sum[0] += u64::from(p.r) * a;
                sum[1] += u64::from(p.g) * a;
                sum[2] += u64::from(p.b) * a;
                sum[3] += a;
                count += 1;
            }
        }
        // Means of values up to 255.
        let colour = |s: u64| (s / (255 * count)) as u8;
        *to = Rgba8Pixel {
            r: colour(sum[0]),
            g: colour(sum[1]),
            b: colour(sum[2]),
            a: (sum[3] / count) as u8,
        };
    }
    Some(out)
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

    #[test]
    fn a_large_picture_is_averaged() {
        let mut from = SharedPixelBuffer::<Rgba8Pixel>::new(80, 40);
        // Every other column is opaque white, the rest is transparent.
        for (i, p) in from.make_mut_slice().iter_mut().enumerate() {
            let v = if i % 2 == 0 { 255 } else { 0 };
            *p = Rgba8Pixel::new(v, v, v, v);
        }
        let to = shrunk(&from, 20).unwrap();
        assert_eq!((to.width(), to.height()), (20, 10));
        let half = Rgba8Pixel::new(127, 127, 127, 127);
        assert!(to.as_slice().iter().all(|p| *p == half));
        assert!(shrunk(&from, 80).is_none());
    }
}
