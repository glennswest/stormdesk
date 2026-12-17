//! Pointer cursors (#73): the compositor's named shapes, or a Slint image drawn into a cursor
//! surface. The same pictures serve as drag icons.

use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;
use smithay_client_toolkit::seat::pointer::CursorIcon;
use smithay_client_toolkit::shm::slot::SlotPool;
use tracing::warn;
use wayland_client::protocol::{wl_shm, wl_surface::WlSurface};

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
