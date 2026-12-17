//! One Slint window as an xdg-shell toplevel, drawn by Slint's software renderer into wl_shm
//! buffers.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use i_slint_core::cursor::{MouseCursorHandling, MouseCursorInner};
use i_slint_core::items::BuiltInMouseCursor;
use i_slint_core::window::{InputMethodProperties, InputMethodRequest, WindowAdapterInternal};
use slint::platform::software_renderer::{
    PremultipliedRgbaColor, RepaintBufferType, SoftwareRenderer,
};
use slint::platform::{Renderer, WindowAdapter, WindowEvent, WindowProperties};
use slint::{LogicalSize, PhysicalSize, PlatformError, WindowSize};
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::window::{Window as XdgWindow, WindowDecorations};
use smithay_client_toolkit::shm::Shm;
use smithay_client_toolkit::shm::slot::SlotPool;
use tracing::warn;
use wayland_client::protocol::{wl_shm, wl_surface::WlSurface};

use crate::Shared;
use crate::access::{self, Access, Request};

/// The size a window opens at when its layout states none.
const FALLBACK_SIZE: (u32, u32) = (640, 480);

/// What the window last asked the compositor for, so a property is only sent when it changes.
#[derive(Clone, Debug, Default, PartialEq)]
struct Requested {
    title: String,
    min: Option<(u32, u32)>,
    max: Option<(u32, u32)>,
    fullscreen: bool,
    maximized: bool,
    minimized: bool,
}

/// A Slint window on Wayland.
pub(crate) struct WlWindow {
    id: u64,
    window: slint::Window,
    renderer: SoftwareRenderer,
    shared: Rc<Shared>,
    /// The toplevel, while the window is shown.
    xdg: RefCell<Option<XdgWindow>>,
    /// Size in logical pixels, as the compositor configured it (or as the layout prefers before
    /// the first configure).
    logical: Cell<(u32, u32)>,
    /// The output scale: buffers are this many pixels per logical pixel.
    scale: Cell<u32>,
    preferred: Cell<(u32, u32)>,
    configured: Cell<bool>,
    dirty: Cell<bool>,
    /// What the window properties ask for, and what the compositor was last sent.
    pending: RefCell<Requested>,
    requested: RefCell<Requested>,
    cursor: Cell<Option<Shape>>,
    pool: RefCell<Option<SlotPool>>,
    pixels: RefCell<Vec<PremultipliedRgbaColor>>,
    /// The link to screen readers, while the window is shown.
    access: RefCell<Option<Access>>,
    /// What the focused text field last asked of the input method (#70), while it wants one.
    ime: RefCell<Option<InputMethodProperties>>,
}

impl std::fmt::Debug for WlWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WlWindow")
            .field("logical", &self.logical.get())
            .field("scale", &self.scale.get())
            .field("configured", &self.configured.get())
            .finish_non_exhaustive()
    }
}

impl WlWindow {
    pub(crate) fn new(shared: Rc<Shared>) -> Rc<Self> {
        Rc::new_cyclic(|me: &Weak<Self>| {
            let renderer = SoftwareRenderer::new();
            renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
            Self {
                id: shared.new_window_id(),
                window: slint::Window::new(me.clone() as Weak<dyn WindowAdapter>),
                renderer,
                shared,
                xdg: RefCell::new(None),
                logical: Cell::new((0, 0)),
                scale: Cell::new(1),
                preferred: Cell::new((0, 0)),
                configured: Cell::new(false),
                dirty: Cell::new(true),
                pending: RefCell::new(Requested::default()),
                requested: RefCell::new(Requested::default()),
                cursor: Cell::new(Some(Shape::Default)),
                pool: RefCell::new(None),
                pixels: RefCell::new(Vec::new()),
                access: RefCell::new(None),
                ime: RefCell::new(None),
            }
        })
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Send screen readers the window's tree as it is now, if one listens.
    pub(crate) fn update_access(&self) {
        let title = self.pending.borrow().title.clone();
        let scale = self.scale.get() as f32;
        if let Some(access) = self.access.borrow_mut().as_mut() {
            access.update(&self.window, &title, scale);
        }
    }

    /// Keyboard focus came to the window or left it.
    pub(crate) fn access_focus(&self, focused: bool) {
        if let Some(access) = self.access.borrow_mut().as_mut() {
            access.set_focused(focused);
        }
    }

    /// What a screen reader asked of this window.
    pub(crate) fn access_request(&self, request: Request) {
        match request {
            Request::Activate => {
                if let Some(access) = self.access.borrow_mut().as_mut() {
                    access.active = true;
                }
                self.update_access();
            }
            Request::Deactivate => {
                if let Some(access) = self.access.borrow_mut().as_mut() {
                    access.active = false;
                }
            }
            Request::Action(request) => {
                // The item acts with the link released: what it does can change focus, which
                // sends a new tree.
                let item = self
                    .access
                    .borrow()
                    .as_ref()
                    .and_then(|a| a.nodes.item(request.target_node));
                if let Some(item) = item
                    && access::act(&self.window, &item, &request)
                {
                    self.dirty.set(true);
                }
            }
        }
    }

    /// Whether `surface` is this window's.
    pub(crate) fn has_surface(&self, surface: &WlSurface) -> bool {
        self.xdg
            .borrow()
            .as_ref()
            .is_some_and(|w| w.wl_surface() == surface)
    }

    /// Send the input method what the focused field asked for, now that text input is here.
    pub(crate) fn resend_input_method(&self) {
        if let Some(xdg) = self.xdg.borrow().as_ref() {
            let ime = self.ime.borrow();
            self.shared
                .text_input
                .borrow_mut()
                .request(xdg.wl_surface(), ime.as_ref());
        }
    }

    pub(crate) fn dispatch(&self, event: WindowEvent) {
        if let Err(e) = self.window.dispatch_event_with_result(event) {
            warn!(%e, "window event");
        }
    }

    /// Whether a frame is due (only once the compositor has configured the window).
    pub(crate) fn is_dirty(&self) -> bool {
        self.configured.get() && self.dirty.get()
    }

    pub(crate) fn cursor(&self) -> Option<Shape> {
        self.cursor.get()
    }

    /// The compositor's configure: the size to use, if it chose one.
    pub(crate) fn configure(&self, size: (Option<u32>, Option<u32>)) {
        let current = self.logical.get();
        let fallback = if current.0 > 0 && current.1 > 0 {
            current
        } else {
            self.initial_size()
        };
        let size = (size.0.unwrap_or(fallback.0), size.1.unwrap_or(fallback.1));
        self.configured.set(true);
        if size != current {
            self.resize(size);
        }
        self.dirty.set(true);
    }

    fn initial_size(&self) -> (u32, u32) {
        match self.preferred.get() {
            (w, h) if w > 0 && h > 0 => (w, h),
            _ => FALLBACK_SIZE,
        }
    }

    fn resize(&self, (w, h): (u32, u32)) {
        self.logical.set((w, h));
        self.dispatch(WindowEvent::Resized {
            size: LogicalSize::new(w as f32, h as f32),
        });
        self.dirty.set(true);
    }

    /// The output scale for the window's surface changed.
    pub(crate) fn set_scale(&self, scale: u32) {
        let scale = scale.max(1);
        if scale == self.scale.get() {
            return;
        }
        self.scale.set(scale);
        if let Some(xdg) = self.xdg.borrow().as_ref() {
            xdg.wl_surface()
                .set_buffer_scale(i32::try_from(scale).unwrap_or(1));
        }
        self.dispatch(WindowEvent::ScaleFactorChanged {
            scale_factor: scale as f32,
        });
        self.dirty.set(true);
    }

    /// Draw and commit a frame if the window has changed since the last one. Returns whether it
    /// drew.
    pub(crate) fn draw(&self, shm: &Shm) -> bool {
        if !self.configured.get() || !self.dirty.replace(false) {
            return false;
        }
        let PhysicalSize {
            width: w,
            height: h,
        } = self.size();
        let (Ok(wi), Ok(hi)) = (i32::try_from(w), i32::try_from(h)) else {
            return false;
        };
        if w == 0 || h == 0 {
            return false;
        }
        let mut pixels = self.pixels.borrow_mut();
        pixels.clear();
        pixels.resize(w as usize * h as usize, PremultipliedRgbaColor::default());
        self.renderer.render(pixels.as_mut_slice(), w as usize);
        if self.window.has_active_animations() {
            self.dirty.set(true);
        }

        let mut pool = self.pool.borrow_mut();
        if pool.is_none() {
            match SlotPool::new(w as usize * h as usize * 4, shm) {
                Ok(p) => *pool = Some(p),
                Err(e) => {
                    warn!(%e, "no buffer pool for the window");
                    return false;
                }
            }
        }
        let Some(pool) = pool.as_mut() else {
            return false;
        };
        let (buffer, canvas) = match pool.create_buffer(wi, hi, wi * 4, wl_shm::Format::Argb8888) {
            Ok(b) => b,
            Err(e) => {
                warn!(%e, "no buffer for the window frame");
                return false;
            }
        };
        // wl_shm ARGB8888 is premultiplied 0xAARRGGBB, stored little-endian: B, G, R, A.
        for (dst, px) in canvas.as_chunks_mut::<4>().0.iter_mut().zip(pixels.iter()) {
            dst.copy_from_slice(&[px.blue, px.green, px.red, px.alpha]);
        }
        let xdg = self.xdg.borrow();
        let Some(xdg) = xdg.as_ref() else {
            return false;
        };
        let surface = xdg.wl_surface();
        surface.damage_buffer(0, 0, wi, hi);
        if let Err(e) = buffer.attach_to(surface) {
            warn!(?e, "attaching the window frame");
            return false;
        }
        xdg.commit();
        true
    }

    fn show(&self) {
        if self.xdg.borrow().is_some() {
            return;
        }
        let surface = self.shared.compositor.create_surface(&self.shared.qh);
        let xdg = self.shared.xdg_shell.create_window(
            surface,
            WindowDecorations::RequestServer,
            &self.shared.qh,
        );
        xdg.set_app_id(self.shared.app_id.clone());
        *self.requested.borrow_mut() = Requested::default();
        *self.xdg.borrow_mut() = Some(xdg);
        self.configured.set(false);
        *self.access.borrow_mut() = Some(Access::new(self.id, self.shared.proxy.clone()));
        self.apply_requested();
        // The first commit carries no buffer; the compositor answers with a configure.
        if let Some(xdg) = self.xdg.borrow().as_ref() {
            xdg.commit();
        }
    }

    fn hide(&self) {
        // Dropping the toplevel destroys it and its surface; dropping the link takes the window
        // off the accessibility bus.
        self.access.borrow_mut().take();
        self.xdg.borrow_mut().take();
        self.pool.borrow_mut().take();
        self.configured.set(false);
    }

    /// Send the compositor the title, size limits and state the window properties ask for.
    fn apply_requested(&self) {
        let pending = self.pending.borrow();
        let xdg = self.xdg.borrow();
        let Some(xdg) = xdg.as_ref() else {
            return;
        };
        let mut sent = self.requested.borrow_mut();
        if pending.title != sent.title {
            xdg.set_title(pending.title.clone());
        }
        if pending.min != sent.min {
            xdg.set_min_size(pending.min);
        }
        if pending.max != sent.max {
            xdg.set_max_size(pending.max);
        }
        if pending.fullscreen != sent.fullscreen {
            if pending.fullscreen {
                xdg.set_fullscreen(None);
            } else {
                xdg.unset_fullscreen();
            }
        }
        if pending.maximized != sent.maximized {
            if pending.maximized {
                xdg.set_maximized();
            } else {
                xdg.unset_maximized();
            }
        }
        if pending.minimized && !sent.minimized {
            xdg.set_minimized();
        }
        *sent = pending.clone();
    }
}

/// A logical size as whole pixels, if it is set.
fn whole(size: Option<LogicalSize>) -> Option<(u32, u32)> {
    size.filter(|s| s.width > 0.0 && s.height > 0.0)
        .map(|s| (s.width.ceil() as u32, s.height.ceil() as u32))
}

impl WindowAdapter for WlWindow {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn set_visible(&self, visible: bool) -> Result<(), PlatformError> {
        if visible {
            self.show();
        } else {
            self.hide();
        }
        Ok(())
    }

    fn set_size(&self, size: WindowSize) {
        let logical = size.to_logical(self.scale.get() as f32);
        let size = (logical.width.ceil() as u32, logical.height.ceil() as u32);
        if size.0 > 0 && size.1 > 0 && size != self.logical.get() {
            self.resize(size);
        }
    }

    fn size(&self) -> PhysicalSize {
        let (w, h) = self.logical.get();
        let scale = self.scale.get();
        PhysicalSize::new(w * scale, h * scale)
    }

    fn request_redraw(&self) {
        self.dirty.set(true);
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }

    fn update_window_properties(&self, properties: WindowProperties<'_>) {
        let constraints = properties.layout_constraints();
        if let Some(preferred) = whole(Some(constraints.preferred)) {
            self.preferred.set(preferred);
        }
        *self.pending.borrow_mut() = Requested {
            title: properties.title().to_string(),
            min: whole(constraints.min),
            max: whole(constraints.max),
            fullscreen: properties.is_fullscreen(),
            maximized: properties.is_maximized(),
            minimized: properties.is_minimized(),
        };
        self.apply_requested();
    }

    fn internal(&self, _: i_slint_core::InternalToken) -> Option<&dyn WindowAdapterInternal> {
        Some(self)
    }
}

/// The cursor-shape protocol's name for a Slint cursor; `None` hides the cursor.
pub(crate) fn shape(cursor: BuiltInMouseCursor) -> Option<Shape> {
    use BuiltInMouseCursor as C;
    Some(match cursor {
        C::None => return None,
        C::Help => Shape::Help,
        C::Pointer => Shape::Pointer,
        C::Progress => Shape::Progress,
        C::Wait => Shape::Wait,
        C::Crosshair => Shape::Crosshair,
        C::Text => Shape::Text,
        C::Alias => Shape::Alias,
        C::Copy => Shape::Copy,
        C::Move => Shape::Move,
        C::NoDrop => Shape::NoDrop,
        C::NotAllowed => Shape::NotAllowed,
        C::Grab => Shape::Grab,
        C::Grabbing => Shape::Grabbing,
        C::ColResize => Shape::ColResize,
        C::RowResize => Shape::RowResize,
        C::NResize => Shape::NResize,
        C::EResize => Shape::EResize,
        C::SResize => Shape::SResize,
        C::WResize => Shape::WResize,
        C::NeResize => Shape::NeResize,
        C::NwResize => Shape::NwResize,
        C::SeResize => Shape::SeResize,
        C::SwResize => Shape::SwResize,
        C::EwResize => Shape::EwResize,
        C::NsResize => Shape::NsResize,
        C::NeswResize => Shape::NeswResize,
        C::NwseResize => Shape::NwseResize,
        _ => Shape::Default,
    })
}

impl WindowAdapterInternal for WlWindow {
    fn set_mouse_cursor(&self, cursor: MouseCursorInner) -> MouseCursorHandling {
        let wanted = match cursor {
            MouseCursorInner::BuiltIn(c) => shape(c),
            // Image cursors need a cursor surface; the compositor's default arrow stands in.
            _ => Some(Shape::Default),
        };
        self.cursor.set(wanted);
        if let Some(xdg) = self.xdg.borrow().as_ref() {
            self.shared.set_cursor(xdg.wl_surface(), wanted);
        }
        MouseCursorHandling::Platform
    }

    fn handle_focus_change(
        &self,
        _old: Option<i_slint_core::items::ItemRc>,
        _new: Option<i_slint_core::items::ItemRc>,
    ) {
        self.update_access();
    }

    fn input_method_request(&self, request: InputMethodRequest) {
        let props = match request {
            InputMethodRequest::Enable(p) | InputMethodRequest::Update(p) => Some(p),
            InputMethodRequest::Disable => None,
            _ => return,
        };
        *self.ime.borrow_mut() = props;
        self.resend_input_method();
    }
}
