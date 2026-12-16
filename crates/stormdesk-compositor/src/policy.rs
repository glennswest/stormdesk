//! Window placement policy (COMP-004) and snapping geometry (SNAP-001..003, SNAP-006).
//! Pure geometry in logical pixels so it is testable without a display.
#![forbid(unsafe_code)]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
}

pub const CASCADE_STEP: i32 = 32;

/// COMP-004: centre on the usable area of the output under the pointer, cascade by 32 px while the
/// spot's origin is already taken, and clamp so the window never starts off-screen.
pub fn place(usable: Rect, size: (i32, i32), occupied: &[Rect]) -> Rect {
    let w = size.0.min(usable.w);
    let h = size.1.min(usable.h);
    let mut x = usable.x + (usable.w - w) / 2;
    let mut y = usable.y + (usable.h - h) / 2;
    let max_x = usable.x + usable.w - w;
    let max_y = usable.y + usable.h - h;
    let mut guard = 0;
    while occupied.iter().any(|r| r.x == x && r.y == y) && guard < 64 {
        x += CASCADE_STEP;
        y += CASCADE_STEP;
        if x > max_x || y > max_y {
            x = usable.x;
            y = usable.y;
        }
        guard += 1;
    }
    Rect::new(x.clamp(usable.x, max_x), y.clamp(usable.y, max_y), w, h)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snap {
    LeftHalf,
    RightHalf,
    Maximize,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// SNAP-006: tile geometry within the usable area (panel exclusive zones already removed).
pub fn snap_rect(usable: Rect, snap: Snap) -> Rect {
    let (hw, hh) = (usable.w / 2, usable.h / 2);
    let (l, t) = (usable.x, usable.y);
    let (rw, bh) = (usable.w - hw, usable.h - hh);
    match snap {
        Snap::LeftHalf => Rect::new(l, t, hw, usable.h),
        Snap::RightHalf => Rect::new(l + hw, t, rw, usable.h),
        Snap::Maximize => usable,
        Snap::TopLeft => Rect::new(l, t, hw, hh),
        Snap::TopRight => Rect::new(l + hw, t, rw, hh),
        Snap::BottomLeft => Rect::new(l, t + hh, hw, bh),
        Snap::BottomRight => Rect::new(l + hw, t + hh, rw, bh),
    }
}

pub const CORNER_REGION: i32 = 32;

/// SNAP-001/002: which snap a drag would produce with the pointer at `p` on `output`.
pub fn snap_for_pointer(output: Rect, p: (i32, i32)) -> Option<Snap> {
    let left = p.0 <= output.x;
    let right = p.0 >= output.x + output.w - 1;
    let top = p.1 <= output.y;
    let near_top = p.1 < output.y + CORNER_REGION;
    let near_bottom = p.1 >= output.y + output.h - CORNER_REGION;
    let near_left = p.0 < output.x + CORNER_REGION;
    let near_right = p.0 >= output.x + output.w - CORNER_REGION;
    match () {
        _ if (left || top) && near_left && near_top => Some(Snap::TopLeft),
        _ if (right || top) && near_right && near_top => Some(Snap::TopRight),
        _ if left && near_bottom => Some(Snap::BottomLeft),
        _ if right && near_bottom => Some(Snap::BottomRight),
        _ if left => Some(Snap::LeftHalf),
        _ if right => Some(Snap::RightHalf),
        _ if top => Some(Snap::Maximize),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: Rect = Rect::new(0, 0, 1920, 1080);
    /// 1920x1080 output with a 40 px bottom panel (COMP-010).
    const USABLE: Rect = Rect::new(0, 0, 1920, 1040);

    #[test]
    fn comp_004_a_centred() {
        assert_eq!(
            place(USABLE, (800, 600), &[]),
            Rect::new(560, 220, 800, 600)
        );
    }

    #[test]
    fn comp_004_cascade_when_taken() {
        let first = place(USABLE, (800, 600), &[]);
        let second = place(USABLE, (800, 600), &[first]);
        assert_eq!((second.x, second.y), (first.x + 32, first.y + 32));
    }

    #[test]
    fn comp_004_never_off_screen() {
        let r = place(USABLE, (4000, 3000), &[]);
        assert_eq!(r, USABLE);
    }

    #[test]
    fn snap_halves_respect_panel() {
        assert_eq!(
            snap_rect(USABLE, Snap::LeftHalf),
            Rect::new(0, 0, 960, 1040)
        );
        assert_eq!(
            snap_rect(USABLE, Snap::BottomRight),
            Rect::new(960, 520, 960, 520)
        );
    }

    #[test]
    fn pointer_to_snap() {
        assert_eq!(snap_for_pointer(OUT, (0, 500)), Some(Snap::LeftHalf));
        assert_eq!(snap_for_pointer(OUT, (1919, 500)), Some(Snap::RightHalf));
        assert_eq!(snap_for_pointer(OUT, (900, 0)), Some(Snap::Maximize));
        assert_eq!(snap_for_pointer(OUT, (0, 10)), Some(Snap::TopLeft));
        assert_eq!(snap_for_pointer(OUT, (1919, 1075)), Some(Snap::BottomRight));
        assert_eq!(snap_for_pointer(OUT, (900, 500)), None);
    }
}
