//! The window's title in its frame's title bar (#77, COMP-018).
//!
//! The client toolkit's fallback frame draws the title bar, its buttons and the borders, but no
//! text. A subsurface of our own sits over the title bar, left of the buttons, and shows the
//! title. Slint's software renderer draws it from a small component, in the theme's font and its
//! dark text colours (the title bar is dark). The subsurface takes no input, so a press falls
//! through to the title bar beneath and moves the window as before.
//!
//! The component lives in a Slint window of its own that is never shown: the platform makes it an
//! [`Offscreen`] adapter (see [`Shared::make_offscreen`](crate::Shared::make_offscreen)), drawn
//! when the title, the colour, the width or the scale changes.

use std::cell::Cell;
use std::rc::{Rc, Weak};

use slint::platform::software_renderer::{
    PremultipliedRgbaColor, RepaintBufferType, SoftwareRenderer,
};
use slint::platform::{Renderer, WindowAdapter, WindowEvent};
use slint::{LogicalSize, PhysicalSize};
use smithay_client_toolkit::compositor::Region;
use smithay_client_toolkit::shm::Shm;
use smithay_client_toolkit::shm::slot::SlotPool;
use stormdesk_theme::{DARK, FONT_FAMILY, Rgb, TYPE_SCALE};
use tracing::{debug, warn};
use wayland_client::protocol::wl_shm;
use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_client::protocol::wl_surface::WlSurface;

use crate::Shared;

/// The title bar's height, as the fallback frame draws it.
const HEADER: u32 = 24;
/// Room the frame keeps on the right for its three buttons.
const BUTTONS: u32 = 3 * HEADER;

slint::slint! {
    #[edition = "1.19"]
    export component TitleText inherits Window {
        in property <string> label;
        in property <color> colour;
        in property <string> family;
        in property <length> size;
        background: transparent;
        Text {
            x: 8px;
            width: parent.width - 16px;
            height: parent.height;
            text: root.label;
            color: root.colour;
            font-family: root.family;
            font-size: root.size;
            vertical-alignment: center;
            overflow: elide;
        }
    }
}

/// A Slint window that is drawn on request and never shown.
pub(crate) struct Offscreen {
    window: slint::Window,
    renderer: SoftwareRenderer,
    size: Cell<PhysicalSize>,
}

impl std::fmt::Debug for Offscreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Offscreen")
            .field("size", &self.size.get())
            .finish_non_exhaustive()
    }
}

impl Offscreen {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new_cyclic(|me: &Weak<Self>| {
            let renderer = SoftwareRenderer::new();
            renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
            Self {
                window: slint::Window::new(me.clone() as Weak<dyn WindowAdapter>),
                renderer,
                size: Cell::new(PhysicalSize::new(0, 0)),
            }
        })
    }
}

impl WindowAdapter for Offscreen {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        self.size.get()
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }
}

fn colour(c: Rgb) -> slint::Color {
    slint::Color::from_rgb_u8(c.0, c.1, c.2)
}

/// The title subsurface of one framed window.
pub(crate) struct Title {
    offscreen: Rc<Offscreen>,
    text: TitleText,
    surface: WlSurface,
    subsurface: WlSubsurface,
    pool: Option<SlotPool>,
    pixels: Vec<PremultipliedRgbaColor>,
    /// The window's content width, in logical pixels.
    width: u32,
    /// Pixels per logical pixel in the buffer.
    scale: u32,
    dirty: bool,
}

impl std::fmt::Debug for Title {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Title")
            .field("title", &self.text.get_label())
            .field("width", &self.width)
            .field("scale", &self.scale)
            .finish_non_exhaustive()
    }
}

impl Title {
    /// A title over the title bar of the window whose content surface is `parent`. `None` where
    /// the compositor offers no subcompositor (then there is no frame either).
    pub(crate) fn new(shared: &Shared, parent: &WlSurface, title: &str) -> Option<Self> {
        let subcompositor = shared.subcompositor.as_ref()?;
        let offscreen = Offscreen::new();
        let text = shared.make_offscreen(&offscreen, TitleText::new)?;
        text.set_family(FONT_FAMILY.into());
        text.set_size(TYPE_SCALE[1] as f32);
        text.set_label(title.into());
        text.set_colour(colour(DARK.text_primary));
        let (subsurface, surface) = subcompositor.create_subsurface(parent.clone(), &shared.qh);
        subsurface.set_position(0, -(HEADER as i32));
        // No input: presses reach the title bar under it.
        match Region::new(&shared.compositor) {
            Ok(region) => surface.set_input_region(Some(region.wl_region())),
            Err(e) => warn!(%e, "no region for the window title"),
        }
        Some(Self {
            offscreen,
            text,
            surface,
            subsurface,
            pool: None,
            pixels: Vec::new(),
            width: 0,
            scale: 1,
            dirty: true,
        })
    }

    pub(crate) fn set_title(&mut self, title: &str) {
        if self.text.get_label() != title {
            self.text.set_label(title.into());
            self.dirty = true;
        }
    }

    /// The active window's title is in the primary text colour, others' in the secondary one.
    pub(crate) fn set_active(&mut self, active: bool) {
        let c = colour(if active {
            DARK.text_primary
        } else {
            DARK.text_secondary
        });
        if self.text.get_colour() != c {
            self.text.set_colour(c);
            self.dirty = true;
        }
    }

    pub(crate) fn set_width(&mut self, width: u32) {
        if width != self.width {
            self.width = width;
            self.dirty = true;
        }
    }

    /// The window's scale; the title is drawn at the next whole number of pixels per logical pixel.
    pub(crate) fn set_scale(&mut self, scale: f32) {
        let scale = (scale.ceil() as u32).max(1);
        if scale != self.scale {
            self.scale = scale;
            self.dirty = true;
        }
    }

    /// Draw and commit the title if it changed. Returns whether it did: the parent surface must
    /// then be committed for it to show.
    pub(crate) fn draw(&mut self, shm: &Shm) -> bool {
        if !std::mem::take(&mut self.dirty) {
            return false;
        }
        let logical = (self.width.saturating_sub(BUTTONS), HEADER);
        let (w, h) = (logical.0 * self.scale, logical.1 * self.scale);
        debug!(w, h, title = %self.text.get_label(), "drawing the window title");
        if w == 0 {
            self.surface.attach(None, 0, 0);
            self.surface.commit();
            return true;
        }
        let window = &self.offscreen.window;
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: self.scale as f32,
        });
        self.offscreen.size.set(PhysicalSize::new(w, h));
        window.dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(logical.0 as f32, logical.1 as f32),
        });
        self.pixels.clear();
        self.pixels
            .resize(w as usize * h as usize, PremultipliedRgbaColor::default());
        self.offscreen
            .renderer
            .render(self.pixels.as_mut_slice(), w as usize);

        let (Ok(wi), Ok(hi)) = (i32::try_from(w), i32::try_from(h)) else {
            return false;
        };
        if self.pool.is_none() {
            match SlotPool::new(w as usize * h as usize * 4, shm) {
                Ok(p) => self.pool = Some(p),
                Err(e) => {
                    warn!(%e, "no buffer pool for the window title");
                    return false;
                }
            }
        }
        let Some(pool) = self.pool.as_mut() else {
            return false;
        };
        let (buffer, canvas) = match pool.create_buffer(wi, hi, wi * 4, wl_shm::Format::Argb8888) {
            Ok(b) => b,
            Err(e) => {
                warn!(%e, "no buffer for the window title");
                return false;
            }
        };
        // wl_shm ARGB8888 is premultiplied 0xAARRGGBB, stored little-endian: B, G, R, A.
        for (dst, px) in canvas
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(self.pixels.iter())
        {
            dst.copy_from_slice(&[px.blue, px.green, px.red, px.alpha]);
        }
        self.surface.set_buffer_scale(self.scale as i32);
        self.surface.damage_buffer(0, 0, wi, hi);
        if let Err(e) = buffer.attach_to(&self.surface) {
            warn!(?e, "attaching the window title");
            return false;
        }
        self.surface.commit();
        true
    }
}

impl Drop for Title {
    fn drop(&mut self) {
        self.subsurface.destroy();
        self.surface.destroy();
    }
}
