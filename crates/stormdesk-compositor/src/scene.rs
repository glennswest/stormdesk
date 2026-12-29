//! What an output shows, as a list of things to draw ([`State::scene`](crate::state::State::scene)):
//! independent of any renderer, so the headless tests can check it (COMP-001).
#![forbid(unsafe_code)]

use smithay::input::pointer::CursorIcon;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};

use stormdesk_theme::Shadow;

use crate::decoration::{Look, Sign};
use crate::policy::Rect;

/// One thing on an output, placed in logical pixels from the output's top left.
#[derive(Debug, Clone, PartialEq)]
pub enum SceneItem {
    /// A client's surface with its subsurfaces.
    Surface {
        surface: WlSurface,
        at: Point<i32, Logical>,
        /// Whether it is the pointer's cursor.
        cursor: bool,
    },
    /// The title bar the compositor draws for a window (COMP-003).
    Title {
        /// The window's id.
        window: u64,
        look: Look,
        at: Point<i32, Logical>,
    },
    /// The shadow of a window the compositor frames (COMP-024). Nothing of it is behind the
    /// window's content.
    Shadow {
        /// The window's id.
        window: u64,
        /// The window's frame, title bar included, from the output's top left.
        frame: Rect,
        shadow: Shadow,
    },
    /// What the compositor says for a moment (COMP-027).
    Sign { sign: Sign, at: Point<i32, Logical> },
    /// A ring around the pointer, which is `at` (COMP-028).
    Ring { at: Point<f64, Logical> },
    /// The theme's background (THEME-008), over the whole output.
    Background { dark: bool },
    /// A named cursor, with the point it points at.
    Cursor {
        icon: CursorIcon,
        at: Point<f64, Logical>,
    },
}

/// Something that fades in when it comes and out when it goes (COMP-013).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Animated {
    /// A window, by its id.
    Window(u64),
    /// A surface above everything: a menu.
    Overlay(ObjectId),
}

/// Where an input method's popup of `size` goes for a text cursor at `cursor`, on an output of
/// `area`: under the text cursor, above it where there is no room below, and within the sides.
pub fn popup_place(cursor: Rect, size: (i32, i32), area: (i32, i32)) -> (i32, i32) {
    let below = cursor.y + cursor.h;
    let above = cursor.y - size.1;
    let y = if below + size.1 > area.1 && above >= 0 {
        above
    } else {
        below
    };
    (cursor.x.min(area.0 - size.0).max(0), y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_input_method_popup_goes_by_the_text_cursor() {
        let area = (800, 600);
        let cursor = |x, y| Rect::new(x, y, 2, 20);
        assert_eq!(popup_place(cursor(100, 100), (200, 80), area), (100, 120));
        assert_eq!(
            popup_place(cursor(100, 560), (200, 80), area),
            (100, 480),
            "above at the bottom edge"
        );
        assert_eq!(
            popup_place(cursor(700, 100), (200, 80), area),
            (600, 120),
            "within the right edge"
        );
        assert_eq!(
            popup_place(cursor(0, 10), (900, 700), area),
            (0, 30),
            "a popup larger than the output starts at its left"
        );
    }
}
