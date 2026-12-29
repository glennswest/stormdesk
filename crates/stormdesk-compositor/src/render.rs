//! The compositor's own pictures, title bars and named cursors: made or loaded once, and kept for
//! whoever draws them ([`crate::display`]).
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;
use smithay::input::pointer::CursorIcon;
use smithay::utils::{Logical, Point};
use stormdesk_theme::{Background, LIGHT, Rgb, Variant};
use tracing::{debug, warn};

use crate::decoration::{Look, Sign, TITLE_BAR};
use crate::state::{CURSOR_SIZES, State};

/// The compositor's own pictures, kept between frames.
#[derive(Debug)]
pub struct Artwork {
    /// Title bars by window and scale, with what they show.
    titles: HashMap<(u64, u64), (Look, Arc<Picture>)>,
    /// The sign shown last, by scale.
    signs: HashMap<u64, (Sign, Arc<Picture>)>,
    /// The ring around the pointer, by scale.
    rings: HashMap<u64, Arc<Picture>>,
    cursors: Cursors,
    /// Backgrounds by output, light or dark.
    backgrounds: HashMap<String, (bool, Arc<Picture>)>,
}

impl Default for Artwork {
    fn default() -> Self {
        Self::new()
    }
}

impl Artwork {
    /// With the cursors of the user's theme.
    pub fn new() -> Self {
        Self {
            titles: HashMap::new(),
            signs: HashMap::new(),
            rings: HashMap::new(),
            cursors: Cursors::from_env(),
            backgrounds: HashMap::new(),
        }
    }

    /// Forget the pictures of windows and outputs that are gone.
    pub(crate) fn forget_closed(&mut self, state: &State) {
        self.titles
            .retain(|(window, _), _| state.has_window(*window));
        self.backgrounds.retain(|name, _| state.has_monitor(name));
    }

    /// The background of the output called `name`, which has `size` pixels.
    pub(crate) fn background(
        &mut self,
        name: &str,
        dark: bool,
        size: (i32, i32),
    ) -> Option<Arc<Picture>> {
        let fits = |(d, p): &(bool, Arc<Picture>)| *d == dark && p.pixels() == size;
        if !self.backgrounds.get(name).is_some_and(fits) {
            let argb = background(dark, size)?;
            let picture = Arc::new(Picture::new(argb, size, size)?);
            self.backgrounds.insert(name.to_owned(), (dark, picture));
        }
        self.backgrounds.get(name).map(|(_, p)| Arc::clone(p))
    }

    /// The title bar of `window`, looking like `look`, for an output at `scale`.
    pub(crate) fn title(
        &mut self,
        state: &State,
        window: u64,
        look: Look,
        scale: f64,
    ) -> Option<Arc<Picture>> {
        let key = (window, scale.to_bits());
        if self.titles.get(&key).is_none_or(|(l, _)| *l != look) {
            let (pixels, size) = state.paint_title(&look, scale)?;
            let argb = pixels.iter().map(|p| p.to_le_bytes()).collect();
            let bar = Arc::new(Picture::new(argb, size, (look.width, TITLE_BAR))?);
            self.titles.insert(key, (look, bar));
        }
        self.titles.get(&key).map(|(_, b)| Arc::clone(b))
    }

    /// `sign` for an output at `scale`.
    pub(crate) fn sign(&mut self, state: &State, sign: Sign, scale: f64) -> Option<Arc<Picture>> {
        let key = scale.to_bits();
        if self.signs.get(&key).is_none_or(|(s, _)| *s != sign) {
            let (pixels, size) = state.paint_sign(&sign, scale)?;
            let argb = pixels.iter().map(|p| p.to_le_bytes()).collect();
            let picture = Arc::new(Picture::new(argb, size, sign.size())?);
            self.signs.insert(key, (sign, picture));
        }
        self.signs.get(&key).map(|(_, p)| Arc::clone(p))
    }

    /// The ring that shows where the pointer is, for an output at `scale`.
    pub(crate) fn ring(&mut self, scale: f64) -> Option<Arc<Picture>> {
        let ring = match self.rings.entry(scale.to_bits()) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => e.insert(Arc::new(ring(scale)?)),
        };
        Some(Arc::clone(ring))
    }

    /// The cursor called `icon` and its hotspot, in logical pixels, for an output at `scale`; `size`
    /// logical pixels large, or as the environment has it.
    pub(crate) fn cursor(
        &mut self,
        icon: CursorIcon,
        size: Option<u32>,
        scale: f64,
    ) -> (Arc<Picture>, Point<f64, Logical>) {
        let (picture, hotspot) = self.cursors.get(icon, size, scale);
        (Arc::clone(picture), *hotspot)
    }
}

/// The ring's size, in logical pixels.
const RING: i32 = 144;

/// A ring in the accent colour between two white ones, so that it shows on anything.
fn ring(scale: f64) -> Option<Picture> {
    let side = ((f64::from(RING) * scale).round() as i32).max(1);
    let middle = f64::from(side) / 2.0;
    let Rgb(r, g, b) = LIGHT.accent;
    // How much of a pixel is in a band of `half` to each side of the ring's line, 12 from the edge.
    let part = |away: f64, half: f64| {
        let off = (away - (middle - 12.0 * scale)).abs();
        (half * scale - off + 0.5).clamp(0.0, 1.0)
    };
    let mut argb = Vec::new();
    for y in 0..side {
        for x in 0..side {
            let away = (f64::from(x) + 0.5 - middle).hypot(f64::from(y) + 0.5 - middle);
            let (all, colour) = (part(away, 7.0), part(away, 4.0));
            let mixed = |c: u8| (all * (255.0 + (f64::from(c) - 255.0) * colour)).round() as u8;
            argb.push([mixed(b), mixed(g), mixed(r), (all * 255.0).round() as u8]);
        }
    }
    Picture::new(argb, (side, side), (RING, RING))
}

/// The theme's background in `size` pixels, drawn by every processor.
fn background(dark: bool, size: (i32, i32)) -> Option<Vec<[u8; 4]>> {
    let (w, h) = (u32::try_from(size.0).ok()?, u32::try_from(size.1).ok()?);
    let variant = if dark { Variant::Dark } else { Variant::Light };
    let background = Background::new(variant, (w, h));
    let mut argb = vec![[0; 4]; w as usize * h as usize];
    argb.par_chunks_mut(w.max(1) as usize)
        .zip(0u32..h)
        .for_each(|(row, y)| {
            for (to, x) in row.iter_mut().zip(0u32..) {
                let c = background.pixel(x, y);
                *to = [c.2, c.1, c.0, 0xff];
            }
        });
    Some(argb)
}

/// A picture the compositor made or loaded.
#[derive(Debug)]
pub(crate) struct Picture {
    /// Its pixels, row by row: premultiplied, stored B, G, R, A.
    argb: Vec<[u8; 4]>,
    /// No other picture has it.
    serial: u64,
    /// Its size in its own pixels.
    pixels: (i32, i32),
    /// Its size on the output, in logical pixels.
    size: (i32, i32),
}

impl Picture {
    /// A picture of `argb` (premultiplied, stored B, G, R, A), shown `size` large. `None` where
    /// the pixels do not make one.
    pub(crate) fn new(argb: Vec<[u8; 4]>, pixels: (i32, i32), size: (i32, i32)) -> Option<Self> {
        let count = usize::try_from(pixels.0)
            .ok()?
            .checked_mul(usize::try_from(pixels.1).ok()?)?;
        if count == 0 || argb.len() < count || size.0 <= 0 || size.1 <= 0 {
            return None;
        }
        Some(Self::of(argb, pixels, size))
    }

    /// A picture of `argb`, which has as many as `pixels` says.
    fn of(argb: Vec<[u8; 4]>, pixels: (i32, i32), size: (i32, i32)) -> Self {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        Self {
            serial: SERIAL.fetch_add(1, Ordering::Relaxed),
            argb,
            pixels,
            size,
        }
    }

    pub(crate) fn argb(&self) -> &[[u8; 4]] {
        &self.argb
    }

    pub(crate) fn serial(&self) -> u64 {
        self.serial
    }

    pub(crate) fn pixels(&self) -> (i32, i32) {
        self.pixels
    }

    pub(crate) fn size(&self) -> (i32, i32) {
        self.size
    }
}

/// The cursor size where `XCURSOR_SIZE` does not say, in logical pixels.
const CURSOR_SIZE: u32 = 32;
/// The cursor theme where `XCURSOR_THEME` does not say: our own (THEME-006).
const CURSOR_THEME: &str = "stormdesk";

/// A cursor's picture and its hotspot, in logical pixels.
type Cursor = (Arc<Picture>, Point<f64, Logical>);

/// The named cursors, from the user's cursor theme (`XCURSOR_THEME`, `XCURSOR_SIZE`,
/// `XCURSOR_PATH`), or a plain arrow where the theme has none.
#[derive(Debug)]
struct Cursors {
    theme: xcursor::CursorTheme,
    size: u32,
    /// By name, size in logical pixels and size in pixels.
    loaded: HashMap<(CursorIcon, u32, u32), Cursor>,
}

impl Cursors {
    fn from_env() -> Self {
        let name = std::env::var("XCURSOR_THEME")
            .ok()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| CURSOR_THEME.to_owned());
        let size = std::env::var("XCURSOR_SIZE")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .filter(|s| CURSOR_SIZES.contains(s))
            .unwrap_or(CURSOR_SIZE);
        Self {
            theme: xcursor::CursorTheme::load(&name),
            size,
            loaded: HashMap::new(),
        }
    }

    fn get(&mut self, icon: CursorIcon, size: Option<u32>, scale: f64) -> &Cursor {
        let size = size.unwrap_or(self.size);
        let want = (f64::from(size) * scale).round().max(1.0) as u32;
        let theme = &self.theme;
        self.loaded.entry((icon, size, want)).or_insert_with(|| {
            load_cursor(theme, icon, size, want).unwrap_or_else(|| {
                debug!(name = icon.name(), "the cursor theme has no such cursor");
                arrow(size, want)
            })
        })
    }
}

/// `icon` from `theme`, its picture nearest `want` pixels, shown `size` logical pixels large.
fn load_cursor(
    theme: &xcursor::CursorTheme,
    icon: CursorIcon,
    size: u32,
    want: u32,
) -> Option<Cursor> {
    let path = std::iter::once(icon.name())
        .chain(icon.alt_names().iter().copied())
        .find_map(|name| theme.load_icon(name))?;
    let images = std::fs::read(&path)
        .map_err(|e| warn!(path = %path.display(), %e, "cursor not read"))
        .ok()
        .and_then(|bytes| xcursor::parser::parse_xcursor(&bytes))?;
    let image = &images[nearest_size(images.iter().map(|i| i.size), want)?];
    // The nominal size is what is shown `size` large; the picture may be larger or smaller.
    let logical = f64::from(size) / f64::from(image.size.max(1));
    let at_size = |px: u32| f64::from(px) * logical;
    let pixels = (
        i32::try_from(image.width).ok()?,
        i32::try_from(image.height).ok()?,
    );
    let shown = (
        (at_size(image.width).round() as i32).max(1),
        (at_size(image.height).round() as i32).max(1),
    );
    // The crate's "RGBA" bytes are the file's own: little-endian ARGB words, as Argb8888 is.
    let argb = image.pixels_rgba.as_chunks().0.to_vec();
    Some((
        Arc::new(Picture::new(argb, pixels, shown)?),
        (at_size(image.xhot), at_size(image.yhot)).into(),
    ))
}

/// The first of `sizes` nearest to `want`, a larger one where two are as near.
fn nearest_size(sizes: impl Iterator<Item = u32>, want: u32) -> Option<usize> {
    sizes
        .enumerate()
        .min_by_key(|(_, s)| (s.abs_diff(want), *s < want))
        .map(|(i, _)| i)
}

/// A plain arrow with its tip at the hotspot, black with a white edge: the cursor where the theme
/// has none.
fn arrow(size: u32, want: u32) -> Cursor {
    let s = want.clamp(8, 1024) as i32;
    let inside = |x: i32, y: i32| x >= 0 && y < s && 2 * x <= y && 3 * y <= 2 * s + x;
    let mut argb = Vec::new();
    for y in 0..s {
        for x in 0..s {
            let edge = [(-1, 0), (1, 0), (0, -1), (0, 1)]
                .iter()
                .any(|(dx, dy)| !inside(x + dx, y + dy));
            argb.push(match (inside(x, y), edge) {
                (false, _) => [0; 4],
                (true, true) => [0xff; 4],
                (true, false) => [0, 0, 0, 0xff],
            });
        }
    }
    let shown = size as i32;
    (
        Arc::new(Picture::of(argb, (s, s), (shown, shown))),
        (0.0, 0.0).into(),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn the_nearest_cursor_size_is_used() {
        let at = |want| nearest_size([24, 32, 48].into_iter(), want);
        assert_eq!(at(24), Some(0));
        assert_eq!(at(28), Some(1), "the larger of two as near");
        assert_eq!(at(100), Some(2));
        assert_eq!(nearest_size(std::iter::empty(), 24), None);
        assert_eq!(
            nearest_size([24, 24, 48].into_iter(), 24),
            Some(0),
            "an animation's first picture"
        );
    }

    /// COMP-028: nothing in the middle, where the pointer is, and nothing at the corners.
    #[test]
    fn the_ring_is_around_the_pointer() {
        let ring = ring(1.5).unwrap();
        assert_eq!((ring.pixels(), ring.size()), ((216, 216), (RING, RING)));
        let at = |x: usize, y: usize| ring.argb()[y * 216 + x];
        assert_eq!((at(108, 108), at(0, 0)), ([0; 4], [0; 4]));
        let Rgb(r, g, b) = LIGHT.accent;
        assert_eq!(at(18, 108), [b, g, r, 0xff]);
        assert_eq!(at(10, 108), [0xff; 4]);
    }

    #[test]
    fn a_picture_needs_all_its_pixels() {
        assert!(Picture::new(vec![[0; 4]; 4], (2, 2), (2, 2)).is_some());
        assert!(Picture::new(vec![[0; 4]; 3], (2, 2), (2, 2)).is_none());
        assert!(Picture::new(Vec::new(), (0, 2), (2, 2)).is_none());
        assert!(Picture::new(vec![[0; 4]; 4], (-2, -2), (2, 2)).is_none());
    }

    #[test]
    fn cursors_come_from_our_theme_at_the_outputs_scale() {
        let icons = std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/icons/stormdesk/cursors/text"
        ));
        let images = xcursor::parser::parse_xcursor(&std::fs::read(icons).unwrap()).unwrap();
        let i = nearest_size(images.iter().map(|i| i.size), 48).unwrap();
        assert_eq!(images[i].size, 48);
        assert_eq!(
            images[i].pixels_rgba.len(),
            (images[i].width * images[i].height * 4) as usize
        );
    }

    #[test]
    fn the_arrow_stands_in_for_a_missing_cursor() {
        let mut cursors = Cursors {
            theme: xcursor::CursorTheme::load("no such cursor theme"),
            size: 24,
            loaded: HashMap::new(),
        };
        let (picture, hotspot) = cursors.get(CursorIcon::Wait, None, 2.0);
        assert_eq!((picture.pixels, picture.size), ((48, 48), (24, 24)));
        assert_eq!((hotspot.x, hotspot.y), (0.0, 0.0));
        // THEME-011: another size with as many pixels is another picture.
        let (picture, _) = cursors.get(CursorIcon::Wait, Some(48), 1.0);
        assert_eq!((picture.pixels, picture.size), ((48, 48), (48, 48)));
    }
}
