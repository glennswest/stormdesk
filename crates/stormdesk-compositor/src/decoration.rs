//! Server-side decorations (COMP-003): the title bar the compositor draws above a window that
//! leaves its frame to the compositor (xdg-decoration, server-side, the default), with the
//! window's title and minimize, maximize and close buttons, drawn from the theme's tokens by
//! Slint's software renderer.
//!
//! The pure part, [`part_at`], says what a point in the title bar is; [`Painter`] draws one.
#![forbid(unsafe_code)]

use std::rc::Rc;

use slint::ComponentHandle;
use slint::PhysicalSize;
use slint::platform::WindowEvent;
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};

use crate::policy::Rect;
use crate::slint_surface::{FallbackError, NEXT_WINDOW, install_platform, ui};

/// The title bar's height, in logical pixels.
pub const TITLE_BAR: i32 = 32;
/// Each button's width; the buttons are as tall as the bar.
pub const BUTTON: i32 = 40;

/// The radius of the bar's top corners, in logical pixels.
const RADIUS: u32 = stormdesk_theme::RADII[2];

/// A part of the title bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The bar itself: dragging moves the window, a double-click maximizes or restores it.
    Title,
    Minimize,
    Maximize,
    Close,
}

impl Part {
    /// The number the Slint component knows the part's button by (0 for none).
    fn code(part: Option<Part>) -> i32 {
        match part {
            Some(Part::Minimize) => 1,
            Some(Part::Maximize) => 2,
            Some(Part::Close) => 3,
            Some(Part::Title) | None => 0,
        }
    }
}

/// The title bar of a window whose frame (bar included) is `frame`.
pub fn bar(frame: Rect) -> Rect {
    Rect::new(frame.x, frame.y, frame.w, TITLE_BAR.min(frame.h))
}

/// What is at `p` in the title bar of a window whose frame is `frame`, if `p` is in the bar. The
/// buttons sit at the right end: minimize, maximize, close.
pub fn part_at(frame: Rect, p: (f64, f64)) -> Option<Part> {
    let b = bar(frame);
    if !b.contains(p) {
        return None;
    }
    let from_right = f64::from(b.x + b.w) - p.0;
    let button = (from_right / f64::from(BUTTON)).floor();
    Some(match button as i32 {
        0 => Part::Close,
        1 => Part::Maximize,
        2 => Part::Minimize,
        _ => Part::Title,
    })
}

/// How a title bar looks: what is drawn changes only with these.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub title: String,
    pub width: i32,
    pub active: bool,
    pub maximized: bool,
    /// The colour scheme (COMP-024).
    pub dark: bool,
    /// THEME-007.
    pub high_contrast: bool,
    /// How large the title is, in hundredths of the usual (THEME-012).
    pub text_size: u16,
    /// The family of its text; empty for the theme's (THEME-013).
    pub font: String,
    pub hovered: Option<Part>,
}

/// A sign in the middle of every output (COMP-027), and how it looks.
#[derive(Debug, Clone, PartialEq)]
pub struct Sign {
    pub label: &'static str,
    pub dark: bool,
    /// THEME-007.
    pub high_contrast: bool,
    /// How large its text is, in hundredths of the usual (THEME-012).
    pub text_size: u16,
    /// The family of its text; empty for the theme's (THEME-013).
    pub font: String,
}

impl Sign {
    /// Its size, in logical pixels: larger text has more room.
    pub fn size(&self) -> (i32, i32) {
        let room = i32::from(self.text_size.max(100));
        (320 * room / 100, 72 * room / 100)
    }
}

/// Draws signs into ARGB pixels.
pub struct SignPainter {
    window: Rc<MinimalSoftwareWindow>,
    sign: ui::Sign,
}

impl std::fmt::Debug for SignPainter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignPainter").finish_non_exhaustive()
    }
}

impl SignPainter {
    /// A painter on this thread's Slint platform (the compositor's).
    pub fn new() -> Result<Self, FallbackError> {
        install_platform()?;
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        NEXT_WINDOW.with(|n| *n.borrow_mut() = Some(window.clone()));
        let sign = ui::Sign::new()?;
        sign.show()?;
        Ok(Self { window, sign })
    }

    /// `sign` at `scale`, row by row, as premultiplied ARGB, and its size in pixels.
    pub fn paint(&mut self, sign: &Sign, scale: f64) -> (Vec<u32>, (i32, i32)) {
        let px = |logical: i32| ((f64::from(logical) * scale).round() as i32).max(1);
        let size = (px(sign.size().0), px(sign.size().1));
        let (w, h) = (size.0 as u32, size.1 as u32);
        self.window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale as f32,
        });
        self.sign.set_label(sign.label.into());
        let tokens = self.sign.global::<ui::Tokens>();
        tokens.set_dark(sign.dark);
        tokens.set_contrast(sign.high_contrast);
        tokens.set_text_scale(f32::from(sign.text_size) / 100.0);
        tokens.set_font(sign.font.as_str().into());
        self.window.set_size(PhysicalSize::new(w, h));
        self.window.request_redraw();
        let mut pixels = vec![PremultipliedRgbaColor::default(); w as usize * h as usize];
        self.window.draw_if_needed(|renderer| {
            let _ = renderer.render(&mut pixels, w as usize);
        });
        (pixels.iter().map(argb).collect(), size)
    }
}

/// A pixel of Slint's as premultiplied ARGB.
fn argb(p: &PremultipliedRgbaColor) -> u32 {
    u32::from(p.alpha) << 24 | u32::from(p.red) << 16 | u32::from(p.green) << 8 | u32::from(p.blue)
}

/// Draws title bars, one at a time, into ARGB pixels.
pub struct Painter {
    window: Rc<MinimalSoftwareWindow>,
    bar: ui::Decoration,
    pixels: Vec<PremultipliedRgbaColor>,
    /// The scale it last drew at.
    scale: f64,
}

impl std::fmt::Debug for Painter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Painter").finish_non_exhaustive()
    }
}

impl Painter {
    /// A painter on this thread's Slint platform (the compositor's).
    pub fn new() -> Result<Self, FallbackError> {
        install_platform()?;
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        NEXT_WINDOW.with(|n| *n.borrow_mut() = Some(window.clone()));
        let bar = ui::Decoration::new()?;
        bar.set_bar_height(TITLE_BAR as f32);
        bar.set_button_width(BUTTON as f32);
        bar.show()?;
        Ok(Self {
            window,
            bar,
            pixels: Vec::new(),
            scale: 1.0,
        })
    }

    /// The title bar for `look` at `scale`: `look.width` × [`TITLE_BAR`] logical pixels, row by
    /// row, as premultiplied ARGB, and its size in pixels.
    pub fn paint(&mut self, look: &Look, scale: f64) -> (Vec<u32>, (i32, i32)) {
        let px = |logical: i32| ((f64::from(logical) * scale).round() as i32).max(1);
        let size = (px(look.width), px(TITLE_BAR));
        let (w, h) = (size.0 as u32, size.1 as u32);
        if self.scale != scale {
            self.scale = scale;
            self.window.dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: scale as f32,
            });
        }
        self.bar.set_label(look.title.clone().into());
        let tokens = self.bar.global::<ui::Tokens>();
        tokens.set_dark(look.dark);
        tokens.set_contrast(look.high_contrast);
        tokens.set_text_scale(f32::from(look.text_size) / 100.0);
        tokens.set_font(look.font.as_str().into());
        self.bar.set_active(look.active);
        self.bar.set_restorable(look.maximized);
        self.bar.set_hovered(Part::code(look.hovered));
        self.window.set_size(PhysicalSize::new(w, h));
        self.window.request_redraw();
        self.pixels
            .resize(w as usize * h as usize, PremultipliedRgbaColor::default());
        let pixels = &mut self.pixels;
        self.window.draw_if_needed(|renderer| {
            let _ = renderer.render(pixels.as_mut_slice(), w as usize);
        });
        let mut argb: Vec<u32> = self.pixels.iter().map(argb).collect();
        if !look.maximized {
            round_top(&mut argb, w as usize, f64::from(RADIUS) * scale);
        }
        (argb, size)
    }
}

/// Round the top corners of a picture of premultiplied pixels, `width` to a row, by `radius`.
fn round_top(argb: &mut [u32], width: usize, radius: f64) {
    let reach = (radius.ceil() as usize).min(width / 2);
    for (y, row) in argb.chunks_exact_mut(width.max(1)).take(reach).enumerate() {
        for x in 0..reach {
            // How much of the pixel is within the circle, by how far its middle is.
            let (dx, dy) = (radius - x as f64 - 0.5, radius - y as f64 - 0.5);
            let part = (radius - dx.hypot(dy) + 0.5).clamp(0.0, 1.0);
            let part = (part * 256.0) as u32;
            for x in [x, width - 1 - x] {
                let fade = |v: u32| (v & 0x00ff_00ff) * part;
                row[x] = ((fade(row[x]) >> 8) & 0x00ff_00ff) | (fade(row[x] >> 8) & 0xff00_ff00);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_top_corners_are_round() {
        const FULL: u32 = 0xff80_4020;
        let mut p = vec![FULL; 40 * 20];
        round_top(&mut p, 40, 10.0);
        let at = |x: usize, y: usize| p[y * 40 + x];
        assert_eq!((at(0, 0), at(39, 0)), (0, 0));
        assert_eq!((at(10, 0), at(0, 10), at(5, 5)), (FULL, FULL, FULL));
        assert!((0..20).all(|x| (0..20).all(|y| at(x, y) == at(39 - x, y))));
        let edge = at(3, 2);
        assert!(edge >> 24 > 0 && edge >> 24 < 0xff, "{edge:08x}");
    }

    #[test]
    fn the_bar_is_title_then_buttons_at_the_right() {
        let frame = Rect::new(100, 100, 400, 300 + TITLE_BAR);
        assert_eq!(part_at(frame, (110.0, 110.0)), Some(Part::Title));
        assert_eq!(part_at(frame, (499.0, 110.0)), Some(Part::Close));
        assert_eq!(part_at(frame, (461.0, 110.0)), Some(Part::Close));
        assert_eq!(part_at(frame, (459.0, 110.0)), Some(Part::Maximize));
        assert_eq!(part_at(frame, (390.0, 110.0)), Some(Part::Minimize));
        assert_eq!(part_at(frame, (300.0, 110.0)), Some(Part::Title));
        assert_eq!(part_at(frame, (300.0, f64::from(100 + TITLE_BAR))), None);
        assert_eq!(part_at(frame, (99.0, 110.0)), None);
    }
}
