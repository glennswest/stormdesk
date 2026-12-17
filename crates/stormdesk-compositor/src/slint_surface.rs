//! Fallback path for shell surfaces (#4, PLAN §6 "Layer-shell / custom surface support in
//! Slint"): the compositor draws a Slint component itself with Slint's software renderer, into a
//! buffer it can place on an output as a [`MemoryRenderBuffer`], and routes pointer input to it.
//!
//! The shell's primary path is a layer-shell client (PANEL-001, `stormdesk-shell`'s `layer`
//! module). This path exists so that, if that ever fails on a target, the panel can still be drawn
//! from the same `.slint` source without the shell process.
//!
//! Slint's platform is per thread. The first [`FallbackPanel`] on a thread installs this module's
//! platform there; a thread whose platform was installed by someone else cannot host one.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize, PlatformError};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::utils::{Rectangle, Transform};

pub(crate) mod ui {
    // Generated from ui/compositor.slint (the shell's panel and the title bar) by build.rs.
    #![allow(
        clippy::all,
        clippy::unwrap_used,
        clippy::expect_used,
        dead_code,
        missing_debug_implementations
    )]
    slint::include_modules!();
}

/// Errors creating or driving a fallback surface.
#[derive(Debug, thiserror::Error)]
pub enum FallbackError {
    #[error("this thread already has a Slint platform that is not the compositor's")]
    ForeignPlatform,
    #[error("slint: {0}")]
    Slint(#[from] PlatformError),
    #[error("surface size {0}x{1} is not drawable")]
    Size(u32, u32),
}

thread_local! {
    /// The window adapter the next component created on this thread gets.
    pub(crate) static NEXT_WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
}

struct CompositorPlatform {
    start: Instant,
}

impl Platform for CompositorPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        NEXT_WINDOW
            .with(|n| n.borrow_mut().take())
            .map(|w| w as Rc<dyn WindowAdapter>)
            .ok_or_else(|| PlatformError::from("no window prepared for this component"))
    }

    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

pub(crate) fn install_platform() -> Result<(), FallbackError> {
    if INSTALLED.with(Cell::get) {
        return Ok(());
    }
    slint::platform::set_platform(Box::new(CompositorPlatform {
        start: Instant::now(),
    }))
    .map_err(|_| FallbackError::ForeignPlatform)?;
    INSTALLED.with(|i| i.set(true));
    Ok(())
}

/// Pointer input for a fallback surface, in surface-local logical px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerInput {
    Moved { x: f32, y: f32 },
    Pressed { x: f32, y: f32, button: Button },
    Released { x: f32, y: f32, button: Button },
    Scrolled { x: f32, y: f32, dx: f32, dy: f32 },
    Left,
}

/// Pointer buttons a fallback surface understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

impl From<Button> for PointerEventButton {
    fn from(b: Button) -> Self {
        match b {
            Button::Left => PointerEventButton::Left,
            Button::Middle => PointerEventButton::Middle,
            Button::Right => PointerEventButton::Right,
        }
    }
}

/// The shell's panel (PANEL-001/002), drawn inside the compositor.
pub struct FallbackPanel {
    panel: ui::Panel,
    window: Rc<MinimalSoftwareWindow>,
    width: u32,
    height: u32,
    pixels: Vec<PremultipliedRgbaColor>,
    buffer: MemoryRenderBuffer,
    menu_requests: Rc<Cell<u32>>,
}

impl std::fmt::Debug for FallbackPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FallbackPanel")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("menu_requests", &self.menu_requests.get())
            .finish_non_exhaustive()
    }
}

impl FallbackPanel {
    /// A panel `width` px wide and as tall as the theme's panel height, light or `dark`.
    pub fn new(width: u32, dark: bool) -> Result<Self, FallbackError> {
        let height = stormdesk_theme::PANEL_HEIGHT;
        if width == 0 || height == 0 {
            return Err(FallbackError::Size(width, height));
        }
        install_platform()?;
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        NEXT_WINDOW.with(|n| *n.borrow_mut() = Some(window.clone()));
        let panel = ui::Panel::new()?;
        panel.set_dark(dark);
        panel.show()?;
        window.set_size(PhysicalSize::new(width, height));

        let menu_requests = Rc::new(Cell::new(0));
        {
            let menu_requests = menu_requests.clone();
            panel.on_menu_clicked(move || menu_requests.set(menu_requests.get() + 1));
        }

        let len = usize::try_from(u64::from(width) * u64::from(height))
            .map_err(|_| FallbackError::Size(width, height))?;
        let size = (
            i32::try_from(width).map_err(|_| FallbackError::Size(width, height))?,
            i32::try_from(height).map_err(|_| FallbackError::Size(width, height))?,
        );
        let buffer = MemoryRenderBuffer::new(Fourcc::Abgr8888, size, 1, Transform::Normal, None);
        Ok(Self {
            panel,
            window,
            width,
            height,
            pixels: vec![PremultipliedRgbaColor::default(); len],
            buffer,
            menu_requests,
        })
    }

    /// Size in physical px.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Run due timers and animations and redraw if anything changed; the new frame goes to
    /// [`Self::buffer`]. Returns whether it redrew.
    pub fn render(&mut self) -> bool {
        slint::platform::update_timers_and_animations();
        let stride = self.width as usize;
        let pixels = &mut self.pixels;
        let drawn = self.window.draw_if_needed(|renderer| {
            let _ = renderer.render(pixels.as_mut_slice(), stride);
        });
        if drawn {
            let pixels = &self.pixels;
            let full = Rectangle::from_size((self.buffer_size().0, self.buffer_size().1).into());
            let mut ctx = self.buffer.render();
            let _ = ctx.draw(|mem: &mut [u8]| {
                // DRM ABGR8888 is R, G, B, A in memory order on little-endian.
                for (dst, px) in mem.as_chunks_mut::<4>().0.iter_mut().zip(pixels.iter()) {
                    dst.copy_from_slice(&[px.red, px.green, px.blue, px.alpha]);
                }
                Ok::<_, std::convert::Infallible>(vec![full])
            });
        }
        drawn
    }

    fn buffer_size(&self) -> (i32, i32) {
        (
            i32::try_from(self.width).unwrap_or(i32::MAX),
            i32::try_from(self.height).unwrap_or(i32::MAX),
        )
    }

    /// The last frame as premultiplied RGBA at (`x`, `y`).
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let p = self
            .pixels
            .get(y as usize * self.width as usize + x as usize)?;
        Some([p.red, p.green, p.blue, p.alpha])
    }

    /// The frame as a buffer the compositor can place on an output.
    pub fn buffer(&self) -> &MemoryRenderBuffer {
        &self.buffer
    }

    /// Route one pointer event to the panel.
    pub fn pointer(&self, input: PointerInput) -> Result<(), FallbackError> {
        let at = |x: f32, y: f32| LogicalPosition::new(x, y);
        let event = match input {
            PointerInput::Moved { x, y } => WindowEvent::PointerMoved { position: at(x, y) },
            PointerInput::Pressed { x, y, button } => WindowEvent::PointerPressed {
                position: at(x, y),
                button: button.into(),
            },
            PointerInput::Released { x, y, button } => WindowEvent::PointerReleased {
                position: at(x, y),
                button: button.into(),
            },
            PointerInput::Scrolled { x, y, dx, dy } => WindowEvent::PointerScrolled {
                position: at(x, y),
                delta_x: dx,
                delta_y: dy,
            },
            PointerInput::Left => WindowEvent::PointerExited,
        };
        self.panel.window().dispatch_event_with_result(event)?;
        Ok(())
    }

    /// How many times the menu button was activated.
    pub fn menu_requests(&self) -> u32 {
        self.menu_requests.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: [u8; 4] = [0xff, 0xff, 0xff, 0xff];
    /// Dark surface-1 from stormdesk-theme.
    const DARK_SURFACE_1: [u8; 4] = [0x25, 0x26, 0x2a, 0xff];

    #[test]
    fn renders_panel_background_from_tokens() {
        let mut p = FallbackPanel::new(1280, false).unwrap();
        assert_eq!(p.size(), (1280, 40));
        assert!(p.render(), "first frame draws");
        // The spacer between the window list and the clock shows the panel background.
        assert_eq!(p.pixel(640, 20), Some(WHITE));
        assert!(!p.render(), "nothing changed, nothing redrawn");
    }

    #[test]
    fn dark_panel() {
        let mut p = FallbackPanel::new(1280, true).unwrap();
        p.render();
        assert_eq!(p.pixel(640, 20), Some(DARK_SURFACE_1));
    }

    #[test]
    fn pointer_click_reaches_menu_button() {
        let mut p = FallbackPanel::new(1280, false).unwrap();
        p.render();
        p.pointer(PointerInput::Moved { x: 20.0, y: 20.0 }).unwrap();
        p.pointer(PointerInput::Pressed {
            x: 20.0,
            y: 20.0,
            button: Button::Left,
        })
        .unwrap();
        p.pointer(PointerInput::Released {
            x: 20.0,
            y: 20.0,
            button: Button::Left,
        })
        .unwrap();
        assert_eq!(p.menu_requests(), 1);
        // A click on the spacer is not the menu button.
        p.pointer(PointerInput::Pressed {
            x: 640.0,
            y: 20.0,
            button: Button::Left,
        })
        .unwrap();
        p.pointer(PointerInput::Released {
            x: 640.0,
            y: 20.0,
            button: Button::Left,
        })
        .unwrap();
        assert_eq!(p.menu_requests(), 1);
    }

    #[test]
    fn two_panels_on_one_thread() {
        let mut a = FallbackPanel::new(800, false).unwrap();
        let mut b = FallbackPanel::new(600, true).unwrap();
        a.render();
        b.render();
        assert_eq!(a.pixel(400, 20), Some(WHITE));
        assert_eq!(b.pixel(300, 20), Some(DARK_SURFACE_1));
    }
}
