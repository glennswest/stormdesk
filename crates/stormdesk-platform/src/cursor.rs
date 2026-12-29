//! Pointer cursors (#73): the compositor's named shapes, or a Slint image drawn into a cursor
//! surface. The same pictures serve as drag icons.
//!
//! Where the compositor offers no cursor-shape-v1, named shapes come from the user's cursor theme
//! instead (#76): `XCURSOR_THEME` and `XCURSOR_SIZE`, found on `XCURSOR_PATH` or the usual icon
//! directories. A shape the theme lacks, and every shape where no theme is installed, shows
//! [`arrow`], a plain arrow drawn here.

use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;
use smithay_client_toolkit::seat::pointer::CursorIcon;
use smithay_client_toolkit::shm::slot::SlotPool;
use tracing::{debug, warn};
use wayland_client::Connection;
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::{wl_shm, wl_surface::WlSurface};
use wayland_cursor::CursorTheme;

/// What the pointer shows over a window.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Cursor {
    Hidden,
    Shape(Shape),
    /// An image, with its hotspot in pixels from the top left.
    Image(Picture, (i32, i32)),
}

/// An image as wl_shm ARGB8888 pixels: premultiplied, stored B, G, R, A.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Picture {
    argb: Vec<u8>,
    width: u32,
    height: u32,
}

impl Picture {
    /// A Slint image's pixels, if it has any.
    pub(crate) fn from_image(image: &slint::Image) -> Option<Self> {
        let buffer = image.to_rgba8()?;
        let (width, height) = (buffer.width(), buffer.height());
        if width == 0 || height == 0 {
            return None;
        }
        let mut argb = Vec::with_capacity(width as usize * height as usize * 4);
        for p in buffer.as_slice() {
            let a = u32::from(p.a);
            let pm = |c: u8| ((u32::from(c) * a + 127) / 255) as u8;
            argb.extend_from_slice(&[pm(p.b), pm(p.g), pm(p.r), p.a]);
        }
        Some(Self {
            argb,
            width,
            height,
        })
    }

    /// Draw the picture into `surface` and commit it. Returns whether it did.
    pub(crate) fn paint(&self, surface: &WlSurface, pool: &mut SlotPool) -> bool {
        let (Ok(w), Ok(h)) = (i32::try_from(self.width), i32::try_from(self.height)) else {
            return false;
        };
        let (buffer, canvas) = match pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) {
            Ok(b) => b,
            Err(e) => {
                warn!(%e, "no buffer for a cursor or drag icon");
                return false;
            }
        };
        canvas[..self.argb.len()].copy_from_slice(&self.argb);
        surface.set_buffer_scale(1);
        surface.damage_buffer(0, 0, w, h);
        if let Err(e) = buffer.attach_to(surface) {
            warn!(?e, "attaching a cursor or drag icon");
            return false;
        }
        surface.commit();
        true
    }
}

/// The cursor size where `XCURSOR_SIZE` does not say, in pixels.
pub(crate) const THEME_SIZE: u32 = 32;

/// The cursor size `XCURSOR_SIZE` asks for, or [`THEME_SIZE`] where it says nothing usable.
fn theme_size(env: Option<&str>) -> u32 {
    env.and_then(|s| s.trim().parse().ok())
        .filter(|s| (8..=256).contains(s))
        .unwrap_or(THEME_SIZE)
}

/// The user's cursor theme, with the shapes it was found to lack.
pub(crate) struct Themed {
    theme: CursorTheme,
    missing: Vec<Shape>,
}

impl std::fmt::Debug for Themed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Themed")
            .field("missing", &self.missing)
            .finish_non_exhaustive()
    }
}

impl Themed {
    pub(crate) fn load(conn: &Connection, shm: WlShm) -> Option<Self> {
        let size = theme_size(std::env::var("XCURSOR_SIZE").ok().as_deref());
        match CursorTheme::load(conn, shm, size) {
            Ok(theme) => Some(Self {
                theme,
                missing: Vec::new(),
            }),
            Err(e) => {
                warn!(%e, "no cursor theme");
                None
            }
        }
    }

    /// Show `shape` from the theme on `surface` and commit it. Returns its hotspot, or `None`
    /// when the theme has no such cursor.
    pub(crate) fn show(&mut self, shape: Shape, surface: &WlSurface) -> Option<(i32, i32)> {
        if self.missing.contains(&shape) {
            return None;
        }
        let icon = shape_icon(shape);
        let mut names = std::iter::once(icon.name()).chain(icon.alt_names().iter().copied());
        let found = names.find(|name| self.theme.get_cursor(name).is_some());
        let Some(cursor) = found.and_then(|name| self.theme.get_cursor(name)) else {
            debug!(name = icon.name(), "the cursor theme has no such cursor");
            self.missing.push(shape);
            return None;
        };
        let image = &cursor[0];
        let (w, h) = image.dimensions();
        let (x, y) = image.hotspot();
        surface.set_buffer_scale(1);
        surface.attach(Some(image), 0, 0);
        surface.damage_buffer(0, 0, w as i32, h as i32);
        surface.commit();
        Some((x as i32, y as i32))
    }
}

/// A plain arrow pointing up and left, `size` pixels square, with its hotspot at the tip: the
/// cursor where the theme has none. Black with a white edge.
pub(crate) fn arrow(size: u32) -> (Picture, (i32, i32)) {
    let s = size.max(8) as i32;
    // Inside the arrow: left of the long edge, above the short one, and right of the left edge.
    let inside = |x: i32, y: i32| {
        let long = 2 * x <= y;
        let short = 3 * y <= 2 * s + x;
        x >= 0 && y >= 0 && long && short && y < s
    };
    let mut argb = Vec::with_capacity((s * s * 4) as usize);
    for y in 0..s {
        for x in 0..s {
            let px: [u8; 4] = if !inside(x, y) {
                [0, 0, 0, 0]
            } else if inside(x - 1, y) && inside(x + 1, y) && inside(x, y - 1) && inside(x, y + 1) {
                [0, 0, 0, 0xff]
            } else {
                [0xff, 0xff, 0xff, 0xff]
            };
            argb.extend_from_slice(&px);
        }
    }
    (
        Picture {
            argb,
            width: s as u32,
            height: s as u32,
        },
        (0, 0),
    )
}

/// The cursor-shape name's icon, for its theme names.
fn shape_icon(shape: Shape) -> CursorIcon {
    use CursorIcon as I;
    match shape {
        Shape::ContextMenu => I::ContextMenu,
        Shape::Help => I::Help,
        Shape::Pointer => I::Pointer,
        Shape::Progress => I::Progress,
        Shape::Wait => I::Wait,
        Shape::Cell => I::Cell,
        Shape::Crosshair => I::Crosshair,
        Shape::Text => I::Text,
        Shape::VerticalText => I::VerticalText,
        Shape::Alias => I::Alias,
        Shape::Copy => I::Copy,
        Shape::Move => I::Move,
        Shape::NoDrop => I::NoDrop,
        Shape::NotAllowed => I::NotAllowed,
        Shape::Grab => I::Grab,
        Shape::Grabbing => I::Grabbing,
        Shape::EResize => I::EResize,
        Shape::NResize => I::NResize,
        Shape::NeResize => I::NeResize,
        Shape::NwResize => I::NwResize,
        Shape::SResize => I::SResize,
        Shape::SeResize => I::SeResize,
        Shape::SwResize => I::SwResize,
        Shape::WResize => I::WResize,
        Shape::EwResize => I::EwResize,
        Shape::NsResize => I::NsResize,
        Shape::NeswResize => I::NeswResize,
        Shape::NwseResize => I::NwseResize,
        Shape::ColResize => I::ColResize,
        Shape::RowResize => I::RowResize,
        Shape::AllScroll => I::AllScroll,
        Shape::ZoomIn => I::ZoomIn,
        Shape::ZoomOut => I::ZoomOut,
        _ => I::Default,
    }
}

/// The cursor-shape name for the cursors a window frame asks for.
pub(crate) fn icon_shape(icon: CursorIcon) -> Shape {
    match icon {
        CursorIcon::NResize => Shape::NResize,
        CursorIcon::SResize => Shape::SResize,
        CursorIcon::EResize => Shape::EResize,
        CursorIcon::WResize => Shape::WResize,
        CursorIcon::NeResize => Shape::NeResize,
        CursorIcon::NwResize => Shape::NwResize,
        CursorIcon::SeResize => Shape::SeResize,
        CursorIcon::SwResize => Shape::SwResize,
        CursorIcon::EwResize => Shape::EwResize,
        CursorIcon::NsResize => Shape::NsResize,
        CursorIcon::Pointer => Shape::Pointer,
        CursorIcon::Move => Shape::Move,
        _ => Shape::Default,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use slint::{Rgba8Pixel, SharedPixelBuffer};

    #[test]
    fn the_size_follows_the_environment() {
        assert_eq!(theme_size(None), THEME_SIZE);
        assert_eq!(theme_size(Some("48")), 48);
        assert_eq!(theme_size(Some(" 24 ")), 24);
        assert_eq!(theme_size(Some("huge")), THEME_SIZE);
        assert_eq!(theme_size(Some("0")), THEME_SIZE);
    }

    #[test]
    fn the_arrow_has_its_tip_at_the_hotspot_and_an_edge() {
        let (picture, hotspot) = arrow(24);
        assert_eq!((picture.width, picture.height), (24, 24));
        assert_eq!(hotspot, (0, 0));
        let at = |x: usize, y: usize| &picture.argb[(y * 24 + x) * 4..][..4];
        assert_eq!(
            at(0, 0),
            [0xff, 0xff, 0xff, 0xff],
            "the tip is the white edge"
        );
        assert_eq!(at(4, 12), [0, 0, 0, 0xff], "black inside");
        assert_eq!(at(20, 2), [0, 0, 0, 0], "clear outside");
    }

    #[test]
    fn shapes_have_theme_names() {
        assert_eq!(shape_icon(Shape::Text).name(), "text");
        assert!(
            shape_icon(Shape::Default).alt_names().contains(&"left_ptr"),
            "older themes' names are tried too"
        );
    }

    #[test]
    fn pictures_are_premultiplied_bgra() {
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(2, 1);
        buffer.make_mut_slice()[0] = Rgba8Pixel {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        buffer.make_mut_slice()[1] = Rgba8Pixel {
            r: 0,
            g: 0,
            b: 255,
            a: 128,
        };
        let p = Picture::from_image(&slint::Image::from_rgba8(buffer)).unwrap();
        assert_eq!((p.width, p.height), (2, 1));
        assert_eq!(&p.argb, &[0, 0, 255, 255, 128, 0, 0, 128]);
    }

    #[test]
    fn an_empty_image_is_no_picture() {
        assert_eq!(Picture::from_image(&slint::Image::default()), None);
    }
}
