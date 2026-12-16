//! Window placement policy (COMP-004), move and resize geometry (COMP-006, COMP-007) and
//! snapping geometry (SNAP-001..003, SNAP-006). Pure geometry in logical pixels so it is
//! testable without a display.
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

    /// Whether the point lies inside (right and bottom edges excluded).
    pub fn contains(&self, p: (f64, f64)) -> bool {
        p.0 >= f64::from(self.x)
            && p.0 < f64::from(self.x) + f64::from(self.w)
            && p.1 >= f64::from(self.y)
            && p.1 < f64::from(self.y) + f64::from(self.h)
    }
}

/// A set of rectangle edges: the edges a layer surface is anchored to, or the edges an
/// interactive resize moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Edges {
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
}

impl Edges {
    pub const fn is_empty(&self) -> bool {
        !(self.top || self.bottom || self.left || self.right)
    }
}

/// COMP-006: the width of the resize border around every window, outside its geometry.
pub const RESIZE_BORDER: i32 = 8;

/// COMP-006: the edges a press at `p` resizes when it lands in the [`RESIZE_BORDER`] around
/// `window` (outside the window itself). `None` inside the window or beyond the border.
pub fn border_edges(window: Rect, p: (f64, f64)) -> Option<Edges> {
    let b = RESIZE_BORDER;
    let outer = Rect::new(
        window.x - b,
        window.y - b,
        window.w + 2 * b,
        window.h + 2 * b,
    );
    if !outer.contains(p) || window.contains(p) {
        return None;
    }
    let edges = Edges {
        left: p.0 < f64::from(window.x),
        right: p.0 >= f64::from(window.x + window.w),
        top: p.1 < f64::from(window.y),
        bottom: p.1 >= f64::from(window.y + window.h),
    };
    (!edges.is_empty()).then_some(edges)
}

/// COMP-006 (Super+right-drag): the edges a resize grabbed at `p` inside `window` moves. The
/// window is split in thirds each way: the outer thirds pick that edge, so the middle of a side
/// resizes that side and a corner region resizes both. The centre resizes the bottom-right
/// corner.
pub fn grab_edges(window: Rect, p: (f64, f64)) -> Edges {
    let fx = (p.0 - f64::from(window.x)) / f64::from(window.w.max(1));
    let fy = (p.1 - f64::from(window.y)) / f64::from(window.h.max(1));
    let edges = Edges {
        left: fx < 1.0 / 3.0,
        right: fx >= 2.0 / 3.0,
        top: fy < 1.0 / 3.0,
        bottom: fy >= 2.0 / 3.0,
    };
    if edges.is_empty() {
        Edges {
            right: true,
            bottom: true,
            ..Edges::default()
        }
    } else {
        edges
    }
}

/// The smallest size an interactive resize makes a window, when the client asks for no larger
/// minimum.
pub const MIN_SIZE: i32 = 32;

/// COMP-006: the geometry an interactive resize of `start` gives after the pointer moved by
/// `delta`. Only `edges` move; the opposite edges stay put. The size is kept within the client's
/// `min` and `max` (0 means no limit) and never below [`MIN_SIZE`].
pub fn resize_rect(
    start: Rect,
    edges: Edges,
    delta: (i32, i32),
    min: (i32, i32),
    max: (i32, i32),
) -> Rect {
    let limit = |v: i32, lo: i32, hi: i32| {
        let v = v.max(lo.max(MIN_SIZE));
        if hi > 0 {
            v.min(hi.max(lo.max(MIN_SIZE)))
        } else {
            v
        }
    };
    let w = if edges.left {
        start.w - delta.0
    } else if edges.right {
        start.w + delta.0
    } else {
        start.w
    };
    let h = if edges.top {
        start.h - delta.1
    } else if edges.bottom {
        start.h + delta.1
    } else {
        start.h
    };
    let (w, h) = (limit(w, min.0, max.0), limit(h, min.1, max.1));
    anchor_resized(start, edges, (w, h))
}

/// Where a window of `size` goes after a resize of `start` that moved `edges`: the edges that did
/// not move stay where they were.
pub fn anchor_resized(start: Rect, edges: Edges, size: (i32, i32)) -> Rect {
    let x = if edges.left {
        start.x + start.w - size.0
    } else {
        start.x
    };
    let y = if edges.top {
        start.y + start.h - size.1
    } else {
        start.y
    };
    Rect::new(x, y, size.0, size.1)
}

/// COMP-007: where a maximized window goes when a move starts at `pointer`: back to its
/// `restore` size, placed so the pointer keeps its relative position across the window's width
/// and stays on the same row from the top.
pub fn unmaximize_under_pointer(maximized: Rect, restore: Rect, pointer: (f64, f64)) -> Rect {
    let fx = (pointer.0 - f64::from(maximized.x)) / f64::from(maximized.w.max(1));
    let x = pointer.0 - fx * f64::from(restore.w);
    let dy = (pointer.1 - f64::from(maximized.y)).min(f64::from(restore.h) - 1.0);
    let y = pointer.1 - dy.max(0.0);
    Rect::new(x.round() as i32, y.round() as i32, restore.w, restore.h)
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
    fn comp_006_border_hit() {
        let w = Rect::new(100, 100, 400, 300);
        assert_eq!(
            border_edges(w, (300.0, 250.0)),
            None,
            "inside is not border"
        );
        assert_eq!(
            border_edges(w, (80.0, 250.0)),
            None,
            "beyond 8 px is not border"
        );
        let right = border_edges(w, (503.0, 250.0)).unwrap();
        assert!(right.right && !right.left && !right.top && !right.bottom);
        let corner = border_edges(w, (95.0, 95.0)).unwrap();
        assert!(corner.left && corner.top);
        let bottom = border_edges(w, (300.0, 407.0)).unwrap();
        assert!(bottom.bottom && !bottom.right);
    }

    #[test]
    fn comp_006_grab_edges_by_region() {
        let w = Rect::new(0, 0, 300, 300);
        let br = grab_edges(w, (250.0, 250.0));
        assert!(br.right && br.bottom && !br.left && !br.top);
        let l = grab_edges(w, (10.0, 150.0));
        assert!(l.left && !l.top && !l.bottom);
        let centre = grab_edges(w, (150.0, 150.0));
        assert!(centre.right && centre.bottom);
    }

    #[test]
    fn comp_006_resize_keeps_opposite_edges() {
        let start = Rect::new(100, 100, 400, 300);
        let right = Edges {
            right: true,
            ..Edges::default()
        };
        assert_eq!(
            resize_rect(start, right, (50, 20), (0, 0), (0, 0)),
            Rect::new(100, 100, 450, 300)
        );
        let top_left = Edges {
            top: true,
            left: true,
            ..Edges::default()
        };
        assert_eq!(
            resize_rect(start, top_left, (-30, 40), (0, 0), (0, 0)),
            Rect::new(70, 140, 430, 260)
        );
        // Limits: the client minimum, then MIN_SIZE, then the client maximum.
        assert_eq!(
            resize_rect(start, right, (-1000, 0), (120, 0), (0, 0)),
            Rect::new(100, 100, 120, 300)
        );
        assert_eq!(
            resize_rect(start, top_left, (1000, 0), (0, 0), (0, 0)),
            Rect::new(100 + 400 - MIN_SIZE, 100, MIN_SIZE, 300)
        );
        assert_eq!(
            resize_rect(start, right, (500, 0), (0, 0), (600, 0)),
            Rect::new(100, 100, 600, 300)
        );
    }

    #[test]
    fn comp_007_unmaximize_under_pointer() {
        let max = Rect::new(0, 0, 1920, 1040);
        let restore = Rect::new(300, 200, 800, 600);
        // Pointer three quarters across the title row stays three quarters across.
        let r = unmaximize_under_pointer(max, restore, (1440.0, 10.0));
        assert_eq!(r, Rect::new(840, 0, 800, 600));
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
