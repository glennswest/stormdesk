//! Drawing an output's scene ([`State::scene`]) with a GPU: clients' surfaces as they are, and
//! the compositor's own pictures (title bars and named cursors) uploaded once and kept.
#![forbid(unsafe_code)]

use std::collections::HashMap;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::render_elements;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::input::pointer::CursorIcon;
use smithay::output::Output;
use smithay::utils::{Logical, Physical, Point, Rectangle, Size, Transform};
use tracing::{debug, warn};

use crate::decoration::{Look, TITLE_BAR};
use crate::scene::SceneItem;
use crate::state::State;

render_elements! {
    /// One thing drawn on an output.
    pub(crate) OutputElement<=GlesRenderer>;
    Surface=WaylandSurfaceRenderElement<GlesRenderer>,
    Picture=MemoryRenderBufferRenderElement<GlesRenderer>,
}

/// The compositor's own pictures, kept between frames.
pub(crate) struct Artwork {
    /// Title bars by window and scale, with what they show.
    titles: HashMap<(u64, u64), (Look, Picture)>,
    cursors: Cursors,
}

impl Artwork {
    pub(crate) fn new() -> Self {
        Self {
            titles: HashMap::new(),
            cursors: Cursors::from_env(),
        }
    }

    /// What `output` shows, front to back, ready to draw with `renderer`.
    pub(crate) fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &State,
        output: &Output,
    ) -> Vec<OutputElement> {
        let scale = output.current_scale().fractional_scale();
        let mut elements = Vec::new();
        for item in state.scene(&output.name()) {
            match item {
                SceneItem::Surface {
                    surface,
                    at,
                    cursor,
                } => {
                    let at: Point<i32, Physical> = at.to_f64().to_physical(scale).to_i32_round();
                    let kind = if cursor {
                        Kind::Cursor
                    } else {
                        Kind::Unspecified
                    };
                    elements.extend(render_elements_from_surface_tree::<_, OutputElement>(
                        renderer, &surface, at, scale, 1.0, kind,
                    ));
                }
                SceneItem::Title { window, look, at } => {
                    if let Some(bar) = self.title(state, window, look, scale) {
                        elements.extend(bar.element(
                            renderer,
                            at.to_f64(),
                            scale,
                            Kind::Unspecified,
                        ));
                    }
                }
                SceneItem::Cursor { icon, at } => {
                    let (cursor, hotspot) = self.cursors.get(icon, scale);
                    elements.extend(cursor.element(renderer, at - *hotspot, scale, Kind::Cursor));
                }
            }
        }
        elements
    }

    /// Forget the title bars of windows that are gone.
    pub(crate) fn forget_closed(&mut self, state: &State) {
        self.titles
            .retain(|(window, _), _| state.has_window(*window));
    }

    fn title(&mut self, state: &State, window: u64, look: Look, scale: f64) -> Option<&Picture> {
        let key = (window, scale.to_bits());
        if self.titles.get(&key).is_none_or(|(l, _)| *l != look) {
            let (pixels, size) = state.paint_title(&look, scale)?;
            let bytes: Vec<u8> = pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
            let bar = Picture::new(&bytes, size, (look.width, TITLE_BAR))?;
            self.titles.insert(key, (look, bar));
        }
        self.titles.get(&key).map(|(_, b)| b)
    }
}

/// A picture the compositor made or loaded.
struct Picture {
    buffer: MemoryRenderBuffer,
    /// Its size in its own pixels.
    pixels: (i32, i32),
    /// Its size on the output, in logical pixels.
    size: (i32, i32),
}

impl Picture {
    /// A picture of `argb` (premultiplied, stored B, G, R, A), shown `size` large. `None` where
    /// the pixels do not make one.
    fn new(argb: &[u8], pixels: (i32, i32), size: (i32, i32)) -> Option<Self> {
        let bytes = usize::try_from(pixels.0)
            .ok()?
            .checked_mul(usize::try_from(pixels.1).ok()?)?
            .checked_mul(4)?;
        if bytes == 0 || argb.len() < bytes || size.0 <= 0 || size.1 <= 0 {
            return None;
        }
        Some(Self {
            buffer: MemoryRenderBuffer::from_slice(
                argb,
                Fourcc::Argb8888,
                pixels,
                1,
                Transform::Normal,
                None,
            ),
            pixels,
            size,
        })
    }

    /// The picture with its top left at `at`, in logical pixels.
    fn element(
        &self,
        renderer: &mut GlesRenderer,
        at: Point<f64, Logical>,
        scale: f64,
        kind: Kind,
    ) -> Option<OutputElement> {
        let at: Point<i32, Physical> = at.to_physical(scale).to_i32_round();
        let whole = Size::<i32, Logical>::from(self.pixels).to_f64();
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            at.to_f64(),
            &self.buffer,
            None,
            Some(Rectangle::from_size(whole)),
            Some(self.size.into()),
            kind,
        )
        .map(OutputElement::from)
        .map_err(|e| warn!(%e, "uploading a picture"))
        .ok()
    }
}

/// The cursor size where `XCURSOR_SIZE` does not say, in logical pixels.
const CURSOR_SIZE: u32 = 24;
/// The cursor theme where `XCURSOR_THEME` does not say: our own (THEME-006).
const CURSOR_THEME: &str = "stormdesk";

/// A cursor's picture and its hotspot, in logical pixels.
type Cursor = (Picture, Point<f64, Logical>);

/// The named cursors, from the user's cursor theme (`XCURSOR_THEME`, `XCURSOR_SIZE`,
/// `XCURSOR_PATH`), or a plain arrow where the theme has none.
struct Cursors {
    theme: xcursor::CursorTheme,
    size: u32,
    /// By name and by size in pixels.
    loaded: HashMap<(CursorIcon, u32), Cursor>,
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
            .filter(|s| (8..=256).contains(s))
            .unwrap_or(CURSOR_SIZE);
        Self {
            theme: xcursor::CursorTheme::load(&name),
            size,
            loaded: HashMap::new(),
        }
    }

    fn get(&mut self, icon: CursorIcon, scale: f64) -> &Cursor {
        let want = (f64::from(self.size) * scale).round().max(1.0) as u32;
        let (theme, size) = (&self.theme, self.size);
        self.loaded.entry((icon, want)).or_insert_with(|| {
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
    Some((
        Picture::new(&image.pixels_rgba, pixels, shown)?,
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

/// A plain arrow with its tip at the hotspot, white with a black edge: the cursor where the theme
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
            argb.extend_from_slice(&match (inside(x, y), edge) {
                (false, _) => [0; 4],
                (true, true) => [0, 0, 0, 0xff],
                (true, false) => [0xff; 4],
            });
        }
    }
    let shown = size as i32;
    (
        Picture {
            buffer: MemoryRenderBuffer::from_slice(
                &argb,
                Fourcc::Argb8888,
                (s, s),
                1,
                Transform::Normal,
                None,
            ),
            pixels: (s, s),
            size: (shown, shown),
        },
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

    #[test]
    fn a_picture_needs_all_its_pixels() {
        assert!(Picture::new(&[0; 16], (2, 2), (2, 2)).is_some());
        assert!(Picture::new(&[0; 15], (2, 2), (2, 2)).is_none());
        assert!(Picture::new(&[], (0, 2), (2, 2)).is_none());
        assert!(Picture::new(&[0; 16], (-2, -2), (2, 2)).is_none());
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
        let (picture, hotspot) = cursors.get(CursorIcon::Wait, 2.0);
        assert_eq!((picture.pixels, picture.size), ((48, 48), (24, 24)));
        assert_eq!((hotspot.x, hotspot.y), (0.0, 0.0));
    }
}
